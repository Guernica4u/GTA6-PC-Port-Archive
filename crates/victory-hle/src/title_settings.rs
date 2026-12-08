//! The title's live quality levels as its settings object holds them
//! (`VICTORY_TITLE_SETTINGS_PROBE`, on unless `0`): a line when they are
//! first there and whenever one changes, from a look every second, which
//! the overlay's menu also shows (`victory_gpu::overlay::feed`).
//!
//! With `VICTORY_TITLE_SETTINGS_EDIT` (on unless `0`) the menu can change them: the
//! title's settings update calls [`update_hook`] first
//! (`victory_loader::settings_hook`), which hands a copy of the current
//! settings with the levels chosen to the title's own request function, on
//! the title's thread; the update right after applies it as the title's
//! menu would. Otherwise this reads only.
//!
//! While an external upscaler answers (NVIDIA DLSS or AMD FSR,
//! `victory_gpu::overlay::taa`), the title's `taa` level is held at 0 -- no
//! TAA and no jitter, the upscaler does the temporal filtering -- unless the
//! user set that level (the overlay's menu, or `VICTORY_TITLE_QUALITY=taa=N`)
//! or `VICTORY_KEEP_GAME_TAA` keeps it. That change rides the same request as
//! the menu's, at the settings update or at a call of the title's into ours;
//! when the title puts another level back (its own menu, a settings file
//! reloaded) the probe asks for it again.
//!
//! Ported from gamingwithhomie/larp #518 (GPL-3.0-or-later).
//!
//! The enum members of the title's settings (`directionalShadowQuality`,
//! `volumetricsQuality`, ...) are not in `settings.xml`, so the log is the
//! only place that says which levels the console build runs at, and so
//! which values of `VICTORY_TITLE_QUALITY` (`victory_loader::title_quality`)
//! are lower. The object is found as the title's `GetCurrentSettings`
//! (+0x504c1c0) finds it: the manager at `[[+0xaad3ce0] + 8]`, whose virtual
//! function +0x48 (+0x5073a10) gives +0x848, and the collection at +0x450 of
//! that. The getter's bytes are compared first; another build of the title,
//! and the probe stays off and says so.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use victory_gpu::overlay::feed::TitleKnob;
use victory_gpu::overlay::taa;
use victory_loader::settings_hook;
use victory_loader::title_quality::{KNOBS, TITLE, name_of};

/// The manager's global and the virtual function the getter expects.
const MANAGER: usize = 0xaad_3ce0;
const SETTINGS_OF: usize = 0x507_3a10;
/// `lea rax, [rcx + 848h]`: what that function does.
const SETTINGS_OF_BYTES: [u8; 7] = [0x48, 0x8d, 0x81, 0x48, 0x08, 0x00, 0x00];
const COLLECTION: usize = 0x848 + 0x450;

/// `n` bytes at `address` of our own process, if they can be read.
pub(crate) fn peek(address: usize, n: usize) -> Option<u64> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if n > 8 || address == 0 {
        return None;
    }
    let mut value = [0u8; 8];
    // SAFETY: the kernel copies at most eight bytes into `value`, and fails
    // where there is nothing to read.
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), address as *const _, value.as_mut_ptr().cast(), n, std::ptr::null_mut())
    };
    (ok != 0).then(|| u64::from_le_bytes(value))
}

pub(crate) fn same_bytes(at: usize, bytes: &[u8]) -> bool {
    bytes.iter().enumerate().all(|(i, &b)| peek(at + i, 1) == Some(u64::from(b)))
}

/// The settings manager, if the title has made it: the global's holder, the
/// manager, its virtual function and the getter it holds.
fn manager(base: usize) -> Option<usize> {
    let manager_holder = peek(base + MANAGER, 8)? as usize;
    let manager = peek(manager_holder + 8, 8)? as usize;
    let vtable = peek(manager, 8)? as usize;
    let settings_of = peek(vtable + 0x48, 8)? as usize;
    (settings_of == base + SETTINGS_OF).then_some(manager)
}

/// The live collection, if the title has made its manager.
fn collection(base: usize) -> Option<usize> {
    manager(base).map(|manager| manager + COLLECTION)
}

/// The levels, in the order of [`KNOBS`].
fn levels(collection: usize) -> Option<Vec<u32>> {
    KNOBS.iter().map(|k| peek(collection + k.offset, 4).map(|v| v as u32)).collect()
}

/// `name=value` for each level.
fn describe(levels: &[u32]) -> String {
    KNOBS.iter().zip(levels).map(|(k, v)| format!("{}={v}", k.name)).collect::<Vec<_>>().join(", ")
}

/// Starts the probe for the image at `base`, unless switched off.
pub(crate) fn start(base: usize) {
    victory_gpu::overlay::feed::set_title_thread_point(title_thread_point);
    // A `taa` level VICTORY_TITLE_QUALITY asked for is the user's own choice:
    // the upscaler's bypass leaves it alone from here on (`taa`).
    if let Some(level) = victory_loader::title_quality::asked_taa() {
        taa::choose(level);
    }
    if base == 0 || std::env::var_os("VICTORY_TITLE_SETTINGS_PROBE").is_some_and(|v| v == "0") {
        return;
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("victory-title-settings".into()).spawn(move || run(base));
    });
}

fn run(base: usize) {
    if !same_bytes(base + TITLE.getter_at, TITLE.getter_head) || !same_bytes(base + SETTINGS_OF, &SETTINGS_OF_BYTES) {
        tracing::info!("title settings probe off: the title's getter is not the one expected (another build?)");
        return;
    }
    let mut last: Option<Vec<u32>> = None;
    let mut start: Option<Vec<u32>> = None;
    // One-shot startup apply of the Graphics menu's Low (Performance) preset
    // when `VICTORY_PERFORMANCE_MODE=1`.
    let mut applied_perf_mode = !performance_mode_on();
    // Consecutive 1-second polls where `listener_ready(base)` held true so
    // `Game Init` has finished populating all render-thread listener singletons.
    let mut ready_polls: u32 = 0;
    // The levels of VICTORY_TITLE_QUALITY, asked of the title's settings the
    // menu's way once the object is up AND the run has settled: the
    // settings-changed listener exists but its parts are made later still —
    // a request while the title still loads crashes it (`0xc0000005` inside
    // the listener, so a settle beats `listener_ready`), and a request during
    // the t=30-60s world stream-in collides with its render-target/commit
    // spike (one `os error 1450` fast-fail seen). 90s lands the apply at the
    // title menu, the proven-safe case. Ends when the levels read back as
    // asked or after three tries.
    let mut asked = victory_loader::title_quality::asked().map(|stores| (stores, 0u8, None));
    // Live spec drop: `%LOCALAPPDATA%\revictory\quality-live.txt`, re-read each
    // poll; a changed `name=value,...` is asked of the title's settings the same
    // way VICTORY_TITLE_QUALITY's levels are, so knob values can be applied
    // in-world without the menu (e.g. a bisect).
    let live_path = std::env::var_os("LOCALAPPDATA").map(|p| std::path::PathBuf::from(p).join("revictory").join("quality-live.txt"));
    let mut live_last = String::new();
    loop {
        // Once a second, for the overlay's menu.
        std::thread::sleep(Duration::from_secs(1));
        let Some(now) = collection(base).and_then(levels) else { continue };
        if listener_ready(base) {
            ready_polls = ready_polls.saturating_add(1);
        } else {
            ready_polls = 0;
        }
        enforce_taa(base, &now);
        // Before the settings are loaded the object is all zeros but for
        // what the constructor set: the first values that are not all zero
        // and hold still over two looks are the run's start.
        if start.is_none() && last.as_ref() == Some(&now) && now.iter().any(|&v| v != 0) {
            start = Some(now.clone());
        }
        if !applied_perf_mode {
            apply_performance_mode(base, &now, start.is_some(), ready_polls, &mut applied_perf_mode);
        }
        if let Some((stores, tries, up)) = asked.as_mut() {
            if up.is_none() && start.is_some() {
                *up = Some(std::time::Instant::now());
            }
            let settled = up.is_some_and(|t| t.elapsed() >= Duration::from_secs(90));
            if settled {
                if stores
                    .iter()
                    .all(|s| KNOBS.iter().position(|k| k.offset == s.offset).is_some_and(|i| now[i] == s.value))
                {
                    tracing::info!("quality: the levels VICTORY_TITLE_QUALITY asked for are live");
                    asked = None;
                } else if *tries >= 3 {
                    tracing::warn!("quality: the levels asked for did not take in three tries; the menu can set them (VICTORY_TITLE_QUALITY)");
                    asked = None;
                } else if listener_ready(base)
                    && matches!(settings_hook::hooked(), Some(Ok(())))
                    && !victory_gpu::overlay::feed::title_settings_pending()
                {
                    let changes: Vec<(&'static str, u32)> = stores.iter().map(|s| (name_of(s.offset), s.value)).collect();
                    tracing::info!(?changes, try = *tries + 1, "quality: the levels of VICTORY_TITLE_QUALITY asked of the title's settings");
                    victory_gpu::overlay::feed::request_title_settings_quiet(changes);
                    *tries += 1;
                }
            }
        }
        if let Some(path) = &live_path {
            if let Ok(spec) = std::fs::read_to_string(path) {
                if spec != live_last {
                    match victory_loader::title_quality::parse(spec.trim()) {
                        Ok(stores) => {
                            if listener_ready(base)
                                && matches!(settings_hook::hooked(), Some(Ok(())))
                                && !victory_gpu::overlay::feed::title_settings_pending()
                            {
                                let changes: Vec<(&'static str, u32)> =
                                    stores.iter().map(|s| (name_of(s.offset), s.value)).collect();
                                tracing::info!(?changes, "quality: the levels of quality-live.txt asked of the title's settings");
                                victory_gpu::overlay::feed::request_title_settings_quiet(changes);
                                live_last = spec;
                            }
                        }
                        Err(why) => {
                            tracing::warn!(%why, "quality: the spec in quality-live.txt is not one of the levels offered");
                            live_last = spec;
                        }
                    }
                }
            }
        }
        let at_start = start.as_deref().unwrap_or(&now);
        let knobs = KNOBS
            .iter()
            .zip(now.iter().zip(at_start))
            .map(|(k, (&value, &start))| TitleKnob { name: k.name, value, start, max: k.max })
            .collect();
        victory_gpu::overlay::feed::publish_title_settings(knobs, editable(), update_seen());
        check_expected(&now);
        if last.as_ref() != Some(&now) {
            if last.is_some() || now.iter().any(|&v| v != 0) {
                tracing::info!(levels = %describe(&now), "title settings: the live quality levels (VICTORY_TITLE_QUALITY can set them)");
            }
            last = Some(now);
        }
    }
}

/// Global pointer dereferenced without a null check (`[rax+0x13]`) by the
/// settings-changed listener at `+0x577d570` (`+0x577d590` loads this slot).
const SETTINGS_LISTENER_SINGLETON: usize = 0x07b9_7610;
/// `"radar"` TXD singleton loaded at `+0x577d44d` and dereferenced without a
/// null check (`[rsi+0xc68]`) at `+0x577d480` inside `+0x577d3c0`, downstream
/// of `SETTINGS_LISTENER_SINGLETON` in the boot init DAG (`+0x15ddc0f`).
const RADAR_TXD_SINGLETON: usize = 0x0861_5fe8;
/// Global pointer dereferenced without a null check by device-reset listener
/// `[35]` (`+0x22d38f0 -> +0x2a615a0`, at `+0x2a615de`) in `+0x75ddc18`.
const RESET_LISTENER_35_SINGLETON: usize = 0x07bc_7e78;
/// Boot init DAG pointer allocated by `+0x5bf0b10` and zeroed at `+0x21b8d30`
/// only after `+0x21b8bd0` drains every DAG init task for all ~48 listeners.
const BOOT_INIT_DAG: usize = 0x0984_4898;

fn listeners_initialized(read: impl Fn(usize) -> Option<u64>) -> bool {
    read(SETTINGS_LISTENER_SINGLETON).is_some_and(|p| p >= 0x1_0000)
        && read(RADAR_TXD_SINGLETON).is_some_and(|p| p >= 0x1_0000)
        && read(RESET_LISTENER_35_SINGLETON).is_some_and(|p| p >= 0x1_0000)
        && read(BOOT_INIT_DAG) == Some(0)
}

fn listener_ready(base: usize) -> bool {
    if base == 0 || !listeners_initialized(|rva| peek(base + rva, 8)) {
        return false;
    }
    let Some(render_ptr) = peek(base + RADAR_TXD_SINGLETON, 8) else {
        return false;
    };
    peek(render_ptr as usize + 0xc68, 8).is_some_and(|p| p >= 0x1_0000)
        && peek(render_ptr as usize + 0xc78, 8).is_some_and(|p| p >= 0x1_0000)
}

/// Whether launcher Performance mode (`VICTORY_PERFORMANCE_MODE=1`) is active,
/// requesting a one-shot startup apply of the Graphics menu's Low (Performance)
/// quality preset once the game's settings subsystem is ready.
fn performance_mode_on() -> bool {
    std::env::var("VICTORY_PERFORMANCE_MODE").is_ok_and(|v| v.trim() == "1")
}

/// Builds the knob changes for the Graphics menu's Low (`Performance`, tier 0)
/// preset against `now` (`directionalShadowQuality=1` = 1280 px Low; every
/// other non-`taa` knob `= 0`), skipping knobs already at their target value.
fn low_preset_changes(now: &[u32]) -> Vec<(&'static str, u32)> {
    let mut changes = Vec::new();
    for (k, &live) in KNOBS.iter().zip(now.iter()) {
        if k.name == taa::TAA {
            continue;
        }
        let target = if k.name == "directionalShadowQuality" { 1 } else { 0 };
        if live != target {
            changes.push((k.name, target));
        }
    }
    changes
}

/// Applies the Graphics menu's Low (Performance) preset once on startup when
/// `VICTORY_PERFORMANCE_MODE=1` is set, after initial settings have loaded and
/// the boot init DAG + render-thread settings-rebuild singletons have been
/// initialized for at least two consecutive polls (`ready_polls >= 2`).
fn apply_performance_mode(base: usize, now: &[u32], started: bool, ready_polls: u32, applied: &mut bool) {
    if *applied
        || !started
        || ready_polls < 2
        || !matches!(settings_hook::hooked(), Some(Ok(())))
        || !listener_ready(base)
        || UPDATE_CALLS.load(Relaxed) == 0
        || victory_gpu::overlay::feed::title_settings_pending()
    {
        return;
    }
    let changes = low_preset_changes(now);
    if !changes.is_empty() {
        tracing::info!(
            knobs = changes.len(),
            "title settings: Performance mode active; applying Low (Performance) graphics quality preset on startup"
        );
        victory_gpu::overlay::feed::request_title_settings_quiet(changes);
    }
    *applied = true;
}

/// Whether the settings manager holds an unapplied immediate (`+0xf40`,
/// `APPLY_FLAG`) or deferred device-reset (`+0x1638`, `DEFERRED_FLAG`) request.
/// Unreadable flags are treated as pending so we never race or overwrite one.
fn manager_flags_idle(read_u8: impl Fn(usize) -> Option<u8>) -> bool {
    read_u8(settings_hook::APPLY_FLAG) == Some(0) && read_u8(settings_hook::DEFERRED_FLAG) == Some(0)
}

fn manager_pending(manager: *mut u8) -> bool {
    let addr = manager as usize;
    addr == 0 || !manager_flags_idle(|offset| peek(addr + offset, 1).map(|v| v as u8))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct TaaAsk {
    live: u32,
    want: u32,
    at_ms: u64,
    rejected: bool,
    attempts: u8,
}

static LAST_TAA_ASK: Mutex<Option<TaaAsk>> = Mutex::new(None);
const TAA_RETRY_COOLDOWN_MS: u64 = 2_000;
const TAA_MAX_ATTEMPTS: u8 = 2;

/// Serializes `take` between `update_hook` and `title_thread_point` without
/// blocking on re-entrancy.
static TAKING: AtomicBool = AtomicBool::new(false);

struct TakingGuard;

impl Drop for TakingGuard {
    fn drop(&mut self) {
        TAKING.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn try_begin_taking() -> Option<TakingGuard> {
    TAKING
        .compare_exchange(false, true, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire)
        .ok()
        .map(|_| TakingGuard)
}

/// Decides whether the automatic TAA bypass/enforcement should ask for `want`
/// given the live `taa` level, pending manager state, and prior attempts.
fn next_auto_taa(live: u32, want: Option<u32>, pending: bool, now: u64, last: &mut Option<TaaAsk>) -> Option<u32> {
    let want = want?;
    if live == want {
        *last = None;
        return None;
    }
    if pending {
        return None;
    }
    if let Some(prev) = *last
        && prev.live == live
        && prev.want == want
        && (prev.rejected || prev.attempts >= TAA_MAX_ATTEMPTS || now.saturating_sub(prev.at_ms) < TAA_RETRY_COOLDOWN_MS)
    {
        return None;
    }
    Some(want)
}

fn record_auto_taa_ask(live: u32, want: u32, rejected: bool, now: u64, last: &mut Option<TaaAsk>) {
    let attempts = match *last {
        Some(prev) if prev.live == live && prev.want == want => prev.attempts.saturating_add(1),
        _ => 1,
    };
    *last = Some(TaaAsk { live, want, at_ms: now, rejected, attempts });
}

fn mark_auto_taa_rejected_if_pending(want: u32) {
    let mut last = LAST_TAA_ASK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(prev) = last.as_mut()
        && prev.want == want
    {
        prev.rejected = true;
    }
}

fn live_taa_in_manager(manager: *mut u8) -> Option<u32> {
    let offset = KNOBS.iter().find(|k| k.name == taa::TAA)?.offset;
    let at = manager as usize + settings_hook::CURRENT + settings_hook::COLLECTION + offset;
    peek(at, 4).map(|v| v as u32)
}

/// The title's TAA, held at the level the layer wants while an external
/// upscaler answers: when the title holds another level again (its own
/// menu, a settings file reloaded), and the game's settings update has gone
/// idle (`>= 1 s`), the layer's change is asked via the fallback queue.
fn enforce_taa(base: usize, now: &[u32]) {
    if !matches!(settings_hook::hooked(), Some(Ok(()))) || !listener_ready(base) {
        return;
    }
    let last_update = UPDATE_LAST_MS.load(Relaxed);
    if UPDATE_THREAD.load(Relaxed) == 0 || now_ms().saturating_sub(last_update) < 1000 {
        return;
    }
    let Some(mgr) = manager(base) else { return };
    if manager_pending(mgr as *mut u8) {
        return;
    }
    let Some(&live) = taa_index().and_then(|i| now.get(i)) else { return };
    let want = {
        let mut last = LAST_TAA_ASK.lock().unwrap_or_else(|e| e.into_inner());
        next_auto_taa(live, taa::forced_taa(), false, now_ms(), &mut last)
    };
    let Some(want) = want else { return };
    if victory_gpu::overlay::feed::title_settings_pending() {
        return;
    }
    record_auto_taa_ask(live, want, false, now_ms(), &mut LAST_TAA_ASK.lock().unwrap_or_else(|e| e.into_inner()));
    tracing::info!(live, want, "title settings: the title's TAA is not the level the layer wants; its own settings request is asked for it");
    victory_gpu::overlay::feed::request_title_settings_quiet(vec![(taa::TAA, want)]);
}

/// The `taa` member's place in [`KNOBS`].
fn taa_index() -> Option<usize> {
    KNOBS.iter().position(|k| k.name == taa::TAA)
}

/// The `(live, wanted)` `taa` transition the layer wants the title to make,
/// read from the current settings wrapper on the update thread.
fn taa_wanted(manager: *mut u8) -> Option<(u32, u32)> {
    let want = taa::forced_taa()?;
    let live = live_taa_in_manager(manager)?;
    let pending = manager_pending(manager);
    let mut last = LAST_TAA_ASK.lock().unwrap_or_else(|e| e.into_inner());
    next_auto_taa(live, Some(want), pending, now_ms(), &mut last).map(|w| (live, w))
}

/// The changes to ask of the title's settings: the menu's, plus the `taa`
/// level the layer wants when the menu did not ask for one (the bypass).
fn with_taa(mut changes: Vec<(&'static str, u32)>, wanted: Option<u32>) -> Vec<(&'static str, u32)> {
    if let Some(want) = wanted
        && !changes.iter().any(|(name, _)| *name == taa::TAA)
    {
        changes.push((taa::TAA, want));
    }
    changes
}

/// Whether the overlay's menu can change the levels, or why not.
fn editable() -> Result<(), String> {
    match settings_hook::hooked() {
        Some(Ok(())) => Ok(()),
        Some(Err(why)) => Err(format!("Read-only: {why}.")),
        None => Err("Read-only: VICTORY_TITLE_SETTINGS_EDIT=0 at launch. Start the game without it to change these here (the game applies them itself).".to_owned()),
    }
}

/// Milliseconds since the first look (a clock for the update's last call).
fn now_ms() -> u64 {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    START.elapsed().as_millis() as u64 + 1
}

pub(crate) fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// The game's settings update as our hook saw it: calls, when the last was
/// ([`now_ms`]; 0: never) and on which thread.
static UPDATE_CALLS: AtomicU64 = AtomicU64::new(0);
static UPDATE_LAST_MS: AtomicU64 = AtomicU64::new(0);
static UPDATE_THREAD: AtomicU32 = AtomicU32::new(0);

/// The calls so far and seconds since the last (`None`: none yet).
fn update_seen() -> (u64, Option<f32>) {
    let last = UPDATE_LAST_MS.load(Relaxed);
    (UPDATE_CALLS.load(Relaxed), (last != 0).then(|| now_ms().saturating_sub(last) as f32 / 1000.0))
}

/// The levels a request set, to be read back: when, and name and value.
static EXPECTED: Mutex<Option<(std::time::Instant, Vec<(&'static str, u32)>)>> = Mutex::new(None);

/// How a request was taken.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Path {
    /// By the game's settings update, which applies it right after.
    Update,
    /// By our fallback on the thread the update ran on, which applies it as
    /// the update would.
    Fallback,
}

/// The title's settings update calls this first, on the title's thread
/// (`victory_loader::settings_hook`, with `VICTORY_TITLE_SETTINGS_EDIT`, on
/// unless `0`): it is counted (for the menu and the log), and when the
/// overlay's menu has asked for levels -- or the layer's TAA bypass wants a
/// level of its own (`taa`) -- a copy of the current settings with them goes
/// to the title's own request function, which the update right after applies
/// (and its listeners remake what depends on them).
pub extern "system" fn update_hook(manager: *mut u8) {
    let calls = UPDATE_CALLS.fetch_add(1, Relaxed) + 1;
    UPDATE_LAST_MS.store(now_ms(), Relaxed);
    if calls == 1 || UPDATE_THREAD.load(Relaxed) == 0 {
        let thread = thread_id();
        UPDATE_THREAD.store(thread, Relaxed);
        tracing::info!(thread, "title settings: the game's settings update runs (its first call seen)");
    }
    // The Cheats tab's waiting clicks and automated benchmark ops: this is the game's update thread.
    #[cfg(target_arch = "x86_64")]
    {
        crate::title_cheats::update_point();
        crate::bench::update_point();
    }
    let Some(base) = crate::runtime::main_image() else { return };
    // Never fire a settings request (manual or automatic TAA) until the boot
    // init DAG has drained and all ~48 device-reset listeners' singletons are
    // live, or while the manager already has an immediate/deferred request
    // waiting to apply (`APPLY_FLAG` `+0x2488` / `DEFERRED_FLAG` `+0x248b`).
    if !listener_ready(base) || manager_pending(manager) {
        return;
    }
    let Some(_guard) = try_begin_taking() else { return };
    let asked = if victory_gpu::overlay::feed::title_settings_pending() {
        victory_gpu::overlay::feed::take_title_settings_request().unwrap_or_default()
    } else {
        Vec::new()
    };
    let explicit_taa = asked.iter().any(|(name, _)| *name == taa::TAA);
    let taa_auto = if explicit_taa { None } else { taa_wanted(manager) };
    let changes = with_taa(asked, taa_auto.map(|(_, want)| want));
    if changes.is_empty() {
        return;
    }
    let changed = take(base, manager, &changes, Path::Update);
    if let Some((live, want)) = taa_auto {
        let rejected = !matches!(changed, Ok(true));
        record_auto_taa_ask(live, want, rejected, now_ms(), &mut LAST_TAA_ASK.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

/// The title called into our layer (`overlay::feed::title_thread_point`,
/// only with a request waiting): if the game's settings update has not run
/// for a second while the request has waited 1.5 s, and this is the thread
/// it last ran on, the request is made here and applied as the update
/// would (`VICTORY_TITLE_SETTINGS_FALLBACK`, on unless `0`). Otherwise the
/// menu says what it waits for.
fn title_thread_point() {
    let thread = UPDATE_THREAD.load(Relaxed);
    let since_update = now_ms().saturating_sub(UPDATE_LAST_MS.load(Relaxed));
    let waited = victory_gpu::overlay::feed::title_settings_request_age().unwrap_or_default();
    // The menu's "Apply" / "Force apply": on whichever of the title's threads
    // calls first (its frame wait or input reading), as long as the update is
    // not actively running right now.
    let forced = victory_gpu::overlay::feed::title_settings_forced();
    if forced {
        if thread == 0 || since_update < 200 {
            return;
        }
    } else if thread == 0 || thread != thread_id() || since_update < 1000 || waited < Duration::from_millis(1500) {
        return;
    }
    static SAID: AtomicBool = AtomicBool::new(false);
    let fallback = std::env::var_os("VICTORY_TITLE_SETTINGS_FALLBACK").is_none_or(|v| v != "0");
    if !fallback || !settings_hook::apply_requested_known() {
        if !SAID.swap(true, Relaxed) {
            tracing::info!(since_update_s = since_update / 1000, fallback, "title settings: a change waits; the game's settings update has not run lately");
        }
        return;
    }
    let Some(base) = crate::runtime::main_image() else { return };
    let Some(manager) = peek(base + MANAGER, 8).and_then(|holder| peek(holder as usize + 8, 8)) else {
        return;
    };
    let manager = manager as usize as *mut u8;
    if !listener_ready(base) || manager_pending(manager) {
        return;
    }
    let Some(_guard) = try_begin_taking() else { return };
    let Some(changes) = victory_gpu::overlay::feed::take_title_settings_request() else {
        return;
    };
    tracing::info!(thread, on = thread_id(), forced, since_update_s = since_update / 1000, "title settings: the game's settings update has not run lately; the change is made at a call of the title's into ours");
    let changed = take(base, manager, &changes, Path::Fallback);
    if !matches!(changed, Ok(true))
        && let Some(&(_, want)) = changes.iter().find(|(name, _)| *name == taa::TAA)
    {
        mark_auto_taa_rejected_if_pending(want);
    }
}

/// Makes the request (and, on the fallback, the apply) and says what came
/// of it. Returns `Ok(changed)` when the title's request function ran.
fn take(base: usize, manager: *mut u8, changes: &[(&'static str, u32)], path: Path) -> Result<bool, ()> {
    use victory_gpu::overlay::feed::{Outcome, title_settings_outcome};
    // (A panic must not unwind into the title's code.)
    let done = std::panic::catch_unwind(|| {
        let (what, changed) = request(base, manager, changes)?;
        if path == Path::Fallback {
            apply_requested(base, manager, !changed)?;
        }
        Ok::<_, String>((what, changed))
    })
    .unwrap_or_else(|_| Err("a panic in our code".to_owned()));
    let by = match path {
        Path::Update => "the game's settings update",
        Path::Fallback => "our forced apply",
    };
    match done {
        Ok((what, true)) => {
            let set: Vec<(&'static str, u32)> = changes.to_vec();
            *EXPECTED.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), set));
            tracing::info!(levels = %what, by, "menu: the title's quality levels asked of its settings request; reading them back");
            title_settings_outcome(Outcome::Waiting, format!("Taken by {by}: {what}; reading the levels back."));
            Ok(true)
        }
        Ok((what, false)) => {
            tracing::info!(levels = %what, by, "menu: the title's settings request saw no change (forced apply ran)");
            title_settings_outcome(Outcome::Applied, format!("Applied ({what})."));
            Ok(false)
        }
        Err(why) => {
            tracing::warn!(why, by, "title settings: the menu's levels not asked of the title");
            title_settings_outcome(Outcome::Refused, format!("Not applied: {why}."));
            Err(())
        }
    }
}

/// What the update does with +0x2488 set: apply +0xf40 (unless a deferred
/// apply waits), then clear the flag. When `force_now` is true (user clicked
/// Apply with no new delta), still invokes the apply routine directly.
fn apply_requested(base: usize, manager: *mut u8, force_now: bool) -> Result<(), String> {
    // SAFETY: the manager's flags, on the thread its update runs on.
    let flagged = unsafe { manager.add(settings_hook::APPLY_FLAG).read() } != 0;
    if !flagged && !force_now {
        // A change that waits for the deferred apply: the game's own.
        return Ok(());
    }
    type Apply = unsafe extern "system" fn(*mut u8);
    // SAFETY: the function the update calls (its bytes compared at load),
    // with the manager, on the thread the update last ran on.
    unsafe {
        let apply: Apply = std::mem::transmute::<usize, Apply>(base + settings_hook::APPLY_REQUESTED_AT);
        apply(manager);
        manager.add(settings_hook::APPLY_FLAG).write(0);
    }
    Ok(())
}

/// After a request: whether the levels read back hold what it set, at
/// least 1.5 s on (the probe's look, once a second).
fn check_expected(now: &[u32]) {
    use victory_gpu::overlay::feed::{Outcome, title_settings_outcome};
    let mut expected = EXPECTED.lock().unwrap_or_else(|e| e.into_inner());
    let Some((at, set)) = expected.as_ref() else { return };
    if at.elapsed() < Duration::from_millis(1500) {
        return;
    }
    let mut held = Vec::new();
    let mut lost = Vec::new();
    for (name, value) in set {
        let Some(i) = KNOBS.iter().position(|k| k.name == *name) else { continue };
        let live = now.get(i).copied().unwrap_or(u32::MAX);
        if live == *value {
            held.push(format!("{name} {value}"));
        } else {
            lost.push(format!("{name} is {live}, not {value}"));
        }
    }
    if lost.is_empty() {
        tracing::info!(levels = %held.join(", "), "title settings: the levels asked for hold");
        title_settings_outcome(Outcome::Applied, format!("Applied: {}.", held.join(", ")));
    } else {
        tracing::warn!(lost = %lost.join(", "), "title settings: the levels asked for do not hold (the game put them back, or has not applied them)");
        title_settings_outcome(Outcome::Refused, format!("The game did not keep them: {}.", lost.join(", ")));
    }
    *expected = None;
}

/// The settings wrapper as the title's request takes it.
#[repr(C, align(16))]
struct Wrapper([u8; settings_hook::WRAPPER_LEN.next_multiple_of(16)]);

/// Asks the title of the image at `base` for `changes` through the request
/// of `manager`, on the thread of its settings update.
fn request(base: usize, manager: *mut u8, changes: &[(&'static str, u32)]) -> Result<(String, bool), String> {
    // The manager is the one the request belongs to: its vtable's slot holds
    // the request's thunk (compared at load with the request itself).
    let vtable = peek(manager as usize, 8).ok_or("the manager cannot be read")? as usize;
    if vtable != base + settings_hook::VTABLE_AT
        || peek(vtable + settings_hook::REQUEST_SLOT, 8) != Some((base + settings_hook::TITLE.thunk_at) as u64)
    {
        return Err("the settings manager is not the one expected".to_owned());
    }
    let mut wrapper = Box::new(Wrapper([0; settings_hook::WRAPPER_LEN.next_multiple_of(16)]));
    let mut said = Vec::new();
    // SAFETY: the title's current settings wrapper, on the title's thread
    // inside its own settings update (nothing changes it meanwhile); our
    // copy is as long; each level is a 4-byte member inside it.
    unsafe {
        std::ptr::copy_nonoverlapping(manager.add(settings_hook::CURRENT), wrapper.0.as_mut_ptr(), settings_hook::WRAPPER_LEN);
        for (name, value) in changes {
            let Some(knob) = KNOBS.iter().find(|k| k.name == *name) else { continue };
            if *value > knob.max {
                continue;
            }
            let at = settings_hook::COLLECTION + knob.offset;
            let was = wrapper.0.as_ptr().add(at).cast::<u32>().read();
            wrapper.0.as_mut_ptr().add(at).cast::<u32>().write(*value);
            said.push(format!("{name} {was} -> {value}"));
        }
    }
    if said.is_empty() {
        return Ok(("nothing to apply".to_owned(), false));
    }
    type Request = unsafe extern "system" fn(*mut u8, *const u8) -> u8;
    // SAFETY: the title's request function (its bytes compared at load), as
    // its vtable calls it: the manager and a settings wrapper, on the thread
    // that updates the settings. It copies what it needs (by value).
    let changed = unsafe {
        let request: Request = std::mem::transmute::<usize, Request>(base + settings_hook::TITLE.request_at);
        request(manager, wrapper.0.as_ptr()) & 1 != 0
    };
    Ok((said.join(", "), changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_described_by_name() {
        let levels: Vec<u32> = (0..KNOBS.len() as u32).collect();
        let line = describe(&levels);
        assert!(line.starts_with("ambientLightingQuality=0, directionalShadowQuality=1"));
        assert_eq!(line.matches('=').count(), KNOBS.len());
    }

    #[test]
    fn the_taa_bypass_joins_the_menus_changes() {
        // The layer's 0 is added beside the menu's other levels...
        assert_eq!(with_taa(vec![("localShadowQuality", 3)], Some(0)), vec![("localShadowQuality", 3), ("taa", 0)]);
        // ...and never over the user's own taa level.
        assert_eq!(with_taa(vec![("taa", 2)], Some(0)), vec![("taa", 2)]);
        // Nothing wanted (the title's own upscaler, or the opt-out): nothing added.
        assert_eq!(with_taa(vec![("hairQuality", 1)], None), vec![("hairQuality", 1)]);
        assert!(with_taa(Vec::new(), None).is_empty());
        // The bypass alone is a change of the layer's.
        assert_eq!(with_taa(Vec::new(), Some(0)), vec![("taa", 0)]);
        assert_eq!(KNOBS[taa_index().unwrap()].offset, 0x7c);
    }

    #[test]
    fn performance_mode_low_preset_matches_graphics_menu_tier_zero() {
        // Starting from all High (2): directionalShadowQuality -> 1 (1280px Low),
        // every other non-TAA knob -> 0, and `taa` is never touched.
        let high = vec![2u32; KNOBS.len()];
        let changes = low_preset_changes(&high);
        assert_eq!(changes.len(), KNOBS.len() - 1);
        assert!(!changes.iter().any(|(name, _)| *name == taa::TAA));
        assert!(changes.contains(&("directionalShadowQuality", 1)));
        for &(name, val) in &changes {
            if name == "directionalShadowQuality" {
                assert_eq!(val, 1);
            } else {
                assert_eq!(val, 0, "{name} should target 0 in Low preset");
            }
        }
        // Already at Low preset: produces zero redundant changes.
        let mut already_low = vec![0u32; KNOBS.len()];
        let dir_idx = KNOBS.iter().position(|k| k.name == "directionalShadowQuality").unwrap();
        already_low[dir_idx] = 1;
        assert!(low_preset_changes(&already_low).is_empty());
    }

    /// The request goes to the title's function with the manager and a copy
    /// of the current settings holding the levels asked for, the current
    /// ones untouched; a manager of another vtable is refused. On a fake
    /// image: a "request" at the request's place that keeps what it got.
    #[test]
    fn the_request_gets_a_changed_copy() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        let shadow = KNOBS.iter().find(|k| k.name == "directionalShadowQuality").unwrap().offset;
        let tiles = KNOBS.iter().find(|k| k.name == "localShadowQuality").unwrap().offset;
        let at = |o: usize| (settings_hook::COLLECTION + o) as u32;
        // mov eax, [rdx+shadow] ; mov [rcx+10h], eax ; mov eax, [rdx+tiles] ;
        // mov [rcx+14h], eax ; mov [rcx+18h], rdx ; mov byte [rcx+2488h], 1 ;
        // mov al, 1 ; ret (the flag as the real one sets it)
        let mut code = vec![0x8b, 0x82];
        code.extend(at(shadow).to_le_bytes());
        code.extend([0x89, 0x41, 0x10, 0x8b, 0x82]);
        code.extend(at(tiles).to_le_bytes());
        code.extend([0x89, 0x41, 0x14, 0x48, 0x89, 0x51, 0x18, 0xc6, 0x81, 0x88, 0x24, 0x00, 0x00, 0x01, 0xb0, 0x01, 0xc3]);
        // The apply of a requested change: mov dword [rcx+20h], 5ah ; ret.
        let apply = [0xc7, 0x41, 0x20, 0x5a, 0x00, 0x00, 0x00, 0xc3];
        // SAFETY: memory of our own: reserved, the pages used committed,
        // written and run inside it.
        unsafe {
            let size = settings_hook::VTABLE_AT + 0x1000;
            let base = VirtualAlloc(std::ptr::null(), size, MEM_RESERVE, PAGE_READWRITE) as usize;
            assert_ne!(base, 0);
            let request_page = (base + settings_hook::TITLE.request_at) & !0xfff;
            assert_ne!(VirtualAlloc(request_page as *const _, 0x3000, MEM_COMMIT, PAGE_EXECUTE_READWRITE), std::ptr::null_mut());
            std::ptr::copy_nonoverlapping(apply.as_ptr(), (base + settings_hook::APPLY_REQUESTED_AT) as *mut u8, apply.len());
            let vtable = base + settings_hook::VTABLE_AT;
            assert_ne!(VirtualAlloc(vtable as *const _, 0x1000, MEM_COMMIT, PAGE_READWRITE), std::ptr::null_mut());
            std::ptr::copy_nonoverlapping(code.as_ptr(), (base + settings_hook::TITLE.request_at) as *mut u8, code.len());
            ((vtable + settings_hook::REQUEST_SLOT) as *mut usize).write(base + settings_hook::TITLE.thunk_at);
            let mut manager = vec![0u8; 0x3000];
            let m = manager.as_mut_ptr();
            (m as *mut usize).write(vtable);
            let current = m.add(settings_hook::CURRENT + settings_hook::COLLECTION);
            current.add(shadow).cast::<u32>().write(0);
            current.add(tiles).cast::<u32>().write(2);
            let said = request(base, m, &[("directionalShadowQuality", 3), ("noSuchLevel", 1), ("localShadowQuality", 9)]).unwrap();
            assert_eq!(said, ("directionalShadowQuality 0 -> 3".to_owned(), true));
            // The copy had the new level and the old one where the value was
            // refused; the current settings are as they were.
            assert_eq!(m.add(0x10).cast::<u32>().read(), 3);
            assert_eq!(m.add(0x14).cast::<u32>().read(), 2);
            assert_ne!(m.add(0x18).cast::<usize>().read(), m as usize + settings_hook::CURRENT);
            assert_eq!(m.add(0x18).cast::<usize>().read() % 16, 0);
            assert_eq!(current.add(shadow).cast::<u32>().read(), 0);
            // Another object: refused, nothing called.
            m.add(0x10).cast::<u32>().write(0);
            (m as *mut usize).write(vtable + 8);
            assert!(request(base, m, &[("directionalShadowQuality", 3)]).is_err());
            assert_eq!(m.add(0x10).cast::<u32>().read(), 0);
            (m as *mut usize).write(vtable);
            // Taken by the update: the request sets the flag, the update
            // applies it after (not we).
            let flag = m.add(settings_hook::APPLY_FLAG);
            flag.write(0);
            assert_eq!(take(base, m, &[("directionalShadowQuality", 2)], Path::Update), Ok(true));
            assert_eq!((flag.read(), m.add(0x20).cast::<u32>().read()), (1, 0));
            // Taken by the fallback: applied as the update would, the flag
            // cleared.
            flag.write(0);
            assert_eq!(take(base, m, &[("directionalShadowQuality", 1)], Path::Fallback), Ok(true));
            assert_eq!(m.add(0x10).cast::<u32>().read(), 1);
            assert_eq!((flag.read(), m.add(0x20).cast::<u32>().read()), (0, 0x5a));
            // A change the request leaves for the deferred apply (no flag):
            // not applied unless `force_now` is true.
            m.add(0x20).cast::<u32>().write(0);
            assert!(apply_requested(base, m, false).is_ok());
            assert_eq!(m.add(0x20).cast::<u32>().read(), 0);
            assert!(apply_requested(base, m, true).is_ok());
            assert_eq!(m.add(0x20).cast::<u32>().read(), 0x5a);
            VirtualFree(base as *mut _, 0, MEM_RELEASE);
        }
    }

    #[test]
    fn listener_readiness_requires_all_singletons_and_drained_boot_dag() {
        let ready = |rva| match rva {
            SETTINGS_LISTENER_SINGLETON | RADAR_TXD_SINGLETON | RESET_LISTENER_35_SINGLETON => Some(0x2000_0000),
            BOOT_INIT_DAG => Some(0),
            _ => None,
        };
        assert!(listeners_initialized(ready));

        // Any missing singleton or non-zero boot DAG pointer blocks requests.
        for missing in [SETTINGS_LISTENER_SINGLETON, RADAR_TXD_SINGLETON, RESET_LISTENER_35_SINGLETON] {
            assert!(!listeners_initialized(|rva| if rva == missing { Some(0) } else { ready(rva) }));
            assert!(!listeners_initialized(|rva| if rva == missing { Some(0xffff) } else { ready(rva) }));
            assert!(!listeners_initialized(|rva| if rva == missing { None } else { ready(rva) }));
        }
        assert!(!listeners_initialized(|rva| if rva == BOOT_INIT_DAG { Some(0x2000_1234) } else { ready(rva) }));
        assert!(!listeners_initialized(|rva| if rva == BOOT_INIT_DAG { None } else { ready(rva) }));
        assert!(!listener_ready(0));
    }

    #[test]
    fn manager_pending_checks_apply_and_deferred_flags() {
        assert!(manager_flags_idle(|_| Some(0)));
        assert!(!manager_flags_idle(|o| Some(u8::from(o == settings_hook::APPLY_FLAG))));
        assert!(!manager_flags_idle(|o| Some(u8::from(o == settings_hook::DEFERRED_FLAG))));
        assert!(!manager_flags_idle(|o| (o != settings_hook::DEFERRED_FLAG).then_some(0)));

        let mut buf = vec![0u8; 0x2500];
        let ptr = buf.as_mut_ptr();
        assert!(!manager_pending(ptr));
        assert!(manager_pending(std::ptr::null_mut()));
        buf[settings_hook::DEFERRED_FLAG] = 1;
        assert!(manager_pending(ptr));
        buf[settings_hook::DEFERRED_FLAG] = 0;
        buf[settings_hook::APPLY_FLAG] = 1;
        assert!(manager_pending(ptr));
    }

    #[test]
    fn auto_taa_request_is_deduplicated_while_pending_and_resets_when_applied() {
        let mut last = None;
        // First transition 2 -> 0 is requested once.
        assert_eq!(next_auto_taa(2, Some(0), false, 1000, &mut last), Some(0));
        record_auto_taa_ask(2, 0, false, 1000, &mut last);

        // While DEFERRED_FLAG / APPLY_FLAG is set, never re-request.
        assert_eq!(next_auto_taa(2, Some(0), true, 1005, &mut last), None);
        assert_eq!(next_auto_taa(2, Some(0), true, 5000, &mut last), None);

        // Even if flags cleared early before CURRENT updated, wait cooldown.
        assert_eq!(next_auto_taa(2, Some(0), false, 1500, &mut last), None);

        // After cooldown, one retry is allowed if still unapplied...
        assert_eq!(next_auto_taa(2, Some(0), false, 3000, &mut last), Some(0));
        record_auto_taa_ask(2, 0, false, 3000, &mut last);
        // ...then capped so a stubborn title cannot loop.
        assert_eq!(next_auto_taa(2, Some(0), false, 10000, &mut last), None);

        // Once the title commits taa=0, state resets cleanly so a later reload
        // putting taa=2 back is caught again.
        assert_eq!(next_auto_taa(0, Some(0), false, 3050, &mut last), None);
        assert!(last.is_none());
        assert_eq!(next_auto_taa(2, Some(0), false, 3100, &mut last), Some(0));

        // A rejected request stops immediately without retry.
        record_auto_taa_ask(2, 0, true, 3100, &mut last);
        assert_eq!(next_auto_taa(2, Some(0), false, 99999, &mut last), None);
    }
}
