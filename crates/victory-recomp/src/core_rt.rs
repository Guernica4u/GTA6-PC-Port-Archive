//! Clean-room Rust surgical recompilation of RAGE's hottest core runtime
//! helpers (`game_scarlett_master.exe` 1.0.2.1):
//!
//! - `RAGE_SetTlsBitsetPlaneFlags` (`+0x12ec180`, 3,423 xrefs): collapses 4
//!   nested calls + duplicated `RAGE_GetArrayElementPtr` into 1 leaf.
//! - `RAGE_PushAndCopyFivePlaneBitset` (`+0x1c86590`, 2,075 xrefs): collapses
//!   5 redundant array lookups + `VZEROUPPER` calls into 1 lookup + 5 384B copies.
//! - `RAGE_ClearFivePlaneBitsetArray` (`+0x1c864b0`, 1,299 xrefs): collapses
//!   5 array lookups + 5 `memset(0x180)` calls into 1 `write_bytes(0x780)`.
//! - `RAGE_SetTlsSecondaryBitsetFlags` (`+0x12ec470`, 865 xrefs): inlines
//!   `tls[+0x128]` load + 6 bitmask updates directly.
//! - `RAGE_CopyCStringBounded` (`+0x4dac8f0`, 506 xrefs): hoists `*src_ptr`
//!   load and null check outside the per-byte copy loop.
//! - `PED_FindActiveTaskInTree` (`+0x4f3ea40`, 1,633 xrefs) &
//!   `AI_SearchTaskTreeDfsByType` (`+0x4f3eaa0`): inlines active-task bitset
//!   check + fast zero-stack linear chain DFS.
//! - `ANIM_CheckClipStateActiveDispatch` (`+0x4f97ea0`, 860 xrefs) &
//!   `ANIM_CheckClipStateActiveBase` (`+0x4f97ff0`, 638 xrefs): devirtualizes
//!   base clip checks and eliminates duplicate `vtable[+0x28]`/`[+0x20]` call.
//! - `RAGE_UnlinkPoolListNode` (`+0x50cb0e0`, 3,633 xrefs) &
//!   `RAGE_AddWeakRefNodeToObject` (`+0x50caf90`, 838 xrefs): eliminates 64-bit
//!   hardware `DIV` (`(idx * stride) / stride == idx`), calls Rust CS lock/unlock
//!   directly, and adds `spin_loop()` on ABA CAS loops.

use std::sync::atomic::{
    AtomicU8, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Relaxed},
};

use super::{FunctionTarget, RecompStatus};

pub const SET_TLS_BITSET_PLANE_FLAGS_RVA: usize = 0x12e_c180;
pub const PUSH_AND_COPY_FIVE_PLANE_BITSET_RVA: usize = 0x1c8_6590;
pub const CLEAR_FIVE_PLANE_BITSET_ARRAY_RVA: usize = 0x1c8_64b0;
pub const SET_TLS_SECONDARY_BITSET_FLAGS_RVA: usize = 0x12e_c470;
pub const COPY_CSTRING_BOUNDED_RVA: usize = 0x4da_c8f0;
pub const PED_FIND_ACTIVE_TASK_IN_TREE_RVA: usize = 0x4f3_ea40;
pub const AI_SEARCH_TASK_TREE_DFS_RVA: usize = 0x4f3_eaa0;
pub const ANIM_CHECK_CLIP_ACTIVE_DISPATCH_RVA: usize = 0x4f9_7ea0;
pub const ANIM_CHECK_CLIP_ACTIVE_BASE_RVA: usize = 0x4f9_7ff0;
pub const UNLINK_POOL_LIST_NODE_RVA: usize = 0x50c_b0e0;
pub const ADD_WEAK_REF_NODE_TO_OBJECT_RVA: usize = 0x50c_af90;
pub const ANIM_MARK_BONE_SUBTREE_A_RVA: usize = 0x4ec_8fa0;
pub const ANIM_MARK_BONE_SUBTREE_B_RVA: usize = 0x4da_cb30;

const TLS_BITSET_CTX_OFFSET: usize = 0x128;
const PLANE_GUARD_MASKS_RVA: usize = 0x764_a8c0;
const PUSH_BITSET_FRAME_RVA: usize = 0x258_d750;
const ENGINE_ALLOC_RVA: usize = 0x4d9_c140;
const ENGINE_FREE_RVA: usize = 0x4d9_c130;
const ACTIVE_TASK_BANK_RVA: usize = 0x7c3_4258;
const ACTIVE_TASK_BITSET_RVA: usize = 0xa95_5010;
const ANIM_CLIP_ID_CHECK_RVA: usize = 0x4f9_82e0;
const ANIM_DEFAULT_END_TIME_FN_RVA: usize = 0x5ea_6300;
const ANIM_GET_FIELD_FC_FN_RVA: usize = 0x522_fbd0;
const ANIM_GET_ZERO_FN_RVA: usize = 0x4e5_9bb0;
const ANIM_GET_ONE_FN_RVA: usize = 0x093_cd00;
const WEAK_REF_CS_RVA: usize = 0xabb_f350;
const WEAK_REF_POOL_PTR_RVA: usize = 0xabb_f370;
const POOL_PIN_PAGES_RVA: usize = 0x004_c030;
const POOL_UNPIN_PAGES_RVA: usize = 0x018_9080;

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);

pub(crate) const SET_TLS_BITSET_PLANE_FLAGS_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28,
    0x44, 0x89, 0xc3, 0x89,
];

pub(crate) const PUSH_AND_COPY_FIVE_PLANE_BITSET_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53,
    0x48, 0x83, 0xec, 0x58,
];

pub(crate) const CLEAR_FIVE_PLANE_BITSET_ARRAY_PROLOGUE: &[u8] = &[
    0x56, 0x48, 0x83, 0xec, 0x20, 0xe8, 0x36, 0x5d, 0x66, 0xff, 0x48, 0x89,
    0xc6, 0x48, 0x8b, 0x80,
];

pub(crate) const SET_TLS_SECONDARY_BITSET_FLAGS_PROLOGUE: &[u8] = &[
    0x56, 0x48, 0x83, 0xec, 0x20, 0x89, 0xce, 0xe8, 0x94, 0xfd, 0xff, 0xff,
    0x48, 0x89, 0xc1, 0x89,
];

pub(crate) const COPY_CSTRING_BOUNDED_PROLOGUE: &[u8] = &[
    0x48, 0x89, 0xc8, 0x49, 0xff, 0xc8, 0x74, 0x2f, 0x45, 0x31, 0xc9, 0x48,
    0x89, 0xc1, 0x66, 0x90,
];

pub(crate) const PED_FIND_ACTIVE_TASK_IN_TREE_PROLOGUE: &[u8] = &[
    0x44, 0x8b, 0x41, 0x10, 0x41, 0x83, 0xf8, 0xff, 0x0f, 0x85, 0x12, 0x00,
    0x00, 0x00, 0x31, 0xc0,
];

pub(crate) const AI_SEARCH_TASK_TREE_DFS_PROLOGUE: &[u8] = &[
    0x48, 0x81, 0xec, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xd0, 0x8b, 0x92,
    0xd0, 0x00, 0x00, 0x00,
];

pub(crate) const ANIM_CHECK_CLIP_ACTIVE_DISPATCH_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0xc5, 0xf8, 0x29, 0x74, 0x24,
    0x20, 0x48, 0x8b, 0x01,
];

pub(crate) const ANIM_CHECK_CLIP_ACTIVE_BASE_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0xc5, 0xf8, 0x29, 0x74, 0x24,
    0x20, 0xf6, 0x41, 0x1c,
];

pub(crate) const UNLINK_POOL_LIST_NODE_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53,
    0x48, 0x83, 0xec, 0x28,
];

pub(crate) const ADD_WEAK_REF_NODE_TO_OBJECT_PROLOGUE: &[u8] = &[
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce, 0x48, 0x8d,
    0x0d, 0xaf, 0x43, 0xaf,
];

pub(crate) const ANIM_MARK_BONE_SUBTREE_PROLOGUE: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83,
    0xec, 0x30, 0x45, 0x89,
];

// ---------------------------------------------------------------------------
// 1. Five-plane TLS bitset helpers (`+0x12ec180`, `+0x1c86590`, `+0x1c864b0`, `+0x12ec470`).

#[inline(always)]
unsafe fn tls_bitset_ctx() -> *mut u8 {
    // SAFETY: verified against `RAGE_GetTlsBitsetStackContext` (`+0x12ec210`).
    unsafe {
        let tls = super::sync::current_title_tls_block();
        (tls.add(TLS_BITSET_CTX_OFFSET) as *const *mut u8).read()
    }
}

#[inline(always)]
unsafe fn top_bitset_frame(ctx: *mut u8) -> *mut u8 {
    // SAFETY: verified against `RAGE_GetTopBitsetStackFrame` (`+0x12ec1f0`).
    unsafe {
        let cnt = (ctx.add(0x3c) as *const u32).read().wrapping_sub(1);
        let arr = (ctx.add(0x40) as *const *const *mut u8).read();
        arr.add(cnt as usize).read()
    }
}

#[inline(always)]
unsafe fn frame_bitset_element(frame: *mut u8) -> *mut u8 {
    // SAFETY: verified against `RAGE_GetArrayElementPtr` (`+0x4f2e340`).
    unsafe {
        let outer = (frame.add(0x80) as *const *const u8).read();
        let idx = (frame.add(0x88) as *const u32).read();
        let table = (outer.add(0x20) as *const *const *mut u8).read();
        table.add(idx as usize).read()
    }
}

#[inline(always)]
unsafe fn update_five_plane_bitset_mask(
    elem: *mut u8,
    bit_idx: i16,
    flag_a: u8,
    flag_b: u8,
    plane_mask: u64,
    guards: *const u64,
) {
    let bit = i32::from(bit_idx) as u32;
    let word_off = ((bit >> 6) as usize) * 8;
    let set_mask = 1u64 << (bit & 63);
    let clr_mask = !set_mask;
    let mask_a = u64::from(flag_a).wrapping_sub(1) & set_mask;
    let mask_b = u64::from(flag_b).wrapping_sub(1) & set_mask;

    // SAFETY: verified instruction-by-instruction against `+0x12ec230`.
    unsafe {
        for p in 0..5usize {
            let req = guards.add(p).read();
            if (!plane_mask & req) == 0 {
                let base_word = elem.add(p * 0x180 + word_off);
                let w0 = base_word as *mut u64;
                let w1 = base_word.add(0x40) as *mut u64;
                let w2 = base_word.add(0x80) as *mut u64;
                let w3 = base_word.add(0xc0) as *mut u64;
                let w4 = base_word.add(0x100) as *mut u64;
                let w5 = base_word.add(0x140) as *mut u64;

                w0.write(w0.read() | set_mask);
                w1.write((w1.read() & clr_mask) | mask_a);
                w2.write(w2.read() | set_mask);
                w3.write((w3.read() & clr_mask) | mask_b);
                w4.write(w4.read() & clr_mask);
                w5.write(w5.read() & clr_mask);
            }
        }
    }
}

/// Replacement for `RAGE_SetTlsBitsetPlaneFlags` (`+0x12ec180`, 3,423 xrefs).
pub extern "win64" fn recomp_set_tls_bitset_plane_flags(bit_idx: i16, flag_a: u8, flag_b: u8) {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x12ec180` + `+0x12ec1f0` + `+0x12ec210` + `+0x4f2e340` + `+0x12ec230`.
    unsafe {
        let ctx = tls_bitset_ctx();
        let frame = top_bitset_frame(ctx);
        let elem = frame_bitset_element(frame);
        let plane_mask = (elem.add(0xf20) as *const u64).read();
        let guards = (base + PLANE_GUARD_MASKS_RVA) as *const u64;
        update_five_plane_bitset_mask(elem, bit_idx, flag_a, flag_b, plane_mask, guards);
    }
}

type PushBitsetFrameFn = unsafe extern "win64" fn(*mut u8, *const [u8; 32], u32) -> *mut u8;
type EngineAllocFn = unsafe extern "win64" fn(u32, u32) -> *mut usize;
type EngineFreeFn = unsafe extern "win64" fn(*mut usize);

/// Replacement for `RAGE_PushAndCopyFivePlaneBitset` (`+0x1c86590`, 2,075 xrefs).
pub extern "win64" fn recomp_push_and_copy_five_plane_bitset(
    desc: *const [u8; 32],
    arg2: u32,
    extra_item: usize,
) -> *mut u8 {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified instruction-by-instruction against `+0x1c86590`.
    unsafe {
        let ctx = tls_bitset_ctx();
        let local_desc = desc.read();
        let push_frame: PushBitsetFrameFn = std::mem::transmute(base + PUSH_BITSET_FRAME_RVA);
        let new_frame = push_frame(ctx, &local_desc, arg2);

        if extra_item != 0 {
            let top = top_bitset_frame(ctx);
            let elem = frame_bitset_element(top);
            let len_ptr = elem.add(0xf08) as *mut u16;
            let cap_ptr = elem.add(0xf0a) as *mut u16;
            let buf_ptr = elem.add(0xf00) as *mut *mut usize;
            let mut len = len_ptr.read();
            let cap = cap_ptr.read();
            let mut buf = buf_ptr.read();
            if len == cap {
                let alloc_fn: EngineAllocFn = std::mem::transmute(base + ENGINE_ALLOC_RVA);
                let new_buf = alloc_fn(8, u32::from(len) * 8 + 0x20);
                if len != 0 {
                    std::ptr::copy_nonoverlapping(buf, new_buf, usize::from(len));
                }
                if !buf.is_null() {
                    let free_fn: EngineFreeFn = std::mem::transmute(base + ENGINE_FREE_RVA);
                    free_fn(buf);
                }
                cap_ptr.write(len.wrapping_add(4));
                buf_ptr.write(new_buf);
                buf = new_buf;
                len = len_ptr.read();
            }
            len_ptr.write(len.wrapping_add(1));
            buf.add(usize::from(len)).write(extra_item);
            top.add(0xf6).write(1);
        }

        (new_frame.add(0xd8) as *mut u32).write((ctx.add(0x120) as *const u32).read());
        let dst = frame_bitset_element(new_frame);
        let src = ctx.add(0x128);
        for p in 0..5usize {
            std::ptr::copy_nonoverlapping(src, dst.add(p * 0x180), 0x180);
        }
        (ctx.add(0x478) as *mut u16).write(0);
        new_frame
    }
}

/// Replacement for `RAGE_ClearFivePlaneBitsetArray` (`+0x1c864b0`, 1,299 xrefs).
pub extern "win64" fn recomp_clear_five_plane_bitset_array() {
    // SAFETY: verified against `+0x1c864b0` (5 contiguous 0x180-byte planes = 0x780 bytes).
    unsafe {
        let ctx = tls_bitset_ctx();
        let frame = top_bitset_frame(ctx);
        let elem = frame_bitset_element(frame);
        std::ptr::write_bytes(elem, 0, 0x780);
    }
}

/// Replacement for `RAGE_SetTlsSecondaryBitsetFlags` (`+0x12ec470`, 865 xrefs).
pub extern "win64" fn recomp_set_tls_secondary_bitset_flags(bit_idx: u16) {
    // SAFETY: verified instruction-by-instruction against `+0x12ec470` + `+0x12ec490`.
    unsafe {
        let ctx = tls_bitset_ctx();
        let bit = u32::from(bit_idx);
        let word_off = ((bit >> 6) as usize) * 8;
        let set_mask = 1u64 << (bit & 63);
        let clr_mask = !set_mask;

        let p0 = ctx.add(0x2b8 + word_off) as *mut u64;
        let p1 = ctx.add(0x2f8 + word_off) as *mut u64;
        let p2 = ctx.add(0x338 + word_off) as *mut u64;
        let p3 = ctx.add(0x378 + word_off) as *mut u64;
        let p4 = ctx.add(0x3b8 + word_off) as *mut u64;
        let p5 = ctx.add(0x3f8 + word_off) as *mut u64;

        p0.write(p0.read() | set_mask);
        p1.write(p1.read() & clr_mask);
        p2.write(p2.read() | set_mask);
        p3.write(p3.read() | set_mask);
        p4.write(p4.read() & clr_mask);
        p5.write(p5.read() & clr_mask);
    }
}

// ---------------------------------------------------------------------------
// 2. Bounded C-string copy (`+0x4dac8f0`).

/// Replacement for `RAGE_CopyCStringBounded` (`+0x4dac8f0`, 506 xrefs):
/// hoists `*src_ptr` dereference and null check outside the byte copy loop.
pub extern "win64" fn recomp_copy_cstring_bounded(
    dst: *mut u8,
    src_ptr: *const *const u8,
    cap: usize,
) -> *mut u8 {
    let max_copy = cap.wrapping_sub(1);
    // SAFETY: verified instruction-by-instruction against `+0x4dac8f0`.
    unsafe {
        if max_copy == 0 {
            dst.write(0);
            return dst;
        }
        let src = src_ptr.read();
        if src.is_null() {
            dst.write(0);
            return dst;
        }
        let mut i = 0usize;
        while i < max_copy {
            let b = src.add(i).read();
            if b == 0 {
                break;
            }
            dst.add(i).write(b);
            i += 1;
        }
        dst.add(i).write(0);
        dst
    }
}

// ---------------------------------------------------------------------------
// 3. Ped task tree lookup & DFS (`+0x4f3ea40`, `+0x4f3eaa0`).

/// Replacement for `AI_SearchTaskTreeDfsByType` (`+0x4f3eaa0`): fast zero-stack
/// linear chain traversal for single-child chains (~95% of task trees) with
/// uninitialized LIFO stack fallback for multi-child branches.
pub extern "win64" fn recomp_ai_search_task_tree_dfs(task_type: i32, root: *mut u8) -> *mut u8 {
    let mut stack = [std::mem::MaybeUninit::<*mut u8>::uninit(); 64];
    let mut sp = 0usize;
    let mut cur = root;
    // SAFETY: verified instruction-by-instruction against `+0x4f3eaa0`.
    unsafe {
        loop {
            let raw = (cur.add(0xd0) as *const i32).read();
            let node_type = raw.wrapping_shl(21) >> 21;
            if node_type == task_type {
                return cur;
            }
            let count = (cur.add(0x68) as *const i32).read();
            if count > 0 {
                let children = cur.add(0x20) as *const *mut u8;
                // Push children in reverse order `[count - 1 ..= 0]` so `children[0]`
                // is visited first (matching original pre-order DFS), keeping the
                // next child in `cur` directly to avoid stack spills on linear chains.
                let mut next_cur: *mut u8 = std::ptr::null_mut();
                let mut i = (count as usize) - 1;
                loop {
                    let child = children.add(i).read();
                    if !child.is_null() {
                        if !next_cur.is_null() {
                            stack[sp].write(next_cur);
                            sp += 1;
                        }
                        next_cur = child;
                    }
                    if i == 0 {
                        break;
                    }
                    i -= 1;
                }
                if !next_cur.is_null() {
                    cur = next_cur;
                    continue;
                }
            }
            if sp == 0 {
                return std::ptr::null_mut();
            }
            sp -= 1;
            cur = stack[sp].assume_init();
        }
    }
}

/// Replacement for `PED_FindActiveTaskInTree` (`+0x4f3ea40`, 1,633 xrefs).
pub extern "win64" fn recomp_ped_find_active_task_in_tree(
    tree: *const u8,
    task_type: i32,
) -> *mut u8 {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified instruction-by-instruction against `+0x4f3ea40` + `+0x4f3ea60`.
    unsafe {
        let slot_idx = (tree.add(0x10) as *const i32).read();
        if slot_idx == -1 {
            return std::ptr::null_mut();
        }
        let bank = ((base + ACTIVE_TASK_BANK_RVA) as *const u32).read() as usize;
        let bitset = (base + ACTIVE_TASK_BITSET_RVA + (bank << 7)) as *const u64;
        let t = task_type as u32;
        let word = bitset.add((t >> 6) as usize).read();
        if (word & (1u64 << (t & 63))) == 0 {
            return std::ptr::null_mut();
        }
        let root = (tree.add(0x20) as *const *mut u8).add(slot_idx as u32 as usize).read();
        if root.is_null() {
            return std::ptr::null_mut();
        }
        recomp_ai_search_task_tree_dfs(task_type, root)
    }
}

// ---------------------------------------------------------------------------
// 4. Animation clip active-state checks (`+0x4f97ea0`, `+0x4f97ff0`).

type AnimClipBoolMethodFn = unsafe extern "win64" fn(*const u8) -> u8;
type AnimClipFloatMethodFn = unsafe extern "win64" fn(*const u8) -> f32;
type AnimClipIdCheckFn = unsafe extern "win64" fn(u32) -> u8;

#[inline(always)]
unsafe fn anim_check_clip_state_active_base_inner(this: *const u8, base: usize) -> u8 {
    // SAFETY: verified instruction-by-instruction against `+0x4f97ff0`.
    unsafe {
        if (this.add(0x1c).read() & 0x1f) != 0 {
            return 1;
        }
        if (this.add(0x28).read() & 0x10) == 0 {
            let vt = (this as *const *const usize).read();
            let f_c0: AnimClipBoolMethodFn = std::mem::transmute(vt.add(0xc0 / 8).read());
            if f_c0(this) != 0 {
                return 0;
            }
            let vt2 = (this as *const *const usize).read();
            let f_c8: AnimClipBoolMethodFn = std::mem::transmute(vt2.add(0xc8 / 8).read());
            if f_c8(this) != 0 {
                return 0;
            }
        }
        let id_check: AnimClipIdCheckFn = std::mem::transmute(base + ANIM_CLIP_ID_CHECK_RVA);
        if id_check((this.add(0x30) as *const u32).read()) != 0 {
            return 0;
        }
        if (this.add(0x20).read() & 1) != 0 {
            return u8::from((this.add(0x1c).read() & 0x1f) != 0);
        }

        let vt = (this as *const *const usize).read();
        let v28 = vt.add(0x28 / 8).read();
        let end_time = if v28 == base + ANIM_DEFAULT_END_TIME_FN_RVA {
            let v20 = vt.add(0x20 / 8).read();
            let raw_end = if v20 == base + ANIM_GET_FIELD_FC_FN_RVA {
                (this.add(0xfc) as *const f32).read()
            } else if v20 == base + ANIM_GET_ZERO_FN_RVA {
                0.0f32
            } else if v20 == base + ANIM_GET_ONE_FN_RVA {
                1.0f32
            } else {
                let f20: AnimClipFloatMethodFn = std::mem::transmute(v20);
                f20(this)
            };
            raw_end + (this.add(0x2c) as *const f32).read()
        } else {
            let f28: AnimClipFloatMethodFn = std::mem::transmute(v28);
            f28(this)
        };

        let cur_time = (this.add(0x14) as *const f32).read();
        if cur_time > end_time {
            return 1;
        }
        let rate = (this.add(0x18) as *const f32).read();
        if rate >= 0.0 && cur_time >= end_time {
            return 1;
        }
        u8::from((this.add(0x1c).read() & 0x1f) != 0)
    }
}

/// Replacement for `ANIM_CheckClipStateActiveDispatch` (`+0x4f97ea0`, 860 xrefs).
pub extern "win64" fn recomp_anim_check_clip_active_dispatch(this: *const u8) -> u8 {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x4f97ea0`.
    unsafe {
        let vt = (this as *const *const usize).read();
        let v40 = vt.add(0x40 / 8).read();
        if v40 != base + ANIM_CHECK_CLIP_ACTIVE_BASE_RVA {
            let override_fn: AnimClipBoolMethodFn = std::mem::transmute(v40);
            return override_fn(this);
        }
        anim_check_clip_state_active_base_inner(this, base)
    }
}

/// Replacement for `ANIM_CheckClipStateActiveBase` (`+0x4f97ff0`, 638 xrefs).
pub extern "win64" fn recomp_anim_check_clip_active_base(this: *const u8) -> u8 {
    let base = IMAGE_BASE.load(Relaxed);
    // SAFETY: verified against `+0x4f97ff0`.
    unsafe { anim_check_clip_state_active_base_inner(this, base) }
}

// ---------------------------------------------------------------------------
// 5. Weak-ref intrusive pool list unlink & insert (`+0x50cb0e0`, `+0x50caf90`).

type PoolPageHookFn = unsafe extern "win64" fn(*mut u8, *mut u8);

#[inline(always)]
unsafe fn pool_slot_if_used(storage: *mut u8, stride: u32, bitmap: *const u8, idx: u16) -> *mut u8 {
    let i = usize::from(idx);
    // SAFETY: caller holds weak-ref pool critical section.
    unsafe {
        if (bitmap.add(i >> 3).read() & (1u8 << (i & 7))) != 0 {
            storage.add(i * (stride as usize))
        } else {
            std::ptr::null_mut()
        }
    }
}

/// Replacement for `RAGE_UnlinkPoolListNode` (`+0x50cb0e0`, 3,633 xrefs):
/// eliminates 64-bit hardware `DIV`, calls Rust CS lock/unlock directly, and
/// adds `spin_loop()` on the ABA freelist CAS.
pub extern "win64" fn recomp_unlink_pool_list_node(obj: *mut u8, target: usize) {
    let base = IMAGE_BASE.load(Relaxed);
    let cs = (base + WEAK_REF_CS_RVA) as *mut u8;
    // SAFETY: verified instruction-by-instruction against `+0x50cb0e0`.
    unsafe {
        super::sync::recomp_critical_section_lock(cs);
        let mut idx = (obj.add(0x8) as *const u16).read();
        if idx != 0xffff {
            let pool = ((base + WEAK_REF_POOL_PTR_RVA) as *const *mut u8).read();
            let storage = (pool as *const *mut u8).read();
            let stride = (pool.add(0x8) as *const u32).read();
            let bitmap = (pool.add(0x28) as *const *mut u8).read();
            loop {
                if idx == 0xffff {
                    break;
                }
                let node = pool_slot_if_used(storage, stride, bitmap, idx);
                let val = (node as *const usize).read();
                if val == target {
                    let prev = (node.add(0x8) as *const u16).read();
                    let next = (node.add(0xa) as *const u16).read();
                    if prev == 0xffff {
                        (obj.add(0x8) as *mut u16).write(next);
                    } else {
                        let prev_node = pool_slot_if_used(storage, stride, bitmap, prev);
                        (prev_node.add(0xa) as *mut u16).write(next);
                    }
                    if next != 0xffff {
                        let next_node = pool_slot_if_used(storage, stride, bitmap, next);
                        (next_node.add(0x8) as *mut u16).write(prev);
                    }

                    // Clear used bit and return `idx` directly (eliminates 64-bit `DIV`).
                    let slot = u32::from(idx);
                    let byte_atom = &*(bitmap.add((slot >> 3) as usize) as *const AtomicU8);
                    byte_atom.fetch_and(!(1u8 << (slot & 7)), AcqRel);
                    let active_atom = &*(pool.add(0x10) as *const AtomicU32);
                    active_atom.fetch_sub(1, AcqRel);

                    let free_atom = &*(pool.add(0x20) as *const AtomicU64);
                    let mut old = free_atom.load(Relaxed);
                    loop {
                        (node as *mut u32).write(old as u32);
                        let next_aba = (old & 0xffff_ffff_0000_0000)
                            .wrapping_add(0x0000_0001_0000_0000)
                            | u64::from(slot);
                        match free_atom.compare_exchange_weak(old, next_aba, AcqRel, Relaxed) {
                            Ok(_) => break,
                            Err(actual) => {
                                old = actual;
                                core::hint::spin_loop();
                            }
                        }
                    }

                    if (pool.add(0x18) as *const usize).read() != 0 {
                        let unpin: PoolPageHookFn = std::mem::transmute(base + POOL_UNPIN_PAGES_RVA);
                        unpin(pool, node);
                    }
                    break;
                }
                idx = (node.add(0xa) as *const u16).read();
            }
        }
        super::sync::recomp_critical_section_unlock(cs);
    }
}

/// Replacement for `RAGE_AddWeakRefNodeToObject` (`+0x50caf90`, 838 xrefs):
/// eliminates 64-bit hardware `DIV`, calls Rust CS lock/unlock directly, and
/// adds `spin_loop()` on the ABA freelist CAS.
pub extern "win64" fn recomp_add_weak_ref_node_to_object(obj: *mut u8, target: usize) -> u32 {
    let base = IMAGE_BASE.load(Relaxed);
    let cs = (base + WEAK_REF_CS_RVA) as *mut u8;
    // SAFETY: verified instruction-by-instruction against `+0x50caf90`.
    unsafe {
        super::sync::recomp_critical_section_lock(cs);
        let pool = ((base + WEAK_REF_POOL_PTR_RVA) as *const *mut u8).read();
        let free_atom = &*(pool.add(0x20) as *const AtomicU64);
        let mut old = free_atom.load(Relaxed);
        let slot: u32 = loop {
            let head = old as u32;
            if head == 0xffff_fffe {
                #[cfg(target_arch = "x86_64")]
                std::arch::asm!("int3", options(nostack, nomem));
                return 0;
            }
            let storage = (pool as *const *mut u8).read();
            let stride = (pool.add(0x8) as *const u32).read();
            let next_head = (storage.add((head as usize) * (stride as usize)) as *const u32).read();
            let next_aba = (old & 0xffff_ffff_0000_0000) | u64::from(next_head);
            match free_atom.compare_exchange_weak(old, next_aba, AcqRel, Relaxed) {
                Ok(_) => break head,
                Err(actual) => {
                    old = actual;
                    core::hint::spin_loop();
                }
            }
        };

        let active_atom = &*(pool.add(0x10) as *const AtomicU32);
        active_atom.fetch_add(1, AcqRel);
        let bitmap = (pool.add(0x28) as *const *mut u8).read();
        let byte_atom = &*(bitmap.add((slot >> 3) as usize) as *const AtomicU8);
        byte_atom.fetch_or(1u8 << (slot & 7), AcqRel);

        let storage = (pool as *const *mut u8).read();
        if storage.is_null() {
            #[cfg(target_arch = "x86_64")]
            std::arch::asm!("int3", options(nostack, nomem));
            return 0;
        }
        let stride = (pool.add(0x8) as *const u32).read();
        let node = storage.add((slot as usize) * (stride as usize));
        if (pool.add(0x18) as *const usize).read() != 0 {
            let pin: PoolPageHookFn = std::mem::transmute(base + POOL_PIN_PAGES_RVA);
            pin(pool, node);
        }

        let old_head = (obj.add(0x8) as *const u16).read();
        // Inline `FUN_1450cb0c0(node, target, old_head)`.
        (node as *mut usize).write(target);
        (node.add(0x8) as *mut u16).write(0xffff);
        (node.add(0xa) as *mut u16).write(old_head);

        if old_head != 0xffff {
            let head_node = pool_slot_if_used(storage, stride, bitmap, old_head);
            (head_node.add(0x8) as *mut u16).write(slot as u16);
        }
        (obj.add(0x8) as *mut u16).write(slot as u16);

        super::sync::recomp_critical_section_unlock(cs);
        slot
    }
}

// ---------------------------------------------------------------------------
// 5. O(N) skeleton subtree marking (`+0x4ec8fa0`, `+0x4dacb30`).

#[cfg(test)]
#[inline(always)]
unsafe fn skel_part_index(skel: *const u8, bone: i32) -> i32 {
    // SAFETY: verified against `sub_144EC90D0` (`+0x4ec90d0`).
    unsafe {
        let n_parts = (skel.add(0x14) as *const i32).read();
        let mut sum = 0i32;
        for idx in 0..n_parts {
            let part = (skel.add(0x18 + 8 * (idx as usize)) as *const *const u8).read();
            let cnt = i32::from((part.add(0x6c) as *const u16).read());
            sum += cnt;
            if sum > bone {
                return idx;
            }
        }
        -1
    }
}

#[cfg(test)]
#[inline(always)]
unsafe fn bone_parent(skel: *const u8, idx: i32) -> i32 {
    // SAFETY: verified against `sub_144DA5A50` (`+0x4da5a50`).
    unsafe {
        let base_count = (skel.add(0x1d0) as *const i32).read();
        let (table, base_idx) = if idx < base_count {
            let part0 = (skel.add(0x18) as *const *const u8).read();
            ((part0.add(0x40) as *const *const i16).read(), 0)
        } else {
            ((skel.add(0x198) as *const *const i16).read(), base_count)
        };
        i32::from(table.offset((idx - base_idx) as isize).read())
    }
}

#[inline(always)]
unsafe fn parent_fast(idx: i32, base_count: i32, table0: *const i16, table1: *const i16) -> i32 {
    // SAFETY: caller ensures `idx` is a valid bone index and `table0`/`table1` are hoisted from `skel`.
    unsafe {
        if idx < base_count {
            i32::from(table0.offset(idx as isize).read())
        } else {
            i32::from(table1.offset((idx - base_count) as isize).read())
        }
    }
}

#[inline(always)]
unsafe fn compute_loop_limit(
    skel: *const u8,
    part0: *const u8,
    bone_count: i32,
    a2: i32,
    check_part: bool,
) -> i32 {
    if !check_part {
        return bone_count;
    }
    // SAFETY: `skel + 0x14` is `n_parts`; `part0 + 0x6c` is `part0_bones` when `n_parts > 0`.
    unsafe {
        let n_parts = (skel.add(0x14) as *const i32).read();
        if n_parts > 0 {
            let part0_bones = i32::from((part0.add(0x6c) as *const u16).read());
            if part0_bones > a2 {
                return bone_count.min(part0_bones);
            }
        }
    }
    bone_count
}

#[inline(always)]
unsafe fn leaf_bases(root: *mut u8, skel: *const u8, bone_count: i32) -> (*mut u8, *mut u32) {
    // SAFETY: verified instruction-by-instruction against `sub_144EC9110` /
    // `sub_144DACC50` / `sub_144DACD30`.
    unsafe {
        let flags_base = (root.add(0x1c8) as *const *mut u8).read();
        let row_idx = (skel.add(0x1d8) as *const i32).read() as isize;
        let bit_buf = (skel as *const *mut u8).read();
        let words_base = bit_buf
            .offset(96 * row_idx + 4 * (bone_count as isize) + 0x30)
            as *mut u32;
        (flags_base, words_base)
    }
}

#[inline(always)]
unsafe fn mark_bone_leaf_inline<const SET_MODE: bool>(
    flags_base: *mut u8,
    words_base: *mut u32,
    bone_idx: u32,
    mask: u8,
) {
    // SAFETY: verified instruction-by-instruction against `sub_144EC9110` (`SET_MODE=true`),
    // `sub_144DACC50` (`SET_MODE=false`), `sub_144DACD30`, `sub_144DACD10`,
    // `sub_144F43DD0`, and `sub_140007D30`.
    unsafe {
        let word_ptr = words_base.add((bone_idx >> 5) as usize);
        let bit_mask: u32 = 1u32 << (bone_idx & 31);
        let v7_bool = (*word_ptr & bit_mask) != 0;
        let flag_ptr = flags_base.add((bone_idx as usize) * 6 + 5);
        let orig_flag = *flag_ptr;
        let mut flag = orig_flag;
        if (flag != 0) != v7_bool {
            flag = (flag & 0xfe) | u8::from(v7_bool);
        }
        if SET_MODE {
            flag |= mask;
            if !v7_bool {
                *word_ptr |= bit_mask;
            }
        } else {
            flag &= !mask;
            if flag == 0 && v7_bool {
                *word_ptr &= !bit_mask;
            }
        }
        if flag != orig_flag {
            *flag_ptr = flag;
        }
    }
}

struct SubtreeContext {
    bone_count: i32,
    base_count: i32,
    table0: *const i16,
    table1: *const i16,
    marked: *mut u64,
    not_desc: *mut u64,
    bitset_limit: usize,
}

#[inline(always)]
unsafe fn check_descendant_bitset(sc: &SubtreeContext, bone: i32, p: i32, a2: i32) -> bool {
    #[inline(always)]
    unsafe fn bit_get(bits: *const u64, idx: usize) -> bool {
        // SAFETY: caller guarantees `idx < bitset_limit`.
        unsafe { ((*bits.add(idx >> 6)) >> (idx & 63)) & 1 != 0 }
    }
    #[inline(always)]
    unsafe fn bit_set(bits: *mut u64, idx: usize) {
        // SAFETY: caller guarantees `idx < bitset_limit`.
        unsafe {
            *bits.add(idx >> 6) |= 1u64 << (idx & 63);
        }
    }

    // SAFETY: caller guarantees `0 <= bone < bitset_limit`, `a2 >= 0`, and valid parent tables.
    unsafe {
        if p == -1 {
            bit_set(sc.not_desc, bone as usize);
            return false;
        }
        if p == a2 {
            bit_set(sc.marked, bone as usize);
            return true;
        }
        if p >= 0 && (p as usize) < sc.bitset_limit {
            let pi = p as usize;
            if bit_get(sc.marked, pi) {
                bit_set(sc.marked, bone as usize);
                return true;
            }
            if bit_get(sc.not_desc, pi) {
                bit_set(sc.not_desc, bone as usize);
                return false;
            }
            let mut trail = [std::mem::MaybeUninit::<u16>::uninit(); 64];
            trail[0].write(bone as u16);
            let mut trail_len = 1usize;
            let mut cur = p;
            let mut steps = 0i32;
            let max_steps = sc.bone_count.max(1);
            let outcome = loop {
                if cur == -1 {
                    break false;
                }
                if cur == a2 {
                    break true;
                }
                if cur >= 0 && (cur as usize) < sc.bitset_limit {
                    let ci = cur as usize;
                    if bit_get(sc.marked, ci) {
                        break true;
                    }
                    if bit_get(sc.not_desc, ci) {
                        break false;
                    }
                    if trail_len < trail.len() {
                        trail[trail_len].write(cur as u16);
                        trail_len += 1;
                    }
                }
                steps += 1;
                if steps >= max_steps {
                    break false;
                }
                cur = parent_fast(cur, sc.base_count, sc.table0, sc.table1);
            };
            let dst = if outcome { sc.marked } else { sc.not_desc };
            for slot in &trail[..trail_len] {
                // SAFETY: `0..trail_len` elements were initialized above.
                bit_set(dst, usize::from(slot.assume_init()));
            }
            return outcome;
        }
        let mut cur = p;
        let mut steps = 0i32;
        let max_steps = sc.bone_count.max(1);
        let outcome = loop {
            if cur == -1 {
                break false;
            }
            if cur == a2 {
                break true;
            }
            if cur >= 0 && (cur as usize) < sc.bitset_limit {
                let ci = cur as usize;
                if bit_get(sc.marked, ci) {
                    break true;
                }
                if bit_get(sc.not_desc, ci) {
                    break false;
                }
            }
            steps += 1;
            if steps >= max_steps {
                break false;
            }
            cur = parent_fast(cur, sc.base_count, sc.table0, sc.table1);
        };
        let dst = if outcome { sc.marked } else { sc.not_desc };
        bit_set(dst, bone as usize);
        outcome
    }
}

#[inline(always)]
unsafe fn mark_bone_subtree_scan<C>(
    ctx: &mut C,
    sc: &SubtreeContext,
    mut bone: i32,
    a2: i32,
    arg3: u32,
    limit: i32,
    mut on_bone: impl FnMut(&mut C, u32, u32),
) {
    let fast_limit = limit.min(sc.bitset_limit as i32);
    // SAFETY: caller ensures `marked`/`not_desc` cover `bitset_limit` bits and parent tables are valid.
    unsafe {
        if a2 >= 0 {
            if (a2 as usize) < sc.bitset_limit {
                *sc.marked.add((a2 as usize) >> 6) |= 1u64 << ((a2 as usize) & 63);
            }
            if bone >= 0 {
                let split_end = sc.base_count.max(0).min(fast_limit);
                while bone < split_end {
                    let p = i32::from(sc.table0.offset(bone as isize).read());
                    if check_descendant_bitset(sc, bone, p, a2) {
                        on_bone(ctx, bone as u32, arg3);
                    }
                    bone = bone.wrapping_add(1);
                }
                while bone < fast_limit {
                    let p = i32::from(sc.table1.offset((bone - sc.base_count) as isize).read());
                    if check_descendant_bitset(sc, bone, p, a2) {
                        on_bone(ctx, bone as u32, arg3);
                    }
                    bone = bone.wrapping_add(1);
                }
            }
        }
        while bone < limit {
            let is_desc = if bone >= 0 && (bone as usize) < sc.bitset_limit && a2 >= 0 {
                let p = parent_fast(bone, sc.base_count, sc.table0, sc.table1);
                check_descendant_bitset(sc, bone, p, a2)
            } else {
                let mut cur = parent_fast(bone, sc.base_count, sc.table0, sc.table1);
                let mut steps = 0i32;
                let max_steps = sc.bone_count.max(1);
                loop {
                    if cur == -1 {
                        break false;
                    }
                    if cur == a2 {
                        break true;
                    }
                    steps += 1;
                    if steps >= max_steps {
                        break false;
                    }
                    cur = parent_fast(cur, sc.base_count, sc.table0, sc.table1);
                }
            };
            if is_desc {
                on_bone(ctx, bone as u32, arg3);
            }
            bone = bone.wrapping_add(1);
        }
    }
}

#[inline(always)]
unsafe fn mark_bone_subtree_with<C>(
    a1: *mut u8,
    a2: i32,
    a3: u32,
    make_ctx: impl FnOnce(*mut u8, *const u8, i32) -> C,
    mut on_bone: impl FnMut(&mut C, u32, u32),
) {
    use std::mem::MaybeUninit;
    const SMALL_MAX: usize = 256;
    const BITSET_MAX: usize = 2048;

    // SAFETY: verified instruction-by-instruction against `+0x4ec8fa0` and `+0x4dacb30`.
    unsafe {
        let mut root = a1;
        loop {
            let next = (root.add(0x4a0) as *const *mut u8).read();
            if next.is_null() {
                break;
            }
            root = next;
        }
        let holder = (root.add(0x100) as *const *const u8).read();
        let skel = (holder.add(0x1a0) as *const *const u8).read();
        let bone_count = (skel.add(0x1d4) as *const i32).read();
        if bone_count <= a2 {
            return;
        }
        let mut ctx = make_ctx(root, skel, bone_count);
        on_bone(&mut ctx, a2 as u32, a3);
        let check_part = (a3 as u8) == 2;
        let arg3 = if check_part { 2 } else { a3 };
        let bone = a2.wrapping_add(1);
        if bone >= bone_count {
            return;
        }
        let base_count = (skel.add(0x1d0) as *const i32).read();
        let part0 = (skel.add(0x18) as *const *const u8).read();
        let table0 = if base_count > 0 {
            (part0.add(0x40) as *const *const i16).read()
        } else {
            std::ptr::null()
        };
        let table1 = (skel.add(0x198) as *const *const i16).read();
        let limit = compute_loop_limit(skel, part0, bone_count, a2, check_part);
        if bone >= limit {
            return;
        }

        let bitset_limit = (bone_count.max(0) as usize).min(BITSET_MAX);
        if bitset_limit <= SMALL_MAX {
            let mut marked = [0u64; 4];
            let mut not_desc = [0u64; 4];
            let sc = SubtreeContext {
                bone_count,
                base_count,
                table0,
                table1,
                marked: marked.as_mut_ptr(),
                not_desc: not_desc.as_mut_ptr(),
                bitset_limit,
            };
            mark_bone_subtree_scan(&mut ctx, &sc, bone, a2, arg3, limit, on_bone);
        } else {
            let mut marked = [MaybeUninit::<u64>::uninit(); 32];
            let mut not_desc = [MaybeUninit::<u64>::uninit(); 32];
            let words = (bitset_limit + 63) >> 6;
            for w in 0..words {
                marked[w].write(0);
                not_desc[w].write(0);
            }
            let sc = SubtreeContext {
                bone_count,
                base_count,
                table0,
                table1,
                marked: marked.as_mut_ptr().cast::<u64>(),
                not_desc: not_desc.as_mut_ptr().cast::<u64>(),
                bitset_limit,
            };
            mark_bone_subtree_scan(&mut ctx, &sc, bone, a2, arg3, limit, on_bone);
        }
    }
}

#[inline(always)]
unsafe fn mark_bone_subtree_inline<const SET_MODE: bool>(a1: *mut u8, a2: i32, a3: u32) {
    // SAFETY: delegated to caller matching `ANIM_MarkBoneSubtree{A,B}` ABI.
    unsafe {
        mark_bone_subtree_with(
            a1,
            a2,
            a3,
            |root, skel, bone_count| leaf_bases(root, skel, bone_count),
            |&mut (flags_base, words_base), bone_idx, val| {
                mark_bone_leaf_inline::<SET_MODE>(flags_base, words_base, bone_idx, val as u8);
            },
        );
    }
}

/// Replacement for `ANIM_MarkBoneSubtreeA` (`+0x4ec8fa0`): memoizes ancestor
/// queries in O(N) stack bitsets and inlines `ANIM_MarkBoneLeafA` directly.
pub extern "win64" fn recomp_anim_mark_bone_subtree_a(a1: *mut u8, a2: i32, a3: u32) {
    // SAFETY: verified instruction-by-instruction against `sub_144EC8FA0` + `sub_144EC9110`.
    unsafe { mark_bone_subtree_inline::<true>(a1, a2, a3) };
}

/// Replacement for `ANIM_MarkBoneSubtreeB` (`+0x4dacb30`): memoizes ancestor
/// queries in O(N) stack bitsets and inlines `ANIM_MarkBoneLeafB` directly.
pub extern "win64" fn recomp_anim_mark_bone_subtree_b(a1: *mut u8, a2: i32, a3: u32) {
    // SAFETY: verified instruction-by-instruction against `sub_144DACB30` + `sub_144DACC50`.
    unsafe { mark_bone_subtree_inline::<false>(a1, a2, a3) };
}

#[cfg(windows)]
pub(crate) unsafe fn apply(base: usize, size: usize, pool: &mut super::DetourPool) -> usize {
    IMAGE_BASE.store(base, Relaxed);

    let targets = [
        FunctionTarget {
            name: "RAGE_SetTlsBitsetPlaneFlags",
            offset: SET_TLS_BITSET_PLANE_FLAGS_RVA,
            prologue: SET_TLS_BITSET_PLANE_FLAGS_PROLOGUE,
            replacement: recomp_set_tls_bitset_plane_flags as *const () as usize,
        },
        FunctionTarget {
            name: "RAGE_PushAndCopyFivePlaneBitset",
            offset: PUSH_AND_COPY_FIVE_PLANE_BITSET_RVA,
            prologue: PUSH_AND_COPY_FIVE_PLANE_BITSET_PROLOGUE,
            replacement: recomp_push_and_copy_five_plane_bitset as *const () as usize,
        },
        FunctionTarget {
            name: "RAGE_ClearFivePlaneBitsetArray",
            offset: CLEAR_FIVE_PLANE_BITSET_ARRAY_RVA,
            prologue: CLEAR_FIVE_PLANE_BITSET_ARRAY_PROLOGUE,
            replacement: recomp_clear_five_plane_bitset_array as *const () as usize,
        },
        FunctionTarget {
            name: "RAGE_SetTlsSecondaryBitsetFlags",
            offset: SET_TLS_SECONDARY_BITSET_FLAGS_RVA,
            prologue: SET_TLS_SECONDARY_BITSET_FLAGS_PROLOGUE,
            replacement: recomp_set_tls_secondary_bitset_flags as *const () as usize,
        },
        FunctionTarget {
            name: "RAGE_CopyCStringBounded",
            offset: COPY_CSTRING_BOUNDED_RVA,
            prologue: COPY_CSTRING_BOUNDED_PROLOGUE,
            replacement: recomp_copy_cstring_bounded as *const () as usize,
        },
        FunctionTarget {
            name: "PED_FindActiveTaskInTree",
            offset: PED_FIND_ACTIVE_TASK_IN_TREE_RVA,
            prologue: PED_FIND_ACTIVE_TASK_IN_TREE_PROLOGUE,
            replacement: recomp_ped_find_active_task_in_tree as *const () as usize,
        },
        FunctionTarget {
            name: "AI_SearchTaskTreeDfsByType",
            offset: AI_SEARCH_TASK_TREE_DFS_RVA,
            prologue: AI_SEARCH_TASK_TREE_DFS_PROLOGUE,
            replacement: recomp_ai_search_task_tree_dfs as *const () as usize,
        },
        FunctionTarget {
            name: "ANIM_CheckClipStateActiveDispatch",
            offset: ANIM_CHECK_CLIP_ACTIVE_DISPATCH_RVA,
            prologue: ANIM_CHECK_CLIP_ACTIVE_DISPATCH_PROLOGUE,
            replacement: recomp_anim_check_clip_active_dispatch as *const () as usize,
        },
        FunctionTarget {
            name: "ANIM_CheckClipStateActiveBase",
            offset: ANIM_CHECK_CLIP_ACTIVE_BASE_RVA,
            prologue: ANIM_CHECK_CLIP_ACTIVE_BASE_PROLOGUE,
            replacement: recomp_anim_check_clip_active_base as *const () as usize,
        },
        FunctionTarget {
            name: "RAGE_UnlinkPoolListNode",
            offset: UNLINK_POOL_LIST_NODE_RVA,
            prologue: UNLINK_POOL_LIST_NODE_PROLOGUE,
            replacement: recomp_unlink_pool_list_node as *const () as usize,
        },
        FunctionTarget {
            name: "RAGE_AddWeakRefNodeToObject",
            offset: ADD_WEAK_REF_NODE_TO_OBJECT_RVA,
            prologue: ADD_WEAK_REF_NODE_TO_OBJECT_PROLOGUE,
            replacement: recomp_add_weak_ref_node_to_object as *const () as usize,
        },
        FunctionTarget {
            name: "ANIM_MarkBoneSubtreeA",
            offset: ANIM_MARK_BONE_SUBTREE_A_RVA,
            prologue: ANIM_MARK_BONE_SUBTREE_PROLOGUE,
            replacement: recomp_anim_mark_bone_subtree_a as *const () as usize,
        },
        FunctionTarget {
            name: "ANIM_MarkBoneSubtreeB",
            offset: ANIM_MARK_BONE_SUBTREE_B_RVA,
            prologue: ANIM_MARK_BONE_SUBTREE_PROLOGUE,
            replacement: recomp_anim_mark_bone_subtree_b as *const () as usize,
        },
    ];

    let mut replaced = 0usize;
    for t in &targets {
        let status = unsafe { super::install_detour(base, size, pool, t) };
        match status {
            RecompStatus::Done => {
                replaced += 1;
                tracing::info!(
                    func = t.name,
                    offset = format_args!("{:#x}", t.offset),
                    "surgical recomp [core_rt]: replaced"
                );
            }
            RecompStatus::Differs => {
                tracing::warn!(
                    func = t.name,
                    offset = format_args!("{:#x}", t.offset),
                    "surgical recomp [core_rt]: prologue differs, skipped"
                );
            }
            RecompStatus::Failed(why) => {
                tracing::warn!(
                    func = t.name,
                    offset = format_args!("{:#x}", t.offset),
                    why,
                    "surgical recomp [core_rt]: detour install failed"
                );
            }
        }
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_cstring_bounded_handles_null_truncation_and_exact_fit() {
        let mut dst = [0x55u8; 8];
        let src = b"abcdef\0";
        let ptr = src.as_ptr();
        let ret = recomp_copy_cstring_bounded(dst.as_mut_ptr(), &ptr, 5);
        assert_eq!(ret, dst.as_mut_ptr());
        assert_eq!(&dst[..5], b"abcd\0");
        assert_eq!(dst[5], 0x55);

        let null_ptr: *const u8 = std::ptr::null();
        recomp_copy_cstring_bounded(dst.as_mut_ptr(), &null_ptr, 5);
        assert_eq!(dst[0], 0);

        dst[0] = 0x77;
        recomp_copy_cstring_bounded(dst.as_mut_ptr(), &ptr, 1);
        assert_eq!(dst[0], 0);
    }

    #[test]
    fn task_tree_dfs_traverses_linear_and_branching_trees_in_preorder() {
        let mut root = vec![0u8; 0x100];
        let mut c0 = vec![0u8; 0x100];
        let mut c1 = vec![0u8; 0x100];
        let mut gc0 = vec![0u8; 0x100];
        unsafe {
            // 11-bit signed task type stored in low 11 bits of `[node + 0xd0]`.
            (root.as_mut_ptr().add(0xd0) as *mut i32).write(10);
            (c0.as_mut_ptr().add(0xd0) as *mut i32).write(20);
            (c1.as_mut_ptr().add(0xd0) as *mut i32).write(30);
            // Negative 11-bit type (-5 = 0x7fb) with high garbage bits set.
            (gc0.as_mut_ptr().add(0xd0) as *mut i32).write((0x55 << 11) | 0x7fb);

            (root.as_mut_ptr().add(0x68) as *mut i32).write(2);
            (root.as_mut_ptr().add(0x20) as *mut *mut u8).write(c0.as_mut_ptr());
            (root.as_mut_ptr().add(0x28) as *mut *mut u8).write(c1.as_mut_ptr());

            (c0.as_mut_ptr().add(0x68) as *mut i32).write(1);
            (c0.as_mut_ptr().add(0x20) as *mut *mut u8).write(gc0.as_mut_ptr());
        }

        assert_eq!(recomp_ai_search_task_tree_dfs(10, root.as_mut_ptr()), root.as_mut_ptr());
        assert_eq!(recomp_ai_search_task_tree_dfs(20, root.as_mut_ptr()), c0.as_mut_ptr());
        assert_eq!(recomp_ai_search_task_tree_dfs(-5, root.as_mut_ptr()), gc0.as_mut_ptr());
        assert_eq!(recomp_ai_search_task_tree_dfs(30, root.as_mut_ptr()), c1.as_mut_ptr());
        assert_eq!(recomp_ai_search_task_tree_dfs(99, root.as_mut_ptr()), std::ptr::null_mut());
    }

    #[test]
    fn five_plane_bitset_update_respects_plane_guards_and_flag_masks() {
        let mut elem = vec![0u8; 0x780];
        let guards = [0b001u64, 0b010, 0b100, 0b011, 0b101];
        unsafe {
            // Plane mask enables planes 0, 1, 3 (bits 0 and 1 set).
            update_five_plane_bitset_mask(elem.as_mut_ptr(), 67, 0, 1, 0b011, guards.as_ptr());
            let bit = 1u64 << 3;
            for p in 0..5usize {
                let w0 = (elem.as_ptr().add(p * 0x180 + 8) as *const u64).read();
                let w1 = (elem.as_ptr().add(p * 0x180 + 0x48) as *const u64).read();
                let w3 = (elem.as_ptr().add(p * 0x180 + 0xc8) as *const u64).read();
                if p == 0 || p == 1 || p == 3 {
                    assert_eq!(w0, bit);
                    assert_eq!(w1, bit); // flag_a = 0 -> sets bit
                    assert_eq!(w3, 0);   // flag_b = 1 -> clears bit
                } else {
                    assert_eq!(w0, 0);
                }
            }
        }
    }

    #[test]
    fn anim_mark_bone_subtree_matches_reference_ancestor_walk() {
        const LOG_PTR_OFF: usize = 0x4b0;

        extern "win64" fn record_mark(root: *mut u8, bone: u32, a3: u32) {
            // SAFETY: test-allocated `root` places a `Vec<(u32, u32)>` pointer at `LOG_PTR_OFF`.
            unsafe {
                let log = (root.add(LOG_PTR_OFF) as *const *mut Vec<(u32, u32)>).read();
                (*log).push((bone, a3));
            }
        }

        fn build_skel(
            base_parents: &[i16],
            ext_parents: &[i16],
            part_counts: &[u16],
        ) -> (Vec<u8>, Vec<Vec<u8>>, Vec<i16>, Vec<i16>) {
            let bp = base_parents.to_vec();
            let ep = ext_parents.to_vec();
            let mut parts: Vec<Vec<u8>> = part_counts
                .iter()
                .map(|&cnt| {
                    let mut p = vec![0u8; 0x80];
                    // SAFETY: within `p`.
                    unsafe { (p.as_mut_ptr().add(0x6c) as *mut u16).write(cnt) };
                    p
                })
                .collect();
            if parts.is_empty() {
                parts.push(vec![0u8; 0x80]);
            }
            // SAFETY: within `parts[0]`.
            unsafe { (parts[0].as_mut_ptr().add(0x40) as *mut *const i16).write(bp.as_ptr()) };

            let mut skel = vec![0u8; 0x200];
            let total_bones = (bp.len() + ep.len()) as i32;
            // SAFETY: offsets match `sub_144EC8FA0` / `sub_144DA5A50` layout.
            unsafe {
                (skel.as_mut_ptr().add(0x14) as *mut i32).write(part_counts.len() as i32);
                for (i, part) in parts.iter().enumerate() {
                    (skel.as_mut_ptr().add(0x18 + 8 * i) as *mut *const u8).write(part.as_ptr());
                }
                (skel.as_mut_ptr().add(0x198) as *mut *const i16).write(ep.as_ptr());
                (skel.as_mut_ptr().add(0x1d0) as *mut i32).write(bp.len() as i32);
                (skel.as_mut_ptr().add(0x1d4) as *mut i32).write(total_bones);
            }
            (skel, parts, bp, ep)
        }

        unsafe fn ref_walk(a1: *mut u8, a2: i32, a3: u32, log: &mut Vec<(u32, u32)>) {
            unsafe {
                let mut root = a1;
                while !(root.add(0x4a0) as *const *mut u8).read().is_null() {
                    root = (root.add(0x4a0) as *const *mut u8).read();
                }
                let holder = (root.add(0x100) as *const *const u8).read();
                let skel = (holder.add(0x1a0) as *const *const u8).read();
                let mut bone_count = (skel.add(0x1d4) as *const i32).read();
                if bone_count <= a2 {
                    return;
                }
                log.push((a2 as u32, a3));
                let part_a2 = skel_part_index(skel, a2);
                let mut bone = a2 + 1;
                while bone < bone_count {
                    if (a3 as u8) == 2 {
                        let p0 = (skel.add(0x18) as *const *const u8).read();
                        if i32::from((p0.add(0x6c) as *const u16).read()) > a2
                            && skel_part_index(skel, bone) != part_a2
                        {
                            break;
                        }
                    }
                    let mut cur = bone;
                    let is_desc = loop {
                        cur = bone_parent(skel, cur);
                        if cur == -1 {
                            break false;
                        }
                        if cur == a2 {
                            break true;
                        }
                    };
                    if is_desc {
                        log.push((bone as u32, if (a3 as u8) == 2 { 2 } else { a3 }));
                        bone_count = (skel.add(0x1d4) as *const i32).read();
                    }
                    bone += 1;
                }
            }
        }

        let check = |parents: &[i16], base_n: usize, parts: &[u16], root_bone: i32, a3: u32| {
            let (base_p, ext_p) = parents.split_at(base_n);
            let (skel, _parts, _bp, _ep) = build_skel(base_p, ext_p, parts);
            let mut holder = vec![0u8; 0x200];
            let mut root = vec![0u8; 0x500];
            let mut child = vec![0u8; 0x500];
            let mut got = Vec::new();
            let mut expected = Vec::new();
            // SAFETY: pointers remain valid for the duration of both calls.
            unsafe {
                (holder.as_mut_ptr().add(0x1a0) as *mut *const u8).write(skel.as_ptr());
                (root.as_mut_ptr().add(0x100) as *mut *const u8).write(holder.as_ptr());
                (child.as_mut_ptr().add(0x4a0) as *mut *mut u8).write(root.as_mut_ptr());
                (root.as_mut_ptr().add(LOG_PTR_OFF) as *mut *mut Vec<(u32, u32)>).write(&mut got);
                mark_bone_subtree_with(
                    child.as_mut_ptr(),
                    root_bone,
                    a3,
                    |r, _, _| r,
                    |&mut r, bone, arg3| record_mark(r, bone, arg3),
                );
                ref_walk(child.as_mut_ptr(), root_bone, a3, &mut expected);
            }
            assert_eq!(got, expected, "mismatch for root_bone={root_bone}, a3={a3}");
        };

        // Case 1: Topological multi-branch skeleton spanning base (0..6) and extended (6..10) across 2 parts.
        let topo = [-1i16, 0, 1, 1, 0, 4, 2, 6, 3, 5];
        for r in 0..topo.len() as i32 {
            check(&topo, 6, &[5, 5], r, 2);
            check(&topo, 6, &[5, 5], r, 1);
        }

        // Case 2: Non-topological parents (`parent[1] = 4`, `parent[4] = 2`) forcing ancestor trail memoization.
        let non_topo = [-1i16, 4, 0, 1, 2, 0, 3, 5];
        for r in 0..non_topo.len() as i32 {
            check(&non_topo, 6, &[8], r, 2);
            check(&non_topo, 6, &[8], r, 0x102); // low byte == 2 preserves exact arg3 behavior
        }

        // Case 3: Out-of-bounds root bone index triggers early return.
        check(&topo, 6, &[5, 5], topo.len() as i32, 2);

        // Case 4: Multi-part (3 parts) a3 == 2 covers both r < part0_bones and r >= part0_bones.
        for r in 0..topo.len() as i32 {
            check(&topo, 6, &[4, 3, 3], r, 2);
            check(&topo, 6, &[4, 3, 3], r, 1);
        }

        // Case 5: n_parts == 0 with a3 == 2 falls through to full bone_count.
        for r in 0..topo.len() as i32 {
            check(&topo, 6, &[], r, 2);
        }

        // Case 6: base_n == 0 (all extended bones) with a3 == 1 and a3 == 2.
        for r in 0..topo.len() as i32 {
            check(&topo, 0, &[4, 3, 3], r, 1);
            check(&topo, 0, &[4, 3, 3], r, 2);
        }

        // Case 7: Large skeletons covering <= 256 (`[u64; 4]` path) and > 256
        // (`[MaybeUninit<u64>; 32]` path), including out-of-order parents
        // (`parent[i] > i`) and split `base_count < bone_count`.
        for &(total, base_n) in &[(32usize, 16usize), (256, 128), (257, 130), (512, 256)] {
            let mut large = vec![-1i16; total];
            large[1] = (total - 3) as i16;
            large[total - 3] = 4;
            large[4] = 2;
            large[2] = 0;
            for idx in 5..total {
                if large[idx] == -1 {
                    large[idx] = if idx % 3 == 0 { 2 } else { (idx - 1) as i16 };
                }
            }
            let part0 = (total * 3 / 4) as u16;
            let part1 = (total as u16) - part0;
            for &root_bone in &[0i32, 2, 4, (base_n as i32) - 1, base_n as i32, (total as i32) - 4] {
                check(&large, base_n, &[part0, part1], root_bone, 1);
                check(&large, base_n, &[part0, part1], root_bone, 2);
            }
        }
    }

    #[test]
    fn anim_mark_bone_leaf_inline_matches_set_and_clear_semantics() {
        // Non-topological >32-bone tree spanning multiple u32 bitset words and parts.
        let mut parents = [-1i16; 40];
        parents[1] = 35;
        parents[35] = 2;
        parents[2] = 0;
        parents[33] = 2;
        parents[34] = 33;
        parents[39] = 34;

        let bp = parents[..20].to_vec();
        let ep = parents[20..].to_vec();
        let part_counts = [24u16, 16u16];
        let mut parts: Vec<Vec<u8>> = part_counts
            .iter()
            .map(|&cnt| {
                let mut p = vec![0u8; 0x80];
                // SAFETY: within `p`.
                unsafe { (p.as_mut_ptr().add(0x6c) as *mut u16).write(cnt) };
                p
            })
            .collect();
        // SAFETY: within `parts[0]`.
        unsafe { (parts[0].as_mut_ptr().add(0x40) as *mut *const i16).write(bp.as_ptr()) };

        let run_case = |set_mode: bool, init_flags: &[u8], init_words: &[u32; 2], root_bone: i32, a3: u32| {
            let mut bit_buf = vec![0u8; 0x400];
            let row_idx: isize = 2;
            let bone_count: isize = parents.len() as isize;
            let words_off = (96 * row_idx + 4 * bone_count + 0x30) as usize;
            let mut flags_got = init_flags.to_vec();
            let mut flags_ref = init_flags.to_vec();
            let mut words_ref = *init_words;

            // SAFETY: buffers match title struct layouts.
            unsafe {
                let wp = bit_buf.as_mut_ptr().add(words_off) as *mut u32;
                wp.write(init_words[0]);
                wp.add(1).write(init_words[1]);

                let mut skel = vec![0u8; 0x200];
                (skel.as_mut_ptr() as *mut *mut u8).write(bit_buf.as_mut_ptr());
                (skel.as_mut_ptr().add(0x14) as *mut i32).write(part_counts.len() as i32);
                for (i, part) in parts.iter().enumerate() {
                    (skel.as_mut_ptr().add(0x18 + 8 * i) as *mut *const u8).write(part.as_ptr());
                }
                (skel.as_mut_ptr().add(0x198) as *mut *const i16).write(ep.as_ptr());
                (skel.as_mut_ptr().add(0x1d0) as *mut i32).write(bp.len() as i32);
                (skel.as_mut_ptr().add(0x1d4) as *mut i32).write(bone_count as i32);
                (skel.as_mut_ptr().add(0x1d8) as *mut i32).write(row_idx as i32);

                let mut holder = vec![0u8; 0x200];
                (holder.as_mut_ptr().add(0x1a0) as *mut *const u8).write(skel.as_ptr());
                let mut root = vec![0u8; 0x500];
                (root.as_mut_ptr().add(0x100) as *mut *const u8).write(holder.as_ptr());
                (root.as_mut_ptr().add(0x1c8) as *mut *mut u8).write(flags_got.as_mut_ptr());
                let mut child = vec![0u8; 0x500];
                (child.as_mut_ptr().add(0x4a0) as *mut *mut u8).write(root.as_mut_ptr());

                if set_mode {
                    recomp_anim_mark_bone_subtree_a(child.as_mut_ptr(), root_bone, a3);
                } else {
                    recomp_anim_mark_bone_subtree_b(child.as_mut_ptr(), root_bone, a3);
                }

                // Reference exact IDA instruction semantics across subtree:
                let mut expected_bones = Vec::new();
                mark_bone_subtree_with(
                    child.as_mut_ptr(),
                    root_bone,
                    a3,
                    |r, _, _| r,
                    |_, bone, arg3| expected_bones.push((bone, arg3 as u8)),
                );
                for (bone, mask) in expected_bones {
                    let wi = (bone >> 5) as usize;
                    let bit = 1u32 << (bone & 31);
                    let v7 = (words_ref[wi] & bit) != 0;
                    let fi = (bone as usize) * 6 + 5;
                    let mut f = flags_ref[fi];
                    if (f != 0) != v7 {
                        f = (f & 0xfe) | u8::from(v7);
                        flags_ref[fi] = f;
                    }
                    if set_mode {
                        if (f & mask) == 0 {
                            f |= mask;
                            flags_ref[fi] = f;
                        }
                        if !v7 {
                            words_ref[wi] |= bit;
                        }
                    } else {
                        if (f & mask) != 0 {
                            f &= !mask;
                            flags_ref[fi] = f;
                        }
                        if f == 0 && v7 {
                            words_ref[wi] &= !bit;
                        }
                    }
                }
                let got_words = [wp.read(), wp.add(1).read()];
                assert_eq!(flags_got, flags_ref, "flags mismatch set={set_mode} root={root_bone} a3={a3}");
                assert_eq!(got_words, words_ref, "words mismatch set={set_mode} root={root_bone} a3={a3}");
            }
        };

        let mut init_flags = vec![0u8; parents.len() * 6];
        // Pre-seed mismatched bit-0 vs bitset states and non-target bits (0x10) to test sub_144DACD10 + bit0 preserve.
        init_flags[2 * 6 + 5] = 0x10; // non-zero in flags while word bit may be 0
        init_flags[33 * 6 + 5] = 0x05;
        init_flags[39 * 6 + 5] = 0x02;
        let init_words = [1u32 << 1, (1u32 << (33 - 32)) | (1u32 << (35 - 32))];

        run_case(true, &init_flags, &init_words, 2, 0x04);
        run_case(true, &init_flags, &init_words, 2, 0x02);
        run_case(false, &init_flags, &init_words, 2, 0x04);
        run_case(false, &init_flags, &init_words, 2, 0x02);
        // Clearing last bit triggers word clear; clearing non-last bit preserves word bit.
        init_flags[39 * 6 + 5] = 0x12;
        run_case(false, &init_flags, &[0, 1u32 << (39 - 32)], 39, 0x02);
        init_flags[39 * 6 + 5] = 0x02;
        run_case(false, &init_flags, &[0, 1u32 << (39 - 32)], 39, 0x02);
    }
}
