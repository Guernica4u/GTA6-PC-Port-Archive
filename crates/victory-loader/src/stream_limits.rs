//! Limits of the title's texture streaming that were sized for the console,
//! changed at load (each off without its switch): the batch ring's 16 batches
//! (`VICTORY_TITLE_STREAM_RING=<n>`) and the per-frame caps of a texture level
//! job list (`VICTORY_TITLE_TEX_JOB_CAPS=<x>`), raised; and the limit of its
//! texture level pool (`VICTORY_TITLE_TEX_POOL_MB=<mb>`), lowered.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//!
//! - **The batch ring.** +0x28cb7d0 (`vic_InitStreamBatchRing16`) makes the
//!   ring every streaming read and page operation of the title goes through:
//!   an array of 16 pointers (`mov ecx, 80h ; call alloc`), then one batch
//!   per slot (`call [device + 210h]`, CreateBatch(0x1000, 1, 2, 0)) while
//!   the count (+0x9c3e0bf, a byte) is below 16 (`cmp cl, 10h ; jb`). A
//!   batch that cannot be made ends the loop (two at least, or `int3`).
//!   Every user of the ring wraps its indexes at that count (+0x4f8eca0
//!   `vic_StreamRingGetCurrentBatch`, +0x28c8c90 `vic_StreamRingWaitOldestBatch`,
//!   +0x65c0 `vic_StreamRingRetireCompleted`, the budget's free-slot count
//!   +0x4f2a4d0 reads +0x9c3e0c1), and the two other arrays (+0x9c3e098,
//!   +0x9c3e070) are allocated from it; the pages' busy marks (+0x71bfab0)
//!   are per page, not per slot. When all slots are in flight, the next
//!   batch waits for the oldest one in +0x28c8c90, through the batch's
//!   `+0x248` (+0xe8960, a `Sleep(1)` poll), under the ring's lock.
//!
//!   Here (run 2026-11-27 10:38, `-Fast`, the title's own streaming probe):
//!   while moving, 76-127 batches a second with "at most 16 in flight" in
//!   most 5 s windows, the 64 job lists used up ("at least 0 free of 64",
//!   up to 63 waiting), while our DirectStorage wrote a batch's status 6-22
//!   ms after its enqueue with 2-3.5 of 32 workers busy, and the title found
//!   it done 5-30 ms after that: the ring, not the reads, is full.
//!
//!   `VICTORY_TITLE_STREAM_RING=<n>` (16-64): the array is made for `n`
//!   pointers and the loop runs to `n`. If the title's allocator cannot make
//!   that many batches, the ring keeps those it made (its own path).
//!
//! - **Job list caps.** +0x3bdd9b0 (`vic_SetTexJobListCaps`) sets the caps
//!   the main thread's texture level job list builder checks
//!   (+0xfcf00): 1,024 pages of 64 KiB, 512 changes and 128 new textures a
//!   list outside loading screens, 0x100000 each in them (so a list's
//!   entries, taken from a pool that grows, +0x3bde340, hold any count).
//!   One list a frame at most; at 20-25 frames a second that is 64 MB of
//!   texture pages a frame, and the lists waiting to be issued pile up.
//!
//!   `VICTORY_TITLE_TEX_JOB_CAPS=<x>` (1-4): the three caps outside loading
//!   screens are multiplied by `x`. Kept at 4 or less so a list (at most
//!   `x` x 64 MB of pages) stays well inside the ring's in-flight budget of
//!   512 MB (+0x4f2a440), which a list must fit in to be issued at all.
//!
//! - **The texture level pool's limit.** +0x2479690 (`vic_InitStreamingBudgets`)
//!   sets the bytes of levels the title holds at most: 6,236 MB, or 3,977 MB
//!   on a Series S (+0x9c3e060). A level that would pass it is not taken and
//!   the over-limit mark is set (+0x98d26d0, by +0x221c0c0 and +0x14c640),
//!   which the texture manager asks about as it begins its frame (+0x9da980):
//!   with the mark it takes another cut-off for what it looks at than
//!   without. What it then does was not followed.
//!
//!   The title holds some 3 GB of levels (3,036 MB, peak 3,474, of 6,236 in
//!   play-20261128-164643-fast-softpages), and a card with 11 GB for this
//!   process has 3 to 3.5 GB left for their copies: the layer then lets copies
//!   go by age, where the title knows what it looks at.
//!
//!   `VICTORY_TITLE_TEX_POOL_MB=<mb>` (1,024 to 6,236): the limit. What could
//!   break: textures that stay at few levels, or whose levels are taken and
//!   let go over and over at the limit; and what else reads the limit
//!   (+0x19f4df0, +0xc17f40) was not followed. Never raised: the memory behind
//!   it is the title's own heaps.
//!
//! Each place's bytes (the whole function prefix) are compared before
//! anything is written; another build of the title is left alone and said so.
//!
//! **The stream budget the launch did not ask for.** The pool's limit is the
//! console's 6,236 MB (3,977 on a Series S), sized for a console's memory.
//! Where neither `VICTORY_STREAM_BUDGET_MB` nor the older
//! `VICTORY_TITLE_TEX_POOL_MB` asks for one, it is derived from the card and
//! the output: a tier by the adapter's dedicated memory and the process's
//! current card budget (`auto_plan`; the tiers the Smart Memory Engine of
//! MiniXS #500/#502 and larp's `a0864080` / #1122 / #2136 reach for), scaled
//! by the output's pixel count and never above 3,500 MB or below 1,024 MB.
//! Cards above 16 GiB keep the title's own (they have the console's memory
//! and more). Only lowering: a tier at or above the title's leaves it.
//!
//! The pool and the ten streaming category budgets are set by the same
//! function (+0x2479690); what its fit reads to thin a category that is over
//! its budget are those ten (larp's `g_mem_stream_category_budgets`,
//! 0x98d26e0). Lowering the pool alone would refuse hand-outs without
//! telling the fit what to thin, and lowering the categories with it thins
//! too much: `VICTORY_STREAM_CATEGORIES=keep` (the default) leaves them at
//! the title's own, as larp #2689 does; `=scale` lowers each with the pool's
//! ratio but never below 85 % of the title's own (`category_value`).
//!
//! The switches: `VICTORY_STREAM_BUDGET_MB` (or `VICTORY_TITLE_TEX_POOL_MB`)
//! 1,024 to 6,236, absolute; `VICTORY_STREAM_CATEGORIES=keep|scale`.
//!
//! The host's figures ([`HostMemory`]) are the app's to read (the adapter's
//! dedicated memory and the process budget, DXGI's) and passed in, so this
//! module needs no device of its own.

use crate::constant_ring::Patched;

/// A field of a window: its offset in the window, its width (1 or 4 bytes)
/// and the value the title has there.
pub struct Field {
    pub at: usize,
    pub width: usize,
    pub original: u32,
}

/// A stretch of the title's code compared whole, and the immediates in it
/// that are changed.
pub struct Window {
    pub at: usize,
    pub bytes: &'static [u8],
    pub fields: &'static [Field],
}

/// +0x28cb7d0 up to the loop's `jb`: `push r14 .. ; cmp qword [ring], 0 ;
/// jnz ; mov ecx, 80h ; call alloc ; ... ; call [rax + 210h] ; ... ; inc ecx
/// ; mov [count], cl ; cmp cl, 10h ; jb`.
pub const RING: Window = Window {
    at: 0x28c_b7d0,
    bytes: &[
        0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x83, 0x3d, 0xa7, 0x28, 0x37, 0x07, 0x00, 0x0f, 0x85, 0x14,
        0x01, 0x00, 0x00, 0xb9, 0x80, 0x00, 0x00, 0x00, 0xe8, 0x3f, 0xb9, 0x6c, 0x02, 0x48, 0x8d, 0x35, 0x88, 0xa6, 0x02, 0x05,
        0x48, 0x89, 0x05, 0x89, 0x28, 0x37, 0x07, 0xc6, 0x05, 0xb9, 0x28, 0x37, 0x07, 0x00, 0xc7, 0x05, 0xa8, 0x28, 0x37, 0x07,
        0xff, 0x0f, 0x00, 0x00, 0x48, 0x8b, 0x05, 0x69, 0xa6, 0x02, 0x05, 0x48, 0x89, 0xf1, 0xba, 0x00, 0x10, 0x00, 0x00, 0x41,
        0xb0, 0x01, 0x41, 0xb9, 0x02, 0x00, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x20, 0x00, 0x00, 0x00, 0x00, 0xff, 0x90, 0x10, 0x02,
        0x00, 0x00, 0x0f, 0xb6, 0x0d, 0x82, 0x28, 0x37, 0x07, 0x48, 0x8b, 0x15, 0x44, 0x28, 0x37, 0x07, 0x41, 0x89, 0xc8, 0x41,
        0xc1, 0xe0, 0x03, 0x4a, 0x89, 0x04, 0x02, 0x48, 0x8b, 0x05, 0x32, 0x28, 0x37, 0x07, 0x4a, 0x83, 0x3c, 0x00, 0x00, 0x74,
        0x0f, 0xff, 0xc1, 0x88, 0x0d, 0x5a, 0x28, 0x37, 0x07, 0x80, 0xf9, 0x10, 0x72, 0xa6,
    ],
    fields: &[
        // mov ecx, 80h: the pointer array's bytes.
        Field { at: 0x18, width: 4, original: 0x80 },
        // cmp cl, 10h: the batches made.
        Field { at: 0x97, width: 1, original: 0x10 },
    ],
};

/// The ring's globals the window names (image offsets): the pointer array
/// and the count of batches.
pub const RING_ARRAY: usize = 0x9c3_e088;
pub const RING_COUNT: usize = 0x9c3_e0bf;

/// +0x3bdd9b0, the whole function: `cmp ecx, 1 ; mov eax, 100000h ; mov
/// r9d, 400h ; mov edx, 200h ; mov r8d, 80h ; cmovz r9d, eax ; cmovz edx,
/// eax ; cmovz r8d, eax ; mov [pages], r9d ; mov [changes], edx ; mov [new],
/// r8d ; ret`.
pub const CAPS: Window = Window {
    at: 0x3bd_d9b0,
    bytes: &[
        0x83, 0xf9, 0x01, 0xb8, 0x00, 0x00, 0x10, 0x00, 0x41, 0xb9, 0x00, 0x04, 0x00, 0x00, 0xba, 0x00, 0x02, 0x00, 0x00, 0x41,
        0xb8, 0x80, 0x00, 0x00, 0x00, 0x44, 0x0f, 0x44, 0xc8, 0x0f, 0x44, 0xd0, 0x44, 0x0f, 0x44, 0xc0, 0x44, 0x89, 0x0d, 0xed,
        0x07, 0x06, 0x06, 0x89, 0x15, 0xe3, 0x07, 0x06, 0x06, 0x44, 0x89, 0x05, 0xd8, 0x07, 0x06, 0x06, 0xc3,
    ],
    fields: &[
        // mov r9d, 400h: pages of 64 KiB.
        Field { at: 10, width: 4, original: 0x400 },
        // mov edx, 200h: level changes.
        Field { at: 15, width: 4, original: 0x200 },
        // mov r8d, 80h: new textures.
        Field { at: 21, width: 4, original: 0x80 },
    ],
};

/// The three caps' globals (image offsets): pages, changes, new textures.
pub const CAPS_GLOBALS: [usize; 3] = [0x9c3_e1c8, 0x9c3_e1c4, 0x9c3_e1c0];

/// +0x2479690 up to the store of the pool's limit: `sub rsp, 28h ; call (is it
/// a Series S) ; test al, al ; mov .. ; mov r11, 185c00000h ; cmovnz .. ; mov
/// r9d, 0f8900000h ; .. ; cmovnz r11, r9 ; .. ; mov [limit], r11`.
pub const POOL: Window = Window {
    at: 0x247_9690,
    bytes: &[
        0x48, 0x83, 0xec, 0x28, 0xe8, 0xa7, 0xba, 0xbf, 0xfd, 0x84, 0xc0, 0xb8, 0x00, 0x00, 0x50, 0x40, 0xb9, 0x00, 0x00, 0xf0,
        0x73, 0xba, 0x00, 0x00, 0x60, 0x0f, 0x41, 0xb9, 0x00, 0x00, 0x00, 0x01, 0x41, 0xba, 0x00, 0x00, 0x00, 0x04, 0x41, 0xb8,
        0x00, 0x00, 0x80, 0x0c, 0x49, 0xbb, 0x00, 0x00, 0xc0, 0x85, 0x01, 0x00, 0x00, 0x00, 0x48, 0x0f, 0x45, 0xc8, 0xb8, 0x00,
        0x00, 0x00, 0x06, 0x4d, 0x0f, 0x45, 0xd1, 0x41, 0xb9, 0x00, 0x00, 0x90, 0xf8, 0x48, 0x0f, 0x45, 0xd0, 0xb8, 0x00, 0x00,
        0x40, 0x06, 0x4d, 0x0f, 0x45, 0xd9, 0x4c, 0x0f, 0x45, 0xc0, 0x45, 0x31, 0xc9, 0x48, 0x89, 0x15, 0xf4, 0x8f, 0x45, 0x07,
        0x4c, 0x89, 0x15, 0x0d, 0x90, 0x45, 0x07, 0x48, 0xc7, 0x05, 0x0a, 0x90, 0x45, 0x07, 0x00, 0x00, 0x80, 0x00, 0x48, 0x89,
        0x0d, 0xd3, 0x8f, 0x45, 0x07, 0x48, 0xc7, 0x05, 0xe0, 0x8f, 0x45, 0x07, 0x00, 0x00, 0x00, 0x05, 0x48, 0x89, 0x05, 0xe1,
        0x8f, 0x45, 0x07, 0x4c, 0x89, 0x15, 0xf2, 0x8f, 0x45, 0x07, 0x48, 0xc7, 0x05, 0xef, 0x8f, 0x45, 0x07, 0x00, 0x00, 0x10,
        0x00, 0x4c, 0x89, 0x1d, 0x28, 0x49, 0x7c, 0x07,
    ],
    fields: &[
        // mov r11, 185c00000h: the limit, its low and its high half.
        Field { at: 0x2e, width: 4, original: 0x85c0_0000 },
        Field { at: 0x32, width: 4, original: 0x1 },
        // mov r9d, 0f8900000h: a Series S's.
        Field { at: 0x45, width: 4, original: 0xf890_0000 },
    ],
};

/// The limit's global (image offset).
pub const POOL_LIMIT: usize = 0x9c3_e060;

/// The title's own pool budget, in MiB (the Series X's; a Series S's is
/// 3,977, [`POOL`]'s third field).
pub const TITLE_POOL_MB: u64 = 6_236;

/// The most the auto tier goes to, in MiB (a 16 GiB card; the MiniXS and
/// larp figures stop here).
pub const AUTO_CAP_MB: u64 = 3_500;

/// The least the auto stream budget goes to, in MiB. (larp #2136 floors the
/// automatic budget at 1,536 MiB with a one-third rule; this tier table,
/// from the Smart Memory Engine, puts a 6 GiB card at 1,024, so the floor
/// here is 1,024.)
pub const AUTO_FLOOR_MB: u64 = 1_024;

/// The most dedicated video memory, in MiB, that the auto tier still asks a
/// budget for: 16 GiB. A larger card has the console's memory and more, and
/// keeps the title's own.
pub const AUTO_MOST_MB: u64 = 16 * 1024;

/// The output size the tiers are given for: 4K, the console's front end.
const REFERENCE_PIXELS: u64 = 3840 * 2160;

/// What the app's probes say of the host, for [`auto_plan`]: the adapter's
/// dedicated video memory and the process's current card budget (both MiB,
/// 0 unknown), and the output size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostMemory {
    pub physical_mb: u64,
    pub process_budget_mb: u64,
    pub width: u32,
    pub height: u32,
}

/// What [`auto_plan`] derives: the inputs and the tier and resolution scale
/// they led to, for the log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoPlan {
    pub physical_mb: u64,
    pub process_budget_mb: u64,
    pub width: u32,
    pub height: u32,
    /// The tier for the card ([`tier_mb`]), before the resolution scale.
    pub tier_mb: u64,
    /// The resolution scale in permille ([`resolution_permille`]).
    pub resolution_permille: u64,
    /// The pool asked for, in MiB ([`AUTO_FLOOR_MB`] to [`AUTO_CAP_MB`]).
    pub pool_mb: u32,
}

/// The tier for a card of `physical_mb` MiB of dedicated video memory, in
/// MiB, before the resolution scale:
///
/// ```text
/// up to 6 GiB          1,024
/// 6 to 8 GiB           1,024 + 512 / GiB       (1,536 at 8)
/// 8 to 10 GiB          1,536 + 256 / GiB       (2,048 at 10)
/// 10 to 12 GiB         2,048 + 376 / GiB       (2,800 at 12)
/// 12 to 16 GiB         2,800 + 175 / GiB       (3,500 at 16)
/// above 16 GiB         none (the title's own)
/// ```
///
/// The numbers the Smart Memory Engine of Androtim/MiniXS #500/#502 gives
/// for 6, 8, 10-12 and 16 GiB cards, through larp's `a0864080` (#1122) and
/// #2136; a card under 6 GiB gets the least of them.
pub fn tier_mb(physical_mb: u64) -> Option<u64> {
    if physical_mb == 0 || physical_mb > AUTO_MOST_MB {
        return None;
    }
    let mb = if physical_mb <= 6 * 1024 {
        1_024
    } else if physical_mb <= 8 * 1024 {
        1_024 + (physical_mb - 6 * 1024) * 512 / (2 * 1024)
    } else if physical_mb <= 10 * 1024 {
        1_536 + (physical_mb - 8 * 1024) * 512 / (2 * 1024)
    } else if physical_mb <= 12 * 1024 {
        2_048 + (physical_mb - 10 * 1024) * 752 / (2 * 1024)
    } else {
        2_800 + (physical_mb - 12 * 1024) * 700 / (4 * 1024)
    };
    Some(mb)
}

/// The output's pixel count against 4K's, as a square root in permille: the
/// scale the tier takes for smaller outputs (a smaller frame streams fewer
/// textures), 0.75 for 1080p's quarter of the pixels and 1.0 from 4K on.
/// Never above 1.0: a larger output does not ask for a larger pool than the
/// card's tier.
pub fn resolution_permille(width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 {
        return 1_000;
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    let ratio = pixels.saturating_mul(1_000_000) / REFERENCE_PIXELS;
    ratio.isqrt().clamp(750, 1_000)
}

/// The plan for a host ([`HostMemory`]): the card's tier, scaled to the
/// output's pixels, held to two fifths of what the card and the process's
/// card budget both leave (the process's budget is what the system counts
/// and moves with other programs), floored at [`AUTO_FLOOR_MB`], capped at
/// [`AUTO_CAP_MB`], in whole MiB, and only when it is a lowering (a pool at
/// the title's own leaves it). `None` when the card or the output is
/// unknown, or the card has more than 16 GiB ([`AUTO_MOST_MB`]).
pub fn auto_plan(host: HostMemory) -> Option<AutoPlan> {
    if host.width == 0 || host.height == 0 {
        return None;
    }
    let tier = tier_mb(host.physical_mb)?;
    let resolution_permille = resolution_permille(host.width, host.height);
    let scaled = tier * resolution_permille / 1_000;
    let reachable =
        if host.process_budget_mb == 0 { host.physical_mb } else { host.physical_mb.min(host.process_budget_mb) };
    let amount = scaled
        .min(reachable * 2 / 5)
        .max(AUTO_FLOOR_MB)
        .min(AUTO_CAP_MB)
        .min(TITLE_POOL_MB);
    let pool_mb = amount as u32;
    if u64::from(pool_mb) >= TITLE_POOL_MB {
        return None;
    }
    Some(AutoPlan {
        physical_mb: host.physical_mb,
        process_budget_mb: host.process_budget_mb,
        width: host.width,
        height: host.height,
        tier_mb: tier,
        resolution_permille,
        pool_mb,
    })
}

/// [`auto_plan`]'s pool.
pub fn auto_pool_mb(host: HostMemory) -> Option<u32> {
    auto_plan(host).map(|plan| plan.pool_mb)
}

/// What `VICTORY_STREAM_BUDGET_MB` / `VICTORY_TITLE_TEX_POOL_MB` asks for the
/// pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Nothing,
    Mb(u32),
    /// Set but out of range: said, and nothing is lowered (the title's own
    /// stands; the auto tier does not take the player's place).
    Invalid,
}

/// `VICTORY_STREAM_BUDGET_MB`, else the older `VICTORY_TITLE_TEX_POOL_MB`:
/// the pool asked for, absolute ([`Asked::Mb`]).
pub fn asked_pool_mb() -> Asked {
    for name in ["VICTORY_STREAM_BUDGET_MB", "VICTORY_TITLE_TEX_POOL_MB"] {
        let Ok(spec) = std::env::var(name) else { continue };
        if let Some(mb) = parse_pool(&spec) {
            return Asked::Mb(mb);
        }
        eprintln!("VIctory: {name}={spec}: expected 1024 to 6236 (MB)");
        tracing::warn!(name, value = %spec, "stream budget: expected 1024 to 6236 (MB)");
        return Asked::Invalid;
    }
    Asked::Nothing
}

/// The pool to lower the title's to: the launch's own where it asked for a
/// valid one, the auto tier where it asked for nothing, none otherwise.
pub fn pool_to_apply(asked: &Asked, auto: Option<u32>) -> Option<u32> {
    match *asked {
        Asked::Mb(mb) => Some(mb),
        Asked::Nothing => auto,
        Asked::Invalid => None,
    }
}

/// A streaming category budget the title's +0x2479690 sets: the immediate of
/// the instruction that loads it (an offset in [`POOL`]'s window), and the
/// value the title has there for a Series X and for a Series S.
pub struct CategorySite {
    pub at: usize,
    pub width: usize,
    pub x: u32,
    pub s: u32,
}

/// The ten budgets at 0x98d26e0 (`g_mem_stream_category_budgets`) as the
/// title's +0x2479690 loads them: a Series X's 1,855, 246, 200, 80, 100, 64,
/// 8, 64 and 1 MB (the tenth is 0), a Series S's 1,029 and 96 MB for the
/// first two, 100 for the third, 16 for the fifth and the eighth. Three are
/// immediate stores, the others moves into the registers the stores read;
/// all lie inside [`POOL`]'s window, so its one compare covers the pool and
/// them.
pub const CATEGORY_SITES: [CategorySite; 11] = [
    // mov eax, 40500000h: the Series S's first budget.
    CategorySite { at: 0x0c, width: 4, x: 0, s: 0x4050_0000 },
    // mov ecx, 73f00000h: the Series X's first.
    CategorySite { at: 0x11, width: 4, x: 0x73f0_0000, s: 0 },
    // mov edx, 0f600000h: the Series X's second.
    CategorySite { at: 0x16, width: 4, x: 0x0f60_0000, s: 0 },
    // mov r9d, 1000000h: the Series S's 16 MB budgets.
    CategorySite { at: 0x1c, width: 4, x: 0, s: 0x0100_0000 },
    // mov r10d, 4000000h: the Series X's 64 MB budgets.
    CategorySite { at: 0x22, width: 4, x: 0x0400_0000, s: 0 },
    // mov r8d, 0c800000h: the Series X's third, 200 MB.
    CategorySite { at: 0x28, width: 4, x: 0x0c80_0000, s: 0 },
    // mov eax, 6000000h: the Series S's second, 96 MB.
    CategorySite { at: 0x3b, width: 4, x: 0, s: 0x0600_0000 },
    // mov eax, 6400000h: the 100 MB budget both profiles have.
    CategorySite { at: 0x4e, width: 4, x: 0x0640_0000, s: 0x0640_0000 },
    // mov qword [budgets + 0x10], 800000h: 8 MB both.
    CategorySite { at: 0x72, width: 4, x: 0x0080_0000, s: 0x0080_0000 },
    // mov qword [budgets + 0x18], 5000000h: 80 MB both.
    CategorySite { at: 0x84, width: 4, x: 0x0500_0000, s: 0x0500_0000 },
    // mov qword [budgets + 0x20], 100000h: 1 MB both.
    CategorySite { at: 0x9d, width: 4, x: 0x0010_0000, s: 0x0010_0000 },
];

/// What a category site's budget is, in bytes: its larger console value (a
/// site belongs to one profile's table or to both, where they agree).
pub fn category_original(site: &CategorySite) -> u64 {
    u64::from(site.x.max(site.s))
}

/// `original` bytes scaled to `ratio_permille` of it: rounded up to a whole
/// 64 KiB (the title counts streamed memory in pages) and never above
/// `original`. `ratio_permille` is held to at least 850, so the budget
/// `VICTORY_STREAM_CATEGORIES=scale` gives a category is never below 85 % of
/// the title's own, whatever the pool fell to.
pub fn category_value(original: u64, ratio_permille: u64) -> u32 {
    let ratio = ratio_permille.clamp(850, 1_000);
    let want = u128::from(original) * u128::from(ratio) / 1_000;
    let pages = want.div_ceil(1 << 16);
    let bytes = (pages * (1u128 << 16)).min(u128::from(original));
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

/// The pool's ratio to the title's own 6,236 MB, in permille: the ratio the
/// category budgets fall by with `VICTORY_STREAM_CATEGORIES=scale`, before
/// [`category_value`]'s 85 % floor and its page rounding.
pub fn category_ratio(pool_mb: u32) -> u64 {
    (u64::from(pool_mb) * 1_000 / TITLE_POOL_MB).min(1_000)
}

/// The category immediates for `pool_mb` (`VICTORY_STREAM_CATEGORIES=scale`):
/// the offset in [`POOL`]'s window and the four bytes each takes.
pub fn category_values(pool_mb: u32) -> Vec<(usize, [u8; 4])> {
    let ratio = category_ratio(pool_mb);
    CATEGORY_SITES.iter().map(|site| (site.at, category_value(category_original(site), ratio).to_le_bytes())).collect()
}

/// What `VICTORY_STREAM_CATEGORIES` asks of the title's ten streaming
/// category budgets when the pool is lowered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CategoryMode {
    /// The title's own, as larp #2689 keeps them (the default).
    Keep,
    /// Lowered with the pool, never below 85 % of the title's own.
    Scale,
}

/// [`CategoryMode`] from the switch's value (`keep` or unset: keep; `scale`:
/// scale; anything else: keep, said).
pub fn parse_categories(spec: Option<&str>) -> CategoryMode {
    match spec.map(str::trim) {
        None | Some("keep") | Some("0") | Some("") => CategoryMode::Keep,
        Some("scale") => CategoryMode::Scale,
        Some(other) => {
            tracing::warn!(value = other, "VICTORY_STREAM_CATEGORIES takes keep or scale; keep");
            CategoryMode::Keep
        }
    }
}

/// [`POOL`]'s window with the pool lowered to `mb` and, with `scale`, the
/// category immediates set to [`category_values`]: `None` if a value does
/// not fit its field.
pub fn pool_window(mb: u32, scale: bool) -> Option<Vec<u8>> {
    let mut out = with_values(&POOL, &pool_values(mb))?;
    if scale {
        for (at, bytes) in category_values(mb) {
            out.get_mut(at..at + 4)?.copy_from_slice(&bytes);
        }
    }
    Some(out)
}

/// `VICTORY_STREAM_BUDGET_MB` or `VICTORY_TITLE_TEX_POOL_MB`'s value, in
/// MiB, 1,024 to the title's own 6,236. `None` otherwise.
pub fn parse_pool(spec: &str) -> Option<u32> {
    spec.trim().parse::<u32>().ok().filter(|mb| (1_024..=6_236).contains(mb))
}

/// The pool's fields for `mb` MB: the limit's halves, and a Series S's limit,
/// which is never raised.
pub fn pool_values(mb: u32) -> [u32; 3] {
    let bytes = u64::from(mb) << 20;
    let small = u64::from(POOL.fields[2].original).min(bytes);
    [bytes as u32, (bytes >> 32) as u32, small as u32]
}

/// `VICTORY_TITLE_STREAM_RING=<n>`, 16 to 64 batches. `None` otherwise.
pub fn parse_ring(spec: &str) -> Option<u32> {
    spec.trim().parse::<u32>().ok().filter(|n| (16..=64).contains(n))
}

/// `VICTORY_TITLE_TEX_JOB_CAPS=<x>`, 1 to 4 times the title's caps. `None`
/// otherwise.
pub fn parse_caps(spec: &str) -> Option<u32> {
    spec.trim().parse::<u32>().ok().filter(|x| (1..=4).contains(x))
}

/// The ring's fields for `n` batches: the pointer array's bytes, the count.
pub fn ring_values(n: u32) -> [u32; 2] {
    [n * 8, n]
}

/// The caps' fields times `x`.
pub fn caps_values(x: u32) -> [u32; 3] {
    let f = CAPS.fields;
    [f[0].original * x, f[1].original * x, f[2].original * x]
}

/// The window's bytes with its fields set to `values`; `None` if a value
/// does not fit its field or the counts differ.
pub fn with_values(window: &Window, values: &[u32]) -> Option<Vec<u8>> {
    if values.len() != window.fields.len() {
        return None;
    }
    let mut out = window.bytes.to_vec();
    for (field, &value) in window.fields.iter().zip(values) {
        let bytes = value.to_le_bytes();
        if (field.width == 1 && value > 0xff) || (field.width != 1 && field.width != 4) {
            return None;
        }
        out.get_mut(field.at..field.at + field.width)?.copy_from_slice(&bytes[..field.width]);
    }
    Some(out)
}

/// The value the title has in each field, as its bytes say.
pub fn originals(window: &Window) -> Vec<u32> {
    window
        .fields
        .iter()
        .map(|f| {
            let mut v = [0; 4];
            v[..f.width].copy_from_slice(&window.bytes[f.at..f.at + f.width]);
            u32::from_le_bytes(v)
        })
        .collect()
}

/// Sets the fields of `window` in the image of `size` bytes at `base`.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, window: &Window, values: &[u32]) -> Patched {
    let Some(code) = with_values(window, values) else {
        return Patched::Failed("a value does not fit the title's field");
    };
    // SAFETY: as the caller says.
    unsafe { apply_bytes(base, size, window, &code) }
}

/// Writes `bytes`, the window's own length, over the window at `window.at`
/// after comparing every byte of it with the title's: only the runs of bytes
/// that change are written.
///
/// # Safety
/// As [`apply`].
#[cfg(windows)]
pub unsafe fn apply_bytes(base: usize, size: usize, window: &Window, bytes: &[u8]) -> Patched {
    use crate::constant_ring::{matches, write_code};
    if bytes.len() != window.bytes.len() {
        return Patched::Failed("a window's bytes are not its own length");
    }
    // SAFETY: as the caller says.
    match unsafe { matches(base, size, window.at, window.bytes) } {
        Err(why) => return Patched::Failed(why),
        Ok(false) => return Patched::Differs,
        Ok(true) => {}
    }
    // Each run of changed bytes used to be an immediate of one whole
    // instruction inside the window just compared.
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == window.bytes[at] {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && bytes[at] != window.bytes[at] {
            at += 1;
        }
        // SAFETY: inside the window just compared; no thread runs it yet.
        if let Err(why) = unsafe { write_code(base + window.at + start, &bytes[start..at]) } {
            return Patched::Failed(why);
        }
    }
    Patched::Done
}


#[cfg(windows)]
fn log(what: &str, offset: usize, done: Patched) {
    let site = format_args!("{offset:#x}");
    match done {
        Patched::Done => tracing::info!(%site, "texture streaming: the title's {what} at title+site patched"),
        Patched::Differs => {
            println!("texture streaming: {what} not patched (another build of the title?)");
            tracing::warn!(%site, "texture streaming: {what} not patched, the title's bytes there are not the ones expected (another build?)");
        }
        Patched::Failed(why) => {
            println!("texture streaming: {what} not patched ({why})");
            tracing::warn!(%site, why, "texture streaming: {what} not patched");
        }
    }
}

/// Reads the switches and applies what they ask for, saying what was done.
/// `host` is what the app's probes say of the card, for the auto stream
/// budget ([`HostMemory`]; `None`: only the switches).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, host: Option<HostMemory>) {
    if let Ok(spec) = std::env::var("VICTORY_TITLE_STREAM_RING") {
        match parse_ring(&spec) {
            None => eprintln!("VIctory: VICTORY_TITLE_STREAM_RING={spec}: expected 16 to 64 batches"),
            Some(16) => {}
            Some(n) => {
                // SAFETY: as the caller says.
                let done = unsafe { apply(base, size, &RING, &ring_values(n)) };
                log("streaming batch ring size", RING.at, done);
                if done == Patched::Done {
                    println!("texture streaming: the title's batch ring holds {n} batches (its own 16)");
                    tracing::info!(batches = n, "texture streaming: the title's batch ring made bigger (VICTORY_TITLE_STREAM_RING)");
                }
            }
        }
    }
    // The pool's limit: the launch's own where it asked for one, else the
    // card's tier. Never raised (only a lowering is written).
    let asked = asked_pool_mb();
    let auto = host.and_then(auto_plan);
    let auto_pool = auto.as_ref().map(|plan| plan.pool_mb);
    if let Some(mb) = pool_to_apply(&asked, auto_pool)
        && u64::from(mb) < TITLE_POOL_MB
    {
        let categories = parse_categories(std::env::var("VICTORY_STREAM_CATEGORIES").ok().as_deref());
        let scale = categories == CategoryMode::Scale;
        let Some(code) = pool_window(mb, scale) else {
            println!("texture streaming: the stream budget not lowered (a value does not fit the title's field)");
            tracing::warn!("texture streaming: the stream budget not lowered (a value does not fit the title's field)");
            return;
        };
        // SAFETY: as the caller says.
        let done = unsafe { apply_bytes(base, size, &POOL, &code) };
        log("texture level pool limit", POOL.at, done);
        if done != Patched::Done {
            return;
        }
        let source = match asked {
            Asked::Mb(_) => "the launch asked for it",
            _ => "auto for this card's memory",
        };
        println!(
            "texture streaming: the title holds at most {mb} MB of texture levels (its own {TITLE_POOL_MB}; {source})"
        );
        tracing::info!(mb, scale, source, "texture streaming: the title's texture level pool lowered");
        // The inputs and the tier, once, for the auto decision.
        if let Some(plan) = auto.filter(|_| matches!(asked, Asked::Nothing)) {
            println!(
                "stream budget: auto from a {} MiB card with {} MiB reachable, output {}x{}: tier {} MiB at {} permille of 4K -> pool {} MB (the title's own {TITLE_POOL_MB}; VICTORY_STREAM_BUDGET_MB or VICTORY_TITLE_TEX_POOL_MB would take its place)",
                plan.physical_mb,
                plan.process_budget_mb,
                plan.width,
                plan.height,
                plan.tier_mb,
                plan.resolution_permille,
                plan.pool_mb
            );
            tracing::info!(
                physical_mb = plan.physical_mb,
                process_budget_mb = plan.process_budget_mb,
                width = plan.width,
                height = plan.height,
                tier_mb = plan.tier_mb,
                resolution_permille = plan.resolution_permille,
                pool_mb = plan.pool_mb,
                "stream budget: the title's streaming pool lowered to this card's tier (VICTORY_STREAM_BUDGET_MB unset)"
            );
        }
        // The category budgets: kept at the title's own (larp #2689) or
        // scaled with the pool, never below 85 % of them.
        if scale {
            let ratio = category_ratio(mb);
            let values: Vec<u32> =
                CATEGORY_SITES.iter().map(|site| category_value(category_original(site), ratio)).collect();
            let list = values.iter().map(|bytes| format!("{}", bytes >> 20)).collect::<Vec<_>>().join(", ");
            println!(
                "stream budget: the title's ten streaming category budgets scaled with the pool (ratio {ratio} permille, floored at 85 % of its own): {list} MB (VICTORY_STREAM_CATEGORIES=scale)"
            );
            tracing::info!(
                scale,
                ratio,
                values = ?values,
                "stream budget: the title's streaming category budgets scaled with the pool, never below 85 % of the title's own"
            );
        } else {
            println!(
                "stream budget: the title's ten streaming category budgets kept at its own as the pool is lowered (VICTORY_STREAM_CATEGORIES=keep)"
            );
            tracing::info!("stream budget: the title's streaming category budgets kept at its own as the pool is lowered (VICTORY_STREAM_CATEGORIES=keep)");
        }
    }
    if let Ok(spec) = std::env::var("VICTORY_TITLE_TEX_JOB_CAPS") {
        match parse_caps(&spec) {
            None => eprintln!("VIctory: VICTORY_TITLE_TEX_JOB_CAPS={spec}: expected 1 to 4 (times the title's caps)"),
            Some(1) => {}
            Some(x) => {
                let [pages, changes, new] = caps_values(x);
                // SAFETY: as the caller says.
                let done = unsafe { apply(base, size, &CAPS, &[pages, changes, new]) };
                log("texture job list caps", CAPS.at, done);
                if done == Patched::Done {
                    println!(
                        "texture streaming: a texture job list takes up to {pages} pages, {changes} changes and {new} new textures a frame (the title's 1024, 512, 128)"
                    );
                    tracing::info!(pages, changes, new, "texture streaming: the title's job list caps raised (VICTORY_TITLE_TEX_JOB_CAPS)");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pools_limit_is_only_lowered() {
        assert_eq!(parse_pool("2600"), Some(2_600));
        assert_eq!(parse_pool(" 6236 "), Some(6_236));
        assert_eq!(parse_pool("6237"), None);
        assert_eq!(parse_pool("1023"), None);
        assert_eq!(parse_pool("-1"), None);
        // The title's own value is what the bytes have.
        assert_eq!(pool_values(6_236), [0x85c0_0000, 1, 0xf890_0000]);
        assert_eq!(originals(&POOL), pool_values(6_236));
        assert_eq!(pool_values(2_600), [2_600 << 20, 0, 2_600 << 20]);
        assert_eq!(pool_values(4_096), [0, 1, 0xf890_0000]);
        // mov r11, imm64 ; mov r9d, imm32 ; the store that ends the window.
        assert_eq!(&POOL.bytes[0x2c..0x2e], &[0x49, 0xbb]);
        assert_eq!(&POOL.bytes[0x43..0x45], &[0x41, 0xb9]);
        let end = POOL.bytes.len();
        assert_eq!(&POOL.bytes[end - 7..end - 4], &[0x4c, 0x89, 0x1d]);
        assert_eq!(target(&POOL, end - 4, end), POOL_LIMIT as i64);
        let changed = with_values(&POOL, &pool_values(2_600)).unwrap();
        let differ: Vec<usize> = (0..changed.len()).filter(|&i| changed[i] != POOL.bytes[i]).collect();
        assert!(differ.iter().all(|i| (0x2e..0x36).contains(i) || (0x45..0x49).contains(i)), "{differ:?}");
    }

    /// The patched prefix itself, run in a fake image: the call answers as
    /// the console it is, and the limit the code stores is the one asked for.
    #[cfg(windows)]
    #[test]
    fn the_pools_limit_is_stored_by_the_titles_code() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};
        // The code's globals lie 0x7450000 to 0x77c0000 past it, the call
        // before it: an image of that span, committed where it is touched.
        const SPAN: usize = 0xa00_0000;
        const CALLED: usize = 0x7_5140;
        for (series_s, mb, want) in [(0u8, 2_600, 2_600u64 << 20), (0, 5_000, 5_000 << 20), (1, 2_600, 2_600 << 20), (1, 5_000, 0xf890_0000)] {
            // SAFETY: fresh memory of our own, written and run inside it.
            unsafe {
                let image = VirtualAlloc(std::ptr::null(), SPAN, MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
                assert!(!image.is_null());
                for at in [CALLED, POOL.at, 0x98d_2000, 0x9c3_e000] {
                    let page = image.add(at & !0xfff);
                    assert!(!VirtualAlloc(page.cast(), 0x2000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
                }
                // mov al, imm8 ; ret.
                std::ptr::copy_nonoverlapping([0xb0, series_s, 0xc3].as_ptr(), image.add(CALLED), 3);
                std::ptr::copy_nonoverlapping(POOL.bytes.as_ptr(), image.add(POOL.at), POOL.bytes.len());
                // add rsp, 28h ; ret.
                std::ptr::copy_nonoverlapping([0x48, 0x83, 0xc4, 0x28, 0xc3].as_ptr(), image.add(POOL.at + POOL.bytes.len()), 5);
                assert_eq!(apply(image as usize, SPAN, &POOL, &pool_values(mb)), Patched::Done);
                let f: extern "system" fn() = std::mem::transmute(image.add(POOL.at));
                f();
                assert_eq!(image.add(POOL_LIMIT).cast::<u64>().read_unaligned(), want, "{series_s} {mb}");
                assert_eq!(apply(image as usize, SPAN, &POOL, &pool_values(mb)), Patched::Differs, "already patched");
                VirtualFree(image.cast(), 0, MEM_RELEASE);
            }
        }
    }

    /// `rel32`/`disp32` at `bytes[at..at + 4]`, from the end of the
    /// instruction ending at `end` of `window`, as an image offset.
    fn target(window: &Window, at: usize, end: usize) -> i64 {
        let d = i32::from_le_bytes(window.bytes[at..at + 4].try_into().unwrap());
        (window.at + end) as i64 + i64::from(d)
    }

    #[test]
    fn switches() {
        assert_eq!(parse_ring("32"), Some(32));
        assert_eq!(parse_ring(" 64 "), Some(64));
        assert_eq!(parse_ring("16"), Some(16));
        assert_eq!(parse_ring("15"), None);
        assert_eq!(parse_ring("65"), None);
        assert_eq!(parse_ring("lots"), None);
        assert_eq!(parse_caps("2"), Some(2));
        assert_eq!(parse_caps("4"), Some(4));
        assert_eq!(parse_caps("0"), None);
        assert_eq!(parse_caps("5"), None);
        assert_eq!(parse_caps("1.5"), None);
    }

    /// The fields are where the instructions' immediates are, with the
    /// title's values, and the window names the globals it should.
    #[test]
    fn the_title_layouts_are_consistent() {
        assert_eq!(originals(&RING), [0x80, 0x10]);
        // mov ecx, imm32 ; cmp cl, imm8.
        assert_eq!(RING.bytes[0x17], 0xb9);
        assert_eq!(&RING.bytes[0x95..0x97], &[0x80, 0xf9]);
        assert_eq!(RING.bytes[0x98], 0x72, "jb back into the loop");
        // cmp qword [ring], 0 ; mov [ring], rax ; mov byte [count], 0 ;
        // mov [count], cl.
        assert_eq!(target(&RING, 0x0c, 0x11), RING_ARRAY as i64);
        assert_eq!(target(&RING, 0x2b, 0x2f), RING_ARRAY as i64);
        assert_eq!(target(&RING, 0x31, 0x36), RING_COUNT as i64);
        assert_eq!(target(&RING, 0x91, 0x95), RING_COUNT as i64);
        // The batch is made through the device's +0x210.
        assert_eq!(&RING.bytes[0x60..0x66], &[0xff, 0x90, 0x10, 0x02, 0x00, 0x00]);

        assert_eq!(originals(&CAPS), [0x400, 0x200, 0x80]);
        assert_eq!(&CAPS.bytes[8..10], &[0x41, 0xb9]);
        assert_eq!(CAPS.bytes[14], 0xba);
        assert_eq!(&CAPS.bytes[19..21], &[0x41, 0xb8]);
        // The stores go to pages, changes, new textures in that order.
        assert_eq!(target(&CAPS, 39, 43), CAPS_GLOBALS[0] as i64);
        assert_eq!(target(&CAPS, 45, 49), CAPS_GLOBALS[1] as i64);
        assert_eq!(target(&CAPS, 52, 56), CAPS_GLOBALS[2] as i64);
        assert_eq!(*CAPS.bytes.last().unwrap(), 0xc3);
    }

    #[test]
    fn values_land_in_their_fields_only() {
        let ring = with_values(&RING, &ring_values(32)).unwrap();
        assert_eq!(&ring[0x18..0x1c], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(ring[0x97], 32);
        let changed: Vec<usize> = (0..ring.len()).filter(|&i| ring[i] != RING.bytes[i]).collect();
        assert_eq!(changed, [0x18, 0x19, 0x97]);
        assert!(with_values(&RING, &[0x800, 0x100]).is_none(), "a count past a byte");
        assert!(with_values(&RING, &[0x100]).is_none());

        assert_eq!(caps_values(2), [0x800, 0x400, 0x100]);
        let caps = with_values(&CAPS, &caps_values(4)).unwrap();
        assert_eq!(&caps[10..14], &0x1000u32.to_le_bytes());
        assert_eq!(&caps[15..19], &0x800u32.to_le_bytes());
        assert_eq!(&caps[21..25], &0x200u32.to_le_bytes());
        assert_eq!(&caps[25..], &CAPS.bytes[25..]);
        // At 4 times, a list's pages stay well inside the 512 MB budget.
        assert!(u64::from(caps_values(4)[0]) * 0x10000 <= 0x2000_0000 / 2);
    }

    #[cfg(windows)]
    #[test]
    fn applied_to_a_fake_image() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};
        // A fake function: mov r9d, 400h ; mov edx, 200h ; mov r8d, 80h ;
        // lea eax, [r9 + rdx] ; add eax, r8d ; ret.
        static CODE: [u8; 25] = [
            0x41, 0xb9, 0x00, 0x04, 0x00, 0x00, 0xba, 0x00, 0x02, 0x00, 0x00, 0x41, 0xb8, 0x80, 0x00, 0x00, 0x00, 0x41, 0x8d, 0x04,
            0x11, 0x44, 0x01, 0xc0, 0xc3,
        ];
        static FIELDS: [Field; 3] =
            [Field { at: 2, width: 4, original: 0x400 }, Field { at: 7, width: 4, original: 0x200 }, Field { at: 13, width: 4, original: 0x80 }];
        let window = Window { at: 0x100, bytes: &CODE, fields: &FIELDS };
        let elsewhere = Window { at: 0x200, bytes: &CODE, fields: &FIELDS };
        let outside = Window { at: 0xfff0, bytes: &CODE, fields: &FIELDS };
        // SAFETY: fresh memory of our own, written and run inside it.
        unsafe {
            let image = VirtualAlloc(std::ptr::null(), 0x10000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
            assert!(!image.is_null());
            std::ptr::copy_nonoverlapping(CODE.as_ptr(), image.add(0x100), CODE.len());
            let mut other = CODE.to_vec();
            other[3] = 0x08; // mov r9d, 800h: another build
            std::ptr::copy_nonoverlapping(other.as_ptr(), image.add(0x200), other.len());
            let f: extern "system" fn() -> u32 = std::mem::transmute(image.add(0x100));
            assert_eq!(f(), 0x680);
            assert_eq!(apply(image as usize, 0x10000, &window, &[0x800, 0x400, 0x100]), Patched::Done);
            assert_eq!(f(), 0xd00);
            assert_eq!(apply(image as usize, 0x10000, &window, &[1, 2, 3]), Patched::Differs, "already patched");
            assert_eq!(apply(image as usize, 0x10000, &elsewhere, &[1, 2, 3]), Patched::Differs);
            assert_eq!(std::slice::from_raw_parts(image.add(0x200), other.len()), &other[..], "left alone");
            assert!(matches!(apply(image as usize, 0x10000, &outside, &[1, 2, 3]), Patched::Failed(_)));
            assert!(matches!(apply(image as usize, 0x10000, &window, &[1, 2]), Patched::Failed(_)));
            VirtualFree(image.cast(), 0, MEM_RELEASE);
        }
    }

    /// [`auto_plan`]'s host for a 4K output.
    fn host(physical_mb: u64, process_budget_mb: u64) -> HostMemory {
        HostMemory { physical_mb, process_budget_mb, width: 3840, height: 2160 }
    }

    /// The tier table: 1 GiB under 6, 1.5 at 8, 2 at 10, 2.8 at 12, the 3.5
    /// cap at 16, none above 16.
    #[test]
    fn the_auto_tier_follows_the_cards_memory() {
        let cases = [
            (4_096u64, 1_024u64),
            (6_144, 1_024),
            (7_168, 1_280),
            (8_192, 1_536),
            (9_216, 1_792),
            (10_240, 2_048),
            (11_264, 2_424),
            (12_288, 2_800),
            (14_336, 3_150),
            (16_384, 3_500),
        ];
        for (physical, tier) in cases {
            assert_eq!(tier_mb(physical), Some(tier), "{physical} MiB");
            let plan = auto_plan(host(physical, physical * 9 / 10)).expect("a small card asks for a budget");
            assert_eq!(plan.tier_mb, tier, "{physical} MiB");
            assert_eq!(plan.pool_mb, tier as u32, "{physical} MiB");
            assert_eq!(plan.resolution_permille, 1_000, "{physical} MiB");
        }
        // The known figures the tier is ported from.
        assert_eq!(auto_pool_mb(host(6_144, 5_150)), Some(1_024));
        assert_eq!(auto_pool_mb(host(8_192, 7_500)), Some(1_536));
        assert_eq!(auto_pool_mb(host(10_240, 9_500)), Some(2_048));
        assert_eq!(auto_pool_mb(host(12_288, 11_500)), Some(2_800));
        assert_eq!(auto_pool_mb(host(16_384, 15_500)), Some(3_500));
    }

    /// A card whose memory cannot be asked, or that has more than the
    /// console, keeps the title's own pool: the title is not lowered.
    #[test]
    fn the_auto_tier_leaves_unknown_and_large_cards_alone() {
        assert_eq!(tier_mb(0), None);
        assert_eq!(auto_plan(host(0, 8_000)), None);
        assert_eq!(auto_plan(host(20_480, 18_000)), None);
        assert_eq!(auto_plan(host(24_576, 22_000)), None);
        assert_eq!(auto_pool_mb(host(32_768, 30_000)), None);
        // A host without an output has no scale to take either.
        assert_eq!(auto_pool_mb(HostMemory { width: 0, height: 0, ..host(8_192, 7_500) }), None);
    }

    /// The output's pixel count scales the tier: 1080p's quarter of 4K's
    /// pixels takes 0.75 of it, 4K and larger 1.0.
    #[test]
    fn the_auto_tier_follows_the_output() {
        assert_eq!(resolution_permille(1920, 1080), 750);
        assert_eq!(resolution_permille(2560, 1440), 750);
        assert_eq!(resolution_permille(3440, 1440), 772);
        assert_eq!(resolution_permille(3840, 2160), 1_000);
        assert_eq!(resolution_permille(7680, 4320), 1_000);
        assert_eq!(resolution_permille(0, 0), 1_000);
        assert_eq!(auto_pool_mb(host(8_192, 7_500)), Some(1_536));
        assert_eq!(auto_pool_mb(HostMemory { width: 1920, height: 1080, ..host(8_192, 7_500) }), Some(1_152));
        assert_eq!(auto_pool_mb(HostMemory { width: 3440, height: 1440, ..host(8_192, 7_500) }), Some(1_185));
        assert_eq!(auto_pool_mb(HostMemory { width: 7680, height: 4320, ..host(8_192, 7_500) }), Some(1_536));
        // And the plan says how it got there.
        let plan = auto_plan(HostMemory { width: 3440, height: 1440, ..host(12_288, 11_500) }).unwrap();
        assert_eq!((plan.tier_mb, plan.resolution_permille, plan.pool_mb), (2_800, 772, 2_161));
    }

    /// What the system leaves the process caps the tier: the pool takes under
    /// two fifths of what the card and the process budget both leave.
    #[test]
    fn the_process_budget_caps_the_auto_tier() {
        assert_eq!(auto_pool_mb(host(8_192, 3_000)), Some(1_200));
        assert_eq!(auto_pool_mb(host(8_192, 2_000)), Some(1_024), "floored");
        assert_eq!(auto_pool_mb(host(9_216, 5_000)), Some(1_792), "under the cap already");
        // An unknown process budget uses the card's own.
        assert_eq!(auto_pool_mb(host(8_192, 0)), Some(1_536));
        let plan = auto_plan(host(8_192, 3_000)).unwrap();
        assert_eq!(plan.process_budget_mb, 3_000);
    }

    /// `VICTORY_STREAM_BUDGET_MB` (or the older `VICTORY_TITLE_TEX_POOL_MB`)
    /// is the launch's own: it wins over the auto tier, and a value out of
    /// range lowers nothing at all.
    #[test]
    fn an_asked_budget_wins_over_the_auto_tier() {
        assert_eq!(parse_pool("2600"), Some(2_600));
        assert_eq!(pool_to_apply(&Asked::Mb(2_600), Some(1_024)), Some(2_600));
        assert_eq!(pool_to_apply(&Asked::Mb(6_236), Some(1_024)), Some(6_236));
        assert_eq!(pool_to_apply(&Asked::Nothing, Some(1_024)), Some(1_024));
        assert_eq!(pool_to_apply(&Asked::Nothing, None), None);
        // Out of range: said, and nothing lowered (neither the switch nor the tier).
        assert_eq!(pool_to_apply(&Asked::Invalid, Some(1_024)), None);
    }

    /// The category budgets scale with the pool but never below 85 % of the
    /// title's own (the values the title's own bytes have), and never above
    /// them.
    #[test]
    fn category_budgets_never_fall_below_85_percent() {
        for site in &CATEGORY_SITES {
            let original = category_original(site);
            for pool_mb in [1_024u32, 1_536, 2_048, 2_800, 3_500, 5_000, 6_236] {
                let value = u64::from(category_value(original, category_ratio(pool_mb)));
                assert!(value * 100 >= original * 85, "{pool_mb}: {value} of {original} below 85 %");
                assert!(value <= original, "{pool_mb}: {value} of {original} above the title's own");
                assert!(value.is_multiple_of(1 << 16), "{pool_mb}: {value} not whole 64 KiB");
            }
            // At the title's own ratio the value is the title's own.
            assert_eq!(u64::from(category_value(original, 1_000)), original);
        }
    }

    /// The eleven immediates are where the title's own bytes are, and the
    /// patched window changes only them and the pool's fields, to the values
    /// [`category_value`] gives for the pool's ratio.
    #[test]
    fn category_values_land_in_the_windows_immediates() {
        // Each site's four bytes are the title's value, and the maximum of
        // the two profiles is the original the scaling starts from.
        for site in &CATEGORY_SITES {
            let bytes = u32::from_le_bytes(POOL.bytes[site.at..site.at + 4].try_into().unwrap());
            assert_eq!(bytes, site.x.max(site.s), "{site:#x}", site = site.at);
            assert_eq!(bytes, u32::try_from(category_original(site)).unwrap());
            assert_eq!(site.width, 4);
        }
        // The first, second, third, fifth and eighth categories' loads, and
        // the three immediate stores.
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x0c..0x10].try_into().unwrap()), 1_029 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x11..0x15].try_into().unwrap()), 1_855 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x16..0x1a].try_into().unwrap()), 246 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x1c..0x20].try_into().unwrap()), 16 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x22..0x26].try_into().unwrap()), 64 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x28..0x2c].try_into().unwrap()), 200 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x3b..0x3f].try_into().unwrap()), 96 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x4e..0x52].try_into().unwrap()), 100 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x72..0x76].try_into().unwrap()), 8 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x84..0x88].try_into().unwrap()), 80 << 20);
        assert_eq!(u32::from_le_bytes(POOL.bytes[0x9d..0xa1].try_into().unwrap()), 1 << 20);
        // Each is the immediate of a load or a store, and none lies inside
        // the pool's fields.
        for site in &CATEGORY_SITES {
            if matches!(site.at, 0x72 | 0x84 | 0x9d) {
                // mov qword [rip+disp32], imm32: the imm after the disp32.
                assert_eq!(&POOL.bytes[site.at - 7..site.at - 4], &[0x48, 0xc7, 0x05], "{:#x}", site.at);
            } else {
                // mov r32, imm32, some behind a 41h REX.
                let opcode = POOL.bytes[site.at - 1];
                assert!(matches!(opcode, 0xb8..=0xba), "{:#x}: {opcode:#x}", site.at);
            }
            assert!(!(0x2e..0x36).contains(&site.at) && !(0x45..0x49).contains(&site.at));
        }

        // Keep: only the pool's fields change.
        let lowered = pool_window(1_024, false).unwrap();
        let differ: Vec<usize> = (0..lowered.len()).filter(|&i| lowered[i] != POOL.bytes[i]).collect();
        assert!(
            differ.iter().all(|i| (0x2e..0x36).contains(i) || (0x45..0x49).contains(i)),
            "{differ:?}"
        );
        // Scale: the category immediates take their scaled values as well.
        let scaled = pool_window(1_024, true).unwrap();
        let ratio = category_ratio(1_024);
        for site in &CATEGORY_SITES {
            let want = category_value(category_original(site), ratio).to_le_bytes();
            assert_eq!(&scaled[site.at..site.at + 4], &want, "{:#x}", site.at);
            assert_ne!(&scaled[site.at..site.at + 4], &POOL.bytes[site.at..site.at + 4], "{:#x}", site.at);
        }
        // Every changed category byte is one of the sites' immediates.
        let differ: Vec<usize> = (0..scaled.len()).filter(|&i| scaled[i] != POOL.bytes[i]).collect();
        assert!(differ.iter().all(|i| {
            (0x2e..0x36).contains(i)
                || (0x45..0x49).contains(i)
                || CATEGORY_SITES.iter().any(|site| (site.at..site.at + 4).contains(i))
        }));
    }

    /// `VICTORY_STREAM_CATEGORIES`: keep (the default, larp #2689) or scale.
    #[test]
    fn the_category_switch() {
        assert_eq!(parse_categories(None), CategoryMode::Keep);
        assert_eq!(parse_categories(Some("keep")), CategoryMode::Keep);
        assert_eq!(parse_categories(Some(" keep ")), CategoryMode::Keep);
        assert_eq!(parse_categories(Some("0")), CategoryMode::Keep);
        assert_eq!(parse_categories(Some("scale")), CategoryMode::Scale);
        assert_eq!(parse_categories(Some("other")), CategoryMode::Keep);
        // The ratio floors at 85 % in `category_value`, not here.
        assert_eq!(category_ratio(6_236), 1_000);
        assert_eq!(category_ratio(3_500), 561);
        assert_eq!(category_ratio(1_024), 164);
    }
}
