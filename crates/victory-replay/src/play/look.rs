//! What the passes of a frame read and write, what textures hold after a
//! command, and what the capture holds of a buffer: `--flow`, `--images` and
//! `--bytes`.

use super::*;

/// The bytes of a view's description as words.
fn word(s: &Slot, i: usize) -> u32 {
    u32::from_le_bytes([s.desc[i * 4], s.desc[i * 4 + 1], s.desc[i * 4 + 2], s.desc[i * 4 + 3]])
}

/// A heap slot, where a frame's resources are known by their numbers only.
fn slot_text(s: &Slot, called: &dyn Fn(u32) -> String) -> String {
    let kind = ["empty", "cbv", "srv", "uav", "sampler", "rtv", "dsv"]
        .get(s.kind as usize)
        .copied()
        .unwrap_or("?");
    let res = if s.res == NONE { "null".into() } else { called(s.res) };
    match s.kind {
        slot::EMPTY => "never written".into(),
        slot::CBV => format!("cbv {res} +{:#x} size {:#x}", s.address(), word(s, 2)),
        slot::SAMPLER => format!(
            "sampler filter {:#x} address {} {} {} bias {} compare {} lod {}..{}",
            word(s, 0),
            word(s, 1),
            word(s, 2),
            word(s, 3),
            f32::from_bits(word(s, 4)),
            word(s, 6),
            f32::from_bits(word(s, 11)),
            f32::from_bits(word(s, 12)),
        ),
        _ if s.described == 0 => format!("{kind} of all: {res}"),
        slot::SRV if word(s, 1) == 1 => format!(
            "srv f{} first {} count {} stride {} flags {}: {res}",
            word(s, 0),
            word(s, 4),
            word(s, 6),
            word(s, 7),
            word(s, 8)
        ),
        slot::UAV if word(s, 1) == 1 => format!(
            "uav f{} first {} count {} stride {} flags {}: {res}",
            word(s, 0),
            word(s, 2),
            word(s, 4),
            word(s, 5),
            word(s, 8)
        ),
        slot::SRV => format!(
            "srv f{} dim {} [{} {} {} {} {}]: {res}",
            word(s, 0),
            word(s, 1),
            word(s, 4),
            word(s, 5),
            word(s, 6),
            word(s, 7),
            word(s, 8)
        ),
        _ => format!(
            "{kind} f{} dim {} [{} {} {} {}]: {res}",
            word(s, 0),
            word(s, 1),
            word(s, 2),
            word(s, 3),
            word(s, 4),
            word(s, 5)
        ),
    }
}

/// What the lists' dispatches (with `draws`: draws too) have bound: pipeline,
/// root arguments, and what lies in the heap where a root constant that is a
/// place in it (32 bytes a slot) leads, `most` slots of each. The slots
/// `at` too, each time a list sets its view heap. Read from the
/// capture alone; no device is made.
pub fn flow(
    folder: &Path,
    lists: (u32, u32),
    draws: bool,
    most: u32,
    at: &[u32],
    line: &mut dyn FnMut(&str),
) -> Result<()> {
    let frame = Frame::read(&find(folder)?.join("frame.bin"))?;
    let pipelines: HashMap<u32, &wire::Pipeline> = frame.pipelines.iter().map(|p| (p.id, p)).collect();
    let resources: HashMap<u32, &wire::Resource> = frame.resources.iter().map(|r| (r.id, r)).collect();
    let called = |id: u32| match resources.get(&id) {
        None => format!("#{id} (not there)"),
        Some(r) if r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0 => {
            format!("#{id} '{}' buffer {:#x}", r.name, r.desc.width)
        }
        Some(r) => format!(
            "#{id} '{}' {}x{}x{} m{} f{}",
            r.name, r.desc.width, r.desc.height, r.desc.depth, r.desc.mips, r.desc.format
        ),
    };
    let heaps: HashMap<u32, &wire::DescriptorHeap> =
        frame.descriptor_heaps.iter().map(|h| (h.id, h)).collect();
    let mut late: HashMap<(u32, u32), Slot> = HashMap::new();
    let mut place = 0;
    for (i, s) in frame.submits.iter().enumerate() {
        for (heap, at, slot) in &s.views {
            late.insert((*heap, *at), *slot);
        }
        let slot_at = |heap: u32, at: u32| -> Slot {
            if let Some(s) = late.get(&(heap, at)) {
                return *s;
            }
            let Some(h) = heaps.get(&heap) else {
                return Slot::EMPTY;
            };
            let after = h.runs.partition_point(|r| r.0 <= at);
            match after.checked_sub(1).map(|n| &h.runs[n]) {
                Some((first, count, slot)) if at - first < *count => *slot,
                _ => Slot::EMPTY,
            }
        };
        for &l in s.lists.iter().filter(|&&l| l != MISSING) {
            let here = place;
            place += 1;
            if here < lists.0 || here > lists.1 {
                continue;
            }
            line(&format!("list {here} of submission {i}"));
            let mut pso = NONE;
            let mut compute = false;
            let mut heap = NONE;
            let mut binds: BTreeMap<(bool, u32), (String, Vec<u32>)> = BTreeMap::new();
            let mut targets = String::new();
            for (n, c) in Cmd::all(&frame.lists[l as usize].commands.0)?.iter().enumerate() {
                match c {
                    Cmd::Pipeline { pso: p } => {
                        pso = *p;
                        compute = pipelines.get(p).is_some_and(|p| {
                            p.parts.iter().any(|part| {
                                matches!(part, wire::Part::Code { kind, .. } if *kind == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS.0)
                            })
                        });
                    }
                    Cmd::RootSignature { graphics, .. } => binds.retain(|k, _| k.0 != *graphics),
                    Cmd::Heaps { heaps } => {
                        let was = std::mem::replace(&mut heap, heaps.first().copied().unwrap_or(NONE));
                        if heap != was && heap != NONE {
                            for &v in at {
                                let text = slot_text(&slot_at(heap, v), &called);
                                line(&format!("  {here}:{n} heap {heap} slot {v}: {text}"));
                            }
                        }
                    }
                    Cmd::RootView { graphics, kind, param, va } => {
                        let kind = ["?", "cbv", "srv", "uav"].get(*kind as usize).copied().unwrap_or("?");
                        let text = match va {
                            Va::At { res, offset } => format!("{kind} {} +{offset:#x}", called(*res)),
                            Va::Null {} => format!("{kind} null"),
                            Va::Unknown { address } => format!("{kind} unknown {address:#x}"),
                        };
                        binds.insert((*graphics, *param), (text, Vec::new()));
                    }
                    Cmd::Table { graphics, param, heap, slot } => {
                        binds.insert(
                            (*graphics, *param),
                            (format!("table heap {heap} slot {slot}"), Vec::new()),
                        );
                    }
                    Cmd::Constants { graphics, param, offset, values } => {
                        let (_, all) = binds
                            .entry((*graphics, *param))
                            .or_insert_with(|| ("constants".into(), Vec::new()));
                        let end = *offset as usize + values.len();
                        if all.len() < end {
                            all.resize(end, 0);
                        }
                        all[*offset as usize..end].copy_from_slice(values);
                    }
                    Cmd::Targets { colors, depth } => {
                        targets = colors
                            .iter()
                            .chain(depth)
                            .map(|s| slot_text(s, &called))
                            .collect::<Vec<_>>()
                            .join("; ");
                    }
                    Cmd::CopyTexture { .. }
                    | Cmd::CopyResource { .. }
                    | Cmd::Resolve { .. }
                    | Cmd::ClearDepth { .. }
                    | Cmd::ClearTarget { .. } => line(&format!("{here}:{n} {c:?}")),
                    c if c.runs_shaders() && (compute || draws) => {
                        let name = pipelines.get(&pso).map_or("", |p| p.name.as_str());
                        line(&format!("{here}:{n} {c:?} pso {pso} {name}"));
                        if !compute {
                            line(&format!("  targets {targets}"));
                            if let Some(p) = pipelines.get(&pso) {
                                for text in state_lines(&p.parts) {
                                    line(&text);
                                }
                            }
                        }
                        for ((graphics, param), (text, values)) in &binds {
                            if *graphics == compute {
                                continue;
                            }
                            if values.is_empty() {
                                line(&format!("  {param}: {text}"));
                                continue;
                            }
                            line(&format!("  {param}: {text} {values:x?}"));
                            for (k, v) in values.iter().enumerate() {
                                if v & 31 != 0
                                    || v >> 5 < 64
                                    || heaps.get(&heap).is_none_or(|h| v >> 5 >= h.count)
                                {
                                    continue;
                                }
                                for m in 0..most {
                                    let s = slot_at(heap, (v >> 5) + m);
                                    if s.kind != slot::EMPTY {
                                        let text = slot_text(&s, &called);
                                        line(&format!("    [{k}]+{m} slot {}: {text}", (v >> 5) + m));
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

/// A graphics pipeline's blending, sample mask, rasterizer state, and depth
/// and stencil, as they were given to the device (the numbers are D3D12's).
/// A part that is shorter than its kind's structure is left out.
fn state_lines(parts: &[wire::Part]) -> Vec<String> {
    fn read<T: Copy>(data: &[u8]) -> Option<T> {
        // SAFETY: the length is checked; the types read are plain D3D12
        // structures of numbers, which any bytes are a value of.
        (data.len() >= size_of::<T>())
            .then(|| unsafe { data.as_ptr().cast::<T>().read_unaligned() })
    }
    /// What `D3D12_RASTERIZER_DESC1` and `D3D12_RASTERIZER_DESC2` start with.
    #[derive(Clone, Copy)]
    #[repr(C)]
    struct RasterizerStart {
        fill: i32,
        cull: i32,
        ccw: i32,
        bias: f32,
        clamp: f32,
        slope: f32,
        clip: i32,
    }
    fn face(f: &D3D12_DEPTH_STENCILOP_DESC) -> [i32; 4] {
        [
            f.StencilFailOp.0,
            f.StencilDepthFailOp.0,
            f.StencilPassOp.0,
            f.StencilFunc.0,
        ]
    }
    fn face_1(f: &D3D12_DEPTH_STENCILOP_DESC1) -> String {
        format!(
            "{:?} read {:#x} write {:#x}",
            [
                f.StencilFailOp.0,
                f.StencilDepthFailOp.0,
                f.StencilPassOp.0,
                f.StencilFunc.0,
            ],
            f.StencilReadMask,
            f.StencilWriteMask
        )
    }
    let rasterizer = |fill: i32, cull: i32, ccw: bool, bias: String, clip: bool| {
        format!("  rasterizer fill {fill} cull {cull} ccw {ccw} bias {bias} clip {clip}")
    };
    let mut lines = Vec::new();
    for part in parts {
        let wire::Part::Plain { kind, data } = part else {
            continue;
        };
        let data = &data.0[..];
        match *kind {
            8 => {
                let Some(b) = read::<D3D12_BLEND_DESC>(data) else {
                    continue;
                };
                lines.push(format!(
                    "  blend alpha-to-coverage {} independent {}",
                    b.AlphaToCoverageEnable.as_bool(),
                    b.IndependentBlendEnable.as_bool()
                ));
                // Without independent blending the first target's is every
                // target's, and the others are not read.
                let read = if b.IndependentBlendEnable.as_bool() {
                    b.RenderTarget.len()
                } else {
                    1
                };
                for (i, t) in b.RenderTarget.iter().take(read).enumerate() {
                    if t.BlendEnable.as_bool()
                        || t.LogicOpEnable.as_bool()
                        || t.RenderTargetWriteMask != 15
                    {
                        lines.push(format!(
                            "    rt{i} blend {} colour {}*src {} {}*dst, alpha {}*src {} {}*dst, logic {} {}, mask {:#x}",
                            t.BlendEnable.as_bool(),
                            t.SrcBlend.0,
                            t.BlendOp.0,
                            t.DestBlend.0,
                            t.SrcBlendAlpha.0,
                            t.BlendOpAlpha.0,
                            t.DestBlendAlpha.0,
                            t.LogicOpEnable.as_bool(),
                            t.LogicOp.0,
                            t.RenderTargetWriteMask
                        ));
                    }
                }
            }
            9 => {
                if let Some(m) = read::<u32>(data) {
                    lines.push(format!("  sample mask {m:#x}"));
                }
            }
            10 => {
                if let Some(r) = read::<D3D12_RASTERIZER_DESC>(data) {
                    lines.push(rasterizer(
                        r.FillMode.0,
                        r.CullMode.0,
                        r.FrontCounterClockwise.as_bool(),
                        format!(
                            "{} {} {}",
                            r.DepthBias, r.DepthBiasClamp, r.SlopeScaledDepthBias
                        ),
                        r.DepthClipEnable.as_bool(),
                    ));
                }
            }
            // The later forms start alike, with the first one's fields in its
            // order and the bias as a float; they differ after these.
            27 | 28 => {
                if let Some(r) = read::<RasterizerStart>(data) {
                    lines.push(rasterizer(
                        r.fill,
                        r.cull,
                        r.ccw != 0,
                        format!("{} {} {}", r.bias, r.clamp, r.slope),
                        r.clip != 0,
                    ));
                }
            }
            // The second form starts with the first one's fields.
            11 | 21 => {
                if let Some(d) = read::<D3D12_DEPTH_STENCIL_DESC>(data) {
                    lines.push(format!(
                        "  depth {} write {} func {} stencil {} read {:#x} write {:#x} front {:?} back {:?}",
                        d.DepthEnable.as_bool(),
                        d.DepthWriteMask.0,
                        d.DepthFunc.0,
                        d.StencilEnable.as_bool(),
                        d.StencilReadMask,
                        d.StencilWriteMask,
                        face(&d.FrontFace),
                        face(&d.BackFace)
                    ));
                }
            }
            // The third has the masks with each face.
            26 => {
                if let Some(d) = read::<D3D12_DEPTH_STENCIL_DESC2>(data) {
                    lines.push(format!(
                        "  depth {} write {} func {} stencil {} front {} back {}",
                        d.DepthEnable.as_bool(),
                        d.DepthWriteMask.0,
                        d.DepthFunc.0,
                        d.StencilEnable.as_bool(),
                        face_1(&d.FrontFace),
                        face_1(&d.BackFace)
                    ));
                }
            }
            _ => {}
        }
    }
    lines
}

fn half(b: &[u8]) -> f32 {
    let h = u32::from(u16::from_le_bytes([b[0], b[1]]));
    small(h & 0x7fff, 10) * if h >> 15 == 1 { -1.0 } else { 1.0 }
}

/// A float of five exponent bits and `bits` of mantissa.
fn small(v: u32, bits: u32) -> f32 {
    let m = (v & ((1 << bits) - 1)) as f32 / (1u32 << bits) as f32;
    match v >> bits & 31 {
        0 => m * 2f32.powi(-14),
        31 if m > 0.0 => f32::NAN,
        31 => f32::INFINITY,
        e => (1.0 + m) * 2f32.powi(e as i32 - 15),
    }
}

/// Bytes of a texel that [`texel`] knows.
fn texel_bytes(format: i32) -> Option<usize> {
    Some(match format {
        1..=4 => 16,
        5..=8 => 12,
        9..=22 => 8,
        23..=47 | 67 | 87..=93 => 4,
        48..=59 => 2,
        60..=65 => 1,
        _ => return None,
    })
}

/// A texel as numbers (typeless formats as their usual ones; R32 as a
/// number as R9G9B9E5, which is what it mostly stands for).
fn texel(format: i32, b: &[u8]) -> [f32; 4] {
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let f32_at = |i: usize| f32::from_bits(u32_at(i));
    let u16_at = |i: usize| f32::from(u16::from_le_bytes([b[i], b[i + 1]]));
    let u8_at = |i: usize| f32::from(b[i]);
    match format {
        1 | 2 => [f32_at(0), f32_at(4), f32_at(8), f32_at(12)],
        3 | 4 => [u32_at(0) as f32, u32_at(4) as f32, u32_at(8) as f32, u32_at(12) as f32],
        5..=8 => [f32_at(0), f32_at(4), f32_at(8), 1.0],
        9 | 10 => [half(b), half(&b[2..]), half(&b[4..]), half(&b[6..])],
        11 => [0, 2, 4, 6].map(|i| u16_at(i) / 65535.0),
        12..=14 => [0, 2, 4, 6].map(u16_at),
        15 | 16 => [f32_at(0), f32_at(4), 0.0, 1.0],
        17 | 18 => [u32_at(0) as f32, u32_at(4) as f32, 0.0, 1.0],
        19..=22 => [f32_at(0), (u32_at(4) & 255) as f32, 0.0, 1.0],
        23..=25 => {
            let v = u32_at(0);
            [
                (v & 1023) as f32 / 1023.0,
                (v >> 10 & 1023) as f32 / 1023.0,
                (v >> 20 & 1023) as f32 / 1023.0,
                (v >> 30) as f32 / 3.0,
            ]
        }
        26 => {
            let v = u32_at(0);
            [small(v & 2047, 6), small(v >> 11 & 2047, 6), small(v >> 22, 5), 1.0]
        }
        27..=29 | 31 | 87..=93 => [0, 1, 2, 3].map(|i| u8_at(i) / 255.0),
        30 | 32 => [0, 1, 2, 3].map(u8_at),
        33 | 34 => [half(b), half(&b[2..]), 0.0, 1.0],
        35 => [u16_at(0) / 65535.0, u16_at(2) / 65535.0, 0.0, 1.0],
        36..=38 => [u16_at(0), u16_at(2), 0.0, 1.0],
        39..=41 => [f32_at(0); 4],
        42 | 43 | 67 => {
            let v = u32_at(0);
            let scale = 2f32.powi((v >> 27) as i32 - 24);
            [(v & 511) as f32 * scale, (v >> 9 & 511) as f32 * scale, (v >> 18 & 511) as f32 * scale, 1.0]
        }
        44..=47 => [(u32_at(0) & 0xff_ffff) as f32 / 16_777_215.0; 4],
        48 | 49 => [u8_at(0) / 255.0, u8_at(1) / 255.0, 0.0, 1.0],
        50..=52 => [u8_at(0), u8_at(1), 0.0, 1.0],
        53 | 54 => [half(b); 4],
        55 | 56 => [u16_at(0) / 65535.0; 4],
        57..=59 => [u16_at(0); 4],
        60 | 61 | 65 => [u8_at(0) / 255.0; 4],
        62..=64 => [u8_at(0); 4],
        _ => [0.0; 4],
    }
}

/// The dwords shown of one window at most.
const SHOWN: usize = 48;

/// What a piece of a buffer holds: `all` are its bytes, from `first` of the
/// buffer on. How many of its dwords are not zero, and the dwords of the
/// window (`most` bytes from `at` of the buffer) that lie in the piece, as
/// hex and as floats.
fn piece_text(all: &[u8], first: u64, at: u64, most: u64) -> String {
    use std::fmt::Write as _;
    let dwords: Vec<u32> = all
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let set = dwords.iter().filter(|&&d| d != 0).count();
    let mut text = format!("{set} of {} dwords not zero", dwords.len());
    let end = first + all.len() as u64;
    let (lo, hi) = (at.max(first), at.saturating_add(most).min(end));
    if lo < hi {
        let from = ((lo - first) / 4) as usize;
        let to = ((hi - first).div_ceil(4) as usize).min(dwords.len());
        let shown = &dwords[from.min(to)..to];
        let set = shown.iter().filter(|&&d| d != 0).count();
        let _ = write!(
            text,
            "; at {lo:#x}+{:#x}: {set} of {} not zero:",
            hi - lo,
            shown.len()
        );
        for d in shown.iter().take(SHOWN) {
            let _ = write!(text, " {d:08x}({:.4})", f32::from_bits(*d));
        }
        if shown.len() > SHOWN {
            let _ = write!(text, " ... ({} more)", shown.len() - SHOWN);
        }
    }
    text
}

/// What the capture holds of buffers, each `(resource, at, bytes)`: its
/// contents at the start of the frame and what the CPU had changed in it by
/// each submission, each with how many of its dwords are not zero and the
/// dwords of the window asked for. Read from the capture alone; no device is
/// made.
pub fn bytes(folder: &Path, what: &[(u32, u64, u64)], line: &mut dyn FnMut(&str)) -> Result<()> {
    let folder = find(folder)?;
    let frame = Frame::read(&folder.join("frame.bin"))?;
    let contents = File::open(folder.join("contents.bin"))?;
    let deltas = File::open(folder.join("deltas.bin"))?;
    let read = |file: &File, from: u64, len: u64| -> Result<Vec<u8>> {
        let mut all = vec![0u8; usize::try_from(len)?];
        if from != ZERO {
            let mut done = 0;
            while done < all.len() {
                match file.seek_read(&mut all[done..], from + done as u64)? {
                    0 => bail!("the capture's file ends inside a piece ({from:#x}+{len:#x})"),
                    n => done += n,
                }
            }
        }
        Ok(all)
    };
    for &(res, at, most) in what {
        let Some(r) = frame.resources.iter().find(|r| r.id == res) else {
            line(&format!("#{res} is not in the capture"));
            continue;
        };
        if r.desc.dimension != D3D12_RESOURCE_DIMENSION_BUFFER.0 {
            line(&format!(
                "#{res} '{}' is a texture: --images shows what it holds",
                r.name
            ));
            continue;
        }
        line(&format!(
            "#{res} '{}' {:#x} bytes, {:?}, idle {}",
            r.name, r.desc.width, r.place, r.idle
        ));
        for c in frame.contents.iter().filter(|c| c.res == res) {
            let text = piece_text(&read(&contents, c.file, c.len)?, c.first, at, most);
            line(&format!(
                "  at the frame's start {:#x}+{:#x}: {text}",
                c.first, c.len
            ));
        }
        for (i, s) in frame.submits.iter().enumerate() {
            for d in s.deltas.iter().filter(|d| d.res == res) {
                let text = piece_text(&read(&deltas, d.file, d.len)?, d.at, at, most);
                line(&format!(
                    "  by submission {i} the CPU's side {:#x}+{:#x}: {text}",
                    d.at, d.len
                ));
            }
        }
    }
    Ok(())
}

/// Which textures to save, and how.
#[derive(Clone, Debug, Default)]
pub struct Images {
    /// Resource and subresource; of none: all textures the frame's shaders
    /// write, from this many texels on.
    pub which: Vec<(u32, u32)>,
    pub least: u64,
    pub folder: PathBuf,
    /// The widest picture.
    pub width: u32,
    /// The values too (`.bin`: rows of texels without padding).
    pub raw: bool,
}

impl Player {
    /// Runs the frame once as the options say (`until` ends it early) and
    /// saves what textures hold, with their least, mean and greatest values.
    pub fn images(&mut self, o: &Options, images: &Images, say: &mut dyn FnMut(String)) -> Result<()> {
        let mut made = self.prepare(o)?;
        self.once(o, &mut made)?;
        drop(made);
        let mut which = images.which.clone();
        if which.is_empty() {
            let texels = |r: &wire::Resource| r.desc.width * u64::from(r.desc.height) * u64::from(r.desc.depth);
            which = self
                .frame
                .resources
                .iter()
                .filter(|r| {
                    r.desc.dimension != D3D12_RESOURCE_DIMENSION_BUFFER.0
                        && self.card_writes.contains(&r.id)
                        && texels(r) >= images.least
                })
                .map(|r| (r.id, 0))
                .collect();
        }
        std::fs::create_dir_all(&images.folder)?;
        for (id, sub) in which {
            let Some(at) = self.objects.get(&id).map(|o| o.index) else {
                say(format!("{id}: not there"));
                continue;
            };
            let r = &self.frame.resources[at];
            if r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0 {
                // A buffer: its bytes.
                if let Some(all) = self.contents_of(id, 0)? {
                    std::fs::write(images.folder.join(format!("{id:05}.bin")), &all)?;
                    say(format!("{}: {} bytes", self.called(id), all.len()));
                }
                continue;
            }
            if r.desc.samples[0] > 1 {
                say(format!("{id}: multisampled"));
                continue;
            }
            let (name, own) = (r.name.clone(), r.desc.format);
            let (f, _) = gpu::footprints(&self.device, &gpu::to_desc(&r.desc), sub, 1);
            let f = f[0].Footprint;
            let called = self.called(id);
            // The planes of depth formats come back as these.
            let format = if matches!(f.Format.0, 39 | 53 | 60) { f.Format.0 } else { own };
            let Some(bytes) = texel_bytes(format) else {
                say(format!("{called}.{sub}: format {format} is not shown"));
                continue;
            };
            let Some(all) = self.contents_of(id, sub)? else {
                continue;
            };
            let (mut least, mut most, mut sum) = ([f32::INFINITY; 4], [f32::NEG_INFINITY; 4], [0f64; 4]);
            let (mut zero, mut bad, mut n) = (0u64, 0u64, 0u64);
            let slice = f.RowPitch as usize * f.Height as usize;
            let mut raw = Vec::new();
            for y in 0..f.Height as usize * f.Depth as usize {
                let from = y * f.RowPitch as usize;
                let row = &all[from..from + f.Width as usize * bytes];
                if images.raw {
                    raw.extend_from_slice(row);
                }
                for t in row.chunks_exact(bytes) {
                    let v = texel(format, t);
                    n += 1;
                    if v.iter().any(|x| !x.is_finite()) {
                        bad += 1;
                        continue;
                    }
                    zero += u64::from(v[..3] == [0.0; 3]);
                    for c in 0..4 {
                        least[c] = least[c].min(v[c]);
                        most[c] = most[c].max(v[c]);
                        sum[c] += f64::from(v[c]);
                    }
                }
            }
            let mean = sum.map(|s| s / (n - bad).max(1) as f64);
            say(format!(
                "{called}.{sub}: {}x{}x{} least {least:.4?} mean {mean:.4?} greatest {most:.4?}, {:.1}% zero, {bad} not numbers",
                f.Width,
                f.Height,
                f.Depth,
                zero as f64 * 100.0 / n.max(1) as f64,
            ));
            let stem: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(40)
                .collect();
            let file = |end: String| images.folder.join(format!("{id:05}.{sub}_{stem}{end}"));
            if images.raw {
                std::fs::write(file(format!("_f{format}_{}x{}x{}.bin", f.Width, f.Height, f.Depth)), &raw)?;
            }
            // Values from 0 to 1 as they are, others bent so that the mean
            // is a middle grey. Slices of a 3D texture beside each other.
            let unit = most[..3].iter().all(|&m| m <= 1.0) && least[..3].iter().all(|&m| m >= 0.0);
            let grey = ((mean[0] + mean[1] + mean[2]) / 3.0).max(1e-9) as f32;
            let slices = f.Depth.clamp(1, 16);
            let step = (f.Width * slices).div_ceil(images.width.max(64)).max(1);
            let (w, h) = ((f.Width / step).max(1), (f.Height / step).max(1));
            let mut rgb = Vec::with_capacity((w * slices * h * 3) as usize);
            for y in 0..h as usize {
                for s in 0..slices as usize {
                    let z = s * f.Depth as usize / slices as usize;
                    for x in 0..w as usize {
                        let from = z * slice + y * step as usize * f.RowPitch as usize + x * step as usize * bytes;
                        let v = texel(format, &all[from..from + bytes]);
                        for c in &v[..3] {
                            let c = match c.max(0.0) {
                                _ if c.is_nan() => 1.0,
                                c if unit => c,
                                c => c / (c + grey),
                            };
                            rgb.push((c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8);
                        }
                    }
                }
            }
            std::fs::write(file(".png".into()), victory_gpu::replay::support::png(w * slices, h, &rgb))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain<T>(kind: i32, value: &T) -> wire::Part {
        // SAFETY: a value's own bytes, as the recorder's `plain` takes them.
        let bytes =
            unsafe { std::slice::from_raw_parts((&raw const *value).cast::<u8>(), size_of::<T>()) };
        wire::Part::Plain {
            kind,
            data: wire::Blob(bytes.to_vec()),
        }
    }

    #[test]
    fn a_pipelines_state_is_named() {
        let mut blend = D3D12_BLEND_DESC {
            IndependentBlendEnable: true.into(),
            ..Default::default()
        };
        blend.RenderTarget[0].RenderTargetWriteMask = 15;
        blend.RenderTarget[1] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: 7,
            ..Default::default()
        };
        for t in &mut blend.RenderTarget[2..] {
            t.RenderTargetWriteMask = 15;
        }
        let rasterizer = D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_BACK,
            FrontCounterClockwise: true.into(),
            DepthBias: -4,
            SlopeScaledDepthBias: 1.5,
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        let op = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_REPLACE,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        let depth = D3D12_DEPTH_STENCIL_DESC {
            DepthEnable: true.into(),
            DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ZERO,
            DepthFunc: D3D12_COMPARISON_FUNC_GREATER_EQUAL,
            StencilEnable: true.into(),
            StencilReadMask: 0xff,
            StencilWriteMask: 0x0f,
            FrontFace: op,
            BackFace: op,
        };
        let parts = [
            wire::Part::Root { root: 3 },
            plain(8, &blend),
            plain(9, &0xffff_fff0u32),
            plain(10, &rasterizer),
            plain(11, &depth),
            // Too short for its kind: left out.
            plain(10, &0u32),
            plain(16, &40u32),
        ];
        assert_eq!(
            state_lines(&parts),
            [
                "  blend alpha-to-coverage false independent true",
                "    rt1 blend true colour 5*src 1 6*dst, alpha 2*src 1 1*dst, logic false 0, mask 0x7",
                "  sample mask 0xfffffff0",
                "  rasterizer fill 3 cull 3 ccw true bias -4 0 1.5 clip true",
                "  depth true write 0 func 7 stencil true read 0xff write 0xf front [1, 1, 3, 8] back [1, 1, 3, 8]",
            ]
        );
    }

    #[test]
    fn one_blend_for_all_targets_is_named_once() {
        // Not independent: the first target's blend is every target's, and
        // what the others hold (here nothing: write mask 0) is not read.
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0].RenderTargetWriteMask = 15;
        assert_eq!(
            state_lines(&[plain(8, &blend)]),
            ["  blend alpha-to-coverage false independent false"]
        );
        blend.RenderTarget[0].RenderTargetWriteMask = 3;
        assert_eq!(
            state_lines(&[plain(8, &blend)]),
            [
                "  blend alpha-to-coverage false independent false",
                "    rt0 blend false colour 0*src 0 0*dst, alpha 0*src 0 0*dst, logic false 0, mask 0x3",
            ]
        );
    }

    #[test]
    fn the_later_forms_of_a_pipelines_state_are_named() {
        let rasterizer = D3D12_RASTERIZER_DESC2 {
            FillMode: D3D12_FILL_MODE_WIREFRAME,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthBias: 0.25,
            DepthBiasClamp: 2.0,
            ..Default::default()
        };
        let op = D3D12_DEPTH_STENCILOP_DESC1 {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_ZERO,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_EQUAL,
            StencilReadMask: 0x80,
            StencilWriteMask: 0,
        };
        let depth = D3D12_DEPTH_STENCIL_DESC2 {
            DepthFunc: D3D12_COMPARISON_FUNC_LESS,
            StencilEnable: true.into(),
            FrontFace: op,
            BackFace: op,
            ..Default::default()
        };
        let first = D3D12_RASTERIZER_DESC1 {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_FRONT,
            FrontCounterClockwise: true.into(),
            SlopeScaledDepthBias: -1.0,
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        assert_eq!(
            state_lines(&[plain(27, &first), plain(28, &rasterizer), plain(26, &depth)]),
            [
                "  rasterizer fill 3 cull 2 ccw true bias 0 0 -1 clip true",
                "  rasterizer fill 2 cull 1 ccw false bias 0.25 2 0 clip false",
                "  depth false write 0 func 2 stencil true front [1, 2, 1, 3] read 0x80 write 0x0 back [1, 2, 1, 3] read 0x80 write 0x0",
            ]
        );
    }

    #[test]
    fn a_pieces_dwords_are_counted_and_shown() {
        let mut all = Vec::new();
        for d in [0u32, 1.0f32.to_bits(), 0, 7] {
            all.extend(d.to_le_bytes());
        }
        // No window in the piece: the count alone.
        assert_eq!(piece_text(&all, 0x100, 0, 0x100), "2 of 4 dwords not zero");
        assert_eq!(
            piece_text(&all, 0x100, 0x110, 0x80),
            "2 of 4 dwords not zero"
        );
        // A window over its end, and one that starts before it.
        assert_eq!(
            piece_text(&all, 0x100, 0x104, 0x80),
            "2 of 4 dwords not zero; at 0x104+0xc: 2 of 3 not zero: 3f800000(1.0000) 00000000(0.0000) 00000007(0.0000)"
        );
        assert_eq!(
            piece_text(&all, 0x100, 0xf8, 0xc),
            "2 of 4 dwords not zero; at 0x100+0x4: 0 of 1 not zero: 00000000(0.0000)"
        );
        // A window of bytes takes in the dwords it touches; more than are
        // shown are counted.
        assert!(
            piece_text(&all, 0, 5, 2).ends_with("at 0x5+0x2: 1 of 1 not zero: 3f800000(1.0000)")
        );
        let long = vec![1u8; 4 * (SHOWN + 2)];
        assert!(piece_text(&long, 0, 0, u64::MAX).ends_with(" 01010101(0.0000) ... (2 more)"));
    }

    #[test]
    fn a_buffers_bytes_are_read_from_the_capture() {
        use wire::{Content, Delta, Desc, Place, Resource, Submit};
        let dir = tempfile::tempdir().unwrap();
        let resource = |id, dimension, name: &str| Resource {
            id,
            place: Place::Placed { heap: 0, offset: 0 },
            desc: Desc {
                dimension,
                alignment: 0,
                width: 0x40,
                height: 1,
                depth: 1,
                mips: 1,
                format: 0,
                samples: [1, 0],
                layout: 1,
                flags: 0,
            },
            made_in: 0,
            clear: None,
            state: vec![0],
            idle: false,
            late: false,
            name: name.into(),
        };
        let frame = Frame {
            adapter: "synthetic".into(),
            vendor: 0,
            device: 0,
            notes: vec![],
            heaps: vec![],
            resources: vec![
                resource(4, D3D12_RESOURCE_DIMENSION_BUFFER.0, "constants"),
                resource(5, D3D12_RESOURCE_DIMENSION_TEXTURE2D.0, "colour"),
            ],
            roots: vec![],
            codes: vec![],
            pipelines: vec![],
            signatures: vec![],
            descriptor_heaps: vec![],
            query_heaps: vec![],
            lists: vec![],
            submits: vec![
                Submit {
                    frame: 0,
                    lists: vec![],
                    deltas: vec![],
                    views: vec![],
                },
                Submit {
                    frame: 0,
                    lists: vec![],
                    deltas: vec![
                        Delta {
                            res: 9,
                            at: 0,
                            len: 4,
                            file: 0,
                        },
                        Delta {
                            res: 4,
                            at: 0x10,
                            len: 8,
                            file: 4,
                        },
                    ],
                    views: vec![],
                },
            ],
            contents: vec![
                Content {
                    res: 4,
                    first: 0,
                    count: 0,
                    len: 0x10,
                    file: 8,
                },
                Content {
                    res: 4,
                    first: 0x20,
                    count: 0,
                    len: 0x20,
                    file: ZERO,
                },
            ],
            presents: vec![],
        };
        frame.write(&dir.path().join("frame.bin")).unwrap();
        let mut contents = vec![0xee; 8];
        for d in [1u32, 0, 0, 2.0f32.to_bits()] {
            contents.extend(d.to_le_bytes());
        }
        std::fs::write(dir.path().join("contents.bin"), contents).unwrap();
        let mut deltas = vec![0xee; 4];
        deltas.extend(5u32.to_le_bytes());
        deltas.extend(0u32.to_le_bytes());
        std::fs::write(dir.path().join("deltas.bin"), &deltas).unwrap();
        let mut lines = Vec::new();
        bytes(
            dir.path(),
            &[(4, 0xc, 0x8), (5, 0, 0x80), (6, 0, 0x80)],
            &mut |line| lines.push(line.to_owned()),
        )
        .unwrap();
        assert_eq!(
            lines,
            [
                "#4 'constants' 0x40 bytes, Placed { heap: 0, offset: 0 }, idle false",
                "  at the frame's start 0x0+0x10: 2 of 4 dwords not zero; at 0xc+0x4: 1 of 1 not zero: 40000000(2.0000)",
                "  at the frame's start 0x20+0x20: 0 of 8 dwords not zero",
                "  by submission 1 the CPU's side 0x10+0x8: 1 of 2 dwords not zero; at 0x10+0x4: 1 of 1 not zero: 00000005(0.0000)",
                "#5 'colour' is a texture: --images shows what it holds",
                "#6 is not in the capture",
            ]
        );
        // A piece the file does not hold all of is said, not shown short.
        std::fs::write(dir.path().join("deltas.bin"), &deltas[..8]).unwrap();
        let e = bytes(dir.path(), &[(4, 0, 0x80)], &mut |_| {}).unwrap_err();
        assert!(e.to_string().contains("ends inside a piece"), "{e}");
    }

    #[test]
    fn texels() {
        assert_eq!(texel(10, &[0, 0x3c, 0, 0xc0, 0, 0, 0, 0x38]), [1.0, -2.0, 0.0, 0.5]);
        assert_eq!(texel(26, &(15u32 << 6 | 16 << 17 | 14 << 27).to_le_bytes()), [1.0, 2.0, 0.5, 1.0]);
        assert_eq!(texel(67, &(16u32 << 27 | 256).to_le_bytes()), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(texel(24, &(1023u32 << 10).to_le_bytes()), [0.0, 1.0, 0.0, 0.0]);
        assert!(texel(54, &[1, 0x7c])[0].is_nan());
    }
}
