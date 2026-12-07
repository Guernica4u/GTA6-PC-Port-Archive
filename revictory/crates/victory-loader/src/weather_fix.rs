//! Dynamic weather progression bugfixes (`VICTORY_WEATHER_FIX`, on by default).
//!
//! Fixes the launch-build (`game_scarlett_master.exe` 1.0.2.1) `CWeather` bugs
//! that leave Leonida permanently stuck in clear/sunny skies (while the
//! in-game phone Weather App keeps forecasting rain/storms from the calendar)
//! or cause rapid hard-snapped weather transitions:
//!
//! 1. **`WORLD_SetWeatherByHashEx` (`+0x3e950f0`, script native `0x01f6a4a5a6e8b0e5`
//!    / `SET_WEATHER_TYPE`) ignores `bPersist` during overtime transitions:**
//!    At `+0x3e95141`, `mov r8b, 1` (`41 b0 01`) hardcodes `OVERTIME_PERSIST = 1`
//!    instead of forwarding `bl` (`param_3` / `bPersist`). When any script calls
//!    `SET_WEATHER_TYPE(hash, now, persist=false, transition=true, duration, ...)`,
//!    `UpdateOvertime` (`+0x2371b40`) sees `OVERTIME_PERSIST == 1` on completion
//!    and calls `WORLD_SetWeatherTypeImmediate(target, 2)`, permanently writing
//!    `WEATHER_FORCED` (`+0xab461cc`) `>= 0` and disabling `CWeather::Update`'s
//!    dynamic Leonida calendar (`+0x2370f9b`). Patched to `mov r8b, bl` (`41 88 d8`).
//!
//! 2. **`WORLD_SetWeatherTypePersist` (`+0x2370c10`) silently leaves
//!    `WEATHER_FORCED` stuck when `allow_fallback == 0`:**
//!    When `FindWeatherInCalendar` (`+0x2370a60`) returns `false` (e.g. a
//!    mission/scripted weather absent from the current region/season's day
//!    patterns, or after crossing regions during a transition) and `dl == 0`,
//!    `WORLD_SetWeatherTypePersist` returns early without clearing
//!    `WEATHER_FORCED` (`+0xab461cc`) or starting a fallback transition back to
//!    the season's calendar. Passing `allow_fallback = 1` (`mov dl, 1`, `b2 01`,
//!    matching `CLEAR_WEATHER_TYPE_PERSIST` at `+0x3eb851a` and cutscene clips at
//!    `+0x4c39f57`) smoothly transitions over 45s to a valid weather in the
//!    active season and resumes dynamic progression. Patched at the three
//!    non-persistent completion sites:
//!    - `UpdateOvertime` (`+0x2371c06`)
//!    - `WORLD_SetWeatherByHashEx` (`+0x3e9518b`)
//!    - Scene weather controller (`+0x334a4ab`)
//!
//! 3. **`HasHoldUntilExpired` (`+0x23710a0`) compares `HOLD_UNTIL_EPOCH`
//!    (`+0xab461c8`) in the wrong date timebase:**
//!    `UpdateOvertime` (`+0x2371de8..+0x2371e29`) computes `HOLD_UNTIL_EPOCH`
//!    from unoffset `GAME_DATE` (`+0xab5cdc0`), whereas `+0x23710a0` adds
//!    `WEATHER_DAY_OFFSET` (`+0xab46140`) and `WEATHER_TIME_OFFSET`
//!    (`+0xab46144`) before checking `HOLD_UNTIL_EPOCH < EpochSeconds(date)`.
//!    Whenever `WEATHER_DAY_OFFSET < 0` (half of all calendar snaps),
//!    `HOLD_UNTIL_EPOCH` stays stuck nonzero for days/weeks, forcing
//!    `interp = 1.0f` on every calendar slot change (instant snapping / rapid
//!    transitions) and blocking calendar offset updates at `+0x2370c80`.
//!    NOPing the two offset calls (`+0x23710be` and `+0x23710da`) keeps
//!    expiration in the same unoffset `GAME_DATE` timebase used to compute it.
//!
//! Opt out with `VICTORY_WEATHER_FIX=0` (or `off` / `false`). Every site's
//! surrounding bytes are verified before patching so other builds are untouched.

/// A single byte-verified in-place patch site.
pub struct Site {
    pub name: &'static str,
    /// RVA of the verification window start.
    pub verify_at: usize,
    /// Expected bytes at [`Self::verify_at`] before patching.
    pub expected: &'static [u8],
    /// Offset from [`Self::verify_at`] where [`Self::replacement`] is written.
    pub patch_offset: usize,
    /// Replacement bytes (same length as the instructions replaced).
    pub replacement: &'static [u8],
}

/// All five weather progression fix sites in `game_scarlett_master.exe` (1.0.2.1).
pub const SITES: &[Site] = &[
    // 1. WORLD_SetWeatherByHashEx (+0x3e95141): `mov r8b, 1` -> `mov r8b, bl`
    //    so `SET_WEATHER_TYPE(..., persist=false, transition=true, ...)` respects `bPersist`.
    Site {
        name: "set_weather_ex_persist_arg",
        verify_at: 0x3e9_5138,
        expected: &[
            0x20, 0xca, // and dl, cl
            0x40, 0x08, 0xd7, // or dil, dl
            0x75, 0x26, // jne +0x26
            0x89, 0xc1, // mov ecx, eax
            0x41, 0xb0, 0x01, // mov r8b, 1
            0xe8, 0x67, 0xbd, 0x4d, 0xfe, // call WORLD_StartWeatherTransition
        ],
        patch_offset: 9,
        replacement: &[0x41, 0x88, 0xd8], // mov r8b, bl
    },
    // 2. UpdateOvertime (+0x2371c06): `xor edx, edx` -> `mov dl, 1`
    //    so `WORLD_SetWeatherTypePersist(target, allow_fallback=true)` never leaves WEATHER_FORCED stuck.
    Site {
        name: "overtime_persist_fallback",
        verify_at: 0x237_1c00,
        expected: &[
            0xf6, 0xe9, 0x29, 0x02, 0x00, 0x00, // (xor esi, esi) ; jmp +0x229
            0x31, 0xd2, // xor edx, edx
            0xe8, 0x03, 0xf0, 0xff, 0xff, // call WORLD_SetWeatherTypePersist
            0xc5, 0xf0, 0x57, // vxorps xmm1, xmm1, ...
        ],
        patch_offset: 6,
        replacement: &[0xb2, 0x01], // mov dl, 1
    },
    // 3. WORLD_SetWeatherByHashEx (+0x3e9518b): `xor edx, edx` -> `mov dl, 1`
    //    so non-persistent immediate weather sets fall back cleanly if absent from the active season.
    Site {
        name: "set_weather_ex_persist_fallback",
        verify_at: 0x3e9_5185,
        expected: &[
            0x4d, 0xfe, // (tail of call FUN_142371fa0)
            0xeb, 0xc0, // jmp -0x40
            0x89, 0xc1, // mov ecx, eax
            0x31, 0xd2, // xor edx, edx
            0xe8, 0x7e, 0xba, 0x4d, 0xfe, // call WORLD_SetWeatherTypePersist
            0xeb, 0xb5, // jmp -0x4b
            0xcc, // int3
        ],
        patch_offset: 6,
        replacement: &[0xb2, 0x01], // mov dl, 1
    },
    // 4. Scene weather controller (+0x334a4ab): `xor edx, edx` -> `mov dl, 1`
    //    so non-forced scene weather release falls back cleanly if absent from the active season.
    Site {
        name: "scene_weather_persist_fallback",
        verify_at: 0x334_a4a2,
        expected: &[
            0x31, 0xc9, // xor ecx, ecx
            0xe8, 0xf7, 0x7c, 0x02, 0xff, // call SetPaused(0)
            0x89, 0xe9, // mov ecx, ebp
            0x31, 0xd2, // xor edx, edx
            0xe8, 0x5e, 0x67, 0x02, 0xff, // call WORLD_SetWeatherTypePersist
        ],
        patch_offset: 9,
        replacement: &[0xb2, 0x01], // mov dl, 1
    },
    // 5a. HasHoldUntilExpired (+0x23710be): NOP `call AddDays(date, WEATHER_DAY_OFFSET)`
    //     so `HOLD_UNTIL_EPOCH` is compared in the same unoffset GAME_DATE timebase it was created in.
    Site {
        name: "hold_expire_raw_date_days",
        verify_at: 0x237_10b7,
        expected: &[
            0xc5, 0xfc, 0x11, 0x06, // vmovups [rsi], ymm0
            0xc5, 0xf8, 0x77, // vzeroupper
            0xe8, 0xdd, 0xbf, 0xe3, 0x02, // call AddDays
            0xc5, 0xfa, 0x10, 0x05, // vmovss xmm0, [WEATHER_TIME_OFFSET]
        ],
        patch_offset: 7,
        replacement: &[0x90; 5],
    },
    // 5b. HasHoldUntilExpired (+0x23710da): NOP `call AddSeconds(date, WEATHER_TIME_OFFSET * 86400)`
    //     for the same reason as 5a.
    Site {
        name: "hold_expire_raw_date_secs",
        verify_at: 0x237_10d6,
        expected: &[
            0xc5, 0xfa, 0x2c, 0xd0, // vcvttss2si edx, xmm0
            0xe8, 0xd1, 0xbe, 0xe3, 0x02, // call AddSeconds
            0x8b, 0x35, 0xe3, 0x50, 0x7d, 0x08, // mov esi, [HOLD_UNTIL_EPOCH]
            0x85, // (test esi, esi)
        ],
        patch_offset: 4,
        replacement: &[0x90; 5],
    },
];

/// Whether `VICTORY_WEATHER_FIX` asks for the patch (on by default; `0`, `off`,
/// or `false` disables it).
pub fn asked() -> bool {
    parse(std::env::var("VICTORY_WEATHER_FIX").ok().as_deref())
}

pub fn parse(set: Option<&str>) -> bool {
    !matches!(set.map(str::trim), Some("0" | "off" | "false"))
}

/// What became of the patch set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    /// All sites verified and patched.
    Done,
    /// At least one site did not match the expected retail bytes: nothing patched.
    Differs,
    Failed(&'static str),
}

/// Verifies all [`SITES`] against `image` (`size` bytes at `base`) before
/// writing any byte, then patches all of them atomically (all-or-nothing).
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> Patched {
    // SAFETY: caller's contract.
    unsafe { apply_sites(base, size, SITES) }
}

#[cfg(windows)]
unsafe fn apply_sites(base: usize, size: usize, sites: &[Site]) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut mismatched: Option<&'static str> = None;
    for site in sites {
        if site
            .verify_at
            .checked_add(site.expected.len())
            .is_none_or(|end| end > size)
        {
            tracing::warn!(site = site.name, "weather fix: not patched (outside the image)");
            return Patched::Failed("outside the image");
        }
        if site.patch_offset + site.replacement.len() > site.expected.len() {
            return Patched::Failed("patch exceeds verification window");
        }
        // SAFETY: checked inside the mapped image above.
        let there = unsafe {
            std::slice::from_raw_parts((base + site.verify_at) as *const u8, site.expected.len())
        };
        if there != site.expected {
            mismatched = Some(site.name);
            break;
        }
    }
    if let Some(name) = mismatched {
        tracing::warn!(
            site = name,
            "weather fix: not patched, bytes differ (another build?)"
        );
        return Patched::Differs;
    }

    for site in sites {
        let target = (base + site.verify_at + site.patch_offset) as *mut u8;
        let len = site.replacement.len();
        let mut old = 0;
        // SAFETY: inside mapped image and no title thread is running yet.
        unsafe {
            if VirtualProtect(target as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
                tracing::warn!(
                    site = site.name,
                    "weather fix: VirtualProtect failed"
                );
                return Patched::Failed("Windows would not make it writable");
            }
            std::ptr::copy_nonoverlapping(site.replacement.as_ptr(), target, len);
            VirtualProtect(target as *const _, len, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), target as *const _, len);
        }
    }

    tracing::info!(
        sites = sites.len(),
        "weather fix: patched CWeather persist/fallback/hold-expiry bugs (VICTORY_WEATHER_FIX)"
    );
    Patched::Done
}

/// Applies the weather fix if `VICTORY_WEATHER_FIX` is enabled (default on).
///
/// # Safety
/// Same as [`apply`].
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) -> Option<Patched> {
    if !asked() {
        tracing::info!("weather fix: disabled by VICTORY_WEATHER_FIX");
        return None;
    }
    // SAFETY: caller's contract.
    Some(unsafe { apply(base, size) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing_defaults_on() {
        assert!(parse(None));
        assert!(parse(Some("")));
        assert!(parse(Some("1")));
        assert!(parse(Some("on")));
        assert!(parse(Some("true")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("off")));
        assert!(!parse(Some(" false ")));
    }

    #[test]
    fn site_definitions_are_in_bounds() {
        assert_eq!(SITES.len(), 6);
        for site in SITES {
            assert!(
                site.patch_offset + site.replacement.len() <= site.expected.len(),
                "{}: patch exceeds expected window",
                site.name
            );
            assert_ne!(
                &site.expected[site.patch_offset..site.patch_offset + site.replacement.len()],
                site.replacement,
                "{}: replacement identical to original",
                site.name
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn patches_all_sites_atomically_and_rejects_partial_mismatch() {
        let mut buf = [0x90u8; 256];
        let mut test_sites = Vec::new();
        let mut cursor = 0usize;
        for site in SITES {
            buf[cursor..cursor + site.expected.len()].copy_from_slice(site.expected);
            test_sites.push(Site {
                name: site.name,
                verify_at: cursor,
                expected: site.expected,
                patch_offset: site.patch_offset,
                replacement: site.replacement,
            });
            cursor += site.expected.len() + 4;
        }

        // Corrupt last site -> verify nothing gets patched at all.
        let last = test_sites.last().unwrap();
        let saved = buf[last.verify_at];
        buf[last.verify_at] ^= 0xff;
        assert_eq!(
            unsafe { apply_sites(buf.as_ptr() as usize, buf.len(), &test_sites) },
            Patched::Differs
        );
        assert_eq!(
            &buf[test_sites[0].verify_at..test_sites[0].verify_at + test_sites[0].expected.len()],
            test_sites[0].expected
        );

        // Restore -> all sites patch cleanly.
        buf[last.verify_at] = saved;
        assert_eq!(
            unsafe { apply_sites(buf.as_ptr() as usize, buf.len(), &test_sites) },
            Patched::Done
        );
        for site in &test_sites {
            let mut want = site.expected.to_vec();
            want[site.patch_offset..site.patch_offset + site.replacement.len()]
                .copy_from_slice(site.replacement);
            assert_eq!(
                &buf[site.verify_at..site.verify_at + site.expected.len()],
                want.as_slice(),
                "site {} bytes after patch",
                site.name
            );
        }

        // Re-applying sees already-patched bytes and does nothing.
        assert_eq!(
            unsafe { apply_sites(buf.as_ptr() as usize, buf.len(), &test_sites) },
            Patched::Differs
        );
    }
}
