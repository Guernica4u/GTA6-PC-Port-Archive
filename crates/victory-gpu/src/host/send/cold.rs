//! Sampled prefetch of title memory before a refresh reads it out
//! (`VICTORY_DIRECT_PREFETCH`, on by default; `0` turns it off), ported from
//! RAZDA4A-ENGINE P01 (`crates/victory-gpu/src/host/send/cold.rs` at
//! `engine-r-p01`).
//!
//! Residency is a scheduling hint only. Every read still goes through
//! `copy_mapped`; a query or a prefetch the host refuses changes nothing, and
//! no title pointer is dereferenced here, including when a region has been
//! unmapped.
//!
//! The plan is the runs a refresh is about to read out of title memory
//! (`Shadow::take_all`). The first page of up to 256 complete 64 KiB blocks of
//! them is asked after with one `QueryWorkingSetEx`; when at least 16 pages of
//! the sample, and a quarter of it, are not resident, the absent blocks are
//! coalesced and `PrefetchVirtualMemory` asks for them before the copy.
//!
//! RAZDA4A-ENGINE hooks the same sample into `send::take`, where
//! `Shadow::card_direct` zero-staging windows read title memory at upload time.
//! We have no zero-staging direct windows (it is a later port), so our title
//! read before the upload is the refresh's staged copy; the sample goes where
//! that read is planned, still before the upload. The decision and coalescing
//! are line-for-line ports.
//!
//! The source P01 profile pinned `VICTORY_DIRECT_PREFETCH=1`; outside its
//! launcher the switch was opt-in. We default it on (the measured profile) and
//! `0` turns it off.

use std::ffi::OsStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::System::{
    Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY},
    ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION},
    Threading::GetCurrentProcess,
};

/// A direct-copy block: its first page is sampled, and it is hinted whole.
const CHUNK: usize = 64 << 10;
/// Blocks sampled at most per refresh.
const MAX: usize = 256;
/// The least missing pages that make the hint worth a `PrefetchVirtualMemory`.
const MIN: usize = 16;

/// Whether a switch's value turns it on: it is unset, or is not `0`. A switch
/// that is on unless it is `0` (`$crate::toggled!`), as the source profile
/// pinned this one on.
fn value_is_on(value: Option<&OsStr>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// Whether the first page of the complete 64 KiB blocks of `runs` is worth
/// asking after: at least [`MIN`] of them missing, and a quarter of the sample.
fn worth_it(missing: usize, total: usize) -> bool {
    missing >= MIN && missing * 4 >= total
}

/// The first page of each complete 64 KiB block of `runs`, up to [`MAX`].
///
/// A short tail is never expanded and two runs are never bridged: the source
/// range must hold the whole block, even where the address is not page
/// aligned.
fn samples(runs: impl Iterator<Item = (usize, usize)>) -> impl Iterator<Item = usize> {
    runs.flat_map(|(at, len)| (0..len / CHUNK).map(move |i| at + i * CHUNK))
        .take(MAX)
}

/// The sampled addresses that lie side by side become one range each (a
/// `PrefetchVirtualMemory` range may span several blocks).
fn coalesce(addresses: impl Iterator<Item = usize>) -> Vec<WIN32_MEMORY_RANGE_ENTRY> {
    let mut ranges: Vec<WIN32_MEMORY_RANGE_ENTRY> = Vec::new();
    for at in addresses {
        if let Some(r) = ranges.last_mut()
            && (r.VirtualAddress as usize).checked_add(r.NumberOfBytes) == Some(at)
        {
            r.NumberOfBytes += CHUNK;
        } else {
            ranges.push(WIN32_MEMORY_RANGE_ENTRY {
                VirtualAddress: at as *mut _,
                NumberOfBytes: CHUNK,
            });
        }
    }
    ranges
}

/// Samples the planned runs of title memory and hints the absent blocks in
/// before they are read. `total`: bytes the refresh will take.
pub(crate) fn prepare(runs: impl Iterator<Item = (usize, usize)>, total: u64) {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| value_is_on(std::env::var_os("VICTORY_DIRECT_PREFETCH").as_deref()))
        || total < (MIN * CHUNK) as u64
    {
        return;
    }
    probe(runs);
}

/// Stats since the last report: pages sampled and found missing, bytes asked
/// after, and hints accepted.
static SAMPLES: AtomicU64 = AtomicU64::new(0);
static MISSING: AtomicU64 = AtomicU64::new(0);
static HINTED: AtomicU64 = AtomicU64::new(0);
static HINTS: AtomicU64 = AtomicU64::new(0);

#[inline(never)]
fn probe(runs: impl Iterator<Item = (usize, usize)>) {
    // SAFETY: plain Win32 addresses/flags, filled in by the kernel.
    let mut pages: [PSAPI_WORKING_SET_EX_INFORMATION; MAX] = unsafe { std::mem::zeroed() };
    let mut n = 0;
    for at in samples(runs) {
        pages[n].VirtualAddress = at as *mut _;
        n += 1;
    }
    if n < MIN {
        return;
    }
    let pages = &mut pages[..n];
    // SAFETY: the slice has space for exactly n responses, and K32QueryWorkingSetEx
    // files an invalid address as an invalid entry instead of faulting.
    if unsafe {
        K32QueryWorkingSetEx(
            GetCurrentProcess(),
            pages.as_mut_ptr().cast(),
            std::mem::size_of_val(&*pages) as u32,
        )
    } == 0
    {
        return;
    }
    // SAFETY: the kernel filled VirtualAttributes for each successful query.
    let absent = pages
        .iter()
        .filter(|p| unsafe { p.VirtualAttributes.Flags } & 1 == 0);
    let missing = absent.clone().count();
    if !worth_it(missing, n) {
        note(n, missing, 0, 0);
        return;
    }
    let ranges = coalesce(absent.map(|p| p.VirtualAddress as usize));
    // SAFETY: descriptors live through this call. This only hints the current
    // process. Failure and partial execution require no recovery.
    let accepted =
        unsafe { PrefetchVirtualMemory(GetCurrentProcess(), ranges.len(), ranges.as_ptr(), 0) };
    note(
        n,
        missing,
        (missing * CHUNK) as u64 * u64::from(accepted != 0),
        accepted as u64,
    );
}

/// Adds to the counters and, every 15 s, says what the hint did
/// (`tracing::debug`, target `victory_gpu::host::send` for the source's line).
fn note(samples: usize, missing: usize, hinted: u64, hints: u64) {
    SAMPLES.fetch_add(samples as u64, Ordering::Relaxed);
    MISSING.fetch_add(missing as u64, Ordering::Relaxed);
    HINTED.fetch_add(hinted, Ordering::Relaxed);
    HINTS.fetch_add(hints, Ordering::Relaxed);
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let prev = LAST.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < 15_000
        || LAST
            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let samples = SAMPLES.swap(0, Ordering::Relaxed);
    if samples == 0 {
        return;
    }
    let missing = MISSING.swap(0, Ordering::Relaxed);
    let hinted = HINTED.swap(0, Ordering::Relaxed);
    let hints = HINTS.swap(0, Ordering::Relaxed);
    tracing::debug!(
        target: "victory_gpu::host::send",
        samples,
        missing,
        hinted_mb = hinted >> 20,
        hints,
        "title memory prefetched before a refresh (VICTORY_DIRECT_PREFETCH) 15s summary"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_hint_a_gap_or_a_short_tail() {
        let runs = [
            (CHUNK + 3, 2 * CHUNK + 7),
            (5 * CHUNK, CHUNK - 1),
            (8 * CHUNK, CHUNK),
        ];
        let asked: Vec<_> = samples(runs.into_iter()).collect();
        assert_eq!(asked, [CHUNK + 3, 2 * CHUNK + 3, 8 * CHUNK]);
        let r = coalesce(asked.into_iter());
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].VirtualAddress as usize, r[0].NumberOfBytes),
            (CHUNK + 3, 2 * CHUNK)
        );
        assert_eq!(
            (r[1].VirtualAddress as usize, r[1].NumberOfBytes),
            (8 * CHUNK, CHUNK)
        );
    }

    #[test]
    fn cap_and_threshold_are_independent() {
        assert_eq!(samples([(1, usize::MAX)].into_iter()).count(), MAX);
        assert!(!worth_it(15, 16));
        assert!(!worth_it(16, 65));
        assert!(worth_it(16, 64));
        assert!(worth_it(256, 256));
        assert!(!worth_it(0, 256));
    }

    #[test]
    fn gaps_stay_apart() {
        let r = coalesce([0, CHUNK, 3 * CHUNK, 4 * CHUNK].into_iter());
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].VirtualAddress as usize, r[0].NumberOfBytes),
            (0, 2 * CHUNK)
        );
        assert_eq!(
            (r[1].VirtualAddress as usize, r[1].NumberOfBytes),
            (3 * CHUNK, 2 * CHUNK)
        );
    }

    #[test]
    fn switch_is_on_unless_zero() {
        assert!(value_is_on(None));
        assert!(!value_is_on(Some(OsStr::new("0"))));
        for value in ["", "1", "auto", "true", "00", " 0"] {
            assert!(value_is_on(Some(OsStr::new(value))), "{value:?}");
        }
    }
}
