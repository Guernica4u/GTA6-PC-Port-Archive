//! Keep the already visible image until an exact replacement is ready.
//! A guest address can name a new native copy before any mip was uploaded.

use super::*;
use crate::resource::HostTexture;
use crate::texture::graphics_upload::{MIPS, reached, required_from};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::core::{GUID, Interface};

pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_FENCED_TEXTURE_HANDOFF"))
}

/// Whether `resource`'s current host copy has already completed its required
/// GPU uploads and image-reuse fence for `view`, so mirroring a slot to it
/// immediately will never sample an in-flight copy.
pub(crate) fn view_ready(view: &View, resource: crate::object::This) -> bool {
    let Some(copy) = crate::resource::made_copy(resource) else {
        return false;
    };
    let Some(done) = crate::host::graphics_completed() else {
        return false;
    };
    let Some((_, required)) = super::empty_view::requested(view, &copy) else {
        return crate::host::image_fence::ready_by(&copy.texture, done);
    };
    reached(required, done) && crate::host::image_fence::ready_by(&copy.texture, done)
}

const UPLOAD: GUID = GUID::from_u128(0x9dd19d6d_6b3c_4699_90c4_31cefe03cca9);
const WORDS: usize = 2 + MIPS;
type NativeReceipt = [u64; WORDS];

/// The receipt follows the actual D3D12 resource. A slot can keep that
/// resource after the guest address no longer owns its HostTexture.
pub(crate) fn remember(copy: &HostTexture) {
    if !enabled() {
        return;
    }
    let Some(proof) = &copy.mip_copies else { return };
    proof.stamp(|mips| {
        let mut words = [0; WORDS];
        words[0] = (u64::from(proof.count()) << 32) | u64::from(copy.base);
        words[1] = copy.serial;
        words[2..].copy_from_slice(&mips);
        // SAFETY: a live resource, and D3D12 copies exactly these stack bytes.
        let stored = unsafe {
            copy.texture.SetPrivateData(&UPLOAD, size_of_val(&words) as u32, Some(words.as_ptr().cast()))
        };
        if stored.is_err() {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| tracing::warn!("a placed texture could not retain its upload receipt"));
        }
    });
}

fn receipt(image: &ID3D12Resource) -> Option<NativeReceipt> {
    let mut words: NativeReceipt = [0; WORDS];
    let mut bytes = size_of_val(&words) as u32;
    // SAFETY: a live resource and writable storage of the reported capacity.
    unsafe { image.GetPrivateData(&UPLOAD, &mut bytes, Some(words.as_mut_ptr().cast())) }.ok()?;
    (bytes as usize == size_of_val(&words) && words[1] != 0).then_some(words)
}

fn ready(
    view: &View, image: &ID3D12Resource, done: u64,
) -> Option<(D3D12_SHADER_RESOURCE_VIEW_DESC, u64, u64)> {
    let words = receipt(image)?;
    let (base, count) = (words[0] as u32, (words[0] >> 32) as u32);
    let (_, words_for_view, _) = super::empty_view::placed(view)?;
    // SAFETY: the slot holds this resource through validation.
    let shape = unsafe { image.GetDesc() };
    if base >= MIPS as u32
        || !matches!((shape.Dimension, words_for_view[1]),
            (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 2) | (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 4))
        || shape.DepthOrArraySize != 1
        || shape.SampleDesc.Count != 1
        || u32::from(shape.MipLevels) != count
    {
        return None;
    }
    let (desc, first, levels) = super::empty_view::view_in(view, image, base, count)?;
    let required = required_from(words.get(2..2 + count as usize)?, first, levels)?;
    (reached(required, done) && crate::host::image_fence::ready_by(image, done))
        .then_some((desc, words[1], required))
}

fn same_texture(a: &ID3D12Resource, b: &ID3D12Resource) -> bool {
    a.as_raw() == b.as_raw()
}

fn holding(heap: &HostHeap, index: u32, key: u64, resource: &ID3D12Resource) -> bool {
    heap.made.get(index) == Some(key)
        && heap.kept_in(index).is_some_and(|image| same_texture(&image, resource))
}

pub(super) fn stand_in(heap: &HostHeap, to: u32, from: u32, key: u64, donor: u64, view: &View) -> bool {
    if to == from {
        return false;
    }
    // Made is sharded. Never hold source and destination locks together.
    let image = {
        let _from = heap.made.lock(from);
        let Some(image) = heap.kept_in(from) else { return false };
        if heap.made.get(from) != Some(donor) {
            return false;
        }
        image
    };
    let Some(done) = crate::host::graphics_completed() else { return false };
    let Some((desc, serial, required)) = ready(view, &image, done) else { return false };
    let _to = heap.made.lock(to);
    let still_wants = || heap.made.get(to) == Some(0)
        && heap.cell_key(to) == Some(key)
        && holding(heap, from, donor, &image);
    let (Some(at), Some(host)) = (staged(false, 0), host()) else { return false };
    if !still_wants() {
        return false;
    }
    // SAFETY: make a descriptor to the held allocation in the private CPU
    // slot. Do not copy from a shader-visible heap or resolve the address again.
    unsafe { host.device.CreateShaderResourceView(&image, Some(&desc), at) };
    if !still_wants() {
        return false;
    }
    heap.quick_is(to, 0);
    heap.put(to);
    heap.clear_twin(to);
    heap.keep(to, Some(image));
    heap.made.set(to, donor);
    static DONORS: AtomicU64 = AtomicU64::new(0);
    let n = DONORS.fetch_add(1, Relaxed) + 1;
    if n <= 8 || n.is_power_of_two() {
        tracing::info!(n, from, to, serial, required, done,
            "texture handoff reused the actual completed donor image");
    }
    true
}

/// The CPU upload that populated `serial` is the only one that can
/// authorize a replacement for this event, even if its guest address is
/// in use by yet another native image when the event is processed.
static UPGRADES: Mutex<BTreeMap<(u64, u64), u64>> = Mutex::new(BTreeMap::new());

pub(crate) fn remember_upgrade(start: u64, copy: &HostTexture) {
    if !enabled() || !copy.grown.load(Relaxed) {
        return;
    }
    let Some(proof) = &copy.mip_copies else { return };
    let Some(fence) = proof.required(0, proof.count()) else { return };
    if copy.grown.swap(false, Relaxed) {
        UPGRADES.lock().unwrap_or_else(|e| e.into_inner()).insert((start, copy.serial), fence);
    }
}

pub(super) fn remake(heap: &HostHeap) -> usize {
    if !enabled() || UPGRADES.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        return 0;
    }
    let Some(done) = crate::host::graphics_completed() else { return 0 };
    let ready_upgrades = {
        let mut waiting = UPGRADES.lock().unwrap_or_else(|e| e.into_inner());
        let mut ready = Vec::new();
        waiting.retain(|&key, fence| {
            if reached(*fence, done) {
                ready.push(key);
                false
            } else {
                true
            }
        });
        ready
    };
    let mut redone = 0;
    let Some(host) = host() else { return 0 };
    for (start, serial) in ready_upgrades {
        let slots = heap.placed.lock().unwrap_or_else(|e| e.into_inner()).slots_at(start);
        for slot in slots {
            let _made = heap.made.lock(slot);
            let Some(key) = heap.made.get(slot).filter(|&key| key != 0) else { continue };
            let Some(held) = heap.kept_in(slot) else { continue };
            let Some(view) = view_at(key as u32, (key >> 32) as u32) else { continue };
            if !super::empty_view::placed(&view).is_some_and(|(_, _, address)| address == start) {
                continue;
            }
            let Some(copy) = shown_copy(&view).filter(|c| c.serial == serial) else { continue };
            if same_texture(&held, &copy.texture) {
                continue;
            }
            let Some((desc, required)) = super::empty_view::requested(&view, &copy) else { continue };
            if !reached(required, done) || !crate::host::image_fence::ready_by(&copy.texture, done) {
                continue;
            }
            let Some(at) = staged(false, 0) else { continue };
            // SAFETY: the exact allocation named by a completed upload was
            // kept through validation and is held when the slot is copied.
            unsafe { host.device.CreateShaderResourceView(&copy.texture, Some(&desc), at) };
            if !shown_copy(&view).is_some_and(|current| current.serial == serial) {
                continue;
            }
            let quick = heap.quick_key(slot);
            heap.quick_is(slot, 0);
            heap.put(slot);
            heap.keep(slot, Some(copy.texture.clone()));
            heap.quick_is(slot, quick);
            redone += 1;
            static REMADE: AtomicU64 = AtomicU64::new(0);
            let n = REMADE.fetch_add(1, Relaxed) + 1;
            if n <= 8 || n.is_power_of_two() {
                tracing::info!(n, slot, serial, required, done,
                    "texture handoff published the exact completed mip upgrade");
            }
        }
    }
    redone
}

#[cfg(test)]
mod native_test;
