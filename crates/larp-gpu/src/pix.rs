//! Xbox PIX event/marker decoder and host PIX capture integration.
//!
//! When PIX capture libraries are attached on the host (`LARP_PIX=1`, or
//! launched under PIX with `WinPixGpuCapturer.dll` /
//! `WinPixTimingCapturer.dll` loaded), or when `LARP_PIX_MARKERS` opts in,
//! D3D12.X `SetMarker` / `BeginEvent` / `EndEvent` / `InsertGpuMarker`
//! payloads are decoded from GDK wire formats (`pixeventscommon.h` and
//! `pix3_xbox.h`) into UTF-16LE strings and forwarded to host D3D12 (and/or
//! logged under `tracing`). When disabled, [`enabled`] is a single atomic load.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Once, OnceLock};

use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

/// D3D12 / PIX metadata versions (`pix3_xbox.h` and `pix_win.h`).
pub(crate) const METADATA_UNICODE: u32 = 0; // PIX_EVENT_UNICODE_VERSION / D3D12_EVENT_METADATA
pub(crate) const METADATA_ANSI: u32 = 1; // PIX_EVENT_ANSI_VERSION
pub(crate) const METADATA_PIX3BLOB: u32 = 2; // WINPIX_EVENT_PIX3BLOB_VERSION
pub(crate) const METADATA_PIX3BLOB_V2: u32 = 6_345_127; // WINPIX_EVENT_PIX3BLOB_V2

/// `PIXEventType` wire opcodes (`pixeventscommon.h`).
pub(crate) const EVENT_END: u8 = 0x00;
pub(crate) const EVENT_BEGIN: u8 = 0x01;
pub(crate) const EVENT_MARKER: u8 = 0x02;

/// `PIXEncodeEventInfo` bitfields (`pixeventscommon.h`).
const EVENT_SIZE_MASK: u64 = 0x7F; // bits 00..06 (size in QWORDs)
const EVENT_TYPE_SHIFT: u32 = 7;
const EVENT_TYPE_MASK: u64 = 0x1F; // bits 07..11
const EVENT_META_SHIFT: u32 = 12;
const EVENT_META_MASK: u64 = 0xFF; // bits 12..19
const EVENT_TIMESTAMP_SHIFT: u32 = 20;
const EVENT_TIMESTAMP_MASK: u64 = 0x0000_0FFF_FFFF_FFFF; // bits 20..63

/// `PIX_EVENT_METADATA_*` flags (`pixeventscommon.h`).
const META_ON_CONTEXT: u8 = 0x01;
const META_STRING_IS_ANSI: u8 = 0x02;
const META_HAS_COLOR: u8 = 0xF0;

/// `PIXEncodeStringInfo` bitfields (`pixeventscommon.h`).
const STRING_ALIGNMENT_SHIFT: u32 = 60;
const STRING_ALIGNMENT_MASK: u64 = 0x0F; // bits 60..63
const STRING_CHUNK_SIZE_SHIFT: u32 = 55;
const STRING_CHUNK_SIZE_MASK: u64 = 0x1F; // bits 55..59
const STRING_IS_ANSI_BIT: u64 = 1 << 54; // bit 54
const STRING_IS_SHORTCUT_BIT: u64 = 1 << 53; // bit 53

/// Upper bounds for fuzz-safe decoding and formatting.
pub(crate) const MAX_WIRE_BYTES: usize = 16 * 1024;
const MAX_OUTPUT_CHARS: usize = 1024;
const MAX_SPECIFIERS: usize = 64;
const MAX_WIDTH_PREC: usize = 256;
const MAX_POSITIONAL_ARGS: usize = 64;

/// Whether the GPU capture library is in this process. The host then takes
/// only compiled pipelines that were made with it there, and without it
/// only those made without (`crate::pipeline`, the blobs' folder).
static CAPTURING: AtomicBool = AtomicBool::new(false);

/// Whether any PIX capture runtime (`WinPixGpuCapturer` or `WinPixTimingCapturer`)
/// is attached in this process.
static ATTACHED: AtomicBool = AtomicBool::new(false);

/// Fast-path state flags: uninitialized (`0x80`), or bitmask of `FLAG_*`.
const FLAG_FORWARD: u8 = 1 << 0;
const FLAG_LOG: u8 = 1 << 1;
const FLAG_DISABLED: u8 = 1 << 2;
const FLAG_UNINIT: u8 = 1 << 7;
static FLAGS: AtomicU8 = AtomicU8::new(FLAG_UNINIT);
static ENV_MODE: OnceLock<EnvMode> = OnceLock::new();
static LOGGED_STATE: Once = Once::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnvMode {
    Default,
    Disabled,
    Forward,
    LogOnly,
    ForwardAndLog,
}

fn parse_env(value: Option<&OsStr>) -> EnvMode {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return EnvMode::Default;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return EnvMode::Default;
    }
    let mut forward = false;
    let mut log = false;
    let mut disabled = false;
    for token in trimmed
        .split([',', ';', '|', ' ', '\t'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if token.eq_ignore_ascii_case("0")
            || token.eq_ignore_ascii_case("off")
            || token.eq_ignore_ascii_case("false")
            || token.eq_ignore_ascii_case("no")
        {
            disabled = true;
        } else if token.eq_ignore_ascii_case("1")
            || token.eq_ignore_ascii_case("on")
            || token.eq_ignore_ascii_case("true")
            || token.eq_ignore_ascii_case("yes")
        {
            forward = true;
        } else if token.eq_ignore_ascii_case("log")
            || token.eq_ignore_ascii_case("trace")
        {
            log = true;
        } else if token.eq_ignore_ascii_case("all")
            || token.eq_ignore_ascii_case("both")
        {
            forward = true;
            log = true;
        }
    }
    if disabled && !forward && !log {
        EnvMode::Disabled
    } else if forward && log {
        EnvMode::ForwardAndLog
    } else if forward {
        EnvMode::Forward
    } else if log {
        EnvMode::LogOnly
    } else {
        EnvMode::Default
    }
}

fn env_mode() -> EnvMode {
    *ENV_MODE.get_or_init(|| {
        let mode = parse_env(std::env::var_os("LARP_PIX_MARKERS").as_deref());
        LOGGED_STATE.call_once(|| match mode {
            EnvMode::Default => {}
            EnvMode::Disabled => {
                tracing::info!("pix markers: disabled (LARP_PIX_MARKERS=0)");
            }
            EnvMode::Forward => {
                tracing::info!("pix markers: forwarding enabled (LARP_PIX_MARKERS=1)");
            }
            EnvMode::LogOnly => {
                tracing::info!("pix markers: tracing log enabled (LARP_PIX_MARKERS=log)");
            }
            EnvMode::ForwardAndLog => {
                tracing::info!("pix markers: forwarding and tracing log enabled (LARP_PIX_MARKERS)");
            }
        });
        mode
    })
}

fn compute_flags(mode: EnvMode, attached: bool) -> u8 {
    match mode {
        EnvMode::Disabled => FLAG_DISABLED,
        EnvMode::Default => {
            if attached {
                FLAG_FORWARD
            } else {
                0
            }
        }
        EnvMode::Forward => FLAG_FORWARD,
        EnvMode::LogOnly => FLAG_LOG,
        EnvMode::ForwardAndLog => FLAG_FORWARD | FLAG_LOG,
    }
}

fn refresh_flags() -> u8 {
    let attached = CAPTURING.load(Ordering::Relaxed) || ATTACHED.load(Ordering::Relaxed);
    let flags = compute_flags(env_mode(), attached);
    FLAGS.store(flags, Ordering::Relaxed);
    flags
}

/// Hard cap on tracked per-host-queue PIX `BeginEvent` depth so unbalanced
/// title markers cannot grow the tracking stack without bound.
pub(crate) const MAX_QUEUE_EVENT_DEPTH: usize = 1024;

/// Hard cap on distinct queue owners tracked simultaneously in a host queue's
/// rejected-`BeginEvent` overflow table.
pub(crate) const MAX_QUEUE_OVERFLOW_OWNERS: usize = MAX_QUEUE_EVENT_DEPTH;

/// Outcome of [`QueueEventStack::begin`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BeginOutcome {
    /// Emitted onto the host queue and pushed onto the tracked scope stack.
    Pushed,
    /// Not emitted onto the host queue because [`MAX_QUEUE_EVENT_DEPTH`] was
    /// reached (or `owner` already has an open overflow scope); counted in
    /// per-owner overflow so the matching `EndEvent` is absorbed cleanly.
    Overflowed,
    /// Neither emitted nor counted because [`MAX_QUEUE_OVERFLOW_OWNERS`]
    /// distinct owners are already overflowing on this host queue.
    Dropped,
}

impl BeginOutcome {
    /// Whether [`QueueEventStack`] now holds tracked scope or overflow state
    /// for this owner that `EndEvent` / `drop_owner` must inspect.
    #[inline]
    pub(crate) fn is_tracked(self) -> bool {
        !matches!(self, Self::Dropped)
    }
}

/// Per-host-queue stack of open PIX `BeginEvent` scopes tagged with their
/// originating title queue owner ID.
///
/// Multiple title queues of the same kind share one host `ID3D12CommandQueue`,
/// so closing an outer owner's scope or dropping a queue unwinds inner scopes
/// on the host queue and re-opens the remaining owners in order.
#[derive(Default)]
pub(crate) struct QueueEventStack {
    entries: Vec<(u64, String)>,
    /// Per-owner count of `BeginEvent` calls rejected once
    /// [`MAX_QUEUE_EVENT_DEPTH`] was reached (or nested inside an already
    /// overflowed scope for that owner). Consumed before [`Self::entries`] on
    /// `EndEvent` and cleared on [`Self::drop_owner`].
    overflow: Vec<(u64, u32)>,
}

impl QueueEventStack {
    /// Opens a scope on behalf of `owner` when depth is below
    /// [`MAX_QUEUE_EVENT_DEPTH`] and `owner` has no open overflow scopes;
    /// otherwise records a bounded per-owner overflow count without emitting to
    /// the host queue.
    pub(crate) fn begin(
        &mut self,
        owner: u64,
        name: &str,
        mut emit_begin: impl FnMut(&str),
    ) -> BeginOutcome {
        if let Some((_, count)) = self.overflow.iter_mut().find(|(id, _)| *id == owner) {
            *count = count.saturating_add(1);
            return BeginOutcome::Overflowed;
        }
        if self.entries.len() >= MAX_QUEUE_EVENT_DEPTH {
            if self.overflow.len() < MAX_QUEUE_OVERFLOW_OWNERS {
                self.overflow.push((owner, 1));
                return BeginOutcome::Overflowed;
            }
            return BeginOutcome::Dropped;
        }
        emit_begin(name);
        self.entries.push((owner, name.to_owned()));
        BeginOutcome::Pushed
    }

    /// Closes the most recent open scope owned by `owner` — consuming a
    /// pending overflow count for `owner` first without emitting a host
    /// `EndEvent`, or otherwise unwinding and re-opening any interleaved scopes
    /// from other queues above `owner`'s newest tracked scope.
    pub(crate) fn end(
        &mut self,
        owner: u64,
        mut emit_begin: impl FnMut(&str),
        mut emit_end: impl FnMut(),
    ) -> bool {
        if let Some(pos) = self.overflow.iter().position(|(id, _)| *id == owner) {
            if self.overflow[pos].1 > 1 {
                self.overflow[pos].1 -= 1;
            } else {
                self.overflow.swap_remove(pos);
            }
            return true;
        }
        let Some(pos) = self.entries.iter().rposition(|(id, _)| *id == owner) else {
            return false;
        };
        if pos + 1 == self.entries.len() {
            emit_end();
            self.entries.pop();
            return true;
        }
        let tail_len = self.entries.len() - pos - 1;
        for _ in 0..=tail_len {
            emit_end();
        }
        let reopened: Vec<(u64, String)> = self.entries.drain(pos + 1..).collect();
        self.entries.pop();
        for (id, name) in reopened {
            emit_begin(&name);
            self.entries.push((id, name));
        }
        true
    }

    /// Clears any overflow count and closes every open tracked scope owned by
    /// `owner` (e.g. on queue drop), leaving other queues' scopes intact on the
    /// host queue.
    pub(crate) fn drop_owner(
        &mut self,
        owner: u64,
        mut emit_begin: impl FnMut(&str),
        mut emit_end: impl FnMut(),
    ) -> usize {
        if let Some(pos) = self.overflow.iter().position(|(id, _)| *id == owner) {
            self.overflow.swap_remove(pos);
        }
        let Some(first) = self.entries.iter().position(|(id, _)| *id == owner) else {
            return 0;
        };
        let unwind_len = self.entries.len() - first;
        for _ in 0..unwind_len {
            emit_end();
        }
        if self.entries[first..].iter().all(|(id, _)| *id == owner) {
            self.entries.truncate(first);
            return unwind_len;
        }
        let mut closed = 0usize;
        let drained: Vec<(u64, String)> = self.entries.drain(first..).collect();
        for (id, name) in drained {
            if id == owner {
                closed += 1;
            } else {
                emit_begin(&name);
                self.entries.push((id, name));
            }
        }
        closed
    }

    #[cfg(test)]
    pub(crate) fn depth(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn top(&self) -> Option<(u64, &str)> {
        self.entries.last().map(|(id, name)| (*id, name.as_str()))
    }

    #[cfg(test)]
    pub(crate) fn overflow_count(&self, owner: u64) -> u32 {
        self.overflow
            .iter()
            .find(|(id, _)| *id == owner)
            .map_or(0, |(_, count)| *count)
    }

    #[cfg(test)]
    pub(crate) fn overflow_owners(&self) -> usize {
        self.overflow.len()
    }
}

#[inline]
fn flags() -> u8 {
    let f = FLAGS.load(Ordering::Relaxed);
    if f & FLAG_UNINIT != 0 {
        refresh_flags()
    } else {
        f
    }
}

/// Whether PIX's GPU capture library was loaded ([`load`]).
pub(crate) fn capturing() -> bool {
    CAPTURING.load(Ordering::Relaxed)
}

/// Records that a PIX capture library is attached in the current process
/// (e.g. launched under PIX directly).
pub(crate) fn mark_attached() {
    ATTACHED.store(true, Ordering::Relaxed);
    refresh_flags();
}

/// Fast-path gate for command list / queue PIX marker interception.
///
/// Active when PIX capture is attached on host, `LARP_PIX_MARKERS` is enabled
/// (`1` / `log`), or `diagnostics` trace logging is active.
#[inline]
pub(crate) fn enabled() -> bool {
    let f = flags();
    if f & FLAG_DISABLED != 0 {
        return false;
    }
    (f & (FLAG_FORWARD | FLAG_LOG)) != 0
        || (cfg!(feature = "diagnostics") && tracing::enabled!(tracing::Level::TRACE))
}

/// Whether decoded markers should be forwarded to host D3D12 APIs.
#[inline]
pub(crate) fn forward_enabled() -> bool {
    let f = flags();
    (f & FLAG_DISABLED) == 0 && (f & FLAG_FORWARD) != 0
}

/// Logs a decoded marker when `LARP_PIX_MARKERS=log` or `diagnostics` trace logging is on.
#[inline]
pub(crate) fn log_marker(source: &str, marker: &DecodedMarker) {
    let f = flags();
    if f & FLAG_LOG != 0 {
        match marker.kind {
            EventKind::BeginEvent => {
                tracing::info!(target: "larp_gpu::pix", source, name = %marker.name, "pix: begin event");
            }
            EventKind::SetMarker => {
                tracing::info!(target: "larp_gpu::pix", source, name = %marker.name, "pix: set marker");
            }
            EventKind::EndEvent => {
                tracing::info!(target: "larp_gpu::pix", source, "pix: end event");
            }
        }
    } else if cfg!(feature = "diagnostics") {
        match marker.kind {
            EventKind::BeginEvent => {
                tracing::trace!(target: "larp_gpu::pix", source, name = %marker.name, "pix: begin event");
            }
            EventKind::SetMarker => {
                tracing::trace!(target: "larp_gpu::pix", source, name = %marker.name, "pix: set marker");
            }
            EventKind::EndEvent => {
                tracing::trace!(target: "larp_gpu::pix", source, "pix: end event");
            }
        }
    }
}

/// Logs an `InsertTimingMarker` opcode when marker logging is enabled.
#[inline]
pub(crate) fn log_timing_marker(source: &str, opcode: u8) {
    let f = flags();
    if f & FLAG_LOG != 0 {
        tracing::info!(target: "larp_gpu::pix", source, opcode, "pix: timing marker");
    } else if cfg!(feature = "diagnostics") {
        tracing::trace!(target: "larp_gpu::pix", source, opcode, "pix: timing marker");
    }
}

/// Encodes `text` as a bounded, NUL-terminated UTF-16LE slice in thread-local scratch
/// storage and passes it to `f` (zero allocations in steady state).
pub(crate) fn with_utf16_nul<R>(text: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    thread_local! {
        static SCRATCH: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
    }
    SCRATCH.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend(
            text.encode_utf16()
                .filter(|&unit| unit != 0)
                .take(MAX_OUTPUT_CHARS),
        );
        buf.push(0);
        f(&buf)
    })
}

/// The newest version folder of PIX's installation.
fn installed() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("ProgramFiles")?).join("Microsoft PIX");
    std::fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.join("WinPixGpuCapturer.dll").is_file())
        .max()
}

/// Loads the capture libraries if the switch is set; says which, or why not.
pub(crate) fn load() {
    if std::env::var_os("LARP_PIX").is_none() {
        return;
    }
    let Some(folder) = installed() else {
        tracing::warn!(
            "PIX (LARP_PIX): no WinPixGpuCapturer.dll under %ProgramFiles%\\Microsoft PIX; not loaded"
        );
        return;
    };
    for name in ["WinPixGpuCapturer.dll", "WinPixTimingCapturer.dll"] {
        let path = folder.join(name);
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: a null-terminated path.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            let error = std::io::Error::last_os_error();
            tracing::warn!(path = %path.display(), %error, "PIX (LARP_PIX): a capture library did not load");
        } else {
            if name == "WinPixGpuCapturer.dll" {
                CAPTURING.store(true, Ordering::Relaxed);
            }
            mark_attached();
            tracing::debug!(path = %path.display(), "PIX (LARP_PIX): capture library loaded; PIX can attach to the process");
        }
    }
}

/// Kind of decoded PIX marker event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventKind {
    EndEvent,
    BeginEvent,
    SetMarker,
}

/// Color encoded inside a PIX3 blob (`pixeventscommon.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkerColor {
    None,
    Indexed(u8),
    Argb(u64),
}

/// Decoded PIX event/marker payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DecodedMarker {
    pub(crate) kind: EventKind,
    pub(crate) name: String,
    pub(crate) color: MarkerColor,
    pub(crate) timestamp: u64,
}

impl DecodedMarker {
    /// Constructs an `EndEvent` marker with empty metadata.
    pub(crate) fn end_event() -> Self {
        Self {
            kind: EventKind::EndEvent,
            name: String::new(),
            color: MarkerColor::None,
            timestamp: 0,
        }
    }
}

/// Returns a bounded slice from a D3D12/PIX `(pData, Size)` payload.
///
/// # Safety
/// If `data` is non-null and `size > 0`, `data` must point to at least
/// `min(size as usize, MAX_WIRE_BYTES)` readable bytes.
pub(crate) unsafe fn wire_bytes<'a>(data: *const std::ffi::c_void, size: u32) -> &'a [u8] {
    let len = (size as usize).min(MAX_WIRE_BYTES);
    if data.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: caller guarantees `data` is readable for `len` bytes.
    unsafe { std::slice::from_raw_parts(data.cast(), len) }
}

/// Decodes a `SetMarker` or `BeginEvent` wire payload if PIX markers are [`enabled`].
///
/// # Safety
/// Caller must uphold the safety contract of [`wire_bytes`].
pub(crate) unsafe fn decode_marker_ptr(
    default_kind: EventKind,
    metadata: u32,
    data: *const std::ffi::c_void,
    size: u32,
) -> Option<DecodedMarker> {
    if !enabled() {
        return None;
    }
    // SAFETY: caller upholds `wire_bytes`.
    let bytes = unsafe { wire_bytes(data, size) };
    decode_marker(default_kind, metadata, bytes)
}

/// Decodes an Xbox `InsertGpuMarker(opcode, pData, Size)` payload if PIX markers are [`enabled`].
///
/// # Safety
/// Caller must uphold the safety contract of [`wire_bytes`].
pub(crate) unsafe fn decode_gpu_marker_ptr(
    opcode: u8,
    data: *const std::ffi::c_void,
    size: u32,
) -> Option<DecodedMarker> {
    if !enabled() {
        return None;
    }
    // SAFETY: caller upholds `wire_bytes`.
    let bytes = unsafe { wire_bytes(data, size) };
    decode_gpu_marker(opcode, bytes)
}

/// Decodes a `SetMarker` or `BeginEvent` payload (`Metadata, pData, Size`).
pub(crate) fn decode_marker(
    default_kind: EventKind,
    metadata: u32,
    data: &[u8],
) -> Option<DecodedMarker> {
    if data.is_empty() {
        return (default_kind != EventKind::SetMarker).then(|| DecodedMarker {
            kind: default_kind,
            name: String::new(),
            color: MarkerColor::None,
            timestamp: 0,
        });
    }
    match metadata {
        METADATA_PIX3BLOB | METADATA_PIX3BLOB_V2 => {
            decode_pix3_blob(data).or_else(|| {
                (default_kind == EventKind::BeginEvent).then(|| DecodedMarker {
                    kind: EventKind::BeginEvent,
                    name: String::new(),
                    color: MarkerColor::None,
                    timestamp: 0,
                })
            })
        }
        METADATA_ANSI => Some(DecodedMarker {
            kind: default_kind,
            name: decode_plain_ansi(data),
            color: MarkerColor::None,
            timestamp: 0,
        }),
        METADATA_UNICODE => {
            if looks_like_pix3_gpu_blob(data)
                && let Some(decoded) = decode_pix3_blob(data)
            {
                return Some(decoded);
            }
            Some(DecodedMarker {
                kind: default_kind,
                name: decode_plain_unicode_or_ascii(data),
                color: MarkerColor::None,
                timestamp: 0,
            })
        }
        _ => {
            if looks_like_pix3_gpu_blob(data)
                && let Some(decoded) = decode_pix3_blob(data)
            {
                return Some(decoded);
            }
            Some(DecodedMarker {
                kind: default_kind,
                name: decode_plain_unicode_or_ascii(data),
                color: MarkerColor::None,
                timestamp: 0,
            })
        }
    }
}

/// Decodes an Xbox `InsertGpuMarker(opcode, pData, Size)` payload (`pix3_xbox.h`, `pixevents.h`).
pub(crate) fn decode_gpu_marker(opcode: u8, data: &[u8]) -> Option<DecodedMarker> {
    if opcode == EVENT_END {
        return Some(
            decode_pix3_blob(data)
                .filter(|m| m.kind == EventKind::EndEvent)
                .unwrap_or(DecodedMarker {
                    kind: EventKind::EndEvent,
                    name: String::new(),
                    color: MarkerColor::None,
                    timestamp: 0,
                }),
        );
    }
    if opcode == EVENT_BEGIN || opcode == EVENT_MARKER {
        let kind = if opcode == EVENT_BEGIN {
            EventKind::BeginEvent
        } else {
            EventKind::SetMarker
        };
        if let Some(decoded) = decode_pix3_blob(data) {
            return Some(decoded);
        }
        if !data.is_empty() {
            return Some(DecodedMarker {
                kind,
                name: decode_plain_unicode_or_ascii(data),
                color: MarkerColor::None,
                timestamp: 0,
            });
        }
        return (kind == EventKind::BeginEvent).then(|| DecodedMarker {
            kind: EventKind::BeginEvent,
            name: String::new(),
            color: MarkerColor::None,
            timestamp: 0,
        });
    }
    decode_pix3_blob(data)
}

/// Heuristic to recognize a PIX3 GPU blob passed with `D3D12_EVENT_METADATA (0)`
/// (`pixeventscommon.h` `PIXBeginGPUEventOnContext` / `PIXSetGPUMarkerOnContext`),
/// without misidentifying plain UTF-16LE strings.
fn looks_like_pix3_gpu_blob(data: &[u8]) -> bool {
    if data.len() < 8 || !data.len().is_multiple_of(8) {
        return false;
    }
    let Some(header) = read_le_u64(data, 0) else {
        return false;
    };
    let event_size = (header & EVENT_SIZE_MASK) as usize;
    let event_type = ((header >> EVENT_TYPE_SHIFT) & EVENT_TYPE_MASK) as u8;
    let event_meta = ((header >> EVENT_META_SHIFT) & EVENT_META_MASK) as u8;
    let timestamp = (header >> EVENT_TIMESTAMP_SHIFT) & EVENT_TIMESTAMP_MASK;

    let qwords = data.len() / 8;
    event_size == qwords
        && event_size >= 1
        && event_type <= EVENT_MARKER
        && (event_meta & 0x0C) == 0
        && ((event_meta & META_HAS_COLOR) == META_HAS_COLOR || (event_meta & 0x80) == 0)
        && timestamp == 0
}

fn read_le_u64(data: &[u8], qword_index: usize) -> Option<u64> {
    let offset = qword_index.checked_mul(8)?;
    let bytes = data.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn decode_plain_ansi(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    let capped = &data[..end.min(MAX_OUTPUT_CHARS * 4)];
    let mut out = String::new();
    for ch in String::from_utf8_lossy(capped).chars() {
        if out.chars().count() >= MAX_OUTPUT_CHARS {
            break;
        }
        if ch != '\0' {
            out.push(ch);
        }
    }
    out
}

fn decode_plain_utf16le(data: &[u8]) -> String {
    let mut units = Vec::with_capacity((data.len() / 2).min(MAX_OUTPUT_CHARS));
    for chunk in data.chunks_exact(2) {
        let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
        if units.len() >= MAX_OUTPUT_CHARS {
            break;
        }
    }
    String::from_utf16_lossy(&units)
}

fn decode_plain_unicode_or_ascii(data: &[u8]) -> String {
    if data.len() >= 2 && data.len().is_multiple_of(2) {
        // UTF-16LE strings of ASCII text have 0x00 in odd bytes, and any
        // NUL-terminated UTF-16LE string ends with a 0x0000 code unit.
        let has_zero_high_byte = data.chunks_exact(2).any(|c| c[1] == 0);
        let looks_ascii_bytes = data
            .iter()
            .all(|&b| b == 0 || (0x20..=0x7E).contains(&b) || b == b'\t');
        if has_zero_high_byte || !looks_ascii_bytes {
            return decode_plain_utf16le(data);
        }
    }
    decode_plain_ansi(data)
}

/// Decodes a PIX3 binary event blob (`pixeventscommon.h`).
pub(crate) fn decode_pix3_blob(data: &[u8]) -> Option<DecodedMarker> {
    let header = read_le_u64(data, 0)?;
    let event_size = (header & EVENT_SIZE_MASK) as usize;
    let raw_type = ((header >> EVENT_TYPE_SHIFT) & EVENT_TYPE_MASK) as u8;
    let event_meta = ((header >> EVENT_META_SHIFT) & EVENT_META_MASK) as u8;
    let timestamp = (header >> EVENT_TIMESTAMP_SHIFT) & EVENT_TIMESTAMP_MASK;

    let kind = match raw_type {
        EVENT_END => EventKind::EndEvent,
        EVENT_BEGIN => EventKind::BeginEvent,
        EVENT_MARKER => EventKind::SetMarker,
        _ => return None,
    };

    if event_size == 0 {
        return None;
    }

    if kind == EventKind::EndEvent {
        return Some(DecodedMarker {
            kind,
            name: String::new(),
            color: MarkerColor::None,
            timestamp,
        });
    }

    let max_bytes = event_size.saturating_mul(8).min(data.len());
    let qword_limit = max_bytes / 8;
    if qword_limit == 0 {
        return None;
    }

    let mut cursor = 1usize;
    let color = if (event_meta & META_HAS_COLOR) == META_HAS_COLOR {
        if cursor >= qword_limit {
            return None;
        }
        let argb = read_le_u64(data, cursor)?;
        cursor += 1;
        MarkerColor::Argb(argb)
    } else {
        let index = (event_meta >> 4) & 0x07;
        if index == 0 {
            MarkerColor::None
        } else {
            MarkerColor::Indexed(index)
        }
    };

    // Note: on Xbox (`PIX_XBOX` defined in `pixevents.h`), `PIX_EVENT_METADATA_ON_CONTEXT`
    // is set in `event_meta` while `PIXCopyStringArgumentsWithContext` skips the context pointer.
    let _on_context = (event_meta & META_ON_CONTEXT) != 0;
    let fmt_is_ansi = (event_meta & META_STRING_IS_ANSI) != 0;

    if cursor.saturating_mul(8) >= max_bytes {
        return None;
    }

    let fmt = read_blob_string(
        data,
        &mut cursor,
        qword_limit,
        max_bytes,
        fmt_is_ansi,
        0,
        8,
    );
    let name = format_pix_string(&fmt, data, cursor, qword_limit, max_bytes);

    Some(DecodedMarker {
        kind,
        name,
        color,
        timestamp,
    })
}

/// Reads a NUL-terminated ANSI or UTF-16LE string from a PIX3 blob and advances
/// `qword_cursor` past the chunks it occupied.
fn read_blob_string(
    data: &[u8],
    qword_cursor: &mut usize,
    qword_limit: usize,
    max_bytes: usize,
    is_ansi: bool,
    alignment: usize,
    chunk_size: usize,
) -> String {
    let byte_start = (*qword_cursor).saturating_mul(8);
    let byte_end = max_bytes.min(data.len());
    if byte_start >= byte_end {
        *qword_cursor = (*qword_cursor).min(qword_limit);
        return String::new();
    }
    let slice = &data[byte_start..byte_end];
    if alignment >= slice.len() {
        *qword_cursor = qword_limit;
        return String::new();
    }
    let str_slice = &slice[alignment..];

    let (text, consumed_str_bytes) = if is_ansi {
        let nul = str_slice.iter().position(|&b| b == 0);
        let text_len = nul.unwrap_or(str_slice.len());
        let consumed = nul.map_or(str_slice.len(), |n| n + 1);
        let s = decode_plain_ansi(&str_slice[..text_len]);
        (s, consumed)
    } else {
        let mut units = Vec::with_capacity((str_slice.len() / 2).min(MAX_OUTPUT_CHARS));
        let mut consumed = str_slice.len();
        for (idx, pair) in str_slice.chunks_exact(2).enumerate() {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                consumed = (idx + 1) * 2;
                break;
            }
            if units.len() < MAX_OUTPUT_CHARS {
                units.push(unit);
            }
        }
        (String::from_utf16_lossy(&units), consumed)
    };

    let total_bytes = alignment.saturating_add(consumed_str_bytes);
    let chunk = chunk_size.max(8);
    let aligned_bytes = total_bytes.div_ceil(chunk).saturating_mul(chunk);
    let qwords_used = aligned_bytes.div_ceil(8).max(1);
    *qword_cursor = (*qword_cursor).saturating_add(qwords_used).min(qword_limit);
    text
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LengthMod {
    None,
    Hh,
    H,
    L,
    Ll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArgCountVal {
    Inline(usize),
    Arg(Option<usize>), // None = sequential, Some(pos) = 1-based positional
}

#[derive(Clone, Debug)]
struct FmtSpec {
    pos: Option<usize>, // 1-based positional index if `%N$`
    left_align: bool,
    plus: bool,
    space: bool,
    alt: bool,
    zero_pad: bool,
    width: Option<ArgCountVal>,
    precision: Option<ArgCountVal>,
    length: LengthMod,
    spec: char,
}

enum FmtItem<'a> {
    Literal(&'a str),
    Percent,
    Spec(FmtSpec),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArgKind {
    Scalar,
    Str,
}

#[derive(Clone, Debug)]
enum ArgVal {
    Scalar(u64),
    Str(Option<String>), // None => (null)
}

fn parse_uint(bytes: &[u8], i: &mut usize) -> Option<usize> {
    let start = *i;
    let mut val: usize = 0;
    while *i < bytes.len() && bytes[*i].is_ascii_digit() {
        val = val
            .saturating_mul(10)
            .saturating_add(usize::from(bytes[*i] - b'0'));
        *i += 1;
    }
    (*i > start).then_some(val)
}

fn parse_format_items(fmt: &str) -> (Vec<FmtItem<'_>>, bool) {
    let bytes = fmt.as_bytes();
    let mut items = Vec::new();
    let mut any_positional = false;
    let mut i = 0usize;
    let mut lit_start = 0usize;
    let mut spec_count = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        if i > lit_start {
            items.push(FmtItem::Literal(&fmt[lit_start..i]));
        }
        let pct_at = i;
        i += 1;
        if i >= bytes.len() {
            items.push(FmtItem::Percent);
            lit_start = i;
            break;
        }
        if bytes[i] == b'%' {
            items.push(FmtItem::Percent);
            i += 1;
            lit_start = i;
            continue;
        }
        if spec_count >= MAX_SPECIFIERS {
            items.push(FmtItem::Literal(&fmt[pct_at..]));
            lit_start = bytes.len();
            break;
        }

        // Optional `<pos>$`.
        let mut pos = None;
        let saved = i;
        if let Some(n) = parse_uint(bytes, &mut i)
            && i < bytes.len()
            && bytes[i] == b'$'
        {
            if n > 0 {
                pos = Some(n);
                any_positional = true;
            }
            i += 1;
        } else {
            i = saved;
        }

        // Flags: `-`, `+`, ` `, `#`, `0`.
        let (mut left_align, mut plus, mut space, mut alt, mut zero_pad) =
            (false, false, false, false, false);
        while i < bytes.len() {
            match bytes[i] {
                b'-' => left_align = true,
                b'+' => plus = true,
                b' ' => space = true,
                b'#' => alt = true,
                b'0' => zero_pad = true,
                _ => break,
            }
            i += 1;
        }

        // Width: `*`, `*<pos>$`, or digits.
        let width = if i < bytes.len() && bytes[i] == b'*' {
            i += 1;
            let saved_w = i;
            if let Some(n) = parse_uint(bytes, &mut i)
                && i < bytes.len()
                && bytes[i] == b'$'
            {
                i += 1;
                any_positional = true;
                Some(ArgCountVal::Arg(Some(n)))
            } else {
                i = saved_w;
                Some(ArgCountVal::Arg(None))
            }
        } else {
            parse_uint(bytes, &mut i).map(|w| ArgCountVal::Inline(w.min(MAX_WIDTH_PREC)))
        };

        // Precision: `.` followed by `*`, `*<pos>$`, or optional digits.
        let precision = if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            if i < bytes.len() && bytes[i] == b'*' {
                i += 1;
                let saved_p = i;
                if let Some(n) = parse_uint(bytes, &mut i)
                    && i < bytes.len()
                    && bytes[i] == b'$'
                {
                    i += 1;
                    any_positional = true;
                    Some(ArgCountVal::Arg(Some(n)))
                } else {
                    i = saved_p;
                    Some(ArgCountVal::Arg(None))
                }
            } else {
                let p = parse_uint(bytes, &mut i).unwrap_or(0);
                Some(ArgCountVal::Inline(p.min(MAX_WIDTH_PREC)))
            }
        } else {
            None
        };

        // Length modifier.
        let length = if bytes.get(i..i + 2) == Some(b"hh") {
            i += 2;
            LengthMod::Hh
        } else if bytes.get(i..i + 2) == Some(b"ll") {
            i += 2;
            LengthMod::Ll
        } else if bytes.get(i..i + 3) == Some(b"I64") {
            i += 3;
            LengthMod::Ll
        } else if bytes.get(i..i + 3) == Some(b"I32") {
            i += 3;
            LengthMod::None
        } else if i < bytes.len() {
            match bytes[i] {
                b'h' => {
                    i += 1;
                    LengthMod::H
                }
                b'l' | b'w' => {
                    i += 1;
                    LengthMod::L
                }
                b'I' | b'z' | b't' | b'j' | b'q' => {
                    i += 1;
                    LengthMod::Ll
                }
                b'L' => {
                    i += 1;
                    LengthMod::None
                }
                _ => LengthMod::None,
            }
        } else {
            LengthMod::None
        };

        // Conversion specifier.
        let Some(&spec_byte) = bytes.get(i) else {
            items.push(FmtItem::Literal(&fmt[pct_at..]));
            lit_start = bytes.len();
            break;
        };
        let spec = spec_byte as char;
        if matches!(
            spec,
            's' | 'S'
                | 'd'
                | 'i'
                | 'u'
                | 'o'
                | 'x'
                | 'X'
                | 'p'
                | 'f'
                | 'F'
                | 'e'
                | 'E'
                | 'g'
                | 'G'
                | 'c'
                | 'C'
                | 'n'
        ) {
            i += 1;
            spec_count += 1;
            items.push(FmtItem::Spec(FmtSpec {
                pos,
                left_align,
                plus,
                space,
                alt,
                zero_pad,
                width,
                precision,
                length,
                spec,
            }));
            lit_start = i;
        } else {
            // Unknown specifier: emit literally without consuming arguments.
            let end = fmt[i..]
                .chars()
                .next()
                .map_or(bytes.len(), |ch| i + ch.len_utf8());
            items.push(FmtItem::Literal(&fmt[pct_at..end]));
            i = end;
            lit_start = i;
        }
    }

    if lit_start < bytes.len() {
        items.push(FmtItem::Literal(&fmt[lit_start..]));
    }
    (items, any_positional)
}

fn read_arg(
    kind: ArgKind,
    data: &[u8],
    cursor: &mut usize,
    qword_limit: usize,
    max_bytes: usize,
) -> Option<ArgVal> {
    if *cursor >= qword_limit {
        return None;
    }
    let word = read_le_u64(data, *cursor)?;
    *cursor += 1;
    match kind {
        ArgKind::Scalar => Some(ArgVal::Scalar(word)),
        ArgKind::Str => {
            if word == 0 {
                return Some(ArgVal::Str(None));
            }
            let alignment = ((word >> STRING_ALIGNMENT_SHIFT) & STRING_ALIGNMENT_MASK) as usize;
            let chunk_size = ((word >> STRING_CHUNK_SIZE_SHIFT) & STRING_CHUNK_SIZE_MASK) as usize;
            let is_ansi = (word & STRING_IS_ANSI_BIT) != 0;
            let is_shortcut = (word & STRING_IS_SHORTCUT_BIT) != 0;
            if is_shortcut {
                return Some(ArgVal::Str(Some("<shortcut>".to_owned())));
            }
            if chunk_size == 0 {
                // Not a valid PIXEncodeStringInfo header (corrupt or scalar passed to %s).
                return Some(ArgVal::Str(Some(format!("<0x{word:x}>"))));
            }
            let s = read_blob_string(
                data,
                cursor,
                qword_limit,
                max_bytes,
                is_ansi,
                alignment,
                chunk_size,
            );
            Some(ArgVal::Str(Some(s)))
        }
    }
}

fn format_pix_string(
    fmt: &str,
    data: &[u8],
    mut cursor: usize,
    qword_limit: usize,
    max_bytes: usize,
) -> String {
    let (items, any_positional) = parse_format_items(fmt);
    let mut out = String::new();

    if !any_positional {
        for item in &items {
            if out.chars().count() >= MAX_OUTPUT_CHARS {
                break;
            }
            match item {
                FmtItem::Literal(s) => push_bounded(&mut out, s),
                FmtItem::Percent => push_bounded(&mut out, "%"),
                FmtItem::Spec(spec) => {
                    let width = resolve_seq_count(spec.width, &mut || {
                        read_arg(ArgKind::Scalar, data, &mut cursor, qword_limit, max_bytes)
                            .and_then(|v| match v {
                                ArgVal::Scalar(x) => Some(x),
                                ArgVal::Str(_) => None,
                            })
                    });
                    let precision = resolve_seq_count(spec.precision, &mut || {
                        read_arg(ArgKind::Scalar, data, &mut cursor, qword_limit, max_bytes)
                            .and_then(|v| match v {
                                ArgVal::Scalar(x) => Some(x),
                                ArgVal::Str(_) => None,
                            })
                    });
                    let arg_kind = if matches!(spec.spec, 's' | 'S') {
                        ArgKind::Str
                    } else {
                        ArgKind::Scalar
                    };
                    let val = read_arg(arg_kind, data, &mut cursor, qword_limit, max_bytes);
                    render_spec(&mut out, spec, width, precision, val.as_ref());
                }
            }
        }
        return out;
    }

    // Positional mode (`%N$`): assign kinds for 1-based slots 1..=max_slot,
    // decode the serialized arguments in wire order, then render.
    let mut slot_kinds: Vec<ArgKind> = Vec::new();
    let mut next_seq = 1usize;
    let mut record_slot = |idx: Option<usize>, kind: ArgKind| -> usize {
        let slot = match idx {
            Some(n) => n,
            None => {
                let n = next_seq;
                next_seq += 1;
                n
            }
        };
        if slot > 0 && slot <= MAX_POSITIONAL_ARGS {
            if slot > slot_kinds.len() {
                slot_kinds.resize(slot, ArgKind::Scalar);
            }
            slot_kinds[slot - 1] = kind;
        }
        slot
    };

    let mut resolved_indices: Vec<(Option<usize>, Option<usize>, usize)> = Vec::new();
    for item in &items {
        if let FmtItem::Spec(spec) = item {
            let w_slot = match spec.width {
                Some(ArgCountVal::Arg(pos)) => Some(record_slot(pos, ArgKind::Scalar)),
                _ => None,
            };
            let p_slot = match spec.precision {
                Some(ArgCountVal::Arg(pos)) => Some(record_slot(pos, ArgKind::Scalar)),
                _ => None,
            };
            let arg_kind = if matches!(spec.spec, 's' | 'S') {
                ArgKind::Str
            } else {
                ArgKind::Scalar
            };
            let v_slot = record_slot(spec.pos, arg_kind);
            resolved_indices.push((w_slot, p_slot, v_slot));
        }
    }

    let mut args = Vec::with_capacity(slot_kinds.len());
    for kind in slot_kinds {
        match read_arg(kind, data, &mut cursor, qword_limit, max_bytes) {
            Some(val) => args.push(Some(val)),
            None => args.push(None),
        }
    }

    let get_scalar = |slot: Option<usize>| -> Option<u64> {
        let s = slot?;
        if s == 0 || s > args.len() {
            return None;
        }
        match args[s - 1].as_ref()? {
            ArgVal::Scalar(v) => Some(*v),
            ArgVal::Str(_) => None,
        }
    };

    let mut spec_idx = 0usize;
    for item in &items {
        if out.chars().count() >= MAX_OUTPUT_CHARS {
            break;
        }
        match item {
            FmtItem::Literal(s) => push_bounded(&mut out, s),
            FmtItem::Percent => push_bounded(&mut out, "%"),
            FmtItem::Spec(spec) => {
                let (w_slot, p_slot, v_slot) = resolved_indices[spec_idx];
                spec_idx += 1;
                let width = match spec.width {
                    Some(ArgCountVal::Inline(w)) => Some((w, false)),
                    Some(ArgCountVal::Arg(_)) => get_scalar(w_slot).map(dynamic_width),
                    None => None,
                };
                let precision = match spec.precision {
                    Some(ArgCountVal::Inline(p)) => Some((p, false)),
                    Some(ArgCountVal::Arg(_)) => get_scalar(p_slot)
                        .and_then(dynamic_precision)
                        .map(|p| (p, false)),
                    None => None,
                };
                let val = if v_slot > 0 && v_slot <= args.len() {
                    args[v_slot - 1].as_ref()
                } else {
                    None
                };
                render_spec(&mut out, spec, width, precision, val);
            }
        }
    }
    out
}

fn dynamic_width(raw: u64) -> (usize, bool) {
    let signed = raw as i32;
    if signed < 0 {
        (signed.unsigned_abs().min(MAX_WIDTH_PREC as u32) as usize, true)
    } else {
        ((signed as usize).min(MAX_WIDTH_PREC), false)
    }
}

fn dynamic_precision(raw: u64) -> Option<usize> {
    let signed = raw as i32;
    (signed >= 0).then(|| (signed as usize).min(MAX_WIDTH_PREC))
}

fn resolve_seq_count(
    val: Option<ArgCountVal>,
    next: &mut impl FnMut() -> Option<u64>,
) -> Option<(usize, bool)> {
    match val? {
        ArgCountVal::Inline(n) => Some((n, false)),
        ArgCountVal::Arg(_) => next().map(dynamic_width),
    }
}

fn render_spec(
    out: &mut String,
    spec: &FmtSpec,
    width_opt: Option<(usize, bool)>,
    prec_raw: Option<(usize, bool)>,
    val: Option<&ArgVal>,
) {
    if spec.spec == 'n' {
        return;
    }
    let Some(val) = val else {
        push_bounded(out, "<missing>");
        return;
    };
    let (width, dyn_left) = width_opt.unwrap_or((0, false));
    let left_align = spec.left_align || dyn_left;
    let precision = prec_raw.and_then(|(p, neg)| (!neg).then_some(p));

    match spec.spec {
        's' | 'S' => {
            let text = match val {
                ArgVal::Str(Some(s)) => s.as_str(),
                ArgVal::Str(None) => "(null)",
                ArgVal::Scalar(v) => {
                    let formatted = format!("<0x{v:x}>");
                    push_padded(out, "", &formatted, width, left_align, false);
                    return;
                }
            };
            let truncated: String = match precision {
                Some(p) => text.chars().take(p).collect(),
                None => text.to_owned(),
            };
            push_padded(out, "", &truncated, width, left_align, false);
        }
        'c' | 'C' => {
            let ArgVal::Scalar(word) = *val else {
                return;
            };
            let code = if spec.length == LengthMod::Hh {
                (word as u8) as u32
            } else {
                (word as u16) as u32
            };
            let mut ch_buf = String::new();
            if code != 0
                && let Some(ch) = char::from_u32(code)
            {
                ch_buf.push(ch);
            }
            push_padded(out, "", &ch_buf, width, left_align, false);
        }
        'd' | 'i' => {
            let ArgVal::Scalar(word) = *val else {
                return;
            };
            let signed = match spec.length {
                LengthMod::Ll => word as i64,
                LengthMod::H => i64::from(word as i16),
                LengthMod::Hh => i64::from(word as i8),
                LengthMod::None | LengthMod::L => i64::from(word as i32),
            };
            let sign = if signed < 0 {
                "-"
            } else if spec.plus {
                "+"
            } else if spec.space {
                " "
            } else {
                ""
            };
            let mag = signed.unsigned_abs();
            let digits = format_uint_digits(mag, 10, false, precision);
            push_padded(
                out,
                sign,
                &digits,
                width,
                left_align,
                spec.zero_pad && precision.is_none(),
            );
        }
        'u' | 'o' | 'x' | 'X' => {
            let ArgVal::Scalar(word) = *val else {
                return;
            };
            let unsigned = match spec.length {
                LengthMod::Ll => word,
                LengthMod::H => u64::from(word as u16),
                LengthMod::Hh => u64::from(word as u8),
                LengthMod::None | LengthMod::L => u64::from(word as u32),
            };
            let (radix, upper) = match spec.spec {
                'o' => (8, false),
                'x' => (16, false),
                'X' => (16, true),
                _ => (10, false),
            };
            let mut digits = format_uint_digits(unsigned, radix, upper, precision);
            let prefix = if spec.alt && unsigned != 0 {
                match spec.spec {
                    'x' => "0x",
                    'X' => "0X",
                    'o' if !digits.starts_with('0') => {
                        digits.insert(0, '0');
                        ""
                    }
                    _ => "",
                }
            } else if spec.alt && spec.spec == 'o' && precision == Some(0) && unsigned == 0 {
                "0"
            } else {
                ""
            };
            push_padded(
                out,
                prefix,
                &digits,
                width,
                left_align,
                spec.zero_pad && precision.is_none(),
            );
        }
        'p' => {
            let ArgVal::Scalar(word) = *val else {
                return;
            };
            let body = format!("{word:016x}");
            push_padded(out, "0x", &body, width, left_align, spec.zero_pad);
        }
        'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
            let ArgVal::Scalar(word) = *val else {
                return;
            };
            let f = f64::from_bits(word);
            let upper = matches!(spec.spec, 'F' | 'E' | 'G');
            let (prefix, body) = format_float(
                f,
                spec.spec,
                precision,
                spec.plus,
                spec.space,
                spec.alt,
                upper,
            );
            push_padded(
                out,
                prefix,
                &body,
                width,
                left_align,
                spec.zero_pad && f.is_finite(),
            );
        }
        _ => {}
    }
}

fn format_uint_digits(val: u64, radix: u32, upper: bool, precision: Option<usize>) -> String {
    if precision == Some(0) && val == 0 {
        return String::new();
    }
    let mut raw = match radix {
        8 => format!("{val:o}"),
        16 if upper => format!("{val:X}"),
        16 => format!("{val:x}"),
        _ => format!("{val}"),
    };
    if let Some(p) = precision
        && raw.len() < p
    {
        let pad = p.saturating_sub(raw.len()).min(MAX_WIDTH_PREC);
        let mut padded = String::with_capacity(pad + raw.len());
        for _ in 0..pad {
            padded.push('0');
        }
        padded.push_str(&raw);
        raw = padded;
    }
    raw
}

fn format_float(
    val: f64,
    spec: char,
    precision: Option<usize>,
    plus: bool,
    space: bool,
    alt: bool,
    upper: bool,
) -> (&'static str, String) {
    if val.is_nan() {
        let s = if upper { "NAN" } else { "nan" };
        let prefix = if val.is_sign_negative() {
            "-"
        } else if plus {
            "+"
        } else if space {
            " "
        } else {
            ""
        };
        return (prefix, s.to_owned());
    }
    let prefix = if val.is_sign_negative() {
        "-"
    } else if plus {
        "+"
    } else if space {
        " "
    } else {
        ""
    };
    let mag = val.abs();
    if mag.is_infinite() {
        return (prefix, if upper { "INF" } else { "inf" }.to_owned());
    }

    let prec = precision.unwrap_or(6).min(32);
    let mut body = match spec {
        'f' | 'F' => {
            if mag >= 1e18 {
                format_sci(mag, prec, upper, alt)
            } else {
                let mut s = format!("{mag:.prec$}");
                if alt && prec == 0 && !s.contains('.') {
                    s.push('.');
                }
                s
            }
        }
        'e' | 'E' => format_sci(mag, prec, upper, alt),
        _ => {
            // %g / %G: significant digits = prec.max(1).
            let sig = prec.max(1);
            let exp = if mag == 0.0 {
                0
            } else {
                mag.log10().floor() as i32
            };
            if exp < -4 || exp >= sig as i32 {
                let mut s = format_sci(mag, sig - 1, upper, alt);
                if !alt {
                    trim_sci_zeros(&mut s);
                }
                s
            } else {
                let frac_prec = ((sig as i32) - 1 - exp).max(0) as usize;
                let mut s = format!("{mag:.frac_prec$}");
                if !alt && s.contains('.') {
                    while s.ends_with('0') {
                        s.pop();
                    }
                    if s.ends_with('.') {
                        s.pop();
                    }
                } else if alt && !s.contains('.') {
                    s.push('.');
                }
                s
            }
        }
    };
    if body.len() > MAX_OUTPUT_CHARS {
        body.truncate(MAX_OUTPUT_CHARS);
    }
    (prefix, body)
}

fn format_sci(mag: f64, prec: usize, upper: bool, alt: bool) -> String {
    let mut s = if upper {
        format!("{mag:.prec$E}")
    } else {
        format!("{mag:.prec$e}")
    };
    // Rust emits e.g. `1.23e4` / `1.23e-4`; normalize exponent to `e+04` / `e-04`.
    if let Some(pos) = s.rfind(['e', 'E']) {
        let exp_char = if upper { 'E' } else { 'e' };
        let exp_str = &s[pos + 1..];
        let (sign, digits) = if let Some(rest) = exp_str.strip_prefix('-') {
            ('-', rest)
        } else {
            ('+', exp_str.strip_prefix('+').unwrap_or(exp_str))
        };
        let mut mantissa = s[..pos].to_owned();
        if alt && prec == 0 && !mantissa.contains('.') {
            mantissa.push('.');
        }
        let exp_val: u32 = digits.parse().unwrap_or(0);
        s.clear();
        let _ = write!(s, "{mantissa}{exp_char}{sign}{exp_val:02}");
    }
    s
}

fn trim_sci_zeros(s: &mut String) {
    if let Some(pos) = s.rfind(['e', 'E']) {
        let tail = s[pos..].to_owned();
        let mut head = s[..pos].to_owned();
        if head.contains('.') {
            while head.ends_with('0') {
                head.pop();
            }
            if head.ends_with('.') {
                head.pop();
            }
        }
        s.clear();
        s.push_str(&head);
        s.push_str(&tail);
    }
}

fn push_padded(
    out: &mut String,
    prefix: &str,
    body: &str,
    width: usize,
    left_align: bool,
    zero_pad: bool,
) {
    let total_chars = prefix.chars().count() + body.chars().count();
    let pad = width.saturating_sub(total_chars).min(MAX_WIDTH_PREC);
    if left_align {
        push_bounded(out, prefix);
        push_bounded(out, body);
        push_repeat(out, ' ', pad);
    } else if zero_pad {
        push_bounded(out, prefix);
        push_repeat(out, '0', pad);
        push_bounded(out, body);
    } else {
        push_repeat(out, ' ', pad);
        push_bounded(out, prefix);
        push_bounded(out, body);
    }
}

fn push_repeat(out: &mut String, ch: char, count: usize) {
    let remaining = MAX_OUTPUT_CHARS.saturating_sub(out.chars().count());
    for _ in 0..count.min(remaining) {
        out.push(ch);
    }
}

fn push_bounded(out: &mut String, text: &str) {
    let mut current = out.chars().count();
    for ch in text.chars() {
        if current >= MAX_OUTPUT_CHARS {
            break;
        }
        if ch != '\0' {
            out.push(ch);
            current += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes a `PIXEncodeEventInfo` header matching `pixeventscommon.h`.
    fn encode_event_info(timestamp: u64, event_type: u8, event_size: u8, event_meta: u8) -> u64 {
        ((timestamp & EVENT_TIMESTAMP_MASK) << EVENT_TIMESTAMP_SHIFT)
            | ((u64::from(event_type) & EVENT_TYPE_MASK) << EVENT_TYPE_SHIFT)
            | ((u64::from(event_meta) & EVENT_META_MASK) << EVENT_META_SHIFT)
            | (u64::from(event_size) & EVENT_SIZE_MASK)
    }

    /// Encodes `PIXEncodeStringInfo` matching `pixeventscommon.h`.
    fn encode_string_info(is_ansi: bool, chunk_size: u8, alignment: u8) -> u64 {
        ((u64::from(alignment) & STRING_ALIGNMENT_MASK) << STRING_ALIGNMENT_SHIFT)
            | ((u64::from(chunk_size) & STRING_CHUNK_SIZE_MASK) << STRING_CHUNK_SIZE_SHIFT)
            | if is_ansi { STRING_IS_ANSI_BIT } else { 0 }
    }

    fn push_ansi_qwords(qwords: &mut Vec<u64>, s: &str) {
        let mut bytes = s.as_bytes().to_vec();
        bytes.push(0);
        while !bytes.len().is_multiple_of(8) {
            bytes.push(0);
        }
        for chunk in bytes.chunks_exact(8) {
            qwords.push(u64::from_le_bytes(chunk.try_into().unwrap()));
        }
    }

    fn push_utf16_qwords(qwords: &mut Vec<u64>, s: &str) {
        let mut bytes = Vec::new();
        for u in s.encode_utf16().chain(Some(0)) {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        while !bytes.len().is_multiple_of(8) {
            bytes.push(0);
        }
        for chunk in bytes.chunks_exact(8) {
            qwords.push(u64::from_le_bytes(chunk.try_into().unwrap()));
        }
    }

    fn to_wire_bytes(qwords: &[u64]) -> Vec<u8> {
        let mut out = Vec::with_capacity(qwords.len() * 8);
        for &q in qwords {
            out.extend_from_slice(&q.to_le_bytes());
        }
        out
    }

    #[test]
    fn env_switch_parsing_handles_all_modes_and_whitespace() {
        assert_eq!(parse_env(None), EnvMode::Default);
        assert_eq!(parse_env(Some(OsStr::new(""))), EnvMode::Default);
        assert_eq!(parse_env(Some(OsStr::new(" 0 "))), EnvMode::Disabled);
        assert_eq!(parse_env(Some(OsStr::new("OFF"))), EnvMode::Disabled);
        assert_eq!(parse_env(Some(OsStr::new("1"))), EnvMode::Forward);
        assert_eq!(parse_env(Some(OsStr::new(" on "))), EnvMode::Forward);
        assert_eq!(parse_env(Some(OsStr::new("log"))), EnvMode::LogOnly);
        assert_eq!(parse_env(Some(OsStr::new("1,log"))), EnvMode::ForwardAndLog);
        assert_eq!(parse_env(Some(OsStr::new("both"))), EnvMode::ForwardAndLog);
    }

    #[test]
    fn plain_unicode_and_ansi_metadata_decode_cleanly() {
        let wide: Vec<u8> = "ShadowPass\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let m = decode_marker(EventKind::BeginEvent, METADATA_UNICODE, &wide).unwrap();
        assert_eq!(m.kind, EventKind::BeginEvent);
        assert_eq!(m.name, "ShadowPass");
        assert_eq!(m.color, MarkerColor::None);

        let ansi = b"GBufferResolve\0garbage";
        let m = decode_marker(EventKind::SetMarker, METADATA_ANSI, ansi).unwrap();
        assert_eq!(m.kind, EventKind::SetMarker);
        assert_eq!(m.name, "GBufferResolve");
    }

    #[test]
    fn pix3_ansi_and_utf16_with_explicit_and_indexed_colors() {
        // Explicit ARGB color + ANSI format string (PIX3BLOB).
        let mut q = vec![0u64, 0xFF11_2233];
        push_ansi_qwords(&mut q, "OpaquePass");
        q[0] = encode_event_info(0x1234, EVENT_BEGIN, q.len() as u8, META_ON_CONTEXT | META_STRING_IS_ANSI | META_HAS_COLOR);
        let wire = to_wire_bytes(&q);
        let decoded = decode_marker(EventKind::BeginEvent, METADATA_PIX3BLOB, &wire).unwrap();
        assert_eq!(decoded.kind, EventKind::BeginEvent);
        assert_eq!(decoded.name, "OpaquePass");
        assert_eq!(decoded.color, MarkerColor::Argb(0xFF11_2233));
        assert_eq!(decoded.timestamp, 0x1234);

        // Indexed color 5 + UTF-16LE format string + V2 metadata (6345127).
        let mut q2 = vec![0u64];
        push_utf16_qwords(&mut q2, "LightingPass");
        q2[0] = encode_event_info(0, EVENT_MARKER, q2.len() as u8, META_ON_CONTEXT | (5 << 4));
        let wire2 = to_wire_bytes(&q2);
        let decoded2 = decode_marker(EventKind::SetMarker, METADATA_PIX3BLOB_V2, &wire2).unwrap();
        assert_eq!(decoded2.kind, EventKind::SetMarker);
        assert_eq!(decoded2.name, "LightingPass");
        assert_eq!(decoded2.color, MarkerColor::Indexed(5));

        // Same V2 GPU blob passed under D3D12_EVENT_METADATA (0) via Xbox PIXSetGPUMarkerOnContext.
        let decoded0 = decode_marker(EventKind::SetMarker, METADATA_UNICODE, &wire2).unwrap();
        assert_eq!(decoded0.name, "LightingPass");
        assert_eq!(decoded0.color, MarkerColor::Indexed(5));
    }

    #[test]
    fn pix3_fast_copy_ignores_garbage_after_nul_terminator() {
        // Simulate PIXCopyEventStringArgumentFast reading past NUL in the same QWORD.
        let mut q = vec![0u64];
        let mut raw = *b"Hi\0XXXXX";
        raw[3..8].copy_from_slice(b"TRASH");
        q.push(u64::from_le_bytes(raw));
        q[0] = encode_event_info(0, EVENT_MARKER, q.len() as u8, META_STRING_IS_ANSI);
        let wire = to_wire_bytes(&q);
        let decoded = decode_marker(EventKind::SetMarker, METADATA_PIX3BLOB, &wire).unwrap();
        assert_eq!(decoded.name, "Hi");

        // Same for UTF-16LE: garbage u16s after 0x0000 in the same QWORD.
        let mut q2 = vec![0u64];
        let units: [u16; 4] = [b'A' as u16, 0, 0xBEEF, 0xCAFE];
        let mut bytes = [0u8; 8];
        for (i, u) in units.iter().enumerate() {
            bytes[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        q2.push(u64::from_le_bytes(bytes));
        q2[0] = encode_event_info(0, EVENT_BEGIN, q2.len() as u8, 0);
        let wire2 = to_wire_bytes(&q2);
        let decoded2 = decode_marker(EventKind::BeginEvent, METADATA_PIX3BLOB, &wire2).unwrap();
        assert_eq!(decoded2.name, "A");
    }

    #[test]
    fn pix3_formatted_varargs_ints_floats_strings_pointers_chars() {
        let mut q = vec![0u64, 0xFFAA_BBCC];
        push_ansi_qwords(
            &mut q,
            "Draw %s %S %ls d=%d i=%i u=%u hex=%#06x HEX=%X ptr=%p f=%.2f c=%c %%",
        );
        // %s -> ANSI string arg
        q.push(encode_string_info(true, 8, 0));
        push_ansi_qwords(&mut q, "Mesh");
        // %S -> UTF-16LE string arg
        q.push(encode_string_info(false, 8, 0));
        push_utf16_qwords(&mut q, "LOD0");
        // %ls -> NULL pointer (0ull)
        q.push(0);
        // %d -> INT32(-42) sign-extended to INT64
        q.push((-42_i64) as u64);
        // %i -> INT64(17)
        q.push(17_u64);
        // %u -> UINT32(99)
        q.push(99_u64);
        // %#06x -> 0x002a
        q.push(0x2a_u64);
        // %X -> DEADBEEF
        q.push(0xDEAD_BEEF_u64);
        // %p -> 0x0000000140001000
        q.push(0x0000_0001_4000_1000_u64);
        // %f -> f64 (3.5f32 as f64)
        q.push((3.5_f64).to_bits());
        // %c -> 'Z'
        q.push(u64::from(b'Z'));

        q[0] = encode_event_info(
            0,
            EVENT_BEGIN,
            q.len() as u8,
            META_ON_CONTEXT | META_STRING_IS_ANSI | META_HAS_COLOR,
        );
        let wire = to_wire_bytes(&q);
        let decoded = decode_gpu_marker(EVENT_BEGIN, &wire).unwrap();
        assert_eq!(decoded.kind, EventKind::BeginEvent);
        assert_eq!(
            decoded.name,
            "Draw Mesh LOD0 (null) d=-42 i=17 u=99 hex=0x002a HEX=DEADBEEF ptr=0x0000000140001000 f=3.50 c=Z %"
        );
    }

    #[test]
    fn pix3_positional_width_precision_and_string_alignment() {
        let mut q = vec![0u64];
        push_utf16_qwords(&mut q, "Pass %2$04d: %1$.4s (%3$lld)");
        // Arg 1: string with alignment = 3 bytes and chunk_size = 16.
        q.push(encode_string_info(true, 16, 3));
        let mut aligned_chunk = [0xEEu8; 16];
        aligned_chunk[3..10].copy_from_slice(b"Shadows");
        aligned_chunk[10] = 0;
        q.push(u64::from_le_bytes(aligned_chunk[0..8].try_into().unwrap()));
        q.push(u64::from_le_bytes(aligned_chunk[8..16].try_into().unwrap()));
        // Arg 2: 7
        q.push(7);
        // Arg 3: 5_000_000_000
        q.push(5_000_000_000);

        q[0] = encode_event_info(0, EVENT_MARKER, q.len() as u8, META_ON_CONTEXT);
        let wire = to_wire_bytes(&q);
        let decoded = decode_marker(EventKind::SetMarker, METADATA_PIX3BLOB_V2, &wire).unwrap();
        assert_eq!(decoded.name, "Pass 0007: Shad (5000000000)");
    }

    #[test]
    fn insert_gpu_marker_end_event_and_unaligned_buffers() {
        let end_q = [encode_event_info(0, EVENT_END, 1, 0)];
        let end_wire = to_wire_bytes(&end_q);
        let end = decode_gpu_marker(EVENT_END, &end_wire).unwrap();
        assert_eq!(end.kind, EventKind::EndEvent);

        // Unaligned byte slice offset by +1 byte.
        let mut unaligned = vec![0xAAu8];
        let mut q = vec![0u64];
        push_ansi_qwords(&mut q, "Unaligned");
        q[0] = encode_event_info(0, EVENT_MARKER, q.len() as u8, META_STRING_IS_ANSI);
        unaligned.extend_from_slice(&to_wire_bytes(&q));
        let m = decode_gpu_marker(EVENT_MARKER, &unaligned[1..]).unwrap();
        assert_eq!(m.name, "Unaligned");
    }

    #[test]
    fn fuzz_and_adversarial_inputs_never_panic_and_stay_bounded() {
        // Empty and tiny truncated buffers.
        assert!(decode_marker(EventKind::SetMarker, METADATA_UNICODE, &[]).is_none());
        assert_eq!(
            decode_marker(EventKind::BeginEvent, METADATA_UNICODE, &[])
                .unwrap()
                .kind,
            EventKind::BeginEvent
        );
        assert_eq!(
            decode_gpu_marker(EVENT_END, &[]).unwrap().kind,
            EventKind::EndEvent
        );
        for len in 0..16 {
            let buf = vec![0xFFu8; len];
            let _ = decode_marker(EventKind::SetMarker, METADATA_PIX3BLOB, &buf);
            let _ = decode_marker(EventKind::BeginEvent, METADATA_PIX3BLOB_V2, &buf);
            let _ = decode_marker(EventKind::SetMarker, METADATA_UNICODE, &buf);
            let _ = decode_marker(EventKind::SetMarker, METADATA_ANSI, &buf);
            let _ = decode_gpu_marker(EVENT_BEGIN, &buf);
        }

        // Format string missing varargs, invalid specifiers, huge widths, %n safety.
        let mut q = vec![0u64];
        push_ansi_qwords(&mut q, "%99999999d %n %s %d %q %");
        q[0] = encode_event_info(0, EVENT_MARKER, q.len() as u8, META_STRING_IS_ANSI);
        let wire = to_wire_bytes(&q);
        let d = decode_marker(EventKind::SetMarker, METADATA_PIX3BLOB, &wire).unwrap();
        assert!(d.name.chars().count() <= MAX_OUTPUT_CHARS);
        assert!(d.name.contains("<missing>"));

        // Deterministic pseudo-random fuzz over arbitrary bytes and metadata versions.
        let mut seed: u64 = 0xDEAD_BEEF_CAFE_BABE;
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2000 {
            let len = (next_u64() % 160) as usize;
            let mut bytes = Vec::with_capacity(len);
            while bytes.len() < len {
                bytes.extend_from_slice(&next_u64().to_le_bytes());
            }
            bytes.truncate(len);
            for meta in [
                METADATA_UNICODE,
                METADATA_ANSI,
                METADATA_PIX3BLOB,
                METADATA_PIX3BLOB_V2,
                999,
            ] {
                if let Some(m) = decode_marker(EventKind::SetMarker, meta, &bytes) {
                    assert!(m.name.chars().count() <= MAX_OUTPUT_CHARS);
                }
            }
            for op in [EVENT_END, EVENT_BEGIN, EVENT_MARKER, 7] {
                if let Some(m) = decode_gpu_marker(op, &bytes) {
                    assert!(m.name.chars().count() <= MAX_OUTPUT_CHARS);
                }
            }
        }
    }

    #[test]
    fn compute_flags_respects_log_only_even_when_pix_attached() {
        assert_eq!(compute_flags(EnvMode::LogOnly, true), FLAG_LOG);
        assert_eq!(compute_flags(EnvMode::LogOnly, false), FLAG_LOG);
        assert_eq!(compute_flags(EnvMode::Default, true), FLAG_FORWARD);
        assert_eq!(compute_flags(EnvMode::Default, false), 0);
        assert_eq!(compute_flags(EnvMode::Disabled, true), FLAG_DISABLED);
        assert_eq!(compute_flags(EnvMode::Forward, false), FLAG_FORWARD);
        assert_eq!(
            compute_flags(EnvMode::ForwardAndLog, false),
            FLAG_FORWARD | FLAG_LOG
        );
    }

    #[test]
    fn host_queue_stack_handles_interleaved_begin_end_and_drop_across_title_queues() {
        let mut stack = QueueEventStack::default();
        let ops: std::cell::RefCell<Vec<(char, String)>> = std::cell::RefCell::new(Vec::new());
        let begin_fn = |n: &str| ops.borrow_mut().push(('B', n.to_owned()));
        let end_fn = || ops.borrow_mut().push(('E', String::new()));

        assert_eq!(stack.begin(1, "A", begin_fn), BeginOutcome::Pushed);
        assert_eq!(stack.begin(2, "B", begin_fn), BeginOutcome::Pushed);
        assert!(stack.end(1, begin_fn, end_fn));

        assert_eq!(
            *ops.borrow(),
            vec![
                ('B', "A".to_owned()),
                ('B', "B".to_owned()),
                ('E', String::new()),
                ('E', String::new()),
                ('B', "B".to_owned()),
            ]
        );
        assert_eq!(stack.depth(), 1);

        ops.borrow_mut().clear();
        assert_eq!(stack.begin(2, "C", begin_fn), BeginOutcome::Pushed);
        assert_eq!(stack.begin(1, "D", begin_fn), BeginOutcome::Pushed);
        let closed = stack.drop_owner(2, begin_fn, end_fn);
        assert_eq!(closed, 2);
        assert_eq!(
            *ops.borrow(),
            vec![
                ('B', "C".to_owned()),
                ('B', "D".to_owned()),
                ('E', String::new()),
                ('E', String::new()),
                ('E', String::new()),
                ('B', "D".to_owned()),
            ]
        );
        assert_eq!(stack.depth(), 1);

        ops.borrow_mut().clear();
        assert!(!stack.end(99, begin_fn, end_fn));
        assert!(ops.borrow().is_empty());

        assert_eq!(stack.drop_owner(1, begin_fn, end_fn), 1);
        assert_eq!(stack.depth(), 0);
        assert_eq!(*ops.borrow(), vec![('E', String::new())]);
    }

    #[test]
    fn host_queue_stack_absorbs_single_owner_overflow_without_popping_tracked_scopes() {
        let mut stack = QueueEventStack::default();
        let host_begins = std::cell::Cell::new(0usize);
        let host_ends = std::cell::Cell::new(0usize);
        let begin_fn = |_: &str| host_begins.set(host_begins.get() + 1);
        let end_fn = || host_ends.set(host_ends.get() + 1);

        for i in 0..MAX_QUEUE_EVENT_DEPTH {
            let name = format!("scope-{i}");
            assert_eq!(stack.begin(1, &name, begin_fn), BeginOutcome::Pushed);
        }
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(stack.top(), Some((1, "scope-1023")));
        assert_eq!(stack.overflow_count(1), 0);
        assert_eq!(host_begins.get(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(host_ends.get(), 0);

        // 1025th and 1026th begins are rejected at the cap without emitting to host.
        assert_eq!(
            stack.begin(1, "overflow-1024", begin_fn),
            BeginOutcome::Overflowed
        );
        assert_eq!(
            stack.begin(1, "overflow-1025", begin_fn),
            BeginOutcome::Overflowed
        );
        assert_eq!(host_begins.get(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(host_ends.get(), 0);
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(stack.top(), Some((1, "scope-1023")));
        assert_eq!(stack.overflow_count(1), 2);
        assert_eq!(stack.overflow_owners(), 1);

        // Matching EndEvents consume the overflow counts and leave all 1024 scopes intact.
        assert!(stack.end(1, begin_fn, end_fn));
        assert_eq!(host_begins.get(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(host_ends.get(), 0);
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(stack.top(), Some((1, "scope-1023")));
        assert_eq!(stack.overflow_count(1), 1);
        assert_eq!(stack.overflow_owners(), 1);

        assert!(stack.end(1, begin_fn, end_fn));
        assert_eq!(host_begins.get(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(host_ends.get(), 0);
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(stack.top(), Some((1, "scope-1023")));
        assert_eq!(stack.overflow_count(1), 0);
        assert_eq!(stack.overflow_owners(), 0);

        // The next EndEvent closes the 1024th tracked scope.
        assert!(stack.end(1, begin_fn, end_fn));
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH - 1);
        assert_eq!(stack.top(), Some((1, "scope-1022")));
        assert_eq!(host_ends.get(), 1);

        // Drain the remaining 1023 tracked scopes cleanly.
        for _ in 0..(MAX_QUEUE_EVENT_DEPTH - 1) {
            assert!(stack.end(1, begin_fn, end_fn));
        }
        assert_eq!(stack.depth(), 0);
        assert_eq!(stack.top(), None);
        assert_eq!(host_begins.get(), MAX_QUEUE_EVENT_DEPTH);
        assert_eq!(host_ends.get(), MAX_QUEUE_EVENT_DEPTH);
        assert!(!stack.end(1, begin_fn, end_fn));
        assert_eq!(host_ends.get(), MAX_QUEUE_EVENT_DEPTH);
    }

    #[test]
    fn host_queue_stack_bounds_distinct_overflow_owners_and_nested_overflow_lifetimes() {
        let mut stack = QueueEventStack::default();
        let host_begins = std::cell::Cell::new(0usize);
        let host_ends = std::cell::Cell::new(0usize);
        let begin_fn = |_: &str| host_begins.set(host_begins.get() + 1);
        let end_fn = || host_ends.set(host_ends.get() + 1);

        for i in 0..(MAX_QUEUE_EVENT_DEPTH - 1) {
            assert_eq!(
                stack.begin(1, &format!("a-{i}"), begin_fn),
                BeginOutcome::Pushed
            );
        }
        assert_eq!(stack.begin(2, "b-outer", begin_fn), BeginOutcome::Pushed);
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH);

        // Owner 2 overflows while at cap; Owner 1 then frees a slot on the stack,
        // and Owner 2 opens a child scope while still inside its unclosed overflow.
        assert_eq!(
            stack.begin(2, "b-overflow-parent", begin_fn),
            BeginOutcome::Overflowed
        );
        assert!(stack.end(1, begin_fn, end_fn));
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH - 1);
        assert_eq!(
            stack.begin(2, "b-overflow-child", begin_fn),
            BeginOutcome::Overflowed
        );
        assert_eq!(stack.overflow_count(2), 2);
        assert_eq!(stack.top(), Some((2, "b-outer")));

        assert!(stack.end(2, begin_fn, end_fn));
        assert!(stack.end(2, begin_fn, end_fn));
        assert_eq!(stack.overflow_count(2), 0);
        assert_eq!(stack.top(), Some((2, "b-outer")));

        // Re-fill to cap so we can verify the distinct overflow-owner bound.
        assert_eq!(stack.begin(1, "a-refill", begin_fn), BeginOutcome::Pushed);
        assert_eq!(stack.depth(), MAX_QUEUE_EVENT_DEPTH);

        for owner in 10_000..(10_000 + MAX_QUEUE_OVERFLOW_OWNERS as u64) {
            assert_eq!(
                stack.begin(owner, "over", begin_fn),
                BeginOutcome::Overflowed
            );
        }
        assert_eq!(stack.overflow_owners(), MAX_QUEUE_OVERFLOW_OWNERS);

        // One past MAX_QUEUE_OVERFLOW_OWNERS refuses cleanly without growing.
        let extra_owner = 99_999;
        let outcome = stack.begin(extra_owner, "over-cap", begin_fn);
        assert_eq!(outcome, BeginOutcome::Dropped);
        assert!(!outcome.is_tracked());
        assert_eq!(stack.overflow_owners(), MAX_QUEUE_OVERFLOW_OWNERS);
        assert!(!stack.end(extra_owner, begin_fn, end_fn));

        // Dropping one overflowing owner reclaims its slot.
        assert_eq!(stack.drop_owner(10_000, begin_fn, end_fn), 0);
        assert_eq!(stack.overflow_owners(), MAX_QUEUE_OVERFLOW_OWNERS - 1);
        assert_eq!(
            stack.begin(extra_owner, "reclaimed", begin_fn),
            BeginOutcome::Overflowed
        );
        assert_eq!(stack.overflow_owners(), MAX_QUEUE_OVERFLOW_OWNERS);

        // Drain everything and check host begin/end balance.
        assert_eq!(stack.drop_owner(extra_owner, begin_fn, end_fn), 0);
        for owner in 10_001..(10_000 + MAX_QUEUE_OVERFLOW_OWNERS as u64) {
            assert_eq!(stack.drop_owner(owner, begin_fn, end_fn), 0);
        }
        assert_eq!(stack.overflow_owners(), 0);
        assert_eq!(stack.drop_owner(2, begin_fn, end_fn), 1);
        assert_eq!(
            stack.drop_owner(1, begin_fn, end_fn),
            MAX_QUEUE_EVENT_DEPTH - 1
        );
        assert_eq!(stack.depth(), 0);
        assert_eq!(host_begins.get(), host_ends.get());
    }
}
