//! Rules for single programs, keyed by code length and FNV-1a: what the
//! general translation cannot recover from a console shader's quirks without
//! breaking other shaders.
//!
//! Excluded from `VICTORY_SHADER_SOURCE_HASH` in `build.rs` and mixed into
//! `victory-gpu`'s per-shader cache key via [`rule_key`] so adding or editing
//! a single-shader rule only retranslates that shader.

/// A stretch of one program's GFX10 code replaced before decoding.
pub(crate) struct Code {
    pub len: usize,
    pub fnv: u64,
    pub from: usize,
    pub to: usize,
    pub words: &'static [u32],
}

const S_NOP: u32 = 0xBF80_0000;

/// FNV-1a (64-bit) of a program's raw GFX10 code bytes.
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn code_rules(code: &[u8]) -> impl Iterator<Item = &'static Code> {
    let (len, fnv) = (code.len(), code_key(code));
    CODE.iter().filter(move |r| r.len == len && r.fnv == fnv)
}

/// Applies matching [`CODE`] replacements to raw GFX10 `code` before decoding.
pub(crate) fn replace_code(code: &mut [u8]) {
    let rules: Vec<&Code> = code_rules(code).collect();
    for rule in rules {
        if rule.to > code.len() || rule.from > rule.to || (rule.to - rule.from) % 4 != 0 {
            continue;
        }
        let words = rule.words.iter().copied().chain(std::iter::repeat(S_NOP));
        for (at, word) in (rule.from..rule.to).step_by(4).zip(words) {
            code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
}

/// Per-container fingerprint of any [`CODE`] rules that apply to `container`
/// (0 when none apply). Mixed into the shader cache key so unaffected shaders
/// keep their cache entries across single-shader rule edits.
pub fn rule_key(container: &[u8]) -> u64 {
    let Ok(c) = crate::dxbc::Container::parse(container) else {
        return 0;
    };
    let Some(dxil) = c
        .part(crate::dxbc::FourCC::DXIL)
        .or_else(|| c.part(crate::dxbc::FourCC::ACCC))
    else {
        return 0;
    };
    let Ok(programs) = crate::native::native_programs(dxil.data) else {
        return 0;
    };
    let mut hash = 0u64;
    let mut any = false;
    for p in &programs {
        for rule in code_rules(&p.code) {
            if !any {
                hash = 0xcbf2_9ce4_8422_2325;
                any = true;
            }
            for v in [rule.from as u64, rule.to as u64, rule.words.len() as u64] {
                for b in v.to_le_bytes() {
                    hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
            for &w in rule.words {
                for b in w.to_le_bytes() {
                    hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
    }
    hash
}

const CODE: &[Code] = &[
    // PS_VoxelizeVisiblity (405bfb31f54125ae): v56 parks scalar lane-mask
    // halves in lanes 3..4, then reuses lane 3 for scalar s59 in 0x2df8..0x3188,
    // causing an opaque lane mask refusal at join 0x3378. Park s59 in unused
    // lane 5 instead.
    Code {
        len: 17024,
        fnv: 0xa936_ffd2_ae90_59be,
        from: 0x2df8,
        to: 0x318c,
        words: &[
            0xD761_0038, // 2df8 v_writelane_b32 v56, s59, 5 (was lane 3)
            0x0001_0A3B, // 2dfc
            0xF408_1504, // 2e00
            0xFA00_0060, // 2e04
            0x812E_FF68, // 2e08
            0x0000_0850, // 2e0c
            0xBE80_045E, // 2e10
            0xBF8C_C07F, // 2e14
            0xF430_052A, // 2e18
            0x3E00_0000, // 2e1c
            0xF430_0C2A, // 2e20
            0xB800_0000, // 2e24
            0xBF8C_C07F, // 2e28
            0x7E10_0218, // 2e2c
            0x0210_1014, // 2e30
            0xD501_0008, // 2e34
            0x0008_3908, // 2e38
            0xD501_0008, // 2e3c
            0x0010_4108, // 2e40
            0xD501_0008, // 2e44
            0x0018_6108, // 2e48
            0xF430_092A, // 2e4c
            0x5C00_0000, // 2e50
            0xD501_0008, // 2e54
            0x0048_6908, // 2e58
            0xD501_0008, // 2e5c
            0x0030_7108, // 2e60
            0xD501_0008, // 2e64
            0x0040_7908, // 2e68
            0xF430_0D2A, // 2e6c
            0xB000_0000, // 2e70
            0xBF8C_C07F, // 2e74
            0xBEC2_047E, // 2e78
            0x3412_1084, // 2e7c
            0x7E10_0238, // 2e80
            0x0210_1034, // 2e84
            0xD501_0008, // 2e88
            0x0008_7908, // 2e8c
            0xD501_0008, // 2e90
            0x0010_8108, // 2e94
            0xBEC0_047E, // 2e98
            0xD501_0008, // 2e9c
            0x0018_4908, // 2ea0
            0xD501_0008, // 2ea4
            0x0048_5108, // 2ea8
            0xD501_0008, // 2eac
            0x0030_5908, // 2eb0
            0xD501_0008, // 2eb4
            0x0040_6108, // 2eb8
            0x341C_1085, // 2ebc
            0x7E28_0509, // 2ec0
            0x7DA4_1214, // 2ec4
            0xBEC4_047E, // 2ec8
            0xBEC6_047E, // 2ecc
            0x7E30_050E, // 2ed0
            0x7DA4_1C18, // 2ed4
            0xF408_0F07, // 2ed8
            0x2800_0000, // 2edc
            0xF40C_0D31, // 2ee0
            0x3000_0000, // 2ee4
            0xBF8C_C07F, // 2ee8
            0xBF80_0000, // 2eec
            0xBF80_0000, // 2ef0
            0xF080_010A, // 2ef4
            0x01ED_081C, // 2ef8
            0x0000_001D, // 2efc
            0xBEC6_3A46, // 2f00
            0xBF89_FFF2, // 2f04
            0xBEFE_0444, // 2f08
            0xBEC2_3A42, // 2f0c
            0xBF89_FFEB, // 2f10
            0xBEFE_0440, // 2f14
            0xF430_112A, // 2f18
            0xB000_0000, // 2f1c
            0x7E12_0219, // 2f20
            0xF430_0D2A, // 2f24
            0xB800_0000, // 2f28
            0xBE98_047E, // 2f2c
            0x0212_1215, // 2f30
            0xBE94_047E, // 2f34
            0xD501_0009, // 2f38
            0x0008_3B09, // 2f3c
            0xD501_0009, // 2f40
            0x0010_4309, // 2f44
            0xBF8C_C07F, // 2f48
            0x7E1C_0249, // 2f4c
            0xD501_0009, // 2f50
            0x0018_6B09, // 2f54
            0x021C_1C45, // 2f58
            0xD501_0009, // 2f5c
            0x0048_7309, // 2f60
            0xD501_000E, // 2f64
            0x0008_9B0E, // 2f68
            0xD501_0009, // 2f6c
            0x0030_7B09, // 2f70
            0xD501_000E, // 2f74
            0x0010_A30E, // 2f78
            0xD501_0009, // 2f7c
            0x0040_8309, // 2f80
            0xD501_000E, // 2f84
            0x0018_4B0E, // 2f88
            0xD501_000E, // 2f8c
            0x0048_530E, // 2f90
            0xD501_000E, // 2f94
            0x0030_5B0E, // 2f98
            0xD501_000F, // 2f9c
            0x0040_630E, // 2fa0
            0x341C_1284, // 2fa4
            0x341E_1E85, // 2fa8
            0xBF80_0000, // 2fac
            0x7E38_050E, // 2fb0
            0x7DA4_1C1C, // 2fb4
            0xF408_0F07, // 2fb8
            0x3800_0000, // 2fbc
            0xBE9C_047E, // 2fc0
            0xBEA0_047E, // 2fc4
            0x7E48_050F, // 2fc8
            0x7DA4_1E24, // 2fcc
            0xF40C_0D31, // 2fd0
            0x4800_0000, // 2fd4
            0xBF8C_C07F, // 2fd8
            0xBF80_0000, // 2fdc
            0xBF80_0000, // 2fe0
            0xBF80_0000, // 2fe4
            0xF080_010A, // 2fe8
            0x01ED_091A, // 2fec
            0x0000_001B, // 2ff0
            0xBEA0_3A20, // 2ff4
            0xBF89_FFF3, // 2ff8
            0xBF80_0000, // 2ffc
            0xBEFE_041C, // 3000
            0xBE98_3A18, // 3004
            0xBF89_FFE9, // 3008
            0xBEFE_0414, // 300c
            0xF430_112A, // 3010
            0xB000_0000, // 3014
            0x7E1C_021A, // 3018
            0xF430_0D2A, // 301c
            0xB800_0000, // 3020
            0xBE94_047E, // 3024
            0xBE98_047E, // 3028
            0x021C_1C16, // 302c
            0xD501_000E, // 3030
            0x0008_3D0E, // 3034
            0xD501_000E, // 3038
            0x0010_450E, // 303c
            0xBF8C_C07F, // 3040
            0x7E1E_024A, // 3044
            0xD501_000E, // 3048
            0x0018_6D0E, // 304c
            0x021E_1E46, // 3050
            0xD501_000E, // 3054
            0x0048_750E, // 3058
            0xD501_000F, // 305c
            0x0008_9D0F, // 3060
            0xD501_000E, // 3064
            0x0030_7D0E, // 3068
            0xD501_000F, // 306c
            0x0010_A50F, // 3070
            0xD501_000E, // 3074
            0x0040_850E, // 3078
            0xD501_000F, // 307c
            0x0018_4D0F, // 3080
            0xD501_000F, // 3084
            0x0048_550F, // 3088
            0xD501_000F, // 308c
            0x0030_5D0F, // 3090
            0xD501_0010, // 3094
            0x0040_650F, // 3098
            0x341E_1C84, // 309c
            0x3420_2085, // 30a0
            0xBF80_0000, // 30a4
            0x7E2C_050F, // 30a8
            0x7DA4_1E16, // 30ac
            0xF408_1707, // 30b0
            0x2C00_0000, // 30b4
            0xBE9C_047E, // 30b8
            0xBEA0_047E, // 30bc
            0x7E2C_0510, // 30c0
            0x7DA4_2016, // 30c4
            0xF40C_1531, // 30c8
            0x2C00_0000, // 30cc
            0xBF8C_C07F, // 30d0
            0xBF80_0000, // 30d4
            0xBF80_0000, // 30d8
            0xBF80_0000, // 30dc
            0xF080_0108, // 30e0
            0x02F5_0E0C, // 30e4
            0xBEA0_3A20, // 30e8
            0xBF89_FFF4, // 30ec
            0xBEFE_041C, // 30f0
            0xBE98_3A18, // 30f4
            0xBF89_FFEB, // 30f8
            0xBEFE_0414, // 30fc
            0x7E18_021B, // 3100
            0x7E1A_024B, // 3104
            0xBEDE_0400, // 3108
            0x0218_1817, // 310c
            0x021A_1A47, // 3110
            0xD501_000C, // 3114
            0x0008_3F0C, // 3118
            0xD501_000D, // 311c
            0x0008_9F0D, // 3120
            0xBE82_047E, // 3124
            0xD501_000C, // 3128
            0x0010_470C, // 312c
            0xD501_000D, // 3130
            0x0010_A70D, // 3134
            0xD501_000C, // 3138
            0x0018_6F0C, // 313c
            0xD501_000D, // 3140
            0x0018_4F0D, // 3144
            0xD501_000C, // 3148
            0x0048_770C, // 314c
            0xD501_000D, // 3150
            0x0048_570D, // 3154
            0xD501_000C, // 3158
            0x0030_7F0C, // 315c
            0xD501_000D, // 3160
            0x0030_5F0D, // 3164
            0xBE8C_047E, // 3168
            0xD501_000C, // 316c
            0x0040_870C, // 3170
            0xD501_000F, // 3174
            0x0040_670D, // 3178
            0x341A_1884, // 317c
            0x341E_1E85, // 3180
            0xD760_003B, // 3184 v_readlane_b32 s59, v56, 5 (was lane 3)
            0x0001_0B38, // 3188
        ],
    },
    // CS_TV_Tiled (5dc3b25986622949): when thread 0 of an 8x8 tile is dry,
    // LDS[0]=0 and LDS[4]=-1 were never initialized before ds_max/ds_min,
    // causing black 16x16 waterline blocks. NOP the thread-0 v_cmpx guard so
    // every active water lane writes the same identity constants.
    Code {
        len: 14528,
        fnv: 0xdd96_a4a9_16a1_62b7,
        from: 0x224,
        to: 0x228,
        words: &[S_NOP],
    },
    // TV_Tiled_LocalLights (6f225b641c5b0708): same dry-thread-0 LDS init fix.
    Code {
        len: 22592,
        fnv: 0x8ea4_3934_218a_8a8f,
        from: 0x238,
        to: 0x23c,
        words: &[S_NOP],
    },
    // CS_TransmissionVolumetrics (6871d6e4b3ac9a10): both copies' dry-thread-0
    // LDS init fix.
    Code {
        len: 44800,
        fnv: 0x19f9_5310_bb6c_3a94,
        from: 0x1c0,
        to: 0x1c4,
        words: &[S_NOP],
    },
    Code {
        len: 44800,
        fnv: 0x19f9_5310_bb6c_3a94,
        from: 0x58b8,
        to: 0x58bc,
        words: &[S_NOP],
    },
    // CS_TransmissionVolumetrics_VolumePortalsOnly (a10179ab7eda0dc3): both
    // copies' dry-thread-0 LDS init fix.
    Code {
        len: 44032,
        fnv: 0x3167_8bb5_96b1_579e,
        from: 0x1c0,
        to: 0x1c4,
        words: &[S_NOP],
    },
    Code {
        len: 44032,
        fnv: 0x3167_8bb5_96b1_579e,
        from: 0x5728,
        to: 0x572c,
        words: &[S_NOP],
    },
    // VS_WaterResolveTiled_Variant (24abbd85477b8da6): compute block vertex
    // corner offset ((place + 1) >> 1) & 2 directly without vcc select chain,
    // fixing diagonal diamond/rectangle holes on water surfaces.
    Code {
        len: 704,
        fnv: 0x38bf_6bf8_a176_2414,
        from: 0x1a4,
        to: 0x1dc,
        words: &[
            0x7E0A_540F, // 1a4 v_rcp_f32 v5, s15
            0x7E02_0D01, // 1a8 v_cvt_f32_u32 v1, v1
            0x7E04_0D02, // 1ac v_cvt_f32_u32 v2, v2
            0x2C06_0682, // 1b0 v_lshrrev_b32 v3, 2, v3
            0x1608_0686, // 1b4 v_mul_u32_u24 v4, 6, v3
            0x4C06_0900, // 1b8 v_sub_nc_u32 v3, v0, v4
            0x7E08_540E, // 1bc v_rcp_f32 v4, s14
            0x4A06_0681, // 1c0 v_add_nc_u32 v3, 1, v3
            0x2C06_0681, // 1c4 v_lshrrev_b32 v3, 1, v3
            0x3606_0682, // 1c8 v_and_b32 v3, 2, v3
            0x4A00_0700, // 1cc v_add_nc_u32 v0, v0, v3
            0x0E08_08FF, // 1d0 v_mul_legacy_f32 v4, lit(0x43800000), v4
            0x4380_0000, // 1d4
        ],
    },
];
