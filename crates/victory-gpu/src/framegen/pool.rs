//! The pictures of ours that presents are given and generated frames may
//! still read, kept in flight.
//!
//! Ported from ByBogdy/victory-bogdy v1.4 (`PR #109`, GPL-3.0), whose picture
//! pool is adapted from movrren/larped `b8337245`: a picture a waiting frame
//! names is not written over by a later one. In this port the pictures are
//! the HUD-less copies AMD's frame generation swap chain is given with the
//! frames it generates ([`crate::framegen::Swap::hudless`]): a generated
//! frame can still read the copy after the present it was given for, so the
//! next source frame's copy must not land on it.
//!
//! The pool hands out a slot only once the present it was last given for is
//! [`PRESENTS_IN_FLIGHT`] presents behind, the same count as the swap chain's
//! buffers; with one picture a present, that is what the runtime can still
//! hold.

/// Presents a picture of ours may still be read by after the one it was given
/// for: the swap chain's buffers ([`crate::host::present::BUFFERS`]).
pub(crate) const PRESENTS_IN_FLIGHT: u64 = 3;

/// Picture slots, and the present each was last given for (`None`: never).
pub(crate) struct Pool {
    given: Vec<Option<u64>>,
}

impl Pool {
    /// A pool of `slots` pictures, at least the presents in flight: with
    /// fewer, one would be written again while a generated frame may read it.
    pub(crate) fn new(slots: usize) -> Self {
        Pool {
            given: vec![None; slots.max(PRESENTS_IN_FLIGHT as usize)],
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.given.len()
    }

    /// The slot for `frame`: one last given [`PRESENTS_IN_FLIGHT`] presents
    /// ago or never. A slot a generated frame may still read is not handed
    /// out; should every slot be that young (more pictures in flight than the
    /// swap chain has buffers, which cannot happen with three and one a
    /// present), the oldest is taken rather than leaving this frame without.
    pub(crate) fn acquire(&mut self, frame: u64) -> usize {
        let free = self.given.iter().position(|given| {
            given.is_none_or(|at| frame >= at.saturating_add(PRESENTS_IN_FLIGHT))
        });
        let slot = free.unwrap_or_else(|| {
            self.given
                .iter()
                .enumerate()
                .min_by_key(|(_, at)| at.unwrap_or(0))
                .map(|(slot, _)| slot)
                .unwrap_or(0)
        });
        self.given[slot] = Some(frame);
        slot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Three pictures in flight stay distinct, and a slot is not given out
    /// again until the presents that could read it are past: a new title
    /// picture never overwrites a late one a generated frame may read.
    #[test]
    fn a_slot_is_not_written_again_while_a_generated_frame_may_read_it() {
        let mut pool = Pool::new(PRESENTS_IN_FLIGHT as usize);
        let mut last_given: Vec<Option<u64>> = vec![None; pool.len()];
        let mut use_of: Vec<Vec<u64>> = vec![Vec::new(); pool.len()];
        let mut in_flight = HashSet::new();
        for frame in 0..40u64 {
            let slot = pool.acquire(frame);
            // Every use of one slot is at least the presents in flight apart.
            if let Some(at) = last_given[slot] {
                assert!(
                    frame >= at + PRESENTS_IN_FLIGHT,
                    "slot {slot} written at {frame} after {at}"
                );
            }
            // No more pictures in flight than the swap chain's buffers.
            in_flight.insert(frame);
            let young: Vec<u64> = in_flight
                .iter()
                .copied()
                .filter(|given| frame < given + PRESENTS_IN_FLIGHT)
                .collect();
            assert!(
                young.len() <= PRESENTS_IN_FLIGHT as usize,
                "{frame}: {young:?}"
            );
            last_given[slot] = Some(frame);
            use_of[slot].push(frame);
        }
        // Every slot is used.
        assert!(use_of.iter().all(|uses| !uses.is_empty()));
    }

    /// The first presents in flight get distinct slots; a pool asked for
    /// fewer than in flight still has enough.
    #[test]
    fn the_first_pictures_in_flight_take_distinct_slots() {
        let mut pool = Pool::new(1);
        assert_eq!(pool.len(), PRESENTS_IN_FLIGHT as usize);
        let first: HashSet<usize> = (0..PRESENTS_IN_FLIGHT)
            .map(|frame| pool.acquire(frame))
            .collect();
        assert_eq!(first.len(), PRESENTS_IN_FLIGHT as usize);
    }

    /// A pool whose slots are all young (more pictures per present than the
    /// swap chain's buffers) hands out the oldest rather than leaving the
    /// frame without one.
    #[test]
    fn every_slot_young_hands_out_the_oldest() {
        let mut pool = Pool::new(PRESENTS_IN_FLIGHT as usize);
        assert_eq!(pool.acquire(10), 0);
        assert_eq!(pool.acquire(10), 1);
        assert_eq!(pool.acquire(10), 2);
        assert_eq!(pool.acquire(10), 0);
    }
}
