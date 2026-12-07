//! This fork's own number for what its translator makes.
//!
//! `TRANSLATOR_VERSION` in `lib.rs` is upstream's line and is kept as
//! upstream has it: a pick that changes it brings upstream's number, and the
//! line is never edited here, so it does not conflict. This fork's
//! translator at upstream's number is not upstream's translator at that
//! number (the records' copy, picks left out or taken ahead), so the key of
//! every cached translation (`victory-gpu`'s `shader_cache`) holds this
//! number too.
//!
//! **Bump it with any change of this fork that changes the translation of a
//! shader** (its DXIL or what the host binds for it), and with every pick
//! from upstream that does, whether or not the pick moves upstream's line.
//! Changes that do not (speed, diagnostics, tests, shaders that did not
//! translate before, a switch that is named in the key when set) leave it.
//! `victory shaders` translates again what an earlier build cached and says
//! how many came out different: if any did, the bump was due.
//!
//! 1: upstream's 11 to 20 in one round (the legacy multiply and its zero
//! addend, pure loads of records and of the directory, user-data rows loaded
//! once, the directory's shorter selection, wave32 lane numbers and masks in
//! host waves of 64) on this fork's records' copy; the early depth test
//! wherever the title asks (b97c80a); the fused multiply-add marked
//! `dx.precise`.
//! 2: `VICTORY_RECORD_PLACES=1` and `VICTORY_RECORD_RANGES=1` on by default
//! (set `=0` to disable), 16-byte record / 8-byte carried-places and directory
//! load alignment with preserved 32-byte alignment across `records_copied`, and
//! dominator-LCA (outside natural loops) placement for fixed-table descriptor
//! handles instead of unconditional entry-block hoisting.
//! 3: SALU SCC fixes (s_lshl{1..4}_add_u32 carry-out, s_min/max src0-won),
//! compute image_sample/image_sample_b quad-lane sampleGrad derivatives,
//! tbuffer_load_format halves exclusion, code_dword code_end clamp,
//! statically counted loop limit removal, BDD variable reordering, FIXED
//! write-free buffer load + SLOT_STRIDES CSE, and per-program by_hash rules
//! (PS_VoxelizeVisiblity, water volumetrics LDS init, VS_WaterResolveTiled).
//! 4: Stage 2 anti-flicker translator pass: partial `SetQuadSampleMask`
//! (`USER_QUAD_MASK` quad-masked PS variants), `VICTORY_LDS_BOUNDS` (OOB LDS
//! reads 0 / writes & atomics dropped to title header size), `VICTORY_HDR_CLAMP`
//! (32-bit colour exports clamped to ±65024 + all NaNs zeroed, known-float
//! `image_store` full NaN scrub & `+0x7FFF_FFFF` raw scrub), and helper-lane
//! masking in `quad_wide`.
//! 5: Tier 2 universal hardware BVH64 RT fixes (upstream `8aec563`, `2039e43`,
//! `c7b4e1e`, `e7e7bb4`, `a5afe77`): RADV canonical zero-based full-range BVH64
//! descriptor, `box32` 2-node tail bounds check, `[+Inf, 0, 0, 0]` hardware
//! triangle-miss normalization (`card_result`), pre-encoded biased BVH64 base
//! (`bvh64_base_words`), pointer-unit `card_pointer`, and absolute `card_contains`.
pub const FORK_TRANSLATOR_REVISION: u32 = 5;
