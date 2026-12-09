//! Zero-hit ray-tracing shader-binning and RT gather pruning when no BVH runs
//! (`VICTORY_NORT_PRUNE`, on at Tier 2 by default when `!bvh_builder && !hw_rt`).
//!
//! When `VICTORY_BVH_BUILDER=0` and `VICTORY_HW_RT=0`, ReVIctory stubs out the
//! title's BVH builder so every ray misses (`ambient` stand-in supplies diffuse
//! GI), yet `IsRtEnabled(0)` (`sub_144FD8550`) still returns `1` inside the
//! title. Every frame therefore still executes:
//! - 6× `CS_GenerateShaderBinOffsets` (`0.27–0.33 ms/f`) + `ShaderBin_Pass0/2`
//! - 6× zero-hit material-shader-bin `ExecuteIndirect` loops across ScreenProbe
//!   GI (`sub_14356BD00`), Specular Reflections (`sub_143594A70`, 2×/f), and
//!   World Radiance Cache (`indirect_light_probes` P1/P2/P3)
//! - RT-enabled `deferred_tiled` `CS_Gather_Classified_1` (`0.12–0.24 ms/f`)
//!   instead of non-RT `CS_Gather_Classified_0` (`+0xA8`).
//!
//! Every patch site verifies its full expected surrounding byte sequence on
//! retail build `b99f876b74d4a77f` (`game_scarlett_master.exe` v1.0.2.1) before
//! writing a single byte; another build is left untouched.
//!
//! Modes via `VICTORY_NORT_PRUNE`:
//! - `0` / `off` / `false` / `no`: disabled (leave stock code untouched)
//! - unset / `1` / `on` / `true`: **Tier 2** (safe default: prunes zero-hit
//!   material-bin loops, WRC RT trace/binning/shading pipelines, and switches
//!   `deferred_tiled` to non-RT gather while preserving `CS_ScreenProbe_RayMiss`,
//!   SSR, and `CS_RayMiss`)
//! - `2` / `aggressive`: **Tier 2 + Tier 3** (additionally skips ScreenProbe GI
//!   BVH ray-binning/trace fallback and Specular Reflections post-SSR BVH trace).

use crate::frame_rate::Patched;

/// The retail title build these offsets belong to (first 16 hex digits).
const SUPPORTED_BUILD: &str = "b99f876b74d4a77f";

/// One verified code patch: verifies `expected` at `verify_at`, then writes
/// `replacement` at `patch_at` (which must lie strictly inside
/// `verify_at..verify_at + expected.len()`).
struct Site {
    what: &'static str,
    verify_at: usize,
    expected: &'static [u8],
    patch_at: usize,
    replacement: &'static [u8],
}

/// `xor eax, eax; nop; nop; nop` — replaces 5-byte `call sub_144FD8550`.
const XOR_EAX_NOP3: &[u8] = &[0x31, 0xC0, 0x90, 0x90, 0x90];

/// Safe Tier 2 sites (15 total): zero-hit RT material-bin loops, WRC P1/P2/P3
/// RT pipelines, and `deferred_tiled` RT → non-RT gather switch.
const TIER2_SITES: &[Site] = &[
    // 2A. ScreenProbe GI material-hit bin loop (`sub_14356BD00`):
    // Skip `0..N_mat-1` zero-hit bins, falling straight through to pass 45
    // `CS_ScreenProbe_RayMiss`.
    Site {
        what: "screenprobe: skip zero-hit material bin loop (keep RayMiss)",
        verify_at: 0x356c28e,
        expected: &[
            0xE8, 0xFD, 0x2B, 0x05, 0x02, // call sub_1455BEE90
            0x83, 0xF8, 0x01, // cmp eax, 1
            0x0F, 0x85, 0x65, 0x01, 0x00, 0x00, // jnz loc_14356C401
        ],
        patch_at: 0x356c296,
        replacement: &[0x90, 0x90, 0x90, 0x90, 0x90, 0x90],
    },
    // 2B. Specular Reflections material-hit bin loop (`sub_143594A70`, 2x/f):
    // Skip `0..N_mat-1` zero-hit bins in both opaque & water/alpha passes
    // while keeping SSR, `CS_RayMiss`, and temporal resolve.
    Site {
        what: "reflections: skip zero-hit material bin loop (keep SSR + RayMiss)",
        verify_at: 0x3594f0c,
        expected: &[
            0x83, 0x3D, 0x41, 0xBB, 0xE8, 0x04, 0x00, // cmp dword ptr [xmmword_148420A50+4], 0
            0x0F, 0x84, 0x5C, 0x02, 0x00, 0x00, // jz loc_143595175
        ],
        patch_at: 0x3594f13,
        replacement: &[0xE9, 0x5D, 0x02, 0x00, 0x00, 0x90],
    },
    // 2C. WRC (`indirect_light_probes`) P1/P2/P3 RT pipelines (12 sites):
    // Replace `call IsRtEnabled(0)` (`sub_144FD8550`) with `xor eax, eax`.
    Site {
        what: "wrc p1: skip ShaderBin_Pass0",
        verify_at: 0xad5715,
        expected: &[
            0x31, 0xC9, 0xE8, 0x34, 0x2E, 0x50, 0x04, 0x84, 0xC0, 0x0F, 0x84, 0x74, 0x01, 0x00, 0x00,
        ],
        patch_at: 0xad5717,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p1: skip BVH trace",
        verify_at: 0x3574684,
        expected: &[
            0x31, 0xC9, 0xE8, 0xC5, 0x3E, 0xA6, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x41, 0x02, 0x00, 0x00,
        ],
        patch_at: 0x3574686,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p1: skip CS_GenerateShaderBinOffsets + Pass2",
        verify_at: 0x357502d,
        expected: &[
            0x31, 0xC9, 0xE8, 0x1C, 0x35, 0xA6, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x08, 0x04, 0x00, 0x00,
        ],
        patch_at: 0x357502f,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p1: skip material-bin loop (keep sky fallback)",
        verify_at: 0x3575d34,
        expected: &[
            0x31, 0xC9, 0xE8, 0x15, 0x28, 0xA6, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x9F, 0x04, 0x00, 0x00,
        ],
        patch_at: 0x3575d36,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p2: skip ShaderBin_Pass0",
        verify_at: 0x27fd0a,
        expected: &[
            0x31, 0xC9, 0xE8, 0x3F, 0x88, 0xD5, 0x04, 0x84, 0xC0, 0x0F, 0x84, 0x74, 0x01, 0x00, 0x00,
        ],
        patch_at: 0x27fd0c,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p2: skip BVH trace",
        verify_at: 0x357a9a6,
        expected: &[
            0x31, 0xC9, 0xE8, 0xA3, 0xDB, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x98, 0x02, 0x00, 0x00,
        ],
        patch_at: 0x357a9a8,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p2: skip CS_GenerateShaderBinOffsets + Pass2",
        verify_at: 0x357af7e,
        expected: &[
            0x31, 0xC9, 0xE8, 0xCB, 0xD5, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x08, 0x04, 0x00, 0x00,
        ],
        patch_at: 0x357af80,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p2: skip material-bin loop",
        verify_at: 0x357b9b0,
        expected: &[
            0x31, 0xC9, 0xE8, 0x99, 0xCB, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0xA9, 0x07, 0x00, 0x00,
        ],
        patch_at: 0x357b9b2,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p3: skip ShaderBin_Pass0",
        verify_at: 0x202fa3d,
        expected: &[
            0x31, 0xC9, 0xE8, 0x0C, 0x8B, 0xFA, 0x02, 0x84, 0xC0, 0x0F, 0x84, 0xBA, 0x02, 0x00, 0x00,
        ],
        patch_at: 0x202fa3f,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p3: skip BVH trace",
        verify_at: 0x358192c,
        expected: &[
            0x31, 0xC9, 0xE8, 0x1D, 0x6C, 0xA5, 0x01, 0x84, 0xC0, 0x74, 0x0D,
        ],
        patch_at: 0x358192e,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p3: skip CS_GenerateShaderBinOffsets + Pass2",
        verify_at: 0x35820e5,
        expected: &[
            0x31, 0xC9, 0xE8, 0x64, 0x64, 0xA5, 0x01, 0x84, 0xC0, 0x74, 0x09,
        ],
        patch_at: 0x35820e7,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc p3: skip material-bin loop",
        verify_at: 0x3582bce,
        expected: &[
            0x31, 0xC9, 0xE8, 0x7B, 0x59, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0xF5, 0x03, 0x00, 0x00,
        ],
        patch_at: 0x3582bd0,
        replacement: XOR_EAX_NOP3,
    },
    // 2D. Deferred tiled local lights (`sub_1416C8260`):
    // Switch RT `CS_Gather_Classified_1` (+0xC0) -> non-RT `CS_Gather_Classified_0` (+0xA8)
    // and skip TLAS bind/unbind.
    Site {
        what: "deferred_tiled: switch RT CS_Gather_Classified_1 -> non-RT gather",
        verify_at: 0x16c9516,
        expected: &[
            0x31, 0xC9, 0xE8, 0x33, 0xF0, 0x90, 0x03, 0x48, 0x83, 0xC4, 0x20, 0x41, 0x89, 0xC5,
            0x84, 0xC0, 0x0F, 0x84, 0x97, 0x00, 0x00, 0x00,
        ],
        patch_at: 0x16c9518,
        replacement: XOR_EAX_NOP3,
    },
];

/// Opt-in Tier 3 sites (`VICTORY_NORT_PRUNE=2`): ScreenProbe GI no-BVH
/// ray-binning + fallback trace, and Specular Reflections post-SSR BVH trace skip.
const TIER3_SITES: &[Site] = &[
    Site {
        what: "screenprobe (tier3): skip 3x BVH ray-binning passes",
        verify_at: 0x3568393,
        expected: &[0xE8, 0xB8, 0x01, 0xA7, 0x01, 0x8A, 0x1D, 0x6A, 0x1D, 0x20, 0x05],
        patch_at: 0x3568393,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "screenprobe (tier3): switch TraceRays_BVH -> TraceRays_Fallback",
        verify_at: 0x356b76c,
        expected: &[
            0x31, 0xC9, 0x89, 0xC3, 0xE8, 0xDB, 0xCD, 0xA6, 0x01, 0x44, 0x8A, 0x35, 0x8C, 0xE9,
            0x1F, 0x05,
        ],
        patch_at: 0x356b770,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "reflections (tier3): skip post-SSR BVH trace #1",
        verify_at: 0x3593cb4,
        expected: &[
            0x31, 0xC9, 0xE8, 0x95, 0x48, 0xA4, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0xFF, 0x03, 0x00, 0x00,
        ],
        patch_at: 0x3593cb6,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "reflections (tier3): skip post-SSR BVH trace #2",
        verify_at: 0x3593d98,
        expected: &[
            0x31, 0xC9, 0xE8, 0xB1, 0x47, 0xA4, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x1B, 0x03, 0x00, 0x00,
        ],
        patch_at: 0x3593d9a,
        replacement: XOR_EAX_NOP3,
    },
];

/// Pruning tier parsed from `VICTORY_NORT_PRUNE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Tier2,
    Tier3,
}

/// Parses `VICTORY_NORT_PRUNE` (`0`/`off` → `Off`; `2`/`aggressive` → `Tier3`;
/// unset/`1`/`on` → `Tier2`).
pub fn parse(value: Option<&str>) -> Mode {
    match value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => Mode::Off,
        Some("2" | "tier3" | "aggressive") => Mode::Tier3,
        _ => Mode::Tier2,
    }
}

/// Returns the active pruning mode for this run given whether any RT BVH path
/// (`VICTORY_BVH_BUILDER=1` or `VICTORY_HW_RT=1`) is enabled.
pub fn asked(rt_active: bool) -> Mode {
    if rt_active {
        return Mode::Off;
    }
    parse(std::env::var("VICTORY_NORT_PRUNE").ok().as_deref())
}

#[cfg(windows)]
unsafe fn write_site(base: usize, size: usize, site: &Site) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let verify_end = match site.verify_at.checked_add(site.expected.len()) {
        Some(end) if end <= size => end,
        _ => return Patched::Failed("verify window outside image"),
    };
    let patch_end = match site.patch_at.checked_add(site.replacement.len()) {
        Some(end) if site.patch_at >= site.verify_at && end <= verify_end => end,
        _ => return Patched::Failed("patch window outside verify window"),
    };
    let _ = patch_end;
    let verify_ptr = (base + site.verify_at) as *const u8;
    // SAFETY: `verify_at..verify_end` lies within the mapped image.
    let actual = unsafe { std::slice::from_raw_parts(verify_ptr, site.expected.len()) };
    if actual != site.expected {
        return Patched::Differs;
    }
    let patch_ptr = (base + site.patch_at) as *mut u8;
    let len = site.replacement.len();
    let mut old = 0u32;
    // SAFETY: `patch_at..patch_at+len` lies inside the mapped image and no
    // title code runs yet.
    unsafe {
        if VirtualProtect(patch_ptr as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Patched::Failed("VirtualProtect failed");
        }
        std::ptr::copy_nonoverlapping(site.replacement.as_ptr(), patch_ptr, len);
        VirtualProtect(patch_ptr as *const _, len, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), patch_ptr as *const _, len);
    }
    Patched::Done
}

#[cfg(windows)]
unsafe fn apply_sites(base: usize, size: usize, hash: &str, sites: &[Site]) -> usize {
    if !hash.starts_with(SUPPORTED_BUILD) {
        return 0;
    }
    let mut applied = 0usize;
    for site in sites {
        // SAFETY: forwarded from caller's contract.
        match unsafe { write_site(base, size, site) } {
            Patched::Done => applied += 1,
            Patched::Differs => {
                tracing::warn!(
                    what = site.what,
                    site = %format_args!("{:#x}", site.patch_at),
                    "nort prune: skipped, bytes differ from retail 1.0.2.1"
                );
            }
            Patched::Failed(why) => {
                tracing::warn!(
                    what = site.what,
                    site = %format_args!("{:#x}", site.patch_at),
                    why,
                    "nort prune: failed"
                );
            }
        }
    }
    applied
}

/// Applies zero-hit RT shader-binning / RT gather pruning when no BVH runs
/// (`!rt_active`) and `VICTORY_NORT_PRUNE` allows it. Returns patched site count.
///
/// # Safety
/// `base..base + size` is the mapped title image of `hash`, and no title
/// thread runs yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, hash: &str, rt_active: bool) -> usize {
    let mode = asked(rt_active);
    if mode == Mode::Off {
        return 0;
    }
    // SAFETY: caller's contract.
    let mut applied = unsafe { apply_sites(base, size, hash, TIER2_SITES) };
    let mut total = TIER2_SITES.len();
    if mode == Mode::Tier3 {
        // SAFETY: caller's contract.
        applied += unsafe { apply_sites(base, size, hash, TIER3_SITES) };
        total += TIER3_SITES.len();
    }
    if applied > 0 {
        tracing::info!(
            ?mode,
            applied,
            of = total,
            "nort prune: patched zero-hit RT shader-binning & RT gather sites (VICTORY_NORT_PRUNE)"
        );
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes_and_respects_rt_active() {
        assert_eq!(parse(None), Mode::Tier2);
        assert_eq!(parse(Some("1")), Mode::Tier2);
        assert_eq!(parse(Some("on")), Mode::Tier2);
        assert_eq!(parse(Some("2")), Mode::Tier3);
        assert_eq!(parse(Some("aggressive")), Mode::Tier3);
        for off in ["0", "off", "FALSE", " no "] {
            assert_eq!(parse(Some(off)), Mode::Off);
        }
        assert_eq!(asked(true), Mode::Off);
    }

    #[test]
    fn every_site_has_valid_window_and_call_rel32_hits_is_rt_enabled() {
        const IS_RT_ENABLED_RVA: i64 = 0x4fd8550;
        for site in TIER2_SITES.iter().chain(TIER3_SITES.iter()) {
            assert!(site.patch_at >= site.verify_at, "{}", site.what);
            let rel = site.patch_at - site.verify_at;
            assert!(rel + site.replacement.len() <= site.expected.len(), "{}", site.what);
            if site.replacement == XOR_EAX_NOP3 {
                assert_eq!(site.expected[rel], 0xE8, "expected CALL opcode at {}", site.what);
                let disp = i32::from_le_bytes(site.expected[rel + 1..rel + 5].try_into().unwrap());
                let target = (site.patch_at as i64) + 5 + (disp as i64);
                assert_eq!(target, IS_RT_ENABLED_RVA, "bad CALL target in {}", site.what);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn another_build_is_left_alone() {
        // SAFETY: build hash check returns immediately before dereferencing `base`.
        assert_eq!(unsafe { apply_sites(0, 0, "other-build", TIER2_SITES) }, 0);
    }

    #[cfg(windows)]
    #[test]
    fn write_site_verifies_full_window_and_rejects_second_pass() {
        let mut buf = vec![0xCCu8; 64];
        let site = Site {
            what: "test",
            verify_at: 8,
            expected: &[0x31, 0xC9, 0xE8, 0x11, 0x22, 0x33, 0x44, 0x84, 0xC0],
            patch_at: 10,
            replacement: XOR_EAX_NOP3,
        };
        buf[8..17].copy_from_slice(site.expected);
        // SAFETY: `buf` is a live writable slice of 64 bytes.
        assert_eq!(unsafe { write_site(buf.as_mut_ptr() as usize, buf.len(), &site) }, Patched::Done);
        assert_eq!(&buf[8..17], &[0x31, 0xC9, 0x31, 0xC0, 0x90, 0x90, 0x90, 0x84, 0xC0]);
        assert_eq!(unsafe { write_site(buf.as_mut_ptr() as usize, buf.len(), &site) }, Patched::Differs);
    }
}
