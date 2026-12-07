//! A host GPU removal is one event for the process: one report, one exit.
//!
//! The first thread that sees the device removed records the reason here
//! ([`State::mark`]). From then on every wait and submission short-circuits
//! ([`gone`], [`wait_in_slices`]), so no second path calls into the removed
//! device and no second crash signature is produced. The first caller that
//! reaches [`crate::host::fail`] takes the one report
//! ([`State::claim_report`]); any other caller parks there instead of
//! reporting again.
//!
//! A monitor thread, started once the host device exists, asks the device
//! every [`MONITOR_INTERVAL`] and calls the same failure path, so a removal
//! found by no submission (a driver reset while idle) still ends the run
//! within about 200 ms instead of waiting for the title's 20 s watchdog.
//! `LARP_REMOVAL_MONITOR=0` turns the monitor off; the bounded waits still
//! find a removal, in at most one [`WAIT_SLICE_MS`].
//!
//! The history ring keeps about two minutes of memory and submission-depth
//! samples, one a second, and the removal line. It is written to the log on
//! the failure path; recent Windows System events (Display 4101, WHEA,
//! nvlddmkm/amdkmdag) are read with a short, bounded timeout so the failure
//! path never waits on the event log.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::ID3D12Device;

/// The process exit code of a host GPU removal, suitable for a launcher to
/// retry: `DXGI_ERROR_DEVICE_REMOVED` (`0x887A0005`, decimal
/// `-2005270523`), the same code the runtime's crash path uses.
pub const REMOVAL_EXIT_CODE: u32 = 0x887A_0005;

/// How often the monitor asks the device.
pub(crate) const MONITOR_INTERVAL: Duration = Duration::from_millis(200);

/// The slice of a release fence wait: removal is checked between slices.
pub(crate) const WAIT_SLICE_MS: u32 = 1000;

/// One memory/submission sample a second: 121 samples, about two minutes.
///
/// The frame report reads the same counters, but it may be seconds old at
/// the removal and does not run at the menu or while the title is stalled.
/// One second shows a VRAM or commit climb in the last seconds before the
/// removal, which is what a history line is for, at a negligible cost in
/// the 200 ms monitor thread.
const SAMPLE_EVERY: u32 = 5;
const RING_MOST: usize = 121;

/// How long the failure path may wait for the System event log.
const EVENTS_BUDGET: Duration = Duration::from_millis(250);
const EVENTS_MOST: usize = 16;

/// The first removal, and the one report of it.
pub(crate) struct State {
    gone: AtomicBool,
    reported: AtomicBool,
    at_us: AtomicU64,
    reason: Mutex<Option<String>>,
}

impl State {
    pub(crate) const fn new() -> Self {
        Self {
            gone: AtomicBool::new(false),
            reported: AtomicBool::new(false),
            at_us: AtomicU64::new(0),
            reason: Mutex::new(None),
        }
    }

    /// Records the first removal and its reason; false for a later one (the
    /// first reason is kept).
    pub(crate) fn mark(&self, reason: impl Into<String>) -> bool {
        if self.gone.swap(true, Ordering::AcqRel) {
            return false;
        }
        *self.reason.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason.into());
        self.at_us.store(crate::host::now_us(), Ordering::Relaxed);
        true
    }

    /// The one report of the failure: false for every caller after the
    /// first, which must not end the process a second time.
    pub(crate) fn claim_report(&self) -> bool {
        !self.reported.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    pub(crate) fn reason(&self) -> Option<String> {
        self.reason.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn at_us(&self) -> u64 {
        self.at_us.load(Ordering::Relaxed)
    }
}

/// The process's removal state.
static GLOBAL: State = State::new();

pub(crate) fn global() -> &'static State {
    &GLOBAL
}

/// Whether any thread has seen the host device removed.
pub(crate) fn gone() -> bool {
    GLOBAL.gone()
}

/// The first removal's reason, in the form `GetDeviceRemovedReason`
/// describes it.
pub(crate) fn reason() -> Option<String> {
    GLOBAL.reason()
}

/// `GetDeviceRemovedReason` as a line: `None` while the device lives. This
/// only asks the device; [`State::mark`] is the caller's job.
pub(crate) fn device_reason(device: &ID3D12Device) -> Option<String> {
    // SAFETY: a plain query on a live device.
    unsafe { device.GetDeviceRemovedReason() }
        .err()
        .map(|e| format!("{e} (0x{:08X})", e.code().0 as u32))
}

/// What a sliced wait ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitOutcome {
    Signalled,
    Removed,
}

/// Waits in `slice_ms` slices, checking for a removal between them.
///
/// `wait` returns true when the event was signalled (anything but
/// `WAIT_TIMEOUT`, as [`windows::Win32::System::Threading::WaitForSingleObject`]
/// reports it) and false on a timeout. `probe` is asked only after a
/// timeout, never after a signal; a reason marks the removal and ends the
/// wait. A removal already recorded ends it without calling either closure,
/// so no host call is made after [`gone`].
pub(crate) fn wait_in_slices(
    state: &State,
    slice_ms: u32,
    mut wait: impl FnMut(u32) -> bool,
    mut probe: impl FnMut() -> Option<String>,
) -> WaitOutcome {
    loop {
        if state.gone() {
            return WaitOutcome::Removed;
        }
        if wait(slice_ms) {
            return WaitOutcome::Signalled;
        }
        if let Some(reason) = probe() {
            state.mark(reason);
            return WaitOutcome::Removed;
        }
    }
}

/// Records the first removal seen on any path, with `reason`.
pub(crate) fn mark(reason: impl Into<String>) -> bool {
    GLOBAL.mark(reason)
}

/// Ends this thread without reporting: another thread has the one report
/// and is ending the process. A second crash report (or a second abort)
/// is what this avoids.
pub(crate) fn park_forever() -> ! {
    loop {
        std::thread::park();
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Short-circuits a submission or landing once a removal is known: the
/// caller enters the one failure path instead of touching the removed
/// device again.
pub(crate) fn stop_if_gone(what: &str) {
    if gone() {
        crate::host::fail(format_args!("{what}: the host GPU was removed"));
    }
}

/// `LARP_REMOVAL_MONITOR=0` (and the usual off spellings) turns the monitor
/// off. An absent or empty value keeps it on.
pub(crate) fn monitor_enabled(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()),
        Some(v) if matches!(v.as_str(), "0" | "off" | "false" | "no")
    )
}

fn monitor_enabled_from_env() -> bool {
    monitor_enabled(std::env::var("LARP_REMOVAL_MONITOR").ok().as_deref())
}

/// Starts the removal monitor for `host`, once in the process. Called after
/// the host is in its `OnceLock`, so the monitor's failure path can use the
/// existing [`crate::host::fail`] (which asks the host for DRED/Aftermath
/// context).
pub(crate) fn watch(host: &'static crate::host::Host) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    if !monitor_enabled_from_env() {
        tracing::info!(
            "device removal: monitor off (LARP_REMOVAL_MONITOR); waits still detect a removal in at most {} ms",
            WAIT_SLICE_MS
        );
        return;
    }
    let device = host.device.clone();
    let spawned = std::thread::Builder::new()
        .name("larp-removal-monitor".to_owned())
        .spawn(move || {
            let mut tick = 0u32;
            monitor_loop(
                &GLOBAL,
                MONITOR_INTERVAL,
                || {
                    if tick % SAMPLE_EVERY == 0 {
                        record_sample(host);
                    }
                    tick = tick.wrapping_add(1);
                    device_reason(&device)
                },
                |_| {
                    crate::host::fail(format_args!(
                        "host GPU device removed; the removal monitor saw it"
                    ))
                },
            )
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "device removal: no monitor thread");
    }
}

/// The monitor's loop, with the probe and the one report supplied by the
/// caller: tests drive it with a fake device. `report` is the failure path
/// (it must not return); [`crate::host::fail`] claims the one report
/// itself, so a removal recorded by another thread is still reported here
/// if that thread has not reported it yet, and an already-reported one
/// parks this thread.
fn monitor_loop(
    state: &State,
    interval: Duration,
    mut probe: impl FnMut() -> Option<String>,
    mut report: impl FnMut(&str),
) -> ! {
    loop {
        if let Some(reason) = state.reason() {
            report(&reason);
            // The failure path must not return; one that did would report
            // again on the next loop.
            park_forever();
        }
        if let Some(reason) = probe() {
            state.mark(reason);
            continue;
        }
        std::thread::sleep(interval);
    }
}

/// One second of the history ring.
struct Sample {
    at_us: u64,
    frame: u64,
    vram_used: u64,
    vram_budget: u64,
    shared_used: u64,
    shared_budget: u64,
    commit: u64,
    ahead: u64,
}

enum Entry {
    Sample(Sample),
    Removal { at_us: u64, reason: String },
}

/// The last two minutes of samples and the removal line.
#[derive(Default)]
struct History {
    entries: VecDeque<Entry>,
}

impl History {
    fn push(&mut self, entry: Entry) {
        if self.entries.len() >= RING_MOST {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// `target_us` is the removal's time, which the samples precede; a
    /// sample's line says how long before it it was taken.
    fn text(&self, target_us: u64) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            match entry {
                Entry::Sample(s) => {
                    let ms = target_us.saturating_sub(s.at_us) as f64 / 1000.0;
                    out.push_str(&format!(
                        "-{ms:>8.1} ms  frame {:>7}  vram {:>6}/{:<6} MB  shared {:>6}/{:<6} MB  \
                         commit {:>6} MB  submissions ahead {}\n",
                        s.frame,
                        s.vram_used >> 20,
                        s.vram_budget >> 20,
                        s.shared_used >> 20,
                        s.shared_budget >> 20,
                        s.commit >> 20,
                        s.ahead
                    ));
                }
                Entry::Removal { at_us, reason } => {
                    let ms = target_us.saturating_sub(*at_us) as f64 / 1000.0;
                    out.push_str(&format!("-{ms:>8.1} ms  removal: {reason}\n"));
                }
            }
        }
        out
    }
}

static HISTORY: Mutex<History> = Mutex::new(History { entries: VecDeque::new() });
static HISTORY_LOGGED: AtomicBool = AtomicBool::new(false);

fn record_sample(host: &crate::host::Host) {
    let [own, shared] = host.video_memory_groups().unwrap_or([[0; 4]; 2]);
    let (started, finished) = crate::host::submissions();
    let sample = Sample {
        at_us: crate::host::now_us(),
        frame: crate::frame::current(),
        vram_used: own[1],
        vram_budget: own[0],
        shared_used: shared[1],
        shared_budget: shared[0],
        commit: crate::host::private_bytes(),
        ahead: started.saturating_sub(finished),
    };
    HISTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Entry::Sample(sample));
}

/// Writes the ring and the removal line to the log, once. The failure path
/// calls this before the crash report; the lock is held only long enough
/// to copy the entries.
pub(crate) fn log_history_once(reason: &str) {
    if HISTORY_LOGGED.swap(true, Ordering::AcqRel) {
        return;
    }
    let at_us = GLOBAL.at_us();
    let at_us = if at_us == 0 { crate::host::now_us() } else { at_us };
    let text = {
        let mut history = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
        history.push(Entry::Removal {
            at_us,
            reason: reason.to_owned(),
        });
        history.text(at_us)
    };
    tracing::error!(
        "device removal: {}; the last two minutes, newest last:",
        reason
    );
    for line in text.lines() {
        tracing::error!("  {line}");
    }
    log_system_events();
}

/// Recent System events that commonly accompany a GPU removal. Read on
/// another thread with [`EVENTS_BUDGET`], so a slow or inaccessible log
/// never holds the failure path.
fn log_system_events() {
    let events = bounded_system_events(EVENTS_BUDGET, EVENTS_MOST);
    if events.is_empty() {
        tracing::error!(
            "device removal: no recent Windows System display/WHEA/driver events were read"
        );
        return;
    }
    tracing::error!("device removal: recent Windows System events, newest first:");
    for event in events {
        tracing::error!("  {event}");
    }
}

fn bounded_system_events(budget: Duration, limit: usize) -> Vec<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("larp-removal-events".to_owned())
        .spawn(move || {
            let _ = tx.send(query_system_events(limit));
        });
    match spawned {
        Ok(_) => rx.recv_timeout(budget).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// The System channel's Display 4101, WHEA and NVIDIA/AMD kernel-driver
/// events from the last five minutes, newest first. Best effort: any
/// failure reads as no events.
fn query_system_events(limit: usize) -> Vec<String> {
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
    };

    // A single System child predicate: the time window and the providers.
    // Display's 4101 is "the display driver stopped responding and has
    // recovered"; WHEA's 17-19 are corrected/fatal hardware errors;
    // nvlddmkm and amdkmpfd/amdkmdag report the driver's own resets.
    const XPATH: &str = "*[System[TimeCreated[timediff(@SystemTime) <= 300000] and \
        ((Provider[@Name='Display'] and EventID=4101) or \
        Provider[@Name='Microsoft-Windows-WHEA-Logger'] or \
        Provider[@Name='nvlddmkm'] or Provider[@Name='amdkmdag'])]]";
    let channel: Vec<u16> = "System".encode_utf16().chain(std::iter::once(0)).collect();
    let query: Vec<u16> = XPATH.encode_utf16().chain(std::iter::once(0)).collect();
    let mut out = Vec::new();
    // SAFETY: NUL-terminated channel and query strings; the event handles
    // are ours and are closed below.
    unsafe {
        let result = EvtQuery(
            0,
            channel.as_ptr(),
            query.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        );
        if result == 0 {
            return out;
        }
        let mut events = [0isize; 16];
        let mut returned = 0u32;
        let found = EvtNext(
            result,
            events.len() as u32,
            events.as_mut_ptr(),
            150,
            0,
            &mut returned,
        );
        if found != 0 {
            for &event in events.iter().take(returned as usize).take(limit) {
                if let Some(xml) = render_event(event) {
                    out.push(compact_event(&xml));
                }
                EvtClose(event);
            }
        }
        EvtClose(result);
    }
    out
}

/// XML text of an event handle.
unsafe fn render_event(event: isize) -> Option<String> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
    use windows_sys::Win32::System::EventLog::{EvtRender, EvtRenderEventXml};

    let mut used = 0u32;
    let mut properties = 0u32;
    // SAFETY: the caller passes a live event handle; the first call only
    // asks for the size.
    let sized = unsafe {
        EvtRender(
            0,
            event,
            EvtRenderEventXml,
            0,
            std::ptr::null_mut(),
            &mut used,
            &mut properties,
        )
    };
    if sized == 0 && unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    if used == 0 {
        return None;
    }
    // The render call's sizes are in bytes; UTF-16 code units are two.
    let mut buffer = vec![0u16; (used as usize).div_ceil(2) + 1];
    // SAFETY: a buffer of the size the runtime asked for, with room for a
    // terminator.
    let drawn = unsafe {
        EvtRender(
            0,
            event,
            EvtRenderEventXml,
            (buffer.len() * 2) as u32,
            buffer.as_mut_ptr().cast(),
            &mut used,
            &mut properties,
        )
    };
    if drawn == 0 {
        return None;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let at = text.find(start)? + start.len();
    let rest = &text[at..];
    let stop = rest.find(end)?;
    Some(&rest[..stop])
}

/// The event's `<Data>` text is what names the display or driver fault in
/// the report; the provider, ID and time alone say that an event happened,
/// not what it said.
fn data_text(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<Data") {
        let Some(open) = rest[at..].find('>') else { break };
        let after = &rest[at + open + 1..];
        let Some(end) = after.find("</Data>") else { break };
        if !out.is_empty() {
            out.push_str(" | ");
        }
        out.push_str(&after[..end]);
        rest = &after[end..];
        if out.len() > 600 {
            break;
        }
    }
    out.chars().take(600).collect()
}

fn compact_event(xml: &str) -> String {
    let time = between(xml, "SystemTime=\"", "\"").unwrap_or("?");
    let provider = between(xml, "<Provider Name=\"", "\"").unwrap_or("?");
    let id = between(xml, "<EventID>", "</EventID>").unwrap_or("?");
    let data = data_text(xml);
    if data.is_empty() {
        format!("{time} {provider} id {id}")
    } else {
        format!("{time} {provider} id {id}: {data}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn the_first_removal_keeps_its_reason_and_the_report_is_taken_once() {
        let state = State::new();
        assert!(!state.gone());
        assert!(state.mark("DXGI_ERROR_DEVICE_REMOVED (0x887A0005)"));
        assert!(!state.mark("a later reason"));
        assert!(state.gone());
        assert_eq!(
            state.reason().as_deref(),
            Some("DXGI_ERROR_DEVICE_REMOVED (0x887A0005)")
        );
        assert!(state.claim_report());
        assert!(!state.claim_report());
    }

    #[test]
    fn a_recorded_removal_short_circuits_a_wait_without_a_host_call() {
        let state = State::new();
        state.mark("fake removal");
        let mut waits = 0;
        let mut probes = 0;
        let outcome = wait_in_slices(
            &state,
            WAIT_SLICE_MS,
            |_| {
                waits += 1;
                false
            },
            || {
                probes += 1;
                Some("another reason".to_owned())
            },
        );
        assert_eq!(outcome, WaitOutcome::Removed);
        assert_eq!(waits, 0, "the event must not be waited on after a removal");
        assert_eq!(probes, 0, "the device must not be asked after a removal");
    }

    #[test]
    fn a_non_removal_wait_stays_until_the_event_is_signalled() {
        let state = State::new();
        let mut waits = 0;
        let mut probes = 0;
        let outcome = wait_in_slices(
            &state,
            WAIT_SLICE_MS,
            |_| {
                waits += 1;
                waits == 3
            },
            || {
                probes += 1;
                None
            },
        );
        assert_eq!(outcome, WaitOutcome::Signalled);
        assert_eq!(waits, 3, "three slices, then the signal");
        assert_eq!(probes, 2, "asked after the two timeouts only");
        assert!(!state.gone(), "a timeout is not a removal");
    }

    #[test]
    fn a_removal_found_by_a_slice_is_recorded_and_ends_the_wait() {
        let state = State::new();
        let mut waits = 0;
        let outcome = wait_in_slices(
            &state,
            WAIT_SLICE_MS,
            |_| {
                waits += 1;
                false
            },
            || Some("the driver reset the device".to_owned()),
        );
        assert_eq!(outcome, WaitOutcome::Removed);
        assert_eq!(waits, 1);
        assert!(state.gone());
        assert_eq!(state.reason().as_deref(), Some("the driver reset the device"));
    }

    #[test]
    fn the_monitor_probes_until_the_first_removal_and_reports_once() {
        let state = Arc::new(State::new());
        let probes = Arc::new(AtomicU32::new(0));
        let reports = Arc::new(AtomicU32::new(0));
        let (seen, said) = (probes.clone(), reports.clone());
        let thread = {
            let state = state.clone();
            std::thread::spawn(move || {
                monitor_loop(
                    &state,
                    Duration::ZERO,
                    || {
                        seen.fetch_add(1, Ordering::Relaxed);
                        Some("fake removal".to_owned())
                    },
                    |_| {
                        said.fetch_add(1, Ordering::Relaxed);
                        // Unwind without the panic hook's message: the join
                        // below is the assertion, not a test failure.
                        std::panic::resume_unwind(Box::new(
                            "the fake failure path ends the test thread",
                        ));
                    },
                )
            })
        };
        assert!(thread.join().is_err(), "the fake report ends the thread");
        assert_eq!(probes.load(Ordering::Relaxed), 1);
        assert_eq!(reports.load(Ordering::Relaxed), 1);
        assert!(state.gone());
        assert_eq!(state.reason().as_deref(), Some("fake removal"));
    }

    #[test]
    fn the_monitor_opt_out_reads_the_usual_spellings() {
        assert!(monitor_enabled(None), "unset keeps the monitor on");
        assert!(monitor_enabled(Some("")), "empty keeps the monitor on");
        assert!(monitor_enabled(Some("1")));
        for off in ["0", "off", "false", "no", " OFF "] {
            assert!(!monitor_enabled(Some(off)), "{off:?}");
        }
    }

    #[test]
    fn the_history_ring_keeps_the_removal_line_and_the_second_before_it() {
        let mut history = History::default();
        history.push(Entry::Sample(Sample {
            at_us: 1_000_000,
            frame: 10,
            vram_used: 9 << 20,
            vram_budget: 10 << 20,
            shared_used: 1 << 20,
            shared_budget: 16 << 20,
            commit: 20 << 20,
            ahead: 2,
        }));
        history.push(Entry::Removal {
            at_us: 2_000_000,
            reason: "DXGI_ERROR_DEVICE_REMOVED (0x887A0005)".to_owned(),
        });
        let text = history.text(2_000_000);
        assert!(text.contains("frame      10"), "{text}");
        assert!(text.contains("vram      9/10     MB"), "{text}");
        assert!(text.contains("submissions ahead 2"), "{text}");
        assert!(text.contains("removal: DXGI_ERROR_DEVICE_REMOVED"), "{text}");
        assert!(text.contains("-  1000.0 ms"), "{text}");
    }

    #[test]
    fn an_event_xml_keeps_the_provider_id_and_data() {
        let xml = "<Event><System><Provider Name=\"Display\"/><EventID>4101</EventID>\
            <TimeCreated SystemTime=\"2026-12-06T10:00:00.0000000Z\"/></System>\
            <EventData><Data>Display driver nvlddmkm stopped responding</Data></EventData></Event>";
        let text = compact_event(xml);
        assert!(text.contains("Display"), "{text}");
        assert!(text.contains("id 4101"), "{text}");
        assert!(text.contains("2026-12-06T10:00:00"), "{text}");
        assert!(text.contains("stopped responding"), "{text}");
    }
}
