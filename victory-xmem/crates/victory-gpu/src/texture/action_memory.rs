//! Optional accounting for the existing moving scene. A changed descriptor
//! is not necessarily an upload (old host copy, a view already tabled, etc.).
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ACTION_MEMORY").is_some_and(|v| v == "1"))
}

// A whole 1s bin of work, not a sample of the rate-limited warnings.
// changed, first stamp unknown, notified, same host copy, ahead, tabled,
// staged bytes, recording usec, refresh usec and bytes, copies, fault poll usec.
static COUNTS: [AtomicU64; 12] = [const { AtomicU64::new(0) }; 12];
pub(crate) fn add(n: usize, v: u64) {
    COUNTS[n].fetch_add(v, Relaxed);
}

pub(crate) struct Changed(crate::clock::Instant);
impl Changed {
    pub(crate) fn new(pending: bool, notified: bool) -> Self {
        add(0, 1);
        add(1, pending as u64);
        add(2, notified as u64);
        Self(crate::clock::Instant::now())
    }
}
impl Drop for Changed {
    fn drop(&mut self) {
        add(7, self.0.elapsed().as_micros() as u64);
    }
}

pub(crate) fn fault(page: u64) {
    if !on() {
        return;
    }
    static SEEN: OnceLock<Mutex<std::collections::HashSet<u64>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if seen.len() >= 128 || !seen.insert(page) {
        return;
    }
    drop(seen);
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let at = page * 65536;
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } != 0;
    tracing::info!(addr=format_args!("{at:#x}"),ok,base=?m.BaseAddress,reservation=?m.AllocationBase,state=format_args!("{:#x}",m.State),prot=format_args!("{:#x}",m.Protect),span=m.RegionSize,
        shown=crate::inplace::shown_bytes(at as usize,65536),um=crate::um::holds(at as usize,65536),mirror=crate::um::covers(at,65536),buffer=?crate::shadow::in_buffer(at,1),card=crate::um::touches_card(at as usize,65536),"first unresolved shader page, backing");
}

pub(crate) fn line() {
    if !on() {
        return;
    }
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let old = LAST.load(Relaxed);
    if now < old + 1000 || LAST.compare_exchange(old, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let counts = COUNTS.each_ref().map(|v| v.swap(0, Relaxed));
    tracing::info!(
        frame = crate::frame::current(),
        ?counts,
        "indexed rechecks and shader fault poll per interval"
    );
}

pub(crate) fn room_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_ROOM_TIMING").is_some_and(|v| v == "1" || v == "sum")
    })
}

fn room_sum() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ROOM_TIMING").is_some_and(|v| v == "sum"))
}

pub(crate) struct Pass {
    start: crate::clock::Instant,
    frame: u64,
    pub(crate) full: bool,
    pub(crate) refused: u64,
    pub(crate) due: usize,
    pub(crate) reused: u32,
    pub(crate) bake: bool,
    pub(crate) admitted: [u32; 3],
    #[cfg(feature = "diagnostics")]
    cpu: (u64, u64),
    ns: [u64; PHASES],
    calls: [u32; PHASES],
}
impl Pass {
    pub(crate) fn start() -> Option<Self> {
        room_on().then(|| Self {
            start: crate::clock::Instant::now(),
            frame: crate::frame::current(),
            full: false,
            refused: 0,
            due: 0,
            reused: 0,
            bake: super::BAKING.get(),
            admitted: [0; 3],
            ns: [0; PHASES],
            calls: [0; PHASES],
            #[cfg(feature = "diagnostics")]
            cpu: crate::copystat::thread_times(),
        })
    }
}
/// The phases of a pass over textures picked by index ([`phase`]).
pub(crate) const PHASES: usize = 11;

/// Since the last frame line, the microseconds of each phase below over all
/// passes, and the longest single call of each: always, for the frame line
/// (`picked_textures`); per pass as well with `VICTORY_ROOM_TIMING`.
pub(crate) static PHASE_US: [std::sync::atomic::AtomicU64; PHASES] =
    [const { std::sync::atomic::AtomicU64::new(0) }; PHASES];
pub(crate) static PHASE_LONGEST_US: [std::sync::atomic::AtomicU64; PHASES] =
    [const { std::sync::atomic::AtomicU64::new(0) }; PHASES];

/// Since the last frame line, the longest wait, in microseconds, to take
/// the locks the view phases (3, 9, 10) take: the map of placed textures
/// (`crate::resource::texture_at`), a host slot's (`HostHeap::mirror`), a
/// host copy's (`crate::resource::host_resource`); and the table of title
/// textures (`crate::resource::textures`, which the sweep holds while it
/// walks). Their longest calls took 10 to 25 ms where making a host copy
/// takes some 14 µs (run `play-20261201-221810`).
pub(crate) static LOCK_WAIT_LONGEST_US: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Takes `lock` and notes the wait as [`LOCK_WAIT_LONGEST_US`]`[which]`.
pub(crate) fn lock_timed<T>(
    lock: &std::sync::Mutex<T>,
    which: usize,
) -> std::sync::MutexGuard<'_, T> {
    let start = crate::clock::Instant::now();
    let held = lock.lock().unwrap_or_else(|e| e.into_inner());
    LOCK_WAIT_LONGEST_US[which].fetch_max(start.elapsed().as_micros() as u64, Relaxed);
    held
}

pub(crate) fn read_timed<T>(
    lock: &std::sync::RwLock<T>,
    which: usize,
) -> std::sync::RwLockReadGuard<'_, T> {
    let start = crate::clock::Instant::now();
    let held = lock.read().unwrap_or_else(|e| e.into_inner());
    LOCK_WAIT_LONGEST_US[which].fetch_max(start.elapsed().as_micros() as u64, Relaxed);
    held
}

pub(crate) fn write_timed<T>(
    lock: &std::sync::RwLock<T>,
    which: usize,
) -> std::sync::RwLockWriteGuard<'_, T> {
    let start = crate::clock::Instant::now();
    let held = lock.write().unwrap_or_else(|e| e.into_inner());
    LOCK_WAIT_LONGEST_US[which].fetch_max(start.elapsed().as_micros() as u64, Relaxed);
    held
}

/// The longest fingerprint since the last frame line: microseconds, bytes,
/// and whether any of them lay on the card (read through the bus, a
/// hundredth or less of the speed of the PC's memory). Phase 1's longest
/// calls took 13 to 40 ms (run `play-20261201-221810`).
pub(crate) static FINGERPRINT_LONGEST: std::sync::Mutex<(u64, u64, bool)> =
    std::sync::Mutex::new((0, 0, false));

/// Since the last frame line, the longest of each part of a fingerprint
/// (`crate::texture::fingerprint_blank`), in microseconds: the texture's
/// stamp (`crate::inplace::texture_stamp`), following its writes
/// (`crate::inplace::follow_texture`), reading its bytes. Its longest calls
/// took 25 to 34 ms for 0.4 MB and less (run `play-20261201-223027`), where
/// at most 48 KiB are read.
pub(crate) static PRINT_PARTS_LONGEST_US: [std::sync::atomic::AtomicU64; 3] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// [`crate::texture::fingerprint_blank`] as phase 1, the longest noted
/// with its size ([`FINGERPRINT_LONGEST`]).
pub(crate) fn fingerprint(pass: &mut Option<Pass>, at: u64, len: u64) -> (u64, bool) {
    let start = crate::clock::Instant::now();
    let made = phase(pass, 1, || crate::texture::fingerprint_blank(at, len));
    let us = start.elapsed().as_micros() as u64;
    if us >= PHASE_LONGEST_US[1].load(Relaxed) {
        let mut longest = FINGERPRINT_LONGEST
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if us > longest.0 {
            *longest = (us, len, crate::um::touches_card(at as usize, len as usize));
        }
    }
    made
}

/// Times a phase of a pass over textures picked by index:
/// 0 queue setup, 1 fingerprint, 2 mapped bytes, 3 the host slot's view
/// (`HostHeap::mirror`) or the title's, 4 compare entire source, 5 begin copy
/// worker, 6 stage requested read, 7 update slot/after, 8 check backing range
/// after upload, 9 the placed texture's resource (`placed_texture`), 10 its
/// host copy (`crate::resource::host_resource`).
#[inline]
pub(crate) fn phase<T>(pass: &mut Option<Pass>, n: usize, f: impl FnOnce() -> T) -> T {
    let start = crate::clock::Instant::now();
    let val = f();
    let ns = start.elapsed().as_nanos() as u64;
    PHASE_US[n].fetch_add(ns / 1000, Relaxed);
    PHASE_LONGEST_US[n].fetch_max(ns / 1000, Relaxed);
    if let Some(p) = pass.as_mut() {
        p.ns[n] += ns;
        p.calls[n] += 1;
    }
    val
}
impl Drop for Pass {
    fn drop(&mut self) {
        let us = self.start.elapsed().as_micros() as u64;
        #[cfg(feature = "diagnostics")]
        let active_us = {
            let (u, k) = crate::copystat::thread_times();
            (u + k).saturating_sub(self.cpu.0 + self.cpu.1)
        };
        #[cfg(not(feature = "diagnostics"))]
        let active_us = 0u64;
        if room_sum() {
            super::ledger::pass(
                us,
                active_us,
                self.due as u64,
                self.refused,
                u64::from(self.reused),
                self.ns,
                self.calls,
            );
            return;
        }
        tracing::info!(frame=self.frame, us, active_us, full=self.full, refused=self.refused, due=self.due, reused=self.reused, bake=self.bake, admitted=?self.admitted, phase_us=?self.ns.map(|ns| ns/1000), calls=?self.calls,"index pass duration");
    }
}
