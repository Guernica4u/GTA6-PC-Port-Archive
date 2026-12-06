//! Textures the GPU writes that the title's own code then reads on the CPU. On
//! the console the CPU and the GPU share memory, so what a compute pass or a
//! draw stores into a texture is in title memory for the CPU to read. Here it
//! stays in the texture's host copy. The title's ocean is one: its wave passes
//! write a 256x256 height map (R32_FLOAT) and a displacement map
//! (R32G32_FLOAT), and its CPU code samples both, which is what boats float
//! on; it read memory nothing had written, and boats sank. The phone camera's
//! photo is another: the capture is drawn into a 960x536 linear RGBA8 target,
//! and the title's CPU encodes its JPEG from title memory; it read zeros and
//! saved black photos.
//!
//! For textures of the kinds in [`kinds`], a list in which shaders write one,
//! or draw into one, copies it into a read-back buffer of ours when it closes,
//! and once the list has run the texels are tiled into the texture's title
//! memory in the console's layout, as the console's GPU would have left them.
//!
//! shortcut: by kind, not by texture: textures of those kinds the title never
//! reads are copied back too (about a megabyte per such list). The copy shows
//! what the list's last write left; a title read in between sees the frame
//! before, as it would before the console's GPU has run.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

use crate::object::This;

/// The kinds copied back: (width, height, format).
fn kinds() -> &'static [(u64, u32, u32)] {
    static KINDS: OnceLock<Vec<(u64, u32, u32)>> = OnceLock::new();
    KINDS.get_or_init(|| {
        // The water's four compute-written kinds, and the phone camera's
        // 960x536 linear RGBA8 photo target.
        const DEFAULT: &str = "256x256f41,256x256f16,64x64f16,128x128f36,960x536f28";
        let list = DEFAULT.to_owned();
        let kinds: Vec<(u64, u32, u32)> = list
            .split(',')
            .filter_map(|k| {
                let (size, format) = k.trim().split_once('f')?;
                let (w, h) = size.split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?, format.parse().ok()?))
            })
            .collect();
        if !kinds.is_empty() {
            tracing::info!(
                ?kinds,
                "textures of these kinds are copied back into title memory"
            );
        }
        kinds
    })
}

/// Whether title texture `resource` is of a kind copied back.
pub(crate) fn wanted(resource: This) -> bool {
    let kinds = kinds();
    !kinds.is_empty() && crate::resource::texture_kind(resource).is_some_and(|k| kinds.contains(&k))
}

/// The phone camera draws its photo into a single-sample, one-level, linear
/// RGBA8 render target before the title's CPU encodes it from title memory.
/// In the phone-gallery reproduction that target was 960x536 and the saved
/// JPEG of the same size was black: nothing had copied the drawn texels back.
pub(crate) fn render_target_wanted(resource: This) -> bool {
    const PHOTO: (u64, u32, u32) = (960, 536, 28);
    crate::resource::linear_render_target_kind(resource) == Some(PHOTO) && kinds().contains(&PHOTO)
}

/// An outstanding write to a specific allocation. Mapping and resource
/// changes invalidate only the writes that could touch the replaced memory.
struct Ticket {
    owner: usize,
    at: usize,
    end: usize,
    valid: AtomicBool,
    busy: Mutex<()>,
}

static TICKETS: Mutex<Vec<Weak<Ticket>>> = Mutex::new(Vec::new());
static TRACKING: AtomicBool = AtomicBool::new(false);

static KEPT: Mutex<Vec<((usize, usize, usize), Vec<u8>)>> = Mutex::new(Vec::new());

struct Pool {
    by_size: std::collections::BTreeMap<u64, Vec<ID3D12Resource>>,
    bytes: u64,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    by_size: std::collections::BTreeMap::new(),
    bytes: 0,
});

fn pooled(size: u64) -> bool {
    (1..=1 << 20).contains(&size)
}

fn ready_buffer(size: u64) -> Option<ID3D12Resource> {
    if !pooled(size) {
        return None;
    }
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let group = pool.by_size.get_mut(&size)?;
    let buffer = group.pop()?;
    if group.is_empty() {
        pool.by_size.remove(&size);
    }
    pool.bytes -= size.next_multiple_of(65536);
    Some(buffer)
}

fn recycle(size: u64, buffer: ID3D12Resource) {
    if !pooled(size) {
        return;
    }
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let charge = size.next_multiple_of(65536);
    if pool.bytes + charge <= 32 << 20 {
        pool.bytes += charge;
        pool.by_size.entry(size).or_default().push(buffer);
    }
}

static WAITING: Mutex<Vec<Back>> = Mutex::new(Vec::new());
static WAITS: AtomicBool = AtomicBool::new(false);
static COPIED: AtomicU64 = AtomicU64::new(0);
static UNTILED: AtomicU64 = AtomicU64::new(0);
static DIRECT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn direct_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_LINEAR_TEXBACK"))
}

pub(crate) fn direct_line(frames: f64) {
    if direct_enabled() {
        let [copies, bytes] = DIRECT
            .each_ref()
            .map(|n| n.swap(0, Ordering::Relaxed) as f64);
        tracing::info!(
            target: "stats",
            copies = crate::two(copies / frames),
            mb = crate::two(bytes / 1048576.0 / frames),
            "linear_texback"
        );
    }
}

fn track(owner: usize, at: usize, end: usize) -> Arc<Ticket> {
    let ticket = Arc::new(Ticket {
        owner,
        at,
        end,
        valid: AtomicBool::new(true),
        busy: Mutex::new(()),
    });
    let mut tickets = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
    tickets.retain(|weak| weak.strong_count() != 0);
    tickets.push(Arc::downgrade(&ticket));
    TRACKING.store(true, Ordering::Relaxed);
    ticket
}

fn invalidate(matches: impl Fn(usize, usize, usize) -> bool) {
    if !TRACKING.load(Ordering::Relaxed) {
        return;
    }
    let hit: Vec<Arc<Ticket>> = {
        let mut tickets = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
        let mut hit = Vec::new();
        tickets.retain(|weak| {
            let Some(ticket) = weak.upgrade() else {
                return false;
            };
            if matches(ticket.owner, ticket.at, ticket.end) {
                ticket.valid.store(false, Ordering::Release);
                hit.push(ticket);
            }
            true
        });
        hit
    };
    KEPT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|((owner, at, end), _)| !matches(*owner, *at, *end));
    for ticket in hit {
        drop(ticket.busy.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

pub(crate) fn released(owner: usize) {
    invalidate(|of, _, _| of == owner);
}

pub(crate) fn replaced(at: usize) {
    invalidate(|_, start, _| start == at);
}

pub(crate) fn remapped(at: usize, len: usize) {
    let end = at.saturating_add(len);
    invalidate(|_, start, stop| at < stop && start < end);
}

pub(crate) struct Target {
    pub(crate) copy: Arc<crate::resource::HostTexture>,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
}

impl Target {
    pub(crate) fn new(resource: This) -> Option<Self> {
        // Keep the host copy independently of the title's resource lifetime.
        let copy = crate::resource::host_copy(resource)?;
        let (layout, at, size) = crate::resource::title_texture(resource)?;
        let end = at.checked_add(size).filter(|&end| at != 0 && end > at)?;
        let ticket = track(resource as usize, at, end);
        Some(Self {
            copy,
            layout,
            ticket,
        })
    }

    pub(crate) fn owner(&self) -> usize {
        self.ticket.owner
    }
}

/// The readback resources and the allocation the pixels belong to.
pub(crate) struct Back {
    buffer: ID3D12Resource,
    size: u64,
    footprints: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    mips: u32,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
}

impl Back {
    pub(crate) fn range(&self) -> (usize, usize) {
        (self.ticket.at, self.ticket.end)
    }
}

/// Records a host copy from a texture already in COPY_SOURCE.
pub(crate) fn record(list: &ID3D12GraphicsCommandList, target: Target) -> Option<Back> {
    if !target.ticket.valid.load(Ordering::Acquire) {
        return None;
    }
    let host = crate::host::host()?;
    let texture = &target.copy.texture;
    // SAFETY: a live texture kept through the command list's state tracking.
    let desc = unsafe { texture.GetDesc() };
    let mips = u32::from(desc.MipLevels.max(1));
    let subresources = mips * u32::from(desc.DepthOrArraySize.max(1));
    let n = subresources as usize;
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); n];
    let mut rows = vec![0u32; n];
    let mut total = 0u64;
    // SAFETY: out arrays of `n` entries.
    unsafe {
        host.device.GetCopyableFootprints(
            &desc,
            0,
            subresources,
            0,
            Some(footprints.as_mut_ptr()),
            Some(rows.as_mut_ptr()),
            None,
            Some(&mut total),
        )
    };
    // The last footprint's advertised extent can omit row-end padding.
    // The tiler reads a pitched slice, so the mapped buffer must include it.
    for (footprint, &rows) in footprints.iter().zip(&rows) {
        let format = footprint.Footprint;
        let pitched = u64::from(format.RowPitch)
            .checked_mul(u64::from(rows))?
            .checked_mul(u64::from(format.Depth))?;
        total = total.max(footprint.Offset.checked_add(pitched)?);
    }
    let buffer = ready_buffer(total).or_else(|| host.read_back_buffer(total))?;
    for (i, footprint) in footprints.iter().enumerate() {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: *footprint,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: i as u32,
            },
        };
        // SAFETY: an open list; the texture is in the copy-source state.
        unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
    Some(Back {
        buffer,
        size: total,
        footprints,
        rows,
        mips,
        layout: target.layout,
        ticket: target.ticket,
    })
}

impl Back {
    fn key(&self) -> (usize, usize, usize) {
        (self.ticket.owner, self.ticket.at, self.ticket.end)
    }

    /// The bytes of a single tightly packed linear subresource in our buffer.
    /// The title's trailing allocation padding stays untouched.
    fn linear_span(&self) -> Option<(usize, usize)> {
        use victory_formats::texture::{Dimension, Swizzle};

        let [mip] = self.layout.mips.as_slice() else {
            return None;
        };
        let [footprint] = self.footprints.as_slice() else {
            return None;
        };
        let [rows] = self.rows.as_slice() else {
            return None;
        };
        let format = footprint.Footprint;
        let desc = self.layout.desc;
        let row_bytes = u64::from(mip.width).checked_mul(u64::from(desc.element_bytes))?;
        if desc.dimension != Dimension::Tex2d
            || desc.swizzle != Swizzle::LINEAR
            || desc.samples != 1
            || desc.block != 1
            || self.layout.slices != 1
            || self.mips != 1
            || mip.offset != 0
            || mip.depth != 1
            || format.Depth != 1
            || mip.width != format.Width
            || mip.height != format.Height
            || mip.width != mip.pitch
            || mip.height != *rows
            || row_bytes != u64::from(format.RowPitch)
        {
            return None;
        }
        let bytes = row_bytes.checked_mul(u64::from(*rows))?;
        let title_size = self.ticket.end.checked_sub(self.ticket.at)?;
        if bytes == 0
            || bytes > self.layout.size
            || bytes > title_size as u64
            || footprint.Offset.checked_add(bytes)? > self.size
        {
            return None;
        }
        Some((
            usize::try_from(footprint.Offset).ok()?,
            usize::try_from(bytes).ok()?,
        ))
    }

    /// Copies the linear span while the ticket is locked and the GPU work has landed.
    fn copy_linear(&self) -> Option<usize> {
        let (from, len) = self.linear_span()?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the GPU has completed this readback. The span was checked
        // against the mapped buffer and title allocation by linear_span.
        unsafe {
            self.buffer.Map(0, None, Some(&mut data)).ok()?;
            let src = data.cast::<u8>().wrapping_add(from);
            let copied = !data.is_null() && !crate::um::touches_card(src as usize, len);
            if copied {
                crate::host::copy_mapped(self.ticket.at as *mut u8, src, len, true);
            }
            self.buffer.Unmap(0, None);
            copied.then_some(len)
        }
    }

    fn note_landing(&self, size: usize) {
        let copied = COPIED.fetch_add(1, Ordering::Relaxed) + 1;
        if copied == 1 || copied.is_multiple_of(128) {
            tracing::info!(
                copied,
                bytes = size,
                swizzle = self.layout.desc.swizzle.0,
                not_tiled = UNTILED.load(Ordering::Relaxed),
                "texture readback landed"
            );
        }
    }
}

/// Once the list has run, tile its texels back into the same title allocation.
pub(crate) fn land(backs: Vec<Back>) {
    if backs.is_empty() {
        return;
    }
    {
        let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        for back in backs {
            let key = back.key();
            waiting.retain(|older| older.key() != key);
            waiting.push(back);
        }
        WAITS.store(true, Ordering::Release);
    }
    flush();
}

pub(crate) fn flush() {
    if !WAITS.load(Ordering::Acquire) {
        return;
    }
    let backs = {
        let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        WAITS.store(false, Ordering::Release);
        std::mem::take(&mut *waiting)
    };
    for back in backs {
        put(&back);
        recycle(back.size, back.buffer);
    }
}

fn put(back: &Back) {
    static STALE: AtomicU64 = AtomicU64::new(0);
    let _busy = back.ticket.busy.lock().unwrap_or_else(|e| e.into_inner());
    if !back.ticket.valid.load(Ordering::Acquire) {
        let skipped = STALE.fetch_add(1, Ordering::Relaxed) + 1;
        if skipped.is_power_of_two() {
            tracing::info!(
                skipped,
                "skipping texture readbacks whose title allocation changed"
            );
        }
        return;
    }
    let (at, end) = back.range();
    let size = end - at;
    let key = back.key();
    if direct_enabled()
        && let Some(len) = back.copy_linear()
    {
        // Any earlier tiled snapshot for this allocation precedes the write.
        KEPT.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(older, _)| *older != key);
        DIRECT[0].fetch_add(1, Ordering::Relaxed);
        DIRECT[1].fetch_add(len as u64, Ordering::Relaxed);
        back.note_landing(len);
        return;
    }
    let kept = {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        kept.iter()
            .position(|(k, bytes)| *k == key && bytes.len() == size)
            .map(|i| kept.swap_remove(i).1)
    };
    let mut tiled = match kept {
        Some(tiled) => tiled,
        None => {
            let mut tiled = vec![0u8; size];
            if !crate::host::read_into(at as *const u8, &mut tiled) {
                return;
            }
            tiled
        }
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: our read-back buffer, written by the list that has run.
    unsafe {
        if back.buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return;
        }
    }
    for (i, (footprint, &rows)) in back.footprints.iter().zip(&back.rows).enumerate() {
        let (mip, slice) = (i as u32 % back.mips, i as u32 / back.mips);
        let f = footprint.Footprint;
        let pitch = f.RowPitch as usize;
        let len = pitch * rows as usize * f.Depth as usize;
        // SAFETY: the subresource's part of the mapped buffer.
        let linear = unsafe {
            std::slice::from_raw_parts(data.cast::<u8>().add(footprint.Offset as usize), len)
        };
        if let Err(e) =
            back.layout
                .tile(&mut tiled, mip, slice, linear, pitch, pitch * rows as usize)
        {
            // Counted, not said once: a texture that never lands is one the
            // title's CPU keeps reading stale, every list that writes it.
            let failed = UNTILED.fetch_add(1, Ordering::Relaxed) + 1;
            if failed.is_power_of_two() {
                let d = &back.layout.desc;
                tracing::warn!(
                    ?e,
                    failed,
                    mip,
                    slice,
                    swizzle = d.swizzle.0,
                    width = d.width,
                    height = d.height,
                    element_bytes = d.element_bytes,
                    "a texture copied back could not be tiled; title memory keeps what it had"
                );
            }
            // SAFETY: mapped above.
            unsafe { back.buffer.Unmap(0, None) };
            return;
        }
    }
    // SAFETY: mapped above.
    unsafe { back.buffer.Unmap(0, None) };
    crate::host::copy_mapped(at as *mut u8, tiled.as_ptr(), size, true);
    if back.ticket.valid.load(Ordering::Acquire) {
        KEPT.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((key, tiled));
    }
    back.note_landing(size);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_photo_target_is_copied_back() {
        assert!(kinds().contains(&(960, 536, 28)));
    }

    #[test]
    fn tight_readback_preserves_the_title_payload_and_padding() {
        use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;

        const WIDTH: u32 = 64;
        const HEIGHT: u32 = 4;
        const PITCH: u32 = WIDTH * 4;
        const BYTES: usize = (PITCH * HEIGHT) as usize;
        const OFFSET: u64 = 512;
        const START: usize = 37;
        const END: usize = START + BYTES + 29;
        const PAD: u8 = 0xa5;

        let host = crate::host::host().expect("a D3D12 device");
        let (upload, mapped) = host.upload_buffer(BYTES as u64).expect("an upload buffer");
        let pattern: Vec<_> = (0..BYTES)
            .map(|i| (i * 13 + i / PITCH as usize) as u8)
            .collect();
        // SAFETY: the buffer is mapped and has BYTES writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(pattern.as_ptr(), mapped, BYTES) };
        let size = OFFSET + BYTES as u64;
        let buffer = host.read_back_buffer(size).expect("a readback buffer");
        let list = host.new_list().expect("an open command list");
        // SAFETY: the two buffers cover these ranges and support the copy states.
        unsafe {
            list.list
                .CopyBufferRegion(&buffer, OFFSET, &upload, 0, BYTES as u64)
        };
        list.close();
        host.execute(&[&list]);

        let mut target = vec![PAD; END];
        let base = target.as_mut_ptr() as usize;
        let mut back = Back {
            buffer,
            size,
            footprints: vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: OFFSET,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: WIDTH,
                    Height: HEIGHT,
                    Depth: 1,
                    RowPitch: PITCH,
                },
            }],
            rows: vec![HEIGHT],
            mips: 1,
            layout: Layout::new(&Desc {
                dimension: Dimension::Tex2d,
                width: WIDTH,
                height: HEIGHT,
                depth: 1,
                mips: 1,
                element_bytes: 4,
                block: 1,
                samples: 1,
                swizzle: Swizzle::LINEAR,
            })
            .expect("a tightly packed linear layout"),
            ticket: track(95, base + START, base + END),
        };

        assert_eq!(back.linear_span(), Some((OFFSET as usize, BYTES)));
        back.footprints[0].Footprint.RowPitch = PITCH * 2;
        assert_eq!(back.linear_span(), None);
        back.footprints[0].Footprint.RowPitch = PITCH;
        back.size -= 1;
        assert_eq!(back.linear_span(), None);
        back.size = size;
        back.layout.desc.swizzle = Swizzle(2);
        assert_eq!(back.linear_span(), None);
        back.layout.desc.swizzle = Swizzle::LINEAR;

        let before = DIRECT[0].load(Ordering::Relaxed);
        put(&back);
        assert_eq!(
            DIRECT[0].load(Ordering::Relaxed) - before,
            u64::from(direct_enabled())
        );
        assert_eq!(&target[START..START + BYTES], pattern.as_slice());
        assert_eq!(&target[..START], &[PAD; START]);
        assert_eq!(&target[START + BYTES..END], &[PAD; 29]);
        released(back.ticket.owner);
    }

    #[test]
    fn only_readbacks_for_changed_allocations_are_invalidated() {
        let first = track(91, 0x1000, 0x2000);
        let next = track(92, 0x2000, 0x3000);
        let far = track(93, 0x4000, 0x5000);

        remapped(0x0f00, 0x200);
        assert!(!first.valid.load(Ordering::Acquire));
        assert!(next.valid.load(Ordering::Acquire));
        replaced(0x2000);
        assert!(!next.valid.load(Ordering::Acquire));
        assert!(far.valid.load(Ordering::Acquire));

        released(93);
        assert!(!far.valid.load(Ordering::Acquire));
        assert!(track(94, 0x2000, 0x3000).valid.load(Ordering::Acquire));
    }
}
