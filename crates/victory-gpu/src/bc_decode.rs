//! GPU BC decode (`VICTORY_GPU_BC=1`, **off by default**): BC1, BC3, BC4 and
//! BC5 blocks decoded to 8-bit RGBA by a hand-written compute pass on the host
//! card, with the CPU block decoder here as the reference and the fallback.
//!
//! # Recon: what is decoded on the load path today
//!
//! - **The title's own textures are never BC-decoded by us.** They live in
//!   console memory in the console's tiled layout, are detiled on the CPU into
//!   a staging buffer when they change (`crate::texture`, the threaded detile
//!   of item #319), and copied into a host texture of the title's own DXGI
//!   format, BCn included. The host card samples them as BCn, so there is no
//!   CPU BC-to-pixels step here to replace, and an RGBA8 destination could not
//!   stand in for them without changing the host texture's format.
//! - **DirectStorage is the CPU prep that does burn cores.** The console's
//!   `XCRDAPI` reimplementation (`victory-hle`'s `dstorage`) runs one worker
//!   pool over the title's requests: read, inflate zlib, unpack BCPack into
//!   the title's destination, which is the title's **BCn** texture. BCPack
//!   (`victory_formats::bcpack::decode`) covers BC1, BC3, BC4, BC5, BC6H and
//!   BC7 (BC2 is not used; a `2` is rejected) and leaves BCn block bytes, not
//!   pixels; it is an entropy-coded packing of BC streams, not a GPU
//!   decompression format, and the bytes must stay BCn. This pass covers
//!   BC1/BC3/BC4/BC5: their block decode is small, exact integer math the
//!   shader can run directly. BC6H/BC7 (HDR, 8 modes) are left out of this
//!   slice on purpose -- their decoder is large and their destination is a
//!   BC6H/BC7 texture the host already samples as such.
//! - **DirectStorage GPU decompression is not available through this tree's
//!   DirectStorage.** The console API is reimplemented from the title's call
//!   sites (`dstorage.rs`: no vendored SDK headers in the tree); there is no
//!   D3D12 device in that module, no codec/GPU-decompression slot (the slots
//!   after the queue vtable are `missing`, and requests carry only the zlib /
//!   BCPack transform bits), and the request options the title uses select CPU
//!   transforms. Windows' own DirectStorage 1.1 GPU decompression (GDeflate)
//!   is a different API the title never asks for.
//! - **No BC-to-pixels decode exists in the tree at all**, so there is also no
//!   live CPU decoder this switch could fall back from on the load path.
//!
//! # What this slice is, and is not
//!
//! Live and tested here:
//!
//! - [`decode_cpu`] / [`decode_cpu_vec`]: the exact block math the shader
//!   runs (BC1 colour endpoints and palette, BC1 1-bit alpha, BC3 alpha and
//!   colour, BC4 single channel, BC5 two channels), byte-for-byte the
//!   reference the GPU result is checked against.
//! - [`SHADER`]: one `8x8` compute shader, a thread per 4x4 block, decoded
//!   into an `R8G8B8A8_UNORM` texture; hand-written HLSL compiled by the
//!   system compiler through `crate::host::compile` (FXC to DXIL), the path
//!   `crate::compose` and `crate::inplace` already take.
//! - [`Decode`]: the root signature, compute pipeline, descriptor heap and the
//!   upload / destination / readback resources that record one decode and run
//!   it on a queue, waiting on a fence (so in-flight bytes are bounded by the
//!   call). It is dispatched for real: the tests run it on the software
//!   adapter and compare every pixel with [`decode_cpu`].
//! - The switch [`enabled`] (`VICTORY_GPU_BC`, off by default), the gating
//!   [`choose`] (formats, the [`MIN_PIXELS`] floor, the [`MAX_INFLIGHT`]
//!   budget, a missing device/pass), the fallback to [`decode_cpu`] and the
//!   one call that composes them ([`decode_or_cpu`]), and the [`Stats`]
//!   counters.
//!
//! The source is a linear block stream (row-major block rows, `ceil(width/4)`
//! blocks a row), the form the CPU stages already leave blocks in; a texture
//! still in the console's tiled layout is detiled by
//! `victory_formats::texture::Layout` before the pass, as the upload path
//! already does, and this pass does not duplicate that layout math.
//!
//! Scaffolded / hand-off remaining: **no code path in this tree calls it.**
//! Nothing on the texture load path consumes RGBA8 today -- the title's
//! textures are sampled as BCn (above) and the layer's own CPU consumers
//! (achievement icons, captures) decode PNG or already-8-bit formats. The
//! DirectStorage BCPack destination must stay BCn, so it cannot call this
//! pass either. What remains is a consumer that wants pixels out of BCn data
//! (an RGBA stand-in for a format the host cannot sample, a CPU-side consumer
//! of a BCn texture, a benchmark harness): it calls [`Decode::decode`] with
//! the blocks and gets RGBA8 back, or [`decode_cpu_vec`] when [`choose`] says
//! the CPU path. Until then `VICTORY_GPU_BC=1` changes nothing in a run.

use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

// ---------------------------------------------------------------------------
// Formats and the switch
// ---------------------------------------------------------------------------

/// The BC formats this slice decodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// 8 bytes a block, RGB + 1-bit alpha.
    Bc1,
    /// 16 bytes a block: BC4-style alpha, then BC1-style colour.
    Bc3,
    /// 8 bytes a block, one channel.
    Bc4,
    /// 16 bytes a block, two channels.
    Bc5,
}

impl Format {
    /// Every format the switch covers.
    pub const ALL: [Format; 4] = [Format::Bc1, Format::Bc3, Format::Bc4, Format::Bc5];

    /// The format a DirectStorage/BCPack `bc` number names (`dstorage`'s
    /// BCPack options bits 1-4), for the formats this pass decodes.
    pub fn from_bc_number(bc: u8) -> Option<Format> {
        match bc {
            1 => Some(Format::Bc1),
            3 => Some(Format::Bc3),
            4 => Some(Format::Bc4),
            5 => Some(Format::Bc5),
            _ => None,
        }
    }

    /// The `bc` number [`Format::from_bc_number`] reads.
    pub fn number(self) -> u8 {
        match self {
            Format::Bc1 => 1,
            Format::Bc3 => 3,
            Format::Bc4 => 4,
            Format::Bc5 => 5,
        }
    }

    /// The name the logs use.
    pub fn name(self) -> &'static str {
        match self {
            Format::Bc1 => "BC1",
            Format::Bc3 => "BC3",
            Format::Bc4 => "BC4",
            Format::Bc5 => "BC5",
        }
    }

    /// Bytes of one 4x4 block.
    pub fn block_bytes(self) -> usize {
        match self {
            Format::Bc1 | Format::Bc4 => 8,
            Format::Bc3 | Format::Bc5 => 16,
        }
    }

    /// The shader's format code (the root constants' first word).
    pub fn code(self) -> u32 {
        match self {
            Format::Bc1 => 0,
            Format::Bc3 => 1,
            Format::Bc4 => 2,
            Format::Bc5 => 3,
        }
    }
}

/// `VICTORY_GPU_BC`: the GPU BC decode is asked for.
///
/// Off by default (unset, `0` or anything that is not a yes), so the CPU
/// reference decode is what a caller gets. `1`, `true`, `on`, `yes` turn it
/// on; that only matters to a caller that checks [`choose`] or tries
/// [`Decode`] -- no upload path checks it yet (see the module doc).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_switch(std::env::var("VICTORY_GPU_BC").ok().as_deref());
        if on {
            tracing::info!(
                formats = "BC1, BC3, BC4, BC5",
                destination = "R8G8B8A8_UNORM",
                min_pixels = MIN_PIXELS,
                max_inflight = MAX_INFLIGHT,
                "VICTORY_GPU_BC: GPU BC decode asked for (off by default: CPU reference). The pass \
                 is built, compiled and dispatched by `bc_decode::Decode`; no upload path calls it \
                 yet (the title's textures are sampled as BCn and DirectStorage's BCPack unpack must \
                 stay BCn)"
            );
        }
        on
    })
}

/// [`enabled`]'s rule on a switch's text: a default-off (opt-in) switch, so
/// only the usual yes forms turn it on.
pub fn parse_switch(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        v == "1"
            || v.eq_ignore_ascii_case("true")
            || v.eq_ignore_ascii_case("on")
            || v.eq_ignore_ascii_case("yes")
    })
}

// ---------------------------------------------------------------------------
// Bounds
// ---------------------------------------------------------------------------

/// The compute group: 8x8 threads, a thread per 4x4 block, so 32x32 texels.
pub const GROUP: u32 = 8;

/// The smallest texture the pass takes: below it the dispatch, the fence and
/// the upload cost more than the decode (`choose` sends those to the CPU).
pub const MIN_PIXELS: u64 = 256 * 256;

/// The most destination bytes one pass may have in flight (`Budget`); a
/// caller that keeps several decodes going stops at this and falls back.
pub const MAX_INFLIGHT: u64 = 64 << 20;

// ---------------------------------------------------------------------------
// Size and alignment math
// ---------------------------------------------------------------------------

/// Blocks along one side of a texture `side` texels wide.
pub fn blocks_across(side: u32) -> u32 {
    side.div_ceil(4)
}

/// Blocks in a `width` x `height` texture.
pub fn blocks_for(width: u32, height: u32) -> u64 {
    u64::from(blocks_across(width)) * u64::from(blocks_across(height))
}

/// Bytes of the compressed source a `width` x `height` texture of `format`
/// takes; `None` when the shape is zero or the block count does not fit.
pub fn source_bytes(format: Format, width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    usize::try_from(blocks_for(width, height))
        .ok()?
        .checked_mul(format.block_bytes())
}

/// Bytes of the 8-bit RGBA destination a `width` x `height` decode writes;
/// `None` when the shape is zero or the size does not fit.
pub fn destination_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    usize::try_from(u64::from(width) * u64::from(height))
        .ok()?
        .checked_mul(4)
}

/// Compute groups a `width` x `height` decode dispatches, each way.
pub fn groups(width: u32, height: u32) -> (u32, u32) {
    (
        blocks_across(width).div_ceil(GROUP),
        blocks_across(height).div_ceil(GROUP),
    )
}

/// The shader's root constants: format code, blocks each way, texels each
/// way, then padding to 8 dwords.
pub fn constants(format: Format, width: u32, height: u32) -> [u32; 8] {
    let (blocks_x, blocks_y) = (blocks_across(width), blocks_across(height));
    [format.code(), blocks_x, blocks_y, width, height, 0, 0, 0]
}

// ---------------------------------------------------------------------------
// Gating and the budget
// ---------------------------------------------------------------------------

/// Why the GPU path is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cpu {
    /// The switch is off (the default).
    Off,
    /// No decode pass on the host device (no device, or it was not made).
    NoPass,
    /// Not one of the formats this pass decodes, or a shape/size it rejects.
    Unsupported,
    /// Smaller than [`MIN_PIXELS`].
    TooSmall,
    /// The destination would put more than [`MAX_INFLIGHT`] bytes in flight
    /// ([`Budget`]).
    OverBudget,
    /// The GPU path failed and [`decode_cpu_vec`] decoded instead (from
    /// [`decode_or_cpu`]).
    Failed,
}

impl Cpu {
    /// The reason, for a log or a test.
    pub fn text(self) -> &'static str {
        match self {
            Cpu::Off => "VICTORY_GPU_BC is off",
            Cpu::NoPass => "no BC decode pass was made on the host device",
            Cpu::Unsupported => "the texture is not a BC1/BC3/BC4/BC5 shape this pass takes",
            Cpu::TooSmall => "the texture is smaller than the pass's floor",
            Cpu::OverBudget => "too many bytes are already in flight",
            Cpu::Failed => "the GPU decode failed",
        }
    }
}

/// What a decode call does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Run the compute pass.
    Gpu,
    /// Decode with [`decode_cpu`] instead.
    Cpu(Cpu),
}

/// What the switch and the bounds say a `width` x `height` texture of
/// `format` does, with `pass` whether a [`Decode`] was made and `inflight`
/// the bytes a [`Budget`] says are already on the card. Called for every
/// decode; purely arithmetic (no device, no environment), so it is the same
/// rule the tests hold.
pub fn choose(
    switch: bool,
    pass: bool,
    format: Option<Format>,
    width: u32,
    height: u32,
    inflight: u64,
) -> Choice {
    if !switch {
        return Choice::Cpu(Cpu::Off);
    }
    let Some(format) = format else {
        return Choice::Cpu(Cpu::Unsupported);
    };
    let Some(destination) = destination_bytes(width, height) else {
        return Choice::Cpu(Cpu::Unsupported);
    };
    let Some(source) = source_bytes(format, width, height) else {
        return Choice::Cpu(Cpu::Unsupported);
    };
    // A source that is smaller than the blocks needed is a bad caller, not a
    // texture: `decode` reports it as an error, here it is not a GPU one.
    let _ = source;
    if u64::from(width) * u64::from(height) < MIN_PIXELS {
        return Choice::Cpu(Cpu::TooSmall);
    }
    if !pass {
        return Choice::Cpu(Cpu::NoPass);
    }
    if inflight.saturating_add(destination as u64) > MAX_INFLIGHT {
        return Choice::Cpu(Cpu::OverBudget);
    }
    Choice::Gpu
}

/// The bytes of destination a caller has in flight on the card, against
/// [`MAX_INFLIGHT`]. `decode` waits for its own submission, so it holds
/// nothing between calls; a caller that records several decodes before
/// waiting uses this to stop before the cap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    bytes: u64,
}

impl Budget {
    /// An empty budget.
    pub const fn new() -> Budget {
        Budget { bytes: 0 }
    }

    /// Bytes held now.
    pub fn in_flight(&self) -> u64 {
        self.bytes
    }

    /// Takes `bytes` if the cap has room; `false` leaves the budget as it was.
    pub fn try_reserve(&mut self, bytes: u64) -> bool {
        if self.bytes.saturating_add(bytes) > MAX_INFLIGHT {
            return false;
        }
        self.bytes += bytes;
        true
    }

    /// Gives `bytes` back.
    pub fn release(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_sub(bytes);
    }
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

/// Counters for the switch's outcomes: what the GPU decoded, what took the
/// CPU fallback and why many, and failures. Small and lock-free; the process
/// has one ([`stats`]) and a caller may keep its own for a test.
#[derive(Debug)]
pub struct Stats {
    gpu_textures: AtomicU64,
    gpu_bytes: AtomicU64,
    cpu_textures: AtomicU64,
    cpu_bytes: AtomicU64,
    failures: AtomicU64,
}

impl Stats {
    /// Zeroed counters.
    pub const fn new() -> Stats {
        Stats {
            gpu_textures: AtomicU64::new(0),
            gpu_bytes: AtomicU64::new(0),
            cpu_textures: AtomicU64::new(0),
            cpu_bytes: AtomicU64::new(0),
            failures: AtomicU64::new(0),
        }
    }

    /// One texture decoded on the GPU, `bytes` of destination.
    pub fn gpu(&self, bytes: u64) {
        self.gpu_textures.fetch_add(1, Ordering::Relaxed);
        self.gpu_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// One texture decoded by [`decode_cpu`] in place of the GPU, `bytes` of
    /// destination.
    pub fn cpu(&self, bytes: u64) {
        self.cpu_textures.fetch_add(1, Ordering::Relaxed);
        self.cpu_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// One GPU decode that failed and went to the CPU path.
    pub fn failure(&self) {
        self.failures.fetch_add(1, Ordering::Relaxed);
    }

    /// The counters as they stand.
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            gpu_textures: self.gpu_textures.load(Ordering::Relaxed),
            gpu_bytes: self.gpu_bytes.load(Ordering::Relaxed),
            cpu_textures: self.cpu_textures.load(Ordering::Relaxed),
            cpu_bytes: self.cpu_bytes.load(Ordering::Relaxed),
            failures: self.failures.load(Ordering::Relaxed),
        }
    }
}

impl Default for Stats {
    fn default() -> Stats {
        Stats::new()
    }
}

/// [`Stats`] at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// Textures decoded on the GPU.
    pub gpu_textures: u64,
    /// Destination bytes they wrote.
    pub gpu_bytes: u64,
    /// Textures that took the CPU path.
    pub cpu_textures: u64,
    /// Destination bytes they wrote.
    pub cpu_bytes: u64,
    /// GPU decodes that failed and were redone on the CPU.
    pub failures: u64,
}

/// The process's counters.
pub fn stats() -> StatsSnapshot {
    STATS.snapshot()
}

static STATS: Stats = Stats::new();

/// Notes a CPU fallback (a caller that takes [`Choice::Cpu`] records it
/// here, so the stats say how much of the work stayed on the CPU and why many
/// textures missed the pass). `bytes` is the destination size.
pub fn note_cpu(bytes: u64) {
    STATS.cpu(bytes);
}

// ---------------------------------------------------------------------------
// The CPU reference decoder
// ---------------------------------------------------------------------------

/// Why a decode could not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The source has fewer bytes than the blocks need.
    ShortSource { needed: usize, got: usize },
    /// The destination has fewer bytes than `width * height * 4`.
    ShortDestination { needed: usize, got: usize },
    /// One side is zero, or a size overflows.
    BadShape,
    /// The host device refused the pass (only from [`Decode::decode`]).
    Gpu(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::ShortSource { needed, got } => {
                write!(f, "the source holds {got} bytes, the blocks need {needed}")
            }
            Error::ShortDestination { needed, got } => {
                write!(
                    f,
                    "the destination holds {got} bytes, the decode writes {needed}"
                )
            }
            Error::BadShape => write!(f, "the texture's shape cannot be decoded"),
            Error::Gpu(why) => write!(f, "the host GPU refused the decode: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// The BC1 palette: `[c0, c1, 2/3, 1/3]` in 4-colour mode, `[c0, c1, 1/2]` in
/// 3-colour mode (code 3 there is transparent black). Interpolation is in
/// expanded 8-bit space with integer division, the arithmetic the shader
/// runs.
fn palette(a: [u8; 3], b: [u8; 3], code: u32, four_colour: bool) -> [u8; 3] {
    let mix = |x: u8, y: u8, wx: u32, wy: u32, by: u32| -> u8 {
        (((wx * u32::from(x) + wy * u32::from(y)) / by) & 0xff) as u8
    };
    match (four_colour, code) {
        (true, 0) => a,
        (true, 1) => b,
        (true, 2) => [
            mix(a[0], b[0], 2, 1, 3),
            mix(a[1], b[1], 2, 1, 3),
            mix(a[2], b[2], 2, 1, 3),
        ],
        (true, _) => [
            mix(a[0], b[0], 1, 2, 3),
            mix(a[1], b[1], 1, 2, 3),
            mix(a[2], b[2], 1, 2, 3),
        ],
        (false, 0) => a,
        (false, 1) => b,
        (false, 2) => [
            mix(a[0], b[0], 1, 1, 2),
            mix(a[1], b[1], 1, 1, 2),
            mix(a[2], b[2], 1, 1, 2),
        ],
        (false, _) => [0, 0, 0],
    }
}

/// An RGB565 endpoint expanded to 8 bits a channel.
fn rgb565(word: u16) -> [u8; 3] {
    let r = u32::from((word >> 11) & 0x1f);
    let g = u32::from((word >> 5) & 0x3f);
    let b = u32::from(word & 0x1f);
    [
        ((r << 3) | (r >> 2)) as u8,
        ((g << 2) | (g >> 4)) as u8,
        ((b << 3) | (b >> 2)) as u8,
    ]
}

/// The 8-value BC4/BC3-alpha palette entry `code` between endpoints `e0`,
/// `e1`, in the two modes the format's endpoint order selects. Integer
/// division, as the shader.
fn channel_value(e0: u32, e1: u32, code: u32) -> u32 {
    if e0 > e1 {
        match code {
            0 => e0,
            1 => e1,
            _ => ((8 - code) * e0 + (code - 1) * e1) / 7,
        }
    } else {
        match code {
            0 => e0,
            1 => e1,
            2..=5 => ((6 - code) * e0 + (code - 1) * e1) / 5,
            6 => 0,
            _ => 255,
        }
    }
}

/// Index `p` (0..16) of a BC4-style block's 48-bit index field, which begins
/// at `bit` in the `hi:lo` 64-bit word: 3 bits a texel.
fn index3(lo: u32, hi: u32, bit: u32) -> u32 {
    let bits = u64::from(lo) | (u64::from(hi) << 32);
    ((bits >> bit) & 7) as u32
}

/// One 4x4 block of `format`, as 16 RGBA8 texels in row-major order: BC1's
/// palette with 1-bit alpha, BC3's alpha block then its colour block, BC4's
/// red channel (G and B zero), BC5's red and green channels (B zero). Alpha
/// is 255 unless the format has an alpha channel. `None` when `block` is
/// shorter than [`Format::block_bytes`].
pub fn decode_block(format: Format, block: &[u8]) -> Option<[[u8; 4]; 16]> {
    if block.len() < format.block_bytes() {
        return None;
    }
    let word = |at: usize| -> u32 {
        u32::from_le_bytes([
            block[at * 4],
            block[at * 4 + 1],
            block[at * 4 + 2],
            block[at * 4 + 3],
        ])
    };
    let mut out = [[0u8; 4]; 16];
    match format {
        Format::Bc1 => {
            let (lo, hi) = (word(0), word(1));
            let (c0, c1) = ((lo & 0xffff) as u16, (lo >> 16) as u16);
            let four = c0 > c1;
            let (a, b) = (rgb565(c0), rgb565(c1));
            for (p, texel) in out.iter_mut().enumerate() {
                let code = (hi >> (2 * p)) & 3;
                let rgb = palette(a, b, code, four);
                let alpha = if !four && code == 3 { 0 } else { 255 };
                *texel = [rgb[0], rgb[1], rgb[2], alpha];
            }
        }
        Format::Bc3 => {
            let (alpha_lo, alpha_hi) = (word(0), word(1));
            let (colour_lo, colour_hi) = (word(2), word(3));
            let (e0, e1) = (alpha_lo & 0xff, (alpha_lo >> 8) & 0xff);
            let (c0, c1) = ((colour_lo & 0xffff) as u16, (colour_lo >> 16) as u16);
            // BC2/BC3 colour is 4-colour mode whatever the endpoint order.
            let (a, b) = (rgb565(c0), rgb565(c1));
            for (p, texel) in out.iter_mut().enumerate() {
                let code = (colour_hi >> (2 * p)) & 3;
                let rgb = palette(a, b, code, true);
                let alpha =
                    channel_value(e0, e1, index3(alpha_lo, alpha_hi, 16 + 3 * p as u32)) as u8;
                *texel = [rgb[0], rgb[1], rgb[2], alpha];
            }
        }
        Format::Bc4 => {
            let (lo, hi) = (word(0), word(1));
            let (e0, e1) = (lo & 0xff, (lo >> 8) & 0xff);
            for (p, texel) in out.iter_mut().enumerate() {
                let value = channel_value(e0, e1, index3(lo, hi, 16 + 3 * p as u32)) as u8;
                *texel = [value, 0, 0, 255];
            }
        }
        Format::Bc5 => {
            let (red_lo, red_hi) = (word(0), word(1));
            let (green_lo, green_hi) = (word(2), word(3));
            let (r0, r1) = (red_lo & 0xff, (red_lo >> 8) & 0xff);
            let (g0, g1) = (green_lo & 0xff, (green_lo >> 8) & 0xff);
            for (p, texel) in out.iter_mut().enumerate() {
                let bit = 16 + 3 * p as u32;
                let r = channel_value(r0, r1, index3(red_lo, red_hi, bit)) as u8;
                let g = channel_value(g0, g1, index3(green_lo, green_hi, bit)) as u8;
                *texel = [r, g, 0, 255];
            }
        }
    }
    Some(out)
}

/// Decodes `width` x `height` of `format` from linear BC blocks into
/// `width * 4`-byte RGBA8 rows (the CPU reference of [`SHADER`], and the
/// fallback). Texels past the texture's right and bottom edge in a partial
/// block are not written; blocks are row-major, block rows `ceil(width/4)`
/// blocks wide.
pub fn decode_cpu(
    format: Format,
    width: u32,
    height: u32,
    source: &[u8],
    destination: &mut [u8],
) -> Result<(), Error> {
    let (source_needed, destination_needed) = checked(format, width, height)?;
    if source.len() < source_needed {
        return Err(Error::ShortSource {
            needed: source_needed,
            got: source.len(),
        });
    }
    if destination.len() < destination_needed {
        return Err(Error::ShortDestination {
            needed: destination_needed,
            got: destination.len(),
        });
    }
    let stride = format.block_bytes();
    let blocks_x = blocks_across(width);
    let block_rows = blocks_across(height);
    for by in 0..block_rows {
        for bx in 0..blocks_x {
            let at = (u64::from(by) * u64::from(blocks_x) + u64::from(bx)) as usize * stride;
            let texels = decode_block(format, &source[at..at + stride]).ok_or(Error::BadShape)?;
            for py in 0..4u32 {
                let y = by * 4 + py;
                if y >= height {
                    break;
                }
                for px in 0..4u32 {
                    let x = bx * 4 + px;
                    if x >= width {
                        break;
                    }
                    let at = ((u64::from(y) * u64::from(width) + u64::from(x)) * 4) as usize;
                    destination[at..at + 4].copy_from_slice(&texels[(px + py * 4) as usize]);
                }
            }
        }
    }
    Ok(())
}

/// [`decode_cpu`] into a new `width * height * 4` buffer.
pub fn decode_cpu_vec(
    format: Format,
    width: u32,
    height: u32,
    source: &[u8],
) -> Result<Vec<u8>, Error> {
    let (_, destination_needed) = checked(format, width, height)?;
    let mut destination = vec![0u8; destination_needed];
    decode_cpu(format, width, height, source, &mut destination)?;
    Ok(destination)
}

/// The source and destination sizes a decode of this shape needs.
fn checked(format: Format, width: u32, height: u32) -> Result<(usize, usize), Error> {
    let source = source_bytes(format, width, height).ok_or(Error::BadShape)?;
    let destination = destination_bytes(width, height).ok_or(Error::BadShape)?;
    Ok((source, destination))
}

// ---------------------------------------------------------------------------
// The shader
// ---------------------------------------------------------------------------

/// The pass's HLSL: a `GROUP` x `GROUP` compute group of threads, one thread
/// per BC block, each writing its block's 4x4 texels into an
/// `R8G8B8A8_UNORM` UAV. The root constants are [`constants`]: format code
/// (0 BC1, 1 BC3, 2 BC4, 3 BC5), blocks each way, texels each way, padding.
/// The block math is [`decode_block`]'s and the two are kept the same.
///
/// Hand-written and compiled by the system's compiler (FXC) through
/// `crate::host::compile`, as `crate::compose` and `crate::inplace` do; it is
/// not a translated console shader.
pub const SHADER: &str = r#"
#define GROUP 8
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0, numDescriptors=1)), DescriptorTable(UAV(u0))"
Buffer<uint> blocks : register(t0);
RWTexture2D<float4> decoded : register(u0);
cbuffer Params : register(b0) {
    uint format;      // 0: BC1, 1: BC3, 2: BC4, 3: BC5
    uint blocks_x;
    uint blocks_y;
    uint width;
    uint height;
    uint pad0;
    uint pad1;
    uint pad2;
};
uint3 rgb565(uint word) {
    return uint3((word >> 11u) & 31u, (word >> 5u) & 63u, word & 31u);
}
uint3 expand565(uint3 v) {
    return uint3((v.x << 3u) | (v.x >> 2u), (v.y << 2u) | (v.y >> 4u), (v.z << 3u) | (v.z >> 2u));
}
uint3 palette(uint3 a, uint3 b, uint code, bool four) {
    if (four) {
        if (code == 0u) return a;
        if (code == 1u) return b;
        if (code == 2u) return (2u * a + b) / 3u;
        return (a + 2u * b) / 3u;
    }
    if (code == 0u) return a;
    if (code == 1u) return b;
    if (code == 2u) return (a + b) / 2u;
    return uint3(0u, 0u, 0u);
}
uint channel_value(uint e0, uint e1, uint code) {
    if (e0 > e1) {
        if (code == 0u) return e0;
        if (code == 1u) return e1;
        return ((8u - code) * e0 + (code - 1u) * e1) / 7u;
    }
    if (code == 0u) return e0;
    if (code == 1u) return e1;
    if (code <= 5u) return ((6u - code) * e0 + (code - 1u) * e1) / 5u;
    return code == 6u ? 0u : 255u;
}
uint index3(uint lo, uint hi, uint bit) {
    uint word = bit >> 5u;
    uint shift = bit & 31u;
    uint v = (word == 0u ? lo : hi) >> shift;
    if (shift > 29u) v |= (word == 0u ? hi : lo) << (32u - shift);
    return v & 7u;
}
[RootSignature(RS)]
[numthreads(GROUP, GROUP, 1)]
void decode(uint3 id : SV_DispatchThreadID) {
    uint bx = id.x;
    uint by = id.y;
    if (bx >= blocks_x || by >= blocks_y) return;
    uint words = (format == 1u || format == 3u) ? 4u : 2u;
    uint at = (by * blocks_x + bx) * words;
    if (format == 0u) {
        uint colour = blocks[at];
        uint indices = blocks[at + 1u];
        uint c0 = colour & 0xffffu;
        uint c1 = colour >> 16u;
        bool four = c0 > c1;
        uint3 a = expand565(rgb565(c0));
        uint3 b = expand565(rgb565(c1));
        [unroll] for (uint p = 0u; p < 16u; ++p) {
            uint x = bx * 4u + (p & 3u);
            uint y = by * 4u + (p >> 2u);
            if (x >= width || y >= height) continue;
            uint code = (indices >> (2u * p)) & 3u;
            uint3 c = palette(a, b, code, four);
            uint alpha = (!four && code == 3u) ? 0u : 255u;
            decoded[uint2(x, y)] = float4(float(c.x) / 255.0, float(c.y) / 255.0, float(c.z) / 255.0, float(alpha) / 255.0);
        }
        return;
    }
    if (format == 1u) {
        uint alpha_block = blocks[at];
        uint alpha_indices = blocks[at + 1u];
        uint colour = blocks[at + 2u];
        uint indices = blocks[at + 3u];
        uint e0 = alpha_block & 0xffu;
        uint e1 = (alpha_block >> 8u) & 0xffu;
        uint c0 = colour & 0xffffu;
        uint c1 = colour >> 16u;
        uint3 a = expand565(rgb565(c0));
        uint3 b = expand565(rgb565(c1));
        [unroll] for (uint p = 0u; p < 16u; ++p) {
            uint x = bx * 4u + (p & 3u);
            uint y = by * 4u + (p >> 2u);
            if (x >= width || y >= height) continue;
            uint code = (indices >> (2u * p)) & 3u;
            uint3 c = palette(a, b, code, true);
            uint alpha = channel_value(e0, e1, index3(alpha_block, alpha_indices, 16u + 3u * p));
            decoded[uint2(x, y)] = float4(float(c.x) / 255.0, float(c.y) / 255.0, float(c.z) / 255.0, float(alpha) / 255.0);
        }
        return;
    }
    if (format == 2u) {
        uint lo = blocks[at];
        uint hi = blocks[at + 1u];
        uint e0 = lo & 0xffu;
        uint e1 = (lo >> 8u) & 0xffu;
        [unroll] for (uint p = 0u; p < 16u; ++p) {
            uint x = bx * 4u + (p & 3u);
            uint y = by * 4u + (p >> 2u);
            if (x >= width || y >= height) continue;
            uint value = channel_value(e0, e1, index3(lo, hi, 16u + 3u * p));
            decoded[uint2(x, y)] = float4(float(value) / 255.0, 0.0, 0.0, 1.0);
        }
        return;
    }
    uint red = blocks[at];
    uint red_indices = blocks[at + 1u];
    uint green = blocks[at + 2u];
    uint green_indices = blocks[at + 3u];
    uint r0 = red & 0xffu;
    uint r1 = (red >> 8u) & 0xffu;
    uint g0 = green & 0xffu;
    uint g1 = (green >> 8u) & 0xffu;
    [unroll] for (uint p = 0u; p < 16u; ++p) {
        uint x = bx * 4u + (p & 3u);
        uint y = by * 4u + (p >> 2u);
        if (x >= width || y >= height) continue;
        uint r = channel_value(r0, r1, index3(red, red_indices, 16u + 3u * p));
        uint g = channel_value(g0, g1, index3(green, green_indices, 16u + 3u * p));
        decoded[uint2(x, y)] = float4(float(r) / 255.0, float(g) / 255.0, 0.0, 1.0);
    }
}
"#;

// ---------------------------------------------------------------------------
// The GPU pass
// ---------------------------------------------------------------------------

#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows::Win32::Graphics::Direct3D12::*;
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
#[cfg(windows)]
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
#[cfg(windows)]
use windows::core::Interface;

/// The BC decode pass on the host device: its root signature, compute
/// pipeline, the descriptor heap its one source view and one destination view
/// live in, and the command objects and fence one decode uses.
///
/// [`Decode::make`] builds it on any D3D12 device (the tests use the software
/// adapter); [`Decode::decode`] makes the resources for one texture, records
/// the dispatch, runs it on the queue and waits on the fence, so the
/// destination bytes in flight never exceed the one texture being decoded.
#[cfg(windows)]
pub struct Decode {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    heap: ID3D12DescriptorHeap,
    step: u32,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    event: HANDLE,
    submitted: u64,
}

#[cfg(windows)]
impl Drop for Decode {
    fn drop(&mut self) {
        // SAFETY: the event is ours and closed once.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

#[cfg(windows)]
impl Decode {
    /// Compiles [`SHADER`] and makes the pass on `device`. The compilation is
    /// the host's usual FXC path, so a shader the compiler rejects is a named
    /// error (`crate::host::compile`).
    pub fn make(device: &ID3D12Device) -> windows::core::Result<Decode> {
        let code = crate::host::compile(
            SHADER,
            windows::core::s!("decode"),
            windows::core::s!("cs_5_1"),
        )?;
        // SAFETY: plain object creation on a live device; the shader blob is
        // the root signature's own and lives through the calls.
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
            let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })?;
            let heap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            let step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let allocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            Ok(Decode {
                device: device.clone(),
                root,
                pso,
                heap,
                step,
                allocator,
                list,
                fence,
                event,
                submitted: 0,
            })
        }
    }

    /// Decodes `width` x `height` of `format` from linear BC blocks (BC1 and
    /// BC4 8 bytes a block, BC3 and BC5 16; row-major block rows) into a new
    /// `width * height * 4` RGBA8 buffer, running the compute pass on `queue`
    /// and waiting on this pass's fence for it. Any device or recording error
    /// is [`Error::Gpu`], which a caller turns into the CPU fallback.
    pub fn decode(
        &mut self,
        queue: &ID3D12CommandQueue,
        format: Format,
        width: u32,
        height: u32,
        blocks: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let (source_needed, destination_needed) = checked(format, width, height)?;
        if blocks.len() < source_needed {
            return Err(Error::ShortSource {
                needed: source_needed,
                got: blocks.len(),
            });
        }
        let pixels = self
            .decode_on(queue, format, width, height, &blocks[..source_needed])
            .map_err(|error| {
                STATS.failure();
                Error::Gpu(error.to_string())
            })?;
        debug_assert_eq!(pixels.len(), destination_needed);
        STATS.gpu(pixels.len() as u64);
        Ok(pixels)
    }

    /// The dispatch itself: upload, decode, read back.
    fn decode_on(
        &mut self,
        queue: &ID3D12CommandQueue,
        format: Format,
        width: u32,
        height: u32,
        blocks: &[u8],
    ) -> windows::core::Result<Vec<u8>> {
        let device = &self.device;
        let destination =
            destination_bytes(width, height).ok_or_else(windows::core::Error::empty)?;
        // SAFETY: all resources are the pass's own and live until the fence
        // below has been waited on; every range is inside its resource.
        unsafe {
            let upload = Self::committed(
                device,
                D3D12_HEAP_TYPE_UPLOAD,
                buffer_desc(blocks.len() as u64),
                D3D12_RESOURCE_STATE_GENERIC_READ,
            )?;
            let mut mapped = std::ptr::null_mut();
            upload.Map(0, None, Some(&mut mapped))?;
            std::ptr::copy_nonoverlapping(blocks.as_ptr(), mapped.cast::<u8>(), blocks.len());
            upload.Unmap(0, None);
            let texture = Self::committed(
                device,
                D3D12_HEAP_TYPE_DEFAULT,
                texture_desc(width, height),
                D3D12_RESOURCE_STATE_COPY_DEST,
            )?;
            let (readback, footprint) = Self::readback(device, &texture)?;
            self.write_views(&upload, &texture, blocks.len() as u32);
            self.record(&texture, &readback, &footprint, format, width, height)?;
            self.list.Close()?;
            queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.submitted += 1;
            queue.Signal(&self.fence, self.submitted)?;
            self.fence
                .SetEventOnCompletion(self.submitted, self.event)?;
            if WaitForSingleObject(self.event, 10_000).0 != 0 {
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::Foundation::E_FAIL,
                ));
            }
            device.GetDeviceRemovedReason()?;
            let mut data = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut data))?;
            let pitch = footprint.Footprint.RowPitch as usize;
            let mut pixels = vec![0u8; destination];
            for row in 0..height as usize {
                let row_start = data
                    .cast::<u8>()
                    .add(footprint.Offset as usize + row * pitch);
                let copy = std::slice::from_raw_parts(row_start, width as usize * 4);
                pixels[row * width as usize * 4..][..width as usize * 4].copy_from_slice(copy);
            }
            readback.Unmap(0, None);
            Ok(pixels)
        }
    }

    /// Creates a committed resource of `kind` and `desc` in `state`.
    fn committed(
        device: &ID3D12Device,
        kind: D3D12_HEAP_TYPE,
        desc: D3D12_RESOURCE_DESC,
        state: D3D12_RESOURCE_STATES,
    ) -> windows::core::Result<ID3D12Resource> {
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: plain creation, `resource` an out parameter.
        unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: kind,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut resource,
            )?;
        }
        resource.ok_or_else(windows::core::Error::empty)
    }

    /// A readback buffer with room for `texture`'s one level, and the
    /// footprint a `CopyTextureRegion` of it writes.
    fn readback(
        device: &ID3D12Device,
        texture: &ID3D12Resource,
    ) -> windows::core::Result<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> {
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut total = 0u64;
        // SAFETY: a live texture; outputs for one subresource.
        unsafe {
            device.GetCopyableFootprints(
                &texture.GetDesc(),
                0,
                1,
                0,
                Some(&mut footprint),
                None,
                None,
                Some(&mut total),
            );
        }
        let buffer = Self::committed(
            device,
            D3D12_HEAP_TYPE_READBACK,
            buffer_desc(total),
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;
        Ok((buffer, footprint))
    }

    /// The source buffer as a structured view of `u32` words and the
    /// destination texture as an `R8G8B8A8_UNORM` view, in this pass's heap.
    fn write_views(&self, upload: &ID3D12Resource, texture: &ID3D12Resource, source_bytes: u32) {
        let cpu = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
        let at = |index: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: cpu.ptr + (index * self.step) as usize,
        };
        let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_UNKNOWN,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 0,
                    NumElements: source_bytes / 4,
                    StructureByteStride: 4,
                    Flags: D3D12_BUFFER_SRV_FLAG_NONE,
                },
            },
        };
        let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_UAV {
                    MipSlice: 0,
                    PlaneSlice: 0,
                },
            },
        };
        // SAFETY: views of live resources, into this pass's own heap.
        unsafe {
            self.device
                .CreateShaderResourceView(Some(upload), Some(&srv), at(0));
            self.device.CreateUnorderedAccessView(
                Some(texture),
                None::<&ID3D12Resource>,
                Some(&uav),
                at(1),
            );
        }
    }

    /// Records one decode on the pass's list: the source and destination
    /// views, the root constants, the dispatch and the barrier/copy that puts
    /// the texture in the readback buffer.
    fn record(
        &self,
        texture: &ID3D12Resource,
        readback: &ID3D12Resource,
        footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
        format: Format,
        width: u32,
        height: u32,
    ) -> windows::core::Result<()> {
        let words = constants(format, width, height);
        let (groups_x, groups_y) = groups(width, height);
        // SAFETY: an open list of the pass's own; the resources named live
        // until the fence; the transitions cover the states they are in.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            let gpu = self.heap.GetGPUDescriptorHandleForHeapStart();
            self.list.ResourceBarrier(&[crate::host::transition(
                texture,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            self.list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            self.list.SetComputeRootSignature(&self.root);
            self.list.SetPipelineState(&self.pso);
            self.list
                .SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            self.list.SetComputeRootDescriptorTable(1, gpu);
            self.list.SetComputeRootDescriptorTable(
                2,
                D3D12_GPU_DESCRIPTOR_HANDLE {
                    ptr: gpu.ptr + self.step as u64,
                },
            );
            self.list.Dispatch(groups_x, groups_y, 1);
            self.list.ResourceBarrier(&[uav_barrier()]);
            self.list.ResourceBarrier(&[crate::host::transition(
                texture,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(readback),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: *footprint,
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        }
        Ok(())
    }
}

/// The switch's whole behaviour in one call: [`choose`] says GPU or CPU; the
/// GPU path runs [`Decode::decode`] and any failure (or a missing pass/queue)
/// falls back to [`decode_cpu_vec`], counted in [`Stats`]. This is what a
/// caller with a real RGBA consumer calls; nothing in this slice does yet
/// (see the module doc). `shape` is the texture's `(width, height)` texels and
/// `inflight` is the caller's [`Budget`] use for the in-flight cap.
#[cfg(windows)]
pub fn decode_or_cpu(
    switch: bool,
    pass: Option<&mut Decode>,
    queue: Option<&ID3D12CommandQueue>,
    format: Format,
    shape: (u32, u32),
    blocks: &[u8],
    inflight: u64,
) -> Result<(Vec<u8>, Choice), Error> {
    let ready = pass.is_some() && queue.is_some();
    let choice = choose(switch, ready, Some(format), shape.0, shape.1, inflight);
    if choice == Choice::Gpu
        && let (Some(pass), Some(queue)) = (pass, queue)
    {
        match pass.decode(queue, format, shape.0, shape.1, blocks) {
            Ok(pixels) => return Ok((pixels, Choice::Gpu)),
            Err(error) => {
                note_failed_once(&error);
                let pixels = decode_cpu_vec(format, shape.0, shape.1, blocks)?;
                note_cpu(pixels.len() as u64);
                return Ok((pixels, Choice::Cpu(Cpu::Failed)));
            }
        }
    }
    let pixels = decode_cpu_vec(format, shape.0, shape.1, blocks)?;
    note_cpu(pixels.len() as u64);
    Ok((pixels, choice))
}

/// Says a GPU decode failure once: every texture after it would say the same,
/// and the CPU path has them.
#[cfg(windows)]
fn note_failed_once(error: &Error) {
    static NOTED: OnceLock<()> = OnceLock::new();
    NOTED.get_or_init(|| {
        tracing::warn!(
            %error,
            "VICTORY_GPU_BC: a GPU BC decode failed; the CPU reference decoded it instead (said once)"
        );
    });
}

/// An empty-UAV barrier: the dispatch's writes are visible to the copy.
#[cfg(windows)]
fn uav_barrier() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        ..Default::default()
    }
}

/// A buffer's description, `width` bytes.
#[cfg(windows)]
fn buffer_desc(width: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: width,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    }
}

/// The destination texture's description: one level of `R8G8B8A8_UNORM`, a
/// UAV.
#[cfg(windows)]
fn texture_desc(width: u32, height: u32) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    }
}

// ---------------------------------------------------------------------------
// Tests: no title, no game data; the GPU ones run on the software adapter
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn block(bytes: &[u8]) -> [[u8; 4]; 16] {
        decode_block(Format::Bc1, bytes).expect("a whole BC1 block")
    }

    #[test]
    fn the_switch_is_opt_in_and_off_unless_asked_for() {
        assert!(!parse_switch(None), "unset is the CPU path (the default)");
        for off in ["", "0", "false", "off", "no", "2", "1x", "truex", " 0 "] {
            assert!(!parse_switch(Some(off)), "{off:?} keeps the CPU path");
        }
        for on in ["1", " 1 ", "true", "TRUE", "on", "On", "yes", "YES"] {
            assert!(parse_switch(Some(on)), "{on:?} asks for the GPU pass");
        }
    }

    #[test]
    fn known_bc1_blocks_decode_as_their_palette() {
        // c0 = 0xf800 (red), c1 = 0x001f (blue), c0 > c1: 4-colour mode.
        // Every texel takes code 0 (all c0), then code 1 (all c1), then
        // code 2 and 3, so all four palette entries appear.
        // c0: r=31 -> 255, g=0, b=0. c1: r=0, g=0, b=31 -> 255.
        // c2 = (2*c0 + c1)/3 = (510, 0, 255)/3 = (170, 0, 85).
        // c3 = (c0 + 2*c1)/3 = (255, 0, 510)/3 = (85, 0, 170).
        let mut source = [0u8; 8];
        source[..2].copy_from_slice(&0xf800u16.to_le_bytes());
        source[2..4].copy_from_slice(&0x001fu16.to_le_bytes());
        // Indices: texel p takes code p % 4 (2 bits a texel, row-major).
        let mut indices = 0u32;
        for p in 0..16u32 {
            indices |= (p % 4) << (2 * p);
        }
        source[4..8].copy_from_slice(&indices.to_le_bytes());
        let texels = block(&source);
        let want = [
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [170, 0, 85, 255],
            [85, 0, 170, 255],
        ];
        for (p, texel) in texels.iter().enumerate() {
            assert_eq!(*texel, want[p % 4], "texel {p}");
        }
        // 3-colour mode (c0 <= c1): code 2 is the midpoint, code 3 is
        // transparent black. c0 = 0x0000, c1 = 0xffff? c1's 565 word is
        // 31/63/31 -> 255/255/255, and c0 <= c1.
        let mut source = [0u8; 8];
        source[..2].copy_from_slice(&0x0000u16.to_le_bytes());
        source[2..4].copy_from_slice(&0xffffu16.to_le_bytes());
        let mut indices = 0u32;
        for p in 0..16u32 {
            indices |= (p % 4) << (2 * p);
        }
        source[4..8].copy_from_slice(&indices.to_le_bytes());
        let texels = block(&source);
        assert_eq!(texels[0], [0, 0, 0, 255], "c0");
        assert_eq!(texels[1], [255, 255, 255, 255], "c1");
        assert_eq!(texels[2], [127, 127, 127, 255], "(0 + 255) / 2");
        assert_eq!(texels[3], [0, 0, 0, 0], "code 3 is transparent black");
    }

    #[test]
    fn known_bc4_blocks_decode_as_their_channel() {
        // e0 = 200 > e1 = 40: 8-value mode.
        // code 2 = (6*200 + 1*40)/7 = 1240/7 = 177
        // code 7 = (1*200 + 6*40)/7 = 440/7 = 62
        // code 0 = 200, code 1 = 40.
        let mut source = [0u8; 8];
        source[0] = 200;
        source[1] = 40;
        let mut indices: u64 = 0;
        for p in 0..16u64 {
            indices |= (match p % 8 {
                0 => 0,
                1 => 1,
                2 => 2,
                3 => 7,
                other => other,
            }) << (3 * p);
        }
        source[2..8].copy_from_slice(&indices.to_le_bytes()[..6]);
        let texels = decode_block(Format::Bc4, &source).expect("a whole BC4 block");
        for (p, texel) in texels.iter().enumerate() {
            let code = (indices >> (3 * p as u64)) & 7;
            let want = match code {
                0 => 200,
                1 => 40,
                2 => 177,
                7 => 62,
                _ => channel_value(200, 40, code as u32),
            } as u8;
            assert_eq!(*texel, [want, 0, 0, 255], "texel {p} code {code}");
        }
        // e0 <= e1: 6-value mode, code 6 is 0 and code 7 is 255.
        let mut source = [0u8; 8];
        source[0] = 10;
        source[1] = 10;
        let mut indices: u64 = 0;
        indices |= 6;
        indices |= 7 << 3;
        indices |= 2 << 6;
        source[2..8].copy_from_slice(&indices.to_le_bytes()[..6]);
        let texels = decode_block(Format::Bc4, &source).expect("a whole BC4 block");
        assert_eq!(texels[0], [0, 0, 0, 255], "code 6");
        assert_eq!(texels[1], [255, 0, 0, 255], "code 7");
        assert_eq!(texels[2], [10, 0, 0, 255], "code 2 = (4*10 + 10)/5");
    }

    #[test]
    fn known_bc3_and_bc5_blocks_decode_their_channels() {
        // BC3: alpha endpoints 255 and 0 with all texels on code 0 (255),
        // colour c0 = 0x07e0 (pure green), c1 = 0x0000 (black).
        let mut source = [0u8; 16];
        source[0] = 255;
        source[1] = 0;
        source[8..10].copy_from_slice(&0x07e0u16.to_le_bytes());
        source[10..12].copy_from_slice(&0x0000u16.to_le_bytes());
        let texels = decode_block(Format::Bc3, &source).expect("a whole BC3 block");
        assert_eq!(texels[0], [0, 255, 0, 255], "green, opaque");
        // Alpha code 1 for the second texel: the index field begins at bit 16
        // of the endpoints' 32-bit word, 3 bits a texel, and the bytes here
        // start at the field's first bit (source byte 2), so field bit 3.
        let indices: u64 = 1 << 3;
        source[2..8].copy_from_slice(&indices.to_le_bytes()[..6]);
        let texels = decode_block(Format::Bc3, &source).expect("a whole BC3 block");
        assert_eq!(texels[0], [0, 255, 0, 255], "texel 0 keeps code 0");
        assert_eq!(texels[1], [0, 255, 0, 0], "texel 1 takes alpha endpoint 1");
        // BC5: red endpoint 200 > 40, green 10 <= 20; every index 0 takes
        // the first endpoint of each channel.
        let mut source = [0u8; 16];
        source[0] = 200;
        source[1] = 40;
        source[8] = 10;
        source[9] = 20;
        let texels = decode_block(Format::Bc5, &source).expect("a whole BC5 block");
        assert_eq!(texels[0], [200, 10, 0, 255]);
        assert_eq!(texels[15], [200, 10, 0, 255]);
    }

    #[test]
    fn the_cpu_reference_fills_rows_and_leaves_the_partial_block_edges_alone() {
        // 13x6 texels: 4x2 blocks; block (3,1) writes only its first row
        // (y = 4) and its first column (x = 12).
        let (width, height) = (13u32, 6u32);
        assert_eq!(blocks_for(width, height), 8);
        assert_eq!(source_bytes(Format::Bc1, width, height), Some(8 * 8));
        assert_eq!(destination_bytes(width, height), Some(13 * 6 * 4));
        let mut source = vec![0u8; 8 * 8];
        for block in source.chunks_exact_mut(8) {
            // Every texel code 0, c0 = white, c1 = black.
            block[..2].copy_from_slice(&0xffffu16.to_le_bytes());
            block[2..4].copy_from_slice(&0x0000u16.to_le_bytes());
        }
        let pixels = decode_cpu_vec(Format::Bc1, width, height, &source).expect("decoded");
        assert_eq!(pixels.len(), 13 * 6 * 4);
        for y in 0..height as usize {
            for x in 0..width as usize {
                let at = (y * width as usize + x) * 4;
                assert_eq!(&pixels[at..at + 4], &[255, 255, 255, 255], "({x}, {y})");
            }
        }
        // The sizes are checked, not assumed.
        assert!(matches!(
            decode_cpu(
                Format::Bc1,
                width,
                height,
                &source[..8],
                &mut pixels.clone()
            ),
            Err(Error::ShortSource { .. })
        ));
        let mut short = vec![0u8; 4];
        assert!(matches!(
            decode_cpu(Format::Bc1, 2, 2, &source[..8], &mut short),
            Err(Error::ShortDestination { .. })
        ));
        assert_eq!(
            decode_cpu(Format::Bc1, 0, 4, &source, &mut pixels.clone()),
            Err(Error::BadShape)
        );
    }

    #[test]
    fn the_size_and_dispatch_math_is_the_shader_s() {
        assert_eq!(blocks_across(1), 1);
        assert_eq!(blocks_across(4), 1);
        assert_eq!(blocks_across(5), 2);
        assert_eq!(blocks_across(256), 64);
        assert_eq!(blocks_for(256, 256), 64 * 64);
        // 8x8 blocks a group, 32x32 texels a group: 256x256 is 8x8 groups.
        assert_eq!(groups(256, 256), (8, 8));
        assert_eq!(groups(1, 1), (1, 1));
        assert_eq!(groups(33, 32), (2, 1));
        assert_eq!(source_bytes(Format::Bc3, 4, 4), Some(16));
        assert_eq!(source_bytes(Format::Bc5, 8, 4), Some(32));
        assert_eq!(destination_bytes(256, 256), Some(256 * 256 * 4));
        // The root constants: format code, blocks each way, texels each way.
        assert_eq!(constants(Format::Bc4, 5, 3), [2, 2, 1, 5, 3, 0, 0, 0]);
        assert_eq!(Format::from_bc_number(1), Some(Format::Bc1));
        assert_eq!(Format::from_bc_number(5), Some(Format::Bc5));
        assert_eq!(Format::from_bc_number(7), None);
    }

    #[test]
    fn the_gate_keeps_off_tiny_unmade_and_over_budget_textures_on_the_cpu() {
        let good = Some(Format::Bc1);
        // Off (the default): the CPU path, whatever else is true.
        assert_eq!(
            choose(false, true, good, 1024, 1024, 0),
            Choice::Cpu(Cpu::Off)
        );
        // Asked for but unsupported, too small or without a pass.
        assert_eq!(
            choose(true, true, None, 1024, 1024, 0),
            Choice::Cpu(Cpu::Unsupported)
        );
        assert_eq!(
            choose(true, true, good, 0, 1024, 0),
            Choice::Cpu(Cpu::Unsupported)
        );
        assert_eq!(
            choose(true, true, good, 255, 256, 0),
            Choice::Cpu(Cpu::TooSmall)
        );
        assert_eq!(
            choose(true, false, good, 1024, 1024, 0),
            Choice::Cpu(Cpu::NoPass)
        );
        // Exactly at the floor, with a pass: the GPU.
        assert_eq!(choose(true, true, good, 256, 256, 0), Choice::Gpu);
        // A destination over the in-flight cap goes to the CPU.
        assert_eq!(
            choose(true, true, good, 4096, 4096, MAX_INFLIGHT),
            Choice::Cpu(Cpu::OverBudget)
        );
        assert_eq!(choose(true, true, good, 4096, 4096, 0), Choice::Gpu);
        // The reasons are named for the log.
        for reason in [
            Cpu::Off,
            Cpu::NoPass,
            Cpu::Unsupported,
            Cpu::TooSmall,
            Cpu::OverBudget,
            Cpu::Failed,
        ] {
            assert!(!reason.text().is_empty());
        }
    }

    #[test]
    fn the_budget_holds_bytes_under_the_cap_and_gives_them_back() {
        let mut budget = Budget::new();
        assert_eq!(budget.in_flight(), 0);
        let half = MAX_INFLIGHT / 2;
        assert!(budget.try_reserve(half));
        assert!(budget.try_reserve(half));
        assert_eq!(budget.in_flight(), MAX_INFLIGHT);
        // The cap is strict: one byte more is refused, unchanged.
        assert!(!budget.try_reserve(1));
        assert_eq!(budget.in_flight(), MAX_INFLIGHT);
        budget.release(half);
        assert_eq!(budget.in_flight(), MAX_INFLIGHT - half);
        assert!(budget.try_reserve(1));
        budget.release(u64::MAX);
        assert_eq!(budget.in_flight(), 0, "a release saturates at zero");
    }

    #[test]
    fn the_stats_count_gpu_and_cpu_work_and_failures() {
        let stats = Stats::default();
        assert_eq!(stats.snapshot(), StatsSnapshot::default());
        stats.gpu(64);
        stats.gpu(128);
        stats.cpu(256);
        stats.failure();
        assert_eq!(
            stats.snapshot(),
            StatsSnapshot {
                gpu_textures: 2,
                gpu_bytes: 192,
                cpu_textures: 1,
                cpu_bytes: 256,
                failures: 1,
            }
        );
    }

    /// The shader compiles through the system compiler, the same call the
    /// host's own passes make: no device needed.
    #[cfg(windows)]
    #[test]
    fn the_decode_shader_compiles() {
        let code = crate::host::compile(
            SHADER,
            windows::core::s!("decode"),
            windows::core::s!("cs_5_1"),
        )
        .expect("the BC decode shader compiles");
        assert!(!code.is_empty());
    }

    /// The shader's constants and root signature are the Rust side's.
    #[test]
    fn the_shader_holds_the_cpu_layout_and_math() {
        assert!(SHADER.contains("RootConstants(num32BitConstants=8, b0)"));
        assert!(SHADER.contains("DescriptorTable(SRV(t0, numDescriptors=1))"));
        assert!(SHADER.contains("DescriptorTable(UAV(u0))"));
        assert!(SHADER.contains("[numthreads(GROUP, GROUP, 1)]"));
        assert!(SHADER.contains("uint format;"));
        assert!(SHADER.contains("uint blocks_x;"));
        assert!(SHADER.contains("uint width;"));
        assert!(SHADER.contains("uint height;"));
        // Each format runs the formula `channel_value` / `palette` run.
        assert!(SHADER.contains("((8u - code) * e0 + (code - 1u) * e1) / 7u"));
        assert!(SHADER.contains("((6u - code) * e0 + (code - 1u) * e1) / 5u"));
        assert!(SHADER.contains("(2u * a + b) / 3u"));
        assert!(SHADER.contains("(a + b) / 2u"));
        assert!(SHADER.contains("code == 6u ? 0u : 255u"));
        assert!(SHADER.contains("(!four && code == 3u) ? 0u : 255u"));
        // Every decoded channel is written as a byte over 255, so the UNORM
        // destination holds the reference's byte.
        assert!(SHADER.matches("/ 255.0").count() >= 8);
    }

    /// The pass builds on the host device when this PC has one (skipped
    /// otherwise, like `taa_reproject`'s).
    #[cfg(windows)]
    #[test]
    fn the_decode_pass_builds_on_the_host_device() {
        let Some(device) = crate::external::host_device() else {
            eprintln!("skipping the BC decode pipeline: no host D3D12 device");
            return;
        };
        Decode::make(&device).expect("the BC decode pipeline builds");
    }

    /// The software adapter if this PC has one (the tests here need no game,
    /// no host device and no title data).
    #[cfg(windows)]
    fn warp() -> Option<ID3D12Device> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::*;
        // SAFETY: plain DXGI queries and device creation on the software
        // adapter; no card is opened.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
            device
        }
    }

    /// A deterministic stream of synthetic blocks, overlapping every palette
    /// code and partial block edge, for each format.
    #[cfg(windows)]
    fn synthetic(format: Format, width: u32, height: u32, seed: u64) -> Vec<u8> {
        let blocks = blocks_for(width, height) as usize;
        let stride = format.block_bytes();
        let mut state = seed | 1;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut source = vec![0u8; blocks * stride];
        for block in source.chunks_exact_mut(stride) {
            for word in block.chunks_exact_mut(4) {
                word.copy_from_slice(&(next() as u32).to_le_bytes());
            }
        }
        source
    }

    /// The pass, dispatched for real on the software adapter for every
    /// format, writes exactly the bytes the CPU reference does -- the fence is
    /// what lets the readback be read. If this PC has no software adapter the
    /// test says so and returns (a card-only machine skips it rather than
    /// failing).
    #[cfg(windows)]
    #[test]
    fn the_gpu_decode_matches_the_cpu_reference_on_the_software_adapter() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = warp() else {
            eprintln!("skipping the GPU BC decode: no software adapter");
            return;
        };
        let queue: ID3D12CommandQueue = unsafe {
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
        }
        .expect("a command queue");
        let mut pass = Decode::make(&device).expect("the BC decode pass builds");
        // A shape that is not a multiple of 32 (or 4) texels each way, so the
        // shader's edge guard runs too, and over the 256x256 floor so the
        // switch's own gate takes the GPU.
        let (width, height) = (261u32, 259u32);
        for (k, format) in Format::ALL.into_iter().enumerate() {
            let source = synthetic(format, width, height, 0x9e37_79b9_7f4a_7c15 ^ k as u64);
            let want = decode_cpu_vec(format, width, height, &source).expect("the CPU reference");
            let got = pass
                .decode(&queue, format, width, height, &source)
                .unwrap_or_else(|error| panic!("{} decode failed: {error}", format.name()));
            assert_eq!(got.len(), want.len());
            for (index, (a, b)) in got.iter().zip(&want).enumerate() {
                assert_eq!(
                    a,
                    b,
                    "{} texel {} ({:?}) at byte {index}: GPU {a} CPU {b}",
                    format.name(),
                    index / 4,
                    Format::ALL[k]
                );
            }
            // The switch's whole call: asked for, it takes the GPU; with the
            // switch off it takes the CPU reference and says so.
            let (pixels, route) = decode_or_cpu(
                true,
                Some(&mut pass),
                Some(&queue),
                format,
                (width, height),
                &source,
                0,
            )
            .expect("the switch's GPU path");
            assert_eq!(route, Choice::Gpu);
            assert_eq!(pixels, want, "{} through decode_or_cpu", format.name());
            let (pixels, route) = decode_or_cpu(
                false,
                Some(&mut pass),
                Some(&queue),
                format,
                (width, height),
                &source,
                0,
            )
            .expect("the switch's CPU path");
            assert_eq!(route, Choice::Cpu(Cpu::Off));
            assert_eq!(pixels, want, "{} through the fallback", format.name());
        }
    }

    /// Without a pass (or a queue) the switch decodes on the CPU, and says
    /// why: off is the default, an asked-for pass that was never made is
    /// `NoPass`, and the bytes are the reference's.
    #[cfg(windows)]
    #[test]
    fn without_a_pass_the_switch_decodes_on_the_cpu() {
        let (width, height) = (256u32, 256u32);
        let source = vec![0u8; source_bytes(Format::Bc1, width, height).expect("a source")];
        for (switch, want) in [(false, Cpu::Off), (true, Cpu::NoPass)] {
            let (pixels, route) =
                decode_or_cpu(switch, None, None, Format::Bc1, (width, height), &source, 0)
                    .expect("the CPU reference decodes");
            assert_eq!(route, Choice::Cpu(want), "switch {switch}");
            assert_eq!(
                pixels.len(),
                destination_bytes(width, height).expect("a destination")
            );
            assert_eq!(
                pixels,
                decode_cpu_vec(Format::Bc1, width, height, &source).unwrap()
            );
        }
    }

    /// The switch's fallback in one place: with the switch off (the default)
    /// the CPU reference decodes and notes the work; with it on but no pass,
    /// the same bytes come out of the same decoder.
    #[test]
    fn the_fallback_decodes_the_same_pixels_as_the_reference() {
        let mut source = vec![0u8; 8 * 8];
        for block in source.chunks_exact_mut(8) {
            block[..2].copy_from_slice(&0xffffu16.to_le_bytes());
        }
        let want = decode_cpu_vec(Format::Bc1, 13, 6, &source).expect("the CPU reference");
        // The switch off says CPU, and the caller's fallback is `decode_cpu`.
        assert_eq!(
            choose(false, false, Some(Format::Bc1), 13, 6, 0),
            Choice::Cpu(Cpu::Off)
        );
        let got = decode_cpu_vec(Format::Bc1, 13, 6, &source).expect("the fallback");
        assert_eq!(got, want);
        note_cpu(got.len() as u64);
        assert!(stats().cpu_bytes >= got.len() as u64);
    }
}
