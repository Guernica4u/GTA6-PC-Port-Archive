//! Texels that are not numbers or too large, and texels that differ between
//! identical runs: `--check`. Float textures the frame writes (render targets,
//! textures shaders write, copies' and clears' destinations) are counted on
//! the card by a small pass of ours, which reads a copy of the texture and
//! keeps a bit for each texel that was bad when it last looked (so only new
//! bad texels count), with a hash of the contents and a sum of the values of
//! each part of it. First after each list, several runs; then, in lists where
//! something turned up, after each command that may write the texture,
//! several runs again; then, where parts of a texture start to differ between
//! runs, those parts are copied out and compared with a tolerance.

use windows::core::s;

use super::*;

/// What to look for.
#[derive(Clone, Debug)]
pub struct Check {
    /// Runs of each step.
    pub runs: u32,
    /// Finite values larger than this in magnitude are bad.
    pub limit: f32,
    /// Texels differ between runs beyond `tolerance * max(|a|, |b|) + 1e-4`.
    pub tolerance: f32,
    /// Where the report goes (default: `check.txt` in the capture).
    pub report: Option<PathBuf>,
    /// Bad texels are made zero where a texture is first looked at, so that
    /// what makes them again shows (a frame that takes them over from the one
    /// before).
    pub clean: bool,
}

/// The pass's root signature and pipeline (in their own maps).
const PASS: u32 = u32::MAX - 6;
/// The copy of the texture the pass reads.
const COPY: u32 = u32::MAX - 0x800;
/// What the pass found, one record a point.
const RECORDS: u32 = u32::MAX - 0x801;
/// The bits of texels that were bad, of all textures.
const MASKS: u32 = u32::MAX - 0x802;
/// Read-back memory textures are copied to for the comparison.
const DUMP: u32 = u32::MAX - 0x803;

/// Words of a record: new texels not numbers, new huge ones, texels not
/// numbers, huge ones, all-zero ones, two hashes, the box of new bad ones
/// (least x, least row, greatest x, greatest row), the first new bad one
/// (row * width + x); from [`HEAD`] on, for each part of the texture (of a
/// grid of up to 64 by 64), the sum of its values on a log scale
/// (`log2(1 + |v|)` in 4096ths, with the sign; 2^20 for one not a number),
/// so that a part that starts to differ is seen where others differ already,
/// and differences in the last bits are not.
const HEAD: usize = 16;
/// Bytes the records of a plan may have: the grid is as fine as fits.
const BUDGET: u64 = 640 << 20;
/// In [`Point::command`]: the end of the list.
const END: u32 = u32::MAX;
/// The most points of a plan.
const MOST: usize = 150_000;
/// The most bytes copied out for the comparison.
const DUMPED: u64 = 1536 << 20;
/// The most textures copied out for it.
const COMPARED: usize = 600;

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=12, b0), UAV(u2), UAV(u0), UAV(u1)"
cbuffer Check : register(b0) {
    uint kind;      // 1: 32-bit floats, 2: 16-bit floats, 3: R11G11B10
    uint channels;
    uint texel;     // bytes
    uint pitch;     // bytes of a row
    uint width;
    uint rows;
    uint record;    // the point's number
    uint fresh;     // the bits before are not known; 2: bad texels made zero
    float limit;
    uint words;     // words of bits of a row
    uint grid;      // parts across and down
    uint stride;    // bytes of a record
};
#define HEAD 64     // bytes of a record before the parts' hashes
RWByteAddressBuffer texels : register(u2);
RWByteAddressBuffer records : register(u0);
RWByteAddressBuffer bits : register(u1);

groupshared uint sums[7];
groupshared uint least[3];
groupshared uint most[2];

// The class of a channel (1: not a number or infinite, 2: larger than the
// limit) of a form (0: 32-bit float, 1: 16-bit, 2 and 3: 6 and 5 bits of
// mantissa and no sign); its value on a log scale goes into `q`.
uint channel(uint b, uint form, inout int q) {
    float x;
    if (form == 0) {
        if (((b >> 23) & 255) == 255) { q += 1 << 20; return 1; }
        x = asfloat(b);
    } else if (form == 1) {
        b &= 0xffff;
        if (((b >> 10) & 31) == 31) { q += 1 << 20; return 1; }
        x = f16tof32(b);
    } else {
        uint m = form == 2 ? 6 : 5;
        uint e = (b >> m) & 31;
        if (e == 31) { q += 1 << 20; return 1; }
        float f = (float)(b & ((1u << m) - 1)) / (float)(1u << m);
        x = e == 0 ? f * exp2(-14.0) : (1.0 + f) * exp2((float)e - 15.0);
    }
    float l = log2(1.0 + min(abs(x), 65504.0)) * 4096.0;
    q += x < 0 ? -(int)l : (int)l;
    return abs(x) > limit ? 2 : 0;
}
uint mix(uint h, uint v) {
    h ^= v;
    h *= 0x9E3779B1u;
    h ^= h >> 15;
    h *= 0x85EBCA77u;
    h ^= h >> 13;
    return h;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID, uint flat : SV_GroupIndex) {
    if (flat < 7) sums[flat] = 0;
    if (flat < 3) least[flat] = 0xffffffff;
    if (flat < 2) most[flat] = 0;
    GroupMemoryBarrierWithGroupSync();
    uint nfNew = 0, hugeNew = 0, nf = 0, huge = 0, zero = 0, h1 = 0, h2 = 0;
    uint firstNew = 0xffffffff, lowX = 0xffffffff, highX = 0;
    if (id.x < words && id.y < rows) {
        uint at = (id.y * words + id.x) * 4;
        uint old = fresh != 0 ? 0 : bits.Load(at);
        uint now = 0;
        int q = 0;
        for (uint i = 0; i < 32; i++) {
            uint x = id.x * 32 + i;
            if (x >= width) break;
            uint a = id.y * pitch + x * texel;
            uint4 w = 0;
            if (texel == 2) {
                uint v = texels.Load(a & ~3u);
                w.x = (a & 2) != 0 ? v >> 16 : v & 0xffff;
            } else if (texel == 4) {
                w.x = texels.Load(a);
            } else if (texel == 8) {
                w.xy = texels.Load2(a);
            } else if (texel == 12) {
                w.xyz = texels.Load3(a);
            } else {
                w = texels.Load4(a);
            }
            uint c = 0;
            if (kind == 1) {
                c |= channel(w.x, 0, q);
                if (channels > 1) c |= channel(w.y, 0, q);
                if (channels > 2) c |= channel(w.z, 0, q);
                if (channels > 3) c |= channel(w.w, 0, q);
            } else if (kind == 2) {
                c |= channel(w.x, 1, q);
                if (channels > 1) c |= channel(w.x >> 16, 1, q);
                if (channels > 2) c |= channel(w.y, 1, q);
                if (channels > 3) c |= channel(w.y >> 16, 1, q);
            } else {
                c |= channel(w.x & 0x7ff, 2, q);
                c |= channel((w.x >> 11) & 0x7ff, 2, q);
                c |= channel(w.x >> 22, 3, q);
            }
            bool was = ((old >> i) & 1) != 0;
            if (c != 0 && fresh == 2) {
                // Made zero: the copy goes back into the texture.
                if (texel == 2) {
                    uint v = texels.Load(a & ~3u);
                    texels.Store(a & ~3u, v & ((a & 2) != 0 ? 0xffffu : 0xffff0000u));
                } else {
                    for (uint k = 0; k < texel; k += 4) texels.Store(a + k, 0);
                }
            } else if (c != 0) {
                now |= 1u << i;
            }
            if ((c & 1) != 0) {
                nf++;
            } else if (c != 0) {
                huge++;
            }
            if (c != 0 && !was) {
                if ((c & 1) != 0) nfNew++; else hugeNew++;
                firstNew = min(firstNew, id.y * width + x);
                lowX = min(lowX, x);
                highX = max(highX, x);
            }
            if ((w.x | w.y | w.z | w.w) == 0) zero++;
            uint t = mix(mix(mix(mix(mix(0x2545F491u + x, id.y), w.x), w.y), w.z), w.w);
            h1 += t;
            h2 += mix(t, 0xC2B2AE3Du);
        }
        bits.Store(at, now);
        uint part = (id.y * grid / rows) * grid + id.x * grid / words;
        records.InterlockedAdd(record * stride + HEAD + part * 4, asuint(q));
    }
    InterlockedAdd(sums[0], nfNew);
    InterlockedAdd(sums[1], hugeNew);
    InterlockedAdd(sums[2], nf);
    InterlockedAdd(sums[3], huge);
    InterlockedAdd(sums[4], zero);
    InterlockedAdd(sums[5], h1);
    InterlockedAdd(sums[6], h2);
    if (nfNew + hugeNew > 0) {
        InterlockedMin(least[0], lowX);
        InterlockedMin(least[1], id.y);
        InterlockedMin(least[2], firstNew);
        InterlockedMax(most[0], highX);
        InterlockedMax(most[1], id.y);
    }
    GroupMemoryBarrierWithGroupSync();
    if (flat == 0) {
        uint at = record * stride;
        if (sums[0] != 0) records.InterlockedAdd(at + 0, sums[0]);
        if (sums[1] != 0) records.InterlockedAdd(at + 4, sums[1]);
        if (sums[2] != 0) records.InterlockedAdd(at + 8, sums[2]);
        if (sums[3] != 0) records.InterlockedAdd(at + 12, sums[3]);
        if (sums[4] != 0) records.InterlockedAdd(at + 16, sums[4]);
        records.InterlockedAdd(at + 20, sums[5]);
        records.InterlockedAdd(at + 24, sums[6]);
        if (sums[0] + sums[1] != 0) {
            records.InterlockedMin(at + 28, least[0]);
            records.InterlockedMin(at + 32, least[1]);
            records.InterlockedMax(at + 36, most[0]);
            records.InterlockedMax(at + 40, most[1]);
            records.InterlockedMin(at + 44, least[2]);
        }
    }
}
"#;

/// The kind of float a format holds, for the pass: kind, channels, bytes.
fn float_kind(format: i32) -> Option<(u32, u32, u32)> {
    Some(match format {
        2 => (1, 4, 16),
        6 => (1, 3, 12),
        10 => (2, 4, 8),
        16 => (1, 2, 8),
        26 => (3, 3, 4),
        34 => (2, 2, 4),
        41 => (1, 1, 4),
        54 => (2, 1, 2),
        _ => return None,
    })
}

/// The typeless format of a float format's family.
fn typeless(format: i32) -> i32 {
    match format {
        2 => 1,
        6 => 5,
        10 => 9,
        16 => 15,
        34 => 33,
        41 => 39,
        54 => 53,
        f => f,
    }
}

/// A texture's subresource that is looked at.
#[derive(Clone, Copy, Debug)]
struct Target {
    res: u32,
    sub: u32,
    format: i32,
    kind: (u32, u32, u32),
    foot: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    total: u64,
    /// Where its bits lie in [`MASKS`].
    bits: u64,
    words: u32,
}

impl Target {
    fn rows(&self) -> u32 {
        self.foot.Footprint.Height * self.foot.Footprint.Depth
    }

    /// The box of texels (`x0, y0, x1, y1`) of the parts set in `parts`; of
    /// a texture of more than one slice all of it.
    fn box_of(&self, parts: &[u64], grid: u32) -> [u32; 4] {
        let f = self.foot.Footprint;
        if f.Depth > 1 {
            return [0, 0, f.Width, f.Height];
        }
        let (words, rows) = (self.words.max(1), self.rows().max(1));
        let mut b = [u32::MAX, u32::MAX, 0, 0];
        for p in 0..grid * grid {
            if parts[p as usize / 64] >> (p % 64) & 1 == 0 {
                continue;
            }
            let (px, py) = (p % grid, p / grid);
            let x0 = (px * words).div_ceil(grid) * 32;
            let x1 = (((px + 1) * words).div_ceil(grid) * 32).min(f.Width);
            let y0 = (py * rows).div_ceil(grid);
            let y1 = ((py + 1) * rows).div_ceil(grid).min(rows);
            b = [b[0].min(x0), b[1].min(y0), b[2].max(x1), b[3].max(y1)];
        }
        if b[0] >= b[2] || b[1] >= b[3] {
            return [0, 0, f.Width, f.Height];
        }
        b
    }

    /// Width, height and row pitch of a box copied out.
    fn dump_shape(&self, b: [u32; 4]) -> (u32, u32, u32) {
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        (w, h, (w * self.kind.2).next_multiple_of(256))
    }

    fn dump_size(&self, b: [u32; 4]) -> u64 {
        let (_, h, pitch) = self.dump_shape(b);
        u64::from(pitch) * u64::from(h) * u64::from(self.foot.Footprint.Depth)
    }

    /// A texel's place from its row and column.
    fn place(&self, x: u32, row: u32) -> (u32, u32, u32) {
        let h = self.foot.Footprint.Height.max(1);
        (x, row % h, row / h)
    }
}

/// A place the pass looks.
#[derive(Clone, Copy, Debug)]
struct Point {
    list: u32,
    /// The command after which it looks; [`END`]: the list's end.
    command: u32,
    target: usize,
    /// The pipeline of the command (`NONE`: not a shader's).
    pso: u32,
    /// Before the texture's first write that is looked at: what was there.
    before: bool,
}

/// The frame with the pass after commands.
struct Plan {
    submits: Vec<Vec<Vec<Cmd>>>,
    points: Vec<Point>,
    targets: Vec<Target>,
    /// Points whose texture is also copied out (of it the box `x0, y0, x1,
    /// y1`), and where to.
    dumps: Vec<(usize, u64, [u32; 4])>,
    dumped: u64,
    limit: f32,
    clean: bool,
    /// Parts across and down, and words of a record.
    grid: u32,
    stride: usize,
    /// Points left out as there were too many.
    over: usize,
}

/// One run's results.
struct Ran {
    /// [`Plan::stride`] words a point.
    records: Vec<u32>,
    dump: Vec<u8>,
    picture: Option<String>,
}

/// A point over all runs.
#[derive(Clone, Debug, Default)]
struct Seen {
    /// New bad texels (the most of the runs): not numbers, huge.
    nf: u32,
    huge: u32,
    /// Bad texels after it (the most of the runs).
    bad: u32,
    /// The runs counted other numbers of new bad texels.
    varies: bool,
    /// The contents differ between runs.
    differs: bool,
    /// The parts that differ between runs.
    parts: Vec<u64>,
    /// Where new bad texels are: the first, and the box.
    first: Option<(u32, u32, u32)>,
    span: Option<[u32; 4]>,
}

/// What the comparison found of a point.
#[derive(Clone, Debug, Default)]
struct Unstable {
    texels: u64,
    /// The texel that differs most: place and both values.
    example: Option<((u32, u32, u32), String, String)>,
    span: Option<[u32; 4]>,
}

/// The program's name in the title's container (`<name>_<hash>_Wrapped`).
fn program_name(bytes: &[u8]) -> Option<String> {
    let tail = b"_Wrapped";
    let end = bytes.windows(tail.len()).position(|w| w == tail)?;
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let start = bytes[..end]
        .iter()
        .rposition(|&b| !ident(b))
        .map_or(0, |p| p + 1);
    let name = std::str::from_utf8(&bytes[start..end]).ok()?;
    let name = match name.rsplit_once('_') {
        Some((n, h)) if h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()) => n,
        _ => name,
    };
    (!name.is_empty()).then(|| name.to_owned())
}

/// A float from a small one's bits (5 bits of exponent, `mantissa` of
/// mantissa); NaN for the largest exponent with a mantissa.
fn small(bits: u32, mantissa: u32) -> f32 {
    let e = bits >> mantissa & 31;
    let m = (bits & ((1 << mantissa) - 1)) as f32 / (1u32 << mantissa) as f32;
    match e {
        0 => m * 2f32.powi(-14),
        31 if m == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        e => (1.0 + m) * 2f32.powi(e as i32 - 15),
    }
}

fn half(h: u16) -> f32 {
    let v = small(u32::from(h & 0x7FFF), 10);
    if h >> 15 != 0 { -v } else { v }
}

/// A texel's channels.
fn channels(kind: (u32, u32, u32), b: &[u8]) -> [f32; 4] {
    let word = |i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    let short = |i: usize| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
    let mut out = [0.0; 4];
    for (c, v) in out.iter_mut().enumerate().take(kind.1 as usize) {
        *v = match kind.0 {
            1 => f32::from_bits(word(c)),
            2 => half(short(c)),
            _ => match c {
                0 => small(word(0) & 0x7FF, 6),
                1 => small(word(0) >> 11 & 0x7FF, 6),
                _ => small(word(0) >> 22, 5),
            },
        };
    }
    out
}

/// How far two texels lie apart: none if within the tolerance.
fn apart(a: &[f32; 4], b: &[f32; 4], n: usize, tolerance: f32) -> Option<f32> {
    let mut most: Option<f32> = None;
    for c in 0..n {
        let (x, y) = (a[c], b[c]);
        let d = match (x.is_finite(), y.is_finite()) {
            (true, true) => {
                let d = (x - y).abs();
                if d <= tolerance * x.abs().max(y.abs()) + 1e-4 {
                    continue;
                }
                d
            }
            (false, false) => continue,
            _ => f32::INFINITY,
        };
        most = Some(most.map_or(d, |m: f32| m.max(d)));
    }
    most
}

fn grow(span: &mut Option<[u32; 4]>, x: u32, y: u32) {
    let s = span.get_or_insert([x, y, x, y]);
    *s = [s[0].min(x), s[1].min(y), s[2].max(x), s[3].max(y)];
}

impl Player {
    /// Looks for bad and unstable texels and says by which commands they
    /// came; the report also goes to a file.
    pub fn check_texels(
        &mut self,
        o: &Options,
        c: &Check,
        say: &mut dyn FnMut(String),
    ) -> Result<()> {
        let began = Instant::now();
        let mut text = String::new();
        let mut line = |t: String, text: &mut String| {
            text.push_str(&t);
            text.push('\n');
            say(t);
        };
        self.set_merging(o.merge)?;
        let mut report = Report {
            notes: self.notes.clone(),
            ..Default::default()
        };
        let submits = self.edited(o, &mut report, &[]);
        self.make_pass()?;
        let runs = c.runs.max(2);
        let formats = self.view_formats();
        line(
            format!(
                "check: {runs} runs a step; bad: not a number, infinite, or larger than {} in magnitude; differing: by more than {} of the larger value",
                c.limit, c.tolerance
            ),
            &mut text,
        );
        // After each list.
        let at = Instant::now();
        let first = self.plan(
            &submits,
            c.limit,
            c.clean,
            &formats,
            &HashMap::new(),
            &HashMap::new(),
        );
        let ran = self.run_plan(o, &first, runs)?;
        let seen = digest(&first, &ran, c.tolerance);
        let mut refine: HashMap<u32, HashSet<usize>> = HashMap::new();
        let new = new_parts(&first, &seen);
        for ((p, s), new) in first.points.iter().zip(&seen).zip(&new) {
            if p.before {
                continue;
            }
            if s.nf + s.huge > 0 || s.bad > 0 || new.iter().any(|&w| w != 0) {
                refine.entry(p.list).or_default().insert(p.target);
            }
        }
        line(
            format!(
                "after each list: {} points on {} float textures, {:.1} s for {runs} runs; {} lists to look into, {} textures in them",
                first.points.len(),
                first.targets.len(),
                at.elapsed().as_secs_f64(),
                refine.len(),
                refine.values().map(HashSet::len).sum::<usize>()
            ),
            &mut text,
        );
        line(
            format!("  pictures of the runs: {}", pictures(&ran)),
            &mut text,
        );
        drop(ran);
        // After each command of those lists.
        let at = Instant::now();
        let second = self.plan(
            &submits,
            c.limit,
            c.clean,
            &formats,
            &refine,
            &HashMap::new(),
        );
        let ran = self.run_plan(o, &second, runs)?;
        let seen = digest(&second, &ran, c.tolerance);
        line(
            format!(
                "after the commands of those: {} points ({} after commands), {:.1} s for {runs} runs{}",
                second.points.len(),
                second
                    .points
                    .iter()
                    .filter(|p| p.command != END && !p.before)
                    .count(),
                at.elapsed().as_secs_f64(),
                match second.over {
                    0 => String::new(),
                    n => format!("; {n} points left out (too many)"),
                }
            ),
            &mut text,
        );
        line(
            format!("  pictures of the runs: {}", pictures(&ran)),
            &mut text,
        );
        drop(ran);
        // Where parts of a texture start to differ between runs: those with
        // the most parts are compared.
        let new = new_parts(&second, &seen);
        let starts: Vec<usize> = (0..new.len())
            .filter(|&i| new[i].iter().any(|&w| w != 0))
            .collect();
        let mut chosen = HashMap::new();
        let mut bytes = 0;
        for &i in &starts {
            let t = &second.targets[second.points[i].target];
            let part = t.box_of(&new[i], second.grid);
            let size = t.dump_size(part);
            if chosen.len() < COMPARED && bytes + size <= DUMPED {
                bytes += size.next_multiple_of(512);
                chosen.insert(i, part);
            }
        }
        let mut unstable: HashMap<usize, Unstable> = HashMap::new();
        if !chosen.is_empty() {
            let at = Instant::now();
            let third = self.plan(&submits, c.limit, c.clean, &formats, &refine, &chosen);
            let ran = self.run_plan(o, &third, runs)?;
            for &(i, offset, part) in &third.dumps {
                let t = &third.targets[third.points[i].target];
                let mut u = Unstable::default();
                for other in &ran[1..] {
                    let found = compare(
                        t,
                        &ran[0].dump,
                        &other.dump,
                        offset,
                        part,
                        c.tolerance,
                        &new[i],
                        third.grid,
                    );
                    if found.texels > u.texels {
                        u = found;
                    }
                }
                unstable.insert(i, u);
            }
            line(
                format!(
                    "{} textures copied out where they start to differ ({} MB), {:.1} s for {runs} runs",
                    third.dumps.len(),
                    third.dumped >> 20,
                    at.elapsed().as_secs_f64()
                ),
                &mut text,
            );
        }
        for l in self.findings(&second, &seen, &starts, &new, &unstable) {
            line(l, &mut text);
        }
        line(
            format!("checked in {:.1} s", began.elapsed().as_secs_f64()),
            &mut text,
        );
        for n in report.notes {
            line(format!("note: {n}"), &mut text);
        }
        let path = c
            .report
            .clone()
            .unwrap_or_else(|| self.folder.join("check.txt"));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, &text)?;
        say(format!("report: {}", path.display()));
        Ok(())
    }

    /// The pass, by [`PASS`].
    fn make_pass(&mut self) -> Result<()> {
        let code = compile(SOURCE, s!("main"), s!("cs_5_1"))?;
        // SAFETY: the root signature is inside the shader; plain creations.
        let (root, pso) = unsafe {
            let root: ID3D12RootSignature = self.device.CreateRootSignature(0, &code)?;
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            };
            let pso: ID3D12PipelineState = self.device.CreateComputePipelineState(&desc)?;
            (root, pso)
        };
        self.roots.insert(PASS, root);
        self.pipelines.insert(PASS, pso);
        Ok(())
    }

    /// Float formats views of textures have (of typeless textures).
    fn view_formats(&self) -> HashMap<u32, i32> {
        let mut out = HashMap::new();
        let slots = self
            .frame
            .descriptor_heaps
            .iter()
            .flat_map(|h| h.runs.iter().map(|r| &r.2))
            .chain(
                self.frame
                    .submits
                    .iter()
                    .flat_map(|s| s.views.iter().map(|v| &v.2)),
            );
        for s in slots {
            if s.described == 0 || !matches!(s.kind, slot::RTV | slot::UAV | slot::SRV) {
                continue;
            }
            let format = i32::from_le_bytes([s.desc[0], s.desc[1], s.desc[2], s.desc[3]]);
            if float_kind(format).is_some() {
                out.entry(s.res).or_insert(format);
            }
        }
        out
    }

    /// The target of a texture's subresource, made the first time.
    fn target_of(
        &self,
        res: u32,
        sub: u32,
        view: i32,
        formats: &HashMap<u32, i32>,
        targets: &mut Vec<Target>,
        known: &mut HashMap<(u32, u32), Option<usize>>,
    ) -> Option<usize> {
        if let Some(t) = known.get(&(res, sub)) {
            return *t;
        }
        let made = (|| {
            let r = self.texture(res)?;
            if r.desc.flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 != 0 {
                return None;
            }
            let own = r.desc.format;
            let format = [view, own, formats.get(&res).copied().unwrap_or(0)]
                .into_iter()
                .find(|&f| float_kind(f).is_some() && (f == own || typeless(f) == own))?;
            let kind = float_kind(format)?;
            let (f, total) = gpu::footprints(&self.device, &gpu::to_desc(&r.desc), sub, 1);
            if total == 0 || total > 512 << 20 {
                return None;
            }
            let words = f[0].Footprint.Width.div_ceil(32);
            let bits = targets.last().map_or(0, |t: &Target| {
                (t.bits + u64::from(t.words) * u64::from(t.rows()) * 4).next_multiple_of(256)
            });
            targets.push(Target {
                res,
                sub,
                format,
                kind,
                foot: f[0],
                total,
                bits,
                words,
            });
            Some(targets.len() - 1)
        })();
        known.insert((res, sub), made);
        made
    }

    /// The frame's lists with the pass after each list (for each texture the
    /// list may write), and in the lists of `refine` after each command that
    /// may write those textures; `dump`: points whose texture is copied out.
    fn plan(
        &self,
        submits: &[Vec<Vec<Cmd>>],
        limit: f32,
        clean: bool,
        formats: &HashMap<u32, i32>,
        refine: &HashMap<u32, HashSet<usize>>,
        dump: &HashMap<usize, [u32; 4]>,
    ) -> Plan {
        let dispatching: HashSet<u32> = self
            .frame
            .signatures
            .iter()
            .filter(|s| {
                s.args
                    .iter()
                    .any(|a| a[0] == D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH.0 as u32)
            })
            .map(|s| s.id)
            .collect();
        // Float textures shaders may write.
        let writable: Vec<u32> = self
            .frame
            .resources
            .iter()
            .filter(|r| {
                r.desc.dimension != D3D12_RESOURCE_DIMENSION_BUFFER.0
                    && r.desc.flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0
                    && self.texture(r.id).is_some()
                    && (float_kind(r.desc.format).is_some() || formats.contains_key(&r.id))
            })
            .map(|r| r.id)
            .collect();
        let mut plan = Plan {
            submits: Vec::new(),
            points: Vec::new(),
            targets: Vec::new(),
            dumps: Vec::new(),
            dumped: 0,
            limit,
            clean: false,
            grid: 1,
            stride: HEAD + 1,
            over: 0,
        };
        plan.clean = clean;
        let mut known = HashMap::new();
        let mut states = self.start_states();
        // Targets looked at since they last became the ones in use.
        let mut seen: HashSet<usize> = HashSet::new();
        let mut here = 0u32;
        for lists in submits {
            let mut out_lists = Vec::new();
            for cmds in lists {
                let refined = refine.get(&here);
                let mut out = Vec::with_capacity(cmds.len());
                let mut touched: Vec<usize> = Vec::new();
                let mut pso = NONE;
                let mut colors: Vec<Slot> = Vec::new();
                // What the compute side has bound, as `translate` keeps it.
                let mut compute: Vec<Cmd> = Vec::new();
                for (n, c) in cmds.iter().enumerate() {
                    match c {
                        Cmd::Pipeline { pso: id } => pso = *id,
                        Cmd::Targets { colors: all, .. } => colors = all.clone(),
                        _ => {}
                    }
                    let mut writes: Vec<usize> = Vec::new();
                    let mut target = |res, sub, view, plan: &mut Plan| {
                        let t =
                            self.target_of(res, sub, view, formats, &mut plan.targets, &mut known);
                        if let Some(t) = t
                            && !writes.contains(&t)
                        {
                            writes.push(t);
                        }
                    };
                    let dispatches = matches!(c, Cmd::Dispatch { .. })
                        || matches!(c, Cmd::Indirect { signature, .. } if dispatching.contains(signature));
                    if c.runs_shaders() {
                        if !dispatches {
                            for s in &colors {
                                if let Some((sub, _, _, format)) = self.seen_by(s) {
                                    target(s.res, sub, format, &mut plan);
                                }
                            }
                        }
                        for &id in &writable {
                            let Some(all) = states.get(id) else { continue };
                            if !self.in_use(&states, id) {
                                continue;
                            }
                            for (sub, st) in all.iter().enumerate().take(16) {
                                if st & UNORDERED_ACCESS != 0 {
                                    let sub = if all.len() == 1 { 0 } else { sub as u32 };
                                    target(id, sub, 0, &mut plan);
                                }
                            }
                        }
                    }
                    match c {
                        Cmd::CopyTexture {
                            dst: Loc::Sub { res, sub },
                            ..
                        } => target(*res, *sub, 0, &mut plan),
                        Cmd::CopyResource { dst, .. } => target(*dst, 0, 0, &mut plan),
                        Cmd::Resolve { dst, dst_sub, .. }
                        | Cmd::ResolveRegion { dst, dst_sub, .. } => {
                            target(*dst, *dst_sub, 0, &mut plan)
                        }
                        Cmd::ClearTarget { view, .. } => {
                            if let Some((sub, _, _, format)) = self.seen_by(view) {
                                target(view.res, sub, format, &mut plan);
                            }
                        }
                        _ => {}
                    }
                    for &t in &writes {
                        if seen.insert(t) {
                            self.look(
                                &mut plan,
                                &mut out,
                                &states,
                                &compute,
                                dump,
                                Point {
                                    list: here,
                                    command: n as u32,
                                    target: t,
                                    pso: NONE,
                                    before: true,
                                },
                            );
                        }
                    }
                    out.push(c.clone());
                    let mut all = Vec::new();
                    states::changes(c, &mut all);
                    for change in &all {
                        states.change(change);
                        if change.alias {
                            seen.retain(|&t| plan.targets[t].res != change.res);
                        }
                    }
                    match c {
                        Cmd::RootSignature {
                            graphics: false, ..
                        } => {
                            compute.retain(|c| matches!(c, Cmd::Pipeline { .. }));
                            compute.push(c.clone());
                        }
                        Cmd::Pipeline { .. } => {
                            compute.retain(|c| !matches!(c, Cmd::Pipeline { .. }));
                            compute.push(c.clone());
                        }
                        Cmd::Table {
                            graphics: false, ..
                        }
                        | Cmd::Constants {
                            graphics: false, ..
                        }
                        | Cmd::RootView {
                            graphics: false, ..
                        } => compute.push(c.clone()),
                        _ => {}
                    }
                    for &t in &writes {
                        if !touched.contains(&t) {
                            touched.push(t);
                        }
                        if refined.is_some_and(|r| r.contains(&t)) {
                            let pso = if c.runs_shaders() { pso } else { NONE };
                            self.look(
                                &mut plan,
                                &mut out,
                                &states,
                                &compute,
                                dump,
                                Point {
                                    list: here,
                                    command: n as u32,
                                    target: t,
                                    pso,
                                    before: false,
                                },
                            );
                        }
                    }
                }
                for t in touched {
                    if self.in_use(&states, plan.targets[t].res) {
                        self.look(
                            &mut plan,
                            &mut out,
                            &states,
                            &[],
                            dump,
                            Point {
                                list: here,
                                command: END,
                                target: t,
                                pso: NONE,
                                before: false,
                            },
                        );
                    }
                }
                out_lists.push(out);
                here += 1;
            }
            states.decay();
            plan.submits.push(out_lists);
        }
        let points = plan.points.len().max(1) as u64;
        plan.grid = [64u32, 32, 16, 8, 4]
            .into_iter()
            .find(|&g| points * (HEAD as u64 + u64::from(g * g)) * 4 <= BUDGET)
            .unwrap_or(1);
        plan.stride = HEAD + (plan.grid * plan.grid) as usize;
        let (grid, stride) = (plan.grid, plan.stride as u32 * 4);
        for cmds in plan.submits.iter_mut().flatten() {
            let mut ours = false;
            for c in cmds.iter_mut() {
                match c {
                    Cmd::Pipeline { pso } => ours = *pso == PASS,
                    Cmd::Constants {
                        graphics: false,
                        values,
                        ..
                    } if ours && values.len() == 12 => {
                        values[10] = grid;
                        values[11] = stride;
                    }
                    _ => {}
                }
            }
        }
        plan
    }

    /// Adds the pass on a texture (and its copy out) to `out`, then binds
    /// again what the compute side had bound.
    fn look(
        &self,
        plan: &mut Plan,
        out: &mut Vec<Cmd>,
        states: &States,
        compute: &[Cmd],
        dump: &HashMap<usize, [u32; 4]>,
        point: Point,
    ) {
        if plan.points.len() >= MOST {
            plan.over += 1;
            return;
        }
        let index = plan.points.len();
        let t = plan.targets[point.target];
        let fresh = match (point.before, plan.clean) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        };
        plan.points.push(point);
        let all = states.get(t.res).unwrap_or(vec![COMMON]);
        let state = all
            .get(t.sub as usize)
            .or(all.first())
            .copied()
            .unwrap_or(COMMON);
        let moved = |res, before: u32, after: u32| Barrier::Transition {
            flags: 0,
            res,
            sub: ALL,
            before: before as i32,
            after: after as i32,
        };
        let (mut to, mut back) = (Vec::new(), Vec::new());
        if state & COPY_SOURCE == 0 {
            let sub = |before: u32, after: u32| Barrier::Transition {
                flags: 0,
                res: t.res,
                sub: t.sub,
                before: before as i32,
                after: after as i32,
            };
            to.push(sub(state, COPY_SOURCE));
            back.push(sub(COPY_SOURCE, state));
        }
        to.push(moved(COPY, COMMON, COPY_DEST));
        out.push(Cmd::Barriers { all: to });
        let f = t.foot.Footprint;
        let placed = |res, offset| Loc::Placed {
            res,
            offset,
            format: f.Format.0,
            size: [f.Width, f.Height, f.Depth],
            pitch: f.RowPitch,
        };
        let copy = |dst| Cmd::CopyTexture {
            dst,
            at: [0; 3],
            src: Loc::Sub {
                res: t.res,
                sub: t.sub,
            },
            part: None,
        };
        out.push(copy(placed(COPY, 0)));
        if let Some(&part) = dump.get(&index) {
            plan.dumps.push((index, plan.dumped, part));
            let (w, h, pitch) = t.dump_shape(part);
            out.push(Cmd::CopyTexture {
                dst: Loc::Placed {
                    res: DUMP,
                    offset: plan.dumped,
                    format: f.Format.0,
                    size: [w, h, f.Depth],
                    pitch,
                },
                at: [0; 3],
                src: Loc::Sub {
                    res: t.res,
                    sub: t.sub,
                },
                part: Some([part[0], part[1], 0, part[2], part[3], f.Depth]),
            });
            plan.dumped += t.dump_size(part).next_multiple_of(512);
        }
        back.extend([
            moved(COPY, COPY_DEST, UNORDERED_ACCESS),
            moved(RECORDS, COMMON, UNORDERED_ACCESS),
            moved(MASKS, COMMON, UNORDERED_ACCESS),
        ]);
        out.push(Cmd::Barriers { all: back });
        let at = |res, offset| Va::At { res, offset };
        let view = |kind, param, va| Cmd::RootView {
            graphics: false,
            kind,
            param,
            va,
        };
        out.extend([
            Cmd::RootSignature {
                graphics: false,
                root: PASS,
            },
            Cmd::Pipeline { pso: PASS },
            Cmd::Constants {
                graphics: false,
                param: 0,
                offset: 0,
                values: vec![
                    t.kind.0,
                    t.kind.1,
                    t.kind.2,
                    f.RowPitch,
                    f.Width,
                    t.rows(),
                    index as u32,
                    fresh,
                    plan.limit.to_bits(),
                    t.words,
                    0, // the grid and the stride: when it is run
                    0,
                ],
            },
            view(slot::UAV, 1, at(COPY, 0)),
            view(slot::UAV, 2, at(RECORDS, 0)),
            view(slot::UAV, 3, at(MASKS, t.bits)),
            Cmd::Dispatch {
                groups: [t.words.div_ceil(8), t.rows().div_ceil(8), 1],
            },
        ]);
        let mut done = vec![
            moved(RECORDS, UNORDERED_ACCESS, COMMON),
            moved(MASKS, UNORDERED_ACCESS, COMMON),
        ];
        if fresh == 2 {
            // The copy, its bad texels made zero, back into the texture.
            let sub = |before: u32, after: u32| Barrier::Transition {
                flags: 0,
                res: t.res,
                sub: t.sub,
                before: before as i32,
                after: after as i32,
            };
            let moves = state != COPY_DEST;
            done.push(moved(COPY, UNORDERED_ACCESS, COPY_SOURCE));
            if moves {
                done.push(sub(state, COPY_DEST));
            }
            out.push(Cmd::Barriers { all: done });
            out.push(Cmd::CopyTexture {
                dst: Loc::Sub {
                    res: t.res,
                    sub: t.sub,
                },
                at: [0; 3],
                src: placed(COPY, 0),
                part: None,
            });
            done = vec![moved(COPY, COPY_SOURCE, COMMON)];
            if moves {
                done.push(sub(COPY_DEST, state));
            }
        } else {
            done.push(moved(COPY, UNORDERED_ACCESS, COMMON));
        }
        out.push(Cmd::Barriers { all: done });
        out.extend(compute.iter().cloned());
    }

    /// Runs a plan `runs` times; what each run found.
    fn run_plan(&mut self, o: &Options, plan: &Plan, runs: u32) -> Result<Vec<Ran>> {
        let n = plan.points.len().max(1);
        let size = (n * plan.stride * 4) as u64;
        let copy = plan
            .targets
            .iter()
            .map(|t| t.total)
            .max()
            .unwrap_or(0)
            .max(256);
        let masks = plan.targets.last().map_or(256, |t| {
            t.bits + u64::from(t.words) * u64::from(t.rows()) * 4 + 256
        });
        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let made = [
            (
                COPY,
                gpu::buffer(&self.device, D3D12_HEAP_TYPE_DEFAULT, copy, uav)?.0,
            ),
            (
                RECORDS,
                gpu::buffer(&self.device, D3D12_HEAP_TYPE_DEFAULT, size, uav)?.0,
            ),
            (
                MASKS,
                gpu::buffer(&self.device, D3D12_HEAP_TYPE_DEFAULT, masks, uav)?.0,
            ),
        ];
        let (dump, dump_data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_READBACK,
            plan.dumped.max(256),
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        for (id, res) in made.into_iter().chain([(DUMP, dump)]) {
            // SAFETY: a live buffer.
            let va = unsafe { res.GetGPUVirtualAddress() };
            let object = Object {
                res,
                va,
                index: 0,
                subs: 1,
            };
            self.objects.insert(id, object);
        }
        let (start, start_data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_UPLOAD,
            size,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        let (back, back_data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_READBACK,
            size,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        let mut first = vec![0u32; plan.stride];
        first[7] = u32::MAX;
        first[8] = u32::MAX;
        first[11] = u32::MAX;
        let words: Vec<u32> = (0..n).flat_map(|_| first.iter().copied()).collect();
        // SAFETY: a mapping of as many bytes.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), start_data.cast(), words.len()) };
        let built = self.build(&plan.submits, o)?;
        let records = self.objects[&RECORDS].res.clone();
        let mut out = Vec::new();
        for _ in 0..runs {
            self.restore(o.restore)?;
            self.worker.run(|list| {
                // SAFETY: an open list; live buffers in the common state.
                unsafe { list.CopyBufferRegion(&records, 0, &start, 0, size) };
            })?;
            self.fresh = false;
            self.send(&built, o)?;
            self.worker.run(|list| {
                // SAFETY: as above.
                unsafe { list.CopyBufferRegion(&back, 0, &records, 0, size) };
            })?;
            // SAFETY: the mapping; the copy into it has run.
            let records =
                unsafe { std::slice::from_raw_parts(back_data.cast::<u32>(), n * plan.stride) }
                    .to_vec();
            let dump = if plan.dumped > 0 {
                // SAFETY: the mapping; the copies into it have run.
                unsafe { std::slice::from_raw_parts(dump_data, plan.dumped as usize) }.to_vec()
            } else {
                Vec::new()
            };
            let picture = self.picture_now()?.map(|p| p.2);
            out.push(Ran {
                records,
                dump,
                picture,
            });
        }
        for id in [COPY, RECORDS, MASKS, DUMP] {
            self.objects.remove(&id);
        }
        Ok(out)
    }

    /// The names of a pipeline's shaders: of the stage that writes (pixel or
    /// compute) first, by the hash the runtime names them by, with the
    /// program's name where the title's container has one.
    fn writer(&self, pso: u32, names: &mut HashMap<String, Option<String>>) -> (String, String) {
        let Some(p) = self.frame.pipelines.iter().find(|p| p.id == pso) else {
            return (format!("pipeline {pso}"), String::new());
        };
        let mut best: Option<(u8, String)> = None;
        for part in &p.parts {
            if let wire::Part::Code { kind, blob } = part
                && let Some(hash) = title_hash(p, *blob)
            {
                let rank = match D3D12_PIPELINE_STATE_SUBOBJECT_TYPE(*kind) {
                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS
                    | D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS => 0,
                    _ => 1,
                };
                if best.as_ref().is_none_or(|b| rank < b.0) {
                    best = Some((rank, hash.to_owned()));
                }
            }
        }
        let Some((_, hash)) = best else {
            let name = if p.name.is_empty() {
                "unnamed"
            } else {
                &p.name
            };
            return (format!("pipeline {pso} {name}"), String::new());
        };
        let containers = self.folder.with_file_name("containers");
        let name = names
            .entry(hash.clone())
            .or_insert_with(|| {
                let bytes = std::fs::read(containers.join(format!("{hash}.cdxil"))).ok()?;
                program_name(&bytes)
            })
            .clone()
            .unwrap_or_default();
        (hash, name)
    }

    fn target_text(&self, t: &Target) -> String {
        let f = t.foot.Footprint;
        let size = match f.Depth {
            1 => format!("{}x{}", f.Width, f.Height),
            d => format!("{}x{}x{d}", f.Width, f.Height),
        };
        let sub = if t.sub > 0 {
            format!(" sub {}", t.sub)
        } else {
            String::new()
        };
        format!("#{} {size} f{}{sub}", t.res, t.format)
    }

    /// The report: points with new bad texels, points where parts of
    /// textures start to differ, the textures whose last contents differ,
    /// and a summary by shader.
    fn findings(
        &self,
        plan: &Plan,
        seen: &[Seen],
        starts: &[usize],
        new: &[Vec<u64>],
        unstable: &HashMap<usize, Unstable>,
    ) -> Vec<String> {
        #[derive(Default)]
        struct Sum {
            name: String,
            bad: u64,
            /// Of it, in textures that held such values before.
            kept: u64,
            unstable: u64,
            differs: u32,
            /// Places where the runs made other numbers of bad texels.
            varies: u32,
            first: Option<String>,
            targets: Vec<String>,
            example: Option<String>,
        }
        fn sum_of(
            sums: &mut BTreeMap<String, Sum>,
            key: String,
            name: String,
            first: String,
            target: String,
        ) -> &mut Sum {
            let s = sums.entry(key).or_default();
            s.name = name;
            s.first.get_or_insert(first);
            if !s.targets.contains(&target) {
                s.targets.push(target);
            }
            s
        }
        let mut out = Vec::new();
        let mut names = HashMap::new();
        let at = |p: &Point| match p.command {
            END => format!("{}:end", p.list),
            c => format!("{}:{c}", p.list),
        };
        let who = |p: &Point, names: &mut HashMap<String, Option<String>>| -> (String, String) {
            match (p.pso, p.command) {
                (NONE, END) => (format!("list-{}-not-looked-into", p.list), String::new()),
                (NONE, _) => ("copies-and-clears".to_owned(), String::new()),
                (pso, _) => self.writer(pso, names),
            }
        };
        let mut sums: BTreeMap<String, Sum> = BTreeMap::new();
        // Textures with many bad texels before the frame writes them hold
        // such values on purpose (far depth, misses): marked.
        let mut kept: HashSet<usize> = HashSet::new();
        let mut already = Vec::new();
        for (p, s) in plan.points.iter().zip(seen) {
            if p.before && s.bad > 0 {
                let t = &plan.targets[p.target];
                let texels = u64::from(t.foot.Footprint.Width) * u64::from(t.rows());
                let many = !plan.clean && u64::from(s.bad) * 100 > texels;
                if many {
                    kept.insert(p.target);
                }
                already.push(format!(
                    "  {} before {}: {} bad{}",
                    self.target_text(t),
                    at(p),
                    s.bad,
                    if many {
                        " (over 1%: such values taken as meant)"
                    } else {
                        ""
                    }
                ));
            }
        }
        out.push(format!(
            "textures bad before the frame's first write that is looked at: {}",
            already.len()
        ));
        out.extend(already.into_iter().take(60));
        out.push("new bad texels, by where they came (the most of the runs):".to_owned());
        let mut lines = 0;
        for (p, s) in plan.points.iter().zip(seen) {
            if p.before || s.nf + s.huge == 0 {
                continue;
            }
            let t = &plan.targets[p.target];
            let (key, name) = who(p, &mut names);
            let place = match (s.first, s.span) {
                (Some((x, y, z)), Some(b)) => {
                    let z = if z > 0 {
                        format!(" slice {z}")
                    } else {
                        String::new()
                    };
                    let (_, y0, _) = t.place(b[0], b[1]);
                    let (_, y1, _) = t.place(b[2], b[3]);
                    format!(" first at {x},{y}{z}, box {},{y0}..{},{y1}", b[0], b[2])
                }
                _ => String::new(),
            };
            let mark = if kept.contains(&p.target) {
                " [holds such values]"
            } else {
                ""
            };
            if lines < 400 {
                out.push(format!(
                    "  {} {key} {name}: {}{mark}: +{} not numbers, +{} huge{} (bad after: {}){place}",
                    at(p),
                    self.target_text(t),
                    s.nf,
                    s.huge,
                    if s.varies { ", other counts in other runs" } else { "" },
                    s.bad
                ));
            }
            lines += 1;
            let sum = sum_of(&mut sums, key, name, at(p), self.target_text(t));
            let n = u64::from(s.nf + s.huge);
            sum.bad += n;
            sum.varies += u32::from(s.varies);
            if kept.contains(&p.target) {
                sum.kept += n;
            }
            sum.example.get_or_insert(format!("{}{place}", at(p)));
        }
        if lines > 400 {
            out.push(format!("  ... {} more", lines - 400));
        }
        out.push(
            format!(
                "where parts of textures start to differ between runs (of {0}x{0} parts; texels compared in those parts):",
                plan.grid
            ),
        );
        for &i in starts {
            let (p, t) = (&plan.points[i], &plan.targets[plan.points[i].target]);
            let (key, name) = who(p, &mut names);
            let what = match unstable.get(&i) {
                Some(u) => {
                    let example = match &u.example {
                        Some(((x, y, z), a, b)) => {
                            let z = if *z > 0 {
                                format!(" slice {z}")
                            } else {
                                String::new()
                            };
                            format!(", most at {x},{y}{z}: {a} / {b}")
                        }
                        None => String::new(),
                    };
                    let span = match u.span {
                        Some(b) => format!(", box {},{}..{},{}", b[0], b[1], b[2], b[3]),
                        None => String::new(),
                    };
                    format!("{} texels beyond the tolerance{example}{span}", u.texels)
                }
                None => "not compared".to_owned(),
            };
            let before = if p.before {
                " (before its first write)"
            } else {
                ""
            };
            out.push(format!(
                "  {}{before} {key} {name}: {}: {} parts, {what}",
                at(p),
                self.target_text(t),
                count(&new[i])
            ));
            let sum = sum_of(&mut sums, key, name, at(p), self.target_text(t));
            sum.differs += 1;
            if let Some(u) = unstable.get(&i) {
                sum.unstable += u.texels;
                if let Some(((x, y, _), ..)) = &u.example
                    && u.texels > 0
                    && sum.example.is_none()
                {
                    sum.example = Some(format!("{} at {x},{y}", at(p)));
                }
            }
        }
        // The last look at each texture.
        let mut last: HashMap<usize, usize> = HashMap::new();
        for (i, p) in plan.points.iter().enumerate() {
            last.insert(p.target, i);
        }
        let mut differ: Vec<usize> = last
            .values()
            .copied()
            .filter(|&i| seen[i].differs)
            .collect();
        differ.sort_unstable();
        out.push(format!(
            "textures whose last contents differ between runs: {} of {}",
            differ.len(),
            last.len()
        ));
        for i in differ.into_iter().take(80) {
            out.push(format!(
                "  {} (last looked at {}, {} parts differ)",
                self.target_text(&plan.targets[plan.points[i].target]),
                at(&plan.points[i]),
                count(&seen[i].parts)
            ));
        }
        let mut all: Vec<(String, Sum)> = sums.into_iter().collect();
        // Shaders whose bad texels all went where such values are meant come
        // last.
        all.sort_by_key(|(_, s)| {
            let meant = s.bad > 0 && s.kept == s.bad && s.unstable == 0;
            (
                meant,
                std::cmp::Reverse((s.bad - s.kept + s.unstable, s.differs + s.varies)),
            )
        });
        out.push(
            "by shader (bad: new texels not numbers or huge, of them where such values are meant; differing: texels beyond the tolerance in parts that start to differ, and in how many places):"
                .to_owned(),
        );
        let (mut bad, mut unstable, mut differs) = (0, 0, 0);
        for (key, s) in &all {
            bad += s.bad;
            unstable += s.unstable;
            differs += s.differs;
            let mut targets = s.targets.clone();
            let more = targets.len().saturating_sub(4);
            targets.truncate(4);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            out.push(format!(
                "  {key} {}: bad {} ({} where meant, other counts in other runs at {} places), differing {} ({} places), first {}, example {}; {}{more}",
                if s.name.is_empty() { "-" } else { &s.name },
                s.bad,
                s.kept,
                s.varies,
                s.unstable,
                s.differs,
                s.first.as_deref().unwrap_or("-"),
                s.example.as_deref().unwrap_or("-"),
                targets.join(", ")
            ));
        }
        out.push(format!(
            "total: {bad} bad texels, {unstable} differing texels in {differs} places, of {} shaders and other writers",
            all.len()
        ));
        out
    }
}

/// The points over all runs.
fn digest(plan: &Plan, ran: &[Ran], tolerance: f32) -> Vec<Seen> {
    // About eight channels beyond the tolerance.
    let most = ((1.0 + tolerance).log2() * 4096.0 * 8.0).max(64.0) as u32;
    (0..plan.points.len())
        .map(|i| {
            let g = (plan.grid * plan.grid) as usize;
            let mut s = Seen {
                parts: vec![0; g.div_ceil(64)],
                ..Default::default()
            };
            fn record(r: &Ran, i: usize, n: usize) -> &[u32] {
                &r.records[i * n..][..n]
            }
            let first = record(&ran[0], i, plan.stride);
            for r in ran {
                let w = record(r, i, plan.stride);
                if (w[0], w[1]) != (first[0], first[1]) {
                    s.varies = true;
                }
                if (w[5], w[6]) != (first[5], first[6]) {
                    s.differs = true;
                }
                for p in 0..g {
                    if (w[HEAD + p] as i32)
                        .wrapping_sub(first[HEAD + p] as i32)
                        .unsigned_abs()
                        > most
                    {
                        s.parts[p / 64] |= 1 << (p % 64);
                        s.differs = true;
                    }
                }
                if w[0] + w[1] > s.nf + s.huge {
                    (s.nf, s.huge) = (w[0], w[1]);
                    let t = &plan.targets[plan.points[i].target];
                    let width = t.foot.Footprint.Width.max(1);
                    s.first = (w[11] != u32::MAX).then(|| t.place(w[11] % width, w[11] / width));
                    s.span = (w[7] != u32::MAX).then_some([w[7], w[8], w[9], w[10]]);
                }
                s.bad = s.bad.max(w[2] + w[3]);
            }
            s
        })
        .collect()
}

/// The parts of each point's texture that differ between runs and did not
/// at the texture's point before.
fn new_parts(plan: &Plan, seen: &[Seen]) -> Vec<Vec<u64>> {
    let mut last: HashMap<usize, &[u64]> = HashMap::new();
    let mut out = Vec::with_capacity(seen.len());
    for (p, s) in plan.points.iter().zip(seen) {
        let new = match last.insert(p.target, &s.parts) {
            Some(before) => s.parts.iter().zip(before).map(|(a, b)| a & !b).collect(),
            None => s.parts.clone(),
        };
        out.push(new);
    }
    out
}

fn count(parts: &[u64]) -> u32 {
    parts.iter().map(|w| w.count_ones()).sum()
}

/// How many runs' pictures differ.
fn pictures(ran: &[Ran]) -> String {
    let kinds: HashSet<&String> = ran.iter().filter_map(|r| r.picture.as_ref()).collect();
    format!("{} different of {}", kinds.len(), ran.len())
}

/// Texels of a texture's copies of two runs (of the box `part`) that differ
/// beyond the tolerance, in the parts set in `parts`.
#[allow(clippy::too_many_arguments)]
fn compare(
    t: &Target,
    a: &[u8],
    b: &[u8],
    at: u64,
    part: [u32; 4],
    tolerance: f32,
    parts: &[u64],
    grid: u32,
) -> Unstable {
    let (w, h, pitch) = t.dump_shape(part);
    let n = t.kind.2 as usize;
    let mut u = Unstable::default();
    let mut most = 0.0f32;
    for row in 0..h * t.foot.Footprint.Depth {
        let from = at as usize + row as usize * pitch as usize;
        let (Some(x), Some(y)) = (
            a.get(from..from + w as usize * n),
            b.get(from..from + w as usize * n),
        ) else {
            break;
        };
        if x == y {
            continue;
        }
        let (slice, y_at) = (row / h, part[1] + row % h);
        let row_at = slice * t.foot.Footprint.Height + y_at;
        for (i, (p, q)) in x.chunks_exact(n).zip(y.chunks_exact(n)).enumerate() {
            if p == q {
                continue;
            }
            let x_at = part[0] + i as u32;
            let piece =
                (row_at * grid / t.rows().max(1)) * grid + (x_at / 32) * grid / t.words.max(1);
            if parts[piece as usize / 64] >> (piece % 64) & 1 == 0 {
                continue;
            }
            let (p, q) = (channels(t.kind, p), channels(t.kind, q));
            if let Some(d) = apart(&p, &q, t.kind.1 as usize, tolerance) {
                u.texels += 1;
                grow(&mut u.span, x_at, y_at);
                if u.example.is_none() || d > most {
                    most = d;
                    let text = |v: &[f32; 4]| {
                        let all: Vec<String> = v[..t.kind.1 as usize]
                            .iter()
                            .map(|c| format!("{c:.4}"))
                            .collect();
                        all.join(" ")
                    };
                    u.example = Some(((x_at, y_at, slice), text(&p), text(&q)));
                }
            }
        }
    }
    u
}

/// Compiles function `entry` of `source` for `target` with the system's
/// compiler (as the replay's other passes do).
fn compile(
    source: &str,
    entry: windows::core::PCSTR,
    target: windows::core::PCSTR,
) -> Result<Vec<u8>> {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("victory"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!("a shader of ours: {}", String::from_utf8_lossy(text));
        }
        return Err(e.into());
    }
    let code = code.context("no check shader")?;
    // SAFETY: the blob's own bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize())
    };
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_names_are_read() {
        let mut bytes = b"\0TEXCOORD\0PS_Textured_Eight_e0305669_Wrapped\0\0".to_vec();
        assert_eq!(program_name(&bytes).as_deref(), Some("PS_Textured_Eight"));
        bytes = b"xCS_Copy_Wrapped".to_vec();
        assert_eq!(program_name(&bytes).as_deref(), Some("xCS_Copy"));
        assert_eq!(program_name(b"nothing"), None);
    }

    #[test]
    fn texels_differ_beyond_the_tolerance() {
        let one = [1.0, 2.0, 0.0, 0.0];
        assert_eq!(apart(&one, &[1.001, 2.0, 0.0, 0.0], 2, 0.02), None);
        assert!(apart(&one, &[1.5, 2.0, 0.0, 0.0], 2, 0.02).is_some());
        assert_eq!(
            apart(&one, &[f32::NAN, 2.0, 0.0, 0.0], 2, 0.02),
            Some(f32::INFINITY)
        );
        assert_eq!(apart(&[f32::NAN; 4], &[f32::INFINITY; 4], 4, 0.02), None);
        // Channels past the format's are not looked at.
        assert_eq!(apart(&one, &[1.0, 9.0, 0.0, 0.0], 1, 0.02), None);
    }

    #[test]
    fn float_texels_are_read() {
        let h = |v: u16| v.to_le_bytes();
        let mut b = Vec::new();
        b.extend(h(0x3C00));
        b.extend(h(0x7C00));
        b.extend(h(0x7E00));
        b.extend(h(0xFBFF));
        let v = channels((2, 4, 8), &b);
        assert_eq!(v[0], 1.0);
        assert!(v[1].is_infinite() && v[2].is_nan());
        assert_eq!(v[3], -65504.0);
        let packed = 0x3C0u32 | 0x380 << 11 | 0x200 << 22;
        let v = channels((3, 3, 4), &packed.to_le_bytes());
        assert_eq!(&v[..3], &[1.0, 0.5, 2.0]);
        assert_eq!(float_kind(10), Some((2, 4, 8)));
        assert_eq!(typeless(41), 39);
        assert_eq!(float_kind(28), None);
    }
}
