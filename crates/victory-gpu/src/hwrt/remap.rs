use std::sync::Arc;

/// Maximum linear-probe distance matching `REMAP_HLSL`.
pub(super) const PROBES: usize = 64;

/// Minimum slot count of the BLAS remap hash table.
pub(super) const MIN_CAP: u32 = 4096;

/// Largest snapshot bucket retained inside `TableCache::snapshot`.
pub(super) const REMAP_SNAPSHOT_MAX_BYTES: u64 = 16 << 20;

/// CPU scratch ceiling before excess capacity is released on shrink.
const SCRATCH_KEEP_MAX_SLOTS: usize = 262_144;

/// Remap snapshot reuse is opt-in (`VICTORY_HW_RT_REMAP_SNAPSHOTS=1`) until
/// live hardware RT validation supports default activation.
pub(super) fn enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

/// 32-bit mix matching `hash_u64` in `REMAP_HLSL`.
pub(super) fn hash_u64(va: u64) -> u32 {
    let lo = va as u32;
    let hi = (va >> 32) as u32;
    let mut h = lo ^ hi.wrapping_mul(0x9e37_79b9);
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

/// Power-of-two capacity preserving load factor <= 0.5 with a 1,024-entry headroom.
pub(super) fn table_cap(live_len: usize) -> u32 {
    ((live_len + 1024) * 2)
        .next_power_of_two()
        .max(MIN_CAP as usize) as u32
}

/// Populates `entries` (`cap` slots of `[console_va, host_va]`) and records
/// indices in `live` that were inserted within [`PROBES`].
pub(super) fn build_entries_into(
    entries: &mut Vec<[u64; 2]>,
    cap: u32,
    live: &[(u64, u64)],
    named: &mut Vec<usize>,
) {
    build_entries_recorded(entries,cap,live,named,|_| {});
}

fn build_entries_recorded(
    entries: &mut Vec<[u64; 2]>,
    cap:u32,
    live:&[(u64,u64)],
    named:&mut Vec<usize>,
    mut record_slot:impl FnMut(usize),
) {
    let cap_usize = cap as usize;
    entries.clear();
    entries.resize(cap_usize, [0u64, 0u64]);
    let shrink_floor = cap_usize.max(MIN_CAP as usize);
    if entries.capacity() > shrink_floor.saturating_mul(4)
        && entries.capacity() > SCRATCH_KEEP_MAX_SLOTS
    {
        entries.shrink_to(shrink_floor);
    }

    named.clear();
    named.reserve(live.len());
    let mask = (cap - 1) as usize;
    'live: for (i, &(key, host)) in live.iter().enumerate() {
        if key == 0 {
            continue;
        }
        let mut slot = (hash_u64(key) as usize) & mask;
        for _ in 0..PROBES {
            if entries[slot][0] == 0 {
                entries[slot] = [key, host];
                named.push(i);
                record_slot(slot);
                continue 'live;
            }
            slot = (slot + 1) & mask;
        }
    }
}

/// Allocates and builds a remap table (`cap` slots) plus inserted `live` indices.
#[allow(dead_code)]
pub(super) fn table_entries(cap: u32, live: &[(u64, u64)]) -> (Vec<[u64; 2]>, Vec<usize>) {
    let mut entries = Vec::new();
    let mut named = Vec::new();
    build_entries_into(&mut entries, cap, live, &mut named);
    (entries, named)
}

/// A marked remap appends one u32 per slot followed by its per-dispatch stamp.
/// Pad to the existing upload writer's 16-byte unit. The shader never reads padding.
pub(super) fn append_marks(entries: &mut Vec<[u64; 2]>, marks: &[u32], stamp: u32) {
    assert_eq!(entries.len(), marks.len());
    let pack = |lo, hi| u64::from(lo) | (u64::from(hi) << 32);
    let mut groups = marks.chunks_exact(4);
    entries.reserve(groups.len() + 1);
    for words in &mut groups {
        entries.push([pack(words[0], words[1]), pack(words[2], words[3])]);
    }
    let tail = groups.remainder();
    let mut words = [0; 4];
    words[..tail.len()].copy_from_slice(tail);
    words[tail.len()] = stamp;
    entries.push([pack(words[0], words[1]), pack(words[2], words[3])]);
}

#[test]
fn marked_payload_preserves_entries_and_little_endian_word_offsets() {
    for cap in [1, 2, 3, 4, 7, 8, 4096] {
        let mut entries = vec![[0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00]; cap];
        let before = entries.clone();
        let marks: Vec<_> = (0..cap as u32).map(|i| (i << 17) ^ 0x7654_3210).collect();
        let stamp = 0xfe_dc_ba_98u32;
        append_marks(&mut entries, &marks, stamp);
        assert_eq!(&entries[..cap], &before);
        let payload: Vec<_> = entries[cap..].iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
        let expected: Vec<_> = marks.iter().chain(&[stamp]).flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(&payload[..expected.len()], expected);
        assert!(payload[expected.len()..].iter().all(|&b| b == 0));
    }
}

#[test]
#[ignore = "CPU-only marked payload timing"]
fn marked_payload_cpu() {
    use std::{hint::black_box, time::Instant};

    for cap in [4096, 16384, 65536] {
        let marks: Vec<_> = (0..cap as u32).collect();
        let mut entries = vec![[0, 0]; cap];
        let mut upload = Vec::with_capacity(cap * 2);
        let mut times = Vec::new();
        for _ in 0..8 {
            let started = Instant::now();
            for stamp in 0..4096 {
                append_marks(&mut entries, black_box(&marks), black_box(stamp));
                upload.clear();
                upload.extend_from_slice(&entries);
                black_box(&upload);
                entries.truncate(cap);
            }
            times.push(started.elapsed().as_secs_f64() * 1e6 / 4096.0);
        }
        times.sort_by(f64::total_cmp);
        let median = (times[3] + times[4]) / 2.0;
        println!("{cap} slots: {median:.3} us/marked upload on CPU, {} bytes, one owned table per stamp", upload.len() * 16);
    }
}

/// CPU mirror of `REMAP_HLSL` lookup for validation and testing.
#[allow(dead_code)]
pub(super) fn remap_lookup(entries: &[[u64; 2]], key: u64) -> Option<u64> {
    let mask = entries.len().checked_sub(1)?;
    let slot = (hash_u64(key) as usize) & mask;
    for step in 0..PROBES {
        let e = entries[(slot + step) & mask];
        if e[0] == 0 {
            break;
        }
        if e[0] == key {
            return Some(e[1]);
        }
    }
    None
}

/// Immutable GPU-visible remap table snapshot keyed by `Ledger::version`.
#[allow(dead_code)]
pub(super) struct Snapshot<P, R> {
    pub(super) version: u64,
    pub(super) cap: u32,
    pub(super) gpu_va: u64,
    pub(super) bucket: u64,
    pub(super) piece: P,
    pub(super) refs: Arc<R>,
}

/// Remap table lease bound to a TLAS remap step.
pub(super) enum RemapUse<P, R> {
    Shared(Arc<Snapshot<P, R>>),
    Owned {
        piece: P,
        gpu_va: u64,
        cap: u32,
        refs: Arc<R>,
    },
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct RemapStats {
    pub(super) snapshot_hits: u64,
    pub(super) snapshot_misses: u64,
    pub(super) copied_bytes: u64,
    pub(super) upload_allocs: u64,
}

/// Cached CPU entries plus the latest complete immutable GPU-readable snapshot.
pub(super) struct TableCache<P, R> {
    version: u64,
    cap: u32,
    complete: bool,
    entries: Vec<[u64; 2]>,
    refs: Option<Arc<R>>,
    snapshot: Option<Arc<Snapshot<P, R>>>,
    scratch_live: Vec<(u64, u64)>,
    scratch_named: Vec<usize>,
    scratch_slots: Vec<u32>,
    slot_cooldown: u32,
    pub(super) left_out: usize,
    pub(super) stats: RemapStats,
}

impl<P, R> Default for TableCache<P, R> {
    fn default() -> Self {
        Self {
            version: 0,
            cap: 0,
            complete: false,
            entries: Vec::new(),
            refs: None,
            snapshot: None,
            scratch_live: Vec::new(),
            scratch_named: Vec::new(),
            scratch_slots: Vec::new(),
            slot_cooldown: 0,
            left_out: 0,
            stats: RemapStats::default(),
        }
    }
}

impl<P, R> TableCache<P, R> {
    /// Returns the cached immutable snapshot immediately when `reuse_snapshots` is
    /// enabled, `version` matches, and no unmade BLASes were omitted.
    pub(super) fn try_reuse_snapshot(
        &mut self,
        version: u64,
        reuse_snapshots: bool,
    ) -> Option<RemapUse<P, R>> {
        if reuse_snapshots
            && self.complete
            && let Some(snap) = &self.snapshot
            && snap.version == version
        {
            self.stats.snapshot_hits += 1;
            return Some(RemapUse::Shared(Arc::clone(snap)));
        }
        None
    }

    /// Whether the CPU table needs to be rebuilt from the ledger.
    pub(super) fn needs_cpu_rebuild(&self, version: u64) -> bool {
        !self.complete || self.version != version || self.refs.is_none()
    }

    /// Populates `entries` via caller-provided `fill_live` (which fills
    /// `(console_va, host_va)` pairs into reused scratch without cloning refs)
    /// and returns the slice of inserted indices for selective ref cloning.
    pub(super) fn build_entries_from_live(
        &mut self,
        fill_live: impl FnOnce(&mut Vec<(u64, u64)>) -> usize,
    ) -> &[usize] {
        self.scratch_live.clear();
        let unmade = fill_live(&mut self.scratch_live);
        let cap = table_cap(self.scratch_live.len());
        // Stable key order implies identical probe placement, even when
        // host addresses changed. Never reuse partial or resized layouts.
        let len=self.scratch_live.len();
        let same_layout=self.cap==cap && self.scratch_slots.len()==len
            && self.scratch_named.len()==len
            && self.scratch_slots.iter().zip(&self.scratch_live).all(|(&slot,&(key,host))| {
                let entry=&mut self.entries[slot as usize];
                if entry[0]!=key {return false;}
                entry[1]=host;
                true
            });
        if !same_layout {
            // A failed placement prediction pays for recording slots but
            // gets no reuse. Back off during sustained key churn.
            if !self.scratch_slots.is_empty() {
                self.slot_cooldown=64;
            }
            self.scratch_slots.clear();
            if self.slot_cooldown!=0 {
                self.slot_cooldown-=1;
                build_entries_into(&mut self.entries,cap,&self.scratch_live,&mut self.scratch_named);
            } else if len<=SCRATCH_KEEP_MAX_SLOTS {
                self.scratch_slots.reserve(len);
                build_entries_recorded(&mut self.entries,cap,&self.scratch_live,&mut self.scratch_named,
                    |slot|self.scratch_slots.push(slot as u32));
            } else {
                self.scratch_slots=Vec::new();
                build_entries_into(&mut self.entries,cap,&self.scratch_live,&mut self.scratch_named);
            }
        }
        let live_len = self.scratch_live.len();
        if self.scratch_live.capacity() > SCRATCH_KEEP_MAX_SLOTS
            && live_len.saturating_mul(4) < self.scratch_live.capacity()
        {
            self.scratch_live.shrink_to(live_len.max(MIN_CAP as usize));
        }
        self.cap = cap;
        self.left_out = live_len - self.scratch_named.len() + unmade;
        self.complete = unmade == 0;
        &self.scratch_named
    }

    /// Updates cached `refs`/version when rebuilt and uploads the current table via
    /// the safe slice callback `alloc_and_write(&entries)`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_table(
        &mut self,
        version: u64,
        reuse_snapshots: bool,
        new_refs: Option<Arc<R>>,
        mut alloc_and_write: impl FnMut(&[[u64; 2]]) -> Option<(P, u64, u64)>,
        mut retire_refs: impl FnMut(Arc<R>),
        mut retire_snapshot: impl FnMut(Arc<Snapshot<P, R>>),
    ) -> Option<RemapUse<P, R>> {
        if let Some(refs) = new_refs {
            self.version = version;
            if let Some(old_refs) = self.refs.replace(refs) {
                retire_refs(old_refs);
            }
            if let Some(old_snap) = self.snapshot.take() {
                retire_snapshot(old_snap);
            }
        }
        if !self.complete
            && let Some(old_snap) = self.snapshot.take()
        {
            retire_snapshot(old_snap);
        }

        let cap = self.cap;
        let entries = &self.entries[..cap as usize];
        let (piece, gpu_va, bucket) = alloc_and_write(entries)?;
        let bytes = u64::from(cap) * 16;
        self.stats.snapshot_misses += 1;
        self.stats.copied_bytes += bytes;
        self.stats.upload_allocs += 1;

        let refs = Arc::clone(self.refs.as_ref()?);
        if reuse_snapshots {
            let snap = Arc::new(Snapshot {
                version,
                cap,
                gpu_va,
                bucket,
                piece,
                refs,
            });
            // Incomplete mappings (with unmade BLASes) or oversized snapshots are
            // returned for the current remap without pinning in `TableCache`.
            if self.complete && bucket <= REMAP_SNAPSHOT_MAX_BYTES {
                if let Some(old_snap) = self.snapshot.replace(Arc::clone(&snap)) {
                    retire_snapshot(old_snap);
                }
            } else if let Some(old_snap) = self.snapshot.take() {
                retire_snapshot(old_snap);
            }
            Some(RemapUse::Shared(snap))
        } else {
            if let Some(old_snap) = self.snapshot.take() {
                retire_snapshot(old_snap);
            }
            Some(RemapUse::Owned {
                piece,
                gpu_va,
                cap,
                refs,
            })
        }
    }

    /// Convenience helper combining `try_reuse_snapshot`, `build_entries_from_live`,
    /// and `commit_table` for tests and benchmarks.
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub(super) fn prepare_remap<L>(
        &mut self,
        version: u64,
        reuse_snapshots: bool,
        mut build_live: impl FnMut(&mut Vec<(u64, u64)>) -> (L, usize),
        mut build_refs: impl FnMut(&[usize], &L) -> R,
        alloc_and_write: impl FnMut(&[[u64; 2]]) -> Option<(P, u64, u64)>,
        mut retire_refs: impl FnMut(Arc<R>),
        mut retire_snapshot: impl FnMut(Arc<Snapshot<P, R>>),
    ) -> Option<RemapUse<P, R>> {
        if let Some(hit) = self.try_reuse_snapshot(version, reuse_snapshots) {
            return Some(hit);
        }
        let mut new_refs = None;
        if self.needs_cpu_rebuild(version) {
            let mut aux = None;
            let named = self.build_entries_from_live(|live_buf| {
                let (built_aux, unmade) = build_live(live_buf);
                aux = Some(built_aux);
                unmade
            });
            let built_aux = aux.as_ref()?;
            new_refs = Some(Arc::new(build_refs(named, built_aux)));
        }
        self.commit_table(
            version,
            reuse_snapshots,
            new_refs,
            alloc_and_write,
            &mut retire_refs,
            &mut retire_snapshot,
        )
    }

    #[allow(dead_code)]
    pub(super) fn snapshot_bytes(&self) -> u64 {
        self.snapshot.as_ref().map_or(0, |snap| snap.bucket)
    }

    #[allow(dead_code)]
    pub(super) fn scratch_bytes(&self) -> u64 {
        (self.entries.capacity() * size_of::<[u64; 2]>()) as u64
    }
}

/// Outcome of binding a remap table lease onto a list's `RemapRun`.
pub(super) struct BindOutcome<R> {
    pub(super) refs: Arc<R>,
    pub(super) args_written: bool,
    pub(super) waited_prior: bool,
    pub(super) same_sub_conflict: bool,
    pub(super) prior_in_flight: bool,
}

/// Per-list remap binding state across executions.
pub(super) struct RemapRun<P, R> {
    number: u64,
    piece: Option<P>,
    snapshot: Option<Arc<Snapshot<P, R>>>,
    refs: Option<Arc<R>>,
}

impl<P, R> Default for RemapRun<P, R> {
    fn default() -> Self {
        Self {
            number: 0,
            piece: None,
            snapshot: None,
            refs: None,
        }
    }
}

impl<P, R> RemapRun<P, R> {
    /// Returns the BLAS refs currently protecting the arguments in `args`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn current_refs(&self) -> Option<Arc<R>> {
        if let Some(snap) = &self.snapshot {
            Some(Arc::clone(&snap.refs))
        } else {
            self.refs.as_ref().map(Arc::clone)
        }
    }

    /// Preserves existing BLAS refs on upload allocation failure and records
    /// that submission `number` continues referencing those preserved arguments.
    pub(super) fn preserve_on_oom(&mut self, number: u64) -> Option<Arc<R>> {
        let refs = self.current_refs()?;
        self.number = self.number.max(number);
        Some(refs)
    }

    /// Safely binds `use_table` onto this list's indirect argument storage,
    /// using an explicit `wait_prior` callback when needed (benchmark/test mode).
    /// - Re-executing the same immutable snapshot skips waiting and arg writes.
    /// - Duplicate occurrence of the same list within the *same* submission
    ///   (`self.number == number`) preserves `args` and its earlier BLAS refs,
    ///   retiring the unused lease cleanly and setting `same_sub_conflict`.
    /// - Re-executing with a different table while an earlier submission (`< number`)
    ///   is still in flight (`> finished`) invokes `wait_prior` *before* writing `args`.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub(super) fn bind(
        &mut self,
        use_table: RemapUse<P, R>,
        number: u64,
        finished: u64,
        wait_prior: impl FnMut(u64),
        write_args: impl FnMut(u64, u32),
        retire_piece: impl FnMut(P),
        retire_snapshot: impl FnMut(Arc<Snapshot<P, R>>),
        retire_refs: impl FnMut(Arc<R>),
    ) -> BindOutcome<R> {
        self.bind_impl(
            use_table,
            number,
            finished,
            Some(wait_prior),
            write_args,
            retire_piece,
            retire_snapshot,
            retire_refs,
        )
    }

    /// Production binding entry point: does **not** wait under submission,
    /// `deferred`, `ledger`, and `cell` locks (which would deadlock with the
    /// relay taking `deferred` before updating `FINISHED`). Debug builds assert
    /// against unexpected in-flight prior submission reuse; release builds keep
    /// live arguments and their prior BLAS refs intact, retire the unused new
    /// table, and report `prior_in_flight = true`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn bind_no_wait(
        &mut self,
        use_table: RemapUse<P, R>,
        number: u64,
        finished: u64,
        write_args: impl FnMut(u64, u32),
        retire_piece: impl FnMut(P),
        retire_snapshot: impl FnMut(Arc<Snapshot<P, R>>),
        retire_refs: impl FnMut(Arc<R>),
    ) -> BindOutcome<R> {
        let prev_number = self.number;
        let out = self.bind_no_wait_inner(
            use_table,
            number,
            finished,
            write_args,
            retire_piece,
            retire_snapshot,
            retire_refs,
        );
        debug_assert!(
            !out.prior_in_flight,
            "RemapRun::bind_no_wait reused while prior submission {prev_number} is still in flight (current={number}, finished={finished})"
        );
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_no_wait_inner(
        &mut self,
        use_table: RemapUse<P, R>,
        number: u64,
        finished: u64,
        write_args: impl FnMut(u64, u32),
        retire_piece: impl FnMut(P),
        retire_snapshot: impl FnMut(Arc<Snapshot<P, R>>),
        retire_refs: impl FnMut(Arc<R>),
    ) -> BindOutcome<R> {
        self.bind_impl(
            use_table,
            number,
            finished,
            None::<fn(u64)>,
            write_args,
            retire_piece,
            retire_snapshot,
            retire_refs,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_impl(
        &mut self,
        use_table: RemapUse<P, R>,
        number: u64,
        finished: u64,
        mut wait_prior: Option<impl FnMut(u64)>,
        mut write_args: impl FnMut(u64, u32),
        mut retire_piece: impl FnMut(P),
        mut retire_snapshot: impl FnMut(Arc<Snapshot<P, R>>),
        mut retire_refs: impl FnMut(Arc<R>),
    ) -> BindOutcome<R> {
        let retire_unused = |unused: RemapUse<P, R>,
                             ret_piece: &mut dyn FnMut(P),
                             ret_snap: &mut dyn FnMut(Arc<Snapshot<P, R>>),
                             ret_refs: &mut dyn FnMut(Arc<R>)| match unused {
            RemapUse::Shared(snap) => ret_snap(snap),
            RemapUse::Owned { piece, refs, .. } => {
                ret_piece(piece);
                ret_refs(refs);
            }
        };

        let same_shared = matches!(
            (&use_table, &self.snapshot),
            (RemapUse::Shared(new_snap), Some(old_snap))
                if self.piece.is_none() && Arc::ptr_eq(old_snap, new_snap)
        );
        if same_shared {
            self.number = number;
            let refs = self
                .current_refs()
                .expect("same_shared guarantees snapshot");
            return BindOutcome {
                refs,
                args_written: false,
                waited_prior: false,
                same_sub_conflict: false,
                prior_in_flight: false,
            };
        }

        // Same-submission duplicate list: never wait (self-deadlock) and never
        // overwrite args already scheduled in this submission.
        if self.number != 0
            && self.number == number
            && let Some(refs) = self.current_refs()
        {
            retire_unused(
                use_table,
                &mut retire_piece,
                &mut retire_snapshot,
                &mut retire_refs,
            );
            return BindOutcome {
                refs,
                args_written: false,
                waited_prior: false,
                same_sub_conflict: true,
                prior_in_flight: false,
            };
        }

        let mut waited_prior = false;
        if self.number != 0 && self.number < number && self.number > finished {
            if let Some(ref mut wait) = wait_prior {
                wait(self.number);
                waited_prior = true;
            } else if let Some(refs) = self.current_refs() {
                self.number = self.number.max(number);
                retire_unused(
                    use_table,
                    &mut retire_piece,
                    &mut retire_snapshot,
                    &mut retire_refs,
                );
                return BindOutcome {
                    refs,
                    args_written: false,
                    waited_prior: false,
                    same_sub_conflict: false,
                    prior_in_flight: true,
                };
            }
        }

        match use_table {
            RemapUse::Shared(snap) => {
                write_args(snap.gpu_va, snap.cap - 1);
                self.number = number;
                if let Some(old_piece) = self.piece.take() {
                    retire_piece(old_piece);
                }
                if let Some(old_snap) = self.snapshot.replace(Arc::clone(&snap)) {
                    retire_snapshot(old_snap);
                }
                if let Some(old_refs) = self.refs.take() {
                    retire_refs(old_refs);
                }
                BindOutcome {
                    refs: Arc::clone(&snap.refs),
                    args_written: true,
                    waited_prior,
                    same_sub_conflict: false,
                    prior_in_flight: false,
                }
            }
            RemapUse::Owned {
                piece,
                gpu_va,
                cap,
                refs,
            } => {
                write_args(gpu_va, cap - 1);
                self.number = number;
                if let Some(old_snap) = self.snapshot.take() {
                    retire_snapshot(old_snap);
                }
                if let Some(old_piece) = self.piece.replace(piece) {
                    retire_piece(old_piece);
                }
                if let Some(old_refs) = self.refs.replace(Arc::clone(&refs)) {
                    retire_refs(old_refs);
                }
                BindOutcome {
                    refs,
                    args_written: true,
                    waited_prior,
                    same_sub_conflict: false,
                    prior_in_flight: false,
                }
            }
        }
    }

    #[allow(dead_code)]
    pub(super) fn has_snapshot(&self) -> bool {
        self.snapshot.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};
    use std::ffi::OsStr;
    use std::sync::Mutex;

    const BURY_LAG: u64 = 128;
    const POOL_SPARE_LIMIT: u64 = 16 << 20;

    #[derive(Clone)]
    struct MockPool {
        inner: Arc<Mutex<MockPoolInner>>,
    }

    struct MockPoolInner {
        spare: Vec<(u64, Vec<[u64; 2]>)>,
        spare_bytes: u64,
        live_buffers: usize,
        active_bytes: u64,
        peak_active_bytes: u64,
        upload_allocs: u64,
        retired: VecDeque<(u64, Box<dyn Send>)>,
        next_va: u64,
    }

    struct MockPiece {
        bucket: u64,
        data: Option<Vec<[u64; 2]>>,
        pool: MockPool,
    }

    impl Drop for MockPiece {
        fn drop(&mut self) {
            let Some(data) = self.data.take() else {
                return;
            };
            let mut inner = self.pool.inner.lock().unwrap();
            inner.spare_bytes += self.bucket;
            inner.spare.push((self.bucket, data));
            while inner.spare_bytes > POOL_SPARE_LIMIT {
                let (b, _) = inner.spare.remove(0);
                inner.spare_bytes -= b;
                inner.active_bytes -= b;
                inner.live_buffers -= 1;
            }
        }
    }

    struct MockRefs {
        held_blases: Vec<u64>,
    }

    impl MockPool {
        fn new() -> Self {
            Self {
                inner: Arc::new(Mutex::new(MockPoolInner {
                    spare: Vec::new(),
                    spare_bytes: 0,
                    live_buffers: 0,
                    active_bytes: 0,
                    peak_active_bytes: 0,
                    upload_allocs: 0,
                    retired: VecDeque::new(),
                    next_va: 0x1_0000_0000,
                })),
            }
        }

        fn alloc_and_write(&self, entries: &[[u64; 2]]) -> (MockPiece, u64, u64) {
            let bytes = (entries.len() * 16) as u64;
            let bucket = bytes.max(64 << 10).next_power_of_two();
            let mut inner = self.inner.lock().unwrap();
            let mut data = if let Some(pos) = inner.spare.iter().rposition(|(b, _)| *b == bucket) {
                let (b, buf) = inner.spare.swap_remove(pos);
                inner.spare_bytes -= b;
                buf
            } else {
                inner.live_buffers += 1;
                inner.upload_allocs += 1;
                inner.active_bytes += bucket;
                let active = inner.active_bytes;
                inner.peak_active_bytes = inner.peak_active_bytes.max(active);
                vec![[0u64; 2]; (bucket / 16) as usize]
            };
            data[..entries.len()].copy_from_slice(entries);
            let gpu_va = inner.next_va;
            inner.next_va += bucket;
            (
                MockPiece {
                    bucket,
                    data: Some(data),
                    pool: self.clone(),
                },
                gpu_va,
                bucket,
            )
        }

        fn retire_piece(&self, newest: u64, p: MockPiece) {
            self.inner
                .lock()
                .unwrap()
                .retired
                .push_back((newest, Box::new(p)));
        }

        fn retire_snap(&self, newest: u64, s: Arc<Snapshot<MockPiece, MockRefs>>) {
            self.inner
                .lock()
                .unwrap()
                .retired
                .push_back((newest, Box::new(s)));
        }

        fn retire_refs(&self, newest: u64, r: Arc<MockRefs>) {
            self.inner
                .lock()
                .unwrap()
                .retired
                .push_back((newest, Box::new(r)));
        }

        fn bury(&self, finished: u64) {
            loop {
                let item = {
                    let mut inner = self.inner.lock().unwrap();
                    let ready = inner
                        .retired
                        .front()
                        .is_some_and(|(sub, _)| sub.saturating_add(BURY_LAG) <= finished);
                    if ready {
                        inner.retired.pop_front()
                    } else {
                        None
                    }
                };
                if let Some((_, obj)) = item {
                    drop(obj);
                } else {
                    break;
                }
            }
        }
    }

    fn read_piece(use_table: &RemapUse<MockPiece, MockRefs>, cap: u32) -> Vec<[u64; 2]> {
        match use_table {
            RemapUse::Shared(snap) => snap.piece.data.as_ref().unwrap()[..cap as usize].to_vec(),
            RemapUse::Owned { piece, .. } => piece.data.as_ref().unwrap()[..cap as usize].to_vec(),
        }
    }

    #[test]
    fn enabled_is_opt_in_requiring_one() {
        assert!(!enabled(None));
        assert!(!enabled(Some(OsStr::new("0"))));
        assert!(!enabled(Some(OsStr::new(""))));
        assert!(!enabled(Some(OsStr::new("yes"))));
        assert!(enabled(Some(OsStr::new("1"))));
    }

    #[test]
    fn stable_slots_preserve_exact_rebuild_and_fallback() {
        let mut table=TableCache::<(),()>::default();
        for n in [0,1,1024,1024,1024,1024,8192,0,2048] {
            for mode in 0..5 {
                let live:Vec<_>=(0..n).map(|i| {
                    let k=if mode==3 {((n-i) as u64)*256} else if mode==4&&i%7==0 {0} else {(i as u64+1)*256};
                    (k,(i as u64+1)*4096+mode as u64)
                }).collect();
                let (entries,named)=table_entries(table_cap(live.len()),&live);
                assert_eq!(table.build_entries_from_live(|out|{out.extend_from_slice(&live);0}),named.as_slice());
                assert_eq!(table.entries,entries);
            }
        }
        // Duplicate keys and forced probe overflow must not reuse a partial layout.
        let live=vec![(256,4096);PROBES+4];
        let (entries,named)=table_entries(table_cap(live.len()),&live);
        for _ in 0..2 {
            assert_eq!(table.build_entries_from_live(|out|{out.extend_from_slice(&live);0}),named.as_slice());
            assert_eq!(table.entries,entries);
        }
    }

    #[test]
    fn stable_slots_recover_after_churn_cooldown() {
        let mut table=TableCache::<(),()>::default();
        for i in 0..132 {
            let key=if i==1 {512} else {256};
            let live=[(key,4096+i)];
            let (entries,named)=table_entries(table_cap(1),&live);
            assert_eq!(table.build_entries_from_live(|out|{out.extend_from_slice(&live);0}),named.as_slice());
            assert_eq!(table.entries,entries);
        }
        assert_eq!(table.slot_cooldown,0);
        assert_eq!(table.scratch_slots.len(),1);
    }

    #[test]
    #[ignore="paired stable remap slot benchmark"]
    fn stable_slots_rebuild_bench() {
        use std::{hint::black_box,time::Instant};
        for (scenario,n) in [("stable_1k",1024),("stable_32k",32768),("churn_32k",32768)] {
            let input:Vec<_>=(0..n).map(|i|((i as u64+1)*256,(i as u64+1)*4096)).collect();
            let changed:Vec<_>=input.iter().enumerate().map(|(i,&(k,v))|
                (if scenario=="churn_32k"&&i==0 {k+0x100000000} else {k},v+256)).collect();
            for block in 0..8 {
                for new in if block%2==0 {[false,true,true,false]} else {[true,false,false,true]} {
                    let mut table=TableCache::<(),()>::default();
                    let mut entries=Vec::new();let mut named=Vec::new();let mut live=Vec::new();
                    table.build_entries_from_live(|out|{out.extend_from_slice(&input);0});
                    build_entries_into(&mut entries,table_cap(n),&input,&mut named);
                    let start=Instant::now();
                    for i in 0..128 {
                        let data=black_box(if i%2==0 {&changed} else {&input});
                        if new {black_box(table.build_entries_from_live(|out|{out.extend_from_slice(data);0}));}
                        else {
                            live.clear();live.extend_from_slice(data);
                            build_entries_into(&mut entries,table_cap(n),&live,&mut named);
                            black_box((&entries,&named));
                        }
                    }
                    println!("remap_stable_slots,{scenario},{block},{new},{}",start.elapsed().as_nanos());
                    assert_eq!(table.entries,entries);
                    assert_eq!(table.scratch_named,named);
                }
            }
        }
    }

    #[test]
    fn unchanged_version_reuses_snapshot_across_lists_without_copy_or_alloc() {
        let pool = MockPool::new();
        let mut cache = TableCache::default();
        let mut runs = [RemapRun::default(), RemapRun::default()];
        let live = vec![(0x1000, 0xA000), (0x2000, 0xB000), (0x3000, 0xC000)];

        for (sub, idx) in [(1u64, 0usize), (2, 1), (3, 0), (4, 1)] {
            let run = &mut runs[idx];
            let mut args = (0u64, 0u32);
            let used = cache
                .prepare_remap(
                    1,
                    true,
                    |buf| {
                        buf.extend_from_slice(&live);
                        (live.clone(), 0)
                    },
                    |named, src| MockRefs {
                        held_blases: named.iter().map(|&i| src[i].1).collect(),
                    },
                    |entries| Some(pool.alloc_and_write(entries)),
                    |r| pool.retire_refs(sub, r),
                    |s| pool.retire_snap(sub, s),
                )
                .unwrap();
            let out = run.bind(
                used,
                sub,
                0,
                |_| unreachable!("no wait expected"),
                |va, mask| args = (va, mask),
                |p| pool.retire_piece(sub, p),
                |s| pool.retire_snap(sub, s),
                |r| pool.retire_refs(sub, r),
            );
            assert_eq!(out.refs.held_blases.len(), 3);
            assert!(!out.waited_prior && !out.same_sub_conflict);
            assert_eq!(out.args_written, sub <= 2);
            if out.args_written {
                assert_ne!(args.0, 0);
                assert_eq!(args.1, MIN_CAP - 1);
            }
        }

        assert_eq!(cache.stats.snapshot_misses, 1);
        assert_eq!(cache.stats.snapshot_hits, 3);
        assert_eq!(cache.stats.upload_allocs, 1);
        assert_eq!(cache.stats.copied_bytes, u64::from(MIN_CAP) * 16);
        assert!(runs[0].has_snapshot() && runs[1].has_snapshot());
    }

    #[test]
    fn incomplete_unmade_mapping_is_not_cached_under_unchanged_version() {
        let pool = MockPool::new();
        let mut cache = TableCache::<MockPiece, MockRefs>::default();

        // First call has unmade = 1 (e.g. deferred BLAS copy not yet ready).
        let u1 = cache
            .prepare_remap(
                10,
                true,
                |buf| {
                    buf.push((0x1000, 0xA000));
                    (vec![0xA000], 1)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i]).collect(),
                },
                |entries| Some(pool.alloc_and_write(entries)),
                |r| pool.retire_refs(1, r),
                |s| pool.retire_snap(1, s),
            )
            .unwrap();
        assert_eq!(cache.snapshot_bytes(), 0);
        assert_eq!(cache.stats.snapshot_hits, 0);
        drop(u1);

        // Even with the SAME ledger version (10), next call must rebuild and now sees the made BLAS.
        let u2 = cache
            .prepare_remap(
                10,
                true,
                |buf| {
                    buf.push((0x1000, 0xA000));
                    buf.push((0x2000, 0xB000));
                    (vec![0xA000, 0xB000], 0)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i]).collect(),
                },
                |entries| Some(pool.alloc_and_write(entries)),
                |r| pool.retire_refs(2, r),
                |s| pool.retire_snap(2, s),
            )
            .unwrap();
        assert_ne!(cache.snapshot_bytes(), 0);
        assert_eq!(cache.stats.snapshot_misses, 2);
        let RemapUse::Shared(s2) = u2 else {
            panic!("expected Shared");
        };
        assert_eq!(s2.refs.held_blases, vec![0xA000, 0xB000]);

        // Third call with same complete version hits the snapshot.
        let u3 = cache
            .prepare_remap(
                10,
                true,
                |_| unreachable!("must hit snapshot"),
                |_, ()| MockRefs {
                    held_blases: Vec::new(),
                },
                |_| unreachable!("must hit snapshot"),
                |r| pool.retire_refs(3, r),
                |s| pool.retire_snap(3, s),
            )
            .unwrap();
        assert_eq!(cache.stats.snapshot_hits, 1);
        drop(u3);
    }

    #[test]
    fn in_flight_rewrite_waits_prior_and_same_submission_duplicate_preserves_args() {
        let pool = MockPool::new();
        let mut cache = TableCache::default();
        let mut run = RemapRun::default();
        let mut args = (0u64, 0u32);
        let log = std::cell::RefCell::new(Vec::new());

        // Submission 10 binds v1.
        let u1 = cache
            .prepare_remap(
                1,
                true,
                |b| {
                    b.push((0x1000, 0xA000));
                    (vec![0xA000], 0)
                },
                |_, s| MockRefs {
                    held_blases: s.clone(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(10, r),
                |s| pool.retire_snap(10, s),
            )
            .unwrap();
        let o1 = run.bind(
            u1,
            10,
            5,
            |sub| log.borrow_mut().push(format!("wait:{sub}")),
            |va, mask| {
                log.borrow_mut().push(format!("write:{va:#x}"));
                args = (va, mask);
            },
            |p| pool.retire_piece(10, p),
            |s| pool.retire_snap(10, s),
            |r| pool.retire_refs(10, r),
        );
        assert!(o1.args_written && !o1.waited_prior && !o1.same_sub_conflict);
        let v1_args = args;

        // Same-submission duplicate list (number == 10) with changed version must NOT wait or overwrite `args`.
        let u_dup = cache
            .prepare_remap(
                2,
                true,
                |b| {
                    b.push((0x2000, 0xB000));
                    (vec![0xB000], 0)
                },
                |_, s| MockRefs {
                    held_blases: s.clone(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(10, r),
                |s| pool.retire_snap(10, s),
            )
            .unwrap();
        let o_dup = run.bind(
            u_dup,
            10,
            5,
            |_| panic!("same submission must never wait"),
            |_, _| panic!("same submission duplicate must never overwrite args"),
            |p| pool.retire_piece(10, p),
            |s| pool.retire_snap(10, s),
            |r| pool.retire_refs(10, r),
        );
        assert!(!o_dup.args_written && !o_dup.waited_prior && o_dup.same_sub_conflict);
        assert_eq!(args, v1_args);
        assert_eq!(o_dup.refs.held_blases, vec![0xA000]);

        // Later submission 11 with changed version while 10 is still in flight (finished = 5)
        // MUST wait for submission 10 *before* writing args!
        log.borrow_mut().clear();
        let u2 = cache
            .prepare_remap(
                2,
                true,
                |b| {
                    b.push((0x2000, 0xB000));
                    (vec![0xB000], 0)
                },
                |_, s| MockRefs {
                    held_blases: s.clone(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(11, r),
                |s| pool.retire_snap(11, s),
            )
            .unwrap();
        let o2 = run.bind(
            u2,
            11,
            5,
            |sub| log.borrow_mut().push(format!("wait:{sub}")),
            |va, mask| {
                log.borrow_mut().push(format!("write:{va:#x}"));
                args = (va, mask);
            },
            |p| pool.retire_piece(11, p),
            |s| pool.retire_snap(11, s),
            |r| pool.retire_refs(11, r),
        );
        assert!(o2.args_written && o2.waited_prior && !o2.same_sub_conflict);
        {
            let log = log.borrow();
            assert_eq!(log[0], "wait:10");
            assert!(log[1].starts_with("write:"));
        }
        assert_ne!(args, v1_args);

        // Allocation failure after successful bind retains current `args` and `current_refs()`.
        let saved_args = args;
        let fail = cache.prepare_remap(
            3,
            true,
            |b| {
                b.push((0x3000, 0xC000));
                (vec![0xC000], 0)
            },
            |_, s| MockRefs {
                held_blases: s.clone(),
            },
            |_| None,
            |r| pool.retire_refs(12, r),
            |s| pool.retire_snap(12, s),
        );
        assert!(fail.is_none());
        assert_eq!(args, saved_args);
        assert_eq!(run.current_refs().unwrap().held_blases, vec![0xB000]);
    }

    #[test]
    fn differential_randomized_and_sustained_streaming_reclaim_cleanly() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_u64 = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let mut ledger: BTreeMap<u64, u64> = BTreeMap::new();
        let mut version = 1u64;
        let mut cache_on = TableCache::default();
        let mut cache_off = TableCache::default();
        let pool_on = MockPool::new();
        let pool_off = MockPool::new();
        let mut runs_on = [RemapRun::default(), RemapRun::default()];
        let mut runs_off = [RemapRun::default(), RemapRun::default()];

        // Exceeds BURY_LAG = 128 to exercise steady-state streaming reclamation.
        for step in 1u64..=320 {
            let phase_change = step % 3 == 1;
            if phase_change {
                version += 1;
                if step < 150 {
                    for _ in 0..80 {
                        let c_va = ((next_u64() % 20_000) + 1) * 256;
                        let h_va = 0x1_0000_0000 + c_va;
                        ledger.insert(c_va, h_va);
                    }
                } else {
                    let keys: Vec<u64> = ledger.keys().copied().take(90).collect();
                    for k in keys {
                        ledger.remove(&k);
                    }
                }
            }
            let live: Vec<(u64, u64)> = ledger.iter().map(|(&k, &v)| (k, v)).collect();
            let list_idx = (step as usize) & 1;

            let use_on = cache_on
                .prepare_remap(
                    version,
                    true,
                    |buf| {
                        buf.extend_from_slice(&live);
                        (live.clone(), 0)
                    },
                    |named, src| MockRefs {
                        held_blases: named.iter().map(|&i| src[i].1).collect(),
                    },
                    |e| Some(pool_on.alloc_and_write(e)),
                    |r| pool_on.retire_refs(step, r),
                    |s| pool_on.retire_snap(step, s),
                )
                .unwrap();
            let use_off = cache_off
                .prepare_remap(
                    version,
                    false,
                    |buf| {
                        buf.extend_from_slice(&live);
                        (live.clone(), 0)
                    },
                    |named, src| MockRefs {
                        held_blases: named.iter().map(|&i| src[i].1).collect(),
                    },
                    |e| Some(pool_off.alloc_and_write(e)),
                    |r| pool_off.retire_refs(step, r),
                    |s| pool_off.retire_snap(step, s),
                )
                .unwrap();

            let cap = table_cap(live.len());
            let entries_on = read_piece(&use_on, cap);
            let entries_off = read_piece(&use_off, cap);
            assert_eq!(entries_on, entries_off, "step {step} bit-exact parity");
            for &(k, v) in live.iter().take(64) {
                assert_eq!(remap_lookup(&entries_on, k), Some(v));
            }

            let finished = step.saturating_sub(2);
            let _ = runs_on[list_idx].bind(
                use_on,
                step,
                finished,
                |_| {},
                |_, _| {},
                |p| pool_on.retire_piece(step, p),
                |s| pool_on.retire_snap(step, s),
                |r| pool_on.retire_refs(step, r),
            );
            let _ = runs_off[list_idx].bind(
                use_off,
                step,
                finished,
                |_| {},
                |_, _| {},
                |p| pool_off.retire_piece(step, p),
                |s| pool_off.retire_snap(step, s),
                |r| pool_off.retire_refs(step, r),
            );
            pool_on.bury(finished);
            pool_off.bury(finished);
        }

        drop(cache_on);
        drop(runs_on);
        pool_on.bury(10_000);
        let inner = pool_on.inner.lock().unwrap();
        assert!(inner.retired.is_empty());
        assert!(inner.spare_bytes <= POOL_SPARE_LIMIT);
        assert!(inner.upload_allocs < 320, "pool should reuse freed buffers");
    }

    #[test]
    fn oversized_snapshot_is_not_pinned_in_cache() {
        let pool = MockPool::new();
        let mut cache = TableCache::default();
        let large_live: Vec<(u64, u64)> = (1..=600_000u64).map(|i| (i * 256, i * 512)).collect();
        let cap = table_cap(large_live.len());
        assert!(u64::from(cap) * 16 > REMAP_SNAPSHOT_MAX_BYTES);

        let used = cache
            .prepare_remap(
                1,
                true,
                |buf| {
                    buf.extend_from_slice(&large_live);
                    (large_live.clone(), 0)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i].1).collect(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(1, r),
                |s| pool.retire_snap(1, s),
            )
            .unwrap();
        assert_eq!(cache.snapshot_bytes(), 0);
        drop(used);
    }

    #[test]
    fn marked_tables_own_distinct_uploads_and_keep_unpadded_masks_on_oom() {
        let pool = MockPool::new();
        let mut runs = [RemapRun::default(), RemapRun::default()];
        let mut addresses = [0; 2];
        for i in 0..2 {
            let host = 0xA000 + i as u64;
            let mut entries = vec![[0, 0]; 4];
            entries[0] = [0x1000, host];
            append_marks(&mut entries, &[7, u32::MAX, u32::MAX, u32::MAX], 100 + i as u32);
            let (piece, gpu_va, _) = pool.alloc_and_write(&entries);
            let table = RemapUse::Owned {
                piece,
                gpu_va,
                cap: 4,
                refs: Arc::new(MockRefs { held_blases: vec![host] }),
            };
            let written = runs[i].bind_no_wait(
                table, 10, 9,
                |va, mask| { addresses[i] = va; assert_eq!(mask, 3); },
                |p| pool.retire_piece(10, p),
                |s| pool.retire_snap(10, s),
                |r| pool.retire_refs(10, r),
            );
            assert!(written.args_written);
            assert_eq!(runs[i].preserve_on_oom(11).unwrap().held_blases, [host]);
        }
        assert_ne!(addresses[0], addresses[1]);
    }

    #[test]
    fn bind_no_wait_inner_preserves_in_flight_args_refs_and_retires_unused_table() {
        let pool = MockPool::new();
        let mut cache = TableCache::default();
        let mut run = RemapRun::default();

        let use1 = cache
            .prepare_remap(
                1,
                true,
                |b| {
                    b.extend_from_slice(&[(0x1000, 0xA000)]);
                    (vec![(0x1000, 0xA000)], 0)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i].1).collect(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(1, r),
                |s| pool.retire_snap(1, s),
            )
            .unwrap();
        let mut arg_va = 0u64;
        let mut arg_mask = 0u32;
        let out1 = run.bind_no_wait(
            use1,
            10,
            9,
            |va, mask| {
                arg_va = va;
                arg_mask = mask;
            },
            |p| pool.retire_piece(10, p),
            |s| pool.retire_snap(10, s),
            |r| pool.retire_refs(10, r),
        );
        assert!(out1.args_written);
        assert!(!out1.prior_in_flight);
        let first_va = arg_va;
        let first_mask = arg_mask;

        // Shared new snapshot while submission 10 is still in flight (finished = 9 < 10 < 11).
        let use2_shared = cache
            .prepare_remap(
                2,
                true,
                |b| {
                    b.extend_from_slice(&[(0x1000, 0xA000), (0x2000, 0xB000)]);
                    (vec![(0x1000, 0xA000), (0x2000, 0xB000)], 0)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i].1).collect(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(2, r),
                |s| pool.retire_snap(2, s),
            )
            .unwrap();
        let out2 = run.bind_no_wait_inner(
            use2_shared,
            11,
            9,
            |va, mask| {
                arg_va = va;
                arg_mask = mask;
            },
            |p| pool.retire_piece(11, p),
            |s| pool.retire_snap(11, s),
            |r| pool.retire_refs(11, r),
        );
        assert!(out2.prior_in_flight);
        assert!(!out2.args_written);
        assert!(!out2.same_sub_conflict);
        assert!(!out2.waited_prior);
        assert_eq!((arg_va, arg_mask), (first_va, first_mask));
        assert_eq!(out2.refs.held_blases, vec![0xA000]);

        // Owned new table while submission 10 is still in flight must also be cleanly retired.
        let use3_owned = cache
            .prepare_remap(
                3,
                false,
                |b| {
                    b.extend_from_slice(&[(0x3000, 0xC000)]);
                    (vec![(0x3000, 0xC000)], 0)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i].1).collect(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(3, r),
                |s| pool.retire_snap(3, s),
            )
            .unwrap();
        let out3 = run.bind_no_wait_inner(
            use3_owned,
            12,
            9,
            |va, mask| {
                arg_va = va;
                arg_mask = mask;
            },
            |p| pool.retire_piece(12, p),
            |s| pool.retire_snap(12, s),
            |r| pool.retire_refs(12, r),
        );
        assert!(out3.prior_in_flight);
        assert!(!out3.args_written);
        assert_eq!((arg_va, arg_mask), (first_va, first_mask));
        assert_eq!(out3.refs.held_blases, vec![0xA000]);

        drop(cache);
        drop(run);
        drop(out1);
        drop(out2);
        drop(out3);
        pool.bury(10_000);
        let inner = pool.inner.lock().unwrap();
        assert!(inner.retired.is_empty());
        assert_eq!(
            inner.spare.len(),
            inner.live_buffers,
            "every allocated buffer must return to the pool with no leaks"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "still in flight")]
    fn bind_no_wait_panics_in_debug_on_in_flight_prior_reuse() {
        let pool = MockPool::new();
        let mut cache = TableCache::default();
        let mut run = RemapRun::default();

        let use1 = cache
            .prepare_remap(
                1,
                true,
                |b| {
                    b.extend_from_slice(&[(0x1000, 0xA000)]);
                    (vec![(0x1000, 0xA000)], 0)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i].1).collect(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(1, r),
                |s| pool.retire_snap(1, s),
            )
            .unwrap();
        let _ = run.bind_no_wait(use1, 10, 9, |_, _| {}, |_| {}, |_| {}, |_| {});
        let use2 = cache
            .prepare_remap(
                2,
                true,
                |b| {
                    b.extend_from_slice(&[(0x2000, 0xB000)]);
                    (vec![(0x2000, 0xB000)], 0)
                },
                |named, src| MockRefs {
                    held_blases: named.iter().map(|&i| src[i].1).collect(),
                },
                |e| Some(pool.alloc_and_write(e)),
                |r| pool.retire_refs(2, r),
                |s| pool.retire_snap(2, s),
            )
            .unwrap();
        let _ = run.bind_no_wait(use2, 11, 9, |_, _| {}, |_| {}, |_| {}, |_| {});
    }

    #[test]
    fn repeated_in_flight_reuse_tracks_lifetime_until_completion() {
        let pool = MockPool::new();
        let mut cache = TableCache::default();
        let make = |cache: &mut TableCache<MockPiece, MockRefs>,
                    ver: u64,
                    reuse: bool,
                    entries: &[(u64, u64)],
                    sub: u64| {
            cache
                .prepare_remap(
                    ver,
                    reuse,
                    |b| {
                        b.extend_from_slice(entries);
                        (entries.to_vec(), 0)
                    },
                    |named, src| MockRefs {
                        held_blases: named.iter().map(|&i| src[i].1).collect(),
                    },
                    |e| Some(pool.alloc_and_write(e)),
                    |r| pool.retire_refs(sub, r),
                    |s| pool.retire_snap(sub, s),
                )
                .unwrap()
        };

        let mut next_ver = 1u64;
        for init_shared in [true, false] {
            for cand_shared in [true, false] {
                let mut run = RemapRun::default();
                let mut arg_va = 0u64;
                let mut arg_mask = 0u32;

                // Submission 10 binds the original table (finished = 9).
                let v10 = next_ver;
                next_ver += 1;
                let use10 = make(&mut cache, v10, init_shared, &[(0x1000, 0xA000)], 10);
                let out10 = run.bind_no_wait(
                    use10,
                    10,
                    9,
                    |va, mask| {
                        arg_va = va;
                        arg_mask = mask;
                    },
                    |p| pool.retire_piece(10, p),
                    |s| pool.retire_snap(10, s),
                    |r| pool.retire_refs(10, r),
                );
                assert!(out10.args_written && !out10.prior_in_flight);
                let first_va = arg_va;
                let first_mask = arg_mask;

                // Submission 11 (finished = 9) sees prior in-flight reuse:
                // must preserve sub 10 args/refs and extend tracked lifetime to 11.
                let v11 = next_ver;
                next_ver += 1;
                let use11 = make(
                    &mut cache,
                    v11,
                    cand_shared,
                    &[(0x1000, 0xA000), (0x2000, 0xB000)],
                    11,
                );
                let out11 = run.bind_no_wait_inner(
                    use11,
                    11,
                    9,
                    |va, mask| {
                        arg_va = va;
                        arg_mask = mask;
                    },
                    |p| pool.retire_piece(11, p),
                    |s| pool.retire_snap(11, s),
                    |r| pool.retire_refs(11, r),
                );
                assert!(out11.prior_in_flight && !out11.args_written && !out11.same_sub_conflict);
                assert_eq!((arg_va, arg_mask), (first_va, first_mask));
                assert_eq!(out11.refs.held_blases, vec![0xA000]);

                // Submission 12 with finished = 10 (10 done, 11 still in flight reading preserved args):
                // must STILL reject overwriting args.
                let v12 = next_ver;
                next_ver += 1;
                let use12 = make(&mut cache, v12, cand_shared, &[(0x3000, 0xC000)], 12);
                let out12 = run.bind_no_wait_inner(
                    use12,
                    12,
                    10,
                    |va, mask| {
                        arg_va = va;
                        arg_mask = mask;
                    },
                    |p| pool.retire_piece(12, p),
                    |s| pool.retire_snap(12, s),
                    |r| pool.retire_refs(12, r),
                );
                assert!(out12.prior_in_flight && !out12.args_written && !out12.same_sub_conflict);
                assert_eq!((arg_va, arg_mask), (first_va, first_mask));
                assert_eq!(out12.refs.held_blases, vec![0xA000]);

                // Once submission 12 completes (finished = 12), sub 13 rebinds cleanly.
                let v13 = next_ver;
                next_ver += 1;
                let use13 = make(&mut cache, v13, cand_shared, &[(0x5000, 0xE000)], 13);
                let out13 = run.bind_no_wait(
                    use13,
                    13,
                    12,
                    |va, mask| {
                        arg_va = va;
                        arg_mask = mask;
                    },
                    |p| pool.retire_piece(13, p),
                    |s| pool.retire_snap(13, s),
                    |r| pool.retire_refs(13, r),
                );
                assert!(out13.args_written && !out13.prior_in_flight);
                assert_ne!(arg_va, first_va);
                assert_eq!(out13.refs.held_blases, vec![0xE000]);

                drop(run);
                drop(out10);
                drop(out11);
                drop(out12);
                drop(out13);
            }
        }

        drop(cache);
        pool.bury(10_000);
        let inner = pool.inner.lock().unwrap();
        assert!(inner.retired.is_empty());
        assert_eq!(inner.spare.len(), inner.live_buffers);
    }

    #[test]
    fn preserve_on_oom_tracks_lifetime_across_submissions() {
        let pool = MockPool::new();
        let mut cache = TableCache::default();
        let mut run = RemapRun::default();

        // Fresh cell: preserve_on_oom returns None without setting self.number.
        assert!(run.preserve_on_oom(5).is_none());

        let make = |cache: &mut TableCache<MockPiece, MockRefs>,
                    ver: u64,
                    reuse: bool,
                    entries: &[(u64, u64)],
                    sub: u64| {
            cache
                .prepare_remap(
                    ver,
                    reuse,
                    |b| {
                        b.extend_from_slice(entries);
                        (entries.to_vec(), 0)
                    },
                    |named, src| MockRefs {
                        held_blases: named.iter().map(|&i| src[i].1).collect(),
                    },
                    |e| Some(pool.alloc_and_write(e)),
                    |r| pool.retire_refs(sub, r),
                    |s| pool.retire_snap(sub, s),
                )
                .unwrap()
        };

        // Test both Owned and Shared bound state across OOM.
        for reuse in [false, true] {
            let mut arg_va = 0u64;
            let mut arg_mask = 0u32;
            let u20 = make(&mut cache, if reuse { 10 } else { 1 }, reuse, &[(0x1000, 0xA000)], 20);
            let out20 = run.bind_no_wait(
                u20,
                20,
                19,
                |va, mask| {
                    arg_va = va;
                    arg_mask = mask;
                },
                |p| pool.retire_piece(20, p),
                |s| pool.retire_snap(20, s),
                |r| pool.retire_refs(20, r),
            );
            assert!(out20.args_written);
            let first_va = arg_va;

            // Submission 21 hits OOM: preserves refs and extends lifetime to 21.
            let oom_refs = run.preserve_on_oom(21).expect("bound cell must preserve refs");
            assert_eq!(oom_refs.held_blases, vec![0xA000]);

            // Submission 22 with finished = 20 (sub 20 done, sub 21 still in flight):
            // must reject overwriting args.
            let u22 = make(&mut cache, if reuse { 11 } else { 2 }, reuse, &[(0x2000, 0xB000)], 22);
            let out22 = run.bind_no_wait_inner(
                u22,
                22,
                20,
                |va, mask| {
                    arg_va = va;
                    arg_mask = mask;
                },
                |p| pool.retire_piece(22, p),
                |s| pool.retire_snap(22, s),
                |r| pool.retire_refs(22, r),
            );
            assert!(out22.prior_in_flight && !out22.args_written);
            assert_eq!(arg_va, first_va);

            // Once submission 22 completes (finished = 22), sub 23 rebinds normally.
            let u23 = make(&mut cache, if reuse { 12 } else { 3 }, reuse, &[(0x3000, 0xC000)], 23);
            let out23 = run.bind_no_wait(
                u23,
                23,
                22,
                |va, mask| {
                    arg_va = va;
                    arg_mask = mask;
                },
                |p| pool.retire_piece(23, p),
                |s| pool.retire_snap(23, s),
                |r| pool.retire_refs(23, r),
            );
            assert!(out23.args_written && !out23.prior_in_flight);
            assert_ne!(arg_va, first_va);
            drop(oom_refs);
            drop(out20);
            drop(out22);
            drop(out23);
            // Drain finished=23 cleanly before next iteration.
            run = RemapRun::default();
            let _ = arg_mask;
        }

        drop(cache);
        drop(run);
        pool.bury(10_000);
        let inner = pool.inner.lock().unwrap();
        assert!(inner.retired.is_empty());
        assert_eq!(inner.spare.len(), inner.live_buffers);
    }
}
