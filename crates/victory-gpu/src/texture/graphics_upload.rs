//! Native proof of initial data for ordinary sampled 2D textures. Nothing
//! reads a CPU scheduling flag as evidence of a GPU copy.

use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, AcqRel, Relaxed, Release},
};

pub(crate) const MIPS: usize = 16;

/// A staging allocation can come from a recycled pool. Until its exact mip
/// has been detiled, neither a zero source hash nor a full range is proof
/// that its bytes have been written.
#[derive(Default)]
pub(crate) struct WrittenParts(AtomicU32);

impl WrittenParts {
    pub(crate) fn clear(&self) {
        self.0.store(0, Release);
    }

    pub(crate) fn mark(&self, part: usize, valid: bool) {
        if part < MIPS {
            let bit = 1u32 << part;
            if valid {
                self.0.fetch_or(bit, AcqRel);
            } else {
                self.0.fetch_and(!bit, AcqRel);
            }
        }
    }

    pub(crate) fn has(&self, part: usize) -> bool {
        part < MIPS && self.0.load(Acquire) & (1 << part) != 0
    }

    #[cfg(test)]
    pub(crate) fn has_all(&self, count: usize) -> bool {
        (1..=MIPS).contains(&count)
            && self.0.load(Acquire) & ((1 << count) - 1) == (1 << count) - 1
    }
}

/// Per native allocation and per mip. 0 is unrecorded, 1 is a verified
/// copy-queue upload, and a graphics upload stores its own fence plus one.
/// A later refresh cannot un-initialize an already established mip.
pub(crate) struct MipCopies {
    count: u32,
    proof: [AtomicU64; MIPS],
    stamp: std::sync::Mutex<()>,
}

impl MipCopies {
    pub(crate) fn new(count: u32) -> Self {
        Self {
            count: if count as usize <= MIPS { count } else { 0 },
            proof: [const { AtomicU64::new(0) }; MIPS],
            stamp: std::sync::Mutex::new(()),
        }
    }

    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    fn record(&self, mip: u32, encoded: u64) -> bool {
        if mip < self.count {
            let proof = &self.proof[mip as usize];
            return proof.fetch_update(Release, Relaxed, |seen| {
                (seen == 0 || encoded < seen).then_some(encoded)
            }).is_ok();
        }
        false
    }

    pub(crate) fn recorded(&self, mip: u32, native_fence: u64) -> bool {
        if native_fence != 0 && let Some(encoded) = native_fence.checked_add(1) {
            return self.record(mip, encoded);
        }
        false
    }

    pub(crate) fn copied_ahead(&self, first: u32, count: u32) -> bool {
        let mut changed = false;
        if let Some(end) = first.checked_add(count).filter(|&end| end <= self.count) {
            for mip in first..end {
                changed |= self.record(mip, 1);
            }
        }
        changed
    }

    /// Serialize native image metadata updates. The staging and graphics
    /// workers can observe different mips, but an older snapshot must
    /// never overwrite a receipt containing more completed work.
    pub(crate) fn stamp(&self, emit: impl FnOnce([u64; MIPS])) {
        let _stamp = self.stamp.lock().unwrap_or_else(|e| e.into_inner());
        emit(self.proof.each_ref().map(|fence| fence.load(Acquire)));
    }

    /// The latest fence required by the entire SRV range. None is not a
    /// pending fence. Some part of the image has no upload proof at all.
    pub(crate) fn required(&self, first: u32, count: u32) -> Option<u64> {
        if count == 0 {
            return None;
        }
        let end = first.checked_add(count).filter(|&end| end <= self.count)?;
        let mut latest = 0;
        for mip in first..end {
            let encoded = self.proof[mip as usize].load(Acquire);
            latest = latest.max(encoded.checked_sub(1)?);
        }
        Some(latest)
    }
}

pub(crate) fn required_from(stamps: &[u64], first: u32, count: u32) -> Option<u64> {
    let end = first.checked_add(count)?;
    let span = stamps.get(first as usize..end as usize)?;
    let encoded = span.iter().copied().min()?;
    if encoded == 0 {
        return None;
    }
    span.iter().copied().max()?.checked_sub(1)
}

/// D3D12's all-mips count is relative to the actual host base, not the
/// number of guest mips before truncation.
pub(crate) fn view_count(first: u32, requested: u32, total: u32) -> Option<u32> {
    let remaining = total.checked_sub(first).filter(|&mips| mips != 0)?;
    if requested == u32::MAX {
        Some(remaining)
    } else {
        (requested != 0 && requested <= remaining).then_some(requested)
    }
}

pub(crate) fn reached(required: u64, completed: u64) -> bool {
    completed != u64::MAX && completed >= required
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neither_a_new_nor_partially_written_stage_is_whole() {
        let stage = WrittenParts::default();
        assert!(!stage.has(0) && !stage.has_all(0));
        stage.mark(0, true);
        assert!(!stage.has_all(2));
        stage.mark(1, true);
        assert!(stage.has_all(2));
        stage.mark(1, false);
        assert!(!stage.has(1));
        stage.clear();
        assert!(!stage.has(0));
    }

    #[test]
    fn only_the_fenced_mips_of_the_exact_native_copy_can_be_shown() {
        let original = MipCopies::new(5);
        let replacement = MipCopies::new(6);
        for mip in 1..5 {
            original.recorded(mip, 27);
        }
        assert_eq!(original.required(1, 4), Some(27));
        assert_eq!(original.required(0, 5), None);
        assert_eq!(replacement.required(1, 4), None);
        assert!(!reached(27, 26));
        assert!(reached(27, 27));
    }

    #[test]
    fn independent_copies_prove_a_view_after_the_last_requested_mip() {
        let copy = MipCopies::new(5);
        copy.copied_ahead(3, 2);
        copy.recorded(1, 41);
        copy.recorded(2, 55);
        copy.recorded(4, 70);
        assert_eq!(copy.required(3, 2), Some(0));
        assert_eq!(copy.required(1, 2), Some(55));
        assert_eq!(copy.required(1, 4), Some(55));
    }

    #[test]
    fn invalid_fence_or_range_is_not_ready() {
        let copy = MipCopies::new(3);
        copy.recorded(0, 0);
        copy.recorded(0, u64::MAX);
        assert!(!reached(27, u64::MAX));
        assert_eq!(copy.required(0, 1), None);
        assert_eq!(copy.required(2, 2), None);
        assert_eq!(copy.required(u32::MAX, 1), None);
        assert_eq!(copy.required(0, 0), None);
    }

    #[test]
    fn the_all_mips_view_is_limited_to_the_native_tail() {
        assert_eq!(view_count(3, u32::MAX, 8), Some(5));
        assert_eq!(view_count(3, 5, 8), Some(5));
        assert_eq!(view_count(3, 6, 8), None);
        assert_eq!(view_count(8, u32::MAX, 8), None);
    }
}
