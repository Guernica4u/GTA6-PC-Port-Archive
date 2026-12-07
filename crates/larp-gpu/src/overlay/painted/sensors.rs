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
    pub cpu_ghz: Option<f64>,
}

type Query = unsafe extern "C" fn(usize, *mut u32) -> i32;
type Typed = unsafe extern "C" fn(usize, u32, *mut u32) -> i32;

struct Nvml {
    device: usize,
    temperature: Typed,
    power: Query,
    clock: Typed,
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
            let count: Option<Count> = GetProcAddress(lib, s!("nvmlDeviceGetCount_v2"))
                .map(|f| std::mem::transmute(f));
            let name: Option<Name> = GetProcAddress(lib, s!("nvmlDeviceGetName"))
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
            })
        }
    })
    .as_ref()
}

/// The system's counters of the processor, opened at the first read: its
/// nominal frequency and the percent of it that it runs at.
#[derive(Default)]
pub(super) struct Sensors {
    counters: Option<Option<[isize; 3]>>,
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
    fn open() -> Option<[isize; 3]> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: a query of ours, closed with the sensors (or here, when a counter fails), and
        // counters added to it by their English names.
        unsafe {
            let mut query = std::mem::zeroed();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut all = [query as isize, 0, 0];
            for (i, name) in ["Processor Frequency", "% Processor Performance"]
                .iter()
                .enumerate()
            {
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
            let (mut degrees, mut milliwatts, mut mhz) = (0u32, 0u32, 0u32);
            // SAFETY: the device handle the library gave, and outputs of
            // ours; sensor 0 is the GPU's own, clock 1 the shaders'.
            unsafe {
                r.temperature =
                    ((n.temperature)(n.device, 0, &mut degrees) == 0).then_some(degrees);
                r.watts = ((n.power)(n.device, &mut milliwatts) == 0).then_some(milliwatts / 1000);
                r.mhz = ((n.clock)(n.device, 1, &mut mhz) == 0).then_some(mhz);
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
                }
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This PC's processor answers (it reads the machine's own counters, so it is run by hand:
    /// `cargo test -- --ignored the_processor_is_read`).
    #[test]
    #[ignore = "reads this machine's performance counters"]
    fn the_processor_is_read() {
        let mut s = Sensors::default();
        s.read();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let r = s.read();
        assert!(r.cpu_ghz.is_some_and(|g| g > 0.2 && g < 10.0), "{r:?}");
    }
}
