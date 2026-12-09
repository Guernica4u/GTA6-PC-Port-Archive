//! Texture layouts of the console GPU (RDNA2, GFX10.3): a texture's size and
//! alignment, where each mip and array slice starts, the address of each
//! element, and copies between tiled memory and linear rows.
//!
//! Units: an element is a texel, or a 4x4 block of a block-compressed
//! format. Mips of one array slice (or one depth slab of a thick 3D texture)
//! are stored together, smallest first: the mip tail (the small mips sharing
//! one block) at offset 0, mip 0 last.
//!
//! The algorithm follows AMD's address library (addrlib), as shipped in Mesa
//! under `src/amd/addrlib`: block dimensions, mip placement and mip tails
//! from `gfx10addrlib.cpp` and `addrlib2.cpp`
//! (`ComputeSurfaceInfoMacroTiled`, `ComputeThinBlockDimension`,
//! `GetMipTailDim`, `GetMaxNumMipsInTail`, `HwlComputeSurfaceInfoLinear`,
//! `ComputeSurfaceAddrFromCoordMacroTiled`), and the 256-byte micro tile
//! patterns in `MICRO` from `gfx10SwizzlePattern.h` (the RB+ tables, as on
//! RDNA2). addrlib carries this notice:
//!
//! Copyright (C) 2007-2026 Advanced Micro Devices, Inc. All rights reserved.
//! SPDX-License-Identifier: MIT
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to permit
//! persons to whom the Software is furnished to do so, subject to the
//! following conditions: the above copyright notice and this permission
//! notice shall be included in all copies or substantial portions of the
//! Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
//! EXPRESS OR IMPLIED.

use std::sync::OnceLock;

/// A swizzle mode, by its hardware number (addrlib's `ADDR_SW_*` order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Swizzle(pub u32);

/// The swizzle mode in a console texture layout value: 0x100 plus the mode,
/// with a bank rotation in bits 12 to 15 (render targets only: it moves
/// where slices start when bound for rendering, not how they are read, so
/// it is left out). `None` for the other values (0 to 3: the library's
/// pick, row major, 64 KiB undefined or standard swizzle).
pub fn layout_mode(layout: u32) -> Option<u32> {
    (layout & !0xf11f == 0 && layout & 0x100 != 0).then_some(layout & 0x1f)
}

impl Swizzle {
    pub const LINEAR: Swizzle = Swizzle(0);
    pub const SW_256B_S: Swizzle = Swizzle(1);
    pub const SW_256B_D: Swizzle = Swizzle(2);
    pub const SW_4KB_S: Swizzle = Swizzle(5);
    pub const SW_4KB_D: Swizzle = Swizzle(6);
    pub const SW_64KB_S: Swizzle = Swizzle(9);
    pub const SW_64KB_D: Swizzle = Swizzle(10);
    pub const SW_64KB_S_T: Swizzle = Swizzle(17);
    pub const SW_64KB_D_T: Swizzle = Swizzle(18);
    pub const SW_4KB_S_X: Swizzle = Swizzle(21);
    pub const SW_4KB_D_X: Swizzle = Swizzle(22);
    pub const SW_4KB_R_X: Swizzle = Swizzle(23);
    pub const SW_64KB_Z_X: Swizzle = Swizzle(24);
    pub const SW_64KB_S_X: Swizzle = Swizzle(25);
    pub const SW_64KB_D_X: Swizzle = Swizzle(26);
    pub const SW_64KB_R_X: Swizzle = Swizzle(27);

    /// log2 of the block size in bytes (0 for linear); `None` for modes
    /// GFX10 does not have.
    pub fn block_log2(self) -> Option<u32> {
        Some(match self.0 {
            0 => 0,
            1 | 2 => 8,
            5 | 6 | 21..=23 => 12,
            9 | 10 | 17 | 18 | 24..=27 => 16,
            _ => return None,
        })
    }

    fn standard(self) -> bool {
        matches!(self.0, 1 | 5 | 9 | 17 | 21 | 25)
    }

    fn display(self) -> bool {
        matches!(self.0, 2 | 6 | 10 | 18 | 22 | 26)
    }

    fn z_order(self) -> bool {
        self.0 == 24
    }

    /// Pipe and bank XOR modes (`_T`, `_X`): their addresses depend on the
    /// GPU's pipe configuration.
    pub fn xor(self) -> bool {
        self.0 >= 16
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    Tex1d,
    Tex2d,
    Tex3d,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The description makes no texture (zero size, bad element size, a
    /// mode this dimension cannot use, too many mips).
    Invalid,
    /// A valid layout whose addressing is not implemented here.
    Unsupported,
    /// A buffer is smaller than the layout or the rows need.
    TooSmall,
}

/// One plane of a texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Desc {
    pub dimension: Dimension,
    /// In texels.
    pub width: u32,
    pub height: u32,
    /// Depth of a 3D texture, else the array size.
    pub depth: u32,
    pub mips: u32,
    /// 1, 2, 4, 8 or 16.
    pub element_bytes: u32,
    /// Texels per element side: 1, or 4 for block compression.
    pub block: u32,
    pub samples: u32,
    pub swizzle: Swizzle,
}

/// Elements along one side of mip `mip`, as data and copies see it: texels
/// halve rounding down (to at least 1), then round up to whole elements.
fn dim(texels: u32, mip: u32, block: u32) -> u32 {
    (texels >> mip).max(1).div_ceil(block)
}

/// Elements along one side of mip `mip` for placement (padding, tail,
/// offsets): addrlib halves mip 0's elements rounding up, which can be one
/// more than [`dim`] for odd sizes.
fn padded_dim(texels: u32, mip: u32, block: u32) -> u32 {
    texels.max(1).div_ceil(block).div_ceil(1 << mip)
}

/// Where one mip lives inside a slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mip {
    /// Size in elements (depth 1 unless the texture is 3D).
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// Padded size in elements: whole blocks, or the tail's share of one.
    pub pitch: u32,
    pub rows: u32,
    pub depth_pitch: u32,
    /// Byte offset of its first block in the slice (0 in the tail).
    pub offset: u64,
    /// In the mip tail: byte offset inside the tail block and the element
    /// position the mip starts at.
    pub tail: Option<Tail>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tail {
    pub offset: u32,
    pub x: u32,
    pub y: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub desc: Desc,
    /// Block dimensions in elements (linear: the pitch alignment, 1, 1).
    pub block: [u32; 3],
    /// 3D blocks span `block[2]` depth slices (GFX10 3D `S` and `D` modes).
    pub thick: bool,
    /// Array slices, depth slabs of `block[2]` slices (thick), or depth
    /// slices (thin and linear 3D).
    pub slices: u32,
    /// Bytes of one slice: its whole mip chain.
    pub slice_size: u64,
    pub size: u64,
    pub alignment: u64,
    /// The first mip in the tail; `mips.len()` without one.
    pub first_tail_mip: u32,
    pub mips: Vec<Mip>,
    /// Precomputed block-local byte offsets and coalesced copy plan; `None`
    /// for linear and unsupported modes.
    table: Option<TableRef>,
}

/// Coalesced multi-row strip geometry inside a macro-tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StripKind {
    /// 4 consecutive rows x 16 bytes form one contiguous 64-byte cache line.
    Rows4x16,
    /// 2 consecutive rows x 32 bytes form one contiguous 64-byte cache line.
    Rows2x32,
    /// 2 consecutive rows x 16 bytes form one contiguous 32-byte chunk.
    Rows2x16,
    /// One row at a time in `run_bytes` chunks.
    SingleRow,
}

/// Precomputed block-local byte offsets and macro-tile copy plan for one
/// (micro-tile kind, element size, block size) combination. Every layout
/// with the same combination shares one static table, so the per-element
/// arithmetic [`Layout::offset`] and the detile/tile walk need is done once
/// per combination rather than once per texture.
struct SwizzleTable {
    /// Byte offsets inside a block for coordinates along X, Y and Z.
    axes: [Box<[u32]>; 3],
    /// Contiguous bytes along X in one block: `4`, `8`, `16` or `32`.
    run_bytes: usize,
    /// Elements per contiguous X run.
    run_elems: usize,
    /// Aligned X run offsets inside a block, divided by `run_bytes`.
    col_runs: Box<[u16]>,
    /// X run offsets inside a block divided by 64 (`Rows4x16`,
    /// `Rows2x32`) or 32 (`Rows2x16`); empty for `SingleRow`.
    col_strips: Box<[u16]>,
    strip: StripKind,
}

impl SwizzleTable {
    fn build(kind: usize, element_log2: u32, block_log2: u32) -> SwizzleTable {
        let axes =
            pattern(kind, element_log2, block_log2).map(|bits| spread(&bits).into_boxed_slice());
        let elem_bytes = 1usize << element_log2;
        let bw = axes[0].len();
        let bh = axes[1].len();
        // The longest contiguous run along X, and whether whole runs stay
        // contiguous and aligned across the block.
        let mut run_elems = 1usize;
        while run_elems * 2 <= bw && axes[0][run_elems] as usize == run_elems * elem_bytes {
            run_elems *= 2;
        }
        let mut run_bytes = run_elems * elem_bytes;
        let runs_valid = run_bytes.is_power_of_two()
            && matches!(run_bytes, 4 | 8 | 16 | 32)
            && bw.is_multiple_of(run_elems)
            && (0..bw / run_elems).all(|c| {
                let base = axes[0][c * run_elems];
                (base as usize).is_multiple_of(run_bytes)
                    && (0..run_elems)
                        .all(|k| axes[0][c * run_elems + k] == base + (k * elem_bytes) as u32)
            })
            && axes[1]
                .iter()
                .all(|&o| (o as usize).is_multiple_of(run_bytes))
            && axes[2]
                .iter()
                .all(|&o| (o as usize).is_multiple_of(run_bytes));
        if !runs_valid {
            run_elems = 1;
            run_bytes = elem_bytes;
        }
        let col_runs: Box<[u16]> = (0..bw / run_elems)
            .map(|c| (axes[0][c * run_elems] as usize / run_bytes) as u16)
            .collect();
        // A strip puts `rows` whole runs of consecutive rows in one
        // contiguous `strip_bytes` chunk of the block.
        let matches_strip = |rows: usize, strip_bytes: usize| {
            runs_valid
                && run_bytes * rows == strip_bytes
                && bh >= rows
                && bh.is_multiple_of(rows)
                && axes[0]
                    .iter()
                    .step_by(run_elems)
                    .all(|&o| (o as usize).is_multiple_of(strip_bytes))
                && (0..bh).step_by(rows).all(|y| {
                    let base = axes[1][y];
                    (base as usize).is_multiple_of(strip_bytes)
                        && (1..rows).all(|k| axes[1][y + k] == base + (k * run_bytes) as u32)
                })
        };
        let (strip, strip_div) = if run_bytes == 16 && matches_strip(4, 64) {
            (StripKind::Rows4x16, 64)
        } else if run_bytes == 32 && matches_strip(2, 64) {
            (StripKind::Rows2x32, 64)
        } else if run_bytes == 16 && matches_strip(2, 32) {
            (StripKind::Rows2x16, 32)
        } else {
            (StripKind::SingleRow, 0)
        };
        let col_strips: Box<[u16]> = if strip_div != 0 {
            (0..bw / run_elems)
                .map(|c| (axes[0][c * run_elems] as usize / strip_div) as u16)
                .collect()
        } else {
            Box::from([])
        };
        SwizzleTable {
            axes,
            run_bytes,
            run_elems,
            col_runs,
            col_strips,
            strip,
        }
    }
}

/// A shared [`SwizzleTable`], compared by identity: tables are immutable and
/// there is one per combination.
#[derive(Clone, Copy)]
struct TableRef(&'static SwizzleTable);

impl PartialEq for TableRef {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

impl Eq for TableRef {}

impl std::fmt::Debug for TableRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SwizzleTable")
            .field("run_bytes", &self.0.run_bytes)
            .field("strip", &self.0.strip)
            .finish()
    }
}

/// Micro tile (256 bytes) patterns by log2 of the element size: for each
/// address bit, the element coordinate bit it takes (`x0`, `y1`, `z0`...),
/// `--` for the bits inside an element. Thin `S`, thin `D`, thick `S`
/// (also the `D` 3D modes). From addrlib's `GFX10_SW_256_S_RBPLUS`,
/// `GFX10_SW_256_D_RBPLUS` and `GFX10_SW_4K_S3_RBPLUS` patterns; the larger
/// blocks add bits Y, X (thin) or Y, X, Z (thick) in turn.
const MICRO: [[&[u8; 16]; 5]; 3] = [
    [
        b"x0x1x2x3y0y1y2y3",
        b"--x0x1x2y0y1y2x3",
        b"----x0x1y0y1y2x2",
        b"------x0y0y1x1x2",
        b"--------y0y1x0x1",
    ],
    [
        b"x0x1x2y1y0y2x3y3",
        b"--x0x1x2y0y1y2x3",
        b"----x0x1y0y1x2y2",
        b"------x0y0x1x2y1",
        b"--------x0y0x1y1",
    ],
    [
        b"x0x1z0y0z1y1x2z2",
        b"--x0z0y0z1y1x1z2",
        b"----x0y0z0y1x1z1",
        b"------x0z0y0x1z1",
        b"--------z0y0x0z1",
    ],
];

/// For each axis, the address bit each coordinate bit lands on.
fn pattern(kind: usize, element_log2: u32, block_log2: u32) -> [Vec<u32>; 3] {
    let mut axes: [Vec<u32>; 3] = Default::default();
    let micro = MICRO[kind][element_log2 as usize];
    for bit in 0..8u32 {
        let (axis, index) = (micro[2 * bit as usize], micro[2 * bit as usize + 1]);
        let axis = match axis {
            b'x' => 0,
            b'y' => 1,
            b'z' => 2,
            _ => continue,
        };
        let index = usize::from(index - b'0');
        let to = &mut axes[axis];
        if to.len() <= index {
            to.resize(index + 1, 0);
        }
        to[index] = bit;
    }
    let order: &[usize] = if kind == 2 { &[1, 0, 2] } else { &[1, 0] };
    for (bit, axis) in (8..block_log2).zip(order.iter().cycle()) {
        axes[*axis].push(bit);
    }
    axes
}

/// Byte offsets inside a block for coordinates 0..2^bits of one axis.
fn spread(bits: &[u32]) -> Vec<u32> {
    (0..1u32 << bits.len())
        .map(|c| {
            bits.iter()
                .enumerate()
                .map(|(i, &to)| ((c >> i) & 1) << to)
                .sum()
        })
        .collect()
}

/// Tables depend only on the micro-tile kind, block size and element size.
/// Texture extents, mip placement and array slices only affect the base
/// address, so layouts with the same combination share these immutable
/// tables (built once, read from every thread).
fn swizzle_table(kind: usize, element_log2: u32, block_log2: u32) -> &'static SwizzleTable {
    // Indexed by MICRO kind, element size, then block size (256 B, 4 KiB,
    // 64 KiB).
    static TABLES: [[[OnceLock<SwizzleTable>; 3]; 5]; 3] =
        [const { [const { [const { OnceLock::new() }; 3] }; 5] }; 3];
    let block_index = ((block_log2 - 8) / 4) as usize;
    TABLES[kind][element_log2 as usize][block_index]
        .get_or_init(|| SwizzleTable::build(kind, element_log2, block_log2))
}

const MAX_MIPS: u32 = 16;

/// The largest width, height and depth (or array size) accepted, in texels.
/// GFX10's image descriptors hold at most 16384 texels per side, so no
/// texture the GPU can use is refused. The bound also keeps every size
/// computed below within `u64` (and its `u32` steps), which unchecked
/// values from a title would otherwise overflow.
const MAX_EXTENT: u32 = 1 << 14;

/// 256-byte micro tile dimensions by log2 element size, 2D and 3D.
const BLOCK_256_2D: [[u32; 2]; 5] = [[16, 16], [16, 8], [8, 8], [8, 4], [4, 4]];
const BLOCK_256_3D: [[u32; 3]; 5] = [[8, 4, 8], [4, 4, 8], [4, 4, 4], [4, 2, 4], [2, 2, 4]];
const BLOCK_1K_3D: [[u32; 3]; 5] = [[16, 8, 8], [8, 8, 8], [8, 8, 4], [8, 4, 4], [4, 4, 4]];

impl Layout {
    pub fn new(desc: &Desc) -> Result<Layout, Error> {
        let d = *desc;
        let block_log2 = d.swizzle.block_log2().ok_or(Error::Invalid)?;
        let valid = (1..=MAX_EXTENT).contains(&d.width)
            && (1..=MAX_EXTENT).contains(&d.height)
            && (1..=MAX_EXTENT).contains(&d.depth)
            && (1..=MAX_MIPS).contains(&d.mips)
            && d.element_bytes.is_power_of_two()
            && d.element_bytes <= 16
            && matches!(d.block, 1 | 4)
            && d.samples.is_power_of_two()
            && d.samples <= 8
            && (d.samples == 1
                || (d.dimension == Dimension::Tex2d && d.mips == 1 && d.swizzle != Swizzle::LINEAR))
            && (d.dimension != Dimension::Tex1d || d.height == 1)
            && (d.dimension != Dimension::Tex3d
                || matches!(d.swizzle.0, 0 | 5 | 9 | 17 | 21 | 24..=27));
        if !valid {
            return Err(Error::Invalid);
        }
        if block_log2 == 0 {
            Ok(Layout::linear(d))
        } else {
            Ok(Layout::tiled(d, block_log2))
        }
    }

    /// `HwlComputeSurfaceInfoLinear`: rows aligned to 256 bytes, mips packed
    /// smallest first, a 3D texture's depth slices each hold the chain.
    fn linear(d: Desc) -> Layout {
        let bpe = u64::from(d.element_bytes);
        let align = 256 / d.element_bytes;
        let three_d = d.dimension == Dimension::Tex3d;
        let mut mips = vec![];
        let mut offset = 0;
        for i in (0..d.mips).rev() {
            let h = padded_dim(d.height, i, d.block);
            let pitch = padded_dim(d.width, i, d.block).next_multiple_of(align);
            mips.push(Mip {
                width: dim(d.width, i, d.block),
                height: dim(d.height, i, d.block),
                depth: if three_d { dim(d.depth, i, 1) } else { 1 },
                pitch,
                rows: h,
                depth_pitch: if three_d { d.depth } else { 1 },
                offset,
                tail: None,
            });
            offset += u64::from(pitch) * u64::from(h) * bpe;
        }
        mips.reverse();
        Layout {
            desc: d,
            block: [align, 1, 1],
            thick: false,
            slices: d.depth,
            slice_size: offset,
            size: offset * u64::from(d.depth),
            alignment: 256,
            first_tail_mip: d.mips,
            mips,
            table: None,
        }
    }

    fn tiled(d: Desc, block_log2: u32) -> Layout {
        let element_log2 = d.element_bytes.trailing_zeros();
        let bpe = u64::from(d.element_bytes);
        let block_bytes = 1u64 << block_log2;
        let thick = d.dimension == Dimension::Tex3d && (d.swizzle.standard() || d.swizzle.display());
        let block = if thick {
            // ComputeThickBlockDimension
            let amp = (block_log2 - 10) / 3;
            let rest = (block_log2 - 10) % 3;
            let b = BLOCK_1K_3D[element_log2 as usize];
            [b[0] << amp, b[1] << (amp + rest / 2), b[2] << (amp + u32::from(rest != 0))]
        } else {
            // ComputeThinBlockDimension
            let samples_log2 = d.samples.trailing_zeros();
            let elements_log2 = block_log2 - element_log2 - samples_log2;
            let wide = samples_log2 & 1 == 0 || block_log2 & 1 != 0;
            let w = (elements_log2 + u32::from(wide)) / 2;
            [1 << w, 1 << (elements_log2 - w), 1]
        };
        let slices = d.depth.next_multiple_of(block[2]);
        let three_d = d.dimension == Dimension::Tex3d;
        // Mip depths placed by a thick layout (thin ones store depth as
        // slices).
        let mip_depth = |i: u32| if thick { padded_dim(d.depth, i, 1) } else { 1 };
        let depth_of = |i: u32| if three_d { dim(d.depth, i, 1) } else { 1 };
        let (width, height) = (|i| dim(d.width, i, d.block), |i| dim(d.height, i, d.block));
        let padded = |i| (padded_dim(d.width, i, d.block), padded_dim(d.height, i, d.block));
        let mut mips = Vec::with_capacity(d.mips as usize);
        let mut first_tail_mip = d.mips;
        let mut slice_size = 0u64;
        if d.mips == 1 {
            mips.push(Mip {
                width: width(0),
                height: height(0),
                depth: depth_of(0),
                pitch: width(0).next_multiple_of(block[0]),
                rows: height(0).next_multiple_of(block[1]),
                depth_pitch: if three_d { slices } else { 1 },
                offset: 0,
                tail: None,
            });
            slice_size = u64::from(mips[0].pitch)
                * u64::from(mips[0].rows)
                * bpe
                * u64::from(d.samples);
        } else {
            // GetMipTailDim: the largest mip the tail takes.
            let mut tail_max = block;
            if thick {
                match block_log2 % 3 {
                    0 => tail_max[1] >>= 1,
                    1 => tail_max[0] >>= 1,
                    _ => tail_max[2] >>= 1,
                }
            } else {
                tail_max[0] >>= 1;
            }
            // GetMaxNumMipsInTail; 256-byte blocks have no tail
            // (`ComputeSurfaceInfoMicroTiled`).
            let effective = if thick {
                block_log2 - (block_log2 - 8) / 3
            } else {
                block_log2
            };
            let max_in_tail = match effective {
                8 => 0,
                9..=11 => 1 + (1 << (effective - 9)),
                _ => effective - 4,
            };
            // dsMipmapHtileFix: 8- and 16-bit depth enter the tail as 32-bit.
            let mut fixed = tail_max;
            if d.swizzle.z_order() && element_log2 <= 1 {
                let b = BLOCK_256_2D[element_log2 as usize];
                fixed[0] /= b[0] / BLOCK_256_2D[2][0];
                fixed[1] /= b[1] / BLOCK_256_2D[2][1];
            }
            let mut sizes = [0u64; MAX_MIPS as usize];
            for i in 0..d.mips {
                let (w, h) = padded(i);
                if w <= fixed[0] && h <= fixed[1] && d.mips - i <= max_in_tail {
                    first_tail_mip = i;
                    slice_size += block_bytes / u64::from(block[2]);
                    break;
                }
                let pitch = w.next_multiple_of(block[0]);
                let rows = h.next_multiple_of(block[1]);
                let depth = mip_depth(i).next_multiple_of(block[2]);
                let one = u64::from(pitch) * u64::from(rows) * bpe;
                slice_size += one;
                sizes[i as usize] = one * u64::from(block[2]);
                mips.push(Mip {
                    width: width(i),
                    height: height(i),
                    depth: depth_of(i),
                    pitch,
                    rows,
                    depth_pitch: if three_d { depth } else { 1 },
                    offset: 0,
                    tail: None,
                });
            }
            // Standard mips from the smallest up, after the tail block.
            let mut offset = if first_tail_mip < d.mips {
                block_bytes
            } else {
                0
            };
            for i in (0..first_tail_mip as usize).rev() {
                mips[i].offset = offset;
                offset += sizes[i];
            }
            let micro = if thick {
                let b = BLOCK_256_3D[element_log2 as usize];
                [b[0], b[1]]
            } else {
                BLOCK_256_2D[element_log2 as usize]
            };
            let (mut pitch, mut rows) = (tail_max[0], tail_max[1]);
            for i in first_tail_mip..d.mips {
                let m = max_in_tail - 1 - (i - first_tail_mip);
                let offset = if m > 6 { 16 << m } else { m << 8 };
                // Address bits 8.. of the offset, odd ones x, even ones y.
                let bits = |from: u32| (0..6).map(|b| ((offset >> (from + 2 * b)) & 1) << b).sum();
                let (mut x, mut y): (u32, u32) = (bits(9), bits(8));
                if block_log2 & 1 != 0 {
                    std::mem::swap(&mut x, &mut y);
                    if element_log2 & 1 != 0 {
                        y = (y << 1) | (x & 1);
                        x >>= 1;
                    }
                }
                mips.push(Mip {
                    width: width(i),
                    height: height(i),
                    depth: depth_of(i),
                    pitch,
                    rows,
                    depth_pitch: if thick {
                        mip_depth(i).next_multiple_of(BLOCK_256_3D[element_log2 as usize][2])
                    } else {
                        1
                    },
                    offset: 0,
                    tail: Some(Tail {
                        offset,
                        x: x * micro[0],
                        y: y * micro[1],
                    }),
                });
                pitch = (pitch >> 1).max(micro[0]);
                rows = (rows >> 1).max(micro[1]);
            }
        }
        // Thick layouts store each depth slab's chain together.
        let slab = if thick { u64::from(block[2]) } else { 1 };
        let slice_size = slice_size * slab;
        let slices = slices / block[2];
        let addressable = !d.swizzle.xor() && d.samples == 1;
        let table = addressable.then(|| {
            let kind = if thick {
                2
            } else {
                usize::from(d.swizzle.display())
            };
            TableRef(swizzle_table(kind, element_log2, block_log2))
        });
        Layout {
            desc: d,
            block,
            thick,
            slices,
            slice_size,
            size: slice_size * u64::from(slices),
            alignment: block_bytes,
            first_tail_mip,
            mips,
            table,
        }
    }

    /// Whether [`Layout::offset`] and the copies work for this layout:
    /// linear and the modes without pipe or bank XOR, single-sampled.
    ///
    /// shortcut: no addressing for the XOR modes (`_X`, `_T`) and MSAA;
    /// they need the GPU's pipe and bank configuration (Series X and S
    /// differ). Titles use them for render targets and depth, which the
    /// host renders; add them when a title copies into or out of one.
    pub fn addressable(&self) -> bool {
        self.desc.swizzle == Swizzle::LINEAR || self.table.is_some()
    }

    /// The slice and the depth inside it for `z` (an array slice or a 3D
    /// depth slice).
    fn split(&self, z: u32) -> (u32, u32) {
        if self.thick {
            (z / self.block[2], z % self.block[2])
        } else {
            (z, 0)
        }
    }

    /// Byte offset of element (`x`, `y`) of mip `mip` in array slice or
    /// depth slice `z`. Coordinates must lie inside the mip.
    pub fn offset(&self, mip: u32, x: u32, y: u32, z: u32) -> Result<u64, Error> {
        let m = self.mips.get(mip as usize).ok_or(Error::Invalid)?;
        let depth = if self.desc.dimension == Dimension::Tex3d {
            m.depth
        } else {
            self.slices
        };
        let inside = x < m.width && y < m.height && z < depth;
        if !inside || !self.addressable() {
            return Err(if inside {
                Error::Unsupported
            } else {
                Error::Invalid
            });
        }
        let (slice, z) = self.split(z);
        let base = u64::from(slice) * self.slice_size + m.offset;
        if self.desc.swizzle == Swizzle::LINEAR {
            let row = u64::from(y) * u64::from(m.pitch) + u64::from(x);
            return Ok(base + row * u64::from(self.desc.element_bytes));
        }
        Ok(base + self.row(m, y, z) + self.column(m, x))
    }

    /// The part of an address that depends on the row (and depth in a
    /// thick block).
    fn row(&self, m: &Mip, y: u32, z: u32) -> u64 {
        let axes = &self.table.expect("addressable tiled layout").0.axes;
        let [bw, bh, _] = self.block;
        let log2 = self.alignment.trailing_zeros();
        // In the tail the pattern of the shifted position gives the mip's
        // offset inside the tail block.
        let y = y + m.tail.map_or(0, |t| t.y);
        let blocks = u64::from(y / bh) * u64::from(m.pitch / bw);
        (blocks << log2) + u64::from(axes[1][(y % bh) as usize] | axes[2][z as usize])
    }

    /// The part of an address that depends on the column.
    fn column(&self, m: &Mip, x: u32) -> u64 {
        let axes = &self.table.expect("addressable tiled layout").0.axes;
        let bw = self.block[0];
        let x = x + m.tail.map_or(0, |t| t.x);
        (u64::from(x / bw) << self.alignment.trailing_zeros())
            + u64::from(axes[0][(x % bw) as usize])
    }

    /// Depth slices a subresource of mip `mip` covers: the mip's depth for
    /// 3D textures, else 1 (one array slice).
    pub fn subresource_depth(&self, mip: u32) -> u32 {
        self.mips.get(mip as usize).map_or(0, |m| m.depth)
    }

    /// The bytes from the texture's start that mip `first` and the smaller
    /// ones take: the smaller a mip, the nearer the start it lies, so a
    /// title that streams textures has memory for the smaller mips only and
    /// another texture right behind them. All of the layout where slices
    /// follow each other (each holds its whole chain).
    pub fn bytes_from(&self, first: u32) -> u64 {
        let whole = first == 0
            || self.slices != 1
            || self.thick
            || self.desc.dimension == Dimension::Tex3d
            || self.desc.samples != 1
            || first >= self.desc.mips;
        if whole {
            return self.size;
        }
        self.mips[first as usize..]
            .iter()
            .map(|m| match m.tail {
                Some(_) => self.alignment,
                None => m.offset + u64::from(m.pitch) * u64::from(m.rows) * u64::from(self.desc.element_bytes),
            })
            .max()
            .unwrap_or(self.size)
            .min(self.size)
    }

    /// Copies one subresource out of tiled memory (the whole texture,
    /// [`Layout::size`] bytes, or the [`Layout::bytes_from`] of the mip)
    /// into linear rows: mip `mip` of array slice
    /// `slice` (3D: every depth slice of the mip, `slice` 0). Rows are
    /// `row_pitch` bytes apart, depth slices `depth_pitch`.
    pub fn detile(
        &self,
        tiled: &[u8],
        mip: u32,
        slice: u32,
        linear: &mut [u8],
        row_pitch: usize,
        depth_pitch: usize,
    ) -> Result<(), Error> {
        self.walk::<true>(tiled, linear, mip, slice, row_pitch, depth_pitch)
    }

    /// The reverse of [`Layout::detile`]: linear rows into tiled memory.
    pub fn tile(
        &self,
        tiled: &mut [u8],
        mip: u32,
        slice: u32,
        linear: &[u8],
        row_pitch: usize,
        depth_pitch: usize,
    ) -> Result<(), Error> {
        self.walk::<false>(linear, tiled, mip, slice, row_pitch, depth_pitch)
    }

    /// Copies contiguous runs in one direction between the two layouts.
    #[allow(clippy::too_many_arguments)]
    fn walk<const DETILE: bool>(
        &self,
        src: &[u8],
        dst: &mut [u8],
        mip: u32,
        slice: u32,
        row_pitch: usize,
        depth_pitch: usize,
    ) -> Result<(), Error> {
        let m = self.mips.get(mip as usize).ok_or(Error::Invalid)?;
        let depth = m.depth;
        let first = if self.desc.dimension == Dimension::Tex3d {
            if slice != 0 {
                return Err(Error::Invalid);
            }
            0
        } else {
            slice
        };
        if first >= self.slices {
            return Err(Error::Invalid);
        }
        if !self.addressable() {
            return Err(Error::Unsupported);
        }
        let n = self.desc.element_bytes as usize;
        let bytes = m.width as usize * n;
        let slice_bytes = (m.height as usize - 1)
            .checked_mul(row_pitch)
            .and_then(|offset| offset.checked_add(bytes))
            .ok_or(Error::TooSmall)?;

        // Multiple depth slices must not overwrite each other.
        if depth > 1 && depth_pitch < slice_bytes {
            return Err(Error::TooSmall);
        }

        let need = (depth as usize - 1)
            .checked_mul(depth_pitch)
            .and_then(|offset| offset.checked_add(slice_bytes))
            .ok_or(Error::TooSmall)?;
        let (tiled_len, linear_len) = if DETILE {
            (src.len(), dst.len())
        } else {
            (dst.len(), src.len())
        };
        let tiled_need = if DETILE { self.bytes_from(mip) } else { self.size };
        if tiled_len < tiled_need as usize || linear_len < need || row_pitch < bytes {
            return Err(Error::TooSmall);
        }
        if self.desc.swizzle == Swizzle::LINEAR {
            for z in 0..depth {
                let (s, _) = self.split(first + z);
                let base = u64::from(s) * self.slice_size + m.offset;
                for y in 0..m.height {
                    let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                    let tiled_row = (base + u64::from(y) * u64::from(m.pitch) * n as u64) as usize;
                    copy_run::<DETILE>(src, dst, tiled_row, linear_row, bytes);
                }
            }
            return Ok(());
        }
        let table = self.table.ok_or(Error::Unsupported)?.0;

        if m.tail.is_some() {
            // A mip tail is one block holding every small mip at a shifted
            // position: too few, too small rows to coalesce, so copy the
            // same contiguous runs on every row as before.
            let mut runs = Vec::with_capacity(m.width as usize / 2 + 1);
            let mut first_linear = 0;
            let mut first_tiled = self.column(m, 0) as usize;
            for x in 1..m.width {
                let offset = self.column(m, x) as usize;
                let at = x as usize * n;
                if offset != first_tiled + (at - first_linear) {
                    runs.push((first_tiled, first_linear, at - first_linear));
                    first_tiled = offset;
                    first_linear = at;
                }
            }
            runs.push((first_tiled, first_linear, bytes - first_linear));
            // A mip can end partway through the last run. Check the other
            // runs once so each row can copy them as fixed-size chunks.
            let (body, last) = runs.split_at(runs.len().saturating_sub(1));
            let chunk_size = body.first().map(|run| run.2).filter(|&size| {
                body.iter()
                    .all(|&(offset, _, len)| len == size && offset.is_multiple_of(size))
            });
            for z in 0..depth {
                let (s, inner) = self.split(first + z);
                let base = u64::from(s) * self.slice_size + m.offset;
                for y in 0..m.height {
                    let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                    let tiled_row = (base + self.row(m, y, inner)) as usize;
                    match chunk_size {
                        Some(8) if tiled_row.is_multiple_of(8) => {
                            copy_runs::<8, DETILE>(src, dst, body, tiled_row, linear_row)
                        }
                        Some(16) if tiled_row.is_multiple_of(16) => {
                            copy_runs::<16, DETILE>(src, dst, body, tiled_row, linear_row)
                        }
                        Some(32) if tiled_row.is_multiple_of(32) => {
                            copy_runs::<32, DETILE>(src, dst, body, tiled_row, linear_row)
                        }
                        _ => copy_runs::<0, DETILE>(src, dst, body, tiled_row, linear_row),
                    }
                    copy_runs::<0, DETILE>(src, dst, last, tiled_row, linear_row);
                }
            }
            return Ok(());
        }

        // One macro-tile at a time: the block stays hot in cache, its bounds
        // are checked once, and consecutive rows sharing a 64-byte line are
        // copied together in a single coalesced pass.
        let block_log2 = self.alignment.trailing_zeros();
        let block_bytes = self.alignment as usize;
        let bw = self.block[0] as usize;
        let bh = self.block[1] as usize;
        let blocks_per_row = (m.pitch / self.block[0]) as usize;
        let tile_rows = (m.height as usize).div_ceil(bh);
        let tile_cols = (m.width as usize).div_ceil(bw);

        for z in 0..depth {
            let (s, inner) = self.split(first + z);
            let base = (u64::from(s) * self.slice_size + m.offset) as usize;
            let z_off = table.axes[2][inner as usize] as usize;
            let linear_z = z as usize * depth_pitch;

            for by in 0..tile_rows {
                let y0 = by * bh;
                let tile_h = (m.height as usize - y0).min(bh);
                let tile_row_base = base + ((by * blocks_per_row) << block_log2);
                for bx in 0..tile_cols {
                    let x0 = bx * bw;
                    let tile_w = (m.width as usize - x0).min(bw);
                    let block = BlockCopy {
                        block_start: tile_row_base + (bx << block_log2),
                        block_bytes,
                        lin_base: linear_z + y0 * row_pitch + x0 * n,
                        row_pitch,
                        elem_bytes: n,
                        z_off,
                        table,
                    };
                    copy_block::<DETILE>(src, dst, &block, tile_w, tile_h);
                }
            }
        }
        Ok(())
    }
}

fn copy_run<const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    tiled: usize,
    linear: usize,
    len: usize,
) {
    let (from, to) = if DETILE {
        (tiled, linear)
    } else {
        (linear, tiled)
    };
    dst[to..][..len].copy_from_slice(&src[from..][..len]);
}

/// A row of equal runs is contiguous in linear memory. Treat it as a
/// slice of arrays so only the tiled chunk needs a bounds check per copy.
/// Use the byte ranges for irregular runs and the last run of each row.
fn copy_runs<const N: usize, const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    runs: &[(usize, usize, usize)],
    tiled_row: usize,
    linear_row: usize,
) {
    if N == 0 {
        for &(tiled, linear, len) in runs {
            copy_run::<DETILE>(src, dst, tiled_row + tiled, linear_row + linear, len);
        }
    } else if DETILE {
        let tiled = src.as_chunks::<N>().0;
        let linear = dst[linear_row..][..runs.len() * N].as_chunks_mut::<N>().0;
        for (out, &(offset, ..)) in linear.iter_mut().zip(runs) {
            *out = tiled[(tiled_row + offset) / N];
        }
    } else {
        let tiled = dst.as_chunks_mut::<N>().0;
        let linear = src[linear_row..][..runs.len() * N].as_chunks::<N>().0;
        for (input, &(offset, ..)) in linear.iter().zip(runs) {
            tiled[(tiled_row + offset) / N] = *input;
        }
    }
}

/// One macro-tile of a copy: where its bytes start in tiled memory, the
/// linear row it starts at, and the row and depth swizzle bits.
struct BlockCopy<'a> {
    block_start: usize,
    block_bytes: usize,
    lin_base: usize,
    row_pitch: usize,
    elem_bytes: usize,
    z_off: usize,
    table: &'a SwizzleTable,
}

/// Copies the part of one macro-tile that a (possibly partial) mip covers:
/// coalesced multi-row strips over full runs, then whole runs on any rows
/// left over, then single elements on the right edge.
fn copy_block<const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    block: &BlockCopy<'_>,
    tile_w: usize,
    tile_h: usize,
) {
    let table = block.table;
    // A table whose runs are not one of the fixed chunk sizes below copies
    // element by element (none is produced by GFX10 patterns today; this
    // keeps the walk total if one ever is).
    let runnable = matches!(table.run_bytes, 4 | 8 | 16 | 32);
    let full_cols = if runnable {
        tile_w / table.run_elems
    } else {
        0
    };
    let rem_start = full_cols * table.run_elems;
    let mut ly = 0usize;

    if full_cols > 0 {
        let col_strips = &table.col_strips[..full_cols.min(table.col_strips.len())];
        let strip_ok = match table.strip {
            StripKind::Rows4x16 | StripKind::Rows2x32 => block.z_off.is_multiple_of(64),
            StripKind::Rows2x16 => block.z_off.is_multiple_of(32),
            StripKind::SingleRow => false,
        };
        if strip_ok {
            let block_log2 = block.block_bytes.trailing_zeros();
            ly = match block_log2 {
                16 => copy_strips::<1024, 2048, DETILE>(src, dst, block, tile_h, col_strips),
                12 => copy_strips::<64, 128, DETILE>(src, dst, block, tile_h, col_strips),
                8 => copy_strips::<4, 8, DETILE>(src, dst, block, tile_h, col_strips),
                _ => 0,
            };
        }

        // Any rows the strips did not take (bottom edge, or one row at a
        // time), whole runs only.
        let col_runs = &table.col_runs[..full_cols];
        let row_bytes = full_cols * table.run_bytes;
        while ly < tile_h {
            let yz = (table.axes[1][ly] as usize) | block.z_off;
            let lin_row = block.lin_base + ly * block.row_pitch;
            match table.run_bytes {
                32 => copy_row_runs::<32, DETILE>(
                    src,
                    dst,
                    block,
                    col_runs,
                    yz >> 5,
                    lin_row,
                    row_bytes,
                ),
                16 => copy_row_runs::<16, DETILE>(
                    src,
                    dst,
                    block,
                    col_runs,
                    yz >> 4,
                    lin_row,
                    row_bytes,
                ),
                8 => copy_row_runs::<8, DETILE>(
                    src,
                    dst,
                    block,
                    col_runs,
                    yz >> 3,
                    lin_row,
                    row_bytes,
                ),
                _ => copy_row_runs::<4, DETILE>(
                    src,
                    dst,
                    block,
                    col_runs,
                    yz >> 2,
                    lin_row,
                    row_bytes,
                ),
            }
            ly += 1;
        }
    }

    // Trailing partial-run elements on the right edge of an unaligned width.
    if rem_start < tile_w {
        for y in 0..tile_h {
            let yz = (table.axes[1][y] as usize) | block.z_off;
            let lin_row = block.lin_base + y * block.row_pitch;
            for x in rem_start..tile_w {
                let off = block.block_start + ((table.axes[0][x] as usize) | yz);
                copy_run::<DETILE>(
                    src,
                    dst,
                    off,
                    lin_row + x * block.elem_bytes,
                    block.elem_bytes,
                );
            }
        }
    }
}

/// Copies the full rows of one tile in coalesced strips, returning the rows
/// done. A strip is `rows` whole runs (one per row) that are contiguous in
/// tiled memory, so one read or write covers a whole 64-byte line (32 bytes
/// for `Rows2x16`).
fn copy_strips<const LINES64: usize, const CHUNKS32: usize, const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    block: &BlockCopy<'_>,
    tile_h: usize,
    col_strips: &[u16],
) -> usize {
    let table = block.table;
    let block_end = block.block_start + block.block_bytes;
    let mut ly = 0;
    match table.strip {
        StripKind::Rows4x16 => {
            let end = tile_h & !3;
            if DETILE {
                let lines = src[block.block_start..block_end].as_chunks::<64>().0;
                while ly < end {
                    let y_line = ((table.axes[1][ly] as usize) | block.z_off) >> 6;
                    detile_strip_4x16::<LINES64>(
                        lines,
                        col_strips,
                        y_line,
                        &mut dst[block.lin_base + ly * block.row_pitch..],
                        block.row_pitch,
                    );
                    ly += 4;
                }
            } else {
                let lines = dst[block.block_start..block_end].as_chunks_mut::<64>().0;
                while ly < end {
                    let y_line = ((table.axes[1][ly] as usize) | block.z_off) >> 6;
                    tile_strip_4x16::<LINES64>(
                        lines,
                        col_strips,
                        y_line,
                        &src[block.lin_base + ly * block.row_pitch..],
                        block.row_pitch,
                    );
                    ly += 4;
                }
            }
        }
        StripKind::Rows2x32 => {
            let end = tile_h & !1;
            if DETILE {
                let lines = src[block.block_start..block_end].as_chunks::<64>().0;
                while ly < end {
                    let y_line = ((table.axes[1][ly] as usize) | block.z_off) >> 6;
                    detile_strip_2::<64, 32, LINES64>(
                        lines,
                        col_strips,
                        y_line,
                        &mut dst[block.lin_base + ly * block.row_pitch..],
                        block.row_pitch,
                    );
                    ly += 2;
                }
            } else {
                let lines = dst[block.block_start..block_end].as_chunks_mut::<64>().0;
                while ly < end {
                    let y_line = ((table.axes[1][ly] as usize) | block.z_off) >> 6;
                    tile_strip_2::<64, 32, LINES64>(
                        lines,
                        col_strips,
                        y_line,
                        &src[block.lin_base + ly * block.row_pitch..],
                        block.row_pitch,
                    );
                    ly += 2;
                }
            }
        }
        StripKind::Rows2x16 => {
            let end = tile_h & !1;
            if DETILE {
                let chunks = src[block.block_start..block_end].as_chunks::<32>().0;
                while ly < end {
                    let y_chunk = ((table.axes[1][ly] as usize) | block.z_off) >> 5;
                    detile_strip_2::<32, 16, CHUNKS32>(
                        chunks,
                        col_strips,
                        y_chunk,
                        &mut dst[block.lin_base + ly * block.row_pitch..],
                        block.row_pitch,
                    );
                    ly += 2;
                }
            } else {
                let chunks = dst[block.block_start..block_end].as_chunks_mut::<32>().0;
                while ly < end {
                    let y_chunk = ((table.axes[1][ly] as usize) | block.z_off) >> 5;
                    tile_strip_2::<32, 16, CHUNKS32>(
                        chunks,
                        col_strips,
                        y_chunk,
                        &src[block.lin_base + ly * block.row_pitch..],
                        block.row_pitch,
                    );
                    ly += 2;
                }
            }
        }
        StripKind::SingleRow => {}
    }
    ly
}

/// 4 rows x 16 bytes from one 64-byte tiled line: `col_strips` says which
/// line each column run sits in, and the 4 rows are the line's 4 16-byte
/// chunks.
#[inline(always)]
fn detile_strip_4x16<const LINES64: usize>(
    lines: &[[u8; 64]],
    col_strips: &[u16],
    y_line: usize,
    dst: &mut [u8],
    row_pitch: usize,
) {
    let mask = LINES64 - 1;
    let n = col_strips.len();
    let strip_bytes = n * 16;
    debug_assert!(lines.len() == LINES64);
    let (row0, rest) = dst.split_at_mut(row_pitch);
    let (row1, rest) = rest.split_at_mut(row_pitch);
    let (row2, row3) = rest.split_at_mut(row_pitch);
    let d0 = &mut row0[..strip_bytes].as_chunks_mut::<16>().0;
    let d1 = &mut row1[..strip_bytes].as_chunks_mut::<16>().0;
    let d2 = &mut row2[..strip_bytes].as_chunks_mut::<16>().0;
    let d3 = &mut row3[..strip_bytes].as_chunks_mut::<16>().0;
    for i in 0..n {
        let index = (y_line | usize::from(col_strips[i])) & mask;
        let chunks = lines[index].as_chunks::<16>().0;
        d0[i] = chunks[0];
        d1[i] = chunks[1];
        d2[i] = chunks[2];
        d3[i] = chunks[3];
    }
}

#[inline(always)]
fn tile_strip_4x16<const LINES64: usize>(
    lines: &mut [[u8; 64]],
    col_strips: &[u16],
    y_line: usize,
    src: &[u8],
    row_pitch: usize,
) {
    let mask = LINES64 - 1;
    let n = col_strips.len();
    let strip_bytes = n * 16;
    debug_assert!(lines.len() == LINES64);
    let s0 = src[..strip_bytes].as_chunks::<16>().0;
    let s1 = src[row_pitch..][..strip_bytes].as_chunks::<16>().0;
    let s2 = src[2 * row_pitch..][..strip_bytes].as_chunks::<16>().0;
    let s3 = src[3 * row_pitch..][..strip_bytes].as_chunks::<16>().0;
    for i in 0..n {
        let index = (y_line | usize::from(col_strips[i])) & mask;
        let chunks = lines[index].as_chunks_mut::<16>().0;
        chunks[0] = s0[i];
        chunks[1] = s1[i];
        chunks[2] = s2[i];
        chunks[3] = s3[i];
    }
}

/// 2 rows of `RUN` bytes from one `STRIP`-byte tiled chunk; the chunk's
/// first and second halves are the two rows.
#[inline(always)]
fn detile_strip_2<const STRIP: usize, const RUN: usize, const BLOCK_CHUNKS: usize>(
    chunks: &[[u8; STRIP]],
    col_strips: &[u16],
    y_chunk: usize,
    dst: &mut [u8],
    row_pitch: usize,
) {
    let mask = BLOCK_CHUNKS - 1;
    let n = col_strips.len();
    let strip_bytes = n * RUN;
    debug_assert!(chunks.len() == BLOCK_CHUNKS);
    let (row0, row1) = dst.split_at_mut(row_pitch);
    let d0 = &mut row0[..strip_bytes].as_chunks_mut::<RUN>().0;
    let d1 = &mut row1[..strip_bytes].as_chunks_mut::<RUN>().0;
    for i in 0..n {
        let index = (y_chunk | usize::from(col_strips[i])) & mask;
        let halves = chunks[index].as_chunks::<RUN>().0;
        d0[i] = halves[0];
        d1[i] = halves[1];
    }
}

#[inline(always)]
fn tile_strip_2<const STRIP: usize, const RUN: usize, const BLOCK_CHUNKS: usize>(
    chunks: &mut [[u8; STRIP]],
    col_strips: &[u16],
    y_chunk: usize,
    src: &[u8],
    row_pitch: usize,
) {
    let mask = BLOCK_CHUNKS - 1;
    let n = col_strips.len();
    let strip_bytes = n * RUN;
    debug_assert!(chunks.len() == BLOCK_CHUNKS);
    let s0 = src[..strip_bytes].as_chunks::<RUN>().0;
    let s1 = src[row_pitch..][..strip_bytes].as_chunks::<RUN>().0;
    for i in 0..n {
        let index = (y_chunk | usize::from(col_strips[i])) & mask;
        let halves = chunks[index].as_chunks_mut::<RUN>().0;
        halves[0] = s0[i];
        halves[1] = s1[i];
    }
}

/// One row of whole runs inside a macro-tile, all in chunks of `N` bytes.
#[inline]
fn copy_row_runs<const N: usize, const DETILE: bool>(
    src: &[u8],
    dst: &mut [u8],
    block: &BlockCopy<'_>,
    col_runs: &[u16],
    yz_run: usize,
    lin_row: usize,
    row_bytes: usize,
) {
    let block_end = block.block_start + block.block_bytes;
    let mask = block.block_bytes / N - 1;
    if DETILE {
        let tiled = src[block.block_start..block_end].as_chunks::<N>().0;
        let linear = dst[lin_row..][..row_bytes].as_chunks_mut::<N>().0;
        for (out, &col) in linear.iter_mut().zip(col_runs) {
            *out = tiled[(yz_run | usize::from(col)) & mask];
        }
    } else {
        let tiled = dst[block.block_start..block_end].as_chunks_mut::<N>().0;
        let linear = src[lin_row..][..row_bytes].as_chunks::<N>().0;
        for (input, &col) in linear.iter().zip(col_runs) {
            tiled[(yz_run | usize::from(col)) & mask] = *input;
        }
    }
}


/// What a DXGI format stores per element: bytes, texels per element side
/// (4 for block compression), and whether its stencil is a second plane
/// (the GPU keeps depth and stencil apart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub bytes: u32,
    pub block: u32,
    pub stencil: bool,
}

/// By DXGI format number (and the console's own 189 to 191). `None` for
/// 96-bit, 1-bit, packed 4:2:2 and video formats.
///
/// shortcut: those formats have no layout here; add them when a title uses
/// one.
pub fn format(dxgi: u32) -> Option<Format> {
    let (bytes, block, stencil) = match dxgi {
        1..=4 => (16, 1, false),
        9..=18 => (8, 1, false),
        19..=22 | 44..=47 => (4, 1, true),
        23..=43 | 67 | 87..=93 | 116 | 117 | 189 | 191 => (4, 1, false),
        48..=59 | 85 | 86 | 115 => (2, 1, false),
        118..=120 => (2, 1, true),
        60..=65 | 190 => (1, 1, false),
        70..=72 | 79..=81 => (8, 4, false),
        73..=78 | 82..=84 | 94..=99 => (16, 4, false),
        _ => return None,
    };
    Some(Format {
        bytes,
        block,
        stencil,
    })
}

/// A texture as the console allocates it: a D3D12-style description with
/// a swizzle mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureDesc {
    pub dimension: Dimension,
    /// In texels.
    pub width: u32,
    pub height: u32,
    /// Depth of a 3D texture, else the array size.
    pub depth_or_array: u32,
    /// 0: the full chain.
    pub mips: u32,
    /// DXGI format number.
    pub format: u32,
    pub samples: u32,
    pub swizzle: Swizzle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plane {
    /// From the start of the texture.
    pub offset: u64,
    pub stencil: bool,
    pub layout: Layout,
}

/// Every data plane of a texture (depth, then stencil), placed one after
/// the other.
///
/// shortcut: no compression metadata planes (HTILE, CMASK, FMASK, DCC);
/// the console adds them to render targets and depth buffers unless the
/// description denies them, so those are smaller here than on the console.
/// The host GPU renders them, so nothing reads that memory; add the planes
/// if a title sizes a pool from console sizes and runs out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texture {
    pub planes: Vec<Plane>,
    pub size: u64,
    pub alignment: u64,
}

impl Texture {
    pub fn new(desc: &TextureDesc) -> Result<Texture, Error> {
        let f = format(desc.format).ok_or(Error::Invalid)?;
        let depth3d = if desc.dimension == Dimension::Tex3d {
            desc.depth_or_array
        } else {
            1
        };
        let mips = match desc.mips {
            0 => 32 - desc.width.max(desc.height).max(depth3d).max(1).leading_zeros(),
            n => n,
        };
        let plane = |bytes| Desc {
            dimension: desc.dimension,
            width: desc.width,
            height: desc.height,
            depth: desc.depth_or_array,
            mips,
            element_bytes: bytes,
            block: f.block,
            samples: desc.samples.max(1),
            swizzle: desc.swizzle,
        };
        let mut planes = vec![Plane {
            offset: 0,
            stencil: false,
            layout: Layout::new(&plane(f.bytes))?,
        }];
        if f.stencil {
            let layout = Layout::new(&plane(1))?;
            let offset = planes[0].layout.size.next_multiple_of(layout.alignment);
            planes.push(Plane {
                offset,
                stencil: true,
                layout,
            });
        }
        let last = &planes[planes.len() - 1];
        let size = last.offset + last.layout.size;
        let alignment = planes.iter().map(|p| p.layout.alignment).max().unwrap_or(1);
        Ok(Texture {
            planes,
            size,
            alignment,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Layout values: 0x100 plus the mode, a bank rotation in bits 12 to 15
    /// left out; anything else is not a mode.
    #[test]
    fn modes_in_layout_values() {
        assert_eq!(layout_mode(0x100), Some(0));
        assert_eq!(layout_mode(0x11b), Some(0x1b));
        assert_eq!(layout_mode(0x311b), Some(0x1b));
        assert_eq!(layout_mode(0xf118), Some(0x18));
        for not in [0, 1, 2, 3, 0x1b, 0x200, 0x1_011b, 0x31b] {
            assert_eq!(layout_mode(not), None, "{not:#x}");
        }
        assert!(format(189).is_some() && format(191).is_some());
        assert_eq!(format(190).map(|f| f.bytes), Some(1));
    }

    fn desc(w: u32, h: u32, mips: u32, bpe: u32, swizzle: Swizzle) -> Desc {
        Desc {
            dimension: Dimension::Tex2d,
            width: w,
            height: h,
            depth: 1,
            mips,
            element_bytes: bpe,
            block: 1,
            samples: 1,
            swizzle,
        }
    }

    #[test]
    fn linear_layouts_require_one_sample() {
        let linear = desc(256, 256, 1, 4, Swizzle::LINEAR);
        let single = Layout::new(&linear).unwrap();
        assert!(single.addressable());
        assert_eq!(single.size, 256 * 256 * 4);

        for samples in [2, 4, 8] {
            let multisampled = Desc { samples, ..linear };
            assert_eq!(Layout::new(&multisampled), Err(Error::Invalid));

            let tiled = Layout::new(&Desc {
                swizzle: Swizzle::SW_64KB_R_X,
                ..multisampled
            })
            .unwrap();
            assert_eq!(tiled.size, single.size * u64::from(samples));
        }
    }

    /// Sizes past the hardware's 16384 texels per side are refused instead
    /// of overflowing the size arithmetic (found by random-input testing).
    #[test]
    fn extents_past_the_hardware_limit_are_invalid() {
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_64KB_D_X] {
            let largest = Layout::new(&desc(MAX_EXTENT, MAX_EXTENT, 15, 16, swizzle)).unwrap();
            assert!(largest.size >= u64::from(MAX_EXTENT) * u64::from(MAX_EXTENT) * 16);
            for (w, h) in [
                (MAX_EXTENT + 1, 1),
                (1, MAX_EXTENT + 1),
                (u32::MAX, u32::MAX),
            ] {
                let result = Layout::new(&desc(w, h, 1, 16, swizzle));
                assert_eq!(result, Err(Error::Invalid), "{w}x{h}");
            }
            let mut deep = desc(1, 1, 1, 16, swizzle);
            deep.depth = u32::MAX;
            assert_eq!(Layout::new(&deep), Err(Error::Invalid));
        }
    }

    #[test]
    fn blocks_hold_their_size_in_elements() {
        for log2 in [8u32, 12, 16] {
            let swizzle = match log2 {
                8 => Swizzle::SW_256B_S,
                12 => Swizzle::SW_4KB_S,
                _ => Swizzle::SW_64KB_D,
            };
            for e in 0..5 {
                let l = Layout::new(&desc(1, 1, 1, 1 << e, swizzle)).unwrap();
                let [w, h, d] = l.block;
                assert_eq!(u64::from(w * h * d) << e, 1 << log2, "{log2} {e}");
                // The table covers exactly the block's coordinates.
                let table = l.table.expect("addressable").0;
                assert_eq!(table.axes[0].len() as u32, w);
                assert_eq!(table.axes[1].len() as u32, h);
            }
        }
        // 64 KiB, 16-byte elements: 64x64 (a 256x256 BC7 texture).
        let l = Layout::new(&desc(64, 64, 1, 16, Swizzle::SW_64KB_D)).unwrap();
        assert_eq!(l.block, [64, 64, 1]);
        assert_eq!((l.size, l.alignment), (65536, 65536));
    }

    /// Every element of every mip and slice lands on its own address, inside
    /// the texture, and tiling then detiling gives the rows back.
    #[test]
    fn addresses_are_a_bijection_and_copies_round_trip() {
        let cases = [
            desc(64, 64, 7, 16, Swizzle::SW_64KB_D),
            desc(100, 60, 7, 4, Swizzle::SW_64KB_D),
            desc(250, 175, 8, 8, Swizzle::SW_4KB_S),
            desc(33, 17, 6, 1, Swizzle::SW_4KB_D),
            desc(40, 9, 3, 2, Swizzle::SW_64KB_S),
            desc(30, 20, 5, 4, Swizzle::LINEAR),
            desc(83, 31, 6, 1, Swizzle::SW_256B_S),
            Desc {
                block: 4,
                ..desc(109, 71, 6, 16, Swizzle::SW_256B_D)
            },
            Desc {
                depth: 3,
                ..desc(70, 70, 4, 16, Swizzle::SW_4KB_S)
            },
            Desc {
                dimension: Dimension::Tex3d,
                depth: 16,
                ..desc(64, 32, 7, 4, Swizzle::SW_4KB_S)
            },
        ];
        for d in cases {
            let l = Layout::new(&d).unwrap();
            let mut seen = vec![false; l.size as usize];
            let mut tiled = vec![0u8; l.size as usize];
            let n = d.element_bytes as usize;
            let slices = if d.dimension == Dimension::Tex3d { 1 } else { d.depth };
            for slice in 0..slices {
                for mip in 0..d.mips {
                    let m = l.mips[mip as usize];
                    let active = m.width as usize * n;
                    let row = active + 13;
                    let plane = row * m.height as usize + 11;
                    let linear: Vec<u8> = (0..plane * m.depth as usize)
                        .map(|i| (i * 7 + mip as usize * 13 + slice as usize) as u8)
                        .collect();
                    l.tile(&mut tiled, mip, slice, &linear, row, plane).unwrap();
                    let mut back = vec![0xcc; linear.len()];
                    l.detile(&tiled, mip, slice, &mut back, row, plane).unwrap();
                    for z in 0..m.depth {
                        let base = z as usize * plane;
                        for y in 0..m.height {
                            let start = base + y as usize * row;
                            assert_eq!(back[start..start + active], linear[start..start + active]);
                            assert!(back[start + active..start + row].iter().all(|&b| b == 0xcc));
                            for x in 0..m.width {
                                let at = l.offset(mip, x, y, slice + z).unwrap() as usize;
                                let source = start + x as usize * n;
                                assert_eq!(tiled[at..at + n], linear[source..source + n]);
                                assert!(at + n <= seen.len(), "{d:?} mip {mip} outside");
                                assert!(at.is_multiple_of(n));
                                assert!(!seen[at], "{d:?} mip {mip} ({x},{y},{z}) twice");
                                seen[at] = true;
                            }
                        }
                        assert!(back[base + plane - 11..base + plane].iter().all(|&b| b == 0xcc));
                    }
                }
            }
        }
    }

    #[test]
    fn tiled_chunks_match_element_offsets_with_odd_row_pitches() {
        for swizzle in [
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ] {
            for n in [1, 2, 4, 8, 16] {
                let l = Layout::new(&Desc {
                    depth: 2,
                    ..desc(73, 39, 7, n, swizzle)
                })
                .unwrap();
                let n = n as usize;
                let tiled: Vec<_> = (0..l.size)
                    .map(|i| (i.wrapping_mul(0x9e37_79b9) >> 24) as u8)
                    .collect();
                let mut retiled = vec![0xbb; tiled.len()];
                let mut expected_tiled = retiled.clone();
                for slice in 0..l.slices {
                    for (mip, m) in l.mips.iter().enumerate() {
                        let mip = mip as u32;
                        let bytes = m.width as usize * n;
                        let pitch = bytes + 3;
                        // Keep padding between rows, with exactly the active
                        // bytes in the last row.
                        let len = (m.height as usize - 1) * pitch + bytes;
                        let mut linear = vec![0xcc; len];
                        let mut expected = linear.clone();
                        for y in 0..m.height {
                            for x in 0..m.width {
                                let src = l.offset(mip, x, y, slice).unwrap() as usize;
                                let dst = y as usize * pitch + x as usize * n;
                                expected[dst..][..n].copy_from_slice(&tiled[src..][..n]);
                                expected_tiled[src..][..n].copy_from_slice(&tiled[src..][..n]);
                            }
                        }
                        l.detile(&tiled, mip, slice, &mut linear, pitch, len)
                            .unwrap();
                        assert_eq!(linear, expected, "{swizzle:?} {n} mip {mip} slice {slice}");
                        l.tile(&mut retiled, mip, slice, &expected, pitch, len)
                            .unwrap();
                    }
                }
                assert_eq!(retiled, expected_tiled, "{swizzle:?} {n}");
            }
        }
    }

    /// Hand-checked: in a 64 KiB `D` block of 4-byte elements, x bits go to
    /// address bits 2, 3, 6, 9, 11, 13, 15 and y bits to 4, 5, 7, 8, 10, 12,
    /// 14; a 4 KiB `S` block of 16-byte elements is 16x16 with y first.
    #[test]
    fn hand_checked_addresses() {
        let l = Layout::new(&desc(128, 128, 1, 4, Swizzle::SW_64KB_D)).unwrap();
        assert_eq!(l.offset(0, 1, 0, 0), Ok(1 << 2));
        assert_eq!(l.offset(0, 4, 0, 0), Ok(1 << 6));
        assert_eq!(l.offset(0, 0, 4, 0), Ok(1 << 7));
        assert_eq!(l.offset(0, 0, 8, 0), Ok(1 << 8));
        assert_eq!(l.offset(0, 64, 64, 0), Ok((1 << 15) | (1 << 14)));
        let l = Layout::new(&desc(32, 32, 1, 16, Swizzle::SW_4KB_S)).unwrap();
        assert_eq!(l.block, [16, 16, 1]);
        assert_eq!(l.offset(0, 0, 1, 0), Ok(1 << 4));
        assert_eq!(l.offset(0, 1, 0, 0), Ok(1 << 6));
        // Blocks row by row: (16, 0) is the second block, (0, 16) the third.
        assert_eq!(l.offset(0, 16, 0, 0), Ok(4096));
        assert_eq!(l.offset(0, 0, 16, 0), Ok(8192));
    }

    #[test]
    fn layouts_share_identical_swizzle_tables() {
        for (swizzle, kind, dimension, block_log2) in [
            (Swizzle::SW_256B_S, 0, Dimension::Tex2d, 8),
            (Swizzle::SW_256B_D, 1, Dimension::Tex2d, 8),
            (Swizzle::SW_4KB_S, 0, Dimension::Tex2d, 12),
            (Swizzle::SW_4KB_D, 1, Dimension::Tex2d, 12),
            (Swizzle::SW_64KB_S, 0, Dimension::Tex2d, 16),
            (Swizzle::SW_64KB_D, 1, Dimension::Tex2d, 16),
            (Swizzle::SW_4KB_S, 2, Dimension::Tex3d, 12),
            (Swizzle::SW_64KB_S, 2, Dimension::Tex3d, 16),
        ] {
            for element_log2 in 0..5 {
                let d = Desc {
                    dimension,
                    depth: 8,
                    ..desc(128, 96, 7, 1 << element_log2, swizzle)
                };
                let first = Layout::new(&d).unwrap();
                let second = Layout::new(&Desc {
                    width: 32,
                    height: 24,
                    mips: 3,
                    depth: 1,
                    ..d
                })
                .unwrap();
                let expected = pattern(kind, element_log2, block_log2).map(|bits| spread(&bits));
                let table = first.table.expect("addressable layout has a table").0;
                for (axis, expected) in table.axes.iter().zip(&expected) {
                    assert_eq!(&**axis, &expected[..]);
                }
                assert_eq!(first.table, second.table);
                assert_eq!(first.table, first.clone().table);
            }
        }
    }

    /// A 256x256 BC7 chain in 64 KiB `D`: one tail block holding mips 1-8,
    /// then mip 0; mip 1 sits at x = 32 elements, 32 KiB into the tail.
    #[test]
    fn mip_tail_comes_first() {
        let l = Layout::new(&desc(64, 64, 9, 16, Swizzle::SW_64KB_D)).unwrap();
        assert_eq!(l.first_tail_mip, 1);
        assert_eq!(l.size, 2 * 65536);
        assert_eq!(l.mips[0].offset, 65536);
        assert_eq!(
            l.mips[1].tail,
            Some(Tail {
                offset: 32768,
                x: 32,
                y: 0
            })
        );
        assert_eq!(l.offset(1, 0, 0, 0), Ok(32768));
        // 4 KiB blocks hold fewer tail mips: 16x16 BC7 mips stay outside.
        let l = Layout::new(&desc(64, 64, 9, 16, Swizzle::SW_4KB_S)).unwrap();
        assert_eq!(l.first_tail_mip, 3);
        assert_eq!(l.mips[2].offset, 4096);
        assert_eq!(l.mips[1].offset, 8192);
        assert_eq!(l.mips[0].offset, 8192 + 16384);
    }

    /// A volume deeper than its block keeps its whole chain in the tail when
    /// every mip's width and height fit it (addrlib's `mipChainInTail`): each
    /// depth slab has its own tail block, holding that slab's slices of
    /// every mip. 16x16x64 in 64 KiB `S` blocks of 32x32x16 is four slabs
    /// of one block; mip 1's 32 slices span the first two. Addresses from
    /// addrlib, as in [`layouts_match_addrlib`].
    #[test]
    fn deep_volumes_keep_their_chain_in_each_slabs_tail() {
        let l = Layout::new(&Desc {
            dimension: Dimension::Tex3d,
            depth: 64,
            ..desc(16, 16, 4, 4, Swizzle::SW_64KB_S)
        })
        .unwrap();
        assert_eq!(l.block, [32, 32, 16]);
        assert_eq!((l.first_tail_mip, l.size), (0, 4 * 65536));
        for (mip, x, y, z, address) in [
            (0, 0, 0, 0, 32768),
            (0, 0, 0, 15, 42128),
            (0, 0, 0, 16, 65536 + 32768),
            (0, 15, 15, 63, 3 * 65536 + 49148),
            (1, 0, 0, 0, 16384),
            (1, 0, 0, 16, 65536 + 16384),
            (1, 0, 0, 31, 65536 + 25744),
            (2, 0, 0, 0, 4096),
            (3, 1, 1, 7, 3740),
        ] {
            let at = l.offset(mip, x, y, z);
            assert_eq!(at, Ok(address), "mip {mip} ({x},{y},{z})");
        }
    }

    /// Layouts as AMD's addrlib computes them (Mesa `src/amd/addrlib` at ed09d38,
    /// `Addr2ComputeSurfaceInfo` and `Addr2ComputeSurfaceAddrFromCoord`,
    /// Navi 21 settings, no pipe-bank XOR): its surface size, its first mip
    /// in the tail (`mipChainInTail` is 0; linear has no tail) and an
    /// FNV-1a hash of the address of every element (mips in order, then
    /// slices, rows and columns; 8 little-endian bytes each). Element sizes
    /// 1-16 bytes, block compression, arrays, mip tails and deep volumes, in
    /// every mode [`Layout::offset`] addresses.
    #[test]
    fn layouts_match_addrlib() {
        use Dimension::{Tex1d, Tex2d, Tex3d};
        #[rustfmt::skip]
        let cases = [
            // mode, dimension, element bytes, texels per element side,
            // [width, height, depth or array], mips,
            //     (size, first tail mip, hash)
            (Swizzle::SW_256B_S, Tex2d, 1, 1, [83, 31, 1], 6,
                (5120, 6, 0x435e_9cad_96ff_dd81)),
            (Swizzle::SW_256B_D, Tex2d, 16, 4, [109, 71, 1], 6,
                (13824, 6, 0xbc2b_b84f_c528_7cb3)),
            (Swizzle::SW_4KB_S, Tex2d, 8, 1, [250, 175, 1], 8,
                (495616, 4, 0x1e87_7240_4dcd_c56e)),
            (Swizzle::SW_4KB_S, Tex2d, 16, 1, [70, 70, 3], 4,
                (479232, 4, 0xf948_6d1d_511c_d75c)),
            (Swizzle::SW_4KB_D, Tex2d, 1, 1, [33, 17, 1], 6,
                (8192, 1, 0xaae1_0e3f_15a1_892e)),
            (Swizzle::SW_64KB_S, Tex2d, 2, 1, [40, 9, 1], 3,
                (65536, 0, 0xf7a3_7fe6_41c2_d565)),
            (Swizzle::SW_64KB_S, Tex2d, 4, 1, [100, 60, 6], 7,
                (786432, 1, 0xe6b7_50a0_b65e_09a3)),
            (Swizzle::SW_64KB_S, Tex2d, 8, 1, [65, 33, 1], 7,
                (131072, 1, 0xdf0a_7ddb_9b93_41ee)),
            (Swizzle::SW_64KB_D, Tex2d, 16, 4, [256, 256, 1], 9,
                (131072, 1, 0xe569_7630_03d8_3e28)),
            (Swizzle::SW_64KB_D, Tex2d, 4, 1, [100, 60, 1], 7,
                (131072, 1, 0xb1db_1641_adaf_77a6)),
            (Swizzle::SW_64KB_D, Tex2d, 1, 1, [255, 129, 2], 8,
                (262144, 1, 0xd706_42f5_9a01_5115)),
            (Swizzle::LINEAR, Tex2d, 4, 1, [30, 20, 1], 5,
                (10240, 5, 0x819a_9c12_81e6_40f2)),
            (Swizzle::LINEAR, Tex2d, 2, 1, [17, 9, 3], 5,
                (15360, 5, 0xbf1a_74f1_7803_df62)),
            (Swizzle::LINEAR, Tex1d, 4, 1, [1000, 1, 1], 10,
                (9216, 10, 0xd37e_f9ac_a5de_cab4)),
            (Swizzle::SW_4KB_S, Tex3d, 4, 1, [64, 32, 16], 7,
                (188416, 3, 0xf06b_d42a_7183_90e6)),
            (Swizzle::SW_4KB_S, Tex3d, 4, 1, [4, 4, 16], 5,
                (8192, 0, 0xbf87_001b_ad72_d375)),
            (Swizzle::SW_4KB_S, Tex3d, 1, 1, [1, 1, 17], 2,
                (8192, 0, 0xcdf4_4ee3_33e5_e03d)),
            (Swizzle::SW_64KB_S, Tex3d, 4, 1, [16, 16, 64], 4,
                (262144, 0, 0x5d1a_a7af_c371_e8e5)),
            (Swizzle::SW_64KB_S, Tex3d, 1, 1, [8, 8, 128], 4,
                (262144, 0, 0x8fec_f010_6542_6225)),
            (Swizzle::SW_64KB_S, Tex3d, 16, 1, [33, 17, 40], 6,
                (1966080, 3, 0xec9c_fd44_b89c_2fd5)),
            (Swizzle::LINEAR, Tex3d, 4, 1, [9, 7, 5], 3,
                (16640, 3, 0x6d5b_351d_4a3d_7b5a)),
        ];
        for (swizzle, dimension, element_bytes, block, extent, mips, expected) in cases {
            let [width, height, depth] = extent;
            let d = Desc {
                dimension,
                width,
                height,
                depth,
                mips,
                element_bytes,
                block,
                samples: 1,
                swizzle,
            };
            let l = Layout::new(&d).unwrap();
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for (mip, m) in (0..).zip(&l.mips) {
                let slices = if dimension == Tex3d { m.depth } else { depth };
                for z in 0..slices {
                    for y in 0..m.height {
                        for x in 0..m.width {
                            for byte in l.offset(mip, x, y, z).unwrap().to_le_bytes() {
                                h = (h ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
                            }
                        }
                    }
                }
            }
            assert_eq!((l.size, l.first_tail_mip, h), expected, "{d:?}");
        }
    }

    /// The smaller mips lie first: they are read from the memory that holds
    /// them alone, as from the whole texture's.
    #[test]
    fn smaller_mips_need_only_the_start_of_the_texture() {
        for swizzle in [Swizzle::SW_4KB_S, Swizzle(9)] {
            let l = Layout::new(&Desc { block: 4, ..desc(1024, 1024, 9, 8, swizzle) }).unwrap();
            assert_eq!(l.bytes_from(0), l.size);
            let needs: Vec<u64> = (0..9).map(|mip| l.bytes_from(mip)).collect();
            assert!(needs.windows(2).all(|w| w[0] >= w[1]), "{needs:?}");
            assert!(needs[3] * 4 < l.size, "{needs:?}");
            let tiled: Vec<u8> = (0..l.size).map(|i| ((i * 7) >> 3) as u8).collect();
            for mip in 1..9 {
                let m = l.mips[mip as usize];
                let pitch = m.width as usize * 8;
                let read = |tiled: &[u8]| {
                    let mut linear = vec![0; pitch * m.height as usize];
                    l.detile(tiled, mip, 0, &mut linear, pitch, pitch * m.height as usize).map(|()| linear)
                };
                let len = l.bytes_from(mip) as usize;
                assert_eq!(read(&tiled[..len]), read(&tiled));
                assert_eq!(read(&tiled[..len - 1]), Err(Error::TooSmall));
            }
        }
        // Slices each hold their chain: the whole texture.
        let l = Layout::new(&Desc { depth: 2, block: 4, ..desc(1024, 1024, 9, 8, Swizzle::SW_4KB_S) }).unwrap();
        assert_eq!(l.bytes_from(4), l.size);
    }

    #[test]
    fn depth_stencil_is_two_planes() {
        let t = Texture::new(&TextureDesc {
            dimension: Dimension::Tex2d,
            width: 1920,
            height: 1080,
            depth_or_array: 1,
            mips: 1,
            format: 20,
            samples: 1,
            swizzle: Swizzle::SW_64KB_Z_X,
        })
        .unwrap();
        assert_eq!(t.planes.len(), 2);
        // 4-byte depth in 128x128 blocks, 1-byte stencil in 256x256 blocks.
        assert_eq!(t.planes[0].layout.size, 1920 * 1152 * 4);
        assert_eq!(t.planes[1].offset, t.planes[0].layout.size);
        assert_eq!(t.planes[1].layout.size, 2048 * 1280);
        assert!(!t.planes[0].layout.addressable());
    }

    #[test]
    fn texture_copies_reject_overflowing_pitches() {
        let layout = Layout::new(&desc(4, 2, 1, 4, Swizzle::LINEAR)).unwrap();
        let mut tiled = vec![0; layout.size as usize];
        let mut linear = [0; 32];
        assert_eq!(
            layout.detile(&tiled, 0, 0, &mut linear, usize::MAX, 0),
            Err(Error::TooSmall)
        );
        assert_eq!(
            layout.tile(&mut tiled, 0, 0, &linear, usize::MAX, 0),
            Err(Error::TooSmall)
        );
    }

    fn volume_pitch_layout(swizzle: Swizzle) -> Layout {
        Layout::new(&Desc {
            dimension: Dimension::Tex3d,
            depth: 2,
            ..desc(4, 2, 1, 4, swizzle)
        })
        .unwrap()
    }

    #[test]
    fn depth_pitch_rejects_overlapping_detile() {
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S] {
            let l = volume_pitch_layout(swizzle);
            let tiled = vec![0x42; l.size as usize];
            let mut linear = [0xcc; 72];

            for pitch in [0, 16, 35] {
                assert_eq!(
                    l.detile(&tiled, 0, 0, &mut linear, 20, pitch),
                    Err(Error::TooSmall),
                    "{swizzle:?}, pitch {pitch}"
                );

                assert_eq!(linear, [0xcc; 72]);
            }
        }
    }

    #[test]
    fn depth_pitch_rejects_overlapping_tile() {
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S] {
            let l = volume_pitch_layout(swizzle);
            let mut tiled = vec![0xcc; l.size as usize];
            let linear = [0x42; 72];

            for pitch in [0, 16, 35] {
                assert_eq!(
                    l.tile(&mut tiled, 0, 0, &linear, 20, pitch),
                    Err(Error::TooSmall),
                    "{swizzle:?}, pitch {pitch}"
                );

                assert!(tiled.iter().all(|&b| b == 0xcc));
            }
        }
    }

    #[test]
    fn depth_pitch_accepts_exact_and_padded_slices() {
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S] {
            let l = volume_pitch_layout(swizzle);

            for pitch in [36usize, 40, 64] {
                let len = pitch + 36;
                let mut tiled = vec![0; l.size as usize];

                let linear: Vec<u8> = (0..len).map(|i| i as u8).collect();

                let mut back = vec![0xcc; len];

                l.tile(&mut tiled, 0, 0, &linear, 20, pitch).unwrap();

                l.detile(&tiled, 0, 0, &mut back, 20, pitch).unwrap();

                for z in 0..2 {
                    for y in 0..2 {
                        let start = z * pitch + y * 20;

                        assert_eq!(back[start..start + 16], linear[start..start + 16]);
                    }
                }
            }
        }
    }

    #[test]
    fn volume_copy_rejects_overflowing_depth_pitch() {
        let layout = Layout::new(&Desc {
            dimension: Dimension::Tex3d,
            depth: 3,
            ..desc(4, 2, 1, 4, Swizzle::LINEAR)
        })
        .unwrap();
        let tiled = vec![0; layout.size as usize];
        let mut linear = [0; 96];
        assert_eq!(
            layout.detile(&tiled, 0, 0, &mut linear, 16, usize::MAX),
            Err(Error::TooSmall)
        );
    }

    #[test]
    fn bad_descriptions_and_buffers_are_refused() {
        assert_eq!(
            Layout::new(&desc(0, 4, 1, 4, Swizzle::SW_4KB_S)),
            Err(Error::Invalid)
        );
        assert_eq!(
            Layout::new(&desc(4, 4, 1, 12, Swizzle::SW_4KB_S)),
            Err(Error::Invalid)
        );
        assert_eq!(
            Layout::new(&desc(4, 4, 1, 4, Swizzle(3))),
            Err(Error::Invalid)
        );
        let l = Layout::new(&desc(64, 64, 1, 4, Swizzle::SW_4KB_S)).unwrap();
        let mut out = vec![0; 64 * 64 * 4];
        assert_eq!(
            l.detile(&[0; 100], 0, 0, &mut out, 256, 0),
            Err(Error::TooSmall)
        );
        assert_eq!(l.offset(0, 64, 0, 0), Err(Error::Invalid));
    }

    /// The micro-tile patterns are the only source of the strip plans, so
    /// every pattern a layout can use must have a plan the walk can copy:
    /// whole runs of 4, 8, 16 or 32 bytes, coalesced into 32- or 64-byte
    /// strips where the layout allows.
    #[test]
    fn swizzle_tables_select_coalesced_strips_for_all_patterns() {
        for block_log2 in [8u32, 12, 16] {
            for element_log2 in 0..5 {
                assert_eq!(
                    swizzle_table(0, element_log2, block_log2).strip,
                    StripKind::Rows4x16,
                    "thin S, {element_log2} bytes, block {block_log2}"
                );
            }
            assert_eq!(swizzle_table(1, 0, block_log2).strip, StripKind::SingleRow);
            for element_log2 in 1..3 {
                assert_eq!(
                    swizzle_table(1, element_log2, block_log2).strip,
                    StripKind::Rows4x16
                );
            }
            assert_eq!(swizzle_table(1, 3, block_log2).strip, StripKind::Rows2x16);
            assert_eq!(swizzle_table(1, 4, block_log2).strip, StripKind::Rows2x32);
        }
        // Every table any layout can select copies whole fixed-size runs;
        // thick blocks (4 KiB and 64 KiB only) copy one row at a time.
        for kind in 0..3 {
            for element_log2 in 0..5 {
                for block_log2 in [8u32, 12, 16] {
                    if kind == 2 && block_log2 == 8 {
                        continue;
                    }
                    let table = swizzle_table(kind, element_log2, block_log2);
                    let elem_bytes = 1usize << element_log2;
                    assert_eq!(table.run_elems * elem_bytes, table.run_bytes);
                    assert!(
                        matches!(table.run_bytes, 4 | 8 | 16 | 32),
                        "kind {kind}, {element_log2} bytes, block {block_log2}: run {}",
                        table.run_bytes
                    );
                    // The column runs describe the real (contiguous, aligned)
                    // offsets, so `copy_row_runs` may index blocks by chunk.
                    let bw = table.axes[0].len();
                    assert_eq!(table.col_runs.len(), bw / table.run_elems);
                    for (c, &run) in table.col_runs.iter().enumerate() {
                        let base = run as usize * table.run_bytes;
                        for k in 0..table.run_elems {
                            assert_eq!(
                                table.axes[0][c * table.run_elems + k] as usize,
                                base + k * elem_bytes
                            );
                        }
                    }
                    for offsets in &table.axes[1..] {
                        assert!(
                            offsets
                                .iter()
                                .all(|&o| (o as usize).is_multiple_of(table.run_bytes))
                        );
                    }
                    if table.strip == StripKind::SingleRow {
                        assert!(table.col_strips.is_empty());
                        continue;
                    }
                    let (rows, strip_bytes) = match table.strip {
                        StripKind::Rows4x16 => (4usize, 64usize),
                        StripKind::Rows2x32 => (2, 64),
                        StripKind::Rows2x16 => (2, 32),
                        StripKind::SingleRow => unreachable!(),
                    };
                    let bh = table.axes[1].len();
                    assert_eq!(table.col_strips.len(), bw / table.run_elems);
                    for (c, &strip) in table.col_strips.iter().enumerate() {
                        assert_eq!(
                            strip as usize * strip_bytes,
                            table.axes[0][c * table.run_elems] as usize
                        );
                    }
                    for y in (0..bh).step_by(rows) {
                        let base = table.axes[1][y] as usize;
                        assert!(base.is_multiple_of(strip_bytes));
                        for k in 1..rows {
                            assert_eq!(table.axes[1][y + k] as usize, base + k * table.run_bytes);
                        }
                    }
                    if kind == 2 {
                        panic!(
                            "thick pattern {element_log2} bytes, block {block_log2} is not a strip"
                        );
                    }
                }
            }
        }
    }

    fn layout_desc(
        dimension: Dimension,
        [width, height, depth]: [u32; 3],
        mips: u32,
        element_bytes: u32,
        block: u32,
        swizzle: Swizzle,
    ) -> Desc {
        Desc {
            dimension,
            width,
            height,
            depth,
            mips,
            element_bytes,
            block,
            samples: 1,
            swizzle,
        }
    }

    fn fill_pattern(buffer: &mut [u8], seed: u64) {
        let mut x = seed ^ 0x9e37_79b9_7f4a_7c15;
        for chunk in buffer.chunks_mut(8) {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            let bytes = x.wrapping_mul(0x2545_f491_4f6c_dd1d).to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }

    /// The walk before coalesced strips, kept as an oracle: it derives every
    /// address from `pattern`/`spread` directly and copies one contiguous
    /// run at a time, so a wrong table or strip plan shows up as a byte
    /// difference. Its validation matches the production walk, so error
    /// results can be compared too.
    fn reference_walk<const DETILE: bool>(
        l: &Layout,
        src: &[u8],
        dst: &mut [u8],
        mip: u32,
        slice: u32,
        row_pitch: usize,
        depth_pitch: usize,
    ) -> Result<(), Error> {
        let m = l.mips.get(mip as usize).ok_or(Error::Invalid)?;
        let depth = m.depth;
        let first = if l.desc.dimension == Dimension::Tex3d {
            if slice != 0 {
                return Err(Error::Invalid);
            }
            0
        } else {
            slice
        };
        if first >= l.slices {
            return Err(Error::Invalid);
        }
        if !l.addressable() {
            return Err(Error::Unsupported);
        }
        let n = l.desc.element_bytes as usize;
        let bytes = m.width as usize * n;
        let slice_bytes = (m.height as usize - 1)
            .checked_mul(row_pitch)
            .and_then(|offset| offset.checked_add(bytes))
            .ok_or(Error::TooSmall)?;
        if depth > 1 && depth_pitch < slice_bytes {
            return Err(Error::TooSmall);
        }
        let need = (depth as usize - 1)
            .checked_mul(depth_pitch)
            .and_then(|offset| offset.checked_add(slice_bytes))
            .ok_or(Error::TooSmall)?;
        let (tiled_len, linear_len) = if DETILE {
            (src.len(), dst.len())
        } else {
            (dst.len(), src.len())
        };
        let tiled_need = if DETILE { l.bytes_from(mip) } else { l.size };
        if tiled_len < tiled_need as usize || linear_len < need || row_pitch < bytes {
            return Err(Error::TooSmall);
        }
        if l.desc.swizzle == Swizzle::LINEAR {
            for z in 0..depth {
                let (s, _) = l.split(first + z);
                let base = u64::from(s) * l.slice_size + m.offset;
                for y in 0..m.height {
                    let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                    let tiled_row = (base + u64::from(y) * u64::from(m.pitch) * n as u64) as usize;
                    copy_run::<DETILE>(src, dst, tiled_row, linear_row, bytes);
                }
            }
            return Ok(());
        }
        let kind = if l.thick {
            2
        } else {
            usize::from(l.desc.swizzle.display())
        };
        let block_log2 = l.desc.swizzle.block_log2().expect("tiled swizzle");
        let pattern = pattern(kind, l.desc.element_bytes.trailing_zeros(), block_log2)
            .map(|bits| spread(&bits));
        let log2 = l.alignment.trailing_zeros();
        let [bw, bh, _] = l.block;
        let row = |y: u32, z: u32| {
            let y = y + m.tail.map_or(0, |t| t.y);
            let blocks = u64::from(y / bh) * u64::from(m.pitch / bw);
            (blocks << log2) + u64::from(pattern[1][(y % bh) as usize] | pattern[2][z as usize])
        };
        let column = |x: u32| {
            let x = x + m.tail.map_or(0, |t| t.x);
            (u64::from(x / bw) << log2) + u64::from(pattern[0][(x % bw) as usize])
        };
        let mut runs = Vec::new();
        let mut first_linear = 0;
        let mut first_tiled = column(0) as usize;
        for x in 1..m.width {
            let offset = column(x) as usize;
            let at = x as usize * n;
            if offset != first_tiled + (at - first_linear) {
                runs.push((first_tiled, first_linear, at - first_linear));
                first_tiled = offset;
                first_linear = at;
            }
        }
        runs.push((first_tiled, first_linear, bytes - first_linear));
        for z in 0..depth {
            let (s, inner) = l.split(first + z);
            let base = u64::from(s) * l.slice_size + m.offset;
            for y in 0..m.height {
                let linear_row = z as usize * depth_pitch + y as usize * row_pitch;
                let tiled_row = (base + row(y, inner)) as usize;
                for &(tiled, linear, len) in &runs {
                    copy_run::<DETILE>(src, dst, tiled_row + tiled, linear_row + linear, len);
                }
            }
        }
        Ok(())
    }

    /// Xorshift64: a seeded, reproducible source of test layouts.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            items[self.below(items.len() as u64) as usize]
        }
    }

    /// Mips in a full chain for the largest side.
    fn full_chain(sides: &[u32]) -> u32 {
        32 - sides.iter().copied().max().unwrap_or(1).leading_zeros()
    }

    /// Any description, valid or not: `Layout::new` sorts them out.
    fn random_desc(rng: &mut Rng) -> Desc {
        let dimension = rng.pick(&[Dimension::Tex1d, Dimension::Tex2d, Dimension::Tex3d]);
        let width = 1 + rng.below(300) as u32;
        let height = match dimension {
            Dimension::Tex1d => 1,
            _ => 1 + rng.below(300) as u32,
        };
        let depth = match dimension {
            Dimension::Tex3d => 1 + rng.below(40) as u32,
            _ => 1 + rng.below(4) as u32,
        };
        let sides: &[u32] = match dimension {
            Dimension::Tex3d => &[width, height, depth],
            _ => &[width, height],
        };
        let mips = 1 + rng.below(u64::from(full_chain(sides))) as u32;
        let samples = if rng.below(16) == 0 {
            rng.pick(&[2, 4])
        } else {
            1
        };
        Desc {
            samples,
            ..layout_desc(
                dimension,
                [width, height, depth],
                mips,
                rng.pick(&[1, 2, 4, 8, 16]),
                rng.pick(&[1, 4]),
                Swizzle(rng.below(30) as u32),
            )
        }
    }

    fn assert_same_bytes(got: &[u8], want: &[u8], what: &str) {
        assert_eq!(got.len(), want.len(), "{what}: length");
        if got == want {
            return;
        }
        if let Some(at) = got.iter().zip(want).position(|(a, b)| a != b) {
            panic!(
                "{what}: first difference at byte {at}: got {:#04x}, want {:#04x}",
                got[at], want[at]
            );
        }
    }

    /// Detiles and tiles every mip (and one past the last) of `l` with the
    /// coalesced walk and the reference, over random pitches, buffer lengths
    /// (exact, one short, whole texture) and slices (one past the last
    /// included), and compares the results and the whole buffers: bytes
    /// outside the subresource and in row padding must stay untouched.
    fn check_against_reference(l: &Layout, rng: &mut Rng) {
        let n = l.desc.element_bytes as usize;
        let slices = if l.desc.dimension == Dimension::Tex3d {
            1
        } else {
            l.slices
        };
        let mut tiled_full = vec![0u8; l.size as usize];
        fill_pattern(&mut tiled_full, rng.next());
        for mip in 0..=l.desc.mips {
            let (width, height, depth) = l
                .mips
                .get(mip as usize)
                .map_or((1, 1, 1), |m| (m.width, m.height, m.depth));
            let bytes = width as usize * n;
            let from = l.bytes_from(mip) as usize;
            for trial in 0..2 {
                let row_pitch = bytes + rng.pick(&[0, 3, 256]);
                let depth_pitch = row_pitch * height as usize + rng.pick(&[0, 5]);
                let need =
                    (depth as usize - 1) * depth_pitch + (height as usize - 1) * row_pitch + bytes;
                // Trial 0 fits; trial 1 may be short or name a missing slice.
                let (linear_len, tiled_len, slice) = if trial == 0 {
                    let slice = rng.below(u64::from(slices)) as u32;
                    (need, rng.pick(&[from, l.size as usize]), slice)
                } else {
                    let slice = rng.below(u64::from(slices) + 1) as u32;
                    let tiled_len = rng.pick(&[from.saturating_sub(1), from, l.size as usize]);
                    (need - rng.pick(&[0, 1]), tiled_len, slice)
                };
                let context = format!(
                    "{:?} mip={mip} slice={slice} row_pitch={row_pitch} depth_pitch={depth_pitch} \
                     linear_len={linear_len} tiled_len={tiled_len}",
                    l.desc
                );
                let tiled = &tiled_full[..tiled_len];

                let mut want = vec![0xAAu8; linear_len];
                let mut got = want.clone();
                let want_result =
                    reference_walk::<true>(l, tiled, &mut want, mip, slice, row_pitch, depth_pitch);
                let got_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    l.detile(tiled, mip, slice, &mut got, row_pitch, depth_pitch)
                }))
                .unwrap_or_else(|_| panic!("detile panicked: {context}"));
                assert_eq!(got_result, want_result, "detile result: {context}");
                assert_same_bytes(&got, &want, &format!("detile bytes: {context}"));

                let mut linear = vec![0u8; linear_len];
                fill_pattern(&mut linear, rng.next());
                let mut want = tiled.to_vec();
                let mut got = want.clone();
                let want_result = reference_walk::<false>(
                    l,
                    &linear,
                    &mut want,
                    mip,
                    slice,
                    row_pitch,
                    depth_pitch,
                );
                let got_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    l.tile(&mut got, mip, slice, &linear, row_pitch, depth_pitch)
                }))
                .unwrap_or_else(|_| panic!("tile panicked: {context}"));
                assert_eq!(got_result, want_result, "tile result: {context}");
                assert_same_bytes(&got, &want, &format!("tile bytes: {context}"));
            }
        }
    }

    /// The coalesced walk must stay bit-identical to the run-by-run one for
    /// every supported layout: linear, 256-byte, 4 KiB and 64 KiB swizzles,
    /// thin and thick patterns, block compression, mip tails, odd and
    /// partial blocks, array slices, and rows padded to any pitch.
    #[test]
    fn detile_and_tile_match_the_reference_walk() {
        const SHAPES_2D: [[u32; 2]; 10] = [
            [1, 1],
            [2, 3],
            [15, 17],
            [16, 16],
            [17, 4],
            [255, 257],
            [256, 256],
            [257, 129],
            [1024, 4],
            [4, 1024],
        ];
        const SHAPES_3D: [[u32; 3]; 4] = [[1, 1, 1], [8, 8, 8], [33, 17, 9], [64, 32, 33]];
        const SHAPES_1D: [[u32; 3]; 3] = [[1, 1, 1], [137, 1, 3], [64, 1, 8]];
        let mut rng = Rng(0x1716_5eed_d00d_f00d);
        let check = |d: Desc, rng: &mut Rng| match Layout::new(&d) {
            Ok(l) => {
                check_against_reference(&l, rng);
                1
            }
            Err(_) => 0,
        };
        let mut checked = 0;
        for swizzle in [0, 1, 2, 5, 6, 9, 10].map(Swizzle) {
            for element_bytes in [1, 2, 4, 8, 16] {
                for block in [1, 4] {
                    for [w, h] in SHAPES_2D {
                        for mips in [1, full_chain(&[w, h])] {
                            let d = layout_desc(
                                Dimension::Tex2d,
                                [w, h, 1],
                                mips,
                                element_bytes,
                                block,
                                swizzle,
                            );
                            checked += check(d, &mut rng);
                        }
                    }
                    for shape in SHAPES_3D {
                        for mips in [1, full_chain(&shape)] {
                            let d = layout_desc(
                                Dimension::Tex3d,
                                shape,
                                mips,
                                element_bytes,
                                block,
                                swizzle,
                            );
                            checked += check(d, &mut rng);
                        }
                    }
                }
            }
        }
        // 7 swizzles x 5 sizes x 2 blocks x 10 shapes x 2 chains, plus the
        // 3D shapes of the 3 swizzles 3D textures can use.
        assert_eq!(checked, 7 * 5 * 2 * 10 * 2 + 3 * 5 * 2 * 4 * 2);
        let mut once_d = 0;
        for swizzle in [
            Swizzle::LINEAR,
            Swizzle::SW_256B_S,
            Swizzle::SW_4KB_S,
            Swizzle::SW_64KB_S,
        ] {
            for element_bytes in [1, 4, 16] {
                for shape in SHAPES_1D {
                    once_d += check(
                        layout_desc(Dimension::Tex1d, shape, 3, element_bytes, 1, swizzle),
                        &mut rng,
                    );
                }
            }
        }
        assert_eq!(once_d, 4 * 3 * 3);
        // Any description: many are invalid, the valid ones are checked.
        let mut random = 0;
        for _ in 0..400 {
            let d = random_desc(&mut rng);
            random += check(d, &mut rng);
        }
        assert!(random > 80, "only {random} random descriptions were valid");
    }

    /// Copies with buffers offset inside a larger allocation and rows packed
    /// tighter than the block: no alignment may be assumed.
    #[test]
    fn detile_and_tile_handle_unaligned_slices_and_tight_pitches() {
        let layout = Layout::new(&layout_desc(
            Dimension::Tex2d,
            [133, 71, 1],
            1,
            4,
            1,
            Swizzle::SW_64KB_S,
        ))
        .unwrap();
        let m = &layout.mips[0];
        let row_pitch = m.width as usize * 4 + 3;
        let depth_pitch = row_pitch * m.height as usize;
        let mut tiled_buf = vec![0u8; layout.size as usize + 3];
        fill_pattern(&mut tiled_buf, 0xABCD_EF01);
        let tiled = &tiled_buf[1..1 + layout.size as usize];
        let mut linear_buf = vec![0xEEu8; depth_pitch + 3];
        let linear = &mut linear_buf[1..1 + depth_pitch];
        let mut retiled_buf = vec![0x33u8; layout.size as usize + 3];
        let retiled = &mut retiled_buf[1..1 + layout.size as usize];

        layout
            .detile(tiled, 0, 0, linear, row_pitch, depth_pitch)
            .unwrap();
        layout
            .tile(retiled, 0, 0, linear, row_pitch, depth_pitch)
            .unwrap();
        for y in 0..m.height {
            for x in 0..m.width {
                let off = layout.offset(0, x, y, 0).unwrap() as usize;
                let lin = y as usize * row_pitch + x as usize * 4;
                assert_eq!(&linear[lin..lin + 4], &tiled[off..off + 4]);
                assert_eq!(&retiled[off..off + 4], &tiled[off..off + 4]);
            }
        }
    }
}
