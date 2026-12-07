// Ported from the author's own panel for VIctory (crates/victory-gpu/src/host/hud.rs).
use std::sync::OnceLock;

// Palette (sRGB 0..255).

/// CPU brand name from CPUID (`0x80000002..=0x80000004`), trimmed.
pub(super) fn cpu_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            let mut raw = [0u8; 48];
            for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
                let r = std::arch::x86_64::__cpuid(leaf);
                raw[i * 16..i * 16 + 4].copy_from_slice(&r.eax.to_le_bytes());
                raw[i * 16 + 4..i * 16 + 8].copy_from_slice(&r.ebx.to_le_bytes());
                raw[i * 16 + 8..i * 16 + 12].copy_from_slice(&r.ecx.to_le_bytes());
                raw[i * 16 + 12..i * 16 + 16].copy_from_slice(&r.edx.to_le_bytes());
            }
            let s = String::from_utf8_lossy(&raw);
            let clean = s
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .replace("8-Core Processor", "")
                .replace("16-Core Processor", "")
                .replace("12-Core Processor", "")
                .replace("6-Core Processor", "")
                .replace("Processor", "");
            clean.split_whitespace().collect::<Vec<_>>().join(" ")
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            "CPU".to_owned()
        }
    })
}

/// System RAM: `(used_phys, total_phys, used_commit, total_commit)` in bytes.
pub(super) fn system_memory() -> (u64, u64, u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain sized query.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return (0, 0, 0, 0);
    }
    (
        m.ullTotalPhys.saturating_sub(m.ullAvailPhys),
        m.ullTotalPhys,
        m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile),
        m.ullTotalPageFile,
    )
}

/// Per-logical-CPU utilization tracker via `NtQuerySystemInformation(8)`.
#[derive(Default)]
pub(super) struct CpuMeter {
    prev: Vec<(i64, i64)>,
    /// The read's buffers, kept from one sample to the next.
    now: Vec<(i64, i64)>,
    buf: Vec<SysProcPerfInfo>,
    pub(super) total_pct: f32,
    /// Each logical processor's share.
    pub(super) cores_pct: Vec<f32>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SysProcPerfInfo {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupt_count: u32,
    _pad: u32,
}

impl CpuMeter {
    pub(super) fn sample(&mut self) {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        type NtQuery = unsafe extern "system" fn(u32, *mut u8, u32, *mut u32) -> i32;
        static FN: OnceLock<Option<NtQuery>> = OnceLock::new();
        let query = *FN.get_or_init(|| unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            if ntdll.is_null() {
                return None;
            }
            let p = GetProcAddress(ntdll, c"NtQuerySystemInformation".as_ptr().cast())?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                NtQuery,
            >(p))
        });
        let Some(query) = query else { return };
        let n = std::thread::available_parallelism()
            .map_or(8, |n| n.get())
            .min(64);
        let buf = &mut self.buf;
        buf.resize(n, SysProcPerfInfo::default());
        let mut ret = 0u32;
        // SystemProcessorPerformanceInformation = 8.
        let status = unsafe {
            query(
                8,
                buf.as_mut_ptr().cast(),
                (buf.len() * size_of::<SysProcPerfInfo>()) as u32,
                &mut ret,
            )
        };
        if status < 0 {
            return;
        }
        let count = (ret as usize / size_of::<SysProcPerfInfo>()).min(buf.len());
        if count == 0 {
            return;
        }
        self.now.clear();
        self.now.extend(buf[..count].iter().map(|p| (p.idle, p.kernel + p.user)));
        if self.prev.len() == count {
            self.cores_pct.clear();
            let mut sum = 0.0f32;
            for (&(pi, pt), &(ni, nt)) in self.prev.iter().zip(&self.now) {
                let busy = busy_pct((pi, pt), (ni, nt));
                self.cores_pct.push(busy);
                sum += busy;
            }
            self.total_pct = sum / count as f32;
        }
        std::mem::swap(&mut self.prev, &mut self.now);
    }
}

/// The counters read for it. They grow, and go back to 0 with the frame-rate
/// line (right behind a look of ours).

/// How busy a core was between two reads of its (idle, kernel + user)
/// counters, in percent. A core's counters can step back between two
/// reads (seen on a Ryzen 7 7700): that reads as idle rather than making
/// `clamp(0, negative)` panic on the submitting thread.
fn busy_pct((pi, pt): (i64, i64), (ni, nt): (i64, i64)) -> f32 {
    let span = nt - pt;
    if span <= 0 {
        return 0.0;
    }
    let di = (ni - pi).clamp(0, span) as f32;
    ((1.0 - di / span as f32) * 100.0).clamp(0.0, 100.0)
}

/// The PC's memory modules from the firmware's SMBIOS table (type 17 entries), as
/// "2 × 16 GB DDR4-3600 · maker part": the same modules counted together. Empty if Windows does
/// not give the table.
pub(super) fn memory_modules() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| {
        use windows_sys::Win32::System::SystemInformation::GetSystemFirmwareTable;
        const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
        // SAFETY: a size query, then the table into a buffer of that size.
        let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
        if size == 0 {
            return String::new();
        }
        let mut raw = vec![0u8; size as usize];
        let got = unsafe { GetSystemFirmwareTable(RSMB, 0, raw.as_mut_ptr().cast(), size) };
        if got == 0 || raw.len() < 8 {
            return String::new();
        }
        modules_of(&raw[8..]).unwrap_or_default()
    })
}

/// The modules' text from the SMBIOS structures `t`.
fn modules_of(t: &[u8]) -> Option<String> {
    let mut found: Vec<(u64, String, u16, String)> = Vec::new();
    let mut at = 0usize;
    while at + 4 <= t.len() {
        let (kind, len) = (t[at], usize::from(t[at + 1]));
        if len < 4 || at + len > t.len() {
            break;
        }
        let f = &t[at..at + len];
        // The strings after the formatted part, each ended by 0, the set by another 0 (two
        // zeros straight away where there are none).
        let mut strings = Vec::new();
        let mut i = at + len;
        let mut next = i + 2;
        if i + 1 < t.len() && !(t[i] == 0 && t[i + 1] == 0) {
            let mut from = i;
            while i < t.len() {
                if t[i] == 0 {
                    strings.push(String::from_utf8_lossy(&t[from..i]).trim().to_owned());
                    if i + 1 >= t.len() || t[i + 1] == 0 {
                        break;
                    }
                    from = i + 1;
                }
                i += 1;
            }
            next = i + 2;
        }
        if kind == 127 {
            break;
        }
        if kind == 17 && len >= 0x1B {
            let word = |o: usize| u16::from_le_bytes([f[o], f[o + 1]]);
            let string = |o: usize| {
                let i = usize::from(f[o]);
                (i > 0)
                    .then(|| strings.get(i - 1).cloned())
                    .flatten()
                    .unwrap_or_default()
            };
            let raw = word(0x0C);
            let mb = match raw {
                0 | 0xFFFF => 0,
                // (The size is in the extended field, which a shorter entry lacks.)
                0x7FFF if len < 0x20 => 0,
                0x7FFF => {
                    u64::from(u32::from_le_bytes([f[0x1C], f[0x1D], f[0x1E], f[0x1F]]))
                }
                v if v & 0x8000 != 0 => u64::from(v & 0x7FFF) / 1024,
                v => u64::from(v),
            };
            if mb > 0 {
                let kind = match f[0x12] {
                    0x18 => "DDR3",
                    0x1A => "DDR4",
                    0x1E => "LPDDR4",
                    0x22 => "DDR5",
                    0x23 => "LPDDR5",
                    _ => "",
                };
                let speed = if len >= 0x22 && word(0x20) > 0 {
                    word(0x20)
                } else {
                    word(0x15)
                };
                let maker = string(0x17);
                let part = string(0x1A);
                found.push((
                    mb,
                    kind.to_owned(),
                    speed,
                    format!("{maker} {part}").trim().to_owned(),
                ));
            }
        }
        at = next;
    }
    let first = found.first()?.clone();
    let same = found.iter().all(|m| *m == first);
    let gb = |mb: u64| {
        if mb % 1024 == 0 {
            format!("{} GB", mb / 1024)
        } else {
            format!("{mb} MB")
        }
    };
    let head = if same {
        format!("{} \u{00d7} {}", found.len(), gb(first.0))
    } else {
        gb(found.iter().map(|m| m.0).sum())
    };
    // (Type and speed only where every module has the same.)
    let alike = found.iter().all(|m| m.1 == first.1 && m.2 == first.2);
    let kind = if first.1.is_empty() || !alike {
        String::new()
    } else if first.2 > 0 {
        format!(" {}-{}", first.1, first.2)
    } else {
        format!(" {}", first.1)
    };
    let name = if same && !first.3.is_empty() {
        format!(" \u{00b7} {}", first.3)
    } else {
        String::new()
    };
    Some(format!("{head}{kind}{name}"))
}

/// The title's share of all the processors between two reads, from its process times.
#[derive(Default)]
pub(super) struct GameMeter {
    last: Option<(std::time::Instant, u64)>,
}

impl GameMeter {
    /// The share since the last read, in percent (0 at the first).
    pub(super) fn sample(&mut self) -> f32 {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut a, mut b, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: our own process's times into our structures.
        if unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) }
            == 0
        {
            return 0.0;
        }
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        let busy = ticks(kernel) + ticks(user);
        let now = std::time::Instant::now();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let pct = match self.last {
            Some((then, before)) => {
                let wall = now.duration_since(then).as_secs_f64() * 1e7 * cores;
                if wall > 0.0 {
                    (busy.saturating_sub(before) as f64 / wall * 100.0).clamp(0.0, 100.0) as f32
                } else {
                    0.0
                }
            }
            None => 0.0,
        };
        self.last = Some((now, busy));
        pct
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A type 17 entry of `size` MB at `speed`, DDR4, with its two strings.
    fn module(size: u16, speed: u16) -> Vec<u8> {
        let mut f = vec![0u8; 0x22];
        (f[0], f[1], f[0x12], f[0x17], f[0x1A]) = (17, 0x22, 0x1A, 1, 2);
        f[0x0C..0x0E].copy_from_slice(&size.to_le_bytes());
        f[0x20..0x22].copy_from_slice(&speed.to_le_bytes());
        f.extend_from_slice(b"Maker\0Part\0\0");
        f
    }

    /// Once both reads' buffers are made, a sample makes no new one.
    #[test]
    fn samples_reuse_their_buffers() {
        let mut meter = CpuMeter::default();
        let at = |m: &CpuMeter| {
            let mut reads = [m.prev.as_ptr(), m.now.as_ptr()];
            reads.sort();
            (reads, m.buf.as_ptr(), m.cores_pct.as_ptr())
        };
        meter.sample();
        meter.sample();
        let first = at(&meter);
        meter.sample();
        meter.sample();
        meter.sample();
        assert_eq!(at(&meter), first);
    }

    #[test]
    fn the_modules_are_told() {
        let same = [module(16384, 3600), module(16384, 3600)].concat();
        assert_eq!(modules_of(&same).unwrap(), "2 \u{00d7} 16 GB DDR4-3600 \u{00b7} Maker Part");
        let mixed = [module(16384, 3600), module(8192, 3200)].concat();
        assert_eq!(modules_of(&mixed).unwrap(), "24 GB");
    }

    #[test]
    fn a_broken_table_is_read_within_its_bounds() {
        let table = [module(16384, 3600), module(8192, 3200)].concat();
        for end in 0..=table.len() {
            let _ = modules_of(&table[..end]);
        }
        for at in 0..table.len() {
            for value in [0u8, 1, 4, 0x1B, 0x7F, 0xFF] {
                let mut broken = table.clone();
                broken[at] = value;
                let _ = modules_of(&broken);
            }
        }
        // An entry too short for the extended size it points to.
        let mut short = module(0x7FFF, 3600);
        short[1] = 0x1B;
        short.drain(0x1B..0x22);
        assert_eq!(modules_of(&short), None);
    }
}
