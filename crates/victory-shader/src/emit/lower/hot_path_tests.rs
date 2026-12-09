//! The translation hot path's repeated work, counted, and the bytes it emits.
//!
//! Lowering a program asks the program-wide analyses it depends on for the same
//! answers over and over: which block writes a value, where a phi is, the
//! rounding mode in force at each instruction, who reads a descriptor's dwords,
//! which blocks every lane runs. Some of that is asked again for every attempt
//! of [`super::lower_with`] (a phi that does not settle on the first attempt),
//! some of it for every instruction that asks (a permlane read that fetches
//! from lanes outside its host branch, a descriptor size read). The tests here
//! count those asks and check the emitted bytes against what the lowering wrote
//! before the work was reused.

use super::{Lowered, Parts};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// FNV-1a over the bytes (64-bit): a checksum of a translation's output.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// `native` lowered: the analyses the emitter shares ([`Parts`]) made as
/// `emit_program` makes them.
fn lower_native(native: &NativeProgram) -> Result<Lowered, ShaderError> {
    let p = ir::build(&native.code, native.wave64, native.vgprs)?;
    let st = structure::structure(&p)?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(&p, native)?;
    super::lower(&Parts {
        native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
}

/// The lowered output of a program of `words`, with the table of views at s0
/// and the view heap at s1, `srv` the dwords and stride of the used resource
/// at the table's first entry (as [`super::size_tests`]).
fn lower_words(words: &[u32], srv: (u8, u32)) -> Result<Lowered, ShaderError> {
    let param = |root, user_data| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data,
        slot: 0,
    };
    let range = |kind, table_offset_dwords, dwords, stride| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride,
        dwords,
        user_data: 0,
        slot: 0,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 32,
        layout: vec![param(RootType::Table, 0), param(RootType::ResourceHeap, 1)],
        used: vec![
            range(ResourceType::Srv, 0, srv.0, srv.1),
            range(ResourceType::Uav, 16, 4, 0),
        ],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 2 << 1,
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    lower_native(&native)
}

/// A console compute program of `threads` threads in one wave: 4 root
/// constants in s0..s3 and a raw UAV's descriptor in s[8:11], then `body`
/// (as [`super::super::wave64_tests`]).
fn lower_console(body: &[u32], wave64: bool, threads: u32) -> Result<Lowered, ShaderError> {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 16,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [threads, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    lower_native(&native)
}

/// VOP1 `op vdst, src0` (`src0`: 0..105 = SGPR, 256..511 = VGPR).
const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// VOP3 `op vdst, src0, src1, src2` (no modifiers).
const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
    [
        0x35 << 26 | (op as u32 & 0x3FF) << 16 | (vdst as u32 & 0xFF),
        (src0 as u32 & 0x1FF) | (src1 as u32 & 0x1FF) << 9 | (src2 as u32 & 0x1FF) << 18,
    ]
}

const fn sgpr(n: u8) -> u16 {
    n as u16
}

const fn vgpr(n: u8) -> u16 {
    256 + n as u16
}

/// The table at s[2:3], its raw UAV's descriptor in s[20:23].
const TABLE: &[u32] = &[
    0xBE82_0300, // s_mov_b32 s2, s0
    0xBE83_0380, // s_mov_b32 s3, 0
    0xF408_0501, // s_load_dwordx4 s[20:23], s[2:3], 64
    0xFA00_0040,
];

/// Stores s4 and s5 at bytes 0 and 4 of the UAV.
const STORE: &[u32] = &[
    0x7E08_0204, // v_mov_b32 v4, s4
    0x7E0A_0205, // v_mov_b32 v5, s5
    0xE070_0000, // buffer_store_dword v4, off, s[20:23], 0
    0x8005_0400,
    0xE070_0004, // buffer_store_dword v5, off, s[20:23], 0 offset:4
    0x8005_0500,
    0xBF81_0000, // s_endpgm
];

/// `GetDimensions` of a texture as the console compiler expands it, from
/// the descriptor in s[8:15]: width in s4, height in s5, base level in s6.
const SIZES: &[u32] = &[
    0x9004_9E09, // s_lshr_b32 s4, s9, 30
    0x8F05_820A, // s_lshl_b32 s5, s10, 2
    0x8804_0504, // s_or_b32 s4, s4, s5
    0x8704_FF04, // s_and_b32 s4, s4, 0xffff
    0x0000_FFFF,
    0x9385_FF0A, // s_bfe_u32 s5, s10, 0x10000e
    0x0010_000E,
    0x9386_FF0B, // s_bfe_u32 s6, s11, 0x4000c
    0x0004_000C,
    0x8104_8104, // s_add_i32 s4, s4, 1
    0x8105_8105, // s_add_i32 s5, s5, 1
    0x9004_0604, // s_lshr_b32 s4, s4, s6
    0x9005_0605, // s_lshr_b32 s5, s5, s6
];

/// s_load_dwordx8 s[8:15], s[6:7], s12: entry 1 of the view heap.
const FROM_HEAP: &[u32] = &[
    0xBE86_0301, // s_mov_b32 s6, s1
    0xBE87_0380, // s_mov_b32 s7, 0
    0xBE8C_03A0, // s_mov_b32 s12, 32
    0xF40C_0203,
    0x1800_0000,
];

/// `s_load_dwordx4 s[8:11], s[2:3], 0`, then the record count in s4 and 0
/// in s5.
const COUNT: &[u32] = &[
    0xF408_0201,
    0xFA00_0000,
    0xBE84_030A, // s_mov_b32 s4, s10
    0xBE85_0380, // s_mov_b32 s5, 0
];

/// The bytes the lowering wrote before the hot path's repeated work was
/// reused: a buffer's record count read as data (`s_load_dwordx4`, then
/// `s10`), a heap texture's size read as data (`s_load_dwordx8`, then its
/// width, height and base level), and a program's three permlane reads. All
/// three lower through the descriptor use index or the lane-region walk; the
/// emitted bytes are the same either way.
#[test]
fn descriptor_size_reads_lower_to_the_same_bytes() {
    let count = lower_words(&[TABLE, COUNT, STORE].concat(), (4, 16)).expect("translates");
    let heap = lower_words(&[TABLE, FROM_HEAP, SIZES, STORE].concat(), (8, 0)).expect("translates");
    if !super::super::shader::size_from_table() {
        // (`VICTORY_SIZE_FROM_TABLE=0`: those reads lower to `getDimensions`
        // instead, as before the host's table; not the bytes pinned here)
        eprintln!("VICTORY_SIZE_FROM_TABLE is off; the pinned bytes are the table's");
        return;
    }
    assert_eq!(
        fnv(&count.dxil),
        6002475528933557962,
        "the record count read's emitted DXIL"
    );
    assert_eq!(
        fnv(&heap.dxil),
        14945570719503214040,
        "the heap texture size read's emitted DXIL"
    );
}

/// A console wave of 32 lanes: `if (t < s0) { ... SCC = (s1 == 7) }` and a
/// branch on SCC after the join; the skip brings the SCC of
/// `s_and_saveexec` ("some lane is left") along. Lowering it per lane names
/// the join ([`super::Stop::Retry`]) and the program is lowered a second time
/// with the join missing; the second attempt refuses it
/// ([`super::LANE_MASK`]). Two attempts of the same program's analyses.
const RETRIED: &[u32] = &[
    0x7D88_0000, // v_cmp_gt_u32 vcc_lo, s0, v0
    0xBE8D_3C6A, // s_and_saveexec_b32 s13, vcc_lo
    0xBF88_0001, // s_cbranch_execz over the next
    0xBF06_8701, // s_cmp_eq_u32 s1, 7
    0xBEFE_030D, // s_mov_b32 exec_lo, s13
    0xBF85_0002, // s_cbranch_scc1 to "seven"
    0x7E0A_0281, // v_mov_b32 v5, 1
    0xBF82_0001, // s_branch over the next
    0x7E0A_0282, // seven: v_mov_b32 v5, 2
    0x7DA4_009F, // v_cmpx_eq_u32 exec_lo, 31, v0
    0x38 << 26 | 0x1C << 18,
    0x80 << 24 | 2 << 16 | 5 << 8, // buffer_store_dword v5, off, s[8:11], 0
];

/// Three `v_permlane16_b32`s that fetch lanes outside their host branch
/// (`fetch_inactive`: the first bit of the instruction's `op_sel`): each asks
/// which blocks every lane runs ([`super::all_lane_blocks`]), a post-dominator
/// walk of the whole program. Then every lane's 0 through 15 are permuted into
/// v0 and stored. The walk is made once for the program, not once per
/// permlane read.
#[test]
fn permlane_reads_walk_the_lane_regions_once() {
    let mut body = Vec::new();
    for dword in 0..3u8 {
        let [w0, w1] = vop3(0x377, 5, vgpr(1 + dword), sgpr(0), sgpr(1));
        body.extend([w0 | 1 << 11, w1]); // v_permlane16_b32 v5, v1, s0, s1 fi
    }
    body.extend(vop3(0x360, 12, vgpr(5), 128, 0)); // v_readlane_b32 s12, v5, 0
    body.push(vop1(0x001, 0, sgpr(12))); // v_mov_b32 v0, s12
    body.extend([
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
    ]);
    super::take_all_lane_calls();
    let lowered = lower_console(&body, false, 32).expect("translates");
    assert_eq!(
        super::take_all_lane_calls(),
        1,
        "the three permlane reads walk the lane regions once"
    );
    assert_eq!(
        fnv(&lowered.dxil),
        568528450313610863,
        "the permlane program's emitted DXIL"
    );
}

/// [`RETRIED`] is lowered twice (the joined mask's second attempt is
/// `LANE_MASK`), but its program-wide analyses are made once for both
/// attempts.
#[test]
fn a_retried_program_builds_its_analyses_once() {
    super::take_lower_work();
    let r = lower_console(RETRIED, false, 32);
    let (fixed_builds, attempts) = super::take_lower_work();
    assert!(
        matches!(&r, Err(ShaderError::Unsupported { what, .. }) if *what == super::LANE_MASK),
        "{:?}",
        r.err()
    );
    assert_eq!(attempts, 2, "the joined mask is lowered twice");
    assert_eq!(
        fixed_builds, 1,
        "the program's analyses are made once for both attempts"
    );
}

/// Three different heap textures' sizes read as data: three descriptor size
/// reads, each asking which descriptors a load's dwords are a leaf of.
fn many_size_reads() -> Vec<u32> {
    // s_mov_b32 s6, s1; s_mov_b32 s7, 0; s_mov_b32 s12, <byte>; s_load_dwordx8.
    let heap = |byte: u32| {
        vec![
            0xBE86_0301,
            0xBE87_0380,
            0xBE8C_03FF,
            byte,
            0xF40C_0203,
            0x1800_0000,
        ]
    };
    let mut words = TABLE.to_vec();
    for byte in [32u32, 64, 96] {
        words.extend(heap(byte));
        words.extend_from_slice(SIZES);
        words.extend_from_slice(&STORE[..STORE.len() - 1]);
    }
    words.push(S_ENDPGM);
    words
}

/// Three descriptor size reads ask for a load's descriptors three times (and
/// each ask again for a twin load); the descriptor leaves are walked once.
#[test]
fn descriptor_uses_walk_the_descriptors_once() {
    super::take_descriptor_work();
    lower_words(&many_size_reads(), (8, 0)).expect("translates");
    let (index_builds, asks) = super::take_descriptor_work();
    assert!(asks >= 3, "the size reads asked {asks} times");
    assert_eq!(
        index_builds, 1,
        "the descriptors' leaves are walked once, not once per ask"
    );
}
