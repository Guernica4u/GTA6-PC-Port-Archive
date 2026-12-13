use super::{Lowered, Numeric, Parts, buffer_format, half_shift, lower};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

#[test]
fn shifted_thread_ids_are_uniform_only_when_every_lane_agrees() {
    use crate::ir::Reg;
    for shift in 0..=64u32 {
        // v_lshrrev_b32 v7, shift, v0; s_endpgm
        let words = [0x2C0E_0080 + shift, S_ENDPGM];
        let code: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let p = ir::build(&code, true, 8).unwrap();
        let st = structure::structure(&p).unwrap();
        let inst = &p.blocks[0].insts[0];
        let tid = inst.read(Reg::V(0)).unwrap();
        let shifted = inst.writes.iter().find(|w| w.0 == Reg::V(7)).unwrap().1;
        let uniform = super::lane_uniform(&p, &st, &[true], Some(tid));
        let expected = (0..64u32).all(|lane| lane.wrapping_shr(shift) == 0);
        assert_eq!(uniform.contains(&shifted), expected, "inline shift {shift}");
    }
}

#[test]
fn a_swap_also_depends_on_its_old_destination() {
    use crate::ir::Reg;
    let words = [
        0x7E02_0280, // v_mov_b32 v1, 0
        0x7E00_CB01, // v_swap_b32 v0, v1
        S_ENDPGM,
    ];
    let code: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    let p = ir::build(&code, true, 8).unwrap();
    let st = structure::structure(&p).unwrap();
    let swap = &p.blocks[0].insts[1];
    assert_eq!(swap.name(), "v_swap_b32");
    let old_v0 = swap.read(Reg::V(0)).unwrap();
    let new_v1 = swap.write(Reg::V(1)).unwrap();
    let uniform = super::lane_uniform(&p, &st, &[true], Some(old_v0));
    assert!(!uniform.contains(&new_v1));
}

#[test]
fn packed_pixel_inputs_find_their_second_row() {
    use super::super::container::SigElement;
    use super::half_input_partners;
    use crate::native::{PsInput, Usage};
    let entry = |row, row2, pack2| PsInput {
        usage: Usage::Generic,
        row,
        mask: 0xF,
        attr: row,
        flat: false,
        fp16: true,
        pack2,
        row2,
    };
    let element = |row| SigElement {
        name: "TEXCOORD".into(),
        index: row,
        kind: 0,
        comp: 9,
        interp: 2,
        row: Some(row),
        col: 0,
        cols: 4,
        usage: 0,
        half: true,
    };
    // Rows 0 and 3 pack and leave their second row out; 5 names its
    // own (6). Unnamed 16-bit rows: 1, 4, 6, 7.
    let io = StageIo::Ps {
        inputs: vec![entry(0, 0, true), entry(3, 3, true), entry(5, 6, true)],
        input_addr: 0,
        db_shader_control: 0,
        patches: vec![],
    };
    let sig: Vec<_> = [0, 1, 3, 4, 5, 6, 7].map(element).into();
    let p = half_input_partners(&io, &sig);
    assert_eq!(p.get(&0), Some(&1));
    assert_eq!(p.get(&3), Some(&4));
    assert_eq!(p.get(&5), None);
}

/// The packed pedestrian layouts of the title: an element
/// behind another one in its register follows in the first parameter
/// with a dword left, and is not a half of its register's row.
#[test]
fn packed_elements_behind_another_take_the_first_free_dword() {
    use super::super::container::SigElement;
    use super::packed_half;
    let element = |index, row, col, cols| SigElement {
        name: "TEXCOORD".into(),
        index,
        kind: 0,
        comp: 9,
        interp: 2,
        row: Some(row),
        col,
        cols,
        usage: 0,
        half: true,
    };
    // MS_VS_PedTransformPreSkinD_Packed 005fe88ec1bdc0c7 and its pixel
    // shader 93667197d3d05e1c: TEXCOORD6 is one value at register 4
    // column 3; parameter 3 (rows 6 and 7) carries it in dword 3.
    let sig = vec![
        element(1, 2, 0, 4),
        element(2, 3, 0, 4),
        element(4, 4, 0, 3),
        element(6, 4, 3, 1),
        element(3, 5, 0, 4),
        element(5, 6, 0, 4),
        element(7, 7, 0, 2),
        element(9, 9, 0, 3),
        element(11, 10, 0, 3),
        element(15, 12, 0, 4),
    ];
    let packs = [
        (2, Some(3)),
        (4, Some(5)),
        (6, Some(7)),
        (9, Some(10)),
        (12, None),
    ];
    let at = |a, h| packed_half(&sig, &packs, a, h);
    // Parameter 2: TEXCOORD4's three values, a zero half, TEXCOORD3.
    assert_eq!(at(4, 2), Some((4, 2)));
    assert_eq!(at(4, 3), None);
    assert_eq!(at(4, 4), Some((5, 0)));
    assert_eq!(at(4, 7), Some((5, 3)));
    // Parameter 3: TEXCOORD5, TEXCOORD7, then TEXCOORD6 alone.
    assert_eq!(at(6, 3), Some((6, 3)));
    assert_eq!(at(6, 5), Some((7, 1)));
    assert_eq!(at(6, 6), Some((4, 3)));
    assert_eq!(at(6, 7), None);
    // Parameters without such an element are as before.
    assert_eq!(at(9, 3), None);
    assert_eq!(at(9, 4), Some((10, 0)));
    assert_eq!(at(12, 3), Some((12, 3)));
    assert_eq!(at(12, 4), None);
    // The common layout (29805d23a495cdf8): TEXCOORD7 is two values at
    // register 1 columns 2-3; parameter 0 is TEXCOORD0, TEXCOORD1,
    // TEXCOORD7.
    let sig = vec![
        element(0, 1, 0, 2),
        element(7, 1, 2, 2),
        element(1, 2, 0, 4),
        element(2, 3, 0, 4),
        element(4, 4, 0, 3),
    ];
    let packs = [(3, Some(4)), (1, Some(2))];
    let at = |a, h| packed_half(&sig, &packs, a, h);
    assert_eq!(at(1, 1), Some((1, 1)));
    assert_eq!(at(1, 2), Some((2, 0)));
    assert_eq!(at(1, 5), Some((2, 3)));
    assert_eq!(at(1, 6), Some((1, 2)));
    assert_eq!(at(1, 7), Some((1, 3)));
    assert_eq!(at(3, 6), Some((4, 2)));
    assert_eq!(at(3, 7), None);
    // A row no element holds gives nothing, as before.
    assert_eq!(packed_half(&sig, &[(8, None)], 8, 0), None);
}

/// Whether a synthetic compute program translates with these input registers.
fn lowers(words: &[u32], rsrc2: u32) -> Result<(), crate::ShaderError> {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 256,
        layout: vec![],
        used: vec![],
        io: StageIo::Cs(ComputeIo {
            rsrc2,
            threads: [1, 1, 1],
        }),
        code,
    };
    let p = ir::build(&native.code, false, 256).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    })
    .map(|_| ())
}

/// Lowers a compute program with the root parameters `layout` (in user
/// SGPRs from s0 on) and the used resources `used`.
fn lower_with(
    words: &[u32],
    layout: Vec<RootParam>,
    used: Vec<UsedResource>,
) -> Result<Lowered, crate::ShaderError> {
    lower_wave(words, layout, used, false)
}

/// [`lower_with`] in wave64 if `wave64`.
fn lower_wave(
    words: &[u32],
    layout: Vec<RootParam>,
    used: Vec<UsedResource>,
    wave64: bool,
) -> Result<Lowered, crate::ShaderError> {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let sgprs: u32 = layout.iter().map(|p| p.sgprs).sum();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 256,
        layout,
        used,
        io: StageIo::Cs(ComputeIo {
            // The layout's user SGPRs (at least two), 512 bytes of LDS.
            rsrc2: 1 << 15 | sgprs.max(2) << 1,
            threads: [1, 1, 1],
        }),
        code,
    };
    let p = ir::build(&native.code, wave64, 256).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(&p, &native).unwrap();
    lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    })
}

/// Root parameter `slot` in user SGPRs from `user_data` on.
fn root(root: RootType, user_data: u8, slot: u8) -> RootParam {
    RootParam {
        root,
        table_offset_dwords: 0,
        sgprs: if root == RootType::Descriptor { 2 } else { 1 },
        base_register: 0,
        user_data,
        slot,
    }
}

/// Lowers a one-thread compute program that copies four root constants
/// (s0..s3) into v1..v4, runs `body`, and stores v0 to a raw buffer from a
/// descriptor table, so the vector instructions in `body` have an effect.
fn lowers_valu(body: &[u32]) -> Result<(), crate::ShaderError> {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xFA00_0000,
    ];
    // v_mov_b32 v1..v4, s0..s3
    words.extend((0..4u32).map(|i| 0x7E00_0200 | (i + 1) << 17 | i));
    words.extend_from_slice(body);
    words.extend_from_slice(&[
        0xE070_0000, // buffer_store_dword v0, off, s[8:11], 0
        0x8002_0000,
        S_ENDPGM,
    ]);
    let constants = RootParam {
        sgprs: 4,
        ..root(RootType::Constants, 0, 0)
    };
    let buffer = UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords: 0,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 4,
        slot: 1,
    };
    lower_with(
        &words,
        vec![constants, root(RootType::Table, 4, 1)],
        vec![buffer],
    )
    .map(|_| ())
}

#[test]
fn the_24_bit_multiplies_lower_both_halves() {
    // VOP2 `op v0, v1, v2`: v_mul_i32_i24 and v_mul_u32_u24 (the low
    // dword) and v_mul_hi_i32_i24 and v_mul_hi_u32_u24 (the high one).
    for op in [0x09u32, 0x0A, 0x0B, 0x0C] {
        let word = op << 25 | 2 << 9 | 0x101;
        lowers_valu(&[word]).unwrap_or_else(|e| panic!("VOP2 {op:#x}: {e}"));
    }
}

#[test]
fn buffer_cache_invalidations_lower_as_no_ops() {
    // MUBUF opcode 0x071/0x072 with no data operand: the title asks the
    // host to invalidate its cached view of a buffer.
    assert!(lowers(&[0xE1C4_0000, 0, S_ENDPGM], 0).is_ok(), "buffer_gl0_inv");
    assert!(lowers(&[0xE1C8_0000, 0, S_ENDPGM], 0).is_ok(), "buffer_gl1_inv");
}

#[test]
fn sums_of_absolute_differences_lower() {
    // VOP3 `op v0, v1, v2, v3`: v_sad_u8, v_sad_hi_u8, v_sad_u16,
    // v_sad_u32 and v_msad_u8.
    for op in [0x15Au32, 0x15B, 0x15C, 0x15D, 0x171] {
        let words = [0xD400_0000 | op << 16, 0x101 | 0x102 << 9 | 0x103 << 18];
        lowers_valu(&words).unwrap_or_else(|e| panic!("VOP3 {op:#x}: {e}"));
    }
}

#[test]
fn a_scalar_carry_chain_reaches_the_select() {
    // The high dword of a 64-bit add or subtract, then a select on the
    // carry (borrow) the high half leaves in SCC, and a branch on it
    // (only code with an effect needs its operands).
    let add = [
        0xBE80_03C1, // s_mov_b32 s0, -1
        0xBE81_0380, // s_mov_b32 s1, 0
        0x8000_8100, // s_add_u32 s0, s0, 1
        0x8201_8001, // s_addc_u32 s1, s1, 0
        0x8502_0001, // s_cselect_b32 s2, s1, s0
        0xBF07_8002, // s_cmp_lg_u32 s2, 0
        0xBF85_0001, // s_cbranch_scc1 -> s_endpgm
        0xBE83_0380, // s_mov_b32 s3, 0
        S_ENDPGM,
    ];
    let sub = [
        0xBE80_0380, // s_mov_b32 s0, 0
        0xBE81_0380, // s_mov_b32 s1, 0
        0x8080_8100, // s_sub_u32 s0, s0, 1
        0x8281_8001, // s_subb_u32 s1, s1, 0
        0x8502_0001, // s_cselect_b32 s2, s1, s0
        0xBF07_8002, // s_cmp_lg_u32 s2, 0
        0xBF85_0001, // s_cbranch_scc1 -> s_endpgm
        0xBE83_0380, // s_mov_b32 s3, 0
        S_ENDPGM,
    ];

    for words in [add, sub] {
        lowers(&words, 0).unwrap();
    }
}

fn perm_features(selector: u32) -> u64 {
    // Synthetic compute shader:
    // v0 is the thread ID and can supply a dynamic selector.
    // Store the result in LDS to keep the permutation live.
    let words = [
        0x7E02_02FFu32,
        0x817F_34AB,
        0x7E04_02FF,
        0xFE01_56CD,
        0xD744_0003,
        257 | (258 << 9) | (selector << 18),
        0x3408_0082,
        0xD834_0000,
        0x0000_0304,
        S_ENDPGM,
    ];

    let code: Vec<u8> = words.iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();

    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 256,
        layout: vec![],
        used: vec![],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 1 << 15,
            threads: [64, 1, 1],
        }),
        code,
    };

    let p = ir::build(&native.code, false, 256).unwrap();

    assert!(p.blocks.iter()
        .flat_map(|b| &b.insts)
        .any(|i| i.name() == "v_perm_b32"));

    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();

    let io = io::raise(&p, &native).unwrap();

    let emitted = lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    }).unwrap();

    let container =
        crate::Container::parse(&emitted.dxil).unwrap();

    let features =
        container.part(crate::FourCC::SFI0).unwrap();

    u64::from_le_bytes(features.data.try_into().unwrap())
}

#[test]
fn perm_constant_selector_needs_no_int64() {
    assert_eq!(perm_features(128) & 0x8000, 0);
}

#[test]
fn perm_dynamic_selector_needs_no_int64() {
    assert_eq!(
        perm_features(256) & 0x8000,
        0,
        "dynamic v_perm_b32 must not require INT64"
    );
}

#[test]
fn a_descriptor_selected_by_scc_picks_its_heap_index() {
    // Two buffer descriptors loaded from the table at s0, one picked by
    // a root constant (s1) with s_cselect_b64 per half, and loaded
    // through by index and stored to LDS so the load is needed.
    let words = [
        0xBE84_0300, // s_mov_b32 s4, s0
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202,
        0xFA00_0000, // s_load_dwordx4 s[8:11], s[4:5], null
        0xF408_0302,
        0xFA00_0010, // s_load_dwordx4 s[12:15], s[4:5], 0x10
        0xBF06_8001, // s_cmp_eq_u32 s1, 0
        0x8590_0C08, // s_cselect_b64 s[16:17], s[8:9], s[12:13]
        0x8592_0E0A, // s_cselect_b64 s[18:19], s[10:11], s[14:15]
        0xE030_2000,
        0x8004_0100, // buffer_load_dword v1, v0, s[16:19], 0 idxen
        0xD834_0000,
        0x0000_0100, // ds_write_b32 v0, v1
        S_ENDPGM,
    ];
    let layout = || vec![root(RootType::Table, 0, 0), root(RootType::Constants, 1, 1)];
    // Both are structured buffers of dwords in the table's range.
    let used = || {
        vec![UsedResource {
            kind: ResourceType::Srv,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 4,
            dwords: 4,
            user_data: 0,
            slot: 0,
        }]
    };
    lower_with(&words, layout(), used()).unwrap();
}

/// Tables of 2D textures at s0 and samplers at s1.
fn texture_tables() -> (Vec<RootParam>, Vec<UsedResource>) {
    let range = |kind, user_data, slot| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords: 0,
        lower_bound: 0,
        stride: 0,
        dwords: if kind == ResourceType::Sampler { 4 } else { 8 },
        user_data,
        slot,
    };
    (
        vec![root(RootType::Table, 0, 0), root(RootType::Table, 1, 1)],
        vec![
            range(ResourceType::Srv, 0, 0),
            range(ResourceType::Sampler, 1, 1),
        ],
    )
}

#[test]
fn waterfall_loops_over_per_lane_descriptors_sample_with_each_lanes_own() {
    use crate::resource::tests::{
        WATERFALL_FETCHED_WAVE32, WATERFALL_FETCHED_WAVE64, WATERFALL_PICKED_WAVE32,
    };
    for (words, wave64) in [
        (WATERFALL_FETCHED_WAVE32, false),
        (WATERFALL_FETCHED_WAVE64, true),
        (WATERFALL_PICKED_WAVE32, false),
    ] {
        let (layout, used) = texture_tables();
        let l = lower_wave(words, layout, used, wave64).unwrap();
        // The loop's reads of the first lane became each lane's own
        // dwords: no wave operation is left.
        assert_eq!(l.nonuniform_handles, 1);
        assert!(!l.wave_ops);
    }
}

/// [`texture_tables`] with a raw buffer UAV at dword 16 of the first.
pub(crate) fn texture_and_uav_tables() -> (Vec<RootParam>, Vec<UsedResource>) {
    let (layout, mut used) = texture_tables();
    used.push(UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords: 16,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 0,
        slot: 0,
    });
    (layout, used)
}

#[test]
fn waterfall_loops_over_descriptors_joined_per_lane_sample_with_each_lanes_own() {
    use crate::resource::tests::{WATERFALL_JOINED_MIXED_WAVE32, WATERFALL_JOINED_WAVE32};
    for words in [WATERFALL_JOINED_WAVE32, WATERFALL_JOINED_MIXED_WAVE32] {
        let (layout, used) = texture_and_uav_tables();
        let l = lower_wave(words, layout, used, false).unwrap();
        // One image handle, from the join's per-lane heap index.
        assert_eq!(l.nonuniform_handles, 1);
        assert!(!l.wave_ops);
    }
}

#[test]
fn scalar_bit_tests_lower() {
    // Each tests one bit of a constant into SCC and branches on it (only
    // code with an effect needs its operands).
    let tail = [
        0xBF85_0001, // s_cbranch_scc1 -> s_endpgm
        0xBE84_0380, // s_mov_b32 s4, 0
        S_ENDPGM,
    ];
    let bit_tests: [&[u32]; 4] = [
        &[0xBE81_0387, 0xBF0C_8301], // s_mov_b32 s1, 7; s_bitcmp0_b32 s1, 3
        &[0xBE81_0387, 0xBF0D_8301], // s_mov_b32 s1, 7; s_bitcmp1_b32 s1, 3
        &[
            0xBE80_0387, // s_mov_b32 s0, 7
            0xBE81_0380, // s_mov_b32 s1, 0
            0xBF0E_8300, // s_bitcmp0_b64 s[0:1], 3
        ],
        &[
            0xBE80_0387, // s_mov_b32 s0, 7
            0xBE81_0380, // s_mov_b32 s1, 0
            0xBF0F_8300, // s_bitcmp1_b64 s[0:1], 3
        ],
    ];
    for head in bit_tests {
        let words: Vec<u32> = head.iter().chain(&tail).copied().collect();
        lowers(&words, 0).unwrap();
    }
}

#[test]
#[ignore = "ours marks joins read through joins only with VICTORY_STRICT_JOINS (40 programs stop otherwise)"]
fn a_missing_value_stays_missing_through_two_live_joins() {
    let mut words = [
        0xF490_0180,
        0,           // s_memtime s[6:7]
        0xBF06_8000, // s_cmp_eq_u32 s0, 0 (s0 = group id X)
        0xBF85_0001, // skip the first overwrite
        0xBE86_0380, // s_mov_b32 s6, 0
        0xBF06_8101, // s_cmp_eq_u32 s1, 1 (s1 = group id Y)
        0xBF85_0001, // skip the second overwrite
        0xBE86_0381, // s_mov_b32 s6, 1
        0xBF07_8006, // s_cmp_lg_u32 s6, 0
        0xBF85_0001, // use the result to branch
        0xBE83_0380,
        S_ENDPGM,
    ];
    let group_ids_xy = 3 << 7;
    // Compare to a direct read so future timestamp support works in both cases.
    let refusal = |code: &[u32]| match lowers(code, group_ids_xy) {
        Ok(()) => None,
        Err(crate::ShaderError::Unsupported { what, .. }) => Some(what),
        Err(error) => panic!("{error}"),
    };
    let direct = [&words[..2], &words[8..]].concat();
    assert_eq!(refusal(&words), refusal(&direct));
    words[8] = 0xBF07_8000; // read the group id instead; the timestamp is dead
    lowers(&words, group_ids_xy).expect("dead timestamp");
}

#[test]
fn buffer_formats_by_number() {
    // The numbers the disassembler names 8_8_8_8_UNORM, 16_16_SNORM,
    // 2_10_10_10_UNORM, 16_FLOAT, 32_32_32_32_FLOAT.
    assert_eq!(buffer_format(56), Some((&[8, 8, 8, 8][..], Numeric::Unorm)));
    assert_eq!(buffer_format(24), Some((&[16, 16][..], Numeric::Snorm)));
    assert_eq!(
        buffer_format(50),
        Some((&[10, 10, 10, 2][..], Numeric::Unorm))
    );
    assert_eq!(buffer_format(13), Some((&[16][..], Numeric::Float)));
    assert_eq!(
        buffer_format(77),
        Some((&[32, 32, 32, 32][..], Numeric::Float))
    );
    // Invalid, past the table.
    assert_eq!(buffer_format(0), None);
    assert_eq!(buffer_format(78), None);
}

#[test]
fn packed_buffer_formats_by_number() {
    // LLVM's `UfmtGFX10`: 10_11_11 is 30-36, 11_11_10 37-43,
    // 10_10_10_2 44-49. Channels from the lowest bits: R11G11B10_FLOAT
    // is 10_11_11 (Mesa), 10_10_10_2 has the 2-bit channel first.
    assert_eq!(buffer_format(30), Some((&[11, 11, 10][..], Numeric::Unorm)));
    assert_eq!(buffer_format(36), Some((&[11, 11, 10][..], Numeric::Float)));
    assert_eq!(buffer_format(37), Some((&[10, 11, 11][..], Numeric::Unorm)));
    assert_eq!(buffer_format(43), Some((&[10, 11, 11][..], Numeric::Float)));
    assert_eq!(
        buffer_format(44),
        Some((&[2, 10, 10, 10][..], Numeric::Unorm))
    );
    assert_eq!(
        buffer_format(45),
        Some((&[2, 10, 10, 10][..], Numeric::Snorm))
    );
    assert_eq!(
        buffer_format(46),
        Some((&[2, 10, 10, 10][..], Numeric::Uscaled))
    );
    assert_eq!(
        buffer_format(47),
        Some((&[2, 10, 10, 10][..], Numeric::Sscaled))
    );
    assert_eq!(
        buffer_format(48),
        Some((&[2, 10, 10, 10][..], Numeric::Uint))
    );
    assert_eq!(
        buffer_format(49),
        Some((&[2, 10, 10, 10][..], Numeric::Sint))
    );
}

/// A half's value (sign, 5-bit exponent biased 15, 10-bit mantissa), as
/// `legacyF16ToF32` widens it.
fn half(h: u32) -> f32 {
    let (s, e, m) = ((h >> 15) & 1, (h >> 10) & 31, h & 1023);
    let v = match e {
        0 => m as f32 * 2f32.powi(-24),
        31 if m == 0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1024 + m) as f32 * 2f32.powi(e as i32 - 25),
    };
    if s == 1 { -v } else { v }
}

#[test]
fn small_floats_widen_as_halves() {
    // Unsigned 11- and 10-bit floats: a 5-bit exponent biased 15 over a
    // 6- or 5-bit mantissa, no sign; values from the D3D/GL spec.
    let f11 = |x: u32| half(x << half_shift(11));
    let f10 = |x: u32| half(x << half_shift(10));
    assert_eq!(f11(0), 0.0);
    assert_eq!(f11(0x001), 2f32.powi(-20)); // smallest denormal
    assert_eq!(f11(0x03F), 63.0 * 2f32.powi(-20)); // largest denormal
    assert_eq!(f11(0x040), 2f32.powi(-14)); // smallest normal
    assert_eq!(f11(0x3C0), 1.0);
    assert_eq!(f11(0x3E0), 1.5);
    assert_eq!(f11(0x7BF), 65024.0); // largest
    assert_eq!(f11(0x7C0), f32::INFINITY);
    assert!(f11(0x7C1).is_nan());
    assert_eq!(f10(0x001), 2f32.powi(-19));
    assert_eq!(f10(0x020), 2f32.powi(-14));
    assert_eq!(f10(0x1E0), 1.0);
    assert_eq!(f10(0x3DF), 64512.0);
    assert_eq!(f10(0x3E0), f32::INFINITY);
    assert!(f10(0x3FF).is_nan());
    // A 16-bit float is a half already, sign included.
    assert_eq!(half(0xBC00 << half_shift(16)), -1.0);
}

#[test]
fn lds_b128_coalesced_read_and_write_lower_and_validate() {
    use super::super::validator::Validator;
    // Compute shader: [numthreads(64, 1, 1)], 1024 bytes (256 dwords) or 512 bytes (128 dwords) LDS.
    // v1 = tid.x * 16; ds_write_b128 v1, v[4:7]; s_barrier; ds_read_b128 v[4:7], v1; s_endpgm
    // Ensures both provably in-bounds paths and unbounded fallback paths validate under DXIL.
    let words = [
        0x7E08_0281, // v_mov_b32 v4, 1
        0x7E0A_0282, // v_mov_b32 v5, 2
        0x7E0C_0283, // v_mov_b32 v6, 3
        0x7E0E_0284, // v_mov_b32 v7, 4
        0x3402_0084, // v_lshlrev_b32 v1, 4, v0
        0xDB7C_0000,
        0x0000_0401, // ds_write_b128 v1, v[4:7]
        0xBF8A_0000, // s_barrier
        0xDBFC_0000,
        0x0400_0001, // ds_read_b128 v[4:7], v1
        S_ENDPGM,
    ];
    let code: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    let mut wave32_sizes = [0usize; 2];
    for (wave64, lds_blocks) in [(false, 2u32), (true, 2), (false, 1)] {
        let p = ir::build(&code, wave64, 16).unwrap();
        let st = structure::structure(&p).unwrap();
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64,
            vgprs: 16,
            layout: vec![],
            used: vec![],
            io: StageIo::Cs(ComputeIo {
                threads: [64, 1, 1],
                rsrc2: lds_blocks << 15,
            }),
            code: code.clone(),
        };
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let mut s = lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: vec![],
            outputs: vec![],
            prims: vec![],
            mesh_stride: 0,
        })
        .expect("ds_b128 compute shader lowers");
        if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok()) {
            v.validate(&mut s.dxil).expect("ds_b128 DXIL validates");
        }
        if !wave64 {
            let slot = usize::from(lds_blocks == 1);
            wave32_sizes[slot] = s.dxil.len();
        }
    }
    assert!(
        wave32_sizes[0] < wave32_sizes[1],
        "in-bounds ds_b128 fast path ({} B) should be smaller than clamped fallback ({} B)",
        wave32_sizes[0],
        wave32_sizes[1],
    );
}

#[test]
fn f16_bits_to_f32_decodes_special_and_subnormal_values() {
    let d = super::Lower::f16_bits_to_f32;
    assert_eq!(d(0x0000), 0.0);
    assert!(!d(0x0000).is_sign_negative());
    let neg_zero = d(0x8000);
    assert_eq!(neg_zero, 0.0);
    assert!(neg_zero.is_sign_negative());
    assert_eq!(d(0x0001), 2f32.powi(-24));
    assert_eq!(d(0x03FF), 1023.0 * 2f32.powi(-24));
    assert_eq!(d(0x0400), 2f32.powi(-14));
    assert_eq!(d(0x3C00), 1.0);
    assert_eq!(d(0xBC00), -1.0);
    assert_eq!(d(0x7BFF), 65504.0);
    assert_eq!(d(0x7C00), f32::INFINITY);
    assert_eq!(d(0xFC00), f32::NEG_INFINITY);
    assert!(d(0x7E00).is_nan());
}

#[test]
fn native_fp16_med3_lowers_and_validates() {
    use super::super::validator::Validator;
    struct ResetCell<T: Copy + 'static>(
        &'static std::thread::LocalKey<std::cell::Cell<T>>,
        T,
    );
    impl<T: Copy + 'static> Drop for ResetCell<T> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }
    let _fp16_guard = ResetCell(
        &super::TEST_NATIVE_FP16,
        super::TEST_NATIVE_FP16.replace(Some(true)),
    );
    // Case A: general `v_med3_f16 v0, v1, v2, v3` (VOP3 opcode 0x357)
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xFA00_0000,
    ];
    words.extend((0..3u32).map(|i| 0x7E00_0200 | (i + 1) << 17 | i));
    words.extend_from_slice(&[
        0xD400_0000 | (0x357 << 16),
        257 | (258 << 9) | (259 << 18),
        0xE070_0000, // buffer_store_dword v0, off, s[8:11], 0
        0x8002_0000,
        S_ENDPGM,
    ]);
    let constants = RootParam {
        sgprs: 4,
        ..root(RootType::Constants, 0, 0)
    };
    let buffer = UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords: 0,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 4,
        slot: 1,
    };
    for rdna in [Some(0), Some(super::super::rdna::MED3)] {
        let _rdna_guard = ResetCell(&super::TEST_RDNA, super::TEST_RDNA.replace(rdna));
        let mut s = lower_with(
            &words,
            vec![constants, root(RootType::Table, 4, 1)],
            vec![buffer],
        )
        .expect("native fp16 v_med3_f16 lowers");
        if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok())
        {
            v.validate(&mut s.dxil).expect("native fp16 v_med3_f16 DXIL validates");
        }
    }

    // Case B: two-constant clamp `v_med3_f16 v0, v1, 0.5, 1.0` uses min/max fast path under `rdna::MED3`.
    let clamp_words = [
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xFA00_0000,
        0x7E02_0200, // v_mov_b32 v1, v0
        0xD400_0000 | (0x357 << 16),
        257 | (240 << 9) | (242 << 18), // v_med3_f16 v0, v1, 0.5, 1.0
        0xE070_0000,                    // buffer_store_dword v0, off, s[8:11], 0
        0x8002_0000,
        S_ENDPGM,
    ];
    let mut sizes = [0usize; 2];
    for (idx, rdna) in [Some(0), Some(super::super::rdna::MED3)].into_iter().enumerate() {
        let _rdna_guard = ResetCell(&super::TEST_RDNA, super::TEST_RDNA.replace(rdna));
        let mut s = lower_with(
            &clamp_words,
            vec![constants, root(RootType::Table, 4, 1)],
            vec![buffer],
        )
        .expect("native fp16 v_med3_f16 constant clamp lowers");
        if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok())
        {
            v.validate(&mut s.dxil)
                .expect("native fp16 v_med3_f16 constant clamp DXIL validates");
        }
        sizes[idx] = s.dxil.len();
    }
    assert!(
        sizes[1] < sizes[0],
        "rdna::MED3 constant-clamp fast path ({} B) should be smaller than generic expansion ({} B)",
        sizes[1],
        sizes[0],
    );
}

#[test]
fn image_gather4_l_o_lowers_and_validates() {
    use super::super::validator::Validator;
    // Load 2D texture s[8:15] from table s0, sampler s[16:19] from table s1,
    // UAV s[20:23] from table s0+0x40; run image_gather4_l_o v[4:7], v[0:3],
    // s[8:15], s[16:19] dmask:0x1 dim:SQ_RSRC_IMG_2D; store v4 to UAV.
    let gather_w0 = (0x3C << 26) | ((0x054 & 0x7F) << 18) | (1 << 8) | (1 << 3);
    let gather_w1 = (4 << 8) | ((8 >> 2) << 16) | ((16 >> 2) << 21);
    let words = [
        0xBE84_0300, // s_mov_b32 s4, s0
        0xBE85_0380, // s_mov_b32 s5, 0
        0xBE86_0301, // s_mov_b32 s6, s1
        0xBE87_0380, // s_mov_b32 s7, 0
        0xF40C_0202,
        0xFA00_0000, // s_load_dwordx8 s[8:15], s[4:5], null
        0xF408_0403,
        0xFA00_0000, // s_load_dwordx4 s[16:19], s[6:7], null
        0xF408_0502,
        0xFA00_0040, // s_load_dwordx4 s[20:23], s[4:5], 0x40
        0x7E02_0280, // v_mov_b32 v1, 0
        0x7E04_0280, // v_mov_b32 v2, 0
        0x7E06_0280, // v_mov_b32 v3, 0
        gather_w0,
        gather_w1,
        0xE070_0000, // buffer_store_dword v4, off, s[20:23], 0
        0x8005_0400,
        S_ENDPGM,
    ];
    let (layout, used) = texture_and_uav_tables();
    let mut s = lower_with(&words, layout, used).expect("image_gather4_l_o lowers");
    if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok()) {
        v.validate(&mut s.dxil).expect("image_gather4_l_o DXIL validates");
    }
}

#[test]
fn first_thread_constant_lds_init_lowers_and_validates() {
    use super::super::validator::Validator;
    // Compute shader [numthreads(64, 1, 1)], 512 B LDS:
    //   v_cmpx_eq_u32 0, v0        (VOPC op 0x92: 0x7D24_0080 -> src0=0 (128), vsrc1=v0)
    //   v_mov_b32 v2, 0            (0x7E04_0280)
    //   v_mov_b32 v3, 42           (0x7E06_02AA)
    //   ds_write_b32 v2, v3        (0xD834_0000, 0x0000_0302)
    //   s_endpgm
    let words = [
        0x7D24_0080, // v_cmpx_eq_u32 0, v0
        0x7E04_0280, // v_mov_b32 v2, 0
        0x7E06_02AA, // v_mov_b32 v3, 42
        0xD834_0000,
        0x0000_0302, // ds_write_b32 v2, v3
        S_ENDPGM,
    ];
    let code: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    let p = ir::build(&code, false, 8).unwrap();
    let st = structure::structure(&p).unwrap();
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![],
        used: vec![],
        io: StageIo::Cs(ComputeIo {
            threads: [64, 1, 1],
            rsrc2: 1 << 15,
        }),
        code,
    };
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let mut s = lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    })
    .expect("first_thread_init compute shader lowers");
    if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok()) {
        v.validate(&mut s.dxil).expect("first_thread_init DXIL validates");
    }
}

fn lower_test_mesh(
    words: &[u32],
    layout: Vec<RootParam>,
    threads: u32,
    max_vertices: u32,
    max_primitives: u32,
    extra_rows: u32,
) -> Lowered {
    use super::super::container::SigElement;
    use super::super::validator::Validator;
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, true, 16).unwrap();
    let st = structure::structure(&p).unwrap();
    let native = NativeProgram {
        stage: HwStage::Ms,
        wave64: true,
        vgprs: 16,
        layout,
        used: vec![],
        io: StageIo::Ms(crate::native::MeshIo {
            threads,
            max_vertices,
            max_primitives,
            topology: 2,
            clip_cntl: 0,
            lds_bytes: 0,
            outputs: vec![],
        }),
        code,
    };
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let mut outputs = vec![SigElement {
        name: "SV_Position".into(),
        index: 0,
        kind: 3,
        comp: 9,
        interp: 1,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0xF,
        half: false,
    }];
    for r in 0..extra_rows {
        outputs.push(SigElement {
            name: "TEXCOORD".into(),
            index: r,
            kind: 0,
            comp: 9,
            interp: 2,
            row: Some(r + 1),
            col: 0,
            cols: 4,
            usage: 0,
            half: false,
        });
    }
    let mut s = lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs,
        prims: vec![],
        mesh_stride: threads,
    })
    .expect("test mesh lowers");
    if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok()) {
        v.validate(&mut s.dxil).expect("test mesh DXIL validates");
    }
    s
}

#[test]
fn mesh_fit_clamps_max_outputs_to_threads_even_under_32kib() {
    let min_ms = [0xF800_0141, 0x0000_0000, 0xF800_08CF, 0x0000_0000, S_ENDPGM];
    let s = lower_test_mesh(&min_ms, vec![], 64, 128, 128, 0);
    let c = crate::dxbc::Container::parse(&s.dxil).unwrap();
    let psv = c.part(crate::dxbc::FourCC::PSV0).unwrap().data;
    let max_v = u16::from_le_bytes(psv[16..18].try_into().unwrap());
    let max_p = u16::from_le_bytes(psv[18..20].try_into().unwrap());
    assert_eq!((max_v, max_p), (64, 64));

    let s2 = lower_test_mesh(&min_ms, vec![], 128, 36, 50, 0);
    let c2 = crate::dxbc::Container::parse(&s2.dxil).unwrap();
    let psv2 = c2.part(crate::dxbc::FourCC::PSV0).unwrap().data;
    let max_v2 = u16::from_le_bytes(psv2[16..18].try_into().unwrap());
    let max_p2 = u16::from_le_bytes(psv2[18..20].try_into().unwrap());
    assert_eq!((max_v2, max_p2), (36, 50));
}

#[cfg(windows)]
fn dump_test_dxil(container: &[u8]) -> Option<String> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dxc = match std::env::var_os("VICTORY_PC_DXC") {
        Some(p) => std::path::PathBuf::from(p),
        None => super::super::validator::Validator::default_path()?.with_file_name("dxc.exe"),
    };
    if !dxc.exists() {
        return None;
    }
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!(
        "victory-mesh-test-{}-{seq}.dxil",
        std::process::id()
    ));
    std::fs::write(&file, container).ok()?;
    let out = std::process::Command::new(dxc).arg("-dumpbin").arg(&file).output().ok()?;
    let _ = std::fs::remove_file(&file);
    assert!(out.status.success(), "dxc -dumpbin failed: {}", String::from_utf8_lossy(&out.stderr));
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn mesh_dynamic_counts_from_lane0_gs_alloc_req_validate() {
    // Console pattern:
    //   b0 (uniform anchor): compute dynamic s6 (nv) and s7 (np) from user data,
    //                        save exec, narrow to lane 0, branch to alloc_block or export.
    //   b1 (lane-0 alloc):   s_lshl_b32 s7, s7, 12; s_or_b32 s6, s7, s6; s_mov_b32 m0, s6;
    //                        s_sendmsg(GS_ALLOC_REQ)
    //   b2 (exports):        restore exec, exp prim v0, exp pos0 v0..v0 done, s_endpgm
    let words = [
        0x8006_8508, // s_add_u32 s6, s8, 5 (user_data 0 -> s8)
        0x8007_8309, // s_add_u32 s7, s9, 3 (user_data 1 -> s9)
        0xBE82_047E, // s_mov_b64 s[2:3], exec
        0x7D24_0080, // v_cmpx_eq_u32 0, v0
        0xBF88_0004, // s_cbranch_execz +4 (b2)
        0x8F07_8C07, // s_lshl_b32 s7, s7, 12
        0x8806_0607, // s_or_b32 s6, s7, s6
        0xBEFC_0306, // s_mov_b32 m0, s6
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xBEFE_0402, // s_mov_b64 exec, s[2:3]
        0xF800_0141, 0x0000_0000, // exp prim v0
        0xF800_08CF, 0x0000_0000, // exp pos0 v0..v0 done
        S_ENDPGM,
    ];
    let layout = vec![root(RootType::Constants, 0, 0), root(RootType::Constants, 1, 1)];
    let s = lower_test_mesh(&words, layout.clone(), 128, 128, 128, 0);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&s.dxil) {
        let count_line = ll
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("setMeshOutputCounts in DXIL");
        assert!(
            !count_line.contains("i32 128, i32 128)"),
            "expected dynamic counts, got static: {count_line}"
        );
        // Split-mesh with dynamic GS_ALLOC_REQ (>=20 rows -> 96 host vertices, 128 prims):
        let split = lower_test_mesh(&words, layout.clone(), 128, 128, 128, 20);
        let c = crate::dxbc::Container::parse(&split.dxil).unwrap();
        let psv = c.part(crate::dxbc::FourCC::PSV0).unwrap().data;
        assert_eq!(u16::from_le_bytes(psv[16..18].try_into().unwrap()), 96);
        assert_eq!(u16::from_le_bytes(psv[18..20].try_into().unwrap()), 128);
        if let Some(sll) = dump_test_dxil(&split.dxil) {
            let line = sll
                .lines()
                .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
                .expect("split setMeshOutputCounts");
            assert!(!line.contains("i32 96, i32 128)"), "expected dynamic split counts: {line}");
        }
    }

    // Uniform GS_ALLOC_REQ in entry block directly:
    let uniform_words = [
        0x8006_8508, // s_add_u32 s6, s8, 5
        0x8007_8309, // s_add_u32 s7, s9, 3
        0x8F07_8C07, // s_lshl_b32 s7, s7, 12
        0x8806_0607, // s_or_b32 s6, s7, s6
        0xBEFC_0306, // s_mov_b32 m0, s6
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xF800_0141, 0x0000_0000, // exp prim v0
        0xF800_08CF, 0x0000_0000, // exp pos0 v0..v0 done
        S_ENDPGM,
    ];
    let u = lower_test_mesh(&uniform_words, layout.clone(), 128, 128, 128, 0);
    #[cfg(windows)]
    if let Some(ull) = dump_test_dxil(&u.dxil) {
        let line = ull
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("uniform setMeshOutputCounts");
        assert!(!line.contains("i32 128, i32 128)"), "expected dynamic uniform counts: {line}");
    }

    // Multiple GS_ALLOC_REQ sites -> conservative static fallback:
    let multi_words = [
        0xBEFC_0380, // s_mov_b32 m0, 0
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xF800_0141, 0x0000_0000,
        0xF800_08CF, 0x0000_0000,
        S_ENDPGM,
    ];
    let f = lower_test_mesh(&multi_words, vec![], 64, 128, 128, 0);
    #[cfg(windows)]
    if let Some(fll) = dump_test_dxil(&f.dxil) {
        let line = fll
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("fallback setMeshOutputCounts");
        assert!(line.contains("i32 64, i32 64)"), "expected clamped static fallback: {line}");
    }
}

#[test]
fn mesh_dynamic_counts_mask_strict_bits_and_missing_m0_fallback() {
    // M0[9:0] = vertex count (0x3FF), M0[22:12] = primitive count (0x7FF) per RDNA2 ISA 12.5.1.
    let mask_words = [
        0xBEFC_0308, // s_mov_b32 m0, s8 (user_data 0)
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xF800_0141, 0x0000_0000,
        0xF800_08CF, 0x0000_0000,
        S_ENDPGM,
    ];
    let layout = vec![root(RootType::Constants, 0, 0), root(RootType::Constants, 1, 1)];
    let masked = lower_test_mesh(&mask_words, layout.clone(), 128, 128, 128, 0);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&masked.dxil) {
        assert!(
            ll.lines().any(|l| l.contains("and i32") && l.contains(", 1023")),
            "expected 10-bit M0[9:0] vertex mask 0x3FF:\n{ll}"
        );
        assert!(
            ll.lines().any(|l| l.contains("and i32") && l.contains(", 2047")),
            "expected 11-bit M0[22:12] primitive mask 0x7FF:\n{ll}"
        );
        assert!(!ll.contains(", 4095"), "unexpected 12-bit 0xFFF mask in DXIL:\n{ll}");
    }

    // Uniform SOP returning Val::Missing (`s_bcnt0_i32_b32`) -> emit_dynamic_mesh_counts
    // falls back cleanly to static mesh_prologue without failing lowering.
    let missing_words = [
        0xBE86_0D08, // s_bcnt0_i32_b32 s6, s8 (unsupported SOP1 -> Val::Missing)
        0xBEFC_0306, // s_mov_b32 m0, s6
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xF800_0141, 0x0000_0000,
        0xF800_08CF, 0x0000_0000,
        S_ENDPGM,
    ];
    let miss = lower_test_mesh(&missing_words, layout, 128, 128, 128, 0);
    #[cfg(windows)]
    if let Some(mll) = dump_test_dxil(&miss.dxil) {
        let line = mll
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("missing m0 static fallback setMeshOutputCounts");
        assert!(line.contains("i32 128, i32 128)"), "expected static fallback on Val::Missing m0: {line}");
    }
}

#[test]
fn mesh_dynamic_counts_rejects_divergent_and_cross_wave_m0() {
    let layout = vec![root(RootType::Constants, 0, 0)];

    // 1. Anchor does NOT post-dominate entry (early-out skips GS_ALLOC_REQ) -> static fallback.
    let non_postdom_words = [
        0xBF06_8008, // s_cmp_eq_u32 s8, 0
        0xBF85_0006, // s_cbranch_scc1 +6 -> S_ENDPGM
        0xBEFC_0308, // s_mov_b32 m0, s8
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xF800_0141, 0x0000_0000,
        0xF800_08CF, 0x0000_0000,
        S_ENDPGM,
    ];
    let npd = lower_test_mesh(&non_postdom_words, layout.clone(), 64, 128, 128, 0);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&npd.dxil) {
        let line = ll
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("non-postdom fallback");
        assert!(line.contains("i32 64, i32 64)"), "expected static fallback for non-postdom anchor: {line}");
    }

    // 2. MergedWaveInfo (s3) feeds m0 -> wave-varying count rejected -> static fallback.
    let wave_info_words = [
        0x9006_9803, // s_lshr_b32 s6, s3, 24
        0xBEFC_0306, // s_mov_b32 m0, s6
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xF800_0141, 0x0000_0000,
        0xF800_08CF, 0x0000_0000,
        S_ENDPGM,
    ];
    let wi = lower_test_mesh(&wave_info_words, layout.clone(), 64, 128, 128, 0);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&wi.dxil) {
        let line = ll
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("MergedWaveInfo fallback");
        assert!(line.contains("i32 64, i32 64)"), "expected static fallback for MergedWaveInfo m0: {line}");
    }

    // 3. Phi selecting constants via MergedWaveInfo-driven s_cbranch_scc1 -> rejected -> static fallback.
    let phi_branch_words = [
        0xBF07_8003, // s_cmp_lg_u32 s3, 0
        0xBF85_0002, // s_cbranch_scc1 +2
        0xBE86_038A, // s_mov_b32 s6, 10
        0xBF82_0001, // s_branch +1
        0xBE86_0394, // s_mov_b32 s6, 20
        0xBEFC_0306, // s_mov_b32 m0, s6
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xF800_0141, 0x0000_0000,
        0xF800_08CF, 0x0000_0000,
        S_ENDPGM,
    ];
    let pb = lower_test_mesh(&phi_branch_words, layout, 64, 128, 128, 0);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&pb.dxil) {
        let line = ll
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("wave-dependent phi branch fallback");
        assert!(line.contains("i32 64, i32 64)"), "expected static fallback for wave-dependent phi branch: {line}");
    }
}

#[test]
fn mesh_native_f16_exports_avoid_f32_widening_and_validate_dxil() {
    use super::super::container::{SigElement, signature};
    use super::super::shader::USER_MESH_SPLIT;
    use super::super::validator::Validator;
    use crate::native::{MeshIo, Usage, VsOutput};

    let lower_custom_ms = |words: &[u32], outputs_meta: Vec<VsOutput>, sig_outs: Vec<SigElement>, validate_dxil: bool| -> Lowered {
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let p = ir::build(&code, true, 16).unwrap();
        let st = structure::structure(&p).unwrap();
        let native = NativeProgram {
            stage: HwStage::Ms,
            wave64: true,
            vgprs: 16,
            layout: vec![],
            used: vec![],
            io: StageIo::Ms(MeshIo {
                threads: 128,
                max_vertices: 128,
                max_primitives: 128,
                topology: 2,
                clip_cntl: 0,
                lds_bytes: 0,
                outputs: outputs_meta,
            }),
            code,
        };
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let mut s = lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: vec![],
            outputs: sig_outs,
            prims: vec![],
            mesh_stride: 128,
        })
        .expect("custom f16 MS lowers");
        if validate_dxil
            && let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok())
        {
            v.validate(&mut s.dxil).expect("f16 MS DXIL validates");
        }
        s
    };

    // Part 1: `exp param0` (packed pairs: `pack2: true`) and `exp param1` (`pack2: false`)
    // into `comp == 8` (`half`) elements emit `storeVertexOutput.f16` without
    // `legacyF16ToF32`, set SM 6.2 `NATIVE_LOW_PRECISION` flags, and validate.
    let words = [
        0x7E00_0280, // v_mov_b32 v0, 0
        0x7E02_0280, // v_mov_b32 v1, 0
        0xF800_0141, 0x0000_0000, // exp prim
        0xF800_020F, 0x0101_0000, // exp param0 v0, v0, v1, v1 (packed row 1 & row 2)
        0xF800_021F, 0x0101_0101, // exp param1 v1..v1 (unpacked row 3)
        0xF800_08CF, 0x0000_0000, // exp pos0 done
        S_ENDPGM,
    ];
    let pos = SigElement {
        name: "SV_Position".into(),
        index: 0,
        kind: 3,
        comp: 9,
        interp: 1,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0xF,
        half: false,
    };
    let f16_el = |idx: u32| SigElement {
        name: "TEXCOORD".into(),
        index: idx,
        kind: 0,
        comp: 8,
        interp: 2,
        row: Some(idx + 1),
        col: 0,
        cols: 4,
        usage: 0,
        half: true,
    };
    let meta = vec![
        VsOutput { usage: Usage::Generic, row: 1, param: 0, fp16: true, pack2: true },
        VsOutput { usage: Usage::Generic, row: 3, param: 1, fp16: true, pack2: false },
    ];
    let s = lower_custom_ms(&words, meta, vec![pos.clone(), f16_el(0), f16_el(1), f16_el(2)], true);
    let c = crate::dxbc::Container::parse(&s.dxil).unwrap();
    let sfi0 = u64::from_le_bytes(c.part(crate::dxbc::FourCC::SFI0).unwrap().data.try_into().unwrap());
    assert_ne!(sfi0 & 0x4_0000, 0, "expected SFI0 NATIVE_LOW_PRECISION feature bit");
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&s.dxil) {
        assert!(ll.contains("@dx.op.storeVertexOutput.f16("), "expected native f16 vertex store:\n{ll}");
        assert!(!ll.contains("legacyF16ToF32"), "unexpected legacyF16ToF32 expansion:\n{ll}");
    }

    // Part 2: 1 f32x4 + 15 f16x4 (64 scalars = 32,768 B) stays unsplit at 128 verts;
    // 1 f32x4 + 16 f16x4 (68 scalars = 34,816 B > 32,768 B under DXIL 4B/comp)
    // retains native f16 exports while splitting to 96 verts so `dxil.dll` validates cleanly.
    let build_big = |extra_rows: u32, comp: u8| {
        let mut split_words = vec![0xF800_0141u32, 0x0000_0000];
        let mut meta = Vec::new();
        let mut sigs = vec![pos.clone()];
        for r in 0..extra_rows {
            let tgt = (32 + r) << 4;
            split_words.push(0xF800_000F | tgt);
            split_words.push(0x0000_0000);
            meta.push(VsOutput { usage: Usage::Generic, row: (r + 1) as u8, param: r as u8, fp16: true, pack2: false });
            sigs.push(SigElement { comp, ..f16_el(r) });
        }
        split_words.extend([0xF800_08CF, 0x0000_0000, S_ENDPGM]);
        lower_custom_ms(&split_words, meta, sigs, true)
    };
    let native_fit = build_big(15, 8);
    assert!(
        native_fit.user_data.iter().all(|u| u.root != RootType::Other(USER_MESH_SPLIT)),
        "expected <= 64 scalar native f16 MS to stay unsplit"
    );
    let psv_fit = crate::dxbc::Container::parse(&native_fit.dxil)
        .unwrap()
        .part(crate::dxbc::FourCC::PSV0)
        .unwrap()
        .data;
    assert_eq!(u16::from_le_bytes(psv_fit[16..18].try_into().unwrap()), 128);

    let native_big = build_big(16, 8);
    assert!(
        native_big.user_data.iter().any(|u| u.root == RootType::Other(USER_MESH_SPLIT)),
        "expected > 64 scalar native f16 MS to keep MESH_SPLIT for DXIL 32 KiB compliance"
    );
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&native_big.dxil) {
        assert!(ll.contains("@dx.op.storeVertexOutput.f16("), "expected native f16 vertex store on split MS:\n{ll}");
        assert!(!ll.contains("legacyF16ToF32"), "unexpected legacyF16ToF32 expansion on split MS:\n{ll}");
    }
    let psv_native = crate::dxbc::Container::parse(&native_big.dxil)
        .unwrap()
        .part(crate::dxbc::FourCC::PSV0)
        .unwrap()
        .data;
    assert_eq!(u16::from_le_bytes(psv_native[16..18].try_into().unwrap()), 96);

    let wide_big = build_big(16, 9);
    assert!(
        wide_big.user_data.iter().any(|u| u.root == RootType::Other(USER_MESH_SPLIT)),
        "expected widened f32 fallback to still split"
    );
    let psv_wide = crate::dxbc::Container::parse(&wide_big.dxil)
        .unwrap()
        .part(crate::dxbc::FourCC::PSV0)
        .unwrap()
        .data;
    assert_eq!(u16::from_le_bytes(psv_wide[16..18].try_into().unwrap()), 96);
    let _ = signature;
}

#[test]
fn ps_native_f16_inputs_and_fallback_when_unsupported() {
    use super::super::container::{SigElement, signature};
    use super::super::validator::Validator;
    use crate::native::{PsInput, Usage};

    let lower_ps = |words: &[u32], input_addr: u32, interp_mode: u8| -> Lowered {
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let p = ir::build(&code, false, 8).unwrap();
        let st = structure::structure(&p).unwrap();
        let native = NativeProgram {
            stage: HwStage::Ps,
            wave64: false,
            vgprs: 8,
            layout: vec![],
            used: vec![],
            io: StageIo::Ps {
                inputs: vec![PsInput {
                    usage: Usage::Generic,
                    row: 0,
                    mask: 0b1111,
                    attr: 0,
                    flat: interp_mode == 1,
                    fp16: true,
                    pack2: false,
                    row2: 0,
                }],
                input_addr,
                db_shader_control: 0,
                patches: vec![],
            },
            code,
        };
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let inputs = vec![SigElement {
            name: "TEXCOORD".into(),
            index: 0,
            kind: 0,
            comp: 8,
            interp: interp_mode,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0,
            half: true,
        }];
        let outputs = vec![SigElement {
            name: "SV_Target".into(),
            index: 0,
            kind: 16,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0,
            half: false,
        }];
        let mut s = lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs,
            outputs,
            prims: vec![],
            mesh_stride: 0,
        })
        .expect("f16 PS lowers");
        if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok()) {
            v.validate(&mut s.dxil).expect("f16 PS DXIL validates");
        }
        s
    };

    // Part 1: direct v_interp_p2_f16 with native FP16 active -> loadInput.f16
    // directly with zero legacyF32ToF16 / legacyF16ToF32 round-trips.
    struct Guard(Option<bool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            super::TEST_NATIVE_FP16.set(self.0);
        }
    }
    let _g = Guard(super::TEST_NATIVE_FP16.replace(Some(true)));
    let vgpr = |n: u32| 256 + n;
    let w0 = 0x35u32 << 26 | 0x35au32 << 16 | 3;
    let w1 = vgpr(1) << 9 | vgpr(2) << 18;
    let interp_words = [
        0x7E06_0301, // v_mov_b32 v3, v1
        0xC808_0000, // v_interp_p1_f32 v2, v0, attr0.x
        w0,
        w1,          // v_interp_p2_f16 v3, attr0, v1, v2
        0xF800_180F, 0x0303_0303, // exp mrt0 done vm
        S_ENDPGM,
    ];
    let ps_interp = lower_ps(&interp_words, 2, 2);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&ps_interp.dxil) {
        assert!(ll.contains("@dx.op.loadInput.f16("), "expected loadInput.f16:\n{ll}");
        assert!(!ll.contains("legacyF32ToF16"), "unexpected legacyF32ToF16 round-trip:\n{ll}");
        assert!(!ll.contains("legacyF16ToF32"), "unexpected legacyF16ToF32 round-trip:\n{ll}");
    }

    // Part 2: weighted per-vertex interpolation (`v_interp_p1ll_f16` + `v_interp_p2_f16`)
    // on comp == 8 -> attributeAtVertex.f16 + fpext.
    let w1_w = vgpr(4) << 9 | vgpr(2) << 18;
    let weighted_words = [
        0x1006_00F0, // v_mul_f32 v3, 0.5, v0
        0x1008_02F0, // v_mul_f32 v4, 0.5, v1
        0xD742_0002,
        vgpr(3) << 9, // v_interp_p1ll_f16 v2, attr0.x, v3
        w0,
        w1_w,        // v_interp_p2_f16 v3, attr0, v4, v2
        0xF800_180F, 0x0303_0303,
        S_ENDPGM,
    ];
    let ps_weighted = lower_ps(&weighted_words, 2, 1);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&ps_weighted.dxil) {
        assert!(ll.contains("@dx.op.attributeAtVertex.f16("), "expected attributeAtVertex.f16:\n{ll}");
    }

    // Part 3: host_native_fp16 == false falls back to comp = 9 widening + distinct cache key.
    struct HostGuard(Option<bool>);
    impl Drop for HostGuard {
        fn drop(&mut self) {
            super::TEST_HOST_NATIVE_FP16.set(self.0);
        }
    }
    let key_on = super::host_key();
    let osg1 = signature(
        &[SigElement {
            name: "TEXCOORD".into(),
            index: 0,
            kind: 0,
            comp: 8,
            interp: 2,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0xF,
            half: true,
        }],
        false,
    );
    let _hg = HostGuard(super::TEST_HOST_NATIVE_FP16.replace(Some(false)));
    assert!(!super::host_native_fp16());
    let recovered = super::super::signature(&osg1).unwrap();
    assert_eq!(recovered[0].comp, 9);
    assert!(recovered[0].half);
    assert_ne!(super::host_key(), key_on);
}

#[test]
fn ps_unused_native_f16_signature_validates_with_dxil_dll() {
    use super::super::{container::SigElement, validator::Validator};
    use super::*;
    use crate::native::{PsInput, Usage};

    struct Guard(Option<bool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            super::TEST_NATIVE_FP16.set(self.0);
        }
    }
    let _g = Guard(super::TEST_NATIVE_FP16.replace(Some(true)));

    // Declare an unused `comp == 8` (native f16) input at row 0 alongside a
    // live `comp == 9` (f32) input at row 1 (`v_interp_p1_f32` + `v_interp_p2_f32`
    // -> `exp mrt0`), leaving zero live 16-bit IR ops after optimisation.
    // `dx.entryPoints` ShaderFlags must still include `NATIVE_LOW_PRECISION`
    // (`1 << 23`) while `SFI0` omits `0x4_0000`.
    let words = [
        0xC808_0400, // v_interp_p1_f32 v2, v0, attr1.x
        0xC80C_0400, // v_interp_p2_f32 v2, v1, attr1.x
        0xF800_180F,
        0x0202_0202, // exp mrt0 v2, v2, v2, v2 done vm
        S_ENDPGM,
    ];
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, false, 8).unwrap();
    let st = structure::structure(&p).unwrap();
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 8,
        layout: vec![],
        used: vec![],
        io: StageIo::Ps {
            inputs: vec![
                PsInput {
                    usage: Usage::Generic,
                    row: 0,
                    mask: 0b1111,
                    attr: 0,
                    flat: false,
                    fp16: true,
                    pack2: false,
                    row2: 0,
                },
                PsInput {
                    usage: Usage::Generic,
                    row: 1,
                    mask: 0b1111,
                    attr: 1,
                    flat: false,
                    fp16: false,
                    pack2: false,
                    row2: 1,
                },
            ],
            input_addr: 2,
            db_shader_control: 0,
            patches: vec![],
        },
        code,
    };
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let inputs = vec![
        SigElement {
            name: "TEXCOORD".into(),
            index: 0,
            kind: 0,
            comp: 8,
            interp: 2,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0,
            half: true,
        },
        SigElement {
            name: "TEXCOORD".into(),
            index: 1,
            kind: 0,
            comp: 9,
            interp: 2,
            row: Some(1),
            col: 0,
            cols: 4,
            usage: 0,
            half: false,
        },
    ];
    let outputs = vec![SigElement {
        name: "SV_Target".into(),
        index: 0,
        kind: 16,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0,
        half: false,
    }];
    let mut s = lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs,
        outputs,
        prims: vec![],
        mesh_stride: 0,
    })
    .expect("PS with unused comp == 8 input lowers");
    if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok()) {
        v.validate(&mut s.dxil).expect("PS DXIL with unused comp == 8 validates");
    }
    let c = crate::dxbc::Container::parse(&s.dxil).unwrap();
    let sfi0 = u64::from_le_bytes(c.part(crate::dxbc::FourCC::SFI0).unwrap().data[..8].try_into().unwrap());
    assert_eq!(sfi0 & 0x4_0000, 0, "SFI0 must not claim live 16-bit IR ops: {sfi0:#x}");
}

#[test]
fn mesh_and_compute_enable_sink_while_pixel_keeps_sink_disabled_and_validates() {
    use super::super::{container::SigElement, validator::Validator};
    use crate::native::{ComputeIo, MeshIo};

    let head = [
        0x8006_8509u32, // s_add_u32 s6, s9, 5
        0x8F07_8206,    // s_lshl_b32 s7, s6, 2
        0xBF06_8008,    // s_cmp_eq_u32 s8, 0
    ];

    let build_and_lower = |stage: HwStage,
                           words: &[u32],
                           io_kind: StageIo,
                           outputs: Vec<SigElement>|
     -> Lowered {
        let layout = vec![RootParam {
            sgprs: 2,
            ..root(RootType::Constants, 8 - stage.user_sgpr(0), 0)
        }];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let p = ir::build(&code, false, 8).unwrap();
        let st = structure::structure(&p).unwrap();
        let native = NativeProgram {
            stage,
            wave64: false,
            vgprs: 8,
            layout: layout.clone(),
            used: vec![],
            io: io_kind,
            code,
        };
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let mut lowered = lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: vec![],
            outputs,
            prims: vec![],
            mesh_stride: if stage == HwStage::Ms { 64 } else { 0 },
        })
        .expect("stage sink shader lowers");
        if let Some(mut v) = Validator::default_path().and_then(|p| Validator::load(Some(&p)).ok()) {
            v.validate(&mut lowered.dxil)
                .unwrap_or_else(|e| panic!("{stage:?} DXIL failed validation: {e:?}"));
        }
        lowered
    };

    // Compute: branch skips 5 dwords (v_mov v2, 0; v_mov v3, s7; ds_write_b32(2 dwords); s_endpgm).
    let cs_words: Vec<u32> = head
        .into_iter()
        .chain([
            0xBF85_0005, // s_cbranch_scc1 +5 -> fallback branch
            0x7E04_0280, // v_mov_b32 v2, 0
            0x7E06_0207, // v_mov_b32 v3, s7
            0xD834_0000,
            0x0000_0302, // ds_write_b32 v2, v3
            S_ENDPGM,
            0x7E04_0280, // v_mov_b32 v2, 0
            0x7E06_0209, // v_mov_b32 v3, s9
            0xD834_0000,
            0x0000_0302, // ds_write_b32 v2, v3
            S_ENDPGM,
        ])
        .collect();
    let cs = build_and_lower(
        HwStage::Cs,
        &cs_words,
        StageIo::Cs(ComputeIo {
            threads: [64, 1, 1],
            rsrc2: 1 << 15,
        }),
        vec![],
    );

    // Mesh: branch skips 6 dwords (v_mov v3, s7; exp prim(2); exp pos0(2); s_endpgm).
    let ms_words: Vec<u32> = head
        .into_iter()
        .chain([
            0xBF85_0006, // s_cbranch_scc1 +6 -> fallback branch
            0x7E06_0207, // v_mov_b32 v3, s7
            0xF800_0141,
            0x0000_0000, // exp prim
            0xF800_08CF,
            0x0303_0303, // exp pos0 v3, v3, v3, v3 done
            S_ENDPGM,
            0x7E06_0209, // v_mov_b32 v3, s9
            0xF800_0141,
            0x0000_0000, // exp prim
            0xF800_08CF,
            0x0303_0303, // exp pos0 v3, v3, v3, v3 done
            S_ENDPGM,
        ])
        .collect();
    let pos_sig = vec![SigElement {
        name: "SV_Position".into(),
        index: 0,
        kind: 3,
        comp: 9,
        interp: 1,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0xF,
        half: false,
    }];
    let ms = build_and_lower(
        HwStage::Ms,
        &ms_words,
        StageIo::Ms(MeshIo {
            threads: 64,
            max_vertices: 64,
            max_primitives: 64,
            topology: 2,
            clip_cntl: 0,
            lds_bytes: 0,
            outputs: vec![],
        }),
        pos_sig,
    );

    // Pixel: branch skips 4 dwords (v_mov v3, s7; exp mrt0(2); s_endpgm).
    let ps_words: Vec<u32> = head
        .into_iter()
        .chain([
            0xBF85_0004, // s_cbranch_scc1 +4 -> fallback branch
            0x7E06_0207, // v_mov_b32 v3, s7
            0xF800_180F,
            0x0303_0303, // exp mrt0 v3, v3, v3, v3 done vm
            S_ENDPGM,
            0x7E06_0209, // v_mov_b32 v3, s9
            0xF800_180F,
            0x0303_0303, // exp mrt0 v3, v3, v3, v3 done vm
            S_ENDPGM,
        ])
        .collect();
    let ps = build_and_lower(
        HwStage::Ps,
        &ps_words,
        StageIo::Ps {
            inputs: vec![],
            input_addr: 0,
            db_shader_control: 0,
            patches: vec![],
        },
        vec![SigElement {
            name: "SV_Target".into(),
            index: 0,
            kind: 16,
            comp: 9,
            interp: 0,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0,
            half: false,
        }],
    );

    #[cfg(windows)]
    {
        let first_line_matching = |ll: &str, needle: &str| -> usize {
            ll.lines()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("missing `{needle}` in DXIL:\n{ll}"))
        };
        if let Some(ll) = dump_test_dxil(&cs.dxil) {
            let br = first_line_matching(&ll, "br i1 ");
            let add5 = first_line_matching(&ll, ", 5");
            let shl2 = first_line_matching(&ll, ", 2");
            assert!(add5 > br && shl2 > br, "CS must sink pure ops after `br i1`:\n{ll}");
        }
        if let Some(ll) = dump_test_dxil(&ms.dxil) {
            let br = first_line_matching(&ll, "br i1 ");
            let add5 = first_line_matching(&ll, ", 5");
            let shl2 = first_line_matching(&ll, ", 2");
            assert!(add5 > br && shl2 > br, "MS must sink pure ops after `br i1`:\n{ll}");
        }
        if let Some(ll) = dump_test_dxil(&ps.dxil) {
            let br = first_line_matching(&ll, "br i1 ");
            let add5 = first_line_matching(&ll, ", 5");
            assert!(add5 < br, "PS must NOT enable SINK:\n{ll}");
        }
    }
}

#[test]
fn mesh_dynamic_counts_accepts_uniform_cndmask_after_earlier_v_cmpx() {
    // Mirrors GTA VI's real mesh-shader pattern:
    //   b0: save exec, narrow with an earlier divergent `v_cmpx_eq_u32`, skip b1
    //   b1: per-lane work
    //   b2 (uniform anchor, all_lane_blocks == true): restore exec, build a
    //       uniform validity mask with `s_cselect_b64 s[2:3], exec, 0`,
    //       select dynamic vertex count with `v_cndmask_b32 v1, s8, 1, s[2:3]`,
    //       extract with `v_readfirstlane_b32 s6, v1`, narrow to lane 0.
    //   b3 (lane-0 alloc): pack m0 and emit `s_sendmsg(GS_ALLOC_REQ)`
    //   b4 (exports): restore exec, exp prim, exp pos0, s_endpgm
    let words = [
        0xBE84_047E, // s_mov_b64 s[4:5], exec
        0x7D24_0080, // v_cmpx_eq_u32 0, v0 (earlier divergent EXEC write)
        0xBF88_0001, // s_cbranch_execz +1 -> b2
        0x7E02_0280, // b1: v_mov_b32 v1, 0
        0xBEFE_0404, // b2 (anchor): s_mov_b64 exec, s[4:5] (restores all lanes)
        0xBF06_8008, // s_cmp_eq_u32 s8, 0
        0x8582_807E, // s_cselect_b64 s[2:3], exec, 0
        0xD501_0001, 0x0009_0208, // v_cndmask_b32 v1, s8, 1, s[2:3]
        0x7E0C_0501, // v_readfirstlane_b32 s6, v1
        0x8007_8309, // s_add_u32 s7, s9, 3
        0xBE82_047E, // s_mov_b64 s[2:3], exec
        0x7D24_0080, // v_cmpx_eq_u32 0, v0
        0xBF88_0004, // s_cbranch_execz +4 -> b4
        0x8F07_8C07, // b3: s_lshl_b32 s7, s7, 12
        0x8806_0607, // s_or_b32 s6, s7, s6
        0xBEFC_0306, // s_mov_b32 m0, s6
        0xBF90_0009, // s_sendmsg(GS_ALLOC_REQ)
        0xBEFE_0402, // b4: s_mov_b64 exec, s[2:3]
        0xF800_0141, 0x0000_0000, // exp prim v0
        0xF800_08CF, 0x0000_0000, // exp pos0 v0..v0 done
        S_ENDPGM,
    ];
    let layout = vec![root(RootType::Constants, 0, 0), root(RootType::Constants, 1, 1)];
    let s = lower_test_mesh(&words, layout, 128, 128, 128, 0);
    #[cfg(windows)]
    if let Some(ll) = dump_test_dxil(&s.dxil) {
        let count_line = ll
            .lines()
            .find(|l| l.contains("@dx.op.setMeshOutputCounts("))
            .expect("setMeshOutputCounts in DXIL");
        assert!(
            !count_line.contains("i32 128, i32 128)"),
            "expected dynamic counts after restored EXEC + uniform cndmask, got static: {count_line}"
        );
    }
}

#[test]
fn v_cvt_u32_f32_elides_redundant_nan_check_while_i32_keeps_it() {
    use crate::native::ComputeIo;
    let lower_cvt = |cvt_op: u32| -> Lowered {
        let words = [
            cvt_op,      // v_cvt_{u32,i32}_f32 v0, s0
            0x7E02_0280, // v_mov_b32 v1, 0
            0xD834_0000, 0x0000_0001, // ds_write_b32 v1, v0
            S_ENDPGM,
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: true,
            vgprs: 4,
            layout: vec![root(RootType::Constants, 0, 0)],
            used: vec![],
            io: StageIo::Cs(ComputeIo {
                threads: [64, 1, 1],
                rsrc2: 1 << 15,
            }),
            code,
        };
        let p = ir::build(&native.code, true, 4).unwrap();
        let st = structure::structure(&p).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let mut lowered = lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: vec![],
            outputs: vec![],
            prims: vec![],
            mesh_stride: 0,
        })
        .expect("cvt shader lowers");
        #[cfg(windows)]
        {
            if let Some(p) = super::super::validator::Validator::default_path()
                && let Ok(mut v) = super::super::validator::Validator::load(Some(&p))
            {
                v.validate(&mut lowered.dxil).expect("dxil validation");
            }
        }
        lowered
    };
    let u32_cvt = lower_cvt(0x7E00_0E00); // v_cvt_u32_f32 v0, s0
    let i32_cvt = lower_cvt(0x7E00_1000); // v_cvt_i32_f32 v0, s0
    #[cfg(windows)]
    {
        if let Some(ll) = dump_test_dxil(&u32_cvt.dxil) {
            assert!(
                !ll.contains("2139095040"),
                "v_cvt_u32_f32 should rely on FMax(NaN, 0.0) == 0.0 instead of bit-level NaN check:\n{ll}"
            );
            assert!(ll.contains("fptoui float"), "expected fptoui in DXIL:\n{ll}");
        }
        if let Some(ll) = dump_test_dxil(&i32_cvt.dxil) {
            assert!(
                ll.contains("2139095040"),
                "v_cvt_i32_f32 must retain NaN -> 0.0 check:\n{ll}"
            );
            assert!(ll.contains("fptosi float"), "expected fptosi in DXIL:\n{ll}");
        }
    }
}

#[test]
fn s_bfe_lowers_to_native_dxil_bfe_and_validates() {
    let lower_sbfe = |body: &[u32]| -> Lowered {
        let mut words = vec![
            0xBE85_0380, // s_mov_b32 s5, 0
            0xF408_0202, // s_load_dwordx4 s[8:11], s[4:5], 0
            0xFA00_0000,
        ];
        words.extend_from_slice(body);
        words.extend_from_slice(&[
            0x7E00_0206, // v_mov_b32 v0, s6
            0xE070_0000, // buffer_store_dword v0, off, s[8:11], 0
            0x8002_0000,
            S_ENDPGM,
        ]);
        let constants = RootParam {
            sgprs: 4,
            ..root(RootType::Constants, 0, 0)
        };
        let buffer = UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        };
        let mut lowered = lower_with(
            &words,
            vec![constants, root(RootType::Table, 4, 1)],
            vec![buffer],
        )
        .expect("s_bfe shader lowers");
        #[cfg(windows)]
        {
            if let Some(p) = super::super::validator::Validator::default_path()
                && let Ok(mut v) = super::super::validator::Validator::load(Some(&p))
            {
                v.validate(&mut lowered.dxil).expect("s_bfe dxil validation");
            }
        }
        lowered
    };
    let sop2 = |op: u8, sdst: u8, src0: u8, src1: u8| -> u32 {
        0x8000_0000 | (u32::from(op) & 0x7F) << 23 | (u32::from(sdst) & 0x7F) << 16 | (u32::from(src1)) << 8 | u32::from(src0)
    };

    // Literal s_bfe_u32 / s_bfe_i32 with w=8, off=4 -> native Ubfe (52) / Ibfe (51).
    let lit_u = lower_sbfe(&[sop2(0x27, 6, 0, 255), 0x0008_0004]);
    let lit_i = lower_sbfe(&[sop2(0x28, 6, 0, 255), 0x0008_0004]);
    // Literal w=0 -> folds to 0; literal w=32/64, off=4 -> direct lshr/ashr without tertiary bfe.
    let lit_u0 = lower_sbfe(&[sop2(0x27, 6, 0, 255), 0x0000_0004]);
    let lit_i0 = lower_sbfe(&[sop2(0x28, 6, 0, 255), 0x0000_0004]);
    let lit_u32 = lower_sbfe(&[sop2(0x27, 6, 0, 255), 0x0020_0004]);
    let lit_i32 = lower_sbfe(&[sop2(0x28, 6, 0, 255), 0x0020_0004]);
    let lit_u64 = lower_sbfe(&[sop2(0x27, 6, 0, 255), 0x0040_0004]);
    let lit_i64 = lower_sbfe(&[sop2(0x28, 6, 0, 255), 0x0040_0004]);
    // Dynamic s_bfe_u32 / s_bfe_i32 (src1 in s1) -> native Ubfe / Ibfe + width>=32 select.
    let dyn_u = lower_sbfe(&[sop2(0x27, 6, 0, 1)]);
    let dyn_i = lower_sbfe(&[sop2(0x28, 6, 0, 1)]);

    #[cfg(windows)]
    {
        if let Some(ll) = dump_test_dxil(&lit_u.dxil) {
            assert!(
                ll.contains("@dx.op.tertiary.i32(i32 52, i32 8, i32 4,"),
                "literal s_bfe_u32 must emit Ubfe(52, 8, 4):\n{ll}"
            );
        }
        if let Some(ll) = dump_test_dxil(&lit_i.dxil) {
            assert!(
                ll.contains("@dx.op.tertiary.i32(i32 51, i32 8, i32 4,"),
                "literal s_bfe_i32 must emit Ibfe(51, 8, 4):\n{ll}"
            );
        }
        for ll in [dump_test_dxil(&lit_u0.dxil), dump_test_dxil(&lit_i0.dxil)]
            .into_iter()
            .flatten()
        {
            assert!(!ll.contains("@dx.op.tertiary.i32"), "w=0 must fold without bfe:\n{ll}");
            assert!(ll.contains(", i32 0,"), "w=0 must store zero:\n{ll}");
        }
        for ll in [dump_test_dxil(&lit_u32.dxil), dump_test_dxil(&lit_u64.dxil)]
            .into_iter()
            .flatten()
        {
            assert!(!ll.contains("@dx.op.tertiary.i32"), "u32 w>=32 must use shift:\n{ll}");
            assert!(ll.contains("lshr i32"), "u32 w>=32 off=4 must use lshr:\n{ll}");
        }
        for ll in [dump_test_dxil(&lit_i32.dxil), dump_test_dxil(&lit_i64.dxil)]
            .into_iter()
            .flatten()
        {
            assert!(!ll.contains("@dx.op.tertiary.i32"), "i32 w>=32 must use shift:\n{ll}");
            assert!(ll.contains("ashr i32"), "i32 w>=32 off=4 must use ashr:\n{ll}");
        }
        if let Some(ll) = dump_test_dxil(&dyn_u.dxil) {
            assert!(ll.contains("@dx.op.tertiary.i32(i32 52,"), "dynamic s_bfe_u32 must emit Ubfe(52):\n{ll}");
            assert!(ll.contains("icmp uge i32"), "dynamic s_bfe_u32 must select w>=32:\n{ll}");
        }
        if let Some(ll) = dump_test_dxil(&dyn_i.dxil) {
            assert!(ll.contains("@dx.op.tertiary.i32(i32 51,"), "dynamic s_bfe_i32 must emit Ibfe(51):\n{ll}");
            assert!(ll.contains("icmp uge i32"), "dynamic s_bfe_i32 must select w>=32:\n{ll}");
        }
    }
}
