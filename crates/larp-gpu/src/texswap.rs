//! Substitution of a title texture's bytes on their way to the card, by the
//! texture's own identity (its description and the hash of its first
//! level): the place where a picture the Xbox build lacks goes in natively,
//! in the very texture the title's own UI draws.
//!
//! One texture is known: `CONTROLLER`, the pad the Controls screen shows
//! (`IMG_Gamepad`, `TiledTextureId CONTROLLER`; `larp_game::keyboard_art`
//! has the story). It is the one texture of `data\ttdb\ui\platform.ttpf`:
//! BC7_UNORM 1024×512, one level, 64 KiB-D tiled, read whole by the UI
//! (UV 0,0 to 1,1); the blake3 of its level 0 as rows of blocks is
//! [`CONTROLLER_HASH`] (checked
//! against OpenRAGE's export: equal to the byte).
//!
//! **Where.** Every way the title's texture bytes reach a host texture goes
//! through `crate::texture::detile_into` into upload memory: a placed
//! view's registry entry (`crate::texevents`, texture thread or drain), a
//! texture object's statement (`crate::texevents` `feed`), a mip handle's
//! read (`crate::mips`). Right after the detile, each calls [`detiled`]:
//! a level 0 of the known size and format is hashed; the known texture's
//! upload gets our picture's blocks in place of the title's (same size,
//! format, rows), and its host texture is remembered (weakly).
//!
//! **When the picture changes** ([`set_controller_art`]: the device in use
//! changed, or a rebind redrew it), each remembered host texture still
//! alive gets an upload of the new bytes, or of the title's own (kept from
//! the first sight) when the picture is taken away: queued as the mip
//! handles' uploads (`crate::mips::queue_upload`, which moves the texture
//! from and back to its resting state) or as a texture object's
//! (`crate::texevents::queue_object_upload`), ahead of the next
//! submission's lists. The title's memory is never written.
//!
//! **Nothing else is touched.** Bytes are written only into larp's upload
//! memory, and only for an upload whose level 0 hashes to
//! [`CONTROLLER_HASH`] (description, format BC7 and rows checked first); a
//! host texture is remembered only from such an upload and only if it is
//! BC7 1024×512 (checked again before each later upload). If the port's
//! detile never gives that hash, nothing is swapped, nothing remembered,
//! nothing uploaded: the pad stays, and the line "not CONTROLLER (hash
//! differs)" says what was seen instead.

mod bc7;

use std::sync::{Arc, Mutex, Weak};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// The blake3 of `CONTROLLER`'s level 0 (rows of BC7 blocks, 4 KiB each).
const CONTROLLER_HASH: [u8; 32] = [
    0x0e, 0x83, 0x67, 0x9f, 0x28, 0x18, 0xb1, 0x8f, 0x5c, 0x29, 0xcb, 0x63, 0xc1, 0x1f, 0xd4, 0xd2, 0x54, 0x33, 0xbe,
    0x34, 0x96, 0xe1, 0x16, 0x68, 0x19, 0xc1, 0x8a, 0x8d, 0x8a, 0x9e, 0x78, 0xb2,
];
const CONTROLLER_W: u32 = 1024;
const CONTROLLER_H: u32 = 512;
/// Bytes of a row of 4×4 blocks and the rows.
const ROW_BYTES: usize = (CONTROLLER_W as usize / 4) * 16;
const ROWS: usize = CONTROLLER_H as usize / 4;
/// Textures of the known size and format with another hash: logged, this
/// many at most.
const OTHERS_LOGGED: usize = 8;

/// The host texture a known texture's upload went into.
pub(crate) enum Target {
    /// A registry entry's or a mip handle's (`crate::texevents::Hosted`).
    Hosted(Arc<crate::texevents::Hosted>),
    /// A texture object's host copy.
    Object(Arc<crate::resource::HostTexture>),
}

enum Kept {
    Hosted(Weak<crate::texevents::Hosted>),
    Object(Weak<crate::resource::HostTexture>),
}

impl Kept {
    fn same(&self, t: &Target) -> bool {
        match (self, t) {
            (Kept::Hosted(w), Target::Hosted(a)) => std::ptr::eq(w.as_ptr(), Arc::as_ptr(a)),
            (Kept::Object(w), Target::Object(a)) => std::ptr::eq(w.as_ptr(), Arc::as_ptr(a)),
            _ => false,
        }
    }
    fn alive(&self) -> bool {
        match self {
            Kept::Hosted(w) => w.strong_count() > 0,
            Kept::Object(w) => w.strong_count() > 0,
        }
    }
}

struct Seen {
    kept: Kept,
    /// The footprint of level 0 (offset 0) and its subresource.
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    subresource: u32,
}

#[derive(Default)]
struct State {
    /// Our picture's blocks (rows of [`ROW_BYTES`]); `None`: the title's.
    art: Option<Arc<Vec<u8>>>,
    /// Bumped at each [`set_controller_art`].
    revision: u64,
    /// The title's own level 0, from the first sight.
    original: Option<Arc<Vec<u8>>>,
    targets: Vec<Seen>,
    /// Hashes of same-sized textures that are not it (logged once each).
    others: Vec<[u8; 32]>,
    /// Swaps made at the title's uploads, re-uploads queued.
    swaps: u64,
    reuploads: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

fn hex(h: &[u8]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// The keyboard picture's watch was started (`larp_game::keyboard_art`):
/// until then [`detiled`] returns at once.
static ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From now on [`detiled`] looks for the known textures (before the title
/// uploads them, so call it before the title runs).
pub fn arm() {
    ARMED.store(true, std::sync::atomic::Ordering::Release);
}

fn is_bc7(f: DXGI_FORMAT) -> bool {
    matches!(f, DXGI_FORMAT_BC7_TYPELESS | DXGI_FORMAT_BC7_UNORM | DXGI_FORMAT_BC7_UNORM_SRGB)
}

/// After `crate::texture::detile_into` put the levels `parts` of a texture
/// laid out as `layout` into upload memory at `data`: if it is a known
/// texture, its level 0 there becomes our picture's (while there is one),
/// and `target` (asked only then) is remembered for later changes.
/// `path`: who uploads it (logs).
pub(crate) fn detiled(
    layout: &larp_formats::texture::Layout,
    data: *mut u8,
    parts: &[crate::texture::Part],
    path: &'static str,
    target: impl FnOnce() -> Option<Target>,
) {
    if !ARMED.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let d = &layout.desc;
    if d.width != CONTROLLER_W || d.height != CONTROLLER_H || d.mips != 1 || d.element_bytes != 16 || d.block != 4 {
        return;
    }
    let Some(part) = parts.iter().find(|p| p.mip == 0 && p.slice == 0) else { return };
    let f = part.footprint.Footprint;
    if !is_bc7(f.Format) || (part.rows as usize) < ROWS || (f.RowPitch as usize) < ROW_BYTES {
        return;
    }
    let pitch = f.RowPitch as usize;
    // SAFETY: the caller's upload memory holds the part's footprint (rows of
    // `pitch`, `rows` of them), written by the detile just now.
    let level = unsafe { std::slice::from_raw_parts_mut(data.add(part.footprint.Offset as usize), pitch * ROWS) };
    let mut h = blake3::Hasher::new();
    for r in 0..ROWS {
        h.update(&level[r * pitch..r * pitch + ROW_BYTES]);
    }
    let hash: [u8; 32] = h.finalize().into();
    if hash != CONTROLLER_HASH {
        let new = with_state(|s| {
            let new = s.others.len() < OTHERS_LOGGED && !s.others.contains(&hash);
            if new {
                s.others.push(hash);
            }
            new
        });
        if new {
            tracing::info!(
                hash = %hex(&hash),
                path,
                "texswap: a BC7 1024x512 one-level texture that is not CONTROLLER (hash differs; logged {OTHERS_LOGGED} at most)"
            );
        }
        return;
    }
    // The host texture is remembered only if it is that texture's size and
    // format (a later upload of new bytes goes only there).
    let target = target().filter(|t| {
        let ok = host_matches(t);
        if !ok {
            tracing::warn!(path, "texswap: CONTROLLER's host texture is not BC7 1024x512: not remembered (its upload is still the title's or ours, nothing later)");
        }
        ok
    });
    let mut footprint = part.footprint;
    footprint.Offset = 0;
    // A host texture of one level and one slice: level 0 is subresource 0.
    let subresource = 0;
    let (art, first, new_target, swaps) = with_state(|s| {
        let first = s.original.is_none();
        if first {
            let mut original = Vec::with_capacity(ROW_BYTES * ROWS);
            for r in 0..ROWS {
                original.extend_from_slice(&level[r * pitch..r * pitch + ROW_BYTES]);
            }
            s.original = Some(Arc::new(original));
        }
        s.targets.retain(|t| t.kept.alive());
        let new_target = match &target {
            Some(t) if !s.targets.iter().any(|k| k.kept.same(t)) => {
                let kept = match t {
                    Target::Hosted(a) => Kept::Hosted(Arc::downgrade(a)),
                    Target::Object(a) => Kept::Object(Arc::downgrade(a)),
                };
                s.targets.push(Seen { kept, footprint, subresource });
                true
            }
            _ => false,
        };
        if s.art.is_some() {
            s.swaps += 1;
        }
        (s.art.clone(), first, new_target, s.swaps)
    });
    if first || new_target {
        tracing::info!(
            hash = %hex(&hash),
            size = "1024x512",
            format = f.Format.0,
            format_name = "BC7_UNORM (title: BC7, 1 level, SW_64KB_D)",
            uv = "0,0-1,1 (the whole texture: no atlas cut)",
            pool = "data/ttdb/ui/platform.ttpf #0",
            path,
            host_texture = target.is_some(),
            "texswap: texture CONTROLLER identified (IMG_Gamepad of the Controls screen)"
        );
    }
    if let Some(art) = art {
        for r in 0..ROWS {
            level[r * pitch..r * pitch + ROW_BYTES].copy_from_slice(&art[r * ROW_BYTES..(r + 1) * ROW_BYTES]);
        }
        tracing::info!(path, swaps, "texswap: CONTROLLER upload swapped for the keyboard picture (the title's upload, same size and format)");
    }
}

/// Whether a host texture is CONTROLLER's shape: BC7, 1024×512, level 0
/// at subresource 0.
fn host_matches(t: &Target) -> bool {
    let desc = match t {
        Target::Hosted(h) => *h.desc(),
        // SAFETY: a live resource.
        Target::Object(o) => unsafe { o.texture.GetDesc() },
    };
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.Width == u64::from(CONTROLLER_W)
        && desc.Height == CONTROLLER_H
        && desc.MipLevels >= 1
        && desc.DepthOrArraySize >= 1
        && is_bc7(desc.Format)
}

/// The picture for `CONTROLLER`: 1024×512 RGBA8, straight alpha (`None`:
/// the title's own). Encoded to the texture's format (BC7) here, on the
/// caller's thread; then every host texture of it seen so far gets the new
/// bytes ahead of the next submission, and later uploads of it get them at
/// their detile.
pub fn set_controller_art(rgba: Option<Vec<u8>>) {
    let blocks = match &rgba {
        Some(p) if p.len() == (CONTROLLER_W * CONTROLLER_H * 4) as usize => Some(encoded(p)),
        Some(p) => {
            tracing::warn!(bytes = p.len(), "texswap: a CONTROLLER picture that is not 1024x512 RGBA8: ignored");
            return;
        }
        None => None,
    };
    let (bytes, targets, revision) = with_state(|s| {
        s.art = blocks.clone();
        s.revision += 1;
        s.targets.retain(|t| t.kept.alive());
        let bytes = blocks.clone().or_else(|| s.original.clone());
        let targets: Vec<(Target, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32)> = s
            .targets
            .iter()
            .filter_map(|t| {
                let target = match &t.kept {
                    Kept::Hosted(w) => Target::Hosted(w.upgrade()?),
                    Kept::Object(w) => Target::Object(w.upgrade()?),
                };
                Some((target, t.footprint, t.subresource))
            })
            .collect();
        (bytes, targets, s.revision)
    });
    let Some(bytes) = bytes else {
        tracing::info!(
            revision,
            keyboard = blocks.is_some(),
            "texswap: CONTROLLER not seen yet: the picture goes in at its first upload"
        );
        return;
    };
    let mut queued = 0;
    for (target, footprint, subresource) in targets {
        if reupload(&target, footprint, subresource, &bytes) {
            queued += 1;
        }
    }
    let total = with_state(|s| {
        s.reuploads += queued;
        s.reuploads
    });
    tracing::info!(
        revision,
        keyboard = blocks.is_some(),
        host_textures = queued,
        reuploads = total,
        "texswap: CONTROLLER regenerated: its host textures get the new bytes ahead of the next submission"
    );
}

/// Pictures encoded already (the blake3 of the RGBA, its BC7 blocks), the
/// newest last: a switch back to a picture shown before (pad -> keyboard)
/// does not encode it again (~100 ms each time before).
static ENCODED: Mutex<Vec<([u8; 32], Arc<Vec<u8>>)>> = Mutex::new(Vec::new());
/// Encoded pictures kept (512 KiB each).
const ENCODED_KEPT: usize = 4;

/// `rgba`'s BC7 blocks, encoded once per picture.
fn encoded(rgba: &[u8]) -> Arc<Vec<u8>> {
    let hash: [u8; 32] = *blake3::hash(rgba).as_bytes();
    if let Some(b) = ENCODED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(h, _)| *h == hash).map(|(_, b)| b.clone()) {
        tracing::info!(bytes = b.len(), "texswap: keyboard picture's BC7 taken from the ones encoded already for CONTROLLER");
        return b;
    }
    let began = std::time::Instant::now();
    let b = Arc::new(bc7::encode(rgba, CONTROLLER_W as usize, CONTROLLER_H as usize));
    tracing::info!(
        bytes = b.len(),
        ms = began.elapsed().as_millis() as u64,
        "texswap: keyboard picture encoded to BC7 (modes 5/6) for CONTROLLER"
    );
    let mut kept = ENCODED.lock().unwrap_or_else(|e| e.into_inner());
    if !kept.iter().any(|(h, _)| *h == hash) {
        if kept.len() >= ENCODED_KEPT {
            kept.remove(0);
        }
        kept.push((hash, b.clone()));
    }
    b
}

/// Queues `bytes` (rows of [`ROW_BYTES`]) into level 0 of `target`.
fn reupload(target: &Target, mut footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT, subresource: u32, bytes: &[u8]) -> bool {
    if !host_matches(target) || bytes.len() != ROW_BYTES * ROWS || (footprint.Footprint.RowPitch as usize) < ROW_BYTES {
        return false;
    }
    let pitch = footprint.Footprint.RowPitch as usize;
    let len = (pitch * ROWS) as u64;
    let Some((buffer, offset, data)) = crate::texevents::upload_memory(len) else {
        tracing::warn!("texswap: no upload memory for CONTROLLER's new bytes");
        return false;
    };
    for r in 0..ROWS {
        // SAFETY: `len` bytes of upload memory cut for this upload.
        unsafe { std::ptr::copy_nonoverlapping(bytes[r * ROW_BYTES..].as_ptr(), data.add(r * pitch), ROW_BYTES) };
    }
    footprint.Offset = offset;
    match target {
        Target::Hosted(h) => crate::mips::queue_upload(h.clone(), buffer, vec![(subresource, footprint)]),
        Target::Object(o) => crate::texevents::queue_object_upload(crate::texevents::ObjectUpload {
            host: o.clone(),
            buffer,
            copies: vec![(subresource, footprint)],
        }),
    }
    true
}
