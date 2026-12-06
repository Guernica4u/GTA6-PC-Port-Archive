//! A failed immediate mirror can remember its key without holding a GPU
//! image. The ordinary flip skips that key. Recover it with a receipt for
//! the exact allocation, requested mips and active write.

use super::*;
use crate::texture::graphics_upload::{MipCopies, reached, view_count};
use std::sync::atomic::Ordering::Relaxed;

pub(crate) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_REPAIR_EMPTY_TEXTURE_VIEW"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    key: u64,
    write: u64,
    serial: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Pending {
    index: u32,
    handle: u64,
    identity: Identity,
}

pub(crate) fn tracked_mips(desc: &D3D12_RESOURCE_DESC) -> Option<Box<MipCopies>> {
    ((enabled() || super::handoff::enabled())
        && matches!(
            desc.Dimension,
            D3D12_RESOURCE_DIMENSION_TEXTURE1D | D3D12_RESOURCE_DIMENSION_TEXTURE2D
        )
        && desc.DepthOrArraySize == 1
        && desc.SampleDesc.Count == 1
        && (1..=16).contains(&desc.MipLevels)
        && desc.Flags.0 & 0xf == 0)
        .then(|| Box::new(MipCopies::new(u32::from(desc.MipLevels))))
}

pub(super) fn placed(view: &View) -> Option<(&[u32; 14], &[u32; 16], u64)> {
    let View::Placed(false, shape, words) = view else {
        return None;
    };
    let dimension_matches = matches!((shape[0], words[1]), (2, 2) | (3, 4));
    let address = u64::from(words[10]) | (u64::from(words[11]) << 32);
    (dimension_matches
        && address != 0
        && (shape[7] & 0xffff) == 1
        && shape[9] == 1
        && shape[12] & 0xf == 0)
        .then_some((shape, words, address))
}

pub(super) fn view_in(
    view: &View,
    texture: &ID3D12Resource,
    base: u32,
    total: u32,
) -> Option<(D3D12_SHADER_RESOURCE_VIEW_DESC, u32, u32)> {
    let (_, words, _) = placed(view)?;
    let mut desc = srv_desc(words[..10].try_into().ok()?);
    if base > 0 {
        if desc.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D {
            return None;
        }
        from_base(&mut desc, base, total);
    }
    // SAFETY: the member matches the dimension, already checked against
    // the guest shape above. Array and nonzero planes never enter.
    let (first, count) = unsafe {
        match desc.ViewDimension {
            D3D12_SRV_DIMENSION_TEXTURE1D => {
                let native = desc.Anonymous.Texture1D;
                (native.MostDetailedMip, native.MipLevels)
            }
            D3D12_SRV_DIMENSION_TEXTURE2D => {
                let native = desc.Anonymous.Texture2D;
                if native.PlaneSlice != 0 {
                    return None;
                }
                (native.MostDetailedMip, native.MipLevels)
            }
            _ => return None,
        }
    };
    let count = view_count(first, count, total)?;
    if !fits(texture, Some(&mut desc.Format), false) {
        return None;
    }
    Some((desc, first, count))
}

pub(super) fn requested(
    view: &View,
    copy: &crate::resource::HostTexture,
) -> Option<(D3D12_SHADER_RESOURCE_VIEW_DESC, u64)> {
    let proof = copy.mip_copies.as_deref()?;
    let (desc, first, count) = view_in(view, &copy.texture, copy.base, proof.count())?;
    Some((desc, proof.required(first, count)?))
}

#[derive(PartialEq, Eq)]
pub(super) enum Commit {
    Waiting,
    Recovered,
    Discarded,
}

impl HostHeap {
    /// Called only for an upload request the ordinary streamer is serving.
    /// Leave its real null descriptor and attempted key in place until the
    /// GPU can prove it safe to replace them.
    pub(crate) fn empty_upload(
        &self,
        index: u32,
        handle: u64,
        write: u64,
        wanted: &View,
    ) -> Option<Pending> {
        if !enabled() || self.sampler {
            return None;
        }
        let key = record_key(handle);
        if key == 0 || self.made.get(index) != Some(key) {
            return None;
        }
        let _made = self.made.lock(index);
        if self.made.get(index) != Some(key)
            || self.kept_in(index).is_some()
            || record_key(handle) != key
            || view_at(key as u32, (key >> 32) as u32).as_ref() != Some(wanted)
        {
            return None;
        }
        let (shape, _, address) = placed(wanted)?;
        let copy = shown_copy(wanted)?;
        copy.mip_copies.as_ref()?;
        let bytes = crate::resource::placed_bytes_from(shape, copy.base)?;
        if bytes == 0 || !crate::texture::committed(address as *const u8, bytes as usize) {
            return None;
        }
        let mut queue = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        queue.same(index, write)?;
        let identity = Identity {
            key,
            write,
            serial: copy.serial,
        };
        queue.empty_repairs.insert(index, identity);
        Some(Pending {
            index,
            handle,
            identity,
        })
    }

    fn empty_flip(&self, pending: Pending) -> Flip {
        Flip {
            after: 0,
            heap: std::ptr::from_ref(self) as usize,
            index: pending.index,
            handle: pending.handle,
            key: pending.identity.key,
            late: Some(crate::frame::current()),
            asked: crate::host::now_ms(),
            empty: Some(pending.identity),
        }
    }

    pub(crate) fn empty_after(&self, list: &crate::host::HostList, pending: Pending) {
        let flip = self.empty_flip(pending);
        list.defer_host(move || {
            let mut flip = flip;
            flip.after = crate::host::submissions().0;
            FLIPS.lock().unwrap_or_else(|e| e.into_inner()).push(flip);
        });
    }

    pub(crate) fn empty_ahead(&self, job: &crate::texture::ahead::Job, pending: Pending) {
        if job.copy_serial() != pending.identity.serial {
            self.discard_empty(pending.index, pending.identity);
            return;
        }
        let flip = self.empty_flip(pending);
        job.then(move || FLIPS.lock().unwrap_or_else(|e| e.into_inner()).push(flip));
    }

    fn discard_empty(&self, index: u32, identity: Identity) {
        let mut queue = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        if queue.empty_repairs.get(&index) == Some(&identity) {
            queue.empty_repairs.remove(&index);
        }
    }

    // Called under the slot's Made lock. Check the separate active repair
    // identity even when the ordinary queue has already consumed its entry.
    pub(super) fn commit_empty(
        &self,
        flip: &Flip,
        identity: Identity,
        native: &std::cell::OnceCell<Option<u64>>,
    ) -> Commit {
        if self
            .textures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .empty_repairs
            .get(&flip.index)
            != Some(&identity)
        {
            return Commit::Discarded;
        }
        let current = || {
            self.made.get(flip.index) == Some(identity.key)
                && record_key(flip.handle) == identity.key
                && self.kept_in(flip.index).is_none()
        };
        let selected = (|| {
            if !current() {
                return None;
            }
            let view = view_at(identity.key as u32, (identity.key >> 32) as u32)?;
            let copy = shown_copy(&view).filter(|copy| copy.serial == identity.serial)?;
            let (shape, _, address) = placed(&view)?;
            let bytes = crate::resource::placed_bytes_from(shape, copy.base)?;
            let (desc, required) = requested(&view, &copy)?;
            Some((copy, desc, required, address, bytes))
        })();
        let Some((copy, desc, required, address, bytes)) = selected else {
            self.discard_empty(flip.index, identity);
            return Commit::Discarded;
        };
        let Some(completed) = *native.get_or_init(crate::host::graphics_completed) else {
            self.discard_empty(flip.index, identity);
            return Commit::Discarded;
        };
        if !reached(required, completed)
            || !crate::host::image_fence::ready_by(&copy.texture, completed)
        {
            return Commit::Waiting;
        }
        if bytes == 0 || !crate::texture::committed(address as *const u8, bytes as usize) {
            self.discard_empty(flip.index, identity);
            return Commit::Discarded;
        }
        let (Some(at), Some(host)) = (staged(false, 0), host()) else {
            self.discard_empty(flip.index, identity);
            return Commit::Discarded;
        };
        // SAFETY: the held resource is the same allocation whose copies
        // were proved. Make in the private CPU slot, then publish atomically.
        unsafe {
            host.device
                .CreateShaderResourceView(&copy.texture, Some(&desc), at)
        };
        // Recheck the active write after the resource and source lookups.
        // A newer write can arrive even with the Made lock held.
        let mut queue = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        if queue.empty_repairs.get(&flip.index) != Some(&identity) {
            return Commit::Discarded;
        }
        queue.empty_repairs.remove(&flip.index);
        if !current() {
            return Commit::Discarded;
        }
        self.put(flip.index);
        self.clear_twin(flip.index);
        self.keep(flip.index, Some(copy.texture.clone()));
        self.quick_is(flip.index, identity.key);
        drop(queue);

        static RECOVERED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = RECOVERED.fetch_add(1, Relaxed) + 1;
        if n <= 8 || n.is_power_of_two() {
            let desc = unsafe { copy.texture.GetDesc() };
            tracing::info!(
                n,
                slot = flip.index,
                key = format_args!("{:#018x}", identity.key),
                write = identity.write,
                serial = identity.serial,
                required,
                completed,
                width = desc.Width,
                height = desc.Height,
                mips = desc.MipLevels,
                format = desc.Format.0,
                guest_base = copy.base,
                "fenced recovery of a keyed empty texture view"
            );
        }
        Commit::Recovered
    }
}

#[cfg(test)]
pub(super) mod native_test;
