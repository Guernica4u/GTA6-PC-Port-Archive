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

/// 5-byte `nop` — skips a 5-byte `call` to a void RT/shader-bin helper.
const NOP5: &[u8] = &[0x90, 0x90, 0x90, 0x90, 0x90];

/// 1-byte `ret` — returns immediately from a void pure-GPU BVH wrapper whose
/// `XboxBvhBuilder` calls are stubbed in NoRT mode (avoiding dead NULL UAV
/// `ResourceBarrier` full-pipe drains and command-list opens).
const RET1: &[u8] = &[0xC3];

/// 3-byte `xor eax, eax; ret` — returns `false`/`0` immediately from an
/// RT-gated helper whose side effects must not run when NoRT mode is active.
const XOR_EAX_RET: &[u8] = &[0x31, 0xC0, 0xC3];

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

/// Opt-in Tier 4 sites (`VICTORY_NORT_PRUNE=3`): remaining unpatched WRC RT
/// passes (`sub_1435797D0`, `sub_143580E20`, `sub_143583000`, `sub_143584170`),
/// Reflections RT pass (`sub_143598FE0`) + CPU hit readback (`sub_1455798B0`),
/// and redundant ScreenProbe TLAS bind/unbind pairs (`sub_14356B6B0`,
/// `sub_14356BD00`, `sub_14356F2B0`).
const TIER4_SITES: &[Site] = &[
    Site {
        what: "wrc (tier4): sub_1435797D0 skip TLAS bind + pass +42",
        verify_at: 0x357995b,
        expected: &[
            0x31, 0xC9, 0xE8, 0xEE, 0xEB, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x44, 0x03, 0x00, 0x00,
        ],
        patch_at: 0x357995d,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc (tier4): sub_1435797D0 skip pass +61",
        verify_at: 0x3579ccb,
        expected: &[
            0x31, 0xC9, 0xE8, 0x7E, 0xE8, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0xD9, 0x02, 0x00, 0x00,
        ],
        patch_at: 0x3579ccd,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc (tier4): sub_143580E20 skip passes +1584/+1608",
        verify_at: 0x3580e31,
        expected: &[0x31, 0xC9, 0xE8, 0x18, 0x77, 0xA5, 0x01, 0x84, 0xC0, 0x74, 0x09],
        patch_at: 0x3580e33,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc (tier4): sub_143583000 skip RT pass +1728",
        verify_at: 0x358320c,
        expected: &[
            0xC1, 0xEB, 0x02, 0xE8, 0x3C, 0x53, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x5C, 0x03, 0x00, 0x00,
        ],
        patch_at: 0x358320f,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc (tier4): sub_143584170 skip pass +1560",
        verify_at: 0x3584191,
        expected: &[
            0x31, 0xC9, 0xE8, 0xB8, 0x43, 0xA5, 0x01, 0x84, 0xC0, 0x0F, 0x84, 0x24, 0x02, 0x00, 0x00,
        ],
        patch_at: 0x3584193,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "reflections (tier4): sub_143598FE0 skip TLAS + pass +744",
        verify_at: 0x3598fee,
        expected: &[
            0x31, 0xC9, 0xE8, 0x5B, 0xF5, 0xA3, 0x01, 0x80, 0x3D, 0x10, 0x51, 0x1D, 0x05, 0x01,
            0x0F, 0x85, 0xCB, 0x03, 0x00, 0x00,
        ],
        patch_at: 0x3598ff0,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "reflections (tier4): sub_1455798B0 skip RT hit readback",
        verify_at: 0x55798e9,
        expected: &[
            0x31, 0xC9, 0xE8, 0x60, 0xEC, 0xA5, 0xFF, 0x84, 0xC0, 0x0F, 0x84, 0x10, 0x01, 0x00, 0x00,
        ],
        patch_at: 0x55798eb,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "screenprobe (tier4): sub_14356B6B0 skip redundant TLAS bind/unbind",
        verify_at: 0x356b8d1,
        expected: &[
            0x31, 0xC9, 0xE8, 0x78, 0xCC, 0xA6, 0x01, 0x41, 0x89, 0xC6, 0x84, 0xC0, 0x74, 0x22,
        ],
        patch_at: 0x356b8d3,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "screenprobe (tier4): sub_14356BD00 skip redundant TLAS bind/unbind",
        verify_at: 0x356c0c2,
        expected: &[
            0x31, 0xC9, 0xE8, 0x87, 0xC4, 0xA6, 0x01, 0x41, 0x89, 0xC6, 0x84, 0xC0, 0x74, 0x22,
        ],
        patch_at: 0x356c0c4,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "screenprobe (tier4): sub_14356F2B0 skip redundant TLAS bind/unbind",
        verify_at: 0x356f37f,
        expected: &[
            0x31, 0xC9, 0xE8, 0xCA, 0x91, 0xA6, 0x01, 0x89, 0xC3, 0x84, 0xC0, 0x74, 0x22,
        ],
        patch_at: 0x356f381,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "reflections (tier4): sub_140A52D90 skip RT resource barriers",
        verify_at: 0xa52d96,
        expected: &[
            0x31, 0xC9, 0xE8, 0xB3, 0x57, 0x58, 0x04, 0x80, 0x3D, 0x68, 0xB3, 0xD1, 0x07, 0x01,
            0x0F, 0x85, 0x4D, 0x02, 0x00, 0x00,
        ],
        patch_at: 0xa52d98,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "screenprobe (tier4): sub_143567D20 skip redundant TLAS bind",
        verify_at: 0x3567dd4,
        expected: &[
            0x31, 0xC9, 0xE8, 0x75, 0x07, 0xA7, 0x01, 0x89, 0xC3, 0x84, 0xC0, 0x74, 0x22,
        ],
        patch_at: 0x3567dd6,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "reflections (tier4): sub_14359A320 skip redundant TLAS bind/unbind #2",
        verify_at: 0x359a3a1,
        expected: &[
            0x48, 0x8B, 0xB0, 0xA8, 0x12, 0x00, 0x00, 0xE8, 0xA3, 0xE1, 0xA3, 0x01, 0x89, 0xC3,
            0x84, 0xC0, 0x74, 0x22,
        ],
        patch_at: 0x359a3a8,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "wrc (tier4): sub_14027FEC0 skip redundant TLAS bind",
        verify_at: 0x27fec9,
        expected: &[
            0x31, 0xC9, 0x89, 0xD7, 0xE8, 0x7E, 0x86, 0xD5, 0x04, 0x84, 0xC0, 0x74, 0x19,
        ],
        patch_at: 0x27fecd,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "rt (tier4): sub_1404E69F0 skip RT context helper sub_1404E7570",
        verify_at: 0x4e6c27,
        expected: &[
            0x31, 0xC9, 0xE8, 0x22, 0x19, 0xAF, 0x04, 0x84, 0xC0, 0x74, 0x19,
        ],
        patch_at: 0x4e6c29,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "screenprobe (tier4): sub_143571AA0 skip redundant TLAS bind",
        verify_at: 0x3572247,
        expected: &[
            0x45, 0x31, 0xC0, 0x45, 0x31, 0xC9, 0x89, 0x44, 0x24, 0x20, 0xE8, 0x3A, 0x1F, 0xBE,
            0x01,
        ],
        patch_at: 0x3572251,
        replacement: NOP5,
    },
    // Reflections ray-binning (`sub_143598EF0` -> `sub_1435915A0`): force
    // `bl = 0` so `CS_ClearRayBins`, `CS_GenerateRayBinOffsets`, and
    // `CS_GenerateRayBins` are skipped and `CS_RayBudgeting_Cull` runs without
    // dead ray-bin histogram writes (its sole consumer is the Tier-3-skipped
    // post-SSR BVH trace; SSR, `CS_RayMiss`, and temporal resolve are untouched).
    Site {
        what: "reflections (tier4): sub_143598EF0 skip dead RayBinning passes (keep SSR + RayMiss)",
        verify_at: 0x3598fa8,
        expected: &[
            0x83, 0xBF, 0xA0, 0x09, 0x00, 0x00, 0x03, 0x0F, 0x92, 0xC1, 0xE8, 0xE9, 0x85, 0xFF,
            0xFF, 0x48,
        ],
        patch_at: 0x3598faf,
        replacement: &[0x31, 0xC9, 0x90],
    },
    // Pure-GPU void `XboxBvhBuilder` compact/rehydrate wrappers (compute &
    // graphics pairs): touch zero CPU globals and only emit stubbed BVH calls
    // plus dead `ResourceBarrier(1, NULL UAV)` full-pipe GPU drains.
    Site {
        what: "bvh (tier4): sub_140BD96A0 skip dead compute compact BLAS + NULL UAV barrier",
        verify_at: 0xbd96a0,
        expected: &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83,
            0xEC, 0x58,
        ],
        patch_at: 0xbd96a0,
        replacement: RET1,
    },
    Site {
        what: "bvh (tier4): sub_1424908F0 skip dead graphics compact BLAS + NULL UAV barrier",
        verify_at: 0x24908f0,
        expected: &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83,
            0xEC, 0x58,
        ],
        patch_at: 0x24908f0,
        replacement: RET1,
    },
    Site {
        what: "bvh (tier4): sub_140EA6C60 skip dead compute rehydrate AS + NULL UAV barrier",
        verify_at: 0xea6c60,
        expected: &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81,
            0xEC, 0xE8,
        ],
        patch_at: 0xea6c60,
        replacement: RET1,
    },
    Site {
        what: "bvh (tier4): sub_142490A20 skip dead graphics rehydrate AS + NULL UAV barrier",
        verify_at: 0x2490a20,
        expected: &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81,
            0xEC, 0xE8,
        ],
        patch_at: 0x2490a20,
        replacement: RET1,
    },
    // Compute & graphics BVH build wrappers (`sub_140FE4E50` / `sub_142490110`):
    // jump straight to the stack-balanced epilogue (`0xfe5580` / `0x2490840`)
    // on the BLAS path and immediately after the `bl == 0` ping-pong toggle on
    // the TLAS path, eliminating stubbed `XboxBvhBuilder` calls, dead
    // `CopyBufferRegion`s, and 5x `ResourceBarrier(1, NULL UAV)` full-pipe drains.
    Site {
        what: "bvh (tier4): sub_140FE4E50 BLAS path jump to epilogue (skip stub + NULL UAV barriers)",
        verify_at: 0xfe4eb4,
        expected: &[
            0x84, 0xDB, 0x74, 0x39, 0x49, 0x8B, 0x4D, 0x48, 0x48, 0x85, 0xC9, 0x75, 0x14, 0x48,
            0x83, 0xEC,
        ],
        patch_at: 0xfe4eb8,
        replacement: &[0xE9, 0xC3, 0x06, 0x00, 0x00],
    },
    Site {
        what: "bvh (tier4): sub_140FE4E50 TLAS post-toggle jump to epilogue (skip stub + NULL UAV barriers)",
        verify_at: 0xfe4f09,
        expected: &[
            0x48, 0xC7, 0x04, 0xC1, 0x00, 0x00, 0x00, 0x00, 0x49, 0x8B, 0x45, 0x48, 0x48, 0x85,
            0xC0, 0x75,
        ],
        patch_at: 0xfe4f11,
        replacement: &[0xE9, 0x6A, 0x06, 0x00, 0x00],
    },
    Site {
        what: "bvh (tier4): sub_142490110 BLAS path jump to epilogue (skip stub + NULL UAV barriers)",
        verify_at: 0x2490174,
        expected: &[
            0x84, 0xDB, 0x74, 0x39, 0x49, 0x8B, 0x4D, 0x48, 0x48, 0x85, 0xC9, 0x75, 0x14, 0x48,
            0x83, 0xEC,
        ],
        patch_at: 0x2490178,
        replacement: &[0xE9, 0xC3, 0x06, 0x00, 0x00],
    },
    Site {
        what: "bvh (tier4): sub_142490110 TLAS post-toggle jump to epilogue (skip stub + NULL UAV barriers)",
        verify_at: 0x24901c9,
        expected: &[
            0x48, 0xC7, 0x04, 0xC1, 0x00, 0x00, 0x00, 0x00, 0x49, 0x8B, 0x45, 0x48, 0x48, 0x85,
            0xC0, 0x75,
        ],
        patch_at: 0x24901d1,
        replacement: &[0xE9, 0x6A, 0x06, 0x00, 0x00],
    },
    // Remaining TLAS descriptor bind/unbind helpers gated on `IsRtEnabled`:
    // skip all TLAS SRV slot writes/clears across remaining callers.
    Site {
        what: "rt (tier4): sub_144FD8630 skip TLAS unbind helper",
        verify_at: 0x4fd8638,
        expected: &[
            0x31, 0xC9, 0xE8, 0x11, 0xFF, 0xFF, 0xFF, 0x84, 0xC0, 0x74, 0x14, 0x48, 0x8B, 0x0D,
            0x7E, 0xF7,
        ],
        patch_at: 0x4fd863a,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "rt (tier4): sub_144FD86A0 skip TLAS bind helper",
        verify_at: 0x4fd86a9,
        expected: &[
            0x31, 0xC9, 0x89, 0xD6, 0xE8, 0x9E, 0xFE, 0xFF, 0xFF, 0x84, 0xC0, 0x74, 0x18, 0x48,
            0x8B, 0x0D,
        ],
        patch_at: 0x4fd86ad,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "rt (tier4): sub_144FD8C10 skip TLAS slot clear helper (11 callers)",
        verify_at: 0x4fd8c19,
        expected: &[
            0x89, 0xD1, 0x89, 0xD6, 0xE8, 0x2E, 0xF9, 0xFF, 0xFF, 0x84, 0xC0, 0x74, 0x18, 0x48,
            0x8B, 0x0D,
        ],
        patch_at: 0x4fd8c1d,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "rt (tier4): sub_144FD8C50 skip TLAS slot unbind helper (16 callers)",
        verify_at: 0x4fd8c56,
        expected: &[
            0x48, 0x89, 0xD6, 0x44, 0x89, 0xC2, 0xE8, 0x0F, 0xF9, 0xFF, 0xFF, 0x84, 0xC0, 0x74,
            0x5C, 0x48,
        ],
        patch_at: 0x4fd8c5c,
        replacement: XOR_EAX_NOP3,
    },
    Site {
        what: "rtdirectionalshadows (tier4): sub_145374FF0 return 0 (skip 5x BVH RT shadow traces + half-res depth copy; keep raster/screen-space cascade shadows)",
        verify_at: 0x5374ff0,
        expected: &[
            0x48, 0x83, 0xEC, 0x28, 0xF6, 0xC1, 0x01, 0x75, 0x1B, 0xE8, 0x62, 0xF1, 0xDD, 0xFF,
            0x89, 0xC1,
        ],
        patch_at: 0x5374ff0,
        replacement: XOR_EAX_RET,
    },
    Site {
        what: "rtdirectionalshadows (tier4): sub_1406B6EB0 skip RT directional shadow prep",
        verify_at: 0x6b6ec1,
        expected: &[
            0x89, 0xC1, 0xE8, 0x88, 0x16, 0x92, 0x04, 0x31, 0xFF, 0x84, 0xC0, 0x74, 0x15, 0x31,
            0xC9, 0xE8,
        ],
        patch_at: 0x6b6ec3,
        replacement: XOR_EAX_NOP3,
    },
];

/// Pruning tier parsed from `VICTORY_NORT_PRUNE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Tier2,
    Tier3,
    Tier4,
}

/// Parses `VICTORY_NORT_PRUNE` (`0`/`off` → `Off`; `2`/`aggressive` → `Tier3`;
/// `3`/`full` → `Tier4`; unset/`1`/`on` → `Tier2`).
pub fn parse(value: Option<&str>) -> Mode {
    match value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => Mode::Off,
        Some("2" | "tier3" | "aggressive") => Mode::Tier3,
        Some("3" | "tier4" | "full") => Mode::Tier4,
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
    if matches!(mode, Mode::Tier3 | Mode::Tier4) {
        // SAFETY: caller's contract.
        applied += unsafe { apply_sites(base, size, hash, TIER3_SITES) };
        total += TIER3_SITES.len();
    }
    if mode == Mode::Tier4 {
        // SAFETY: caller's contract.
        applied += unsafe { apply_sites(base, size, hash, TIER4_SITES) };
        total += TIER4_SITES.len();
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
        assert_eq!(parse(Some("3")), Mode::Tier4);
        assert_eq!(parse(Some("full")), Mode::Tier4);
        for off in ["0", "off", "FALSE", " no "] {
            assert_eq!(parse(Some(off)), Mode::Off);
        }
        assert_eq!(asked(true), Mode::Off);
    }

    #[test]
    fn every_site_has_valid_window_and_call_rel32_hits_is_rt_enabled() {
        const IS_RT_ENABLED_RVA: i64 = 0x4fd8550;
        const RT_MGR_IS_RT_ENABLED_RVA: i64 = 0x4fd8570;
        const KNOWN_VOID_RT_HELPERS: [i64; 1] = [
            0x5154190, // TLAS bind
        ];
        for site in TIER2_SITES.iter().chain(TIER3_SITES.iter()).chain(TIER4_SITES.iter()) {
            assert!(site.patch_at >= site.verify_at, "{}", site.what);
            let rel = site.patch_at - site.verify_at;
            assert!(rel + site.replacement.len() <= site.expected.len(), "{}", site.what);
            if site.replacement == XOR_EAX_NOP3 {
                assert_eq!(site.expected[rel], 0xE8, "expected CALL opcode at {}", site.what);
                let disp = i32::from_le_bytes(site.expected[rel + 1..rel + 5].try_into().unwrap());
                let target = (site.patch_at as i64) + 5 + (disp as i64);
                assert!(
                    target == IS_RT_ENABLED_RVA || target == RT_MGR_IS_RT_ENABLED_RVA,
                    "bad CALL target {target:#x} in {}",
                    site.what
                );
            } else if site.replacement == [0x31, 0xC9, 0x90] {
                assert_eq!(&site.expected[rel..rel + 3], &[0x0F, 0x92, 0xC1], "expected setb cl in {}", site.what);
            } else if site.replacement == NOP5 {
                assert_eq!(site.expected[rel], 0xE8, "expected CALL opcode at {}", site.what);
                let disp = i32::from_le_bytes(site.expected[rel + 1..rel + 5].try_into().unwrap());
                let target = (site.patch_at as i64) + 5 + (disp as i64);
                assert!(
                    KNOWN_VOID_RT_HELPERS.contains(&target),
                    "unexpected NOP5 CALL target {target:#x} in {}",
                    site.what
                );
            } else if site.replacement == RET1 || site.replacement == XOR_EAX_RET {
                assert_eq!(site.patch_at, site.verify_at, "entry patch must patch function entry in {}", site.what);
                assert!(site.expected.len() >= 16, "entry patch verify window too short in {}", site.what);
            } else if site.replacement.len() == 5 && site.replacement[0] == 0xE9 {
                const KNOWN_EPILOGUES: [i64; 2] = [0xfe5580, 0x2490840];
                let disp = i32::from_le_bytes(site.replacement[1..5].try_into().unwrap());
                let target = (site.patch_at as i64) + 5 + (disp as i64);
                assert!(
                    KNOWN_EPILOGUES.contains(&target),
                    "unexpected JMP5 target {target:#x} in {}",
                    site.what
                );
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
