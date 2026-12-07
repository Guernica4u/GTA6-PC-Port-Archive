//! The title's buffer copies, done on the card at their place in the list.
//!
//! A buffer copy was done in title memory when its list was submitted, before
//! any draw of the submission ran, and the host copies refreshed after it.
//! That is another order than the list's: draws ahead of the copy read what
//! it put; of two copies to the same bytes with a draw behind each, both
//! draws read the second; a source that a dispatch of the same submission
//! writes first was read as it was before it; and a destination the
//! submissions in the air still read changed under them (where its host copy
//! has one side only, `crate::shadow::card_all`).
//!
//! Now the list copies, in the destination's host copy: out of the source's
//! host copy where shaders write that one, else out of upload memory of the
//! list that takes the source's bytes when the list is submitted (a source
//! shaders never wrote is the title's CPU's, or a copy's put there earlier in
//! the submission). What is written there is a shader's write from then on:
//! the bytes are declared, and what the card made of them is put into title
//! memory before the title is told of the submission.
//!
//! Title memory takes the copy at submission as well, as it did: fills of
//! upload memory, textures and host copies that lie over the same bytes read
//! it there. The reference of the destination's host copy takes the same
//! bytes ([`Shadow::placed_copy`]), so what the landing finds is what the card
//! made of them afterwards (a counter copied to zero and counted up; a source
//! that a shader wrote in between), and nothing is sent up over it. Where
//! flights in the air may write the source or the destination this is left to
//! the landing: what they wrote is not in title memory yet, and what they
//! will put there must not stand over this copy's bytes. If a step of the
//! submission reads the destination on the CPU, it waits for them instead
//! ([`Placed::waits`]).
//!
//! Copies to memory that has no host copy yet are done as before: nothing on
//! the card has read or written it. So are those of more than 8 MiB out of
//! memory shaders do not write (streaming).

use super::*;
use crate::shadow::Shadow;

/// The most bytes copied out of memory shaders do not write.
const MOST: usize = 8 << 20;

// Only adjacent CPU-source, card-only copies. The same submission snapshot
// must cover exactly the same bytes and neither destination may touch it.
fn shared_snapshot_span(src: usize, len: usize, dst: usize, previous: (usize, usize, usize)) -> bool {
    let (old_src, old_len, old_dst) = previous;
    if src != old_src || len != old_len || !(65536..=MOST).contains(&len) {
        return false;
    }
    let (Some(end), Some(dst_end), Some(old_end)) =
        (src.checked_add(len), dst.checked_add(len), old_dst.checked_add(len))
    else { return false };
    (end <= dst || dst_end <= src) && (end <= old_dst || old_end <= src)
        && (dst_end <= old_dst || old_end <= dst)
}

/// Since the last frame-rate line: copies at their place, their bytes, those
/// out of a host copy, and texture copies out of one.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What the CPU does at submission for a copy at its place in a list.
pub(super) struct Placed {
    pub(super) dst: usize,
    pub(super) src: usize,
    pub(super) len: usize,
    /// The destination's host copy.
    pub(super) shadow: std::sync::Arc<Shadow>,
    /// Upload memory the list copies from, to be given the source's bytes.
    from: Option<usize>,
    card_only: bool,
    // Existing ordered step owns the source view for an adjacent copy.
    shared_source: Option<(ID3D12Resource, u64)>,
    reused_source: bool,
}

impl Placed {
    pub(super) fn card_only(&self) -> bool {
        self.card_only
    }

    /// Whether flights that write `written` are waited for.
    pub(super) fn waits(&self, written: &[(usize, usize)]) -> Waits {
        let source = touches(written, self.src, self.src + self.len);
        if source && self.from.is_some() {
            return Waits::Yes;
        }
        if self.card_only {
            return Waits::No;
        }
        match source || touches(written, self.dst, self.dst + self.len) {
            true => Waits::ForReaders,
            false => Waits::No,
        }
    }

    /// At submission, in the order of the steps: the list's upload memory
    /// takes the source's bytes and, if `free` (no flight in the air may write
    /// source or destination), title memory at the destination does. Gives
    /// the bytes if it took them.
    pub(super) fn prepare(&self, free: bool) -> Option<Vec<u8>> {
        if self.reused_source {
            // The adjacent earlier step fills the same retained upload range.
            // No CPU landing is allowed on this path.
            debug_assert!(self.card_only && self.from.is_some() && self.shared_source.is_some());
            return None;
        }
        if !free && self.from.is_none() {
            return None;
        }
        let mut bytes = vec![0u8; self.len];
        // (What is not there reads as zeros, as any copy's source.)
        copy_mapped(bytes.as_mut_ptr(), self.src as *const u8, self.len, false);
        if let Some(to) = self.from {
            // SAFETY: the list's own upload memory of that many bytes.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, self.len) };
        }
        if !free || self.card_only {
            return None;
        }
        copy_mapped(self.dst as *mut u8, bytes.as_ptr(), self.len, true);
        crate::watch::wrote(self.dst, self.len);
        // Title memory that is not all there was left alone.
        let mut there = vec![0u8; self.len];
        (read_into(self.dst as *const u8, &mut there) && there == bytes).then_some(bytes)
    }
}

/// Whether a copy waits for flights before its submission is prepared: not;
/// yes, as it takes a source on the CPU that they may write; or only if
/// another step of the submission reads its destination on the CPU.
pub(super) enum Waits {
    No,
    ForReaders,
    Yes,
}

/// Whether a step of `runs` reads on the CPU what one of their copies at its
/// place, ahead of it, waits for its readers ([`Waits::ForReaders`]) with.
pub(super) fn read_by(runs: &[&HostList], written: &[(usize, usize)]) -> bool {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let waits = |p: &Placed| matches!(p.waits(written), Waits::ForReaders);
    runs.iter().any(|list| {
        list.deferred().copies.iter().any(|step| {
            // What reads, by kind ([`READERS`]).
            let (read, kind) = match step {
                Step::Placed(p) => {
                    let read = p.from.is_some() && touches(&ranges, p.src, p.src + p.len);
                    if waits(p) {
                        join_ranges(&mut ranges, [(p.dst, p.dst + p.len)]);
                    }
                    (read, 0)
                }
                _ if ranges.is_empty() => (false, 0),
                &Step::Copy(_, src, len) => (touches(&ranges, src, src + len), 1),
                &Step::Fill(_, src, len) => (touches(&ranges, src, src + len), 2),
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    (touches(&ranges, at, at + len), 3)
                }
                Step::Host(_, (from, to)) => (touches(&ranges, *from, *to), 4),
                _ => (false, 0),
            };
            #[cfg(feature = "diagnostics")]
            if read {
                READERS[kind].fetch_add(1, Ordering::Relaxed);
            }
            let _ = kind;
            read
        })
    })
}

/// Diagnostics: the steps found reading what a copy at its place writes
/// ([`read_by`]) since the last frame line: another such copy, a buffer copy,
/// a fill, a texture, a step of ours.
#[cfg(feature = "diagnostics")]
pub(super) static READERS: [std::sync::atomic::AtomicU64; 5] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Everything recorded so far is done, and seen, before what follows.
///
/// # Safety
/// An open list.
pub(super) unsafe fn wait_for_all(host: &Host, list: &ID3D12GraphicsCommandList) {
    static ENHANCED: OnceLock<bool> = OnceLock::new();
    let enhanced = *ENHANCED.get_or_init(|| {
        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        // SAFETY: a feature structure of its size.
        let known = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut o).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        };
        known.is_ok() && o.EnhancedBarriersSupported.as_bool()
    });
    // SAFETY: the caller's.
    unsafe {
        if enhanced && let Ok(list) = list.cast::<ID3D12GraphicsCommandList7>() {
            let all = [D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            }];
            list.Barrier(&[D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 {
                    pGlobalBarriers: all.as_ptr(),
                },
            }]);
            return;
        }
        let alias = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    pResourceAfter: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        list.ResourceBarrier(&[alias, uav]);
    }
}

/// The host copy of `[src, src + len)` if shaders write it: what it holds at
/// a place in a list is not what title memory holds at submission.
fn shaders_own(src: usize, len: usize) -> Option<std::sync::Arc<Shadow>> {
    if crate::um::placeable(src as u64, len as u64)
        && let Some(placed) = crate::shadow::find(src as u64, len as u64).filter(|s| s.in_place())
    {
        return Some(placed);
    }
    crate::shadow::peek(src as u64, len as u64).filter(|s| s.in_place())
}

impl HostList {
    /// Copies `len` bytes of title memory at `src` to `dst`, at this place of
    /// the list (see the file). `false` if it is to be done at submission.
    pub(crate) fn place_copy(&self, dst: usize, src: usize, len: usize) -> bool {
        let Some(host) = host() else {
            return false;
        };
        let placed = crate::um::placeable(dst as u64, len as u64)
            .then(|| crate::shadow::find(dst as u64, len as u64).filter(|s| s.in_place()))
            .flatten();
        let Some(to) = placed.or_else(|| crate::shadow::peek(dst as u64, len as u64)) else {
            return false;
        };
        let own = shaders_own(src, len);
        self.place_copy_resolved(host, dst, src, len, to, own, true)
    }

    // The title-address resolver above is unchanged. The test drives this
    // recording and submission path with real D3D12 placed buffers.
    fn place_copy_resolved(&self, host: &Host, dst: usize, src: usize, len: usize,
        to: std::sync::Arc<Shadow>, own: Option<std::sync::Arc<Shadow>>, allow_share: bool,
    ) -> bool {
        let card_only = to.in_place();
        let share = allow_share && card_only && own.is_none() && (65536..=MOST).contains(&len);
        let reused = if share {
            let deferred = self.deferred();
            match deferred.copies.last() {
                Some(Step::Placed(previous))
                    if previous.card_only
                        && shared_snapshot_span(src, len, dst, (previous.src, previous.len, previous.dst)) =>
                {
                    previous.shared_source.as_ref().zip(previous.from)
                        .map(|((buffer, offset), data)| (buffer.clone(), *offset, data as *mut u8))
                }
                _ => None,
            }
        } else {
            None
        };
        let reused_source = reused.is_some();
        let scratch = match &own {
            Some(_) => None,
            None if len <= MOST => match reused.or_else(|| self.scratch_at(len as u64)) {
                Some(scratch) => Some(scratch),
                None => return false,
            },
            None => return false,
        };
        let shared_source = if share {
            scratch.as_ref().map(|(buffer, offset, _)| (buffer.clone(), *offset))
        } else {
            None
        };
        let at = to.offset(dst as u64);
        // What the title's CPU wrote around and under it so far goes first.
        if !card_only {
            to.refresh(self, dst as u64, len as u64);
        }
        // SAFETY (both): an open list; live buffers (the list holds the
        // copies and its scratch memory), ranges inside them.
        unsafe { wait_for_all(host, &self.list) };
        match (&own, &scratch) {
            (Some(from), _) => {
                if !from.in_place() {
                    from.refresh(self, src as u64, len as u64);
                }
                let offset = from.offset(src as u64);
                if from.buffer.as_raw() == to.buffer.as_raw() {
                    let Some(between) = self.between(host, len as u64) else {
                        return false;
                    };
                    unsafe {
                        self.list
                            .CopyBufferRegion(&between, 0, &from.buffer, offset, len as u64);
                        self.list.ResourceBarrier(&[transition(
                            &between,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        )]);
                        wait_for_all(host, &self.list);
                        self.list
                            .CopyBufferRegion(&to.buffer, at, &between, 0, len as u64);
                    }
                } else {
                    unsafe {
                        self.list
                            .CopyBufferRegion(&to.buffer, at, &from.buffer, offset, len as u64)
                    };
                }
                STATS[2].fetch_add(1, Ordering::Relaxed);
            }
            (None, Some((from, offset, _))) => unsafe {
                self.list
                    .CopyBufferRegion(&to.buffer, at, from, *offset, len as u64);
            },
            (None, None) => return false,
        }
        unsafe { wait_for_all(host, &self.list) };
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(len as u64, Ordering::Relaxed);
        to.gpu_writes(self, dst as u64, len as u64);
        let mut deferred = self.deferred();
        deferred.copies.push(Step::Placed(Placed {
            dst,
            src,
            len,
            shadow: to,
            from: scratch.map(|s| s.2 as usize),
            card_only,
            shared_source,
            reused_source,
        }));
        if !card_only {
            deferred.title_written();
        }
        self.changed_something();
        true
    }

    /// For a copy of `[src, src + len)` into a texture: a buffer (readable by
    /// copies) that holds what shaders wrote there, at this place of the list.
    /// `None` where shaders do not write it.
    pub(crate) fn place_source(&self, src: usize, len: usize) -> Option<ID3D12Resource> {
        let host = host()?;
        let from = shaders_own(src, len)?;
        let between = self.between(host, len as u64)?;
        if !from.in_place() {
            from.refresh(self, src as u64, len as u64);
        }
        STATS[3].fetch_add(1, Ordering::Relaxed);
        // SAFETY: an open list; live buffers, ranges inside them.
        unsafe {
            wait_for_all(host, &self.list);
            self.list.CopyBufferRegion(
                &between,
                0,
                &from.buffer,
                from.offset(src as u64),
                len as u64,
            );
            self.list.ResourceBarrier(&[transition(
                &between,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            wait_for_all(host, &self.list);
        }
        Some(between)
    }

    /// A buffer on the card for this recording alone.
    fn between(&self, host: &Host, len: u64) -> Option<ID3D12Resource> {
        let buffer = host.uav_buffer(len.next_multiple_of(1 << 16))?;
        name(&buffer, || "bytes between copies".into());
        self.keep(&buffer);
        Some(buffer)
    }
}

#[cfg(test)]
mod tests {
    /// What copies with two sides cost to make: buffers of 64 KiB on the card
    /// and in the PC's memory.
    #[test]
    #[ignore]
    fn small_buffers_cost() {
        let Some(host) = super::host() else {
            return;
        };
        const N: usize = 1000;
        let used = || host.video_memory().map_or(0, |m| m[1] >> 20);
        let before = used();
        let t = crate::clock::Instant::now();
        let card: Vec<_> = (0..N).map(|_| host.uav_buffer(1 << 16)).collect();
        let card_us = t.elapsed().as_micros() as f64 / N as f64;
        let after = used();
        let t = crate::clock::Instant::now();
        let pc: Vec<_> = (0..N).map(|_| host.shared_buffer(1 << 16)).collect();
        let pc_us = t.elapsed().as_micros() as f64 / N as f64;
        println!(
            "{N} buffers of 64 KiB: on the card {card_us:.0} us each, {} MB of its memory; in the PC's memory {pc_us:.0} us each",
            after.saturating_sub(before)
        );
        drop((card, pc));
    }
}

#[cfg(test)]
mod shared_snapshot_tests {
    #[test]
    fn adjacent_placed_snapshot_requires_exact_disjoint_ranges() {
        use super::shared_snapshot_span as ok;
        let n = 1 << 16;
        let source = 0x10000;
        let previous = (source, n, 0x30000);
        assert!(ok(source, n, 0x40000, previous));
        assert!(ok(source, n, 0x20000, previous));
        assert!(!ok(source + 4, n, 0x40000, previous));
        assert!(!ok(source, n - 4, 0x40000, previous));
        assert!(!ok(source, n, source, previous));
        assert!(!ok(source, n, 0x30004, previous));
        assert!(!ok(source, n, 0x40000, (source, n, source + 4)));
        assert!(!ok(source, n, usize::MAX - 4, previous));
        assert!(!ok(usize::MAX - 4, n, 0x40000, (usize::MAX - 4, n, 0x30000)));
    }
}

#[cfg(test)]
#[test]
fn adjacent_placed_snapshot_submission() {
    use windows_sys::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RESERVE, MEM_RELEASE, PAGE_READWRITE};
    const N: usize = 128 << 10;
    let host = host().expect("D3D12 host");
    // Reserve guest labels for two real placed GPU destinations and a sparse CPU source.
    let mem = unsafe { VirtualAlloc(std::ptr::null(), N * 4, MEM_RESERVE, PAGE_READWRITE) }.cast::<u8>();
    assert!(!mem.is_null());
    let src = mem as usize;
    let a = src + N;
    let b = src + 2*N;
    let mutation = src + 3*N;
    for at in [src, mutation] {
        assert_eq!(unsafe { VirtualAlloc(at as *const _, N/2, MEM_COMMIT, PAGE_READWRITE) } as usize, at);
    }

    let target = |at: usize| {
        let mut heap: Option<ID3D12Heap> = None;
        unsafe { host.device.CreateHeap(&D3D12_HEAP_DESC {
            SizeInBytes: N as u64,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        }, &mut heap) }.expect("placed heap");
        let heap = heap.expect("heap");
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: N as u64,
            Height: 1, DepthOrArraySize: 1, MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        unsafe { host.device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer) }.unwrap();
        let buffer = buffer.unwrap();
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        Shadow::test_placed_copy_target(crate::inplace::Placed { buffer, heap, gpu, bias: 0 }, at as u64, N as u64)
    };
    let queue: ID3D12CommandQueue = unsafe { host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
    }) }.unwrap();
    let fence: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    let event = unsafe { CreateEventW(None, false, false, None) }.unwrap();
    let mut tick = 0u64;
    let pattern = |seed: u8, at: usize| {
        for i in 0..N/2 {
            unsafe { (at as *mut u8).add(i).write(seed.wrapping_add((i ^ (i>>7)) as u8)) };
        }
    };
    let expected = |seed: u8| {
        let mut bytes = vec![0; N];
        for (i, v) in bytes[..N/2].iter_mut().enumerate() { *v = seed.wrapping_add((i ^ (i>>7)) as u8); }
        bytes
    };

    // Both arms, with exact fallback for an intervening title copy or
    // a destination that aliases the preceding one. Re-submit each list.
    for allow in [false, true] {
        for scenario in 0..3 {
            let list = host.new_list().expect("list");
            let x = target(a);
            let y = if scenario == 2 { x.clone() } else { target(b) };
            let second = if scenario == 2 { a } else { b };
            let wx = std::sync::Arc::downgrade(&x);
            let wy = std::sync::Arc::downgrade(&y);
            assert!(list.place_copy_resolved(host, a, src, N, x.clone(), None, allow));
            if scenario == 1 {
                list.defer_copy(src as *mut u8, mutation as *const u8, N/2);
            }
            assert!(list.place_copy_resolved(host, second, src, N, y.clone(), None, allow));
            {
                let d = list.deferred();
                let copies: Vec<_> = d.copies.iter().filter_map(|s| match s { Step::Placed(p) => Some(p), _ => None }).collect();
                assert_eq!(copies.len(), 2);
                assert_eq!(copies[1].reused_source, allow && scenario == 0);
                assert_eq!(copies[0].from == copies[1].from, allow && scenario == 0);
            }
            let rb = host.read_back_buffer((2*N) as u64).expect("readback");
            // Separate submission for readback: buffer state decay at the
            // ExecuteCommandLists boundary, not a test-only barrier in the
            // production recording.
            let readback = host.new_list().expect("readback recording");
            unsafe {
                readback.list.CopyBufferRegion(&rb, 0, &x.buffer, 0, N as u64);
                readback.list.CopyBufferRegion(&rb, N as u64, &y.buffer, 0, N as u64);
                readback.list.Close().unwrap();
                list.list.Close().unwrap();
            }
            drop(x); drop(y);
            assert!(wx.upgrade().is_some() && wy.upgrade().is_some());
            for seed in [11u8, 79] {
                pattern(seed, src);
                pattern(seed.wrapping_add(29), mutation);
                let mut batch = Batch::default();
                let _ = list.run_deferred(&mut batch, &[]);
                batch.fill();
                assert!(batch.placed.is_empty());
                tick += 1;
                unsafe {
                    let cmd: ID3D12CommandList = list.list.cast().unwrap();
                    queue.ExecuteCommandLists(&[Some(cmd)]);
                    let cmd: ID3D12CommandList = readback.list.cast().unwrap();
                    queue.ExecuteCommandLists(&[Some(cmd)]);
                    queue.Signal(&fence, tick).unwrap();
                    fence.SetEventOnCompletion(tick, event).unwrap();
                    assert_eq!(WaitForSingleObject(event, INFINITE).0, 0);
                    let mut data = std::ptr::null_mut();
                    rb.Map(0, None, Some(&mut data)).unwrap();
                    let actual = std::slice::from_raw_parts(data.cast::<u8>(), 2*N);
                    assert_eq!(&actual[..N], expected(seed).as_slice());
                    let second_seed = if scenario == 1 { seed.wrapping_add(29) } else { seed };
                    assert_eq!(&actual[N..], expected(second_seed).as_slice());
                    rb.Unmap(0, None);
                }
                println!("DR14_PLACED_SNAPSHOT allow={allow} scenario={scenario} seed={seed} exact_bytes={} reused={}", 2*N, allow && scenario == 0);
            }
            drop(list);
            assert!(wx.upgrade().is_none() && wy.upgrade().is_none());
        }
    }
    unsafe {
        windows::Win32::Foundation::CloseHandle(event).unwrap();
        assert_ne!(VirtualFree(mem.cast(), 0, MEM_RELEASE), 0);
    }
}
