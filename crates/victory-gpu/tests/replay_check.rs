//! `victory replay --check` on the PC's own adapter (skipped without one). A
//! frame of five lists is recorded that clears three float targets and writes
//! two more from a compute shader. The check must name the two clears and the
//! dispatch that put texels there that are not numbers or huge, with how many
//! and where, and nothing else; with `clean`, also the clear that only writes
//! them where the frame before left them; and, when runs are not put back, the
//! dispatch whose texels then differ from run to run.
#![cfg(all(windows, feature = "diagnostics"))]

use victory_gpu::replay::play::check::Check;
use victory_gpu::replay::play::{Options, Player};
use victory_gpu::replay::record::{self, At, Settings};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{Interface, s};

const SIZE: u32 = 64;
/// Where the texels that are not numbers go, and the huge ones.
const BROKEN: RECT = RECT {
    left: 8,
    top: 4,
    right: 24,
    bottom: 12,
};
const HUGE: RECT = RECT {
    left: 32,
    top: 32,
    right: 40,
    bottom: 40,
};

/// Where the texels go that the frame before left not numbers.
const STALE: RECT = RECT {
    left: 48,
    top: 16,
    right: 52,
    bottom: 20,
};

/// What the shader does.
const NUMBERS: u32 = 0;
/// Ten texels of the third row are not numbers.
const BROKEN_ROW: u32 = 1;
/// Counts in a texture the check does not look at (it holds integers).
const COUNT: u32 = 2;
/// The first four texels of the first four rows are that count.
const COUNTED: u32 = 3;

const WRITE: &str = r#"
#define RS "RootConstants(num32BitConstants=1, b0), DescriptorTable(UAV(u0, numDescriptors=2))"
cbuffer C : register(b0) { uint mode; };
RWTexture2D<float4> image : register(u0);
RWTexture2D<uint> count : register(u1);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (mode == 2) {
        if (id.x == 0 && id.y == 0) count[uint2(0, 0)] = count[uint2(0, 0)] + 1;
        return;
    }
    float4 v = float4(id.x, id.y, 0.25, 1);
    if (mode == 1 && id.y == 2 && id.x < 10) v.x = asfloat(0x7fc00000u);
    if (mode == 3 && id.y < 4 && id.x < 4) v = (float)count[uint2(0, 0)];
    image[id.xy] = v;
}
"#;

fn compile(source: &str) -> Vec<u8> {
    let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: the source and names live through the call; the blobs' own
    // bytes.
    unsafe {
        let r = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            None,
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            1 << 20,
            0,
            &mut code,
            Some(&mut errors),
        );
        if r.is_err() {
            let e = errors.unwrap();
            let text =
                std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize());
            panic!("{}", String::from_utf8_lossy(text));
        }
        let code = code.unwrap();
        std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize())
            .to_vec()
    }
}

struct Scene {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    value: u64,
    lists: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)>,
    _views: ID3D12DescriptorHeap,
    /// The views of `fine`, `bad` and `stale`.
    at: [D3D12_CPU_DESCRIPTOR_HANDLE; 3],
    _targets: [ID3D12Resource; 3],
    /// What the shader writes (`written`, `counted` and the count), their
    /// views (a table for each of the first two, the count after it) and the
    /// shader.
    _shader_textures: [ID3D12Resource; 3],
    shader_views: ID3D12DescriptorHeap,
    step: u64,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    shown: ID3D12Resource,
}

impl Scene {
    fn new(device: &ID3D12Device) -> Scene {
        let texture = |format, flags, state, name: &str| {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(SIZE),
                Height: SIZE,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: flags,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            unsafe {
                device
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        state,
                        None,
                        &mut made,
                    )
                    .unwrap();
            }
            let made = made.unwrap();
            record::name(&made, name);
            made
        };
        // SAFETY: plain creations; views of live textures in slots of the heap.
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let lists = (0..5)
                .map(|_| {
                    let allocator: ID3D12CommandAllocator = device
                        .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                        .unwrap();
                    let list: ID3D12GraphicsCommandList = device
                        .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                        .unwrap();
                    list.Close().unwrap();
                    (allocator, list)
                })
                .collect();
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 3,
                    ..Default::default()
                })
                .unwrap();
            let step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let start = views.GetCPUDescriptorHandleForHeapStart();
            let at = [0, 1, 2].map(|i| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + i * step,
            });
            let (float, target) = (
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            );
            let fine = texture(float, target, D3D12_RESOURCE_STATE_RENDER_TARGET, "fine");
            let bad = texture(float, target, D3D12_RESOURCE_STATE_RENDER_TARGET, "bad");
            let stale = texture(float, target, D3D12_RESOURCE_STATE_RENDER_TARGET, "stale");
            device.CreateRenderTargetView(&fine, None, at[0]);
            device.CreateRenderTargetView(&bad, None, at[1]);
            device.CreateRenderTargetView(&stale, None, at[2]);
            let shader_texture = |format, name| {
                texture(
                    format,
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    name,
                )
            };
            let written = shader_texture(DXGI_FORMAT_R32G32B32A32_FLOAT, "written");
            let counted = shader_texture(DXGI_FORMAT_R32G32B32A32_FLOAT, "counted");
            let count = shader_texture(DXGI_FORMAT_R32_UINT, "count");
            let shader_views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 4,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let shader_step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let shader_start = shader_views.GetCPUDescriptorHandleForHeapStart();
            for (i, t) in [&written, &count, &counted, &count].into_iter().enumerate() {
                device.CreateUnorderedAccessView(
                    t,
                    None::<&ID3D12Resource>,
                    None,
                    D3D12_CPU_DESCRIPTOR_HANDLE {
                        ptr: shader_start.ptr + i * shader_step as usize,
                    },
                );
            }
            let code = compile(WRITE);
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code).unwrap();
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
                .unwrap();
            record::name(&pso, "writes a texture");
            Scene {
                device: device.clone(),
                queue,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
                value: 0,
                lists,
                _views: views,
                at,
                _targets: [fine, bad, stale],
                _shader_textures: [written, counted, count],
                shader_views,
                step: u64::from(shader_step),
                root,
                pso,
                shown: texture(
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    target,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    "shown",
                ),
            }
        }
    }

    fn wait(&mut self) {
        self.value += 1;
        // SAFETY: our queue and fence.
        unsafe {
            let event = CreateEventW(None, false, false, None).unwrap();
            self.queue.Signal(&self.fence, self.value).unwrap();
            self.fence.SetEventOnCompletion(self.value, event).unwrap();
            WaitForSingleObject(event, INFINITE);
            let _ = windows::Win32::Foundation::CloseHandle(event);
            self.device.GetDeviceRemovedReason().unwrap();
        }
    }

    /// The shader on `written` (0) or `counted` (1).
    ///
    /// # Safety
    /// An open list.
    unsafe fn write(&self, l: &ID3D12GraphicsCommandList, texture: u64, mode: u32) {
        // SAFETY: the caller's list; our heap, root signature and pipeline.
        unsafe {
            l.SetDescriptorHeaps(&[Some(self.shader_views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(&self.pso);
            l.SetComputeRoot32BitConstant(0, mode, 0);
            let start = self.shader_views.GetGPUDescriptorHandleForHeapStart();
            l.SetComputeRootDescriptorTable(
                1,
                D3D12_GPU_DESCRIPTOR_HANDLE {
                    ptr: start.ptr + texture * 2 * self.step,
                },
            );
            l.Dispatch(SIZE / 8, SIZE / 8, 1);
        }
    }

    /// A frame. The first list fills `fine` with numbers and puts texels
    /// that are not numbers into `bad` and into `stale`; the second puts huge
    /// ones into `bad`; the third has the shader write some that are not
    /// numbers into `written`; the fourth counts and writes the count into
    /// `counted`; the fifth makes `bad` zero and `written` and `counted`
    /// numbers again, so that the next frame finds them so. `stale` keeps
    /// its texels for the next frame.
    fn frame(&mut self) {
        for n in 0..5 {
            // SAFETY: a list whose last run has finished; views of live
            // textures that are render targets.
            unsafe {
                let (a, l) = &self.lists[n];
                a.Reset().unwrap();
                l.Reset(a, None).unwrap();
                let broken = [f32::NAN, f32::INFINITY, 0.0, 1.0];
                match n {
                    0 => {
                        l.ClearRenderTargetView(self.at[0], &[0.5, 1.0, 2.0, 1.0], None);
                        l.ClearRenderTargetView(self.at[1], &broken, Some(&[BROKEN]));
                        l.ClearRenderTargetView(self.at[2], &broken, Some(&[STALE]));
                    }
                    1 => l.ClearRenderTargetView(
                        self.at[1],
                        &[30000.0, 0.0, 0.0, 1.0],
                        Some(&[HUGE]),
                    ),
                    2 => self.write(l, 0, BROKEN_ROW),
                    3 => {
                        self.write(l, 1, COUNT);
                        self.write(l, 1, COUNTED);
                    }
                    _ => {
                        l.ClearRenderTargetView(self.at[1], &[0.0; 4], None);
                        self.write(l, 0, NUMBERS);
                        self.write(l, 1, NUMBERS);
                    }
                }
                l.Close().unwrap();
                self.queue.ExecuteCommandLists(&[Some(l.cast().unwrap())]);
            }
            self.wait();
        }
        record::present(&self.shown, D3D12_RESOURCE_STATE_COPY_SOURCE);
    }
}

/// The check's lines, which are also the report's.
fn checked(folder: &std::path::Path, options: &Options, clean: bool) -> Vec<String> {
    let mut player = Player::load(folder, options).unwrap();
    let report = folder.join("report").join("check.txt");
    let check = Check {
        runs: 3,
        limit: 1e4,
        tolerance: 0.02,
        report: Some(report.clone()),
        clean,
    };
    let mut lines = Vec::new();
    player
        .check_texels(options, &check, &mut |line| lines.push(line))
        .unwrap();
    println!("{}", lines.join("\n"));
    // What was said is what the report holds, and where it is.
    let written = std::fs::read_to_string(&report).unwrap();
    let said = lines.pop().unwrap();
    assert_eq!(said, format!("report: {}", report.display()));
    assert_eq!(written.trim_end(), lines.join("\n"));
    lines
}

/// The lines of commands that made new bad texels.
fn made(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .map(String::as_str)
        .filter(|l| l.contains(" not numbers, +"))
        .collect()
}

#[track_caller]
fn all_in(line: &str, parts: &[&str]) {
    for part in parts {
        assert!(line.contains(part), "no {part:?} in {line:?}");
    }
}

#[track_caller]
fn one_with(lines: &[String], part: &str) {
    assert!(
        lines.iter().any(|l| l.contains(part)),
        "no {part:?} in:\n{}",
        lines.join("\n")
    );
}

#[test]
fn writes_that_make_bad_texels_are_named() {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain creation.
    unsafe {
        let _ = D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device);
    }
    let Some(device) = device else {
        eprintln!("no adapter: skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        folder: dir.path().to_owned(),
        at: At::Frame(4),
        frames: 1,
        always: false,
    };
    let folder = record::start(settings, &device).unwrap();
    let mut scene = Scene::new(&device);
    (0..8).for_each(|_| scene.frame());
    assert_eq!(record::finished(), Some(folder.clone()));
    drop(scene);
    record::unhook(&device);
    println!(
        "{}",
        std::fs::read_to_string(folder.join("notes.txt")).unwrap()
    );

    // As recorded: the two clears and the dispatch, each with what it made
    // and where (the box's last texel is the rectangle's last one).
    let options = Options::default();
    let lines = checked(&folder, &options, false);
    one_with(&lines, " on 5 float textures");
    one_with(
        &lines,
        "textures bad before the frame's first write that is looked at: 1",
    );
    let stale = lines
        .iter()
        .find(|l| l.contains(" before 0:"))
        .expect("the texture that was bad before");
    all_in(stale, &["64x64", " f10", ": 16 bad"]);
    assert!(!stale.contains("taken as meant"), "{stale}");
    let found = made(&lines);
    assert_eq!(found.len(), 3, "{found:?}");
    all_in(
        found[0],
        &[
            "  0:",
            " copies-and-clears ",
            "64x64",
            " f10",
            ": +128 not numbers, +0 huge (bad after: 128)",
            " first at 8,4, box 8,4..23,11",
        ],
    );
    all_in(
        found[1],
        &[
            "  1:",
            " copies-and-clears ",
            ": +0 not numbers, +64 huge (bad after: 192)",
            " first at 32,32, box 32,32..39,39",
        ],
    );
    // The dispatch by its pipeline's name (it has no hash of the title's).
    all_in(
        found[2],
        &[
            "  2:",
            " pipeline ",
            " writes a texture",
            "64x64",
            " f2: +10 not numbers, +0 huge (bad after: 10)",
            " first at 0,2, box 0,2..9,2",
        ],
    );
    for (n, line) in found.iter().enumerate() {
        // After a command, not at the list's end; the same in every run.
        assert!(!line.starts_with(&format!("  {n}:end")), "{line}");
        assert!(!line.contains("other counts in other runs"), "{line}");
    }
    one_with(
        &lines,
        "textures whose last contents differ between runs: 0 of 5",
    );
    one_with(
        &lines,
        "total: 202 bad texels, 0 differing texels in 0 places, of 2 shaders and other writers",
    );

    // Made zero where first looked at: the clear that writes them where the
    // frame before left them is named too.
    let lines = checked(&folder, &options, true);
    let found = made(&lines);
    assert_eq!(found.len(), 4, "{found:?}");
    let again = found
        .iter()
        .find(|l| l.contains(" first at 48,16,"))
        .expect("the clear of the stale texels");
    all_in(
        again,
        &[
            "  0:",
            " copies-and-clears ",
            ": +16 not numbers, +0 huge (bad after: 16)",
            " box 48,16..51,19",
        ],
    );
    one_with(
        &lines,
        "total: 218 bad texels, 0 differing texels in 0 places, of 2 shaders and other writers",
    );

    // Runs that are not put back count on: what the fourth list writes of
    // the count differs from run to run, and is the same again at the end.
    let counting = Options {
        restore: false,
        ..Default::default()
    };
    let lines = checked(&folder, &counting, false);
    let from = lines
        .iter()
        .position(|l| l.starts_with("where parts of textures start to differ"))
        .unwrap();
    let to = lines
        .iter()
        .position(|l| l.starts_with("textures whose last contents differ"))
        .unwrap();
    let starts = &lines[from + 1..to];
    assert_eq!(starts.len(), 1, "{starts:?}");
    all_in(
        &starts[0],
        &[
            "  3:",
            " pipeline ",
            " writes a texture",
            " f2: 4 parts, 16 texels beyond the tolerance, most at ",
            ", box 0,0..3,3",
        ],
    );
    assert!(
        !starts[0].contains("before its first write"),
        "{}",
        starts[0]
    );
    one_with(&lines, "1 textures copied out where they start to differ");
    one_with(
        &lines,
        "textures whose last contents differ between runs: 0 of 5",
    );
    one_with(
        &lines,
        "total: 202 bad texels, 16 differing texels in 1 places, of 2 shaders and other writers",
    );
}
