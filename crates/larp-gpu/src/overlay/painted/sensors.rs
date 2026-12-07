// Ported from the author's own panel for VIctory (crates/victory-gpu/src/host/hud.rs).
//! The processor's speed from the system's performance counters. (The
//! processor's temperature is not among what Windows gives a program.)

use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Reading {
    /// The processor's clock now, in GHz.
    pub cpu_ghz: Option<f64>,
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
