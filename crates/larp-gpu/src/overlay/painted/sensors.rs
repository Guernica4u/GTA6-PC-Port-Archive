// Ported from the author's own panel for VIctory (crates/victory-gpu/src/host/hud.rs).
//! The card's sensors from NVIDIA's management library (`nvml.dll`,
//! which the driver installs in the system's folder, the only one it is taken
//! from) and the processor's speed from the system's performance counters.
//! The processor's temperature is not among what Windows gives a program.

use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{s, w};
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Reading {
    pub temperature: Option<u32>,
    pub watts: Option<u32>,
    pub mhz: Option<u32>,
    /// The power limit and the top shader clock, for the meters.
    pub watts_max: Option<u32>,
    pub mhz_max: Option<u32>,
    /// NVML's reasons for the clock being what it is, a bit each.
    pub reasons: Option<u64>,
    pub cpu_ghz: Option<f64>,
    /// The highest clock seen so far.
    pub cpu_ghz_max: Option<f64>,
    /// Percent of its full speed the system lets the processor run at.
    pub cpu_limit: Option<f64>,
}

/// Slowed for heat: the driver's (0x20) or the card's own (0x40).
#[allow(dead_code)] // (only the tests name the limits here: the panel draws its own)
pub(super) fn heat(reasons: u64) -> bool {
    reasons & 0x60 != 0
}

/// What holds the card's clock back, the weightiest first.
#[allow(dead_code)] // (only the tests name the limits here: the panel draws its own)
pub(super) fn limit(reasons: u64) -> &'static str {
    if heat(reasons) {
        "THERMAL LIMIT"
    } else if reasons & 0x88 != 0 {
        "HW SLOWDOWN"
    } else if reasons & 0x4 != 0 {
        "POWER LIMIT"
    } else {
        "NO LIMIT"
    }
}

impl Reading {
    #[allow(dead_code)] // (only the tests name the limits here: the panel draws its own)
    pub(super) fn card_line(&self) -> String {
        let of =
            |v: Option<u32>, unit: &str| v.map_or_else(|| "-".to_owned(), |v| format!("{v}{unit}"));
        format!(
            "{} | {} | {} | {}",
            of(self.temperature, "C"),
            of(self.watts, "W"),
            of(self.mhz, "MHZ"),
            self.reasons.map_or("-", limit)
        )
    }

    #[allow(dead_code)] // (only the tests name the limits here: the panel draws its own)
    pub(super) fn cpu_line(&self) -> String {
        let speed = self
            .cpu_ghz
            .map_or_else(|| "-".to_owned(), |v| format!("{v:.2}GHZ"));
        let held = self.cpu_limit.map_or_else(
            || "-".to_owned(),
            |v| {
                if v < 99.5 {
                    format!("THROTTLED {v:.0}%")
                } else {
                    "NOT THROTTLED".to_owned()
                }
            },
        );
        format!("{speed} | {held}")
    }
}

type Query = unsafe extern "C" fn(usize, *mut u32) -> i32;
type Typed = unsafe extern "C" fn(usize, u32, *mut u32) -> i32;
type Reasons = unsafe extern "C" fn(usize, *mut u64) -> i32;

struct Nvml {
    device: usize,
    temperature: Typed,
    power: Query,
    clock: Typed,
    /// (NVIDIA renamed the call, and a driver may lack one of the two names.)
    reasons: Option<Reasons>,
    power_limit: Option<Query>,
    max_clock: Option<Typed>,
}

fn nvml() -> Option<&'static Nvml> {
    static NVML: std::sync::OnceLock<Option<Nvml>> = std::sync::OnceLock::new();
    NVML.get_or_init(|| {
        type Init = unsafe extern "C" fn() -> i32;
        type Handle = unsafe extern "C" fn(u32, *mut usize) -> i32;
        type Count = unsafe extern "C" fn(*mut u32) -> i32;
        type Name = unsafe extern "C" fn(usize, *mut u8, u32) -> i32;
        // SAFETY: the library's documented entry points, with their C
        // signatures; a failed lookup or call leaves the numbers out.
        unsafe {
            let lib = LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let init: Init = std::mem::transmute(GetProcAddress(lib, s!("nvmlInit_v2"))?);
            let handle: Handle =
                std::mem::transmute(GetProcAddress(lib, s!("nvmlDeviceGetHandleByIndex_v2"))?);
            let temperature: Typed =
                std::mem::transmute(GetProcAddress(lib, s!("nvmlDeviceGetTemperature"))?);
            let power: Query =
                std::mem::transmute(GetProcAddress(lib, s!("nvmlDeviceGetPowerUsage"))?);
            let clock: Typed =
                std::mem::transmute(GetProcAddress(lib, s!("nvmlDeviceGetClockInfo"))?);
            let reasons: Option<Reasons> =
                GetProcAddress(lib, s!("nvmlDeviceGetCurrentClocksEventReasons"))
                    .or_else(|| GetProcAddress(lib, s!("nvmlDeviceGetCurrentClocksThrottleReasons")))
                    .map(|f| std::mem::transmute(f));
            let count: Option<Count> = GetProcAddress(lib, s!("nvmlDeviceGetCount_v2"))
                .map(|f| std::mem::transmute(f));
            let name: Option<Name> = GetProcAddress(lib, s!("nvmlDeviceGetName"))
                .map(|f| std::mem::transmute(f));
            let power_limit: Option<Query> =
                GetProcAddress(lib, s!("nvmlDeviceGetEnforcedPowerLimit"))
                    .map(|f| std::mem::transmute(f));
            let max_clock: Option<Typed> = GetProcAddress(lib, s!("nvmlDeviceGetMaxClockInfo"))
                .map(|f| std::mem::transmute(f));
            if init() != 0 {
                return None;
            }
            // The card the host draws on, by its name; none where it is not one of NVIDIA's (the
            // figures of another card beside the drawing card's name would mislead), save with a
            // driver that cannot tell the names, where the drawing card being NVIDIA's is enough.
            let wanted = crate::host::host()
                .and_then(|h| h.adapter_name())
                .map(|(n, _)| n.to_ascii_lowercase());
            let mut cards = 0u32;
            let mut at = 0u32;
            let mut best = 0usize;
            let mut matched = false;
            if let (Some(count), Some(name), Some(wanted)) = (count, name, wanted.as_ref()) {
                if count(&mut cards) == 0 {
                    for i in 0..cards.min(16) {
                        let mut d = 0usize;
                        let mut text = [0u8; 96];
                        if handle(i, &mut d) == 0
                            && name(d, text.as_mut_ptr(), text.len() as u32) == 0
                        {
                            let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                            let found = String::from_utf8_lossy(&text[..end]).to_ascii_lowercase();
                            // The same name; or, failing that, the longest of the names that
                            // `wanted` holds ("RTX 4070" is in "RTX 4070 Ti": not the card).
                            if found == *wanted {
                                at = i;
                                matched = true;
                                break;
                            }
                            if !found.is_empty() && wanted.contains(&found) && found.len() > best {
                                best = found.len();
                                at = i;
                                matched = true;
                            }
                        }
                    }
                }
            }
            let unnamed = (count.is_none() || name.is_none())
                && wanted.as_ref().is_some_and(|w| w.contains("nvidia"));
            if !matched && !unnamed {
                return None;
            }
            let mut device = 0usize;
            (handle(at, &mut device) == 0).then_some(Nvml {
                device,
                temperature,
                power,
                clock,
                reasons,
                power_limit,
                max_clock,
            })
        }
    })
    .as_ref()
}

/// The system's counters of the processor, opened at the first read: its
/// nominal frequency, the percent of it that it runs at, and the limit.
#[derive(Default)]
pub(super) struct Sensors {
    counters: Option<Option<[isize; 4]>>,
    /// The highest processor clock seen this run, the top of its meter.
    cpu_top: f64,
}

impl Drop for Sensors {
    fn drop(&mut self) {
        if let Some(Some(all)) = self.counters {
            // SAFETY: the query opened by `open`, not used after.
            unsafe {
                PdhCloseQuery(all[0] as _);
            }
        }
    }
}

impl Sensors {
    fn open() -> Option<[isize; 4]> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: a query of ours, closed with the sensors (or here, when a counter fails), and
        // counters added to it by their English names.
        unsafe {
            let mut query = std::mem::zeroed();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut all = [query as isize, 0, 0, 0];
            let names = [
                "Processor Frequency",
                "% Processor Performance",
                "% Performance Limit",
            ];
            for (i, name) in names.iter().enumerate() {
                let path = wide(&format!("\\Processor Information(_Total)\\{name}"));
                let mut counter = std::mem::zeroed();
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
                all[i + 1] = counter as isize;
            }
            PdhCollectQueryData(query);
            Some(all)
        }
    }

    pub(super) fn read(&mut self) -> Reading {
        let mut r = Reading::default();
        if let Some(n) = nvml() {
            let (mut degrees, mut milliwatts, mut mhz, mut reasons) = (0u32, 0u32, 0u32, 0u64);
            // SAFETY: the device handle the library gave, and outputs of
            // ours; sensor 0 is the GPU's own, clock 1 the shaders'.
            unsafe {
                r.temperature =
                    ((n.temperature)(n.device, 0, &mut degrees) == 0).then_some(degrees);
                r.watts = ((n.power)(n.device, &mut milliwatts) == 0).then_some(milliwatts / 1000);
                r.mhz = ((n.clock)(n.device, 1, &mut mhz) == 0).then_some(mhz);
                r.reasons = n.reasons.and_then(|f| (f(n.device, &mut reasons) == 0).then_some(reasons));
                let (mut lim, mut top) = (0u32, 0u32);
                r.watts_max = n
                    .power_limit
                    .and_then(|f| (f(n.device, &mut lim) == 0 && lim > 0).then_some(lim / 1000));
                r.mhz_max = n
                    .max_clock
                    .and_then(|f| (f(n.device, 1, &mut top) == 0 && top > 0).then_some(top));
            }
        }
        if let Some(all) = *self.counters.get_or_insert_with(Self::open) {
            // SAFETY: the query and counters opened above.
            unsafe {
                if PdhCollectQueryData(all[0] as _) == 0 {
                    let value = |counter: isize| {
                        let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
                        // 0x8000: do not cap the percent at 100.
                        let format = PDH_FMT_DOUBLE | 0x8000;
                        let code = PdhGetFormattedCounterValue(
                            counter as _,
                            format,
                            std::ptr::null_mut(),
                            &mut v,
                        );
                        (code == 0 && v.CStatus <= 1).then_some(v.Anonymous.doubleValue)
                    };
                    r.cpu_ghz = value(all[1])
                        .zip(value(all[2]))
                        .map(|(mhz, percent)| mhz * percent / 1e5);
                    if let Some(g) = r.cpu_ghz {
                        self.cpu_top = self.cpu_top.max(g);
                        r.cpu_ghz_max = Some(self.cpu_top);
                    }
                    r.cpu_limit = value(all[3]);
                }
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weightiest_limit_is_named() {
        assert_eq!(limit(0), "NO LIMIT");
        assert_eq!(limit(0x400), "NO LIMIT");
        assert_eq!(limit(0x4), "POWER LIMIT");
        assert_eq!(limit(0x8 | 0x4), "HW SLOWDOWN");
        assert_eq!(limit(0x20 | 0x4), "THERMAL LIMIT");
    }

    #[test]
    fn the_lines_fit_and_say_what_is_missing() {
        assert_eq!(Reading::default().card_line(), "- | - | - | -");
        assert_eq!(Reading::default().cpu_line(), "- | -");
        let r = Reading {
            temperature: Some(104),
            watts: Some(175),
            mhz: Some(3105),
            reasons: Some(0x88),
            ..Default::default()
        };
        assert!(r.card_line().len() <= 35, "{}", r.card_line());
    }

    /// This PC's processor answers (the card's side needs NVIDIA's driver).
    #[test]
    fn the_processor_is_read() {
        let mut s = Sensors::default();
        s.read();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let r = s.read();
        println!("GPU {} | CPU {}", r.card_line(), r.cpu_line());
        assert!(r.cpu_ghz.is_some_and(|g| g > 0.2 && g < 10.0), "{r:?}");
    }
}
