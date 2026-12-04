//! `victory replay --check` on the PC's own adapter (skipped without one): a
//! frame of four lists that clear two float targets and write a third from a
//! compute shader is recorded, and the check must name the two clears and the
//! dispatch that put texels there that are not numbers or huge, with how many
//! and where, and nothing else.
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

/// Fills a texture with numbers; with `broken`, ten texels of its third row
/// are not numbers.
const WRITE: &str = r#"
#define RS "RootConstants(num32BitConstants=1, b0), DescriptorTable(UAV(u0))"
cbuffer C : register(b0) { uint broken; };
RWTexture2D<float4> image : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    float4 v = float4(id.x, id.y, 0.25, 1);
    if (broken != 0 && id.y == 2 && id.x < 10) v.x = asfloat(0x7fc00000u);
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
    /// The views of `fine` and `bad`.
    at: [D3D12_CPU_DESCRIPTOR_HANDLE; 2],
    _fine: ID3D12Resource,
    _bad: ID3D12Resource,
    /// What the shader writes, its view and the shader.
    _written: ID3D12Resource,
    shader_views: ID3D12DescriptorHeap,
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
            let lists = (0..4)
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
                    NumDescriptors: 2,
                    ..Default::default()
                })
                .unwrap();
            let step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let start = views.GetCPUDescriptorHandleForHeapStart();
            let at = [0, 1].map(|i| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + i * step,
            });
            let (float, target) = (
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            );
            let fine = texture(float, target, D3D12_RESOURCE_STATE_RENDER_TARGET, "fine");
            let bad = texture(float, target, D3D12_RESOURCE_STATE_RENDER_TARGET, "bad");
            device.CreateRenderTargetView(&fine, None, at[0]);
            device.CreateRenderTargetView(&bad, None, at[1]);
            let written = texture(
                DXGI_FORMAT_R32G32B32A32_FLOAT,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                "written",
            );
            let shader_views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            device.CreateUnorderedAccessView(
                &written,
                None::<&ID3D12Resource>,
                None,
                shader_views.GetCPUDescriptorHandleForHeapStart(),
            );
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
                _fine: fine,
                _bad: bad,
                _written: written,
                shader_views,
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

    /// A frame: the first list fills `fine` with numbers and puts texels
    /// that are not numbers into `bad`, the second puts huge ones there, the
    /// third has the shader write some that are not numbers into `written`;
    /// the fourth makes `bad` zero and `written` numbers again (so that the
    /// next frame finds them so).
    fn frame(&mut self) {
        for n in 0..4 {
            // SAFETY: a list whose last run has finished; views of live
            // textures that are render targets.
            unsafe {
                let (a, l) = &self.lists[n];
                a.Reset().unwrap();
                l.Reset(a, None).unwrap();
                match n {
                    0 => {
                        l.ClearRenderTargetView(self.at[0], &[0.5, 1.0, 2.0, 1.0], None);
                        l.ClearRenderTargetView(
                            self.at[1],
                            &[f32::NAN, f32::INFINITY, 0.0, 1.0],
                            Some(&[BROKEN]),
                        );
                    }
                    1 => l.ClearRenderTargetView(
                        self.at[1],
                        &[30000.0, 0.0, 0.0, 1.0],
                        Some(&[HUGE]),
                    ),
                    _ => {
                        if n == 3 {
                            l.ClearRenderTargetView(self.at[1], &[0.0; 4], None);
                        }
                        l.SetDescriptorHeaps(&[Some(self.shader_views.clone())]);
                        l.SetComputeRootSignature(&self.root);
                        l.SetPipelineState(&self.pso);
                        l.SetComputeRoot32BitConstant(0, u32::from(n == 2), 0);
                        l.SetComputeRootDescriptorTable(
                            1,
                            self.shader_views.GetGPUDescriptorHandleForHeapStart(),
                        );
                        l.Dispatch(SIZE / 8, SIZE / 8, 1);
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

    let options = Options::default();
    let mut player = Player::load(&folder, &options).unwrap();
    let report = dir.path().join("report").join("check.txt");
    let check = Check {
        runs: 3,
        limit: 1e4,
        tolerance: 0.02,
        report: Some(report.clone()),
        clean: false,
    };
    let mut lines = Vec::new();
    player
        .check_texels(&options, &check, &mut |line| lines.push(line))
        .unwrap();
    let text = lines.join("\n");
    println!("{text}");
    // What was said is what the report holds, and where it is.
    let written = std::fs::read_to_string(&report).unwrap();
    assert_eq!(
        lines.last().unwrap(),
        &format!("report: {}", report.display())
    );
    assert_eq!(written.trim_end(), lines[..lines.len() - 1].join("\n"));

    let has = |part: &str| assert!(text.contains(part), "no {part:?} in:\n{text}");
    has("after each list: ");
    has(" on 3 float textures");
    has("textures bad before the frame's first write that is looked at: 0\n");
    // Each clear with what it made, and where: the box's last texel is the
    // rectangle's last one.
    let found: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(|l| l.contains(" not numbers, +"))
        .collect();
    assert_eq!(found.len(), 3, "{found:?}");
    let both = |line: &str, parts: &[&str]| {
        for part in parts {
            assert!(line.contains(part), "no {part:?} in {line:?}");
        }
    };
    both(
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
    assert!(!found[0].starts_with("  0:end"), "{}", found[0]);
    both(
        found[1],
        &[
            "  1:",
            " copies-and-clears ",
            ": +0 not numbers, +64 huge (bad after: 192)",
            " first at 32,32, box 32,32..39,39",
        ],
    );
    assert!(!found[1].starts_with("  1:end"), "{}", found[1]);
    // The dispatch by its pipeline's name (it has no hash of the title's).
    both(
        found[2],
        &[
            "  2:",
            " writes a texture",
            "64x64",
            " f2: +10 not numbers, +0 huge (bad after: 10)",
            " first at 0,2, box 0,2..9,2",
        ],
    );
    assert!(found[2].contains(" pipeline "), "{}", found[2]);
    assert!(!found[2].starts_with("  2:end"), "{}", found[2]);
    // The same in every run, and the runs alike.
    for line in &found {
        assert!(!line.contains("other counts in other runs"), "{line}");
    }
    has("textures whose last contents differ between runs: 0 of 3\n");
    has("total: 202 bad texels, 0 differing texels in 0 places, of 2 shaders and other writers");
}
