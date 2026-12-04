use super::*;
use std::time::Instant;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};

const READS: usize = 512;
const SLOTS: usize = READS * 16;
const BYTES: usize = SLOTS * K64;
const ID: usize = 3;

struct TestView(usize);

impl TestView {
    fn new() -> Self {
        assert!(
            !ACTIVE.load(Ordering::Acquire),
            "run in an isolated test process"
        );
        let section = unsafe {
            mem::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                mem::PAGE_READWRITE,
                0,
                BYTES as u32,
                std::ptr::null(),
            )
        };
        assert!(!section.is_null());
        let view = (1..=7).find_map(|i| {
            let address = i * (16usize << 30);
            let mapping = unsafe {
                mem::MapViewOfFileEx(section, mem::FILE_MAP_ALL_ACCESS, 0, 0, BYTES, address as _)
            };
            (!mapping.Value.is_null()).then_some(mapping.Value as usize)
        });
        unsafe { CloseHandle(section) };
        let base = view.expect("a contiguous view in title space");
        for i in 0..SLOTS {
            unsafe { ((base + i * K64) as *mut u32).write_volatile(i as u32 + 1) };
        }
        pool_opened(ID, base, BYTES as u64);
        mark(base, BYTES);
        Self(base)
    }

    fn reset(&self) {
        let first = self.0 / K64;
        for i in 0..SLOTS {
            let entry = BOUND | KEPT | ((ID as u64) << POOL) | ((i as u64) << INDEX);
            TABLE[first + i].store(entry, Ordering::Release);
        }
        let mut old = 0;
        assert_ne!(
            unsafe { mem::VirtualProtect(self.0 as _, BYTES, mem::PAGE_NOACCESS, &mut old) },
            0
        );
    }
}

impl Drop for TestView {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
        for page in self.0 / K64..(self.0 + BYTES) / K64 {
            unlock(page, 0);
        }
        for cell in self.0 / CELL..(self.0 + BYTES) / CELL {
            CELLS[cell / 64].fetch_and(!(1 << (cell % 64)), Ordering::Relaxed);
        }
        drop(pool_closing(ID));
        unsafe { mem::UnmapViewOfFile(mem::MEMORY_MAPPED_VIEW_ADDRESS { Value: self.0 as _ }) };
    }
}

#[test]
#[ignore = "run alone; times Windows protection faults on a synthetic 512 MiB section"]
fn windows_fault_read_ahead() {
    let view = TestView::new();
    crate::watch::install();
    let adaptive = crate::switch::on("VICTORY_ADAPTIVE_READ_AHEAD");
    let mixed = [2, 7, 3, 5, 1, 11]
        .into_iter()
        .cycle()
        .enumerate()
        .flat_map(|(group, len)| (0..len).map(move |i| group * 32 + group % 11 + i))
        .take(READS)
        .collect();
    let mut shuffled: Vec<_> = (0..SLOTS).collect();
    let mut seed = 193u64;
    for i in (1..SLOTS).rev() {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        shuffled.swap(i, (seed >> 32) as usize % (i + 1));
    }
    shuffled.truncate(READS);
    let traces: [(&str, Vec<usize>); 8] = [
        ("stream", (0..READS).collect()),
        ("sparse", (0..READS).map(|i| i * 16).collect()),
        ("shuffled", shuffled),
        ("burst4", (0..READS).map(|i| i / 4 * 32 + i % 4).collect()),
        ("mixed_bursts", mixed),
        (
            "two_streams",
            (0..READS).map(|i| i / 2 + i % 2 * (SLOTS / 2)).collect(),
        ),
        (
            "three_streams",
            (0..READS).map(|i| i / 3 + i % 3 * (SLOTS / 4)).collect(),
        ),
        (
            "eight_streams",
            (0..READS).map(|i| i / 8 + i % 8 * (SLOTS / 8)).collect(),
        ),
    ];
    for (name, indices) in traces {
        let expected: u64 = indices.iter().map(|&i| i as u64 + 1).sum();
        for rep in 0..4 {
            view.reset();
            let previous_real = COUNTS[NOW_REAL].load(Ordering::Relaxed);
            let previous_ahead = COUNTS[AHEAD].load(Ordering::Relaxed);
            let mut checksum = 0u64;
            let mut times = Vec::with_capacity(READS);
            let started = Instant::now();
            for &i in &indices {
                let at = (view.0 + i * K64) as *const u32;
                let one = Instant::now();
                // A real access violation enters Victory's registered handler and retries this load.
                checksum += u64::from(unsafe { at.read_volatile() });
                times.push(one.elapsed());
            }
            let total = started.elapsed();
            assert_eq!(checksum, expected);
            assert!(
                indices
                    .iter()
                    .all(|i| state(view.0 + i * K64) == Kind::Real)
            );
            let real = COUNTS[NOW_REAL].load(Ordering::Relaxed) - previous_real;
            let ahead = COUNTS[AHEAD].load(Ordering::Relaxed) - previous_ahead;
            let faults = real - ahead;
            assert!(real >= READS as u64 && faults > 0 && faults <= READS as u64);
            assert_eq!(
                real as usize,
                (0..SLOTS)
                    .filter(|i| state(view.0 + i * K64) == Kind::Real)
                    .count()
            );
            COUNTS[NOW_REAL].fetch_sub(real, Ordering::Relaxed);
            if rep != 0 {
                times.sort_unstable();
                let p99 = times[(READS * 99).div_ceil(100) - 1];
                println!(
                    "policy={} trace={name} reads={READS} total_ms={:.6} p99_us={:.3} real={real} faults={faults} ahead={ahead}",
                    if adaptive { "adaptive" } else { "fixed" },
                    total.as_secs_f64() * 1000.0,
                    p99.as_secs_f64() * 1e6
                );
            }
        }
    }
}
