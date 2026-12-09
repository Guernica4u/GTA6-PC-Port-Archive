//! The replayer: makes a captured frame's objects again, puts their
//! contents back, and runs the frame as often as asked, with its time on
//! the card and experiments on it (`super::edit`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::ffi::OsStr;
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use super::edit::{self, Clamp, RESULTS};
pub use super::edit::AmbientEdit;
use super::gpu::{self, Seen, Worker};
use super::snap::read_sub;
use super::states::{
    self, COMMON, COPY_DEST, COPY_SOURCE, DEPTH_WRITE, RENDER_TARGET, RESOLVE_DEST, States,
    UNORDERED_ACCESS,
};
use super::wire::{
    self, ALL, Barrier, Cmd, Content, Delta, Frame, Loc, MISSING, NONE, Place, Slot, Va, ZERO, slot,
};

pub mod diverge;
pub mod look;
mod merge;
pub mod pixel;
mod upcopies;

/// The name of the argument clamp's pipeline, by which its passes are
/// recognised.
pub const CLAMP: &str = "victory: argument clamp";
/// The name of the pipeline that compares and hashes card buffers.
pub const COMPARE: &str = "victory: card compare";

/// An upload buffer contents come back through.
const STAGING: u64 = 256 << 20;

/// The most the buffers standing for the memory behind root views of recorded
/// buffers take in all (a buffer reaches as far into the memory as the furthest
/// window a clamp reads: tens of megabytes each; the windows themselves are
/// kilobytes).
const MOST_ROOT_MEMORY: u64 = 1 << 30;

/// Where buffers the CPU saw lie in a replay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Buffers {
    /// Where they lay.
    #[default]
    AsRecorded,
    /// All in the card's memory.
    Card,
    /// All in the PC's memory, the card's own buffers too.
    Pc,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub loops: u32,
    /// Put back, before each run, what the run before changed.
    pub restore: bool,
    /// Time every command, not only lists.
    pub detailed: bool,
    /// Shaders listed.
    pub top: usize,
    /// Where the picture goes (default: `replay.png` in the capture).
    pub image: Option<PathBuf>,
    pub buffers: Buffers,
    /// Of those, only the ones all of these match ([`chosen`]).
    pub only_buffers: Vec<String>,
    pub no_barriers: bool,
    pub merge_barriers: bool,
    pub skip_clamps: bool,
    /// The clamps in batches (`edit::batch_clamps`); 2: carefully.
    pub batch_clamps: u32,
    pub skip_hash_passes: bool,
    pub one_submit: bool,
    /// Submissions with no copies of what the CPU wrote before them joined
    /// to the one before, with a full wait between: as the host sends the
    /// parts it prepared together (`VICTORY_JOIN_SEND`).
    pub join_quiet: bool,
    /// 1: the copies of what the CPU wrote go in the call of the submission
    /// they come before, as the host's own copies do; more: so many
    /// submissions in one call, their copies first, a full wait between
    /// two submissions, as the host sends parts prepared together with
    /// `VICTORY_JOIN_PARTS` and `VICTORY_JOIN_SEND`. 0: each in a call of
    /// its own, as recorded.
    pub join_parts: u32,
    /// Clamp passes that the host's wide batches would have joined to the
    /// one before them (`VICTORY_INDIRECT_BATCH_WIDE`) left out, as
    /// `skip_clamps` does ([`edit::joinable_clamps`]).
    pub join_clamps: bool,
    /// The batched clamps run by this build's pass of one group with a
    /// prefix sum (`VICTORY_CLAMP_SCAN`).
    pub clamp_scan: bool,
    /// Barrier calls of the clamps joined to the call right before them
    /// (`VICTORY_JOIN_CLAMP_BARRIERS`).
    pub merge_clamp_barriers: bool,
    /// The reflections' stand-in (`victory_gpu::replay::support`, `VICTORY_REFLECT_STANDIN`)
    /// after each `CS_TemporalResolve2_Opaque` of the frame: the estimate's
    /// share, the most, the least and whether views with sky keep the title's
    /// (1; 0: not, to see what it does indoors), and whether that counts only
    /// where the title's own light is the sky's (1, `VICTORY_REFLECT_SKYLIT`;
    /// 0: as before), with the cells and points as the capture has them
    /// (recorded with `VICTORY_AMBIENT=<share>`).
    pub reflect: Option<[f32; 5]>,
    /// The stand-in for the indirect light the capture has reads the depth
    /// from this place of the title's table instead (dwords into the table of
    /// root parameter 0: `victory_gpu::replay::support::DEPTH` before and after a fix).
    pub ambient_depth: Option<u32>,
    /// This build's stand-in for the diffuse light (`victory_gpu::replay::support`) in
    /// place of the one the capture has, changed as [`edit::AmbientEdit`]
    /// says (a small share stands for a view whose estimate fell, as when
    /// looking down at the road; 0: the title's own light; a bright region
    /// for a sign coming into view). The report gives the title's own light
    /// and the fill light it found.
    pub ambient: Option<edit::AmbientEdit>,

    /// Copies of what the CPU wrote leave alone what the card wrote in this
    /// run (`merge`).
    pub merge: bool,
    /// A full wait after every command that works.
    pub wait_all: bool,
    /// Each list sent on its own, and waited for.
    pub wait_lists: bool,
    /// Milliseconds the sender waits after each submission, as a title does
    /// that prepares the next one meanwhile: the card stands idle.
    pub pace: f64,
    /// The card kept awake meanwhile (`victory_gpu::replay::support::awake`).
    pub awake: bool,
    /// The work sent to queues other than the drawing one is replayed in
    /// the frame's order, the queues serialized to it
    /// (`VICTORY_REPLAY_QUEUES=0`: left out, as a capture before version 4
    /// has none).
    pub queues: bool,
    /// Run only these lists (by their place in the frame).
    pub only: Option<(u32, u32)>,
    /// The last command that runs (list, command); after it only barriers.
    pub until: Option<(u32, usize)>,
    /// Skip what runs a pipeline whose name or shader hash has one of
    /// these in it.
    pub skip_shaders: Vec<String>,
    /// Shaders taken from this folder where it has them: `<hash>.dxil`, by
    /// the hash the runtime names the title's shader by (ours: by their own).
    pub shaders: Option<PathBuf>,
    /// With `compare`: the folder the shaders of the second are from.
    pub shaders_b: Option<PathBuf>,
    /// Run the frame unchanged first, and compare.
    pub compare: bool,
    /// The debug layer, if it is installed.
    pub debug: bool,
    /// The system's breadcrumbs after every command, as
    /// `VICTORY_D3D12_DRED=light` has them.
    pub breadcrumbs: bool,
    /// Bytes put over buffers' contents wherever the capture brings them
    /// (the frame's start and what the CPU wrote between submissions): to
    /// see what a pass does with other inputs, as the title's own would
    /// have given ([`Poke`]).
    pub pokes: Vec<Poke>,
    /// Each list sent on its own, waited for and logged as it goes, so a card
    /// lost names the list it was lost in (`--trace`, `VICTORY_REPLAY_TRACE=1`).
    pub trace: bool,
    /// The list (by its place in the frame) whose every command is logged
    /// before the frame runs: what it is, its pipeline, and the arguments it
    /// is given (`--trace-list`, `VICTORY_REPLAY_TRACE_LIST`). Implies
    /// [`Self::trace`], so a card lost names the list.
    pub trace_list: Option<u32>,
    /// Where the memory the capture took from behind root views comes from:
    /// the capture's bytes ([`Memory::Captured`]), a buffer of zeros, or none
    /// (the buffers the capture recorded, as before the memory was taken):
    /// `VICTORY_REPLAY_MEMORY`.
    pub memory: Memory,
    /// One copy of each descriptor heap, patched in place with what a
    /// submission's recorded writes change before that submission runs (the
    /// card waited for between submissions), instead of a whole heap copy per
    /// version of it: `VICTORY_REPLAY_HEAP_PATCH` (`0`: the versions).
    pub heap_patch: bool,
}

/// Where the memory a capture took from behind root views comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Memory {
    /// The bytes the capture took, bound where the root views were.
    #[default]
    Captured,
    /// A buffer of zeros where the capture's bytes would be: what a replay
    /// had before it could read them (and what an unread source gives).
    Zeros,
    /// Nothing: the recorded buffers are bound, as a capture without the
    /// memory gives.
    Off,
    /// The memory keyed by a root view's buffer (the capture's own source
    /// buffers) is bound, but not the memory keyed by a bare address (the
    /// bytes behind a buffer that died; `VICTORY_REPLAY_MEMORY=no-address`).
    NoAddress,
}

impl Memory {
    /// From `VICTORY_REPLAY_MEMORY` (`captured` unless told otherwise).
    fn from_env() -> Memory {
        memory_from(std::env::var("VICTORY_REPLAY_MEMORY").ok().as_deref())
    }
}

/// [`Memory`] for a setting: `captured` or unset, `zeros`, `off`.
fn memory_from(value: Option<&str>) -> Memory {
    match value.map(str::trim) {
        Some("zeros") | Some("zero") => Memory::Zeros,
        Some("off") | Some("0") | Some("none") => Memory::Off,
        Some("no-address") | Some("no_address") | Some("address-off") => Memory::NoAddress,
        _ => Memory::Captured,
    }
}

/// `--poke`: `bytes` over buffer `res` from byte `at`, in every copy of the
/// capture that brings those bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poke {
    pub res: u32,
    pub at: u64,
    pub bytes: Vec<u8>,
}

/// Puts the bytes of `pokes` that fall in `into`, which holds buffer
/// `res`'s bytes from `at` on, over them; how many bytes it put.
pub(crate) fn poke(pokes: &[Poke], res: u32, at: u64, into: &mut [u8]) -> usize {
    let mut put = 0;
    for p in pokes.iter().filter(|p| p.res == res) {
        let end = (p.at + p.bytes.len() as u64).min(at + into.len() as u64);
        let start = p.at.max(at);
        if start < end {
            let (from, to) = ((start - p.at) as usize, (start - at) as usize);
            let n = (end - start) as usize;
            into[to..to + n].copy_from_slice(&p.bytes[from..from + n]);
            put += n;
        }
    }
    put
}

/// [`poke`] into `len` bytes from byte `offset` of a mapped upload buffer.
fn poke_staging(pokes: &[Poke], res: u32, at: u64, staging: &ID3D12Resource, offset: u64, len: u64) -> usize {
    if !pokes.iter().any(|p| p.res == res && p.at < at + len && at < p.at + p.bytes.len() as u64) {
        return 0;
    }
    let mut p = std::ptr::null_mut();
    // SAFETY: an upload buffer the player made and filled, not yet copied
    // from (the copies are recorded now); `offset + len` lies in it.
    unsafe {
        if staging.Map(0, None, Some(&mut p)).is_err() {
            return 0;
        }
        let into = std::slice::from_raw_parts_mut(p.cast::<u8>().add(offset as usize), len as usize);
        let put = poke(pokes, res, at, into);
        staging.Unmap(0, None);
        put
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            loops: 5,
            restore: true,
            detailed: false,
            top: 20,
            image: None,
            buffers: Buffers::AsRecorded,
            only_buffers: Vec::new(),
            no_barriers: false,
            merge_barriers: false,
            skip_clamps: false,
            batch_clamps: 0,
            skip_hash_passes: false,
            one_submit: false,
            join_quiet: false,
            join_parts: 0,
            join_clamps: false,
            clamp_scan: false,
            merge_clamp_barriers: false,
            reflect: None,
            ambient_depth: None,
            ambient: None,
            merge: true,
            wait_all: false,
            wait_lists: false,
            pace: 0.0,
            awake: false,
            only: None,
            until: None,
            skip_shaders: Vec::new(),
            shaders: None,
            shaders_b: None,
            compare: false,
            debug: false,
            breadcrumbs: false,
            pokes: Vec::new(),
            queues: queues_from(std::env::var("VICTORY_REPLAY_QUEUES").ok().as_deref()),
            trace: std::env::var("VICTORY_REPLAY_TRACE").is_ok_and(|v| v.trim() == "1"),
            trace_list: std::env::var("VICTORY_REPLAY_TRACE_LIST")
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            memory: Memory::from_env(),
            heap_patch: heap_patch_from(std::env::var("VICTORY_REPLAY_HEAP_PATCH").ok().as_deref()),
        }
    }
}

/// One copy of each descriptor heap, patched in place (`VICTORY_REPLAY_HEAP_PATCH`
/// `0`/`off`/`no`: a copy per version, as before).
fn heap_patch_from(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::trim),
        Some("0") | Some("off") | Some("no") | Some("false")
    )
}

/// Whether the work sent to queues other than the drawing one is replayed
/// (`VICTORY_REPLAY_QUEUES`; `0`/`off`/`no`: left out).
fn queues_from(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::trim),
        Some("0") | Some("off") | Some("no") | Some("false")
    )
}

/// The command-list type a recorded queue kind is (`D3D12_COMMAND_LIST_TYPE`:
/// 0 drawing, 1 compute, 2 copy, 3 bundle). A kind a replay does not make is
/// `None`.
fn queue_list_type(kind: i32) -> Option<D3D12_COMMAND_LIST_TYPE> {
    match kind {
        0 => Some(D3D12_COMMAND_LIST_TYPE_DIRECT),
        1 => Some(D3D12_COMMAND_LIST_TYPE_COMPUTE),
        2 => Some(D3D12_COMMAND_LIST_TYPE_COPY),
        _ => None,
    }
}

/// The frame's work for queues other than the drawing one, in the order it
/// was sent: `(before which drawing submission, its lists, its queue)`. Work
/// before the first drawing submission has 0, work after the last has
/// `steps`.
fn events_by_step(events: &[wire::Event], steps: usize) -> Vec<(usize, Vec<u32>, u32)> {
    let mut out = Vec::new();
    let mut draws = 0usize;
    for event in events {
        match event {
            wire::Event::Draw { .. } => draws += 1,
            wire::Event::Other { queue, lists, .. } => {
                if !lists.is_empty() {
                    out.push((draws.min(steps), lists.clone(), *queue));
                }
            }
        }
    }
    out
}

impl Options {
    fn edited(&self) -> bool {
        self.no_barriers
            || self.merge_barriers
            || self.skip_clamps
            || self.batch_clamps > 0
            || self.skip_hash_passes
            || self.one_submit
            || self.join_quiet
            || self.join_parts > 0
            || self.join_clamps
            || self.clamp_scan
            || self.merge_clamp_barriers
            || self.reflect.is_some()
            || self.ambient_depth.is_some()
            || self.ambient.is_some()
            || self.wait_all
            || self.wait_lists
            || self.only.is_some()
            || !self.skip_shaders.is_empty()
    }

    /// The same without the experiments.
    fn plain(&self) -> Options {
        Options {
            no_barriers: false,
            merge_barriers: false,
            skip_clamps: false,
            batch_clamps: 0,
            skip_hash_passes: false,
            one_submit: false,
            join_quiet: false,
            join_parts: 0,
            join_clamps: false,
            clamp_scan: false,
            merge_clamp_barriers: false,
            reflect: None,
            ambient_depth: None,
            ambient: None,
            wait_all: false,
            wait_lists: false,
            awake: false,
            only: None,
            skip_shaders: Vec::new(),
            ..self.clone()
        }
    }
}

/// How a run went.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Per loop: from the first list's start to the last one's end, in ms.
    pub frame_ms: Vec<f64>,
    /// Per loop: how long the lists of submissions ran.
    pub busy_ms: Vec<f64>,
    /// Per loop: copies of ours that stand for what the CPU wrote.
    pub delta_ms: Vec<f64>,
    /// Of the last loop, by submission: lists, ms.
    pub submits: Vec<(usize, f64)>,
    /// With detailed timing: ms (median of the loops) and count by category.
    pub categories: Vec<(String, f64, u32)>,
    /// With detailed timing: ms, count and name of the costliest pipelines.
    pub shaders: Vec<(f64, u32, String)>,
    /// With detailed timing: the costliest lists, by their place in the
    /// frame: ms (median of the loops) and the pipelines that take most of
    /// it.
    pub lists: Vec<(usize, f64, String)>,
    /// Against the presented picture: dB (infinite: the same), and whether
    /// its bytes are the same.
    pub picture: Option<(f64, bool)>,
    /// Of each loop's picture: dB against the presented one, and its hash.
    pub pictures: Vec<(f64, String)>,
    /// Things to know: from the capture and the replay.
    pub notes: Vec<String>,
}

impl Report {
    pub fn median_ms(&self) -> f64 {
        median(&self.frame_ms)
    }

    /// The report as text.
    pub fn text(&self, what: &str) -> String {
        let mut t = String::new();
        let ms = |v: &[f64]| {
            v.iter()
                .map(|x| format!("{x:.2}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let _ = writeln!(
            t,
            "{what}: {:.2} ms on the card (median of {})",
            self.median_ms(),
            self.frame_ms.len()
        );
        let _ = writeln!(t, "  loops, ms: {}", ms(&self.frame_ms));
        let (busy, delta) = (median(&self.busy_ms), median(&self.delta_ms));
        let idle = (self.median_ms() - busy - delta).max(0.0);
        let _ = writeln!(
            t,
            "  submissions busy {busy:.2} ms, copies standing for CPU writes {delta:.2} ms, between submissions {idle:.2} ms"
        );
        let _ = writeln!(t, "  by submission (lists: ms): {}", {
            self.submits
                .iter()
                .enumerate()
                .map(|(i, (n, ms))| format!("{i} ({n}): {ms:.2}"))
                .collect::<Vec<_>>()
                .join(", ")
        });
        if !self.categories.is_empty() {
            let _ = writeln!(t, "  by kind of command, ms (commands):");
            for (name, ms, n) in &self.categories {
                let _ = writeln!(t, "    {ms:8.2}  {n:6}  {name}");
            }
        }
        if !self.shaders.is_empty() {
            let _ = writeln!(t, "  costliest pipelines, ms (commands):");
            for (ms, n, name) in &self.shaders {
                let _ = writeln!(t, "    {ms:8.2}  {n:6}  {name}");
            }
        }
        if !self.lists.is_empty() {
            let _ = writeln!(t, "  costliest lists, ms (place in the frame: what takes most of it):");
            for (place, ms, what) in &self.lists {
                let _ = writeln!(t, "    {ms:8.2}  {place:4}: {what}");
            }
        }
        match self.picture {
            Some((_, true)) => _ = writeln!(t, "  picture: the same bytes as presented"),
            Some((db, false)) => {
                _ = writeln!(
                    t,
                    "  picture: differs from the presented one, PSNR {db:.1} dB"
                )
            }
            None => {}
        }
        if self.pictures.len() > 1 {
            let all: Vec<String> = self
                .pictures
                .iter()
                .map(|(db, hash)| format!("{db:.1} dB {}", &hash[..8]))
                .collect();
            let kinds: HashSet<&String> = self.pictures.iter().map(|p| &p.1).collect();
            let _ = writeln!(
                t,
                "  pictures of the loops: {} different: {}",
                kinds.len(),
                all.join(", ")
            );
        }
        for n in &self.notes {
            let _ = writeln!(t, "  note: {n}");
        }
        t
    }
}

/// Whether `--only-buffers` means a buffer: all of `only` match it.
/// `name=<text in its name>`, `min=<bytes>`, `max=<bytes>`,
/// `seen=<how the CPU saw it>`, `id=<a>..<b>`; with `!` in front: that does not.
fn chosen(r: &wire::Resource, only: &[String]) -> bool {
    only.iter().all(|f| {
        let (no, f) = match f.strip_prefix('!') {
            Some(f) => (true, f),
            None => (false, f.as_str()),
        };
        let (key, value) = f.split_once('=').unwrap_or(("name", f));
        let number = value.parse().unwrap_or(0u64);
        let is = match key {
            "min" => r.desc.width >= number,
            "max" => r.desc.width <= number,
            "seen" => {
                matches!(&r.place, Place::Committed { props, .. } if format!("{:?}", gpu::seen(props)).eq_ignore_ascii_case(value))
            }
            "id" => value.split_once("..").is_some_and(|(a, b)| {
                (a.parse().unwrap_or(0)..b.parse().unwrap_or(u32::MAX)).contains(&r.id)
            }),
            _ => r.name.contains(value),
        };
        is != no
    })
}

/// A command's category in a list of ours (one that runs no shader of the
/// title's: the host's state preludes, its copies of what the CPU sent up,
/// the card copies' passes), for the detailed timing's sums by owner.
fn of_ours(category: &'static str) -> &'static str {
    match category {
        "barriers" => "barriers (lists of ours)",
        "copies of buffers, PC to card" => "copies of buffers, PC to card (lists of ours)",
        "copies of buffers, card to card" => "copies of buffers, card to card (lists of ours)",
        "copies of buffers, card to PC" => "copies of buffers, card to PC (lists of ours)",
        "copies of buffers, PC to PC" => "copies of buffers, PC to PC (lists of ours)",
        "copies of textures, PC to card" => "copies of textures, PC to card (lists of ours)",
        "copies of textures, card to card" => "copies of textures, card to card (lists of ours)",
        "copies of textures, to the PC" => "copies of textures, to the PC (lists of ours)",
        "copies of whole resources" => "copies of whole resources (lists of ours)",
        "clears" => "clears (lists of ours)",
        "resolves" => "resolves (lists of ours)",
        other => other,
    }
}

/// A buffer view slot's resource, the byte its view begins at in it, and
/// its bytes (shader and unordered access views of buffers).
fn buffer_bytes(s: &Slot) -> Option<(u32, u64, u64)> {
    if s.described == 0 || s.res == NONE {
        return None;
    }
    // SAFETY: the description lies in the slot unaligned, of its kind.
    let (format, first, count, stride) = unsafe {
        match s.kind {
            slot::SRV => {
                let d = s.desc.as_ptr().cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>().read_unaligned();
                if d.ViewDimension != D3D12_SRV_DIMENSION_BUFFER {
                    return None;
                }
                let b = d.Anonymous.Buffer;
                (d.Format.0 as u32, b.FirstElement, b.NumElements, b.StructureByteStride)
            }
            slot::UAV => {
                let d = s.desc.as_ptr().cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>().read_unaligned();
                if d.ViewDimension != D3D12_UAV_DIMENSION_BUFFER {
                    return None;
                }
                let b = d.Anonymous.Buffer;
                (d.Format.0 as u32, b.FirstElement, b.NumElements, b.StructureByteStride)
            }
            _ => return None,
        }
    };
    let element = if stride > 0 {
        u64::from(stride)
    } else {
        victory_gpu::replay::support::element(format).map(|(bytes, _)| bytes)?
    };
    Some((s.res, first.checked_mul(element)?, u64::from(count) * element))
}

/// Whether a slot is a raw buffer view (R32 typeless, the raw flag).
fn raw_slot(s: &Slot) -> bool {
    // SAFETY: as in `buffer_bytes`.
    unsafe {
        match s.kind {
            slot::SRV => {
                let d = s.desc.as_ptr().cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>().read_unaligned();
                d.Format.0 == 39 && d.Anonymous.Buffer.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0
            }
            slot::UAV => {
                let d = s.desc.as_ptr().cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>().read_unaligned();
                d.Format.0 == 39 && d.Anonymous.Buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0
            }
            _ => false,
        }
    }
}

/// Where a view heap's raw twins begin (the host layer's heaps of 2,097,152
/// views; `VICTORY_REPLAY_RAW_VIEWS`).
fn raw_twins_at() -> u32 {
    std::env::var("VICTORY_REPLAY_RAW_VIEWS").ok().and_then(|v| v.parse().ok()).unwrap_or(2_097_152)
}

// ---------------------------------------- views the card takes, or refuses --

/// The format family a DXGI format belongs to: the typeless format of the
/// family it is one of, or itself for the formats that have no typeless one.
/// A view's format is made on a resource of its family ([`format_fits`]).
fn format_family(format: i32) -> i32 {
    match format {
        1..=4 => 1,
        5..=8 => 5,
        9..=14 => 9,
        15..=18 => 15,
        19..=22 => 19,
        23..=25 => 23,
        27..=32 => 27,
        33..=38 => 33,
        39..=43 => 39,
        44..=47 => 44,
        48..=52 => 48,
        53..=59 => 53,
        60..=64 => 60,
        70..=73 => 70,
        74..=77 => 74,
        78..=80 => 78,
        81..=83 => 81,
        84..=86 => 84,
        87..=89 => 87,
        90..=92 => 90,
        other => other,
    }
}

/// Whether `format` is a typeless DXGI format: a view of one is not a call the
/// card takes (typeless formats are for resources; views name typed formats).
fn is_typeless(format: i32) -> bool {
    matches!(
        format,
        1 | 5 | 9 | 15 | 19 | 23 | 27 | 33 | 39 | 44 | 48 | 53 | 60 | 70 | 74 | 78 | 81 | 84 | 87 | 90
    )
}

/// Whether the card takes a view of format `format` on a resource of format
/// `resource`: the same typed format, a depth resource read as its colour
/// counterpart (D32_FLOAT as R32_FLOAT, ...), or a typed format of the family
/// of a typeless resource.
fn format_fits(format: i32, resource: i32) -> bool {
    if format <= 0 || format >= 190 || is_typeless(format) {
        return false;
    }
    if format == resource {
        return true;
    }
    // A depth resource read as its colour counterpart.
    if matches!(
        (resource, format),
        (40, 41) | (20, 21) | (45, 46) | (55, 56)
    ) {
        return true;
    }
    is_typeless(resource) && format_family(format) == format_family(resource)
}

/// Whether `format` can be a typed view's format at all (a typed null view
/// takes no typeless one).
fn format_is_typed(format: i32) -> bool {
    format > 0 && format < 190 && !is_typeless(format)
}

/// The resource's kind a view dimension is of: 1 buffer, 2 Texture1D,
/// 3 Texture2D, 4 Texture3D; `None` for a dimension no view of `kind` has.
fn view_resource_dimension(kind: u8, dimension: i32) -> Option<u8> {
    Some(match (kind, dimension) {
        (slot::SRV, 1 | 11) => 1,
        (slot::SRV, 2 | 3) => 2,
        (slot::SRV, 4..=7 | 9 | 10) => 3,
        (slot::SRV, 8) => 4,
        (slot::UAV, 1) => 1,
        (slot::UAV, 2 | 3) => 2,
        (slot::UAV, 4 | 5) => 3,
        (slot::UAV, 8) => 4,
        (slot::RTV, 1 | 2) => 2,
        (slot::RTV, 3..=6) => 3,
        (slot::RTV, 7) => 4,
        (slot::DSV, 1 | 2) => 2,
        (slot::DSV, 3..=6) => 3,
        _ => return None,
    })
}

/// Whether `format` is a depth or depth-stencil format (a shader-resource view
/// of a depth resource names its colour counterpart, not it).
fn is_depth_format(format: i32) -> bool {
    matches!(format, 20 | 40 | 45 | 55)
}

/// Whether the view `s` is one the card takes on `resource`: the recorded
/// slot bytes can name a format or a dimension the resource was not made with
/// (the heap held another view when they were taken), and `Create*View` for it
/// is an invalid call that removes the device. `va` is the resource's GPU
/// address (a constant buffer's location is relative to it).
fn view_takes(s: &Slot, resource: &wire::Resource, va: u64) -> bool {
    let d = &s.desc;
    let at = |i: usize| u32::from_ne_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    let format = at(0) as i32;
    let view_dimension = at(4) as i32;
    let flags = resource.desc.flags;
    match s.kind {
        slot::CBV => {
            // A buffer's range in 256-byte steps (a constant buffer's start
            // must be 256-byte aligned).
            resource.desc.dimension == 1 && (va + s.address()) % 256 == 0 && at(8) % 256 == 0
        }
        slot::SRV | slot::UAV => {
            let Some(resource_dimension) = view_resource_dimension(s.kind, view_dimension) else {
                return false;
            };
            if resource_dimension != resource.desc.dimension as u8 {
                return false;
            }
            // A resource can deny the access, and a UAV needs the flag.
            if s.kind == slot::UAV {
                if flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 as i32 == 0 {
                    return false;
                }
            } else if flags & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 as i32 != 0 {
                return false;
            }
            if resource_dimension == 1 {
                // A ray-tracing structure's view of its buffer, then the
                // formats: a raw view names R32_TYPELESS, a structured one no
                // format, and both need a buffer made without one; a typed
                // view of a buffer made without one is fine, of one with a
                // format has to fit it.
                if view_dimension == 11 {
                    return flags & D3D12_RESOURCE_FLAG_RAYTRACING_ACCELERATION_STRUCTURE.0 as i32
                        != 0;
                }
                return if format == 0 || format == 39 {
                    resource.desc.format == 0
                } else if resource.desc.format == 0 {
                    format_is_typed(format) && !is_depth_format(format)
                } else {
                    format_fits(format, resource.desc.format) && !is_depth_format(format)
                };
            }
            if !format_fits(format, resource.desc.format) || is_depth_format(format) {
                return false;
            }
            // The mip levels a shader-resource view names, the mip other kinds
            // start at, and the slices, against what the resource has.
            let mips = u32::from(resource.desc.mips).max(1);
            let depth = u32::from(resource.desc.depth).max(1);
            let slices_fit = |first: u32, size: u32, all: u32| {
                first < all
                    && (size == u32::MAX
                        || size == 0
                        || u64::from(first) + u64::from(size) <= u64::from(all))
            };
            let (detailed, levels, slices) = match (s.kind, view_dimension) {
                // Shader-resource views: the mip, its levels, the slices.
                (slot::SRV, 2 | 4 | 8 | 9) => (Some(at(16)), Some(at(20)), None),
                (slot::SRV, 3 | 5 | 10) => (Some(at(16)), Some(at(20)), Some((at(24), at(28)))),
                (slot::SRV, 6) => (None, None, None),
                (slot::SRV, 7) => (None, None, Some((at(16), at(20)))),
                // Unordered-access views: the mip, the slices.
                (slot::UAV, 2) => (Some(at(16)), None, None),
                (slot::UAV, 3) => (Some(at(16)), None, Some((at(20), at(24)))),
                (slot::UAV, 4) => (Some(at(16)), None, None),
                (slot::UAV, 5) => (Some(at(16)), None, Some((at(24), at(28)))),
                (slot::UAV, 8) => (Some(at(16)), None, Some((at(20), at(24)))),
                _ => return false,
            };
            if let Some(detailed) = detailed {
                if detailed >= mips {
                    return false;
                }
                if let Some(levels) = levels
                    && levels != u32::MAX
                    && levels != 0
                    && u64::from(detailed) + u64::from(levels) > u64::from(mips)
                {
                    return false;
                }
            }
            if let Some((first, size)) = slices {
                // Cubes' slices count in cubes; the resource's depth in faces.
                let all = if view_dimension == 10 { depth / 6 } else { depth };
                if !slices_fit(first, size, all.max(1)) {
                    return false;
                }
            }
            // A multisampled view needs a multisampled resource.
            if matches!(view_dimension, 6 | 7) != (resource.desc.samples[0] > 1) {
                return false;
            }
            true
        }
        _ => true,
    }
}

/// Whether the card takes the render-target or depth view `s` on `resource`
/// (`depth`: a depth-stencil view): the same rules as [`view_takes`], with a
/// target's flag and a depth view's depth format.
fn target_takes(depth_view: bool, s: &Slot, resource: &wire::Resource) -> bool {
    let d = &s.desc;
    let at = |i: usize| u32::from_ne_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    let format = at(0) as i32;
    let dimension = at(4) as i32;
    let flags = resource.desc.flags;
    let mips = u32::from(resource.desc.mips).max(1);
    let array = u32::from(resource.desc.depth).max(1);
    let samples = resource.desc.samples[0];
    let slices = |first: u32, size: u32| {
        first < array
            && (size == u32::MAX || size == 0 || u64::from(first) + u64::from(size) <= u64::from(array))
    };
    if depth_view {
        if flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 as i32 == 0
            || !is_depth_format(format)
            || !format_fits(format, resource.desc.format)
        {
            return false;
        }
        match (dimension, resource.desc.dimension) {
            (1 | 2, 2) => {}
            (3 | 4, 3) => {}
            (5 | 6, 3) if samples > 1 => {}
            _ => return false,
        }
        match dimension {
            1 | 3 => at(16) < mips,
            2 | 4 => at(16) < mips && slices(at(20), at(24)),
            6 => slices(at(16), at(20)),
            _ => true,
        }
    } else {
        if flags & D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 as i32 == 0
            || is_depth_format(format)
            || !format_fits(format, resource.desc.format)
        {
            return false;
        }
        match (dimension, resource.desc.dimension) {
            (1 | 2, 2) => {}
            (3 | 4, 3) => {}
            (5 | 6, 3) if samples > 1 => {}
            (7, 4) => {}
            _ => return false,
        }
        match dimension {
            1 | 3 | 7 => at(16) < mips,
            2 => slices(at(20), at(24)),
            4 => at(16) < mips && slices(at(24), at(28)),
            6 => slices(at(16), at(20)),
            _ => true,
        }
    }
}

/// Whether a recorded description alone makes a view the card takes: a null
/// typed view (`res` names no resource) still needs a format and a dimension
/// its kind has (a raw buffer view names R32_TYPELESS, as the host layer's own
/// null buffer views do; a texture names a typed one).
fn null_desc_takes(s: &Slot) -> bool {
    let d = &s.desc;
    let at = |i: usize| u32::from_ne_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    let format = at(0) as i32;
    let dimension = at(4) as i32;
    match s.kind {
        // The size of a null constant buffer's range (its location is 0).
        slot::CBV => at(8) % 256 == 0,
        slot::SRV => {
            if dimension == 11 {
                // A ray-tracing structure's view names no format.
                format == 0
            } else if dimension == 1 {
                // A buffer: a structured view names no format, a raw one
                // R32_TYPELESS (the host layer's own null buffer view), a
                // typed one its.
                format == 0 || format == 39 || (format_is_typed(format) && !is_depth_format(format))
            } else {
                format_is_typed(format)
                    && !is_depth_format(format)
                    && matches!(dimension, 2..=10)
            }
        }
        slot::UAV => {
            let uav = matches!(
                format,
                2..=4 | 6..=8 | 10..=14 | 16..=18 | 24..=26 | 28..=32 | 34..=38 | 41..=43
                    | 49..=52 | 54..=59 | 61..=64
            );
            (uav || (dimension == 1 && (format == 0 || format == 39))) && matches!(dimension, 1..=8)
        }
        _ => true,
    }
}

/// The most descriptors one `CopyDescriptorsSimple` copies (D3D12 refuses a
/// bigger call: invalid, and it removes the device — this capture's bindless
/// heap holds 4,194,304 views, and copying it whole was the descriptor-stage
/// crash after the views were made).
const COPY_AT_MOST: u32 = 1 << 16;

/// What the loading after the descriptor heaps (the contents and the copies to
/// restore from) is left of the card's memory: version heaps are made only
/// from what is over this.
const VERSION_ROOM: u64 = 3 << 30;

/// Copies `count` descriptor slots `step` bytes apart, from `from` to `to`.
///
/// # Safety
/// Both name slots of heaps of the view type, with `count` slots from each.
unsafe fn copy_views(
    device: &ID3D12Device,
    count: u32,
    step: usize,
    to: D3D12_CPU_DESCRIPTOR_HANDLE,
    from: D3D12_CPU_DESCRIPTOR_HANDLE,
    kind: D3D12_DESCRIPTOR_HEAP_TYPE,
) {
    let at = |base: D3D12_CPU_DESCRIPTOR_HANDLE, i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: base.ptr + i as usize * step,
    };
    let mut done = 0;
    while done < count {
        let n = (count - done).min(COPY_AT_MOST);
        // SAFETY: the caller's.
        unsafe { device.CopyDescriptorsSimple(n, at(to, done), at(from, done), kind) };
        done += n;
    }
}
/// Whether `format`'s channels are integers (the class a typed null view has
/// to keep: a view of the other class under a typed handle removes the device,
/// our #335's null-UAV rule).
fn format_is_int(format: i32) -> bool {
    matches!(
        format,
        3 | 4 | 7 | 8 | 12 | 14 | 17 | 18 | 25 | 30 | 32 | 36 | 38 | 42 | 43 | 50 | 52 | 57 | 59 | 62 | 64
    )
}

/// The format of a typed null unordered-access view replacing `format`: the
/// recorded one when it can be a UAV's, else the class's (R32_FLOAT or
/// R32_UINT — a typed handle of the other class removes the device, our
/// #335's rule; typeless formats read as floats, as the host layer's null
/// views have them).
fn null_uav_format(format: i32) -> i32 {
    let uav = matches!(
        format,
        2..=4 | 6..=8 | 10..=14 | 16..=18 | 24..=26 | 28..=32 | 34..=38 | 41..=43 | 49..=52 | 54..=59 | 61..=64
    );
    if uav {
        format
    } else if format_is_int(format) {
        42 // R32_UINT
    } else {
        41 // R32_FLOAT
    }
}

/// The format of a typed null shader-resource view replacing `format`: the
/// recorded one when it can be one, else the class's (a depth resource reads
/// as its colour format; typeless as floats).
fn null_srv_format(format: i32) -> i32 {
    match format {
        40 | 41 => 41, // D32_FLOAT as R32_FLOAT, R32_FLOAT
        20 | 55 => 41,
        45 | 46 => 42,
        _ if format_is_typed(format) => format,
        _ if format_is_int(format) => 42,
        _ => 41,
    }
}

/// The default sampler: `MIN_MAG_MIP_POINT`, addressing clamped.
fn default_sampler() -> D3D12_SAMPLER_DESC {
    D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MaxLOD: f32::MAX,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NONE,
        ..Default::default()
    }
}

/// The view a slot gets instead of one the card refuses: a typed null of the
/// recorded kind and dimension, its format when a null view takes it, and one
/// of its channel class otherwise (the host layer's own null views; a typed
/// handle of the other class removes the device).
///
/// # Safety
/// `at` is a slot of a heap of the view's type.
unsafe fn null_view(
    device: &ID3D12Device,
    s: &Slot,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    sampler: bool,
) {
    let d = &s.desc;
    let at32 = |i: usize| u32::from_ne_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    let format = at32(0) as i32;
    let dimension = at32(4) as i32;
    // SAFETY: a slot of the heap, and a description of the view's kind.
    unsafe {
        match s.kind {
            slot::CBV => device.CreateConstantBufferView(Some(&Default::default()), at),
            slot::SAMPLER => device.CreateSampler(&default_sampler(), at),
            slot::UAV => {
                let dimension = if (1..=8).contains(&dimension) { dimension } else { 4 };
                let d = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT(null_uav_format(format)),
                    ViewDimension: D3D12_UAV_DIMENSION(dimension),
                    ..Default::default()
                };
                device.CreateUnorderedAccessView(None::<&ID3D12Resource>, None::<&ID3D12Resource>, Some(&d), at);
            }
            _ if dimension == 1 && format == 39 => {
                // The host layer's null raw buffer view (`null_buffer_view`):
                // R32_TYPELESS with the raw flag, reading zeros.
                let d = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT(39),
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            NumElements: 1,
                            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                            ..Default::default()
                        },
                    },
                };
                device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&d), at);
            }
            _ => {
                let dimension = if (1..=11).contains(&dimension) { dimension } else { 4 };
                let d = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT(null_srv_format(format)),
                    ViewDimension: D3D12_SRV_DIMENSION(dimension),
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    ..Default::default()
                };
                device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&d), at);
            }
        }
    }
    let _ = sampler;
}
fn median(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// The folder of a capture: `folder`, or the last `capture-<n>` in it that
/// is complete.
pub fn find(folder: &Path) -> Result<PathBuf> {
    if folder.join("frame.bin").exists() {
        return Ok(folder.to_owned());
    }
    let mut best: Option<(u32, PathBuf)> = None;
    for entry in std::fs::read_dir(folder)
        .with_context(|| format!("{}", folder.display()))?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(n) = name.strip_prefix("capture-").and_then(|n| n.parse().ok()) else {
            continue;
        };
        if entry.path().join("frame.bin").exists() && best.as_ref().is_none_or(|b| b.0 < n) {
            best = Some((n, entry.path()));
        }
    }
    best.map(|b| b.1)
        .ok_or_else(|| anyhow!("no capture (frame.bin) in {}", folder.display()))
}

/// The stage and hash by which the runtime names each of the title's shaders
/// in a capture.
pub fn title_shaders(folder: &Path) -> Result<std::collections::BTreeSet<(String, String)>> {
    let frame = Frame::read(&find(folder)?.join("frame.bin"))?;
    let mut all = std::collections::BTreeSet::new();
    for p in &frame.pipelines {
        for part in &p.parts {
            if let wire::Part::Code { blob, .. } = part
                && let Some(hash) = title_hash(p, *blob)
            {
                let at = p.name.find(hash).unwrap_or(0);
                let stage = p.name[..at].trim_end().rsplit(['[', ' ']).next().unwrap_or("");
                all.insert((stage.to_owned(), hash.to_owned()));
            }
        }
    }
    Ok(all)
}

/// The hash by which the runtime names the title's shader that code blob
/// `blob` of pipeline `p` is the translation of.
fn title_hash(p: &wire::Pipeline, blob: u32) -> Option<&str> {
    let kind = p.parts.iter().find_map(|part| match part {
        wire::Part::Code { kind, blob: b } if *b == blob => Some(*kind),
        _ => None,
    })?;
    let stage = match D3D12_PIPELINE_STATE_SUBOBJECT_TYPE(kind) {
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS => "vertex ",
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS => "pixel ",
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS => "mesh ",
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS => "compute ",
        _ => return None,
    };
    let at = p.name.find(stage)? + stage.len();
    p.name.get(at..at + 16)
}

/// Writes the DXIL of the pipelines whose name has `text` in it to `shaders`
/// in the capture, and the pipelines' descriptions; what was written.
pub fn dump(folder: &Path, text: &str) -> Result<Vec<String>> {
    let folder = find(folder)?;
    let frame = Frame::read(&folder.join("frame.bin"))?;
    let file = File::open(folder.join("shaders.bin"))?;
    let to = folder.join("shaders");
    std::fs::create_dir_all(&to)?;
    let mut out = Vec::new();
    for p in frame.pipelines.iter().filter(|p| p.name.contains(text)) {
        let mut line = format!("pipeline {} {}:", p.id, p.name);
        for part in &p.parts {
            match part {
                wire::Part::Code { kind, blob } => {
                    let c = &frame.codes[*blob as usize];
                    let mut bytes = vec![0; c.len as usize];
                    read_at(&file, &mut bytes, c.at)?;
                    let name: String = c.hash[..8].iter().map(|b| format!("{b:02x}")).collect();
                    std::fs::write(to.join(format!("{name}.dxil")), bytes)?;
                    let _ = write!(line, " {kind}={name}.dxil");
                }
                wire::Part::Root { root } => {
                    if let Some((_, blob)) = frame.roots.iter().find(|r| r.0 == *root) {
                        std::fs::write(to.join(format!("root-{root}.bin")), &blob.0)?;
                    }
                    let _ = write!(line, " root-{root}.bin");
                }
                other => {
                    let _ = write!(line, " {other:?}");
                }
            }
        }
        out.push(line);
    }
    Ok(out)
}

/// Writes, one line each, the commands of lists (by their place in the
/// frame), and before them the frame's buffers: `--listing`.
pub fn listing(folder: &Path, lists: (u32, u32), line: &mut dyn FnMut(&str)) -> Result<()> {
    let frame = Frame::read(&find(folder)?.join("frame.bin"))?;
    let pipelines: HashMap<u32, &str> =
        frame.pipelines.iter().map(|p| (p.id, p.name.as_str())).collect();
    for r in &frame.resources {
        if r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0 {
            let place = match &r.place {
                Place::Committed { props, .. } => format!("{:?}", gpu::seen(props)),
                other => format!("{other:?}"),
            };
            line(&format!("buffer {} {} bytes, {place}: {}", r.id, r.desc.width, r.name));
        } else {
            let d = &r.desc;
            line(&format!(
                "texture {} {}x{}x{} mips {} f{} flags {:#x} layout {}, {:?}{}: {}",
                r.id,
                d.width,
                d.height,
                d.depth,
                d.mips,
                d.format,
                d.flags,
                d.layout,
                r.place,
                if r.idle { ", idle" } else { "" },
                r.name
            ));
        }
    }
    // Where `contents.bin` and `deltas.bin` hold what (ZERO: all zeros).
    for c in &frame.contents {
        line(&format!(
            "contents of {} from {:#x}: {} subresources, {:#x} bytes at {:#x} of contents.bin",
            c.res, c.first, c.count, c.len, c.file
        ));
    }
    let mut place = 0;
    for (i, s) in frame.submits.iter().enumerate() {
        // What the CPU wrote before it (copies standing for it in a replay).
        for d in &s.deltas {
            line(&format!(
                "submission {i} copies what the CPU wrote: buffer {} at {:#x}, {:#x} bytes at {:#x} of deltas.bin",
                d.res, d.at, d.len, d.file
            ));
        }
        for &l in s.lists.iter().filter(|&&l| l != MISSING) {
            let here = place;
            place += 1;
            if here < lists.0 || here > lists.1 {
                continue;
            }
            line(&format!("list {here} of submission {i}"));
            for (n, c) in Cmd::all(&frame.lists[l as usize].commands.0)?.iter().enumerate() {
                match c {
                    Cmd::Pipeline { pso } => {
                        line(&format!("{n} Pipeline {pso} {}", pipelines.get(pso).copied().unwrap_or_default()));
                    }
                    c => line(&format!("{n} {c:?}")),
                }
            }
        }
    }
    Ok(())
}

/// Loads a capture and runs it: the whole of `victory replay`. The reports,
/// with what each is of.
pub fn replay(folder: &Path, options: &Options) -> Result<Vec<(String, Report)>> {
    let mut player = Player::load(folder, options)?;
    let mut out = Vec::new();
    if options.compare && (options.edited() || options.shaders_b.is_some()) {
        // Turn by turn: what else the machine does falls on both.
        let image = Some(player.folder.join("replay-unchanged.png"));
        let plain = Options {
            image,
            ..options.plain()
        };
        let mut a = player.prepare(&plain)?;
        // The lists of the first hold its pipelines by name alone: kept.
        let _pipelines = match &options.shaders_b {
            Some(folder) => {
                let kept = std::mem::take(&mut player.pipelines);
                player.make_pipelines(Some(folder))?;
                kept
            }
            None => HashMap::new(),
        };
        let mut b = player.prepare(options)?;
        // (Without, the card's clocks fall between runs: capture-2 took
        // 49 ms a frame instead of 34, with loops from 43 to 56.)
        let _awake = if options.awake { victory_gpu::replay::support::awake::start(&player.device, || true) } else { None };
        let (mut stamps_a, mut stamps_b) = (Vec::new(), Vec::new());
        for _ in 1..options.loops.max(1) {
            stamps_a.push(player.once(&plain, &mut a)?);
            stamps_b.push(player.once(options, &mut b)?);
        }
        // The first's report (and picture) before the second's last loop:
        // taken after it, `replay-unchanged.png` was the second's picture.
        stamps_a.push(player.once(&plain, &mut a)?);
        out.push(("unchanged".into(), player.finish(&plain, a, &stamps_a)?));
        stamps_b.push(player.once(options, &mut b)?);
        out.push(("with the experiments".into(), player.finish(options, b, &stamps_b)?));
        return Ok(out);
    }
    let what = if options.edited() {
        "with the experiments"
    } else {
        "unchanged"
    };
    out.push((what.into(), player.run(options)?));
    Ok(out)
}

/// Bytes the capture took from behind a root view of memory it knew no buffer
/// for, in a buffer of the replay: the memory `[va, va + span)` there, as far
/// as the capture read it (the bytes it did not read are zeros).
struct RecordedMemory {
    /// The address of the root view's memory.
    va: u64,
    /// Where the replay's buffer for it starts.
    gpu: u64,
    /// How far into that memory the buffer reaches (the furthest byte the
    /// capture read, or the start of the memory for a CPU read).
    span: u64,
    _buffer: ID3D12Resource,
}

/// The bytes the capture took from behind a root view that names a recorded
/// buffer (`views.bin`): the memory `[va, va + span)` where the replay puts
/// that buffer at that root view, as far as the capture read it (zeros
/// elsewhere). `zeros`: nothing was read; the replay must not bind the
/// buffer's contents, which the capture cannot give.
struct RootBytes {
    gpu: u64,
    zeros: bool,
}

struct Object {
    res: ID3D12Resource,
    va: u64,
    /// In the capture's `resources`.
    index: usize,
    subs: u32,
}

/// One version of a shader-visible descriptor heap.
struct Version {
    heap: ID3D12DescriptorHeap,
    gpu: u64,
}

pub struct Player {
    pub folder: PathBuf,
    frame: Frame,
    device: ID3D12Device,
    worker: Worker,
    info: Option<ID3D12InfoQueue>,
    frequency: f64,
    objects: HashMap<u32, Object>,
    _heaps: HashMap<u32, ID3D12Heap>,
    /// The heaps whose tiles reserved resources have ([`map_tiles`]).
    _tile_heaps: Vec<ID3D12Heap>,
    roots: HashMap<u32, ID3D12RootSignature>,
    pipelines: HashMap<u32, ID3D12PipelineState>,
    signatures: HashMap<u32, ID3D12CommandSignature>,
    queries: HashMap<u32, ID3D12QueryHeap>,
    /// Descriptor heaps by id, in their versions; each submission's version.
    descriptors: HashMap<u32, (Vec<Version>, u64)>,
    version_of: Vec<usize>,
    /// Whether the heaps are patched in place, one copy, before each
    /// submission (VICTORY_REPLAY_HEAP_PATCH; off: a copy per version).
    heap_patch: bool,
    /// What each submission writes into the heaps that changes them.
    heap_patches: Vec<Vec<(u32, u32, Slot)>>,
    /// The value each patched slot had at the frame's start, to put back
    /// before the next loop.
    heap_initial: HashMap<(u32, u32), Slot>,
    /// How many slot writes were patched into the heaps in this run.
    patched: u64,
    /// A queue per kind and node the frame's work went to besides the
    /// drawing one (`VICTORY_REPLAY_QUEUES`), and the fence their waits
    /// use.
    others: HashMap<u32, ID3D12CommandQueue>,
    other_fence: Option<ID3D12Fence>,
    other_wait: u64,
    /// Lists sent in this run on those queues.
    replayed_other: u64,
    /// `VICTORY_REPLAY_QUEUES`: the work of those queues is replayed.
    queue_work: bool,
    /// Render target and depth views by what they are of.
    targets: HashMap<Slot, D3D12_CPU_DESCRIPTOR_HANDLE>,
    _target_heaps: Vec<ID3D12DescriptorHeap>,
    /// Copies of what the frame changes, as at its start.
    masters: Vec<(u32, ID3D12Resource)>,
    /// Textures whose copy is a buffer of their subresources ([`master_copy`]).
    flat_masters: HashSet<u32>,
    /// What the debug layer said as lists ran, for the report.
    said: Vec<String>,
    /// What the CPU wrote between submissions, and for each submission
    /// where in it.
    deltas: Option<ID3D12Resource>,
    delta_parts: Vec<Vec<(Delta, u64)>>,
    /// States at the start of the frame and after it.
    start: HashMap<u32, Vec<u32>>,
    end: HashMap<u32, Vec<u32>>,
    /// For `Options::merge`.
    merger: Option<merge::Merger>,
    merging: bool,
    /// Resources the card may write in the frame.
    card_writes: HashSet<u32>,
    /// The results of clamp passes ([`RESULTS`]).
    results: Option<ID3D12Resource>,
    /// Other buffers of ours that commands name.
    extra: HashMap<u32, ID3D12Resource>,
    /// A buffer of zeros and its address: what root views of memory the
    /// capture has no buffer for name (`root_view_address`; address 0 makes
    /// the card read address 0 and stop, as the saved capture's
    /// `victory: argument clamp` passes did).
    zeroes: Option<(ID3D12Resource, u64)>,
    /// The bytes the capture took from behind root views of memory it knew no
    /// buffer for ([`wire::MemoryView`]): the replay's buffer of them, the
    /// address they were at, and where they lie in the buffer.
    memory: Vec<RecordedMemory>,
    /// Where the memory behind root views comes from (`--memory`, an
    /// experiment: the capture's bytes, zeros, or none).
    memory_mode: Memory,
    /// The bytes the capture took from behind root views that named recorded
    /// buffers (`views.bin`, [`wire::RootMemory`]), by that buffer and the
    /// offset a replay binds there: the bytes are at the same offsets from
    /// where the replay's own buffer for it lies. `zeros` says the memory is
    /// not in the capture: bind a buffer of zeros, not the buffer's contents.
    root_memory: HashMap<(u32, u64), RootBytes>,
    /// The buffers the root-keyed memory lies in, alive with the player.
    root_buffers: Vec<ID3D12Resource>,
    commands: Vec<Vec<Cmd>>,
    /// Resources in the states of the start (not those of the end).
    fresh: bool,
    /// States as the last run left them (`diverge`).
    at: States,
    notes: Vec<String>,
    /// The title's shaders' program names by their hash, from `names.txt`
    /// in the capture (`victory replay --names`), with " (traces)" for those
    /// that trace rays.
    names: HashMap<String, String>,
}

/// `names.txt`: lines of a hash, a stage, a program name and `traces` if
/// it traces rays.
fn read_names(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let (hash, _stage, name) = (words.next()?, words.next()?, words.next()?);
            let traces = if words.next() == Some("traces") { " (traces)" } else { "" };
            Some((hash.to_owned(), format!("{name}{traces}")))
        })
        .collect()
}

/// What a command of a list is timed as.
type Stamp = (usize, &'static str, u32);

/// With a stamp of a copy to a texture: this bit and the texture's number
/// stand for the pipeline's.
const COPY_TO: u32 = 1 << 31;

/// A list made from commands, with what its timestamps are of.
struct Built {
    _allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    /// The query of its start; its end is the one before the next list's.
    first: u32,
    last: u32,
    stamps: Vec<Stamp>,
}

impl Player {
    pub fn load(folder: &Path, options: &Options) -> Result<Player> {
        let folder = find(folder)?;
        let began = Instant::now();
        let frame = Frame::read(&folder.join("frame.bin"))?;
        let (device, info) = make_device(&frame, options.debug, options.breadcrumbs)?;
        // SAFETY: plain creation and queries.
        let (queue, frequency) = unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })?;
            let frequency = queue.GetTimestampFrequency()? as f64;
            (queue, frequency)
        };
        let commands: Vec<Vec<Cmd>> = frame
            .lists
            .iter()
            .map(|l| Cmd::all(&l.commands.0))
            .collect::<std::result::Result<_, _>>()?;
        // A queue for each kind and node the frame's other work went to: the
        // commands recorded there are sent there again, in the frame's order.
        let mut other_queues: HashMap<u32, ID3D12CommandQueue> = HashMap::new();
        if options.queues {
            let mut seen = HashSet::new();
            for q in &frame.queues {
                if q.kind == D3D12_COMMAND_LIST_TYPE_DIRECT.0 || !seen.insert(q.id) {
                    continue;
                }
                let Some(kind) = queue_list_type(q.kind) else {
                    continue;
                };
                // SAFETY: plain creation.
                let made: windows::core::Result<ID3D12CommandQueue> = unsafe {
                    device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: kind,
                        NodeMask: q.node,
                        ..Default::default()
                    })
                };
                match made {
                    Ok(queue) => {
                        other_queues.insert(q.id, queue);
                    }
                    Err(e) => tracing::warn!(
                        "no queue {} (kind {}, node {}) for the frame's other work: {e}",
                        q.id,
                        q.kind,
                        q.node
                    ),
                }
            }
        }
        let names = std::fs::read_to_string(folder.join("names.txt")).map_or_else(|_| HashMap::new(), |t| read_names(&t));
        let mut player = Player {
            folder,
            worker: Worker::new(&device, &queue)?,
            device,
            info,
            frequency,
            objects: HashMap::new(),
            _heaps: HashMap::new(),
            _tile_heaps: Vec::new(),
            roots: HashMap::new(),
            pipelines: HashMap::new(),
            signatures: HashMap::new(),
            queries: HashMap::new(),
            descriptors: HashMap::new(),
            version_of: Vec::new(),
            heap_patch: options.heap_patch,
            heap_patches: Vec::new(),
            heap_initial: HashMap::new(),
            patched: 0,
            others: other_queues,
            other_fence: None,
            other_wait: 0,
            replayed_other: 0,
            queue_work: options.queues,
            targets: HashMap::new(),
            _target_heaps: Vec::new(),
            masters: Vec::new(),
            flat_masters: HashSet::new(),
            said: Vec::new(),
            deltas: None,
            delta_parts: Vec::new(),
            start: HashMap::new(),
            end: HashMap::new(),
            merger: None,
            merging: false,
            card_writes: HashSet::new(),
            results: None,
            extra: HashMap::new(),
            zeroes: None,
            memory: Vec::new(),
            memory_mode: options.memory,
            root_memory: HashMap::new(),
            root_buffers: Vec::new(),
            commands,
            fresh: true,
            at: States::default(),
            notes: frame
                .notes
                .iter()
                .map(|n| format!("recorder: {n}"))
                .collect(),
            names,
            frame,
        };
        player.make_zeroes()?;
        player.make_memory()?;
        player.check()?;
        let mut steps: Vec<(&str, std::time::Duration)> = Vec::new();
        // Each stage is waited for: a card lost names the stage it was lost
        // in, with what the system knows of it (`Player::lost`).
        let mut stage = |player: &mut Player,
                         what: &'static str,
                         run: &mut dyn FnMut(&mut Player) -> Result<()>|
         -> Result<()> {
            tracing::info!("replay: {what}");
            let at = Instant::now();
            run(player)
                .and_then(|()| Ok(player.worker.idle()?))
                .map_err(|e| e.context(format!("loading the capture: {what}{}", player.lost())))?;
            steps.push((what, at.elapsed()));
            Ok(())
        };
        stage(&mut player, "resources", &mut |p| {
            p.make_resources(options.buffers, &options.only_buffers)
        })?;
        stage(&mut player, "pipelines", &mut |p| p.make_pipelines(options.shaders.as_deref()))?;
        stage(&mut player, "descriptors", &mut |p| p.make_descriptors())?;
        stage(&mut player, "contents", &mut |p| p.load_contents(&options.pokes))?;
        stage(&mut player, "copies to restore from", &mut |p| {
            p.make_masters(options.restore)
        })?;
        if let Some(q) = &player.info {
            let said = debug_messages(q);
            player.notes.extend(said.into_iter().map(|m| format!("loading: {m}")));
        }
        let steps: Vec<String> = steps
            .iter()
            .map(|(w, d)| format!("{w} {:.1} s", d.as_secs_f64()))
            .collect();
        if let Some([budget, used, pc]) = player.memory() {
            let over = if used + 256 > budget {
                ": over the budget, so the system moves memory to the PC's and the times are not the card's"
            } else {
                ""
            };
            player.notes.push(format!(
                "{used} MB of the card's memory used, budget {budget} MB; {pc} MB of the PC's{over}"
            ));
        }
        player.notes.push(format!(
            "loaded in {:.1} s: {}",
            began.elapsed().as_secs_f64(),
            steps.join(", ")
        ));
        Ok(player)
    }

    /// With the card lost: why, the debug layer's errors, and what the
    /// system's device-removed data says (the fault's address and the
    /// allocations there, the lists that did not finish and where they
    /// stopped). Empty while the card is there.
    fn lost(&self) -> String {
        // SAFETY: plain queries.
        let Err(why) = (unsafe { self.device.GetDeviceRemovedReason() }) else {
            return String::new();
        };
        let mut text = format!("; the card was lost: {why}");
        if let Some(q) = &self.info {
            for m in debug_messages(q) {
                let _ = write!(text, "; {m}");
            }
        }
        text.push_str(&gpu::removal_data(&self.device));
        text
    }

    /// What was noted of the capture and the loading.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    fn note(&mut self, n: String) {
        tracing::warn!("{n}");
        self.notes.push(n);
    }

    /// Says what of the frame is not there.
    fn check(&mut self) -> Result<()> {
        let missing = self
            .frame
            .submits
            .iter()
            .flat_map(|s| &s.lists)
            .filter(|&&l| l == MISSING)
            .count();
        if missing > 0 {
            self.note(format!(
                "{missing} lists of the frame were not recorded: the frame is incomplete"
            ));
        }
        if self.frame.submits.is_empty() {
            bail!("the capture has no submission");
        }
        let root_views: Vec<u64> = self
            .commands
            .iter()
            .flatten()
            .filter_map(|c| match c {
                Cmd::RootView {
                    va: Va::Unknown { address },
                    ..
                } => Some(*address),
                _ => None,
            })
            .collect();
        if !root_views.is_empty() {
            // Of those, whose bytes the capture took (a capture of this
            // build: `wire::MemoryView`); the others read a buffer of zeros.
            // A view the card read (`wire::source::CARD`) is card memory the
            // CPU cannot read; the bytes are the same to the replay.
            let recorded = self
                .frame
                .memory_views
                .0
                .iter()
                .filter(|v| v.readable > 0 && !v.bytes.0.is_empty())
                .map(|v| (v.va, v.at + v.bytes.0.len() as u64, v.source))
                .collect::<Vec<_>>();
            let held = |address: u64| {
                recorded
                    .iter()
                    .find(|&&(va, span, _)| address >= va && address - va < span)
                    .map(|&(_, _, source)| source)
            };
            let taken = root_views.iter().filter(|&&a| held(a).is_some()).count();
            let with_card = root_views
                .iter()
                .filter(|&&a| held(a) == Some(wire::source::CARD))
                .count();
            let unknown = root_views.len();
            if taken == unknown {
                if with_card > 0 {
                    self.note(format!(
                        "{unknown} root views name memory in no known buffer: the bytes recorded behind them are read ({with_card} of them read with the card)"
                    ));
                } else {
                    self.note(format!(
                        "{unknown} root views name memory in no known buffer: the bytes recorded behind them are read"
                    ));
                }
            } else if taken > 0 {
                self.note(format!(
                    "{unknown} root views name memory in no known buffer: {taken} read the bytes recorded behind them ({with_card} of them read with the card), {} a buffer of zeros",
                    unknown - taken
                ));
            } else {
                self.note(format!(
                    "{unknown} root views name memory in no known buffer: they read a buffer of zeros"
                ));
            }
        }
        if !self.root_memory.is_empty() {
            // Root views of recorded buffers: the capture may hold the
            // memory behind them (read with the card), or say it could not.
            let (mut card, mut zeros) = (0u64, 0u64);
            for c in self.commands.iter().flatten() {
                if let Cmd::RootView {
                    va: Va::At { res, offset },
                    ..
                } = c
                    && let Some(bytes) = self.root_memory.get(&(*res, *offset))
                {
                    if bytes.zeros {
                        zeros += 1;
                    } else {
                        card += 1;
                    }
                }
            }
            if card + zeros > 0 {
                self.note(format!(
                    "{card} root views read the memory the capture took from behind the buffer they name; {zeros} read zeros there (the capture could not take it)"
                ));
            }
        }
        let views = self
            .commands
            .iter()
            .flatten()
            .map(|c| match c {
                Cmd::VertexBuffers { views: Some(all), .. } => {
                    all.iter().filter(|(va, _, _)| matches!(va, Va::Unknown { .. })).count()
                }
                Cmd::IndexBuffer { view: Some((Va::Unknown { .. }, _, _)) } => 1,
                _ => 0,
            })
            .sum::<usize>();
        if views > 0 {
            self.note(format!(
                "{views} vertex or index buffer views name memory in no known buffer: they are empty in the replay (read as zeros)"
            ));
        }
        // Arguments of indirect calls that are addresses: the replay's
        // buffers lie elsewhere, so they would name memory of nothing.
        let addressed: HashSet<u32> = self
            .frame
            .signatures
            .iter()
            .filter(|s| {
                s.args.iter().any(|a| {
                    [
                        D3D12_INDIRECT_ARGUMENT_TYPE_VERTEX_BUFFER_VIEW,
                        D3D12_INDIRECT_ARGUMENT_TYPE_INDEX_BUFFER_VIEW,
                        D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT_BUFFER_VIEW,
                        D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW,
                        D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW,
                    ]
                    .contains(&D3D12_INDIRECT_ARGUMENT_TYPE(a[0] as i32))
                })
            })
            .map(|s| s.id)
            .collect();
        let calls = self
            .commands
            .iter()
            .flatten()
            .filter(|c| matches!(c, Cmd::Indirect { signature, .. } if addressed.contains(signature)))
            .count();
        if calls > 0 {
            self.note(format!(
                "{calls} indirect calls take addresses from their arguments, which are not rewritten: they would read memory of nothing"
            ));
        }
        Ok(())
    }

    fn resource(&self, id: u32) -> Option<&ID3D12Resource> {
        if id == RESULTS {
            return self.results.as_ref();
        }
        self.objects
            .get(&id)
            .map(|o| &o.res)
            .or_else(|| self.extra.get(&id))
    }

    fn va(&self, va: &Va) -> u64 {
        match va {
            Va::At { res, offset } => self.objects.get(res).map_or(0, |o| o.va + offset),
            _ => 0,
        }
    }

    /// A buffer of zeros and its address (16 MiB, in memory the PC sees: the
    /// card reads zeros from it), made for the root views of memory the
    /// capture has no buffer for.
    fn make_zeroes(&mut self) -> Result<()> {
        const BYTES: u64 = 16 << 20;
        let (buffer, data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_UPLOAD,
            BYTES,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        // SAFETY: the mapping of the buffer just made, of BYTES bytes.
        unsafe { std::ptr::write_bytes(data, 0, BYTES as usize) };
        // SAFETY: a live buffer.
        let va = unsafe { buffer.GetGPUVirtualAddress() };
        self.zeroes = Some((buffer, va));
        Ok(())
    }

    /// Buffers of the bytes the capture took from behind root views whose
    /// memory a replay cannot trust from the recorded buffers: `frame.bin`'s
    /// address-keyed views ([`wire::MemoryView`]) and `views.bin`'s
    /// buffer-keyed ones ([`wire::RootMemory`]). The capture takes only the
    /// windows a clamp pass reads, which may lie tens of megabytes into the
    /// memory: one buffer stands for the memory from the root view's address
    /// on, zeros where nothing was read. A root view may be a shader or
    /// constant resource view (the memory in the PC's, mapped) or an
    /// unordered-access one (which needs the card's memory).
    fn make_memory(&mut self) -> Result<()> {
        match self.memory_mode {
            Memory::Off => {
                self.note(
                    "VICTORY_REPLAY_MEMORY=off: the recorded buffers are bound, as a capture without the memory gives"
                        .into(),
                );
                return Ok(());
            }
            Memory::Zeros => {
                if let Ok(views) = wire::Views::read(&self.folder.join("views.bin")) {
                    for root in views.roots {
                        self.root_memory
                            .insert((root.res, root.offset), RootBytes { gpu: 0, zeros: true });
                    }
                }
                self.note(
                    "VICTORY_REPLAY_MEMORY=zeros: every root view with captured memory reads zeros"
                        .into(),
                );
                return Ok(());
            }
            Memory::Captured | Memory::NoAddress => {}
        }
        if self.memory_mode == Memory::NoAddress {
            self.note(
                "VICTORY_REPLAY_MEMORY=no-address: the memory behind bare addresses (a buffer that died) is not bound; those root views read zeros"
                    .into(),
            );
        }
        let mut groups: BTreeMap<u64, Vec<wire::MemoryView>> = BTreeMap::new();
        for view in &self.frame.memory_views.0 {
            if view.bytes.0.is_empty() || view.readable == 0 {
                continue;
            }
            groups.entry(view.va).or_default().push(view.clone());
        }
        let (mut made_buffers, mut made_bytes) = (0u32, 0u64);
        for (va, views) in groups {
            if self.memory_mode == Memory::NoAddress {
                self.note(format!(
                    "the memory behind {va:#x} (a buffer that died) is not bound: its root views read zeros"
                ));
                continue;
            }
            let span = views
                .iter()
                .map(|v| v.at + v.bytes.0.len() as u64)
                .max()
                .unwrap_or(0);
            if span == 0 {
                continue;
            }
            if span > super::record::MEMORY_SPAN {
                self.note(format!(
                    "a root view's memory at {va:#x} reaches {span:#x} in, further than a replay keeps: the furthest windows are left as zeros"
                ));
                continue;
            }
            let needs_uav = self.commands.iter().flatten().any(|c| {
                matches!(
                    c,
                    Cmd::RootView {
                        kind: slot::UAV,
                        va: Va::Unknown { address },
                        ..
                    } if *address >= va && *address - va < span
                )
            });
            let windows: Vec<(u64, &[u8])> =
                views.iter().map(|v| (v.at, v.bytes.0.as_slice())).collect();
            let buffer = if needs_uav {
                self.memory_in_card(&windows, span)?
            } else {
                self.memory_in_the_pc(&windows, span)?
            };
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            if gpu == 0 {
                continue;
            }
            self.memory.push(RecordedMemory {
                va,
                gpu,
                span,
                _buffer: buffer,
            });
            made_buffers += 1;
            made_bytes += span;
        }
        // The memory of root views that name recorded buffers, if the capture
        // took it (`views.bin`; a capture of this build's recorder).
        let views_path = self.folder.join("views.bin");
        let views = match wire::Views::read(&views_path) {
            Ok(views) => views,
            Err(e) => {
                if views_path.exists() {
                    self.note(format!("the capture's views.bin: {e}"));
                }
                return Ok(());
            }
        };
        let mut roots: BTreeMap<(u32, u64), Vec<wire::RootMemory>> = BTreeMap::new();
        for root in views.roots {
            roots.entry((root.res, root.offset)).or_default().push(root);
        }
        // The buffers stand for the memory from each root view's address on:
        // a clamp may read its records a hundred megabytes in, so one buffer
        // can be that long even when the windows are tiny. Cap the lot.
        let mut spans: u64 = 0;
        for (key, all) in roots {
            let reads: Vec<&wire::RootMemory> = all
                .iter()
                .filter(|r| r.readable > 0 && !r.bytes.0.is_empty() && r.source != wire::source::ZEROS)
                .collect();
            let span = reads
                .iter()
                .map(|r| r.at + r.bytes.0.len() as u64)
                .max()
                .unwrap_or(0);
            let too_long = reads.is_empty()
                || span == 0
                || span > super::record::MEMORY_SPAN
                || spans.saturating_add(span) > MOST_ROOT_MEMORY;
            if too_long {
                if !reads.is_empty() {
                    self.note(format!(
                        "the memory a root view of buffer {} at {:#x} reaches {span:#x} in, further than a replay keeps (or past its total): zeros there",
                        key.0, key.1
                    ));
                }
                self.root_memory
                    .insert(key, RootBytes { gpu: 0, zeros: true });
                continue;
            }
            spans += span;
            let needs_uav = key_is_uav(&self.commands, key);
            let windows: Vec<(u64, &[u8])> =
                reads.iter().map(|r| (r.at, r.bytes.0.as_slice())).collect();
            let buffer = if needs_uav {
                self.memory_in_card(&windows, span)?
            } else {
                self.memory_in_the_pc(&windows, span)?
            };
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            if gpu == 0 {
                self.root_memory.insert(
                    key,
                    RootBytes { gpu: 0, zeros: true },
                );
                continue;
            }
            if needs_uav {
                self.note(format!(
                    "the memory behind buffer {} at {:#x} is bound from the card's memory (an unordered-access root view names it)",
                    key.0, key.1
                ));
            }
            self.root_buffers.push(buffer);
            self.root_memory.insert(key, RootBytes { gpu, zeros: false });
            made_buffers += 1;
            made_bytes += span;
        }
        if matches!(self.memory_mode, Memory::Captured | Memory::NoAddress) {
            tracing::info!(
                "replay: the capture's memory behind root views: {made_buffers} buffers, {} MB, {} root views bound from it",
                made_bytes >> 20,
                self.root_memory.len()
            );
        }
        Ok(())
    }

    /// The recorded windows of one root view's memory in a buffer the PC sees
    /// (a mapped upload buffer, which a shader or constant resource view may
    /// name). The bytes of the windows, zeros elsewhere.
    fn memory_in_the_pc(&self, windows: &[(u64, &[u8])], span: u64) -> Result<ID3D12Resource> {
        let (buffer, data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_UPLOAD,
            span,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        // SAFETY: the mapping of the buffer just made, `span` bytes; the
        // windows are inside it (the span is their furthest end).
        unsafe {
            std::ptr::write_bytes(data, 0, span as usize);
            for (at, bytes) in windows {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.add(*at as usize), bytes.len());
            }
        }
        Ok(buffer)
    }

    /// The recorded windows of one root view's memory in a buffer of the
    /// card's (an unordered-access root view of it may be written by shaders;
    /// upload memory cannot be). The windows are copied up from the PC through
    /// a staging buffer, zeros elsewhere.
    fn memory_in_card(&mut self, windows: &[(u64, &[u8])], span: u64) -> Result<ID3D12Resource> {
        let (staging, data) =
            gpu::buffer(&self.device, D3D12_HEAP_TYPE_UPLOAD, span, D3D12_RESOURCE_FLAG_NONE)?;
        // SAFETY: the staging mapping, `span` bytes; the windows are in it.
        unsafe {
            std::ptr::write_bytes(data, 0, span as usize);
            for (at, bytes) in windows {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.add(*at as usize), bytes.len());
            }
        }
        let (buffer, _) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_DEFAULT,
            span,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )?;
        // Piece by piece: a buffer of hundreds of megabytes is not one copy.
        const PIECE: u64 = 8 << 20;
        for at in (0..span).step_by(PIECE as usize) {
            let len = PIECE.min(span - at);
            self.worker.run(|list| {
                // SAFETY: an open list; the two buffers are live and the copy
                // lies in them.
                unsafe {
                    list.ResourceBarrier(&[gpu::transition(
                        &buffer,
                        ALL,
                        COMMON,
                        COPY_DEST,
                    )]);
                    list.CopyBufferRegion(&buffer, at, &staging, at, len);
                    list.ResourceBarrier(&[gpu::transition(
                        &buffer,
                        ALL,
                        COPY_DEST,
                        COMMON,
                    )]);
                }
            })?;
        }
        drop(staging);
        Ok(buffer)
    }

    /// The address a root view is set to: where the capture's buffer is, or a
    /// buffer of zeros for memory the capture has no buffer for (a root view
    /// of address 0 makes the card read from 0 and stop: the saved capture's
    /// `victory: argument clamp` dispatch did, 0x887A0006).
    fn root_view_address(&self, va: &Va) -> u64 {
        let zeros = self.zeroes.as_ref().map(|(_, zeros)| *zeros);
        match va {
            Va::At { res, offset } => {
                if let Some(gpu) = root_memory_at(&self.root_memory, *res, *offset) {
                    // The capture could not give this buffer's memory (0):
                    // zeros, never whatever the replay's buffer holds.
                    return if gpu == 0 { zeros.unwrap_or(0) } else { gpu };
                }
            }
            Va::Unknown { address } => {
                if let Some(at) = recorded_address(&self.memory, *address) {
                    return at;
                }
            }
            Va::Null {} => {}
        }
        root_address(self.va(va), zeros)
    }

    fn make_resources(&mut self, buffers: Buffers, only: &[String]) -> Result<()> {
        // A heap of memory the CPU sees becomes one the card may write too:
        // what the CPU wrote is put back by the card.
        let props = |p: &wire::HeapProps, buffer: bool| -> D3D12_HEAP_PROPERTIES {
            let pc = |page| D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: page,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            };
            let card = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            match (gpu::seen(p), buffers) {
                (Seen::ReadBack, _) => gpu::to_props(p),
                (_, Buffers::Card) if buffer => card,
                (Seen::No, Buffers::Pc) if buffer => pc(D3D12_CPU_PAGE_PROPERTY_WRITE_BACK),
                (Seen::Combined, _) if p.kind > D3D12_HEAP_TYPE_CUSTOM.0 => card,
                (Seen::Combined, _) => pc(D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE),
                _ => gpu::to_props(p),
            }
        };
        let used_by_buffers_only: HashSet<u32> = {
            let mut textures = HashSet::new();
            for r in &self.frame.resources {
                if let Place::Placed { heap, .. } = r.place
                    && r.desc.dimension != D3D12_RESOURCE_DIMENSION_BUFFER.0
                {
                    textures.insert(heap);
                }
            }
            self.frame
                .heaps
                .iter()
                .map(|h| h.id)
                .filter(|id| !textures.contains(id))
                .collect()
        };
        for h in &self.frame.heaps {
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: h.size,
                Properties: props(&h.props, only.is_empty() && used_by_buffers_only.contains(&h.id)),
                Alignment: h.alignment,
                Flags: heap_flags(h.flags),
            };
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: plain creation.
            unsafe { self.device.CreateHeap(&desc, &mut heap) }
                .with_context(|| format!("heap {}", h.id))?;
            self._heaps.extend(heap.map(|heap| (h.id, heap)));
        }
        let mut failed = 0;
        let mut moves: BTreeMap<String, (u32, u64)> = BTreeMap::new();
        for (index, r) in self.frame.resources.iter().enumerate() {
            let is_buffer = r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0;
            let moved = is_buffer && chosen(r, only);
            if moved && let Place::Committed { props, .. } = &r.place {
                let seen = gpu::seen(props);
                let m = moves.entry(format!("{seen:?}")).or_insert((0u32, 0u64));
                *m = (m.0 + 1, m.1 + r.desc.width);
            }
            let mut desc = gpu::to_desc(&r.desc);
            // Heaps are made without sharing across adapters (`heap_flags`), so a
            // resource cannot ask for it: buffers placed in a heap the host
            // opened from title memory (renderer port 1) have the flag, and
            // were refused ("parameter incorrect"), and the frame's work on
            // them read nothing, or hung the card.
            desc.Flags &= !D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER;
            let mut made: Option<ID3D12Resource> = None;
            let clear: Option<D3D12_CLEAR_VALUE> = r.clear.map(|c| {
                // SAFETY: 20 bytes that were a clear value.
                unsafe { std::mem::transmute::<[u32; 5], D3D12_CLEAR_VALUE>(c) }
            });
            let clear = clear.as_ref().map(|c| c as *const _);
            // SAFETY: plain creation from a description the host took.
            let result = unsafe {
                match &r.place {
                    Place::Placed { heap, offset } => match self._heaps.get(heap) {
                        Some(h) => self.device.CreatePlacedResource(
                            h,
                            *offset,
                            &desc,
                            D3D12_RESOURCE_STATE_COMMON,
                            clear,
                            &mut made,
                        ),
                        None => Err(windows::core::Error::empty()),
                    },
                    Place::Committed { props: p, flags } => {
                        let p = props(p, moved);
                        let state = if p.Type == D3D12_HEAP_TYPE_READBACK {
                            D3D12_RESOURCE_STATE_COPY_DEST
                        } else {
                            D3D12_RESOURCE_STATE_COMMON
                        };
                        self.device.CreateCommittedResource(
                            &p,
                            heap_flags(*flags),
                            &desc,
                            state,
                            clear,
                            &mut made,
                        )
                    }
                    Place::BackBuffer {} => {
                        let p = D3D12_HEAP_PROPERTIES {
                            Type: D3D12_HEAP_TYPE_DEFAULT,
                            ..Default::default()
                        };
                        self.device.CreateCommittedResource(
                            &p,
                            D3D12_HEAP_FLAG_NONE,
                            &desc,
                            D3D12_RESOURCE_STATE_COMMON,
                            None,
                            &mut made,
                        )
                    }
                    Place::Reserved { .. } => self.device.CreateReservedResource(
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        clear,
                        &mut made,
                    ),
                }
            };
            match (result, made) {
                (Ok(()), Some(res)) => {
                    if let Place::Reserved { regions } = &r.place {
                        match map_tiles(&self.device, &self.worker.queue, &res, regions, is_buffer)
                        {
                            Ok(heaps) => self._tile_heaps.extend(heaps),
                            Err(e) => {
                                tracing::warn!(
                                    "tiles of reserved resource {} not mapped: {e:?}",
                                    r.id
                                );
                                failed += 1;
                            }
                        }
                    }
                    // SAFETY: a live resource.
                    let va = if is_buffer {
                        unsafe { res.GetGPUVirtualAddress() }
                    } else {
                        0
                    };
                    // By its number in device-removed data (`lost`).
                    let named = windows::core::HSTRING::from(format!("{} {}", r.id, r.name));
                    // SAFETY: a live resource; the name is copied.
                    let _ = unsafe { res.SetName(&named) };
                    self.objects.insert(
                        r.id,
                        Object {
                            res,
                            va,
                            index,
                            subs: gpu::subresources(&r.desc),
                        },
                    );
                }
                (e, _) => {
                    if failed == 0 {
                        tracing::warn!("resource {} not made: {e:?}: {r:?}", r.id);
                    }
                    failed += 1;
                }
            }
            if !is_buffer {
                self.start.insert(r.id, r.state.clone());
            }
        }
        if failed > 0 {
            self.note(format!("{failed} resources could not be made again"));
        }
        if buffers != Buffers::AsRecorded {
            self.notes.push(format!(
                "--buffers is of, by how the CPU saw them (buffers, bytes): {moves:?}"
            ));
        }
        Ok(())
    }

    fn make_pipelines(&mut self, shaders: Option<&Path>) -> Result<()> {
        for (id, blob) in &self.frame.roots {
            if self.roots.contains_key(id) {
                // (Made for another set of shaders: the root signatures are the same.)
                continue;
            }
            // SAFETY: a blob the host took.
            let root = unsafe { self.device.CreateRootSignature(0, &blob.0) }
                .with_context(|| format!("root signature {id}"))?;
            self.roots.insert(*id, root);
        }
        for s in &self.frame.signatures {
            if self.signatures.contains_key(&s.id) {
                continue;
            }
            let desc = D3D12_COMMAND_SIGNATURE_DESC {
                ByteStride: s.stride,
                NumArgumentDescs: s.args.len() as u32,
                pArgumentDescs: s.args.as_ptr().cast(),
                NodeMask: 0,
            };
            let mut made: Option<ID3D12CommandSignature> = None;
            // SAFETY: a description the host took.
            unsafe {
                self.device
                    .CreateCommandSignature(&desc, self.roots.get(&s.root), &mut made)?
            };
            self.signatures.extend(made.map(|m| (s.id, m)));
        }
        for q in &self.frame.query_heaps {
            if self.queries.contains_key(&q.id) {
                continue;
            }
            let desc = D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE(q.kind),
                Count: q.count,
                NodeMask: 0,
            };
            let mut made: Option<ID3D12QueryHeap> = None;
            // SAFETY: plain creation.
            unsafe { self.device.CreateQueryHeap(&desc, &mut made)? };
            self.queries.extend(made.map(|m| (q.id, m)));
        }
        let file = File::open(self.folder.join("shaders.bin"))?;
        let device: ID3D12Device2 = self.device.cast()?;
        let next = AtomicUsize::new(0);
        type Made = std::result::Result<ID3D12PipelineState, String>;
        let made: std::sync::Mutex<Vec<(u32, Made)>> = std::sync::Mutex::default();
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get() / 2)
            .max(1);
        let (frame, roots) = (&self.frame, &self.roots);
        let (swapped, kept) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while let Some(p) = frame.pipelines.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let recorded = |i: u32| {
                            let c = frame.codes.get(i as usize)?;
                            let mut bytes = vec![0; c.len as usize];
                            read_at(&file, &mut bytes, c.at).ok()?;
                            Some(bytes)
                        };
                        let root = |id: u32| roots.get(&id).cloned();
                        let taken = std::cell::Cell::new(false);
                        let mut m = super::pso::make(&device, &p.parts, root, |i| {
                            let other = shaders.and_then(|dir| {
                                let own = || frame.codes.get(i as usize).map(|c| c.hash[..8].iter().map(|b| format!("{b:02x}")).collect());
                                let hash = title_hash(p, i).map(str::to_owned).or_else(own)?;
                                std::fs::read(dir.join(format!("{hash}.dxil"))).ok()
                            });
                            taken.set(taken.get() || other.is_some());
                            other.or_else(|| recorded(i))
                        });
                        if taken.get() && m.is_err() {
                            // Not for the root signature or the other stage recorded.
                            kept.fetch_add(1, Ordering::Relaxed);
                            m = super::pso::make(&device, &p.parts, root, recorded);
                        } else if taken.get() {
                            swapped.fetch_add(1, Ordering::Relaxed);
                        }
                        made.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push((p.id, m));
                    }
                });
            }
        });
        let mut refused = Vec::new();
        for (id, m) in made.into_inner().unwrap_or_else(|e| e.into_inner()) {
            match m {
                Ok(p) => drop(self.pipelines.insert(id, p)),
                Err(e) => refused.push((id, e)),
            }
        }
        if shaders.is_some() {
            let n = format!(
                "{} of {} pipelines made with shaders of the folder given, {} refused with them (as recorded)",
                swapped.into_inner(),
                self.frame.pipelines.len(),
                kept.into_inner()
            );
            self.note(n);
        }
        if let Some((id, e)) = refused.first() {
            let n = format!(
                "{} pipelines could not be made again, first {}: {e}",
                refused.len(),
                self.pipeline_name(*id)
            );
            self.note(n);
        }
        Ok(())
    }

    /// A pipeline's name for reports: what the host layer called it and the
    /// hashes of its shaders.
    fn pipeline_name(&self, id: u32) -> String {
        let Some(p) = self.frame.pipelines.iter().find(|p| p.id == id) else {
            return format!("pipeline {id}");
        };
        let code: Vec<String> = self.hashes(p);
        let named = self.program_names(p);
        format!(
            "{}{} (DXIL {})",
            if p.name.is_empty() {
                "unnamed"
            } else {
                &p.name
            },
            if named.is_empty() { String::new() } else { format!(" {}", named.join(" + ")) },
            code.join(" ")
        )
    }

    /// Logs every command of a list as it is put into the replayed list: what
    /// runs, with which pipeline, and the arguments it is given
    /// (`--trace-list`): the command a card is lost in is the last one logged
    /// (the whole list is one execution, so what the card last ran is the
    /// riskiest of them, which its arguments show).
    fn trace_commands(&self, place: usize, cmds: &[Cmd]) {
        for (i, c) in cmds.iter().enumerate() {
            tracing::info!("replay: list {place} command {i}: {}", self.command_text(c));
        }
    }

    /// One command for `--trace-list`: its kind, pipeline where it has one,
    /// and the arguments that matter (root constants, an indirect's arguments,
    /// a copy's resources, dispatch and draw counts).
    fn command_text(&self, c: &Cmd) -> String {
        let words = |all: &[u32]| {
            let first: Vec<String> = all.iter().take(8).map(|w| format!("{w:#x}")).collect();
            if all.len() > 8 {
                format!("{} … ({} words)", first.join(", "), all.len())
            } else {
                first.join(", ")
            }
        };
        match c {
            Cmd::Pipeline { pso } => format!("pipeline {pso} \"{}\"", self.pipeline_name(*pso)),
            Cmd::RootSignature { graphics, root } => format!(
                "{} root signature {root}",
                if *graphics { "graphics" } else { "compute" }
            ),
            Cmd::Heaps { heaps } => format!("heaps {heaps:?}"),
            Cmd::Table {
                graphics,
                param,
                heap,
                slot,
            } => format!(
                "{} table param {param} heap {heap} slot {slot}",
                if *graphics { "graphics" } else { "compute" }
            ),
            Cmd::Constants {
                graphics,
                param,
                offset,
                values,
            } => format!(
                "{} constants param {param} offset {offset}: [{}]",
                if *graphics { "graphics" } else { "compute" },
                words(values)
            ),
            Cmd::RootView {
                graphics,
                kind,
                param,
                va,
            } => format!(
                "{} root view kind {kind} param {param} {va:?}",
                if *graphics { "graphics" } else { "compute" }
            ),
            Cmd::Dispatch { groups } => format!("dispatch groups {groups:?}"),
            Cmd::DispatchMesh { groups } => format!("mesh dispatch groups {groups:?}"),
            Cmd::Draw {
                vertices,
                instances,
                first,
                first_instance,
            } => format!(
                "draw {vertices} vertices from {first}, {instances} instances from {first_instance}"
            ),
            Cmd::DrawIndexed {
                indices,
                instances,
                first,
                base,
                first_instance,
            } => format!(
                "indexed draw {indices} indices from {first} base {base}, {instances} instances from {first_instance}"
            ),
            Cmd::Indirect {
                signature,
                most,
                args,
                at,
                count,
                count_at,
            } => format!(
                "indirect signature {signature} at most {most} arguments of buffer {args} at {at:#x}{}",
                if *count == 0 {
                    String::new()
                } else {
                    format!(", count of buffer {count} at {count_at:#x}")
                }
            ),
            Cmd::CopyBuffer {
                dst,
                dst_at,
                src,
                src_at,
                len,
            } => format!("copy {len} bytes {src} at {src_at:#x} -> {dst} at {dst_at:#x}"),
            Cmd::CopyResource { dst, src } => format!("copy {src} -> {dst}"),
            Cmd::CopyTexture { dst, src, .. } => format!("copy texture {src:?} -> {dst:?}"),
            Cmd::Barriers { all } => format!("{} barriers", all.len()),
            Cmd::Enhanced { globals, buffers, textures } => format!(
                "enhanced barriers: {} global, {} buffer, {} texture",
                globals.len(),
                buffers.len(),
                textures.len()
            ),
            Cmd::Targets { colors, depth } => format!(
                "targets: {} colours, depth {}",
                colors.len(),
                depth.is_some()
            ),
            Cmd::ClearDepth { .. } => "clear depth".to_string(),
            Cmd::ClearTarget { .. } => "clear target".to_string(),
            Cmd::WriteImmediate { all } => format!("{} immediate writes", all.len()),
            Cmd::IndexBuffer { view } => format!("index buffer {view:?}"),
            Cmd::VertexBuffers { start, count, views } => {
                format!("vertex buffers from {start} ({count}): {}", views.as_ref().map_or(0, Vec::len))
            }
            Cmd::Viewports { all } => format!("{} viewports", all.len()),
            Cmd::Scissors { all } => format!("{} scissors", all.len()),
            Cmd::Topology { kind } => format!("topology {kind}"),
            Cmd::BlendFactor { factor } => format!("blend factor {factor:?}"),
            Cmd::StencilRef { value } => format!("stencil ref {value}"),
            Cmd::DepthBounds { min, max } => format!("depth bounds {min}..{max}"),
            Cmd::Discard { res, .. } => format!("discard {res}"),
            Cmd::BeginQuery { heap, kind, index } => format!("begin query {heap} kind {kind} index {index}"),
            Cmd::EndQuery { heap, kind, index } => format!("end query {heap} kind {kind} index {index}"),
            Cmd::ResolveQuery { heap, kind, first, count, dst, at } => format!(
                "resolve queries {heap} kind {kind} from {first} ({count}) -> buffer {dst} at {at:#x}"
            ),
            Cmd::Resolve { dst, src, .. } => format!("resolve {src} -> {dst}"),
            Cmd::ResolveRegion { dst, src, .. } => format!("resolve region {src:?} -> {dst}"),
        }
    }

    /// The program names of the title's shaders of a pipeline (`names.txt`).
    fn program_names(&self, p: &wire::Pipeline) -> Vec<&str> {
        p.name
            .split(|c: char| !c.is_ascii_hexdigit())
            .filter(|w| w.len() == 16)
            .filter_map(|h| self.names.get(h).map(String::as_str))
            .collect()
    }

    fn hashes(&self, p: &wire::Pipeline) -> Vec<String> {
        p.parts
            .iter()
            .filter_map(|part| match part {
                wire::Part::Code { blob, .. } => {
                    let c = self.frame.codes.get(*blob as usize)?;
                    Some(c.hash[..8].iter().map(|b| format!("{b:02x}")).collect())
                }
                _ => None,
            })
            .collect()
    }

    /// The card's removal reason, while it is there `None`.
    fn removed(&self) -> Option<windows::core::Error> {
        // SAFETY: a plain query.
        unsafe { self.device.GetDeviceRemovedReason() }.err()
    }


    /// Makes a view; one of a resource that is not there is null. `heap` and
    /// `slot` name the slot for what a lost card says. `Ok(false)`: the
    /// recorded view is one the card refuses (a format or dimension the
    /// resource was not made with) and a typed null view is made in its place.
    ///
    /// # Safety
    /// `at` is a slot of a heap of the view's type.
    unsafe fn view(
        &self,
        heap: u32,
        slot: u32,
        s: &Slot,
        at: D3D12_CPU_DESCRIPTOR_HANDLE,
        sampler: bool,
    ) -> Result<bool> {
        let gone = s.res != NONE && !self.objects.contains_key(&s.res);
        let object = self.objects.get(&s.res);
        let res = object.map(|o| &o.res);
        let counter = self.objects.get(&s.counter).map(|o| &o.res);
        let recorded = s.described != 0 && !gone;
        let format = i32::from_ne_bytes(s.desc[0..4].try_into().unwrap_or_default());
        let dimension = i32::from_ne_bytes(s.desc[4..8].try_into().unwrap_or_default());
        tracing::debug!(
            heap,
            slot,
            kind = s.kind,
            described = s.described,
            res = s.res,
            gone,
            counter = s.counter,
            counter_view = counter.is_some(),
            sampler,
            desc = ?&s.desc[..16],
            "a view of a descriptor heap"
        );
        // A recorded view whose bytes name a format or dimension the resource
        // was not made with is a call the card refuses (and removes the device
        // for): the slot gets a typed null view instead, and the warning says
        // what the capture had there.
        let refused = recorded
            && s.kind != slot::SAMPLER
            && !match object {
                Some(o) => self
                    .frame
                    .resources
                    .get(o.index)
                    .is_some_and(|r| view_takes(s, r, o.va)),
                // A null typed view names no resource: its description alone
                // has to be one the card takes.
                None => null_desc_takes(s),
            };
        if refused {
            // A recorded view the card refuses (a format or dimension the
            // resource was not made with; the recorded bytes can be of another
            // view than the slot's) is not one the game made: a view of the
            // resource with the recorded format would feed the shader data of
            // a format it does not hold (the relaxed-view run: PSNR 1.7 dB).
            // The slot gets a typed null view, so what it holds reads zeros of
            // the class the capture's shader expects.
            if let Some(o) = object {
                let resource = self.frame.resources.get(o.index);
                tracing::debug!(
                    heap,
                    slot,
                    kind = s.kind,
                    format,
                    dimension,
                    res = s.res,
                    resource = ?resource.map(|r| (r.name.as_str(), r.desc.format, r.desc.dimension)),
                    "a recorded view the card would refuse: the slot is made a null view"
                );
            }
            // SAFETY: a slot of the heap.
            unsafe { null_view(&self.device, s, at, sampler) };
            if self.removed().is_some() {
                bail!(
                    "the card was lost making the null view of descriptor heap {heap} slot {slot} in place of a refused one{}",
                    self.lost()
                );
            }
            return Ok(false);
        }
        // The descriptions lie in the slot unaligned.
        // SAFETY: the slot's description is of its kind; the resources live.
        unsafe {
            match (s.kind, recorded) {
                (slot::CBV, described) => {
                    let mut d: D3D12_CONSTANT_BUFFER_VIEW_DESC = Default::default();
                    if described && let Some(o) = self.objects.get(&s.res) {
                        d = s
                            .desc
                            .as_ptr()
                            .cast::<D3D12_CONSTANT_BUFFER_VIEW_DESC>()
                            .read_unaligned();
                        d.BufferLocation = o.va + s.address();
                    }
                    self.device.CreateConstantBufferView(Some(&d), at);
                }
                (slot::SRV, true) => {
                    let d = s
                        .desc
                        .as_ptr()
                        .cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>()
                        .read_unaligned();
                    self.device.CreateShaderResourceView(res, Some(&d), at);
                }
                (slot::SRV, false) if res.is_some() => {
                    self.device.CreateShaderResourceView(res, None, at)
                }
                (slot::UAV, true) => {
                    let d = s
                        .desc
                        .as_ptr()
                        .cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>()
                        .read_unaligned();
                    self.device
                        .CreateUnorderedAccessView(res, counter, Some(&d), at);
                }
                (slot::UAV, false) if res.is_some() => {
                    self.device
                        .CreateUnorderedAccessView(res, None::<&ID3D12Resource>, None, at)
                }
                (slot::SAMPLER, true) => {
                    let d = s
                        .desc
                        .as_ptr()
                        .cast::<D3D12_SAMPLER_DESC>()
                        .read_unaligned();
                    self.device.CreateSampler(&d, at);
                }
                _ if sampler => {
                    let d = D3D12_SAMPLER_DESC {
                        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
                        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                        ..Default::default()
                    };
                    self.device.CreateSampler(&d, at);
                }
                (slot::UAV, _) => {
                    let d = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                        Format: DXGI_FORMAT(41),
                        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                        ..Default::default()
                    };
                    self.device.CreateUnorderedAccessView(
                        None::<&ID3D12Resource>,
                        None::<&ID3D12Resource>,
                        Some(&d),
                        at,
                    );
                }
                _ => {
                    let d = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: DXGI_FORMAT(41),
                        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        ..Default::default()
                    };
                    self.device
                        .CreateShaderResourceView(None::<&ID3D12Resource>, Some(&d), at);
                }
            }
        }
        // A card lost making this view is lost to this view: name the slot and
        // what it holds, which the removal reason alone does not (a typed null
        // or counter view, or a format the card does not take for it).
        if let Some(e) = self.removed() {
            let desc: String = s.desc.iter().map(|b| format!("{b:02x}")).collect();
            bail!(
                "the card was lost making the view of descriptor heap {heap} slot {slot}: kind {}, described {}, res {}, gone {gone}, counter {}, desc {desc}, resource {:?}: {e}{}",
                s.kind,
                s.described,
                s.res,
                s.counter,
                self.objects.get(&s.res).and_then(|o| self.frame.resources.get(o.index)).map(|r| (r.name.as_str(), r.desc.format, r.desc.dimension)),
                self.lost()
            );
        }
        Ok(true)
    }

    /// The raw twin `twin` (slot `at`) of buffer view `main` moved to where
    /// the view begins, as the host layer moves it (`descriptor::host::move_raw`)
    /// for a view that does not begin on 16 bytes: the recorded creation is
    /// the twin from the 16 bytes before, which the host layer changes in its
    /// slot afterwards. Without it, a replay reads such buffers some bytes
    /// early (capture-1: the car lamp's per-instance records in one frame of
    /// two, 4 bytes early, the lamp dull). `VICTORY_REPLAY_MOVED_TWINS=0`:
    /// as recorded.
    ///
    /// # Safety
    /// `at` is the slot `twin` was just made in, in memory the CPU sees.
    unsafe fn move_twin(&self, main: &Slot, twin: &Slot, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> bool {
        if std::env::var_os("VICTORY_REPLAY_MOVED_TWINS").is_some_and(|v| v == "0") {
            return false;
        }
        let (Some((res, from, _)), Some((twin_res, start, bytes))) = (buffer_bytes(main), buffer_bytes(twin)) else {
            return false;
        };
        if res != twin_res || !raw_slot(twin) || from <= start || from - start >= 16 {
            return false;
        }
        let Some(o) = self.objects.get(&res) else {
            return false;
        };
        let Ok(bytes) = u32::try_from(bytes) else {
            return false;
        };
        let by = (from - start) as u32;
        victory_gpu::replay::support::move_raw(at, o.va + start, bytes, by)
    }

    fn make_descriptors(&mut self) -> Result<()> {
        // What each version changes against the one before (off: a copy per
        // version), or the writes each submission patches in before it runs
        // (on: one copy of each heap, written between the submissions).
        let mut versions: Vec<Vec<(u32, u32, Slot)>> = vec![Vec::new()];
        if self.heap_patch {
            let runs: HashMap<u32, Vec<(u32, u32, Slot)>> = self
                .frame
                .descriptor_heaps
                .iter()
                .map(|h| (h.id, h.runs.clone()))
                .collect();
            let submits: Vec<Vec<(u32, u32, Slot)>> =
                self.frame.submits.iter().map(|s| s.views.clone()).collect();
            let (initial, patches) = heap_writes(&runs, &submits);
            self.version_of = vec![0; self.frame.submits.len()];
            self.heap_initial = initial;
            self.heap_patches = patches;
        } else {
            // A submission whose views replace ones that were in use gets a
            // version of the heaps of its own: lists are sent without waiting,
            // so a heap cannot be written between them.
            let mut now: HashMap<(u32, u32), Slot> = HashMap::new();
            let replaced: HashSet<(u32, u32)> = self
                .frame
                .submits
                .iter()
                .flat_map(|s| s.views.iter().map(|v| (v.0, v.1)))
                .collect();
            for h in &self.frame.descriptor_heaps {
                for (id, i) in replaced.iter().filter(|k| k.0 == h.id) {
                    let k = h.runs.partition_point(|run| run.0 <= *i);
                    if let Some((first, n, s)) = k.checked_sub(1).and_then(|k| h.runs.get(k))
                        && i - first < *n
                    {
                        now.insert((*id, *i), *s);
                    }
                }
            }
            let mut touched: HashSet<(u32, u32)> = HashSet::new();
            for s in &self.frame.submits {
                let live = |old: Option<&Slot>| {
                    old.is_some_and(|o| o.kind == slot::SAMPLER || o.res != NONE)
                };
                let news: Vec<&(u32, u32, Slot)> = s
                    .views
                    .iter()
                    .filter(|(h, i, v)| now.get(&(*h, *i)) != Some(v))
                    .collect();
                if news
                    .iter()
                    .any(|(h, i, _)| live(now.get(&(*h, *i))) || touched.contains(&(*h, *i)))
                {
                    versions.push(Vec::new());
                    touched.clear();
                }
                for (h, i, v) in news {
                    now.insert((*h, *i), *v);
                    touched.insert((*h, *i));
                    if let Some(last) = versions.last_mut() {
                        last.push((*h, *i, *v));
                    }
                }
                self.version_of.push(versions.len() - 1);
            }
        }
        let mut made = HashMap::new();
        let mut full = 0;
        // Recorded views the card refuses (a format or dimension the resource
        // was not made with): their slots are made null views instead (iew).
        let mut refused = 0u64;
        for h in &self.frame.descriptor_heaps {
            // What the versions of this heap cost on the card (a whole heap
            // again each): said once, for the memory the frame's loading
            // needs (`VERSION_ROOM`).
            let h_versions = versions
                .iter()
                .filter(|changes| changes.iter().any(|(id, _, _)| *id == h.id))
                .count();
            // SAFETY: a plain query.
            let slot_bytes = unsafe {
                self.device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE(h.kind))
            } as u64;
            tracing::info!(
                heap = h.id,
                kind = h.kind,
                count = h.count,
                runs = h.runs.len(),
                versions = h_versions,
                bytes_per_version = u64::from(h.count) * slot_bytes,
                "a descriptor heap of the frame"
            );
            let sampler = h.kind == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER.0;
            let kind = D3D12_DESCRIPTOR_HEAP_TYPE(h.kind);
            let make = |flags| -> windows::core::Result<ID3D12DescriptorHeap> {
                let d = D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: h.count,
                    Flags: flags,
                    NodeMask: 0,
                };
                // SAFETY: plain creation.
                unsafe { self.device.CreateDescriptorHeap(&d) }
            };
            if self.heap_patch {
                // One copy of the heap, written between the submissions:
                // what a submission's recorded writes change is patched in
                // before it runs (`Player::patch_views`), with the card
                // waited for, so no list sees a later submission's views.
                let heap = make(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE).with_context(|| {
                    format!(
                        "making the patched descriptor heap {} ({} slots, kind {})",
                        h.id, h.count, h.kind
                    )
                })?;
                // SAFETY: slots of the heap just made; threads write other
                // ones.
                let step = unsafe {
                    self.device.GetDescriptorHandleIncrementSize(kind) as usize
                };
                unsafe {
                    let start = heap.GetCPUDescriptorHandleForHeapStart();
                    let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                        ptr: start.ptr + i as usize * step,
                    };
                    self.view(h.id, 0, &Slot::EMPTY, start, sampler)?;
                    if h.count > 1 {
                        // SAFETY: the heap's slots; sources and destinations
                        // do not overlap.
                        copy_views(&self.device, h.count - 1, step, at(1), start, kind);
                    }
                    for (first, n, s) in &h.runs {
                        refused += u64::from(!self.view(h.id, *first, s, at(*first), sampler)?);
                        for i in 1..*n {
                            self.device
                                .CopyDescriptorsSimple(1, at(first + i), at(*first), kind);
                        }
                    }
                    if self.removed().is_some() {
                        bail!(
                            "the card was lost making the patched descriptor heap {} ({} slots, kind {}, sampler {}){}",
                            h.id,
                            h.count,
                            h.kind,
                            sampler,
                            self.lost()
                        );
                    }
                }
                // SAFETY: a heap this play made.
                let gpu = unsafe { heap.GetGPUDescriptorHandleForHeapStart() }.ptr;
                made.insert(h.id, (vec![Version { heap, gpu }], step as u64));
                continue;
            }
            let cpu = make(D3D12_DESCRIPTOR_HEAP_FLAG_NONE).with_context(|| {
                format!(
                    "making the CPU-side view heap {} ({} slots, kind {})",
                    h.id, h.count, h.kind
                )
            })?;
            // SAFETY: slots of the heap just made; threads write other ones.
            unsafe {
                let step = self.device.GetDescriptorHandleIncrementSize(kind) as usize;
                let start = cpu.GetCPUDescriptorHandleForHeapStart();
                let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: start.ptr + i as usize * step,
                };
                self.view(h.id, 0, &Slot::EMPTY, start, sampler)?;
                if h.count > 1 {
                    // SAFETY: the heap's slots; sources and destinations do
                    // not overlap.
                    copy_views(&self.device, h.count - 1, step, at(1), start, kind);
                }
                if self.removed().is_some() {
                    bail!(
                        "the card was lost copying the null view into the slots of descriptor heap {} ({} slots, kind {}, sampler {}){}",
                        h.id,
                        h.count,
                        h.kind,
                        sampler,
                        self.lost()
                    );
                }
                for (first, n, s) in &h.runs {
                    refused += u64::from(!self.view(h.id, *first, s, at(*first), sampler)?);
                    for i in 1..*n {
                        self.device
                            .CopyDescriptorsSimple(1, at(first + i), at(*first), kind);
                    }
                }
                if self.removed().is_some() {
                    bail!(
                        "the card was lost copying the views of descriptor heap {} ({} slots, {} runs, kind {}, sampler {}){}",
                        h.id,
                        h.count,
                        h.runs.len(),
                        h.kind,
                        sampler,
                        self.lost()
                    );
                }
                // Twins moved where their views begin (`move_twin`).
                let raw = raw_twins_at();
                let run_slot = |i: u32| -> Option<Slot> {
                    let k = h.runs.partition_point(|run| run.0 <= i).checked_sub(1)?;
                    let (first, n, s) = h.runs.get(k)?;
                    (i - first < *n).then_some(*s)
                };
                let mut current: HashMap<u32, Slot> = HashMap::new();
                let watched: Option<u32> = std::env::var("VICTORY_REPLAY_TWIN_SLOT").ok().and_then(|v| v.parse().ok());
                let mut moved = 0u64;
                if !sampler && h.count > raw {
                    for (first, n, s) in h.runs.iter().filter(|r| r.0 >= raw) {
                        for i in *first..first + n {
                            let main = run_slot(i - raw);
                            let done = main.is_some_and(|main| self.move_twin(&main, s, at(i)));
                            moved += u64::from(done);
                            if watched == Some(i) {
                                tracing::info!(i, done, main = ?main.map(|m| buffer_bytes(&m)), twin = ?buffer_bytes(s), "twin slot (runs)");
                            }
                        }
                    }
                }
                let mut all = Vec::new();
                for changes in &versions {
                    let mine: Vec<&(u32, u32, Slot)> =
                        changes.iter().filter(|(id, _, _)| *id == h.id).collect();
                    tracing::debug!(heap = h.id, version = all.len(), changes = mine.len(), "a descriptor heap version");
                    for (_, i, s) in &mine {
                        if *i < h.count {
                            refused += u64::from(!self.view(h.id, *i, s, at(*i), sampler)?);
                            current.insert(*i, *s);
                        }
                    }
                    for (_, i, s) in &mine {
                        if !sampler && *i >= raw && *i < h.count {
                            let main = current.get(&(i - raw)).copied().or_else(|| run_slot(i - raw));
                            let done = main.is_some_and(|main| self.move_twin(&main, s, at(*i)));
                            moved += u64::from(done);
                            if watched == Some(*i) {
                                tracing::info!(i, done, main = ?main.map(|m| buffer_bytes(&m)), twin = ?buffer_bytes(s), "twin slot (a version)");
                            }
                        }
                    }
                    if mine.is_empty()
                        && let Some(Version { heap, gpu }) = all.last()
                    {
                        let same = Version {
                            heap: ID3D12DescriptorHeap::clone(heap),
                            gpu: *gpu,
                        };
                        all.push(same);
                        continue;
                    }
                    // A version heap is every slot of the heap again (128 MB
                    // for this capture's 4,194,304-slot view heap) and the
                    // frame replaces views over 40 submissions: past what the
                    // card has to spare, the changes go into the last one, as
                    // when a heap cannot be made (the loading after this needs
                    // its room too: the contents and the copies to restore
                    // from).
                    let version_bytes = u64::from(h.count) * step as u64;
                    let roomy = all.is_empty()
                        || self.room().is_none_or(|room| {
                            version_bytes <= room.saturating_sub(VERSION_ROOM) / 2
                        });
                    let made = if roomy {
                        make(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE)
                    } else {
                        Err(windows::core::Error::from(
                            windows::Win32::Foundation::E_OUTOFMEMORY,
                        ))
                    };
                    let heap = match made {
                        Ok(heap) => heap,
                        // Room for no more of them: the changes go into the
                        // last one, and lists before see them too.
                        Err(_) if !all.is_empty() => {
                            full += 1;
                            let Some(Version { heap, gpu }) = all.last() else {
                                break;
                            };
                            let same = Version {
                                heap: ID3D12DescriptorHeap::clone(heap),
                                gpu: *gpu,
                            };
                            // SAFETY: slots of both heaps.
                            copy_views(
                                &self.device,
                                h.count,
                                step,
                                same.heap.GetCPUDescriptorHandleForHeapStart(),
                                start,
                                kind,
                            );
                            all.push(same);
                            continue;
                        }
                        Err(e) => {
                            return Err(e).with_context(|| {
                                format!(
                                    "making version heap {} of descriptor heap {} ({} slots, {} bytes)",
                                    all.len(),
                                    h.id,
                                    h.count,
                                    version_bytes
                                )
                            });
                        }
                    };
                    if self.removed().is_some() {
                        bail!(
                            "the card was lost making version heap {} of descriptor heap {} ({} slots, {} bytes){}",
                            all.len(),
                            h.id,
                            h.count,
                            u64::from(h.count) * { self.device.GetDescriptorHandleIncrementSize(kind) as u64 },
                            self.lost()
                        );
                    }
                    // SAFETY: slots of the version heap and the one read.
                    copy_views(
                        &self.device,
                        h.count,
                        step,
                        heap.GetCPUDescriptorHandleForHeapStart(),
                        start,
                        kind,
                    );
                    if self.removed().is_some() {
                        bail!(
                            "the card was lost copying the views into version heap {} of descriptor heap {} ({} slots){}",
                            all.len(),
                            h.id,
                            h.count,
                            self.lost()
                        );
                    }
                    let gpu = heap.GetGPUDescriptorHandleForHeapStart().ptr;
                    tracing::debug!(
                        heap = h.id,
                        version = all.len(),
                        count = h.count,
                        "a descriptor heap version made"
                    );
                    all.push(Version { heap, gpu });
                }
                made.insert(h.id, (all, step as u64));
                // A card lost making this heap's views is lost in this heap:
                // say which, with what the system knows of it (`lost`).
                if self.removed().is_some() {
                    bail!(
                        "the card was lost making the views of descriptor heap {} ({} slots, {} runs, sampler {}){}",
                        h.id,
                        h.count,
                        h.runs.len(),
                        sampler,
                        self.lost()
                    );
                }
                if moved > 0 {
                    tracing::info!(heap = h.id, moved, "raw twins moved where their views begin (VICTORY_REPLAY_MOVED_TWINS)");
                    self.notes.push(format!(
                        "{moved} raw twins of buffer views moved to where their views begin, as the host layer moves them (VICTORY_REPLAY_MOVED_TWINS=0: as recorded)"
                    ));
                }
            }
        }
        self.descriptors = made;
        if self.heap_patch {
            let slots: usize = self.heap_patches.iter().map(Vec::len).sum();
            let at: usize = self.heap_patches.iter().filter(|p| !p.is_empty()).count();
            self.note(format!(
                "descriptor heaps are patched in place, one copy of each, before the submissions that change them: {slots} slot writes over {at} submissions (VICTORY_REPLAY_HEAP_PATCH=0: a copy per version)"
            ));
        } else {
            if versions.len() > 1 {
                self.notes.push(format!(
                    "{} versions of the descriptor heaps (views replaced during the frame)",
                    versions.len()
                ));
            }
            if full > 0 {
                self.note(format!(
                    "{full} versions of descriptor heaps had no room: earlier lists see later views"
                ));
            }
        }
        // Render target and depth views.
        let mut views: [HashSet<Slot>; 2] = Default::default();
        for c in self.commands.iter().flatten() {
            match c {
                Cmd::Targets { colors, depth } => {
                    views[0].extend(colors);
                    views[1].extend(depth);
                }
                Cmd::ClearTarget { view, .. } => _ = views[0].insert(*view),
                Cmd::ClearDepth { view, .. } => _ = views[1].insert(*view),
                _ => {}
            }
        }
        for (i, all) in views.iter().enumerate() {
            if all.is_empty() {
                continue;
            }
            let kind = [
                D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
            ][i];
            let d = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: all.len() as u32,
                ..Default::default()
            };
            // SAFETY: plain creation; slots of the heap just made.
            unsafe {
                let heap: ID3D12DescriptorHeap = self.device.CreateDescriptorHeap(&d)?;
                let step = self.device.GetDescriptorHandleIncrementSize(kind) as usize;
                let mut at = heap.GetCPUDescriptorHandleForHeapStart();
                for s in all {
                    let res = self.objects.get(&s.res).map(|o| &o.res);
                    let format = i32::from_ne_bytes(s.desc[0..4].try_into().unwrap_or_default());
                    let dimension = i32::from_ne_bytes(s.desc[4..8].try_into().unwrap_or_default());
                    tracing::debug!(
                        render_target = i == 0,
                        described = s.described,
                        res = s.res,
                        made = res.is_some(),
                        format,
                        dimension,
                        "a render target or depth view"
                    );
                    // A recorded target view whose bytes name another resource
                    // is a call the card refuses (and removes the device for):
                    // the slot is made a null view instead.
                    let resource = self
                        .objects
                        .get(&s.res)
                        .and_then(|o| self.frame.resources.get(o.index));
                    let takes = s.described == 0
                        || resource.is_some_and(|r| target_takes(i == 1, s, r));
                    if s.described != 0 && !takes {
                        refused += 1;
                        tracing::warn!(
                            render_target = i == 0,
                            res = s.res,
                            format,
                            dimension,
                            resource = ?resource.map(|r| (r.name.as_str(), r.desc.format, r.desc.dimension)),
                            "a recorded target view the card would refuse: the slot is made a null view"
                        );
                    }
                    // A refused view is made a null one: no resource with a
                    // null description (a description naming a typeless format
                    // with the resource is the invalid call again).
                    let res = res.filter(|_| takes);
                    if i == 0 {
                        let d = s
                            .desc
                            .as_ptr()
                            .cast::<D3D12_RENDER_TARGET_VIEW_DESC>()
                            .read_unaligned();
                        // Without either there is nothing to make a view of.
                        let null = D3D12_RENDER_TARGET_VIEW_DESC {
                            Format: DXGI_FORMAT(28),
                            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
                            ..Default::default()
                        };
                        let d = if s.described != 0 && takes {
                            Some(&d as *const _)
                        } else if s.described != 0 || res.is_none() {
                            Some(&null as *const _)
                        } else {
                            None
                        };
                        self.device.CreateRenderTargetView(res, d, at);
                    } else {
                        let d = s
                            .desc
                            .as_ptr()
                            .cast::<D3D12_DEPTH_STENCIL_VIEW_DESC>()
                            .read_unaligned();
                        let null = D3D12_DEPTH_STENCIL_VIEW_DESC {
                            Format: DXGI_FORMAT(40),
                            ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
                            ..Default::default()
                        };
                        let d = if s.described != 0 && takes {
                            Some(&d as *const _)
                        } else if s.described != 0 || res.is_none() {
                            Some(&null as *const _)
                        } else {
                            None
                        };
                        self.device.CreateDepthStencilView(res, d, at);
                    }
                    if self.removed().is_some() {
                        let desc: String = s.desc.iter().map(|b| format!("{b:02x}")).collect();
                        bail!(
                            "the card was lost making the {} view of the target heaps: res {}, described {}, made {}, format {format}, dimension {dimension}, desc {desc}{}",
                            if i == 0 { "render target" } else { "depth" },
                            s.res,
                            s.described,
                            res.is_some(),
                            self.lost()
                        );
                    }
                    self.targets.insert(*s, at);
                    at.ptr += step;
                }
                self._target_heaps.push(heap);
            }
        }
        let other_lists: usize = self
            .frame
            .events
            .iter()
            .map(|e| match e {
                wire::Event::Other { lists, .. } => lists.len(),
                wire::Event::Draw { .. } => 0,
            })
            .sum();
        if other_lists > 0 {
            if self.queue_work {
                self.note(format!(
                    "{other_lists} lists of the frame's work on queues other than the drawing one are replayed in its order, serialized ({} sent in this run)",
                    self.replayed_other
                ));
            } else {
                self.note(format!(
                    "{other_lists} lists of the frame's work on queues other than the drawing one are left out (VICTORY_REPLAY_QUEUES=0)"
                ));
            }
        }
        if refused > 0 {
            self.note(format!(
                "{refused} recorded views were a format or dimension their resource was not made with: their slots are null views, so what the capture held there is missing"
            ));
        }
        // Named for the next pass's cause (the recorded bytes of a slot can be
        // of another view than the resource they name), and kept as null views:
        // a view of the resource with the recorded format fed the shader data
        // of a format it does not hold (the relaxed-view run: PSNR 1.7 dB).
        for (n, what) in self.refused_summary(8) {
            tracing::info!("replay: {n} recorded views the card refuses, {what}");
        }
        Ok(())
    }

    /// The recorded views a replay cannot make as recorded, by what they name,
    /// for the log: `(count, "<kind> <view format>/<dimension> of resource
    /// <format>/<dimension>")`, the most first.
    fn refused_summary(&self, top: usize) -> Vec<(u64, String)> {
        let mut counts: HashMap<String, u64> = HashMap::new();
        let mut seen = |s: &Slot| {
            let Some(object) = self.objects.get(&s.res) else {
                return;
            };
            let Some(resource) = self.frame.resources.get(object.index) else {
                return;
            };
            if s.kind == slot::SAMPLER || s.described == 0 {
                return;
            }
            if view_takes(s, resource, object.va) {
                return;
            }
            let at = |i: usize| i32::from_ne_bytes(s.desc[i..i + 4].try_into().unwrap_or_default());
            let key = format!(
                "kind {} format {}/{} of resource {}/{}",
                s.kind,
                at(0),
                at(4),
                resource.desc.format,
                resource.desc.dimension
            );
            *counts.entry(key).or_default() += 1;
        };
        for h in &self.frame.descriptor_heaps {
            for (_, _, s) in &h.runs {
                seen(s);
            }
        }
        for submit in &self.frame.submits {
            for (_, _, s) in &submit.views {
                seen(s);
            }
        }
        let mut all: Vec<(u64, String)> = counts.into_iter().map(|(k, n)| (n, k)).collect();
        all.sort_by(|a, b| b.0.cmp(&a.0));
        all.truncate(top);
        all
    }

    /// The CPU handle of a slot of a heap this play made.
    fn heap_slot(&self, heap: u32, i: u32) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        let (versions, step) = self.descriptors.get(&heap)?;
        let v = versions.first()?;
        // SAFETY: a heap this play made.
        let start = unsafe { v.heap.GetCPUDescriptorHandleForHeapStart() };
        Some(D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: start.ptr + i as usize * *step as usize,
        })
    }

    /// Whether a recorded heap is one of samplers (its views are made as
    /// sampler views).
    fn heap_is_sampler(&self, heap: u32) -> bool {
        self.frame.descriptor_heaps.iter().any(|h| {
            h.id == heap && h.kind == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER.0
        })
    }

    /// Writes a submission's recorded descriptor slot writes into the one copy
    /// of each heap they name (`VICTORY_REPLAY_HEAP_PATCH`): called after the
    /// card is done with every list that came before (they may have seen the
    /// old views, and a shader-visible heap is not written while in use) and
    /// before this submission's lists run.
    fn patch_views(&mut self, submit: usize, patches: &[(u32, u32, Slot)]) -> Result<()> {
        let mut done = 0u64;
        let mut heaps: HashSet<u32> = HashSet::new();
        for (heap, i, s) in patches {
            let Some(at) = self.heap_slot(*heap, *i) else {
                continue;
            };
            let sampler = self.heap_is_sampler(*heap);
            // SAFETY: a slot of a heap this play made, of the view's type.
            let _ = unsafe { self.view(*heap, *i, s, at, sampler) }?;
            done += 1;
            heaps.insert(*heap);
        }
        self.patched += done;
        if done > 0 {
            tracing::info!(
                "replay: {done} descriptor slots patched in before submission {submit} (heaps {heaps:?})"
            );
        }
        Ok(())
    }

    /// Puts back what the slots the frame patched held at its start, so the
    /// next loop starts from the frame's own heaps.
    fn restore_views(&mut self) -> Result<()> {
        if self.heap_initial.is_empty() {
            return Ok(());
        }
        let initial: Vec<((u32, u32), Slot)> = self
            .heap_initial
            .iter()
            .map(|(key, slot)| (*key, *slot))
            .collect();
        for ((heap, i), s) in initial {
            let Some(at) = self.heap_slot(heap, i) else {
                continue;
            };
            let sampler = self.heap_is_sampler(heap);
            // SAFETY: a slot of a heap this play made, of the view's type.
            let _ = unsafe { self.view(heap, i, &s, at, sampler) }?;
        }
        tracing::info!(
            "replay: {} descriptor slots put back to the frame's start for the next loop",
            self.heap_initial.len()
        );
        Ok(())
    }

    /// Reads parts of files into upload memory and has `copy` record what
    /// is done with each.
    fn upload<T: Sync>(
        &mut self,
        parts: &[(T, u64, u64)],
        file: &File,
        mut copy: impl FnMut(&Player, &ID3D12GraphicsCommandList, &[(&T, u64, u64)], &ID3D12Resource),
    ) -> Result<()> {
        // Batches of parts with their place in the buffer.
        let mut batches: Vec<Vec<(usize, u64)>> = vec![Vec::new()];
        let (mut at, mut most) = (0u64, 0u64);
        for (i, (_, len, _)) in parts.iter().enumerate() {
            at = at.next_multiple_of(512);
            if at + len > STAGING && at > 0 {
                batches.push(Vec::new());
                at = 0;
            }
            if let Some(b) = batches.last_mut() {
                b.push((i, at));
            }
            at += len;
            most = most.max(at);
        }
        if parts.is_empty() {
            return Ok(());
        }
        let mut stagings: Vec<(ID3D12Resource, usize, u64)> = Vec::new();
        for _ in 0..batches.len().min(2) {
            let (b, data) = gpu::buffer(
                &self.device,
                D3D12_HEAP_TYPE_UPLOAD,
                most,
                D3D12_RESOURCE_FLAG_NONE,
            )?;
            stagings.push((b, data as usize, 0));
        }
        for (n, batch) in batches.iter().enumerate() {
            let k = n % stagings.len();
            self.worker.wait(stagings[k].2)?;
            let map = stagings[k].1;
            let next = AtomicUsize::new(0);
            let failed: std::sync::Mutex<Option<std::io::Error>> = std::sync::Mutex::default();
            std::thread::scope(|scope| {
                for _ in 0..8.min(batch.len()) {
                    scope.spawn(|| {
                        while let Some(&(i, at)) = batch.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let (_, len, from) = &parts[i];
                            // SAFETY: this part's own bytes of the mapping.
                            let to = unsafe {
                                std::slice::from_raw_parts_mut(
                                    (map + at as usize) as *mut u8,
                                    *len as usize,
                                )
                            };
                            if *from == ZERO {
                                to.fill(0);
                            } else if let Err(e) = read_at(file, to, *from) {
                                failed
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get_or_insert(e);
                            }
                        }
                    });
                }
            });
            if let Some(e) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
                return Err(e).context("the capture's contents");
            }
            let list: Vec<(&T, u64, u64)> = batch
                .iter()
                .map(|&(i, at)| (&parts[i].0, parts[i].1, at))
                .collect();
            let buffer = stagings[k].0.clone();
            // The worker is another part of the player than `copy` uses.
            let other = Worker::new(&self.device, &self.worker.queue)?;
            let mut worker = std::mem::replace(&mut self.worker, other);
            let sent = worker.send(|l| copy(self, l, &list, &buffer));
            self.worker = worker;
            stagings[k].2 = sent?;
        }
        self.worker.idle()?;
        Ok(())
    }

    fn load_contents(&mut self, pokes: &[Poke]) -> Result<()> {
        let poked = AtomicUsize::new(0);
        // Idle aliases first: a change of their state may write memory the
        // one in use holds.
        let known: HashSet<u32> = self.frame.contents.iter().map(|c| c.res).collect();
        let mut early = Vec::new();
        let mut into = Vec::new();
        for r in &self.frame.resources {
            let (Some(o), Some(state)) = (self.objects.get(&r.id), self.start.get(&r.id)) else {
                continue;
            };
            let loaded = !r.idle && known.contains(&r.id);
            gpu::moves(
                &o.res,
                &[COMMON],
                if loaded { &[COPY_DEST] } else { state },
                if loaded { &mut into } else { &mut early },
            );
        }
        let textures: Vec<(Content, u64, u64)> = self
            .frame
            .contents
            .iter()
            .filter(|c| self.objects.contains_key(&c.res))
            .map(|c| (c.clone(), c.len, c.file))
            .collect();
        let missing = self.frame.contents.len() - textures.len();
        self.worker.run(|list| {
            // SAFETY: an open list; live resources.
            unsafe {
                for all in early.chunks(1000) {
                    list.ResourceBarrier(all);
                }
                list.ResourceBarrier(&[alias()]);
                for all in into.chunks(1000) {
                    list.ResourceBarrier(all);
                }
            }
        })?;
        let file = File::open(self.folder.join("contents.bin"))?;
        self.upload(&textures, &file, |player, list, parts, staging| {
            for (c, len, at) in parts {
                let Some(o) = player.objects.get(&c.res) else {
                    continue;
                };
                let r = &player.frame.resources[o.index];
                // SAFETY: an open list; live resources.
                unsafe {
                    if r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0 {
                        poked.fetch_add(poke_staging(pokes, c.res, c.first, staging, *at, *len), Ordering::Relaxed);
                        list.CopyBufferRegion(&o.res, c.first, staging, *at, *len);
                        continue;
                    }
                    let (all, _) = gpu::footprints(
                        &player.device,
                        &gpu::to_desc(&r.desc),
                        c.first as u32,
                        c.count,
                    );
                    for (i, mut f) in all.into_iter().enumerate() {
                        f.Offset += at;
                        let to = gpu::sub_location(&o.res, c.first as u32 + i as u32);
                        list.CopyTextureRegion(
                            &to,
                            0,
                            0,
                            0,
                            &gpu::placed_location(staging, f),
                            None,
                        );
                    }
                }
            }
        })?;
        // To the states of the frame's start.
        let mut back = Vec::new();
        for r in &self.frame.resources {
            let (Some(o), Some(state)) = (self.objects.get(&r.id), self.start.get(&r.id)) else {
                continue;
            };
            if !r.idle && known.contains(&r.id) {
                gpu::moves(&o.res, &[COPY_DEST], state, &mut back);
            }
        }
        self.worker.run(|list| {
            for all in back.chunks(1000) {
                // SAFETY: an open list; live resources.
                unsafe { list.ResourceBarrier(all) };
            }
        })?;
        if missing > 0 {
            self.note(format!(
                "contents of {missing} parts of resources that could not be made are left out"
            ));
        }
        // What the CPU had put into the memory both see by the first
        // submission: part of the start of the frame.
        let file = File::open(self.folder.join("deltas.bin"))?;
        let named = self.named_buffers();
        let of = |s: &wire::Submit| {
            s.deltas
                .iter()
                .filter(|d| named.contains(&d.res))
                .cloned()
                .collect::<Vec<Delta>>()
        };
        // In memory the card cannot write, bytes looked at first when a
        // later submission read them can stand there from the start.
        let upload: HashSet<u32> = self
            .frame
            .resources
            .iter()
            .filter(|r| matches!(&r.place, Place::Committed { props, .. } if props.kind == D3D12_HEAP_TYPE_UPLOAD.0))
            .map(|r| r.id)
            .collect();
        let mut first = of(&self.frame.submits[0]);
        let mut seen: HashSet<(u32, u64)> = HashSet::new();
        let pages = |d: &Delta| {
            (d.at / 4096..(d.at + d.len).div_ceil(4096))
                .map(|p| (d.res, p))
                .collect::<Vec<_>>()
        };
        first.iter().for_each(|d| seen.extend(pages(d)));
        let mut rest: Vec<Vec<Delta>> = vec![Vec::new()];
        for s in self.frame.submits.iter().skip(1) {
            let (early, late): (Vec<Delta>, Vec<Delta>) = of(s).into_iter().partition(|d| {
                upload.contains(&d.res) && pages(d).iter().all(|p| !seen.contains(p))
            });
            early.iter().for_each(|d| seen.extend(pages(d)));
            first.extend(early);
            rest.push(late);
        }
        let first: Vec<(Delta, u64, u64)> = first
            .into_iter()
            .map(|d| (d.clone(), d.len, d.file))
            .collect();
        self.upload(&first, &file, |player, list, parts, staging| {
            for (d, len, at) in parts {
                if let Some(o) = player.objects.get(&d.res) {
                    poked.fetch_add(poke_staging(pokes, d.res, d.at, staging, *at, *len), Ordering::Relaxed);
                    // SAFETY: an open list; live buffers.
                    unsafe { list.CopyBufferRegion(&o.res, d.at, staging, *at, *len) };
                }
            }
        })?;
        // The later ones wait in a buffer of their own.
        let mut later: Vec<((u64, Delta), u64, u64)> = Vec::new();
        let mut total = 0u64;
        self.delta_parts = vec![Vec::new(); self.frame.submits.len()];
        for (i, all) in rest.into_iter().enumerate() {
            for d in all {
                later.push(((total, d.clone()), d.len, d.file));
                total += d.len;
                self.delta_parts[i].push((d, total - later.last().map_or(0, |l| l.1)));
            }
        }
        // Where the card has no room for them (capture-2: 1.5 GB of 16, with
        // the copies to restore from over the budget), they stay in the PC's
        // memory, written there directly: the card reads them from there, as
        // it reads what the CPU writes in the title.
        // (The copies to restore from are made after this, at most the size
        // of the contents.)
        let masters: u64 = self.frame.contents.iter().map(|c| c.len).sum();
        if total > 0 && self.room().is_some_and(|room| room < total + masters + (1 << 30)) {
            let (buffer, map) = gpu::buffer(&self.device, D3D12_HEAP_TYPE_UPLOAD, total, D3D12_RESOURCE_FLAG_NONE)?;
            let map = map as usize;
            let next = AtomicUsize::new(0);
            let failed: std::sync::Mutex<Option<std::io::Error>> = std::sync::Mutex::default();
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        while let Some(((to, d), len, from)) = later.get(next.fetch_add(1, Ordering::Relaxed)) {
                            // SAFETY: this part's own bytes of the mapping.
                            let into = unsafe { std::slice::from_raw_parts_mut((map + *to as usize) as *mut u8, *len as usize) };
                            let done = if *from == ZERO {
                                into.fill(0);
                                Ok(())
                            } else {
                                read_at(&file, into, *from)
                            };
                            poked.fetch_add(poke(pokes, d.res, d.at, into), Ordering::Relaxed);
                            if let Err(e) = done {
                                failed.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(e);
                            }
                        }
                    });
                }
            });
            if let Some(e) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
                return Err(e).context("the capture's changes by the CPU");
            }
            self.deltas = Some(buffer);
            self.notes.push(format!(
                "the CPU's changes ({} MB) are read from the PC's memory: the card has no room for them",
                total >> 20
            ));
        } else if total > 0 {
            let (buffer, _) = gpu::buffer(
                &self.device,
                D3D12_HEAP_TYPE_DEFAULT,
                total,
                D3D12_RESOURCE_FLAG_NONE,
            )?;
            self.deltas = Some(buffer.clone());
            self.upload(&later, &file, |_, list, parts, staging| {
                for ((to, d), len, at) in parts {
                    poked.fetch_add(poke_staging(pokes, d.res, d.at, staging, *at, *len), Ordering::Relaxed);
                    // SAFETY: an open list; live buffers.
                    unsafe { list.CopyBufferRegion(&buffer, *to, staging, *at, *len) };
                }
            })?;
        }
        if !pokes.is_empty() {
            self.notes.push(format!(
                "--poke: {} bytes put over the capture's copies ({} asked for)",
                poked.into_inner(),
                pokes.iter().map(|p| p.bytes.len()).sum::<usize>()
            ));
        }
        Ok(())
    }

    /// The buffers the frame names, in commands or descriptors: what the CPU
    /// writes to others (buffers it has results fetched to) is of no use.
    fn named_buffers(&self) -> HashSet<u32> {
        let mut named = HashSet::new();
        let mut va = |va: &Va| {
            if let Va::At { res, .. } = va {
                named.insert(*res);
            }
        };
        for c in self.commands.iter().flatten() {
            match c {
                Cmd::RootView { va: v, .. } => va(v),
                Cmd::IndexBuffer {
                    view: Some((v, _, _)),
                } => va(v),
                Cmd::VertexBuffers {
                    views: Some(all), ..
                } => all.iter().for_each(|(v, _, _)| va(v)),
                Cmd::WriteImmediate { all } => all.iter().for_each(|(v, _, _)| va(v)),
                _ => {}
            }
        }
        for c in self.commands.iter().flatten() {
            match c {
                Cmd::CopyBuffer { dst, src, .. } | Cmd::CopyResource { dst, src } => {
                    named.extend([*dst, *src])
                }
                Cmd::CopyTexture { dst, src, .. } => {
                    for Loc::Sub { res, .. } | Loc::Placed { res, .. } in [dst, src] {
                        named.insert(*res);
                    }
                }
                Cmd::Indirect { args, count, .. } => named.extend([*args, *count]),
                Cmd::ResolveQuery { dst, .. } => _ = named.insert(*dst),
                _ => {}
            }
        }
        for h in &self.frame.descriptor_heaps {
            named.extend(h.runs.iter().flat_map(|(_, _, s)| [s.res, s.counter]));
        }
        for s in &self.frame.submits {
            named.extend(s.views.iter().flat_map(|(_, _, s)| [s.res, s.counter]));
        }
        named
    }

    /// Copies of what the frame changes; and the states it leaves.
    fn make_masters(&mut self, wanted: bool) -> Result<()> {
        let mut states = States::default();
        for r in &self.frame.resources {
            if r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0 {
                continue;
            }
            let subs = gpu::subresources(&r.desc);
            let decays = r.desc.flags & D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS.0 != 0;
            states.add(r.id, subs, r.state[0], decays);
            if r.state.len() > 1 {
                for (i, s) in r.state.iter().enumerate() {
                    states.change(&states::Change {
                        res: r.id,
                        sub: i as u32,
                        after: *s,
                        promoted: false,
                        alias: false,
                    });
                }
            }
        }
        // Resources in a state they are written in at some time, or written
        // some other way.
        const WRITE: u32 =
            RENDER_TARGET | UNORDERED_ACCESS | DEPTH_WRITE | COPY_DEST | RESOLVE_DEST;
        let mut written: HashSet<u32> = self
            .frame
            .resources
            .iter()
            .filter(|r| r.state.iter().any(|s| s & WRITE != 0))
            .map(|r| r.id)
            .collect();
        let mut by_cpu: HashSet<u32> = HashSet::new();
        for (i, s) in self.frame.submits.iter().enumerate() {
            for &l in s.lists.iter().filter(|&&l| l != MISSING) {
                for c in &self.commands[l as usize] {
                    let mut changes = Vec::new();
                    states::changes(c, &mut changes);
                    for ch in &changes {
                        states.change(ch);
                    }
                    match c {
                        Cmd::Barriers { all } => {
                            for b in all {
                                if let Barrier::Transition {
                                    res, before, after, ..
                                } = b
                                    && (*before | *after) as u32 & WRITE != 0
                                {
                                    written.insert(*res);
                                }
                            }
                        }
                        Cmd::CopyBuffer { dst, .. }
                        | Cmd::CopyResource { dst, .. }
                        | Cmd::ResolveQuery { dst, .. } => _ = written.insert(*dst),
                        Cmd::CopyTexture {
                            dst: Loc::Sub { res, .. } | Loc::Placed { res, .. },
                            ..
                        } => _ = written.insert(*res),
                        Cmd::Resolve { dst, .. } | Cmd::ResolveRegion { dst, .. } => {
                            _ = written.insert(*dst)
                        }
                        Cmd::RootView {
                            kind: slot::UAV,
                            va: Va::At { res, .. },
                            ..
                        } => _ = written.insert(*res),
                        Cmd::WriteImmediate { all } => {
                            written.extend(all.iter().filter_map(|(va, _, _)| {
                                if let Va::At { res, .. } = va {
                                    Some(*res)
                                } else {
                                    None
                                }
                            }));
                        }
                        _ => {}
                    }
                }
            }
            states.decay();
            if i > 0 {
                by_cpu.extend(self.delta_parts[i].iter().map(|(d, _)| d.res));
            }
        }
        // Buffers any unordered-access view names.
        let is_buffer = |id: u32| {
            self.objects.get(&id).is_some_and(|o| {
                self.frame.resources[o.index].desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0
            })
        };
        let simultaneous = |id: u32| {
            self.objects.get(&id).is_some_and(|o| {
                self.frame.resources[o.index].desc.flags
                    & D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS.0
                    != 0
            })
        };
        let views = self
            .frame
            .descriptor_heaps
            .iter()
            .flat_map(|h| h.runs.iter().map(|(_, _, s)| s));
        let late = self
            .frame
            .submits
            .iter()
            .flat_map(|s| s.views.iter().map(|(_, _, s)| s));
        for s in views.chain(late).filter(|s| s.kind == slot::UAV) {
            for id in [s.res, s.counter] {
                if is_buffer(id) || simultaneous(id) {
                    written.insert(id);
                }
            }
        }
        self.card_writes = written.clone();
        written.extend(by_cpu);
        for id in self.start.keys() {
            self.end
                .insert(*id, states.get(*id).unwrap_or(vec![COMMON]));
        }
        let mut ids: Vec<u32> = written
            .into_iter()
            .filter(|id| {
                self.objects.get(id).is_some_and(|o| {
                    let r = &self.frame.resources[o.index];
                    let back = matches!(&r.place, Place::Committed { props, .. } if gpu::seen(props) == Seen::ReadBack);
                    !r.idle && !back && !matches!(r.place, Place::BackBuffer {})
                })
            })
            .collect();
        ids.sort_unstable();
        // Without restoring they are of no use, and their room may be what
        // the frame itself lacks.
        if !wanted {
            ids.clear();
        }
        let mut total = 0u64;
        let mut in_pc = 0u64;
        for id in ids {
            let o = &self.objects[&id];
            let r = &self.frame.resources[o.index];
            let mut desc = gpu::to_desc(&r.desc);
            desc.Alignment = 0;
            // Copies are only copied to and from; a depth format needs its
            // flag.
            if r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0 {
                desc.Flags = D3D12_RESOURCE_FLAG_NONE;
            }
            // The copies lie in the PC's memory: they are only read between
            // runs, and the frame's own memory must stay within the budget.
            // With the copies of textures (2.4 GB) and some of buffers on
            // the card, capture-2 ran 1 GB over it, and one dispatch of the
            // title (CS_ScreenProbes_ActivateRays) took 22.8 ms instead of
            // 0.9. A texture's copy is a buffer of its subresources as
            // `GetCopyableFootprints` lays them out ([`master_copy`]); one
            // of several samples stays a texture on the card.
            let flat = r.desc.dimension != D3D12_RESOURCE_DIMENSION_BUFFER.0 && r.desc.samples[0] <= 1;
            if flat {
                desc = gpu::buffer_desc(gpu::footprints(&self.device, &desc, 0, o.subs).1, D3D12_RESOURCE_FLAG_NONE);
            }
            // SAFETY: a plain query.
            let size = unsafe { self.device.GetResourceAllocationInfo(0, &[desc]) }.SizeInBytes;
            let buffer = desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER;
            let pc = buffer;
            if flat {
                self.flat_masters.insert(id);
            }
            let props = if pc {
                D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_CUSTOM,
                    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE,
                    MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                    ..Default::default()
                }
            } else {
                D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                }
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            let result = unsafe {
                self.device.CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut made,
                )
            };
            match (result, made) {
                (Ok(()), Some(m)) => {
                    total += size;
                    in_pc += if pc { size } else { 0 };
                    self.masters.push((id, m));
                }
                (e, _) => self.note(format!(
                    "no copy of resource {id} to restore it from ({e:?})"
                )),
            }
        }
        tracing::info!(
            resources = self.masters.len(),
            mb = total >> 20,
            in_pc_memory_mb = in_pc >> 20,
            "copies of what the frame changes"
        );
        // Filled now: the resources are as at the frame's start. Masters
        // stay in the copy-source state (buffers decay).
        let (masters, objects, start) = (&self.masters, &self.objects, &self.start);
        let (device, flat, resources) = (&self.device, &self.flat_masters, &self.frame.resources);
        for some in masters.chunks(256) {
            let (mut before, mut after) = (Vec::new(), Vec::new());
            for (id, m) in some {
                let Some(state) = start.get(id) else { continue };
                let o = &objects[id];
                let to: Vec<u32> = state
                    .iter()
                    .map(|&s| if s & COPY_SOURCE != 0 { s } else { COPY_SOURCE })
                    .collect();
                gpu::moves(&o.res, state, &to, &mut before);
                gpu::moves(&o.res, &to, state, &mut after);
                before.push(gpu::transition(m, ALL, COMMON, COPY_DEST));
                after.push(gpu::transition(m, ALL, COPY_DEST, COPY_SOURCE));
            }
            self.worker.run(|list| {
                // SAFETY: an open list; live resources of one size.
                unsafe {
                    barriers(list, &before);
                    for (id, m) in some {
                        let o = &objects[id];
                        master_copy(device, list, o, &resources[o.index].desc, m, flat.contains(id), true);
                    }
                    barriers(list, &after);
                }
            })?;
        }
        Ok(())
    }

    /// The card's memory budget and use, and the use of the PC's memory, in
    /// MB.
    fn memory(&self) -> Option<[u64; 3]> {
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut pc = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter3 = factory
                .EnumAdapterByLuid(self.device.GetAdapterLuid())
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut pc)
                .ok()?;
        }
        Some([
            own.Budget >> 20,
            own.CurrentUsage >> 20,
            pc.CurrentUsage >> 20,
        ])
    }

    /// What is free of the card's memory budget.
    fn room(&self) -> Option<u64> {
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
            let adapter: IDXGIAdapter3 = factory
                .EnumAdapterByLuid(self.device.GetAdapterLuid())
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
        }
        Some(own.Budget.saturating_sub(own.CurrentUsage))
    }

    /// Puts back what a run changed.
    fn restore(&mut self, contents: bool) -> Result<()> {
        if self.fresh {
            return Ok(());
        }
        // The heaps were patched during the last loop: back to the frame's
        // own views before it runs again.
        self.restore_views()?;
        let restored: HashMap<u32, &ID3D12Resource> = if contents {
            self.masters.iter().map(|(id, m)| (*id, m)).collect()
        } else {
            HashMap::new()
        };
        let (mut idle, mut into, mut back, mut plain) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (id, start) in &self.start {
            let Some(o) = self.objects.get(id) else {
                continue;
            };
            let end = self.end.get(id).unwrap_or(start);
            if restored.contains_key(id) {
                gpu::moves(&o.res, end, &[COPY_DEST], &mut into);
                gpu::moves(&o.res, &[COPY_DEST], start, &mut back);
            } else if self.frame.resources[o.index].idle {
                gpu::moves(&o.res, end, start, &mut idle);
            } else {
                gpu::moves(&o.res, end, start, &mut plain);
            }
        }
        let objects = &self.objects;
        self.worker.run(|list| {
            // SAFETY: an open list; live resources, each copied from one of
            // its own description.
            unsafe {
                barriers(list, &idle);
                barriers(list, &[alias()]);
                barriers(list, &plain);
                barriers(list, &into);
                for (id, m) in &restored {
                    let o = &objects[id];
                    master_copy(&self.device, list, o, &self.frame.resources[o.index].desc, m, self.flat_masters.contains(id), false);
                }
                if let Some(merger) = &self.merger {
                    for (id, base) in &merger.bases {
                        if let Some((_, m)) = self.masters.iter().find(|m| m.0 == *id) {
                            list.CopyResource(base, m);
                        }
                    }
                }
                barriers(list, &back);
            }
        })?;
        self.fresh = true;
        Ok(())
    }

    fn pipelines_named(&self, name: &str) -> HashSet<u32> {
        self.frame
            .pipelines
            .iter()
            .filter(|p| p.name == name)
            .map(|p| p.id)
            .collect()
    }

    /// The frame's lists, edited: for each submission, its lists' commands.
    fn edited(
        &mut self,
        o: &Options,
        report: &mut Report,
        clamps: &[Vec<Clamp>],
    ) -> Vec<Vec<Vec<Cmd>>> {
        let skip: HashSet<u32> = self
            .frame
            .pipelines
            .iter()
            .filter(|p| {
                let hashes = self.hashes(p);
                let named = self.program_names(p);
                o.skip_shaders.iter().any(|s| {
                    !s.is_empty()
                        && (p.name.contains(s.as_str())
                            || hashes.iter().any(|h| h.contains(s.as_str()))
                            || named.iter().any(|n| n.contains(s.as_str())))
                })
            })
            .map(|p| p.id)
            .collect();
        if !o.skip_shaders.is_empty() {
            report
                .notes
                .push(format!("{} pipelines match --skip-shader", skip.len()));
        }
        let hash = self.pipelines_named(COMPARE);
        let clamp = self.pipelines_named(CLAMP);
        let compute: HashSet<u32> = self
            .frame
            .pipelines
            .iter()
            .filter(|p| p.parts.iter().any(|part| matches!(part, wire::Part::Code { kind, .. } if *kind == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS.0)))
            .map(|p| p.id)
            .collect();
        // The reflections' stand-in: after the reflections' resolve, with
        // the buffers the stand-in for the indirect light had in the capture.
        let reflect = o.reflect.and_then(|[level, most, least, outdoors, skylit]| {
            let Some(ambient) = edit::find_ambient(self.commands.iter().map(Vec::as_slice)) else {
                report.notes.push("--reflect: the capture has no stand-in for the indirect light (record with VICTORY_AMBIENT=<share>)".into());
                return None;
            };
            let resolves: HashMap<u32, (u8, u32)> = self
                .frame
                .pipelines
                .iter()
                .filter_map(|p| {
                    let kind = self.program_names(p).iter().find_map(|n| match victory_gpu::replay::support::role(n.as_bytes()) {
                        Some(victory_gpu::replay::support::Role::Reflect(kind))
                            if kind.target == victory_gpu::replay::support::ReflectTarget::Opaque =>
                        {
                            Some(kind)
                        }
                        _ => None,
                    })?;
                    Some((p.id, kind.slots[0]))
                })
                .collect();
            let words = victory_gpu::replay::support::reflect_words_gated(
                level,
                most,
                least,
                ambient.size,
                ambient.camera,
                outdoors,
                skylit > 0.0,
                true,
            );
            Some((ambient, resolves, words))
        });
        let mut reflected = 0;
        let mut deepened = 0;
        let mut replaced = 0;
        let mut batched = edit::Batched::default();
        let mut jobs = Vec::new();
        let mut scratches = Vec::new();
        let (mut skipped, mut hashed, mut uavs, mut merged) = (0, 0, 0, 0);
        let (mut joined_clamps, mut clamp_merged, mut scanned) = (0, 0, 0);
        let mut place = 0;
        let mut out = Vec::new();
        for s in &self.frame.submits {
            let mut lists = Vec::new();
            for &l in s.lists.iter().filter(|&&l| l != MISSING) {
                let mut cmds = self.commands[l as usize].clone();
                let here = place;
                place += 1;
                if o.only.is_some_and(|(from, to)| here < from || here > to) {
                    lists.push(edit::barriers_only(cmds));
                    continue;
                }
                if let Some((list, command)) = o.until
                    && here >= list
                {
                    let from = if here > list { 0 } else { (command + 1).min(cmds.len()) };
                    let rest = cmds.split_off(from);
                    cmds.extend(edit::barriers_only(rest));
                }
                if o.skip_clamps
                    && let Some(c) = clamps.get(here as usize)
                {
                    cmds = edit::skip_clamps(cmds, c);
                } else if o.join_clamps
                    && let Some(c) = clamps.get(here as usize)
                {
                    let skip = edit::joinable_clamps(&cmds, c, &clamp, &compute);
                    joined_clamps += skip.len();
                    cmds = edit::skip_some_clamps(cmds, c, &skip);
                }
                if o.merge_clamp_barriers {
                    let mut next = 0;
                    let found = edit::find_clamps(&cmds, &clamp, &mut next, &|_| 0);
                    let n;
                    (cmds, n) = edit::merge_clamp_barriers(cmds, &found);
                    clamp_merged += n;
                }
                if o.clamp_scan {
                    let n;
                    (cmds, n) = edit::scan_clamps(cmds, &clamp);
                    scanned += n;
                }

                if o.batch_clamps > 0 {
                    let scratch = edit::BATCH_SCRATCH - here;
                    let done;
                    (cmds, done) = edit::batch_clamps(
                        cmds,
                        &clamp,
                        &compute,
                        scratch,
                        o.batch_clamps > 1,
                        &mut jobs,
                    );
                    batched.clamps += done.clamps;
                    batched.batches += done.batches;
                    batched.jobs += done.jobs;
                    if done.scratch > 0 {
                        scratches.push((scratch, done.scratch));
                    }
                }
                let mut n;
                if !skip.is_empty() {
                    (cmds, n) = edit::skip_pipelines(cmds, &skip);
                    skipped += n;
                }
                if o.skip_hash_passes {
                    (cmds, n) = edit::skip_pipelines(cmds, &hash);
                    hashed += n;
                }
                if o.no_barriers {
                    (cmds, n) = edit::no_uav_barriers(cmds);
                    uavs += n;
                }
                if o.merge_barriers {
                    (cmds, n) = edit::merge_barriers(cmds);
                    merged += n;
                }
                if let Some(dwords) = o.ambient_depth {
                    (cmds, n) = edit::ambient_depth(cmds, dwords);
                    deepened += n;
                }
                if let Some(change) = o.ambient {
                    (cmds, n) = edit::ambient(cmds, change);
                    replaced += n;
                }
                if let Some((ambient, resolves, words)) = &reflect {
                    let at = (victory_gpu::replay::support::REFLECT_DEPTH, victory_gpu::replay::support::SKY_PROBE);
                    (cmds, n) = edit::reflect(cmds, resolves, ambient, words, at);
                    reflected += n;
                }
                lists.push(cmds);
            }
            out.push(lists);
        }
        if o.batch_clamps > 0 {
            report.notes.push(format!(
                "--batch-clamps: {} clamp passes became {}, of {} records",
                batched.clamps, batched.batches, batched.jobs
            ));
            if let Err(e) = self.make_batches(&jobs, &scratches) {
                report.notes.push(format!("--batch-clamps failed: {e:#}"));
            }
        }
        if !skip.is_empty() {
            report
                .notes
                .push(format!("--skip-shader left out {skipped} commands"));
        }
        if o.join_clamps {
            report.notes.push(format!("--join-clamps left out {joined_clamps} clamp passes that wide batches join to the one before"));
        }
        if o.merge_clamp_barriers {
            report.notes.push(format!("--merge-clamp-barriers joined {clamp_merged} barrier calls of clamps to the call before"));
        }
        if o.clamp_scan {
            let shape = victory_gpu::replay::support::batch::Shape { scan: true, ..victory_gpu::replay::support::batch::Shape::OLD };
            match victory_gpu::replay::support::batch_shaped_for(&self.device, shape) {
                Ok((root, pso)) => {
                    self.roots.insert(edit::SCAN_CLAMP, root);
                    self.pipelines.insert(edit::SCAN_CLAMP, pso);
                    report.notes.push(format!("--clamp-scan: {scanned} batched clamps run by the pass of one group"));
                }
                Err(e) => report.notes.push(format!("--clamp-scan failed: {e}")),
            }
        }

        if let Some(dwords) = o.ambient_depth {
            report.notes.push(format!("--ambient-depth: the stand-in's depth at {dwords} dwords, {deepened} times"));
        }
        if (o.ambient.is_some() || reflect.is_some())
            && let Err(e) = self.make_skies()
        {
            report.notes.push(format!("--ambient/--reflect: no sky shares' buffer: {e:#}"));
        }
        match o.ambient {
            Some(edit::AmbientEdit { old: true, .. }) => report.notes.push(format!("--ambient: the capture's stand-in for the diffuse light with that share, {replaced} times")),
            Some(_) => match self.make_ambient() {
                Ok(()) => report.notes.push(format!("--ambient: this build's stand-in for the diffuse light in place of the capture's, {replaced} times")),
                Err(e) => report.notes.push(format!("--ambient failed: {e:#}")),
            },
            None => {}
        }
        if let Some((ambient, resolves, _)) = &reflect {
            match self.make_reflect() {
                Ok(()) => report.notes.push(format!(
                    "--reflect: the stand-in after {reflected} executions of {} pipelines (cells #{}, points #{}, {}x{})",
                    resolves.len(),
                    ambient.cells,
                    ambient.points,
                    ambient.size[0],
                    ambient.size[1]
                )),
                Err(e) => report.notes.push(format!("--reflect failed: {e:#}")),
            }
        }
        if o.skip_hash_passes {
            report
                .notes
                .push(format!("--skip-hash-passes left out {hashed} dispatches"));
        }
        if o.no_barriers {
            report.notes.push(format!(
                "--no-barriers left out {uavs} unordered-access barriers"
            ));
        }
        if o.merge_barriers {
            report.notes.push(format!(
                "--merge-barriers joined {merged} barrier calls to ones before them"
            ));
        }
        out
    }

    /// What lists edited by [`edit::reflect`] name: the passes and the sky
    /// shares' buffer.
    fn make_reflect(&mut self) -> Result<()> {
        let (root, sky, mirror) = victory_gpu::replay::support::reflect_pipelines(&self.device)?;
        self.roots.insert(edit::REFLECT_ROOT, root);
        self.pipelines.insert(edit::REFLECT_SKY, sky);
        self.pipelines.insert(edit::REFLECT_MIRROR, mirror);
        Ok(())
    }

    /// What lists edited by [`edit::ambient`] name: this build's passes.
    fn make_ambient(&mut self) -> Result<()> {
        let (root, passes) = victory_gpu::replay::support::ambient_pipelines(&self.device)?;
        self.roots.insert(edit::AMBIENT_ROOT, root);
        for (id, pso) in edit::AMBIENT_PASSES.into_iter().zip(passes) {
            self.pipelines.insert(id, pso);
        }
        Ok(())
    }

    /// What the stand-in for the diffuse light found in the run: the title's
    /// own light (`victory_gpu::replay::support::TITLE_AT` in the probe's sums), the places
    /// it was taken from, and the screen's slow mean in the cells.
    fn ambient_found(&mut self) -> Result<Option<String>> {
        let Some(ambient) = edit::find_ambient(self.commands.iter().map(Vec::as_slice)) else {
            return Ok(None);
        };
        let (Some(stats), Some(cells), Some(points)) =
            (self.contents(ambient.stats)?, self.contents(ambient.cells)?, self.contents(ambient.points)?)
        else {
            return Ok(None);
        };
        let word = |b: &[u8], at: usize| b.get(at..at + 4).map_or(0, |w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        let float = |b: &[u8], at: usize| f32::from_bits(word(b, at));
        let luma = |rgb: [f32; 3]| 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let title = float(&stats, victory_gpu::replay::support::TITLE_AT);
        let places = word(&stats, victory_gpu::replay::support::TITLE_AT + 4);
        let scale = float(&stats, victory_gpu::replay::support::SCALE_AT);
        let at = victory_gpu::replay::support::CELLS_AT as usize * 16;
        let shown = luma([0, 4, 8].map(|o| float(&cells, at + o)));
        // The sky probe's light as the reflections' passes found it (the
        // sky-lit test; its fourth word 0: not read).
        let probe = [0, 4, 8].map(|o| float(&stats, victory_gpu::replay::support::PROBE_AT + o));
        let probe_read = float(&stats, victory_gpu::replay::support::PROBE_AT + 12) > 0.0;
        let probe = if probe_read {
            format!(
                "; the sky probe's light {:.4} {:.4} {:.4} (luminance {:.4}), the title's own light against it {:.4}",
                probe[0],
                probe[1],
                probe[2],
                luma(probe),
                title / luma(probe).max(1e-6)
            )
        } else {
            "; the sky probe not read".to_owned()
        };
        // The fill light the points have (the mean of each channel, the
        // fourth part of each of their three float4s), away from the bright
        // region the replayer may add (cells 40-45 x 14-17 of 64x36: points
        // 100-115 x 35-50 of 160x90) and next to it.
        let (mut away, mut near) = ((0.0, 0u32), (0.0, 0u32));
        for y in 0..90usize {
            for x in 0..160usize {
                let p = (y * 160 + x) * 48;
                let l = luma([12, 28, 44].map(|o| float(&points, p + o)));
                let inside = (100..116).contains(&x) && (35..51).contains(&y);
                let by = (92..124).contains(&x) && (27..59).contains(&y);
                let to = if inside { continue } else if by { &mut near } else { &mut away };
                to.0 += f64::from(l);
                to.1 += 1;
            }
        }
        let mean = |(sum, n): (f64, u32)| sum / f64::from(n.max(1));
        Ok(Some(format!(
            "the title's own light (median of its diffuse resolve) {title:.4} from {places} places; the screen's slow mean {shown:.4}; ratio {:.3}; \
             the cells scaled by {scale:.3}; fill light at the points {:.5} away from the bright region's place, {:.5} next to it{probe}",
            title / shown.max(1e-6),
            mean(away),
            mean(near)
        )))
    }

    /// The sky shares' buffer of the stand-in's passes ([`edit::REFLECT_SKIES`]).
    fn make_skies(&mut self) -> Result<()> {
        let (res, _) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_DEFAULT,
            victory_gpu::replay::support::SKY_BYTES.next_multiple_of(64 << 10),
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )?;
        // SAFETY: a live buffer.
        let va = unsafe { res.GetGPUVirtualAddress() };
        self.objects.insert(edit::REFLECT_SKIES, Object { res, va, index: 0, subs: 1 });
        Ok(())
    }

    /// What lists edited by [`edit::batch_clamps`] name: the pass, its
    /// tables and scratch buffers.
    fn make_batches(&mut self, jobs: &[u8], scratches: &[(u32, u64)]) -> Result<()> {
        let (root, pso) = victory_gpu::replay::support::batch_for(&self.device)?;
        self.roots.insert(edit::BATCH_ROOT, root);
        self.pipelines.insert(edit::BATCH, pso);
        let (table, data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_UPLOAD,
            jobs.len().max(4) as u64,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        // SAFETY: a mapping of as many bytes.
        unsafe { std::ptr::copy_nonoverlapping(jobs.as_ptr(), data.cast(), jobs.len()) };
        let mut all = vec![(edit::BATCH_JOBS, table)];
        for &(id, bytes) in scratches {
            let (scratch, _) = gpu::buffer(
                &self.device,
                D3D12_HEAP_TYPE_DEFAULT,
                bytes.next_multiple_of(64 << 10),
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            )?;
            all.push((id, scratch));
        }
        for (id, res) in all {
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
        Ok(())
    }

    /// The clamp passes of each list of the frame, in order, and their
    /// results in [`RESULTS`] (by a run that keeps them).
    fn clamp_results(&mut self, report: &mut Report) -> Result<Vec<Vec<Clamp>>> {
        let psos = self.pipelines_named(CLAMP);
        let mut next = 0;
        let mut clamps = Vec::new();
        let mut submits = Vec::new();
        for s in &self.frame.submits {
            let mut lists = Vec::new();
            for &l in s.lists.iter().filter(|&&l| l != MISSING) {
                let cmds = self.commands[l as usize].clone();
                let size = |id: u32| self.objects.get(&id).map_or(0, |o| self.frame.resources[o.index].desc.width);
                let found = edit::find_clamps(&cmds, &psos, &mut next, &size);
                lists.push(edit::keep_clamped(cmds, &found)?);
                clamps.push(found);
            }
            submits.push(lists);
        }
        let n: usize = clamps.iter().map(Vec::len).sum();
        report.notes.push(format!(
            "--skip-clamps: {n} clamp passes, {} KB of arguments kept from a first run",
            next >> 10
        ));
        if n == 0 {
            return Ok(clamps);
        }
        self.results = Some(
            gpu::buffer(
                &self.device,
                D3D12_HEAP_TYPE_DEFAULT,
                next,
                D3D12_RESOURCE_FLAG_NONE,
            )?
            .0,
        );
        let built = self.build(&submits, &Options::default())?;
        self.restore(true)?;
        self.send(&built, &Options::default())?;
        self.fresh = false;
        Ok(clamps)
    }

    /// Makes the lists of all submissions, and before each one's the copies
    /// of what the CPU wrote.
    fn build(&self, submits: &[Vec<Vec<Cmd>>], o: &Options) -> Result<Sends> {
        // Room for the timestamps of every command that has one.
        let count: usize = submits
            .iter()
            .flatten()
            .map(|c| {
                2 + if o.detailed {
                    c.iter()
                        .filter(|c| c.works() || c.is_barrier())
                        .count()
                } else {
                    0
                }
            })
            .sum::<usize>()
            + 2 * submits.len();
        let mut heap: Option<ID3D12QueryHeap> = None;
        let desc = D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
            Count: count.max(1) as u32,
            NodeMask: 0,
        };
        // SAFETY: plain creation.
        unsafe { self.device.CreateQueryHeap(&desc, &mut heap)? };
        let heap = heap.context("no timestamps")?;
        let (back, data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_READBACK,
            count.max(1) as u64 * 8,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        let mut next = 0u32;
        let mut steps = Vec::new();
        let mut place = 0usize;
        let mut put_ahead = 0usize;
        for (i, lists) in submits.iter().enumerate() {
            let parts = self.delta_parts.get(i).filter(|p| !p.is_empty());
            // The arguments this submission's indirect commands read: the
            // bytes its next boundary brings are put in before it (see
            // [`args_put_ahead`]), as a replay may not reproduce the write.
            let ahead: Vec<(u32, u64, u64, u64)> = match (&self.deltas, self.delta_parts.get(i + 1)) {
                (Some(_), Some(next_parts)) => {
                    let mut args = Vec::new();
                    for cmds in lists {
                        for c in cmds {
                            // Only where the frame's card writes: an argument
                            // buffer the CPU writes between submissions is
                            // already right from this submission's copies.
                            if let Some(a) = indirect_arguments(&self.frame.signatures, c)
                                && self.card_writes.contains(&a.0)
                            {
                                args.push(a);
                            }
                        }
                    }
                    args_put_ahead(&args, next_parts, parts.map_or(&[], Vec::as_slice))
                }
                _ => Vec::new(),
            };
            put_ahead += ahead.len();
            let delta = match &self.deltas {
                Some(from) if parts.is_some() || !ahead.is_empty() => {
                let open = self.open(&heap, &mut next)?;
                // SAFETY: an open list; live buffers.
                unsafe {
                    let mut seen = HashSet::new();
                    let mut after = Vec::new();
                    let mut merges = Vec::new();
                    for (d, at) in parts.into_iter().flatten() {
                        let Some(ob) = self.objects.get(&d.res) else {
                            continue;
                        };
                        if self.merging && self.card_writes.contains(&d.res) {
                            merges.push((d.res, d.at, *at, d.len));
                            continue;
                        }
                        open.1.CopyBufferRegion(&ob.res, d.at, from, *at, d.len);
                        if seen.insert(d.res) {
                            // Back to the common state by itself, for lists
                            // in the same submission.
                            after.push(gpu::transition(&ob.res, ALL, COPY_DEST, COMMON));
                        }
                    }
                    for (res, at, len, from_at) in &ahead {
                        let Some(ob) = self.objects.get(res) else {
                            continue;
                        };
                        open.1.CopyBufferRegion(&ob.res, *at, from, *from_at, *len);
                        if seen.insert(*res) {
                            after.push(gpu::transition(&ob.res, ALL, COPY_DEST, COMMON));
                        }
                    }
                    barriers(&open.1, &after);
                    if !merges.is_empty() {
                        self.wait_for_all(&open.1);
                        self.merge_all(&open.1, from.GetGPUVirtualAddress(), &merges);
                        self.wait_for_all(&open.1);
                    }
                }
                Some(self.close(open, &heap, &mut next, Vec::new())?)
                }
                _ => None,
            };
            let mut built = Vec::new();
            for cmds in lists {
                let open = self.open(&heap, &mut next)?;
                if o.trace_list == Some(place as u32) {
                    self.trace_commands(place, cmds);
                }
                let stamps = self.translate(
                    &open.1,
                    cmds,
                    i,
                    o.detailed.then_some((&heap, &mut next)),
                    o.wait_all,
                );
                built.push(self.close(open, &heap, &mut next, stamps)?);
                place += 1;
            }
            steps.push((delta, built));
        }
        if put_ahead > 0 {
            tracing::info!(
                "replay: {put_ahead} copies of indirect arguments from the submission's next boundary are put in before it runs"
            );
        }
        // Between submissions that are sent as one: everything waits. A list
        // each: one cannot stand twice in a submission.
        let mut joints = Vec::new();
        if o.one_submit || o.join_quiet || o.join_parts > 1 {
            for _ in 0..2 * submits.len() {
                let open = self.plain_list()?;
                // SAFETY: an open list.
                unsafe {
                    self.wait_for_all(&open.1);
                    open.1.Close()?;
                }
                joints.push(open);
            }
        }
        let resolve = {
            let open = self.plain_list()?;
            // SAFETY: an open list; `next` queries were written.
            unsafe {
                open.1.ResolveQueryData(
                    &heap,
                    D3D12_QUERY_TYPE_TIMESTAMP,
                    0,
                    next.max(1),
                    &back,
                    0,
                );
                open.1.Close()?;
            }
            open
        };
        // The frame's work for queues other than the drawing one: its lists
        // again, on command lists of the kind they were recorded as, to be
        // sent (serialized) in the frame's order.
        let mut others = Vec::new();
        if o.queues {
            for (before, numbers, queue) in events_by_step(&self.frame.events, submits.len()) {
                if !self.others.contains_key(&queue) {
                    continue;
                }
                for number in numbers {
                    let Some(list) = self.frame.lists.get(number as usize) else {
                        continue;
                    };
                    let Some(commands) = self.commands.get(number as usize) else {
                        continue;
                    };
                    let Some(kind) = queue_list_type(list.kind) else {
                        continue;
                    };
                    let (allocator, list_obj) = self.plain_list_kind(kind)?;
                    let stamps = self.translate(
                        &list_obj,
                        commands,
                        before.min(submits.len().saturating_sub(1)),
                        None,
                        o.wait_all,
                    );
                    // SAFETY: an open list of its recorded kind.
                    unsafe {
                        list_obj.Close().context(
                            "a list of the frame's other work could not be recorded again",
                        )?;
                    }
                    others.push((
                        before,
                        queue,
                        Built {
                            _allocator: allocator,
                            list: list_obj,
                            first: 0,
                            last: 0,
                            stamps,
                        },
                    ));
                }
            }
        }
        Ok(Sends {
            others,
            steps,
            joints,
            resolve,
            _heap: heap,
            _back: back,
            data: data as usize,
            count: next,
        })
    }

    /// Records a wait for everything before, with all caches written out.
    ///
    /// # Safety
    /// An open list.
    unsafe fn wait_for_all(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: the caller's; a feature structure of its size.
        unsafe {
            let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
            let size = size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32;
            let known = self
                .device
                .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS12, (&raw mut o).cast(), size)
                .is_ok();
            if known
                && o.EnhancedBarriersSupported.as_bool()
                && let Ok(list) = list.cast::<ID3D12GraphicsCommandList7>()
            {
                let all = [D3D12_GLOBAL_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC_ALL,
                    SyncAfter: D3D12_BARRIER_SYNC_ALL,
                    AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                    AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
                }];
                list.Barrier(&[D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 {
                        pGlobalBarriers: all.as_ptr(),
                    },
                }]);
            } else {
                list.ResourceBarrier(&[alias(), uav_barrier(None)]);
            }
        }
    }

    fn plain_list(&self) -> Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> {
        self.plain_list_kind(D3D12_COMMAND_LIST_TYPE_DIRECT)
    }

    /// A list of `kind` (the frame's work on a queue other than the drawing
    /// one: a compute list is sent to a compute queue).
    fn plain_list_kind(
        &self,
        kind: D3D12_COMMAND_LIST_TYPE,
    ) -> Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> {
        // SAFETY: plain creation.
        unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind)?;
            let list = self.device.CreateCommandList(0, kind, &allocator, None)?;
            Ok((allocator, list))
        }
    }

    fn open(
        &self,
        heap: &ID3D12QueryHeap,
        next: &mut u32,
    ) -> Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList, u32)> {
        let (allocator, list) = self.plain_list()?;
        // SAFETY: an open list; a query of the heap.
        unsafe { list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, *next) };
        *next += 1;
        Ok((allocator, list, *next - 1))
    }

    fn close(
        &self,
        (allocator, list, first): (ID3D12CommandAllocator, ID3D12GraphicsCommandList, u32),
        heap: &ID3D12QueryHeap,
        next: &mut u32,
        stamps: Vec<Stamp>,
    ) -> Result<Built> {
        // SAFETY: as above.
        unsafe {
            list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, *next);
            list.Close()
                .context("a list of the frame could not be recorded again")?;
        }
        *next += 1;
        Ok(Built {
            _allocator: allocator,
            list,
            first,
            last: *next - 1,
            stamps,
        })
    }

    /// Records commands into a list, in submission `submit`.
    fn translate(
        &self,
        list: &ID3D12GraphicsCommandList,
        cmds: &[Cmd],
        submit: usize,
        mut stamp: Option<(&ID3D12QueryHeap, &mut u32)>,
        wait: bool,
    ) -> Vec<Stamp> {
        let version = self.version_of.get(submit).copied().unwrap_or(0);
        let mut clamps = self.pipelines_named(CLAMP);
        clamps.insert(edit::BATCH);
        let compares = self.pipelines_named(COMPARE);
        let mesh: HashSet<u32> = self
            .frame
            .pipelines
            .iter()
            .filter(|p| p.parts.iter().any(|part| matches!(part, wire::Part::Code { kind, .. } if *kind == D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS.0)))
            .map(|p| p.id)
            .collect();
        let dispatches: HashSet<u32> = self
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
        let mut stamps = Vec::new();
        // A list of ours: one that runs no shader but ours (the host's state
        // preludes, copies of what the CPU sent up, the card copies' passes);
        // its commands are summed apart from the title's lists' ones.
        let ours = {
            let mut bound = NONE;
            !cmds.iter().any(|c| {
                if let Cmd::Pipeline { pso } = c {
                    bound = *pso;
                }
                c.runs_shaders() && !clamps.contains(&bound) && !compares.contains(&bound)
            })
        };
        let mut bound = NONE;
        // What the compute side has bound.
        let mut compute: Vec<Cmd> = Vec::new();
        for c in cmds {
            if let Cmd::Pipeline { pso } = c {
                bound = *pso;
            }
            let merged = self.merged_copy(c);
            if let Some((from, what)) = merged {
                // SAFETY: an open list; live buffers; what the compute side
                // of it had bound is bound again.
                unsafe {
                    self.wait_for_all(list);
                    self.merge_all(list, from, &[what]);
                    self.wait_for_all(list);
                    for c in &compute {
                        self.command(list, c, version);
                    }
                }
            } else {
                // SAFETY: an open list; the objects are the frame's, alive
                // with the player; commands the host recorded the same way.
                unsafe { self.command(list, c, version) };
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
            if wait && c.works() {
                // SAFETY: an open list.
                unsafe { self.wait_for_all(list) };
            }
            let timed = c.works() || c.is_barrier();
            if timed && let Some((heap, next)) = &mut stamp {
                // SAFETY: as above.
                unsafe { list.EndQuery(*heap, D3D12_QUERY_TYPE_TIMESTAMP, **next) };
                let category = match c {
                    Cmd::Barriers { .. } | Cmd::Enhanced { .. } => "barriers",
                    Cmd::Dispatch { .. } if clamps.contains(&bound) => "argument clamps (ours)",
                    Cmd::Dispatch { .. } if compares.contains(&bound) => {
                        "hash and compare passes (ours)"
                    }
                    Cmd::Dispatch { .. } => "dispatches",
                    Cmd::Indirect { signature, .. } if dispatches.contains(signature) => {
                        "indirect dispatches"
                    }
                    Cmd::Indirect { .. } if mesh.contains(&bound) => "indirect mesh draws",
                    Cmd::Indirect { .. } => "indirect draws",
                    Cmd::Draw { .. } | Cmd::DrawIndexed { .. } | Cmd::DispatchMesh { .. } => {
                        "draws"
                    }
                    Cmd::ClearDepth { .. } | Cmd::ClearTarget { .. } | Cmd::Discard { .. } => {
                        "clears"
                    }
                    Cmd::Resolve { .. } | Cmd::ResolveRegion { .. } => "resolves",
                    _ => self.copy_kind(c),
                };
                let category = if ours { of_ours(category) } else { category };
                let runs = match c {
                    c if c.runs_shaders() => bound,
                    // Copies to textures by what they go to.
                    Cmd::CopyResource { dst, .. }
                    | Cmd::CopyTexture {
                        dst: Loc::Sub { res: dst, .. },
                        ..
                    } => COPY_TO | dst,
                    _ => NONE,
                };
                stamps.push((**next as usize, category, runs));
                **next += 1;
            }
        }
        stamps
    }

    /// Which copies a copy is counted with: by the memory it crosses.
    fn copy_kind(&self, c: &Cmd) -> &'static str {
        let pc = |id: u32| {
            self.objects.get(&id).is_some_and(|o| {
                matches!(&self.frame.resources[o.index].place,
                    Place::Committed { props, .. } if gpu::seen(props) != Seen::No)
            })
        };
        let res = |l: &Loc| match l {
            Loc::Sub { res, .. } | Loc::Placed { res, .. } => *res,
        };
        match c {
            Cmd::CopyBuffer { dst, src, .. } => match (pc(*dst), pc(*src)) {
                (false, true) => "copies of buffers, PC to card",
                (true, false) => "copies of buffers, card to PC",
                (true, true) => "copies of buffers, PC to PC",
                (false, false) => "copies of buffers, card to card",
            },
            Cmd::CopyTexture { dst, src, .. } => match (pc(res(dst)), pc(res(src))) {
                (false, true) => "copies of textures, PC to card",
                (true, _) => "copies of textures, to the PC",
                (false, false) => "copies of textures, card to card",
            },
            Cmd::CopyResource { .. } => "copies of whole resources",
            _ => "copies",
        }
    }

    unsafe fn command(&self, l: &ID3D12GraphicsCommandList, c: &Cmd, version: usize) {
        let res = |id: u32| self.resource(id);
        let view = |s: &Slot| self.targets.get(s).copied().unwrap_or_default();
        // SAFETY: the caller's.
        unsafe {
            match c {
                Cmd::Draw {
                    vertices,
                    instances,
                    first,
                    first_instance,
                } => l.DrawInstanced(*vertices, *instances, *first, *first_instance),
                Cmd::DrawIndexed {
                    indices,
                    instances,
                    first,
                    base,
                    first_instance,
                } => {
                    l.DrawIndexedInstanced(*indices, *instances, *first, *base, *first_instance);
                }
                Cmd::Dispatch { groups } => l.Dispatch(groups[0], groups[1], groups[2]),
                Cmd::DispatchMesh { groups } => {
                    if let Ok(l) = l.cast::<ID3D12GraphicsCommandList6>() {
                        l.DispatchMesh(groups[0], groups[1], groups[2]);
                    }
                }
                Cmd::CopyBuffer {
                    dst,
                    dst_at,
                    src,
                    src_at,
                    len,
                } => {
                    if let (Some(dst), Some(src)) = (res(*dst), res(*src)) {
                        l.CopyBufferRegion(dst, *dst_at, src, *src_at, *len);
                    }
                }
                Cmd::CopyTexture { dst, at, src, part } => {
                    let side = |loc: &Loc| match loc {
                        Loc::Sub { res: id, sub } => Some(gpu::sub_location(res(*id)?, *sub)),
                        Loc::Placed {
                            res: id,
                            offset,
                            format,
                            size,
                            pitch,
                        } => {
                            let f = D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT(*format),
                                Width: size[0],
                                Height: size[1],
                                Depth: size[2],
                                RowPitch: *pitch,
                            };
                            Some(gpu::placed_location(
                                res(*id)?,
                                D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                    Offset: *offset,
                                    Footprint: f,
                                },
                            ))
                        }
                    };
                    if let (Some(dst), Some(src)) = (side(dst), side(src)) {
                        let part = part.map(|p| D3D12_BOX {
                            left: p[0],
                            top: p[1],
                            front: p[2],
                            right: p[3],
                            bottom: p[4],
                            back: p[5],
                        });
                        l.CopyTextureRegion(
                            &dst,
                            at[0],
                            at[1],
                            at[2],
                            &src,
                            part.as_ref().map(|p| p as *const _),
                        );
                    }
                }
                Cmd::CopyResource { dst, src } => {
                    if let (Some(dst), Some(src)) = (res(*dst), res(*src)) {
                        l.CopyResource(dst, src);
                    }
                }
                Cmd::Resolve {
                    dst,
                    dst_sub,
                    src,
                    src_sub,
                    format,
                } => {
                    if let (Some(dst), Some(src)) = (res(*dst), res(*src)) {
                        l.ResolveSubresource(dst, *dst_sub, src, *src_sub, DXGI_FORMAT(*format));
                    }
                }
                Cmd::ResolveRegion {
                    dst,
                    dst_sub,
                    at,
                    src,
                    src_sub,
                    part,
                    format,
                    mode,
                } => {
                    if let (Some(dst), Some(src), Ok(l)) =
                        (res(*dst), res(*src), l.cast::<ID3D12GraphicsCommandList1>())
                    {
                        let part = part.map(to_rect);
                        let part = part.as_ref().map(|r| r as *const _);
                        l.ResolveSubresourceRegion(
                            dst,
                            *dst_sub,
                            at[0],
                            at[1],
                            src,
                            *src_sub,
                            part,
                            DXGI_FORMAT(*format),
                            D3D12_RESOLVE_MODE(*mode),
                        );
                    }
                }
                Cmd::Topology { kind } => l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(*kind)),
                Cmd::Viewports { all } => {
                    let all: Vec<D3D12_VIEWPORT> = all
                        .iter()
                        .map(|v| D3D12_VIEWPORT {
                            TopLeftX: v[0],
                            TopLeftY: v[1],
                            Width: v[2],
                            Height: v[3],
                            MinDepth: v[4],
                            MaxDepth: v[5],
                        })
                        .collect();
                    l.RSSetViewports(&all);
                }
                Cmd::Scissors { all } => {
                    l.RSSetScissorRects(&all.iter().map(|r| to_rect(*r)).collect::<Vec<_>>())
                }
                Cmd::BlendFactor { factor } => l.OMSetBlendFactor(factor.as_ref()),
                Cmd::StencilRef { value } => l.OMSetStencilRef(*value),
                Cmd::DepthBounds { min, max } => {
                    if let Ok(l) = l.cast::<ID3D12GraphicsCommandList1>() {
                        l.OMSetDepthBounds(*min, *max);
                    }
                }
                Cmd::Pipeline { pso } => {
                    if let Some(p) = self.pipelines.get(pso) {
                        l.SetPipelineState(p);
                    }
                }
                Cmd::Barriers { all } => {
                    let all: Vec<D3D12_RESOURCE_BARRIER> =
                        all.iter().filter_map(|b| self.barrier(b)).collect();
                    barriers(l, &all);
                }
                Cmd::Enhanced { globals, buffers, textures } => self.enhanced(l, globals, buffers, textures),
                Cmd::Heaps { heaps } => {
                    let all: Vec<Option<ID3D12DescriptorHeap>> = heaps
                        .iter()
                        .filter_map(|id| {
                            Some(Some(self.descriptors.get(id)?.0.get(version)?.heap.clone()))
                        })
                        .collect();
                    l.SetDescriptorHeaps(&all);
                }
                Cmd::RootSignature { graphics, root } => {
                    let root = self.roots.get(root);
                    if *graphics {
                        l.SetGraphicsRootSignature(root)
                    } else {
                        l.SetComputeRootSignature(root)
                    }
                }
                Cmd::Table {
                    graphics,
                    param,
                    heap,
                    slot,
                } => {
                    if let Some((versions, step)) = self.descriptors.get(heap)
                        && let Some(v) = versions.get(version)
                    {
                        let at = D3D12_GPU_DESCRIPTOR_HANDLE {
                            ptr: v.gpu + u64::from(*slot) * step,
                        };
                        if *graphics {
                            l.SetGraphicsRootDescriptorTable(*param, at)
                        } else {
                            l.SetComputeRootDescriptorTable(*param, at)
                        }
                    }
                }
                Cmd::Constants {
                    graphics,
                    param,
                    offset,
                    values,
                } => {
                    let (n, data) = (values.len() as u32, values.as_ptr().cast());
                    if *graphics {
                        l.SetGraphicsRoot32BitConstants(*param, n, data, *offset);
                    } else {
                        l.SetComputeRoot32BitConstants(*param, n, data, *offset);
                    }
                }
                Cmd::RootView {
                    graphics,
                    kind,
                    param,
                    va,
                } => {
                    let va = self.root_view_address(va);
                    match (*kind, *graphics) {
                        (slot::CBV, true) => l.SetGraphicsRootConstantBufferView(*param, va),
                        (slot::CBV, false) => l.SetComputeRootConstantBufferView(*param, va),
                        (slot::SRV, true) => l.SetGraphicsRootShaderResourceView(*param, va),
                        (slot::SRV, false) => l.SetComputeRootShaderResourceView(*param, va),
                        (_, true) => l.SetGraphicsRootUnorderedAccessView(*param, va),
                        (_, false) => l.SetComputeRootUnorderedAccessView(*param, va),
                    }
                }
                Cmd::IndexBuffer { view } => {
                    let v = view
                        .as_ref()
                        .map(|(va, size, format)| {
                            let at = self.va(va);
                            D3D12_INDEX_BUFFER_VIEW {
                                BufferLocation: at,
                                // (Of memory in no buffer: none, read as zeros.)
                                SizeInBytes: empty_unless(at, *size),
                                Format: DXGI_FORMAT(*format),
                            }
                        });
                    l.IASetIndexBuffer(v.as_ref().map(|v| v as *const _));
                }
                Cmd::VertexBuffers {
                    start,
                    views,
                    count,
                } => match views {
                    Some(views) => {
                        let all: Vec<D3D12_VERTEX_BUFFER_VIEW> = views
                            .iter()
                            .map(|(va, size, stride)| {
                                let at = self.va(va);
                                // A view of memory in no buffer the capture has
                                // (made where the recorder did not see it) is an
                                // empty one, which reads zeros. With its size and
                                // no address, the card read from address 0 and
                                // stopped (capture-17, the grass trail map).
                                D3D12_VERTEX_BUFFER_VIEW {
                                    BufferLocation: at,
                                    SizeInBytes: empty_unless(at, *size),
                                    StrideInBytes: empty_unless(at, *stride),
                                }
                            })
                            .collect();
                        l.IASetVertexBuffers(*start, Some(&all));
                    }
                    None => l.IASetVertexBuffers(
                        *start,
                        Some(&vec![D3D12_VERTEX_BUFFER_VIEW::default(); *count as usize]),
                    ),
                },
                Cmd::Targets { colors, depth } => {
                    let colors: Vec<D3D12_CPU_DESCRIPTOR_HANDLE> =
                        colors.iter().map(view).collect();
                    let depth = depth.as_ref().map(view);
                    l.OMSetRenderTargets(
                        colors.len() as u32,
                        (!colors.is_empty()).then_some(colors.as_ptr()),
                        false,
                        depth.as_ref().map(|d| d as *const _),
                    );
                }
                Cmd::ClearDepth {
                    view: v,
                    flags,
                    depth,
                    stencil,
                    rects,
                } => {
                    let rects: Vec<RECT> = rects.iter().map(|r| to_rect(*r)).collect();
                    let rects = (!rects.is_empty()).then_some(&rects[..]);
                    if self.objects.contains_key(&v.res) {
                        l.ClearDepthStencilView(
                            view(v),
                            D3D12_CLEAR_FLAGS(*flags),
                            *depth,
                            *stencil,
                            rects,
                        );
                    }
                }
                Cmd::ClearTarget {
                    view: v,
                    color,
                    rects,
                } => {
                    let rects: Vec<RECT> = rects.iter().map(|r| to_rect(*r)).collect();
                    let rects = (!rects.is_empty()).then_some(&rects[..]);
                    if self.objects.contains_key(&v.res) {
                        l.ClearRenderTargetView(view(v), color, rects);
                    }
                }
                Cmd::Discard {
                    res: id,
                    rects,
                    subs,
                } => {
                    if let Some(r) = res(*id) {
                        let rects: Vec<RECT> = rects.iter().map(|r| to_rect(*r)).collect();
                        let region = subs.map(|s| D3D12_DISCARD_REGION {
                            NumRects: rects.len() as u32,
                            pRects: if rects.is_empty() {
                                std::ptr::null()
                            } else {
                                rects.as_ptr()
                            },
                            FirstSubresource: s[0],
                            NumSubresources: s[1],
                        });
                        l.DiscardResource(r, region.as_ref().map(|r| r as *const _));
                    }
                }
                Cmd::BeginQuery { heap, kind, index } => {
                    if let Some(h) = self.queries.get(heap) {
                        l.BeginQuery(h, D3D12_QUERY_TYPE(*kind), *index);
                    }
                }
                Cmd::EndQuery { heap, kind, index } => {
                    if let Some(h) = self.queries.get(heap) {
                        l.EndQuery(h, D3D12_QUERY_TYPE(*kind), *index);
                    }
                }
                Cmd::ResolveQuery {
                    heap,
                    kind,
                    first,
                    count,
                    dst,
                    at,
                } => {
                    if let (Some(h), Some(dst)) = (self.queries.get(heap), res(*dst)) {
                        l.ResolveQueryData(h, D3D12_QUERY_TYPE(*kind), *first, *count, dst, *at);
                    }
                }
                Cmd::Indirect {
                    signature,
                    most,
                    args,
                    at,
                    count,
                    count_at,
                } => {
                    if let (Some(s), Some(a)) = (self.signatures.get(signature), res(*args)) {
                        l.ExecuteIndirect(s, *most, a, *at, res(*count), *count_at);
                    }
                }
                Cmd::WriteImmediate { all } => {
                    if let Ok(l) = l.cast::<ID3D12GraphicsCommandList2>() {
                        let all: Vec<&(Va, u32, i32)> =
                            all.iter().filter(|(va, _, _)| self.va(va) != 0).collect();
                        let params: Vec<D3D12_WRITEBUFFERIMMEDIATE_PARAMETER> = all
                            .iter()
                            .map(|(va, v, _)| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER {
                                Dest: self.va(va),
                                Value: *v,
                            })
                            .collect();
                        let modes: Vec<D3D12_WRITEBUFFERIMMEDIATE_MODE> = all
                            .iter()
                            .map(|(_, _, m)| D3D12_WRITEBUFFERIMMEDIATE_MODE(*m))
                            .collect();
                        if !params.is_empty() {
                            l.WriteBufferImmediate(
                                params.len() as u32,
                                params.as_ptr(),
                                Some(modes.as_ptr()),
                            );
                        }
                    }
                }
            }
        }
    }

    /// An enhanced `Barrier` call as recorded; barriers of resources that
    /// were not made are left out, and on a list that does not take them,
    /// all wait for everything (a full barrier of the legacy kind).
    ///
    /// # Safety
    /// An open list.
    unsafe fn enhanced(
        &self,
        l: &ID3D12GraphicsCommandList,
        globals: &[[u32; 4]],
        buffers: &[wire::BufferBarrier],
        textures: &[wire::TextureBarrier],
    ) {
        let Ok(l7) = l.cast::<ID3D12GraphicsCommandList7>() else {
            // SAFETY: the caller's.
            unsafe { barriers(l, &[uav_barrier(None), alias()]) };
            return;
        };
        let global: Vec<D3D12_GLOBAL_BARRIER> = globals
            .iter()
            .map(|g| D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC(g[0] as i32),
                SyncAfter: D3D12_BARRIER_SYNC(g[1] as i32),
                AccessBefore: D3D12_BARRIER_ACCESS(g[2] as i32),
                AccessAfter: D3D12_BARRIER_ACCESS(g[3] as i32),
            })
            .collect();
        // SAFETY: borrowed pointers the barriers never release.
        let borrowed = |res: &ID3D12Resource| unsafe { std::mem::transmute_copy(res) };
        let buffer: Vec<D3D12_BUFFER_BARRIER> = buffers
            .iter()
            .filter_map(|b| {
                Some(D3D12_BUFFER_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC(b.sync[0] as i32),
                    SyncAfter: D3D12_BARRIER_SYNC(b.sync[1] as i32),
                    AccessBefore: D3D12_BARRIER_ACCESS(b.access[0] as i32),
                    AccessAfter: D3D12_BARRIER_ACCESS(b.access[1] as i32),
                    pResource: borrowed(self.resource(b.res)?),
                    Offset: b.offset,
                    Size: b.size,
                })
            })
            .collect();
        let texture: Vec<D3D12_TEXTURE_BARRIER> = textures
            .iter()
            .filter_map(|t| {
                Some(D3D12_TEXTURE_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC(t.sync[0] as i32),
                    SyncAfter: D3D12_BARRIER_SYNC(t.sync[1] as i32),
                    AccessBefore: D3D12_BARRIER_ACCESS(t.access[0] as i32),
                    AccessAfter: D3D12_BARRIER_ACCESS(t.access[1] as i32),
                    LayoutBefore: D3D12_BARRIER_LAYOUT(t.layout[0] as i32),
                    LayoutAfter: D3D12_BARRIER_LAYOUT(t.layout[1] as i32),
                    pResource: borrowed(self.resource(t.res)?),
                    Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE {
                        IndexOrFirstMipLevel: t.subs[0],
                        NumMipLevels: t.subs[1],
                        FirstArraySlice: t.subs[2],
                        NumArraySlices: t.subs[3],
                        FirstPlane: t.subs[4],
                        NumPlanes: t.subs[5],
                    },
                    Flags: D3D12_TEXTURE_BARRIER_FLAGS(t.flags as i32),
                })
            })
            .collect();
        let mut groups = Vec::new();
        if !global.is_empty() {
            groups.push(D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: global.len() as u32,
                Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: global.as_ptr() },
            });
        }
        if !buffer.is_empty() {
            groups.push(D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_BUFFER,
                NumBarriers: buffer.len() as u32,
                Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: buffer.as_ptr() },
            });
        }
        if !texture.is_empty() {
            groups.push(D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_TEXTURE,
                NumBarriers: texture.len() as u32,
                Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: texture.as_ptr() },
            });
        }
        if !groups.is_empty() {
            // SAFETY: the caller's list; the barriers outlive the call.
            unsafe { l7.Barrier(&groups) };
        }
    }

    fn barrier(&self, b: &Barrier) -> Option<D3D12_RESOURCE_BARRIER> {
        Some(match b {
            Barrier::Transition {
                flags,
                res,
                sub,
                before,
                after,
            } => {
                let mut t =
                    gpu::transition(self.resource(*res)?, *sub, *before as u32, *after as u32);
                t.Flags = D3D12_RESOURCE_BARRIER_FLAGS(*flags);
                t
            }
            Barrier::Uav { flags, res } => {
                let mut u = uav_barrier(if *res == NONE {
                    None
                } else {
                    Some(self.resource(*res)?)
                });
                u.Flags = D3D12_RESOURCE_BARRIER_FLAGS(*flags);
                u
            }
            Barrier::Alias {
                flags,
                before,
                after,
            } => {
                let side = |id: &u32| -> std::mem::ManuallyDrop<Option<ID3D12Resource>> {
                    // SAFETY: a borrowed pointer (or none) never released.
                    self.resource(*id)
                        .map_or(std::mem::ManuallyDrop::new(None), |r| unsafe {
                            std::mem::transmute_copy(r)
                        })
                };
                D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
                    Flags: D3D12_RESOURCE_BARRIER_FLAGS(*flags),
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                            pResourceBefore: side(before),
                            pResourceAfter: side(after),
                        }),
                    },
                }
            }
        })
    }

    /// Sends the frame, waits for it, and reads the timestamps.
    fn send(&mut self, s: &Sends, o: &Options) -> Result<Vec<u64>> {
        let cast = |l: &ID3D12GraphicsCommandList| l.cast::<ID3D12CommandList>().map(Some);
        let mut submissions: Vec<Vec<Option<ID3D12CommandList>>> = Vec::new();
        // What each list sent is, for `--wait-lists`.
        let mut names: Vec<String> = Vec::new();
        // What each submission patches into the heaps before it runs (one
        // copy of each heap, VICTORY_REPLAY_HEAP_PATCH).
        let mut patches_at: Vec<Vec<(u32, u32, Slot)>> = Vec::new();
        // The drawing submission each sent submission is of.
        let mut step_of: Vec<usize> = Vec::new();
        let mut place = 0;
        // With `join_quiet`: whether the last submission may take the next
        // one's lists (it is the title's, not copies of ours), and the joints
        // used so far.
        let (mut open, mut joint) = (false, 0);
        for (i, (delta, lists)) in s.steps.iter().enumerate() {
            if let Some(d) = delta {
                submissions.push(vec![cast(&d.list)?]);
                patches_at.push(Vec::new());
                step_of.push(i);
                names.push(format!("the copies before submission {i}"));
                open = false;
            }
            if lists.is_empty() {
                continue;
            }
            let joins = o.join_quiet
                && !self.heap_patch
                && open
                && !submissions.is_empty()
                && joint < s.joints.len();
            let mut all = Vec::new();
            if joins {
                all.push(cast(&s.joints[joint].1)?);
                names.push(format!("a full wait before submission {i}"));
                joint += 1;
            }
            for l in lists {
                all.push(cast(&l.list)?);
                names.push(format!("list {place} (submission {i})"));
                place += 1;
            }
            let step_patches = if self.heap_patch {
                self.heap_patches.get(i).cloned().unwrap_or_default()
            } else {
                Vec::new()
            };
            match submissions.last_mut() {
                Some(last) if joins => {
                    last.extend(all);
                    if let Some(p) = patches_at.last_mut() {
                        p.extend(step_patches);
                    }
                }
                _ => {
                    submissions.push(all);
                    patches_at.push(step_patches);
                    step_of.push(i);
                }
            }
            open = true;
        }
        if self.heap_patch && (o.join_parts > 0 || o.one_submit) {
            tracing::warn!(
                "the submissions are kept separate: patched descriptor heaps need the card waited for between them (--one-submit/--join-parts are not used)"
            );
        }
        if o.queues && (o.join_parts > 0 || o.one_submit || o.join_quiet) {
            tracing::warn!(
                "the submissions are kept separate: the frame's other-queue work is sent in its recorded order between them"
            );
        }
        if o.join_parts > 0 && !self.heap_patch && !o.queues {
            // Rebuilt from the steps: per group, each submission's copies and
            // lists, a full wait before all but the first. (The host puts
            // the copies of parts prepared together in front of the first;
            // here they stay where they were, behind the wait: copies moved
            // ahead of the lists before them would be overwritten by them.)
            submissions.clear();
            let mut joint = 0;
            for group in s.steps.chunks(o.join_parts as usize) {
                let mut all = Vec::new();
                for (delta, lists) in group {
                    if delta.is_none() && lists.is_empty() {
                        continue;
                    }
                    if !all.is_empty() && let Some(j) = s.joints.get(joint) {
                        all.push(cast(&j.1)?);
                        joint += 1;
                    }
                    if let Some(d) = delta {
                        all.push(cast(&d.list)?);
                    }
                    for l in lists {
                        all.push(cast(&l.list)?);
                    }
                }
                if !all.is_empty() {
                    submissions.push(all);
                }
            }
        }
        if o.one_submit && !self.heap_patch && !o.queues {
            let mut all = Vec::new();
            for (i, lists) in submissions.into_iter().enumerate() {
                if i > 0
                    && let Some(joint) = s.joints.get(i)
                {
                    all.push(cast(&joint.1)?);
                }
                all.extend(lists);
            }
            submissions = vec![all];
        }
        // With the debug layer, lists it found wrong as they were made are
        // not sent: an invalid command can hang this card past recovery.
        // Shaders that read a texture in another state or layout than the
        // view's (GPU-based validation) read what the card holds: the title
        // does that too, and it hangs nothing. Said, and the rest goes on.
        let errors = |player: &Player| {
            let said = player.info.as_ref().map(debug_messages).unwrap_or_default();
            // So do shaders that use a view of the one kind as the other
            // (a view of a buffer or texture either way: the same memory).
            // (As the shader runs, or, for ranges that are not volatile, as
            // the table is set.)
            let views = |m: &str| {
                (m.contains("Descriptor type doesn't match") || m.contains("have mismatching types"))
                    && m.contains("SRV")
                    && m.contains("UAV")
            };
            let (tolerated, fatal): (Vec<String>, Vec<String>) = said
                .into_iter()
                .partition(|m| {
                    (m.contains("GPU-BASED VALIDATION") && m.contains("Incompatible"))
                        || views(m)
                        // Data the root signature says is static, changed
                        // while bound: the title's root signatures say so of
                        // what it writes (the driver may keep what it read).
                        || m.contains("DATA_STATIC")
                });
            for m in tolerated {
                tracing::warn!("{m}");
            }
            fatal
        };
        let said = errors(self);
        if !said.is_empty() {
            bail!("the debug layer found errors in the lists made, so none was sent: {}", said.join("; "));
        }
        let mut sent = 0;
        let wait_lists = o.wait_lists || o.trace;
        // SAFETY: closed lists whose last run has finished.
        unsafe {
            let others = s.others.as_slice();
            let mut next_other = 0usize;
            for (sub, all) in submissions.iter().enumerate() {
                let step = step_of.get(sub).copied().unwrap_or(0);
                while next_other < others.len() && others[next_other].0 <= step {
                    let (before, queue, built) = &others[next_other];
                    self.run_other(*before, *queue, built)?;
                    next_other += 1;
                }
                let patches = patches_at.get(sub).map_or(&[][..], Vec::as_slice);
                if !patches.is_empty() {
                    // Every list sent before may have seen the old views: the
                    // card is done with them before the new ones are written
                    // (a shader-visible heap is not written while in use).
                    if let Err(e) = self.worker.idle() {
                        return Err(anyhow!(e).context(format!(
                            "the card was lost before patching the views in for submission {sub}{}",
                            self.lost()
                        )));
                    }
                    self.patch_views(sub, patches)?;
                }
                if !wait_lists {
                    if o.trace {
                        tracing::info!(
                            "replay: sending submission {sent}: {} lists",
                            all.len()
                        );
                    }
                    self.worker.queue.ExecuteCommandLists(all);
                    sent += 1;
                    if o.pace > 0.0 {
                        let until = Instant::now() + std::time::Duration::from_secs_f64(o.pace / 1e3);
                        while Instant::now() < until {
                            std::thread::yield_now();
                        }
                    }
                    continue;
                }
                for l in all {
                    if o.trace {
                        tracing::info!(
                            "replay: sending {}",
                            names.get(sent).map_or("a list", String::as_str)
                        );
                    }
                    self.worker.queue.ExecuteCommandLists(std::slice::from_ref(l));
                    if let Err(e) = self.worker.idle() {
                        return Err(anyhow!(e).context(format!("the card was lost in {}{}", names.get(sent).map_or("a list", String::as_str), self.lost())));
                    }
                    // (Errors found as it was sent: the rest is not sent.)
                    let said = errors(self);
                    if !said.is_empty() {
                        bail!("the debug layer found errors sending {}, so the rest was not sent: {}", names.get(sent).map_or("a list", String::as_str), said.join("; "));
                    }
                    sent += 1;
                }
            }
            while next_other < others.len() {
                let (before, queue, built) = &others[next_other];
                self.run_other(*before, *queue, built)?;
                next_other += 1;
            }
            if o.trace {
                tracing::info!("replay: every submission sent; waiting for the card");
            }
            self.worker
                .queue
                .ExecuteCommandLists(&[cast(&s.resolve.1)?]);
        }
        if let Err(e) = self.worker.idle() {
            return Err(anyhow!(e).context(format!("the card was lost running the frame{}", self.lost())));
        }
        // What the debug layer said as the lists ran (states it checks when
        // they are sent) goes to the report, not to the next run's check.
        if let Some(q) = &self.info {
            let said = debug_messages(q);
            self.said.extend(said);
        }
        // SAFETY: the mapping of `count` resolved timestamps.
        Ok(unsafe { std::slice::from_raw_parts(s.data as *const u64, s.count as usize) }.to_vec())
    }

    /// Sends a list of the frame's work on a queue other than the drawing
    /// one: the queues are serialized to it (the card is done with the
    /// drawing queue's work before it, and with it before the drawing queue's
    /// next), which is the frame's order, deterministically.
    fn run_other(&mut self, before: usize, id: u32, built: &Built) -> Result<()> {
        let Some(queue) = self.others.get(&id) else {
            return Ok(());
        };
        if let Err(e) = self.worker.idle() {
            return Err(anyhow!(e).context(format!(
                "the card was lost before the work of queue {id} sent before submission {before}{}",
                self.lost()
            )));
        }
        // SAFETY: a closed list whose last run has finished.
        unsafe {
            queue.ExecuteCommandLists(&[Some(built.list.cast::<ID3D12CommandList>()?)]);
        }
        let fence = match &self.other_fence {
            Some(fence) => fence.clone(),
            None => {
                // SAFETY: plain creation.
                let fence: ID3D12Fence =
                    unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? };
                self.other_fence = Some(fence.clone());
                fence
            }
        };
        self.other_wait += 1;
        let value = self.other_wait;
        // SAFETY: live objects.
        unsafe { queue.Signal(&fence, value)? };
        let began = Instant::now();
        // SAFETY: a live fence.
        while unsafe { fence.GetCompletedValue() } < value {
            if self.removed().is_some() {
                bail!(
                    "the card was lost on queue {id} (a list sent before submission {before}){}",
                    self.lost()
                );
            }
            if began.elapsed() > std::time::Duration::from_secs(120) {
                bail!("queue {id} did not finish its list sent before submission {before}");
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        self.replayed_other += 1;
        tracing::debug!("replay: a list of queue {id} sent before submission {before} is done");
        Ok(())
    }

    /// Runs the frame as the options say.
    pub fn run(&mut self, o: &Options) -> Result<Report> {
        let mut made = self.prepare(o)?;
        let _awake = if o.awake { victory_gpu::replay::support::awake::start(&self.device, || true) } else { None };
        let mut stamps = Vec::new();
        for _ in 0..o.loops.max(1) {
            stamps.push(self.once(o, &mut made)?);
        }
        self.finish(o, made, &stamps)
    }

    /// The lists for a run as the options say.
    fn prepare(&mut self, o: &Options) -> Result<(Sends, Report)> {
        let mut report = Report {
            notes: self.notes.clone(),
            ..Default::default()
        };
        self.set_merging(o.merge)?;
        let clamps = if o.skip_clamps || o.join_clamps {
            self.clamp_results(&mut report)?
        } else {
            Vec::new()
        };
        let submits = self.edited(o, &mut report, &clamps);
        let built = self.build(&submits, o)?;
        if o.join_quiet {
            // As `send` joins them.
            let (mut open, mut joined) = (false, 0);
            for (delta, lists) in &built.steps {
                open &= delta.is_none();
                if lists.is_empty() {
                    continue;
                }
                joined += usize::from(open);
                open = true;
            }
            report.notes.push(format!(
                "--join-quiet: {joined} of {} submissions joined to the one before (no copies of what the CPU wrote between them)",
                built.steps.len()
            ));
        }
        Ok((built, report))
    }

    /// One run of the frame, noted in the report; its timestamps.
    fn once(&mut self, o: &Options, (built, report): &mut (Sends, Report)) -> Result<Vec<u64>> {
        self.restore(o.restore)?;
        self.fresh = false;
        let stamps = self.send(built, o)?;
        if let Some((db, _, hash, _)) = self.picture_now()? {
            report.pictures.push((db, hash));
        }
        let ms = |a: u32, b: u32| {
            stamps[b as usize].saturating_sub(stamps[a as usize]) as f64 * 1e3 / self.frequency
        };
        let lists: Vec<&Built> = built.steps.iter().flat_map(|(_, l)| l).collect();
        let (Some(first), Some(last)) = (lists.first(), lists.last()) else {
            bail!("no lists to run");
        };
        let delta = built.steps.iter().filter_map(|(d, _)| d.as_ref());
        report.delta_ms.push(
            delta
                .filter(|d| d.first > first.first)
                .map(|d| ms(d.first, d.last))
                .sum(),
        );
        report.frame_ms.push(ms(first.first, last.last));
        let each = |l: &[Built]| match (l.first(), l.last()) {
            (Some(a), Some(b)) => ms(a.first, b.last),
            _ => 0.0,
        };
        report.submits = built
            .steps
            .iter()
            .map(|(_, l)| (l.len(), each(l)))
            .collect();
        report
            .busy_ms
            .push(report.submits.iter().map(|s| s.1).sum());
        Ok(stamps)
    }

    /// The report after the last run.
    fn finish(&mut self, o: &Options, (built, mut report): (Sends, Report), stamps: &[Vec<u64>]) -> Result<Report> {
        if self.patched > 0 {
            report.notes.push(format!(
                "{} descriptor slot writes were patched into the heaps before their submissions (VICTORY_REPLAY_HEAP_PATCH=0: a copy per version)",
                self.patched
            ));
        }
        if o.detailed {
            self.detail(&built, stamps, o, &mut report);
        }
        if self.merging {
            let notes = self.merge_notes(o.loops)?;
            report.notes.extend(notes);
        }
        self.picture(o, &mut report)?;
        if o.ambient.is_some() || o.reflect.is_some() {
            match self.ambient_found() {
                Ok(Some(found)) => report.notes.push(format!("--ambient/--reflect: {found}")),
                Ok(None) => report.notes.push("--ambient: the capture has no stand-in for the indirect light".into()),
                Err(e) => report.notes.push(format!("--ambient: not read back: {e:#}")),
            }
        }
        if let Some(q) = &self.info {
            report.notes.extend(std::mem::take(&mut self.said));
            report.notes.extend(debug_messages(q));
        }
        Ok(report)
    }

    /// The time by command: the median of the loops, without the first (which
    /// is slower) where there are others.
    fn detail(&self, built: &Sends, stamps: &[Vec<u64>], o: &Options, report: &mut Report) {
        let mut kinds: BTreeMap<&str, (Vec<f64>, u32)> = BTreeMap::new();
        let mut shaders: HashMap<u32, (Vec<f64>, u32)> = HashMap::new();
        let loops = if stamps.len() > 2 { &stamps[1..] } else { stamps };
        for stamps in loops {
            let mut of_kind: BTreeMap<&str, (f64, u32)> = BTreeMap::new();
            let mut of_shader: HashMap<u32, (f64, u32)> = HashMap::new();
            for l in built.steps.iter().flat_map(|(_, l)| l) {
                let mut before = stamps[l.first as usize];
                for &(at, kind, pso) in &l.stamps {
                    let ms = stamps[at].saturating_sub(before) as f64 * 1e3 / self.frequency;
                    before = before.max(stamps[at]);
                    let k = of_kind.entry(kind).or_default();
                    *k = (k.0 + ms, k.1 + 1);
                    if pso != NONE {
                        let s = of_shader.entry(pso).or_default();
                        *s = (s.0 + ms, s.1 + 1);
                    }
                }
            }
            for (k, (ms, n)) in of_kind {
                let all = kinds.entry(k).or_default();
                all.0.push(ms);
                all.1 = n;
            }
            for (k, (ms, n)) in of_shader {
                let all = shaders.entry(k).or_default();
                all.0.push(ms);
                all.1 = n;
            }
        }
        let kinds = kinds.into_iter().map(|(k, (ms, n))| (k, (median(&ms), n)));
        let shaders = shaders.into_iter().map(|(k, (ms, n))| (k, (median(&ms), n)));
        report.categories = kinds
            .into_iter()
            .map(|(k, (ms, n))| (k.to_owned(), ms, n))
            .collect();
        report.categories.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut all: Vec<(f64, u32, u32)> = shaders
            .into_iter()
            .map(|(pso, (ms, n))| (ms, n, pso))
            .collect();
        all.sort_by(|a, b| b.0.total_cmp(&a.0));
        all.truncate(o.top);
        report.shaders = all
            .into_iter()
            .map(|(ms, n, pso)| {
                let name = match self.objects.get(&(pso & !COPY_TO)).filter(|_| pso & COPY_TO != 0) {
                    Some(o) => {
                        let r = &self.frame.resources[o.index];
                        format!("copies to #{} {}", pso & !COPY_TO, r.name)
                    }
                    None => self.pipeline_name(pso),
                };
                (ms, n, name)
            })
            .collect();
        // By list: its time, and of the last loop, its pipelines' shares.
        let lists: Vec<&Built> = built.steps.iter().flat_map(|(_, l)| l).collect();
        let mut by_list: Vec<(usize, f64, String)> = lists
            .iter()
            .enumerate()
            .map(|(place, l)| {
                let ms: Vec<f64> = loops
                    .iter()
                    .map(|s| s[l.last as usize].saturating_sub(s[l.first as usize]) as f64 * 1e3 / self.frequency)
                    .collect();
                let mut shares: HashMap<u32, f64> = HashMap::new();
                if let Some(s) = loops.last() {
                    let mut before = s[l.first as usize];
                    for &(at, _, pso) in &l.stamps {
                        let t = s[at].saturating_sub(before) as f64 * 1e3 / self.frequency;
                        before = before.max(s[at]);
                        *shares.entry(pso).or_default() += t;
                    }
                }
                let mut shares: Vec<(u32, f64)> = shares.into_iter().filter(|s| s.0 != NONE).collect();
                shares.sort_by(|a, b| b.1.total_cmp(&a.1));
                let what: Vec<String> = shares
                    .iter()
                    .take(2)
                    .map(|&(pso, t)| {
                        let p = self.frame.pipelines.iter().find(|p| p.id == pso);
                        let named = p.map(|p| self.program_names(p).join(" + ")).unwrap_or_default();
                        let name = match (named.is_empty(), p) {
                            (false, _) => named,
                            (true, Some(p)) => p.name.clone(),
                            (true, None) => format!("#{}", pso & !COPY_TO),
                        };
                        format!("{t:.2} {name}")
                    })
                    .collect();
                (place, median(&ms), what.join("; "))
            })
            .collect();
        by_list.sort_by(|a, b| b.1.total_cmp(&a.1));
        by_list.truncate(o.top);
        report.lists = by_list;
    }

    /// The presented picture as it is now: dB against the recorded one,
    /// whether its bytes are the same, its hash, and its pixels.
    fn picture_now(&mut self) -> Result<Option<(f64, bool, String, Vec<u8>)>> {
        let Some(p) = self.frame.presents.last().cloned() else {
            return Ok(None);
        };
        let Some(bytes) = self.contents(p.res)? else {
            return Ok(None);
        };
        let Some(rgb) = gpu::rgb(p.width, p.height, p.pitch, p.format, &bytes) else {
            return Ok(None);
        };
        let mut recorded = vec![0; bytes.len()];
        read_at(
            &File::open(self.folder.join("present.bin"))?,
            &mut recorded,
            p.file,
        )?;
        let was = gpu::rgb(p.width, p.height, p.pitch, p.format, &recorded).unwrap_or_default();
        let hash = blake3::hash(&rgb).to_hex().to_string();
        Ok(Some((
            gpu::psnr(&rgb, &was),
            rows_equal(&p, &bytes, &recorded),
            hash,
            rgb,
        )))
    }

    /// Saves the presented picture and compares it with the recorded one.
    fn picture(&mut self, o: &Options, report: &mut Report) -> Result<()> {
        let Some(p) = self.frame.presents.last().cloned() else {
            report.notes.push("no picture was presented".into());
            return Ok(());
        };
        let Some(bytes) = self.contents(p.res)? else {
            report
                .notes
                .push("the presented texture is not there".into());
            return Ok(());
        };
        let Some(rgb) = gpu::rgb(p.width, p.height, p.pitch, p.format, &bytes) else {
            report
                .notes
                .push("the presented format is not shown".into());
            return Ok(());
        };
        let path = o
            .image
            .clone()
            .unwrap_or_else(|| self.folder.join("replay.png"));
        std::fs::write(&path, victory_gpu::replay::support::png(p.width, p.height, &rgb))?;
        let mut recorded = vec![0; bytes.len()];
        read_at(
            &File::open(self.folder.join("present.bin"))?,
            &mut recorded,
            p.file,
        )?;
        let was = gpu::rgb(p.width, p.height, p.pitch, p.format, &recorded).unwrap_or_default();
        report.picture = Some((gpu::psnr(&rgb, &was), rows_equal(&p, &bytes, &recorded)));
        report.notes.push(format!(
            "picture {} (blake3 {}; recorded {})",
            path.display(),
            &blake3::hash(&rgb).to_hex()[..16],
            &blake3::hash(&was).to_hex()[..16]
        ));
        Ok(())
    }

    /// What a resource holds now (after a run): a buffer's bytes, or a
    /// texture's first subresource in its copyable layout.
    pub fn contents(&mut self, id: u32) -> Result<Option<Vec<u8>>> {
        self.contents_of(id, 0)
    }

    /// As [`Player::contents`], of a texture's subresource `sub`.
    pub fn contents_of(&mut self, id: u32, sub: u32) -> Result<Option<Vec<u8>>> {
        let Some(o) = self.objects.get(&id) else {
            return Ok(None);
        };
        let (res, r, subs) = (o.res.clone(), &self.frame.resources[o.index], o.subs);
        let desc = gpu::to_desc(&r.desc);
        let is_buffer = r.desc.dimension == D3D12_RESOURCE_DIMENSION_BUFFER.0;
        let states = if self.fresh { &self.start } else { &self.end };
        let state = states.get(&id).cloned().unwrap_or(vec![COMMON]);
        let (f, total) = if is_buffer {
            (Vec::new(), r.desc.width)
        } else {
            gpu::footprints(&self.device, &desc, sub, 1)
        };
        let (back, data) = gpu::buffer(
            &self.device,
            D3D12_HEAP_TYPE_READBACK,
            total,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        self.worker.run(|list| {
            if is_buffer {
                // SAFETY: an open list; live buffers.
                unsafe { list.CopyBufferRegion(&back, 0, &res, 0, total) };
            } else if state.len() == 1 || subs == 1 {
                read_sub(list, &res, sub, state[0], &back, f[0]);
            } else {
                let (mut before, mut after) = (Vec::new(), Vec::new());
                gpu::moves(&res, &state, &[COPY_SOURCE], &mut before);
                gpu::moves(&res, &[COPY_SOURCE], &state, &mut after);
                // SAFETY: an open list; live resources.
                unsafe { barriers(list, &before) };
                read_sub(list, &res, sub, COPY_SOURCE, &back, f[0]);
                // SAFETY: as above.
                unsafe { barriers(list, &after) };
            }
        })?;
        // SAFETY: the buffer's mapping; the copy into it has run.
        Ok(Some(
            unsafe { std::slice::from_raw_parts(data, total as usize) }.to_vec(),
        ))
    }

    /// The id of the resource of a name (tests).
    pub fn named(&self, name: &str) -> Option<u32> {
        self.frame
            .resources
            .iter()
            .find(|r| r.name == name)
            .map(|r| r.id)
    }
}

/// Everything to send for a frame.
struct Sends {
    /// The frame's work for queues other than the drawing one: before
    /// which drawing submission, its queue, and its list.
    others: Vec<(usize, u32, Built)>,
    /// For each submission: the copies of what the CPU wrote, its lists.
    steps: Vec<(Option<Built>, Vec<Built>)>,
    joints: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)>,
    resolve: (ID3D12CommandAllocator, ID3D12GraphicsCommandList),
    _heap: ID3D12QueryHeap,
    _back: ID3D12Resource,
    data: usize,
    count: u32,
}

fn rows_equal(p: &wire::Present, a: &[u8], b: &[u8]) -> bool {
    let texel = match p.format {
        9..=14 => 8,
        _ => 4,
    };
    (0..p.height as usize).all(|y| {
        let from = y * p.pitch as usize;
        let to = from + p.width as usize * texel;
        a.get(from..to) == b.get(from..to)
    })
}

fn to_rect(r: [i32; 4]) -> RECT {
    RECT {
        left: r[0],
        top: r[1],
        right: r[2],
        bottom: r[3],
    }
}

/// # Safety
/// An open list; barriers of live resources.
unsafe fn barriers(list: &ID3D12GraphicsCommandList, all: &[D3D12_RESOURCE_BARRIER]) {
    for some in all.chunks(1000) {
        // SAFETY: the caller's.
        unsafe { list.ResourceBarrier(some) };
    }
}

fn uav_barrier(res: Option<&ID3D12Resource>) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: a borrowed pointer (or none) never released.
                pResource: res.map_or(std::mem::ManuallyDrop::new(None), |r| unsafe {
                    std::mem::transmute_copy(r)
                }),
            }),
        },
    }
}

/// Any placed resource to any other: waits for all writes.
fn alias() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                pResourceBefore: std::mem::ManuallyDrop::new(None),
                pResourceAfter: std::mem::ManuallyDrop::new(None),
            }),
        },
    }
}

/// The heap flags a heap or committed resource of the capture is made with
/// again: without those a replay has no use for (sharing, display, not
/// zeroed) and without `CREATE_NOT_RESIDENT`. The host layer makes its
/// memory not resident and then resident on a queue of its own
/// (`host::not_resident`, `VICTORY_WAIT_RESIDENT`); the replay made such
/// memory as recorded and never resident, so the first copy of the
/// capture's contents into it (a 3840x2160 target) was a page fault, which
/// hangs this card, and lost it before a line was printed.
fn heap_flags(recorded: i32) -> D3D12_HEAP_FLAGS {
    let drop = D3D12_HEAP_FLAG_SHARED.0
        | D3D12_HEAP_FLAG_ALLOW_DISPLAY.0
        | D3D12_HEAP_FLAG_SHARED_CROSS_ADAPTER.0
        | D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT.0
        | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED.0;
    D3D12_HEAP_FLAGS(recorded & !drop)
}

/// Maps the tiles of a reserved resource as the capture has them
/// (`Place::Reserved`): each region in the order the host mapped it, a
/// mapped one to a heap of its own (in the card's memory, as the host's are),
/// an unmapped one to none. The queue then has the mappings ahead of the
/// copies of the capture's contents. The heaps, to be kept while the
/// resource lives.
fn map_tiles(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    res: &ID3D12Resource,
    regions: &[[u32; 10]],
    is_buffer: bool,
) -> Result<Vec<ID3D12Heap>> {
    const TILE: u64 = 65536;
    // SAFETY: a live resource.
    let flags = unsafe { res.GetDesc() }.Flags;
    let only = if is_buffer {
        D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS
    } else if (flags.0
        & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0))
        != 0
    {
        D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES
    } else {
        D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES
    };
    let mut heaps = Vec::new();
    for &[sub, x, y, z, tiles, use_box, width, height, depth, unmapped] in regions {
        if tiles == 0 {
            continue;
        }
        let at = D3D12_TILED_RESOURCE_COORDINATE {
            X: x,
            Y: y,
            Z: z,
            Subresource: sub,
        };
        let size = D3D12_TILE_REGION_SIZE {
            NumTiles: tiles,
            UseBox: (use_box != 0).into(),
            Width: width,
            Height: height as u16,
            Depth: depth as u16,
        };
        if unmapped != 0 {
            let null = D3D12_TILE_RANGE_FLAG_NULL;
            // SAFETY: a live reserved resource; one region, one range.
            unsafe {
                queue.UpdateTileMappings(
                    res,
                    1,
                    Some(&at),
                    Some(&size),
                    None::<&ID3D12Heap>,
                    1,
                    Some(&null),
                    None,
                    None,
                    D3D12_TILE_MAPPING_FLAG_NONE,
                );
            }
            continue;
        }
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: u64::from(tiles) * TILE,
            Properties: D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            Alignment: TILE,
            Flags: only,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        unsafe { device.CreateHeap(&desc, &mut heap) }
            .with_context(|| format!("a heap of {tiles} tiles"))?;
        let heap = heap.ok_or_else(|| anyhow!("no heap of {tiles} tiles"))?;
        let none = D3D12_TILE_RANGE_FLAG_NONE;
        let start = 0u32;
        // SAFETY: a live reserved resource and a heap of `tiles` tiles; one
        // region, one range that covers it.
        unsafe {
            queue.UpdateTileMappings(
                res,
                1,
                Some(&at),
                Some(&size),
                Some(&heap),
                1,
                Some(&none),
                Some(&start),
                Some(&tiles),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
        heaps.push(heap);
    }
    Ok(heaps)
}

/// Copies a resource into its copy to restore from (`save`), or back. A
/// texture's copy in `flat` is a buffer of its subresources as
/// `GetCopyableFootprints` lays them out.
///
/// # Safety
/// An open list; the resources in the states of copies.
unsafe fn master_copy(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    o: &Object,
    desc: &wire::Desc,
    master: &ID3D12Resource,
    flat: bool,
    save: bool,
) {
    // SAFETY: the caller's.
    unsafe {
        if !flat {
            if save {
                list.CopyResource(master, &o.res);
            } else {
                list.CopyResource(&o.res, master);
            }
            return;
        }
        let (all, _) = gpu::footprints(device, &gpu::to_desc(desc), 0, o.subs);
        for (i, f) in all.into_iter().enumerate() {
            let sub = gpu::sub_location(&o.res, i as u32);
            let laid = gpu::placed_location(master, f);
            if save {
                list.CopyTextureRegion(&laid, 0, 0, 0, &sub, None);
            } else {
                list.CopyTextureRegion(&sub, 0, 0, 0, &laid, None);
            }
        }
    }
}

fn read_at(file: &File, mut to: &mut [u8], mut at: u64) -> std::io::Result<()> {
    while !to.is_empty() {
        let n = file.seek_read(to, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        to = &mut to[n..];
        at += n as u64;
    }
    Ok(())
}

/// The address a root view is set to: `mapped` where the capture's buffer is,
/// else `zeros` (a root view of address 0 makes the card read address 0 and
/// stop: the saved capture's `victory: argument clamp` dispatch did).
fn root_address(mapped: u64, zeros: Option<u64>) -> u64 {
    if mapped != 0 { mapped } else { zeros.unwrap_or(0) }
}

/// Where the bytes recorded behind a root view's address are in the replay, if
/// the capture has them: their buffer's address and the offset in it.
fn recorded_address(memory: &[RecordedMemory], address: u64) -> Option<u64> {
    memory
        .iter()
        .find_map(|m| offset_in(m.va, m.gpu, m.span, address))
}

/// Where a root view of buffer `res` at `offset` is set, if the capture took
/// its memory: the address in the replay of the bytes recorded behind it, or
/// 0 for a zeros marker (the capture could not take that memory: the replay
/// must not bind whatever its buffer holds). `None`: nothing was recorded for
/// that view.
fn root_memory_at(root_memory: &HashMap<(u32, u64), RootBytes>, res: u32, offset: u64) -> Option<u64> {
    root_memory
        .get(&(res, offset))
        .map(|bytes| if bytes.zeros { 0 } else { bytes.gpu })
}

/// The arguments an indirect command reads from a buffer: `(buffer, at,
/// bytes)`, as many of its signature's arguments as it may run (`most`).
fn indirect_arguments(signatures: &[wire::Signature], command: &Cmd) -> Option<(u32, u64, u64)> {
    let Cmd::Indirect {
        signature,
        most,
        args,
        at,
        ..
    } = command
    else {
        return None;
    };
    let stride = signatures.iter().find(|s| s.id == *signature)?.stride;
    let bytes = u64::from((*most).min(1024)).saturating_mul(u64::from(stride));
    (bytes > 0).then_some((*args, *at, bytes))
}

/// The copies that put the bytes a submission's next boundary holds into the
/// memory its indirect commands read: `(buffer, at, len, from)`, where `from`
/// is the byte in the replayed `deltas.bin` buffer. The frame's own compute
/// passes write an indirect command's arguments during the submission that
/// reads them; a replay may not reproduce that write (the frame's descriptor
/// heaps may not all be replayed, and those writes go through them), so the
/// capture's own bytes — what the CPU saw at the next boundary, after the
/// writes — are put in before the submission runs. Nothing else of the next
/// boundary's state is put in early, and a range the submission's own copies
/// of what the CPU wrote already hold is not taken from the next boundary
/// (that would be a later write, not this submission's arguments).
fn args_put_ahead(
    args: &[(u32, u64, u64)],
    next: &[(wire::Delta, u64)],
    before: &[(wire::Delta, u64)],
) -> Vec<(u32, u64, u64, u64)> {
    let covered = |res: u32, at: u64, bytes: u64| {
        before.iter().any(|(d, _)| {
            d.res == res && at < d.at + d.len && d.at < at + bytes
        })
    };
    let mut out = Vec::new();
    for &(res, at, bytes) in args {
        for (d, from) in next {
            if d.res != res {
                continue;
            }
            let lo = at.max(d.at);
            let hi = (at + bytes).min(d.at + d.len);
            if lo < hi && !covered(res, lo, hi - lo) {
                out.push((res, lo, hi - lo, from + (lo - d.at)));
            }
        }
    }
    out
}

/// The slot a heap held at `i` at the frame's start, from the recorded runs
/// (a run is `(first, count, slot)`: every slot of it holds `slot`).
fn slot_at(runs: &HashMap<u32, Vec<(u32, u32, wire::Slot)>>, heap: u32, i: u32) -> wire::Slot {
    let Some(runs) = runs.get(&heap) else {
        return wire::Slot::EMPTY;
    };
    let k = runs.partition_point(|run| run.0 <= i);
    match k.checked_sub(1).and_then(|k| runs.get(k)) {
        Some((first, n, s)) if i - first < *n => *s,
        _ => wire::Slot::EMPTY,
    }
}

/// What each submission writes into the heaps, against what the frame's heaps
/// held before it: the writes that change a slot (in order), and the value
/// each changed slot had at the frame's start. A replay applies a submission's
/// writes before it runs, with the card waited for in between, so one copy of
/// each heap is enough: no version of a heap is a whole heap copy again.
fn heap_writes(
    runs: &HashMap<u32, Vec<(u32, u32, wire::Slot)>>,
    submits: &[Vec<(u32, u32, wire::Slot)>],
) -> (
    HashMap<(u32, u32), wire::Slot>,
    Vec<Vec<(u32, u32, wire::Slot)>>,
) {
    let mut now: HashMap<(u32, u32), wire::Slot> = HashMap::new();
    let mut initial: HashMap<(u32, u32), wire::Slot> = HashMap::new();
    let mut patches = Vec::with_capacity(submits.len());
    for views in submits {
        let mut list = Vec::new();
        for (heap, i, s) in views {
            if now.get(&(*heap, *i)) == Some(s) {
                continue;
            }
            initial
                .entry((*heap, *i))
                .or_insert_with(|| slot_at(runs, *heap, *i));
            now.insert((*heap, *i), *s);
            list.push((*heap, *i, *s));
        }
        patches.push(list);
    }
    (initial, patches)
}

/// Whether a root view of the buffer `key` (resource and offset) is an
/// unordered-access one: its memory has to be in the card's, which shaders
/// may write (upload memory they may not). Otherwise the PC's memory does,
/// as the capture recorded it.
fn key_is_uav(commands: &[Vec<Cmd>], key: (u32, u64)) -> bool {
    commands.iter().flatten().any(|c| {
        matches!(
            c,
            Cmd::RootView {
                kind: slot::UAV,
                va: Va::At { res, offset },
                ..
            } if (*res, *offset) == key
        )
    })
}

/// The address in the replay of `address`, if it lies in recorded memory of
/// `span` bytes taken at `va` and put at `gpu`.
fn offset_in(va: u64, gpu: u64, span: u64, address: u64) -> Option<u64> {
    address
        .checked_sub(va)
        .filter(|&at| at < span)
        .map(|at| gpu + at)
}

/// Whether `VICTORY_REPLAY_WARP` asks for the software adapter (`1`: yes; off
/// otherwise). WARP is the CPU's D3D12: a frame that removed the card cannot
/// take the display with it.
fn warp_from(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

fn make_device(frame: &Frame, debug: bool, breadcrumbs: bool) -> Result<(ID3D12Device, Option<ID3D12InfoQueue>)> {
    // SAFETY: plain creation and queries.
    unsafe {
        if debug {
            let mut layer: Option<ID3D12Debug> = None;
            match D3D12GetDebugInterface(&mut layer) {
                Ok(()) => layer.iter().for_each(|l| {
                    l.EnableDebugLayer();
                    // Every shader access checked on the card: very slow.
                    if std::env::var_os("VICTORY_REPLAY_GBV").is_some()
                        && let Ok(l) = l.cast::<ID3D12Debug1>()
                    {
                        l.SetEnableGPUBasedValidation(true);
                    }
                }),
                Err(e) => tracing::warn!("no debug layer: {e}"),
            }
        }
        if breadcrumbs {
            let mut dred: Option<ID3D12DeviceRemovedExtendedDataSettings> = None;
            D3D12GetDebugInterface(&mut dred)?;
            if let Some(dred) = dred {
                dred.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                dred.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
            }
        }
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        // `VICTORY_REPLAY_WARP=1`: WARP, D3D12 made in software on the CPU. A
        // frame of the saved capture removed the card (a root view of memory
        // the capture has no buffer for, `root_address`), and with it the
        // display: a software device cannot take the display with it. WARP may
        // not have the capture's mesh shaders: `make_pipelines` refuses those
        // and says so.
        let warp = warp_from(std::env::var_os("VICTORY_REPLAY_WARP").as_deref());
        let mut adapter = None;
        let mut chosen = "the default adapter";
        if warp {
            match factory.EnumWarpAdapter::<IDXGIAdapter1>() {
                Ok(a) => {
                    adapter = Some(a);
                    chosen = "WARP (VICTORY_REPLAY_WARP=1)";
                }
                Err(e) => tracing::warn!("no WARP adapter: {e}; the recorded adapter is used"),
            }
        }
        if adapter.is_none() {
            for i in 0.. {
                let Ok(a) = factory.EnumAdapters1(i) else {
                    break;
                };
                let d = a.GetDesc1()?;
                if (d.VendorId, d.DeviceId) == (frame.vendor, frame.device) {
                    adapter = Some(a);
                    chosen = "the recorded adapter";
                    break;
                }
            }
        }
        if !warp && adapter.is_none() {
            tracing::warn!(
                "the adapter recorded on ({}) is not here: the default one is used",
                frame.adapter
            );
        }
        let mut device: Option<ID3D12Device> = None;
        match &adapter {
            Some(a) => D3D12CreateDevice(a, D3D_FEATURE_LEVEL_12_0, &mut device)?,
            None => D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)?,
        }
        let device = device.context("no device")?;
        let (name, vendor, number) = gpu::adapter(&device);
        tracing::info!(adapter = %name, vendor, device = number, chosen, "replay: the device made");
        let info = device.cast::<ID3D12InfoQueue>().ok();
        Ok((device, info))
    }
}

/// The debug layer's errors: how many of each kind, and its first text.
fn debug_messages(q: &ID3D12InfoQueue) -> Vec<String> {
    let mut seen: BTreeMap<i32, (u32, String)> = BTreeMap::new();
    // SAFETY: messages read into buffers of the size asked for.
    unsafe {
        for i in 0..q.GetNumStoredMessages() {
            let mut size = 0;
            if q.GetMessage(i, None, &mut size).is_err() {
                continue;
            }
            let mut buffer = vec![0u64; size.div_ceil(8)];
            let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
            if q.GetMessage(i, Some(message), &mut size).is_err() {
                continue;
            }
            let m = &*message;
            if m.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 {
                let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength);
                let text = || {
                    String::from_utf8_lossy(text)
                        .trim_end_matches('\0')
                        .to_owned()
                };
                seen.entry(m.ID.0).or_insert_with(|| (0, text())).0 += 1;
            }
        }
        q.ClearStoredMessages();
    }
    seen.into_iter()
        .map(|(id, (n, text))| format!("debug layer: {n} errors {id}, first: {text}"))
        .collect()
}

/// `value` for a view of memory at `at`; 0 for one of no memory (an empty view).
fn empty_unless(at: u64, value: u32) -> u32 {
    if at == 0 { 0 } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_of_no_memory_is_empty() {
        assert_eq!(empty_unless(0, 4080), 0);
        assert_eq!(empty_unless(0x1_0000, 4080), 4080);
    }

    #[test]
    fn programs_are_named() {
        let names = read_names("0873f80dd84a3c5c compute CS_RaytraceShadows_Mixed traces\nab mesh MS_Ped\n\nbad\n");
        assert_eq!(names["0873f80dd84a3c5c"], "CS_RaytraceShadows_Mixed (traces)");
        assert_eq!(names["ab"], "MS_Ped");
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn memory_is_made_resident() {
        // As the host layer makes its targets (renderer, wait for residency).
        let host = D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT.0;
        assert_eq!(heap_flags(host), D3D12_HEAP_FLAG_NONE);
        let kept = D3D12_HEAP_FLAG_DENY_BUFFERS.0 | D3D12_HEAP_FLAG_ALLOW_SHADER_ATOMICS.0;
        assert_eq!(heap_flags(kept | host | D3D12_HEAP_FLAG_SHARED.0).0, kept);
    }

    #[test]
    fn captures_are_found() {
        let dir = tempfile::tempdir().unwrap();
        assert!(find(dir.path()).is_err());
        for n in [1, 2, 10, 11] {
            std::fs::create_dir(dir.path().join(format!("capture-{n}"))).unwrap();
        }
        for n in [1, 2, 10] {
            std::fs::write(dir.path().join(format!("capture-{n}/frame.bin")), "").unwrap();
        }
        // The last complete one; itself when named.
        assert_eq!(find(dir.path()).unwrap(), dir.path().join("capture-10"));
        assert_eq!(
            find(&dir.path().join("capture-2")).unwrap(),
            dir.path().join("capture-2")
        );
    }

    #[test]
    fn reports() {
        assert_eq!(median(&[]), 0.0);
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        let r = Report {
            frame_ms: vec![10.0, 12.0, 11.0],
            busy_ms: vec![9.0; 3],
            delta_ms: vec![0.5; 3],
            submits: vec![(2, 9.0)],
            picture: Some((40.0, false)),
            ..Default::default()
        };
        let t = r.text("a frame");
        assert!(t.contains("a frame: 11.00 ms"), "{t}");
        assert!(t.contains("between submissions 1.50 ms"), "{t}");
        assert!(t.contains("PSNR 40.0 dB"), "{t}");
        let o = Options {
            skip_clamps: true,
            buffers: Buffers::Card,
            ..Default::default()
        };
        assert!(o.edited() && !o.plain().edited() && o.plain().buffers == Buffers::Card);
        // (The views the card takes, below.)
    }

    /// A resource as the replay makes it (tests): `dimension` 1 buffer,
    /// 3 Texture2D, 4 Texture3D; `format` 0 for a buffer made without one.
    fn resource(
        dimension: i32,
        format: i32,
        mips: u16,
        depth: u16,
        samples: u32,
        flags: i32,
    ) -> wire::Resource {
        wire::Resource {
            id: 278,
            place: wire::Place::BackBuffer {},
            desc: wire::Desc {
                dimension,
                alignment: 0,
                width: 64,
                height: 64,
                depth,
                mips,
                format,
                samples: [samples, 0],
                layout: 0,
                flags,
            },
            made_in: 0,
            clear: None,
            state: Vec::new(),
            idle: false,
            late: false,
            name: "resource".to_owned(),
        }
    }

    /// A slot holding a described view (tests): `fields` are the description's
    /// dwords, at their offsets in it.
    fn view(kind: u8, res: u32, fields: &[(usize, i32)]) -> Slot {
        let mut desc = [0u8; 52];
        for &(at, value) in fields {
            desc[at..at + 4].copy_from_slice(&value.to_ne_bytes());
        }
        Slot {
            kind,
            described: 1,
            pad: 0,
            res,
            counter: NONE,
            desc,
        }
    }

    /// A shader-resource view: format, view dimension, component mapping.
    fn srv(res: u32, format: i32, dimension: i32) -> Slot {
        view(slot::SRV, res, &[(0, format), (4, dimension), (8, 0x1688)])
    }

    #[test]
    fn format_families_and_depth_pairs_are_what_a_view_may_name() {
        assert!(format_fits(42, 42), "the same typed format");
        assert!(format_fits(28, 27), "R8G8B8A8_UNORM of R8G8B8A8_TYPELESS");
        assert!(format_fits(41, 39), "R32_FLOAT of R32_TYPELESS");
        assert!(format_fits(41, 40), "R32_FLOAT of D32_FLOAT");
        assert!(format_fits(46, 45), "R24_UNORM_X8_TYPELESS of D24_UNORM_S8_UINT");
        assert!(!format_fits(67, 42), "R9G9B9E5 of R32_UINT");
        assert!(!format_fits(42, 28), "R32_UINT of R8G8B8A8_UNORM");
        assert!(!format_fits(39, 39), "a typeless view");
        assert!(!format_fits(0, 0), "no format");
        assert!(!format_fits(200, 200), "a format that is not one");
    }

    #[test]
    fn a_view_of_another_format_than_its_resource_is_not_one_the_card_takes() {
        // The saved 6 GB capture (2026-12-08): heap 172 slot 64, an SRV whose
        // bytes name R9G9B9E5_SHAREDEXP (67) TEXTURE2D over resource 278, a
        // texture of R32_UINT: `CreateShaderResourceView` is an invalid call
        // there and removed the device. (The recorder's slot bytes were of
        // another view than the resource the slot names.)
        let s = srv(278, 67, 4);
        assert!(!view_takes(&s, &resource(3, 42, 1, 1, 1, 0), 0));
        // The same view over a texture of that format, and a typeless one,
        // are views the card takes.
        assert!(view_takes(&s, &resource(3, 67, 1, 1, 1, 0), 0));
        let r32 = srv(278, 41, 4);
        assert!(view_takes(&r32, &resource(3, 39, 1, 1, 1, 0), 0), "R32_TYPELESS");
        // A texture view of a buffer, and a buffer view of a texture.
        assert!(!view_takes(&srv(278, 42, 4), &resource(1, 42, 1, 1, 1, 0), 0));
        assert!(!view_takes(&srv(278, 42, 1), &resource(3, 42, 1, 1, 1, 0), 0));
    }

    #[test]
    fn buffer_views_follow_the_buffers_format() {
        // A structured view (no format) needs a buffer made without one.
        let structured = srv(5, 0, 1);
        assert!(view_takes(&structured, &resource(1, 0, 1, 1, 1, 0), 0));
        assert!(!view_takes(&structured, &resource(1, 42, 1, 1, 1, 0), 0));
        // A typed view of a buffer made without a format, and of one of that
        // format; not of one of another.
        let typed = srv(5, 42, 1);
        assert!(view_takes(&typed, &resource(1, 0, 1, 1, 1, 0), 0));
        assert!(view_takes(&typed, &resource(1, 42, 1, 1, 1, 0), 0));
        assert!(!view_takes(&typed, &resource(1, 28, 1, 1, 1, 0), 0));
    }

    #[test]
    fn views_of_more_mips_or_slices_than_the_resource_has_are_not_taken() {
        // The mip a texture2D view starts at, and its levels.
        let at_mip = |mip: i32, levels: i32| {
            view(
                slot::SRV,
                5,
                &[(0, 42), (4, 4), (8, 0x1688), (16, mip), (20, levels)],
            )
        };
        assert!(view_takes(&at_mip(0, 1), &resource(3, 42, 1, 1, 1, 0), 0));
        assert!(!view_takes(&at_mip(0, 4), &resource(3, 42, 1, 1, 1, 0), 0), "more levels");
        assert!(!view_takes(&at_mip(1, 1), &resource(3, 42, 1, 1, 1, 0), 0), "a mip it has not");
        assert!(view_takes(&at_mip(2, 2), &resource(3, 42, 4, 1, 1, 0), 0));
        // The slice a texture2D array view starts at, and its size.
        let array = |first: i32, size: i32| {
            view(
                slot::SRV,
                5,
                &[(0, 42), (4, 5), (8, 0x1688), (16, 0), (20, 1), (24, first), (28, size)],
            )
        };
        assert!(view_takes(&array(0, 2), &resource(3, 42, 1, 2, 1, 0), 0));
        assert!(!view_takes(&array(0, 2), &resource(3, 42, 1, 1, 1, 0), 0), "more slices");
        assert!(!view_takes(&array(1, 2), &resource(3, 42, 1, 2, 1, 0), 0), "past the last");
    }

    #[test]
    fn a_constant_buffer_view_needs_a_buffer_and_256_byte_steps() {
        // (Offset in the buffer, size): both in 256-byte steps.
        let cbv = |offset: i32, size: i32| view(slot::CBV, 5, &[(0, offset), (8, size)]);
        assert!(view_takes(&cbv(0, 256), &resource(1, 0, 1, 1, 1, 0), 0));
        assert!(!view_takes(&cbv(8, 256), &resource(1, 0, 1, 1, 1, 0), 0), "unaligned");
        assert!(!view_takes(&cbv(0, 128), &resource(1, 0, 1, 1, 1, 0), 0), "odd size");
        assert!(!view_takes(&cbv(0, 256), &resource(3, 28, 1, 1, 1, 0), 0), "a texture");
    }

    #[test]
    fn target_views_follow_the_resources_flags_and_format() {
        let allow_rt = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0 as i32;
        let allow_ds = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 as i32;
        let rtv = view(slot::RTV, 5, &[(0, 28), (4, 3)]);
        assert!(target_takes(false, &rtv, &resource(3, 28, 1, 1, 1, allow_rt)));
        assert!(!target_takes(false, &rtv, &resource(3, 28, 1, 1, 1, 0)), "no flag");
        assert!(!target_takes(false, &rtv, &resource(3, 42, 1, 1, 1, allow_rt)), "another format");
        assert!(!target_takes(true, &rtv, &resource(3, 28, 1, 1, 1, allow_ds)), "a depth view");
        let dsv = view(slot::DSV, 5, &[(0, 40), (4, 3)]);
        assert!(target_takes(true, &dsv, &resource(3, 40, 1, 1, 1, allow_ds)));
        assert!(!target_takes(true, &dsv, &resource(3, 40, 1, 1, 1, 0)), "no flag");
        assert!(!target_takes(false, &dsv, &resource(3, 40, 1, 1, 1, allow_rt)));
    }

    #[test]
    fn raw_and_structured_buffer_views_are_taken() {
        // A raw buffer view names R32_TYPELESS (39) and no stride; its buffer
        // is made without a format.
        let raw = view(
            slot::SRV,
            5,
            &[(0, 39), (4, 1), (8, 0x1688), (24, 1), (32, D3D12_BUFFER_SRV_FLAG_RAW.0 as i32)],
        );
        assert!(view_takes(&raw, &resource(1, 0, 1, 1, 1, 0), 0));
        assert!(!view_takes(&raw, &resource(1, 42, 1, 1, 1, 0), 0), "a typed buffer");
        // The same description names no resource: the host layer's own null
        // raw buffer view (R32_TYPELESS, raw), which a null view does take.
        assert!(null_desc_takes(&raw));
        // A structured view (no format) does; so does a typed one.
        let structured = srv(NONE, 0, 1);
        assert!(null_desc_takes(&structured));
        assert!(null_desc_takes(&srv(NONE, 41, 4)));
        assert!(!null_desc_takes(&srv(NONE, 39, 4)), "a typeless format");
        assert!(
            !null_desc_takes(&view(slot::UAV, NONE, &[(0, 42), (4, 9)])),
            "a dimension no UAV has"
        );
        assert!(null_desc_takes(&view(slot::UAV, NONE, &[(0, 42), (4, 1)])));
    }

    #[test]
    fn a_root_view_of_unknown_memory_names_the_zeros_buffer() {
        // Where the capture's buffer is: its address.
        assert_eq!(root_address(0x1_0000, Some(0x2_0000)), 0x1_0000);
        // Memory the capture has no buffer for: ours, not address 0 (which
        // the card reads and stops on).
        assert_eq!(root_address(0, Some(0x2_0000)), 0x2_0000);
        // Before the buffer is made (the tests of the plain case): 0.
        assert_eq!(root_address(0, None), 0);
    }

    #[test]
    fn a_root_view_reads_the_recorded_memory_of_its_buffer() {
        let mut root = HashMap::new();
        root.insert(
            (241u32, 0u64),
            RootBytes {
                gpu: 0x9000,
                zeros: false,
            },
        );
        root.insert(
            (54840u32, 0u64),
            RootBytes {
                gpu: 0,
                zeros: true,
            },
        );
        // The bytes the capture took behind the buffer: where the replay put
        // them.
        assert_eq!(root_memory_at(&root, 241, 0), Some(0x9000));
        // The capture could not take that memory: zeros, never the buffer.
        assert_eq!(root_memory_at(&root, 54840, 0), Some(0));
        // Nothing recorded for it (a capture before the root-keyed memory):
        // the recorded buffer is bound, as before.
        assert_eq!(root_memory_at(&root, 999, 0), None);
        assert_eq!(
            root_memory_at(&HashMap::new(), 241, 0),
            None,
            "an old capture has no views.bin"
        );
    }

    #[test]
    fn a_memory_setting_is_named() {
        assert_eq!(memory_from(None), Memory::Captured);
        assert_eq!(memory_from(Some(" captured ")), Memory::Captured);
        assert_eq!(memory_from(Some("zeros")), Memory::Zeros);
        assert_eq!(memory_from(Some("off")), Memory::Off);
        assert_eq!(memory_from(Some("0")), Memory::Off);
        assert_eq!(memory_from(Some("no-address")), Memory::NoAddress);
    }

    #[test]
    fn an_unordered_access_root_view_needs_the_card() {
        let view = |graphics, kind, res, offset| Cmd::RootView {
            graphics,
            kind,
            param: 0,
            va: Va::At { res, offset },
        };
        // The frame's commands, list by list.
        let mut commands = vec![vec![
            view(false, slot::SRV, 241, 0),
            view(true, slot::SRV, 241, 0),
        ]];
        // A shader resource view reads: the PC's memory does.
        assert!(!key_is_uav(&commands, (241, 0)));
        // An unordered-access one is written: only the card's memory may be.
        commands[0].push(view(false, slot::UAV, 241, 0));
        assert!(key_is_uav(&commands, (241, 0)));
        // Another offset of the same buffer is not this root view's memory.
        assert!(!key_is_uav(&commands, (241, 8)));
        assert!(!key_is_uav(&commands, (54719, 0)));
    }

    #[test]
    fn an_indirect_command_says_what_it_reads() {
        let sig = wire::Signature {
            id: 54707,
            stride: 12,
            args: vec![[2, 0, 0, 0]],
            root: 0,
        };
        let c = Cmd::Indirect {
            signature: 54707,
            most: 1,
            args: 239,
            at: 0x2a40480,
            count: 0,
            count_at: 0,
        };
        assert_eq!(
            indirect_arguments(std::slice::from_ref(&sig), &c),
            Some((239, 0x2a40480, 12))
        );
        // An unknown signature says nothing.
        assert_eq!(indirect_arguments(&[], &c), None);
        // Not an indirect command at all.
        assert_eq!(
            indirect_arguments(&[sig], &Cmd::Dispatch { groups: [1, 1, 1] }),
            None
        );
    }

    #[test]
    fn the_arguments_of_a_submission_come_from_its_next_boundary() {
        let d = |res, at, len| wire::Delta {
            res,
            at,
            len,
            file: 0,
        };
        let args = [(239u32, 0x2a40480u64, 12u64)];
        // What the frame's own compute wrote during the submission is what
        // the CPU saw at the next boundary: from its copy.
        let next = [(d(239, 0x2a40000, 0x1000), 0x9000u64)];
        assert_eq!(
            args_put_ahead(&args, &next, &[]),
            vec![(239, 0x2a40480, 12, 0x9000 + 0x480)]
        );
        // A range this submission's own copies of what the CPU wrote already
        // hold is not taken from the next boundary (a later write).
        let before = [(d(239, 0x2a40400, 0x200), 0u64)];
        assert!(args_put_ahead(&args, &next, &before).is_empty());
        // Another buffer is nothing to it.
        assert!(args_put_ahead(&args, &[(d(241, 0, 0x1000), 0u64)], &[]).is_empty());
    }

    #[test]
    fn the_heap_patch_setting_is_named() {
        assert!(heap_patch_from(None), "patched unless told otherwise");
        assert!(!heap_patch_from(Some("0")));
        assert!(!heap_patch_from(Some(" off ")));
        assert!(!heap_patch_from(Some("no")));
        assert!(heap_patch_from(Some("1")));
        assert!(heap_patch_from(Some("on")));
    }

    #[test]
    fn the_writes_of_a_submission_are_patched_in_before_it() {
        let a = view(slot::SRV, 11, &[]);
        let b = view(slot::SRV, 12, &[]);
        let c = view(slot::SRV, 13, &[]);
        let d = view(slot::UAV, 14, &[]);
        let mut runs: HashMap<u32, Vec<(u32, u32, Slot)>> = HashMap::new();
        runs.insert(7, vec![(0, 4, Slot::EMPTY)]);
        let submits = vec![
            vec![(7, 1, a), (7, 2, b)],
            Vec::new(),
            vec![(7, 1, c), (7, 5, d)],
        ];
        let (initial, patches) = heap_writes(&runs, &submits);
        // The slots started as their runs say (a slot of no run: empty).
        assert_eq!(initial.get(&(7, 1)), Some(&Slot::EMPTY));
        assert_eq!(initial.get(&(7, 5)), Some(&Slot::EMPTY));
        // A submission's writes come before it, and nowhere else.
        assert_eq!(patches[0], vec![(7, 1, a), (7, 2, b)]);
        assert!(patches[1].is_empty());
        assert_eq!(patches[2], vec![(7, 1, c), (7, 5, d)]);
        // Applying them in order: each submission sees the ones before it,
        // and no later submission's writes.
        let mut now = initial.clone();
        let apply = |now: &mut HashMap<(u32, u32), Slot>, list: &[(u32, u32, Slot)]| {
            for (h, i, s) in list {
                now.insert((*h, *i), *s);
            }
        };
        apply(&mut now, &patches[0]);
        assert_eq!(now[&(7, 1)], a);
        apply(&mut now, &patches[1]);
        assert_eq!(now[&(7, 1)], a, "nothing changed between the two");
        apply(&mut now, &patches[2]);
        assert_eq!(now[&(7, 1)], c, "a later write replaces it");
        assert_eq!(now[&(7, 5)], d);
        // Patch-vs-version equivalence: what a copy of the heap per version
        // would hold after each submission is what the patches in order give.
        let mut state = initial.clone();
        let mut after_each: Vec<HashMap<(u32, u32), Slot>> = Vec::new();
        for list in &patches {
            for (h, i, s) in list {
                state.insert((*h, *i), *s);
            }
            after_each.push(state.clone());
        }
        let mut patched = initial.clone();
        for (sub, list) in patches.iter().enumerate() {
            for (h, i, s) in list {
                patched.insert((*h, *i), *s);
            }
            assert_eq!(patched, after_each[sub], "after submission {sub}");
        }
        // A write that does not change the slot is not a patch.
        let same = vec![(7, 1, c), (7, 2, b)];
        let (initial2, patches2) = heap_writes(
            &runs,
            &submits[..1]
                .iter()
                .cloned()
                .chain([same])
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            patches2[1],
            vec![(7, 1, c)],
            "the same value again is no write"
        );
        assert_eq!(initial2.len(), 2);
    }

    #[test]
    fn a_queue_kind_is_mapped() {
        assert_eq!(queue_list_type(0), Some(D3D12_COMMAND_LIST_TYPE_DIRECT));
        assert_eq!(queue_list_type(1), Some(D3D12_COMMAND_LIST_TYPE_COMPUTE));
        assert_eq!(queue_list_type(2), Some(D3D12_COMMAND_LIST_TYPE_COPY));
        assert_eq!(queue_list_type(3), None, "a bundle queue does not exist");
        assert_eq!(queue_list_type(9), None);
    }

    #[test]
    fn the_queue_setting_is_named() {
        assert!(queues_from(None), "the other queues are replayed unless told");
        assert!(!queues_from(Some("0")));
        assert!(!queues_from(Some(" off ")));
        assert!(!queues_from(Some("no")));
        assert!(queues_from(Some("1")));
    }

    #[test]
    fn the_work_of_other_queues_is_ordered_around_the_drawing_ones() {
        let events = vec![
            wire::Event::Draw { submit: 0 },
            wire::Event::Other {
                queue: 1,
                frame: 0,
                lists: vec![5, 6],
            },
            wire::Event::Draw { submit: 1 },
            wire::Event::Other {
                queue: 1,
                frame: 0,
                lists: vec![7],
            },
            wire::Event::Other {
                queue: 1,
                frame: 0,
                lists: vec![8],
            },
        ];
        assert_eq!(
            events_by_step(&events, 2),
            vec![(1, vec![5, 6], 1), (2, vec![7], 1), (2, vec![8], 1)]
        );
        let none = vec![wire::Event::Draw { submit: 0 }];
        assert!(events_by_step(&none, 1).is_empty());
    }

    #[test]
    fn a_recorded_view_the_card_refuses_is_not_made_as_recorded() {
        // The recorded bytes of a slot can be of another view than the
        // resource they name (seen: R9G9B9E5 over an R32_UINT texture), so a
        // view of the resource with the recorded format is not made: the run
        // that did fed the shader data of a format it does not hold (PSNR
        // 12.6 -> 1.7 dB). Only views the card takes are made.
        let far = srv(278, 67, 4);
        assert!(!view_takes(&far, &resource(3, 42, 1, 1, 1, 0), 0));
        // The same format as the resource, and a typeless one of its family,
        // are views it takes: those are not refused and stay as recorded.
        assert!(view_takes(&srv(278, 42, 4), &resource(3, 42, 1, 1, 1, 0), 0));
        assert!(view_takes(&srv(278, 41, 4), &resource(3, 39, 1, 1, 1, 0), 0));
    }

    #[test]
    fn recorded_memory_is_read_at_its_offset() {
        // The bytes were taken at 0x1000 and lie at 0x9000 of the replay.
        assert_eq!(offset_in(0x1000, 0x9000, 0x100, 0x1000), Some(0x9000), "its first byte");
        assert_eq!(offset_in(0x1000, 0x9000, 0x100, 0x1040), Some(0x9040));
        assert_eq!(offset_in(0x1000, 0x9000, 0x100, 0x10ff), Some(0x90ff), "its last byte");
        assert_eq!(offset_in(0x1000, 0x9000, 0x100, 0x1100), None, "past their end");
        assert_eq!(offset_in(0x1000, 0x9000, 0x100, 0xfff), None, "before them");
        // A capture of an older build has none: the zeros buffer, as before.
        let none: &[RecordedMemory] = &[];
        assert_eq!(recorded_address(none, 0x1000), None);
        assert_eq!(root_address(0, Some(0x2_0000)), 0x2_0000);
    }

    #[test]
    fn warp_is_asked_for_one() {
        assert!(!warp_from(None));
        assert!(!warp_from(Some(OsStr::new(""))));
        assert!(!warp_from(Some(OsStr::new("0"))));
        assert!(!warp_from(Some(OsStr::new("true"))));
        assert!(warp_from(Some(OsStr::new("1"))));
    }
}
