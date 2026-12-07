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
fn all_barrier_interface(host: &Host, list: &ID3D12GraphicsCommandList) -> Option<ID3D12GraphicsCommandList7> {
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
    enhanced.then(|| list.cast::<ID3D12GraphicsCommandList7>().ok()).flatten()
}

pub(super) unsafe fn wait_for_all(host: &Host, list: &ID3D12GraphicsCommandList) {
    let interface = all_barrier_interface(host,list);
    // SAFETY: the caller's.
    unsafe { wait_for_all_with(list,interface.as_ref()); }
}

unsafe fn wait_for_all_with(list: &ID3D12GraphicsCommandList, enhanced: Option<&ID3D12GraphicsCommandList7>) {
    // SAFETY: the caller's; the interface belongs to this same list.
    unsafe {
        if let Some(list) = enhanced {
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
    // Shader-equivalent fill of an already owned range. The CPU never
    // writes the destination early; descriptor heaps live through retirement.
    pub(crate) fn native_fill_in_place(&self,dst:u64,len:u64,value:u32,before:impl FnOnce())->bool{
        if len < 64 << 10 || len > 8 << 20 || (dst | len) & 3 != 0
            || dst.checked_add(len).is_none() || !crate::um::placeable(dst,len) { return false; }
        let Some(to)=crate::shadow::peek(dst,len).filter(|s|s.in_place()) else { return false; };
        let Some(at)=to.native_buffer_offset(dst,len,true) else {return false;};
        let Some(host)=host() else { return false; };
        let Some(descriptors)=native_fill_reserve(&to.buffer,at,len,Some(&to)) else {return false;};
        // All fallible preparation finished before command-list effects.
        before();
        record_native_fill_owned(host,self,&to.buffer,descriptors,value,false,Some((&to,dst)));
        to.gpu_writes(self,dst,len);
        self.changed_something();
        true
    }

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
        let card_only = to.in_place();
        let own = shaders_own(src, len);
        let scratch = match &own {
            Some(_) => None,
            None if len <= MOST => match self.scratch_at(len as u64) {
                Some(scratch) => Some(scratch),
                None => return false,
            },
            None => return false,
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

// Bound the number of cached slots, including replaced slots still in flight.
static FILL_CACHED: AtomicU32 = AtomicU32::new(0);
const MAX_FILL_CACHED: u32 = 64;

pub(super) struct FillSlot {
    heap: &'static crate::descriptor::host::HostHeap,
    index: u32,
    _resource: ID3D12Resource,
    cached: bool,
}

#[derive(Default)]
pub(crate) struct FillCache {
    entry: Mutex<Option<(u64, u64, std::sync::Arc<FillSlot>)>>,
}

pub(super) enum FillLease {
    Owned(FillSlot),
    Shared(std::sync::Arc<FillSlot>),
}
impl std::ops::Deref for FillLease {
    type Target = FillSlot;
    fn deref(&self) -> &FillSlot {
        match self {
            Self::Owned(slot) => slot,
            Self::Shared(slot) => slot.as_ref(),
        }
    }
}
impl Drop for FillSlot {
    fn drop(&mut self) {
        self.heap.make_null(self.index);
        self.heap.release(self.index,1);
        if self.cached { FILL_CACHED.fetch_sub(1, Ordering::Relaxed); }
    }
}

struct FillPrepared {
    slot: FillLease,
    cached_gpu: bool,
    cpu: D3D12_CPU_DESCRIPTOR_HANDLE,
    cached_cpu:bool,
    at: u64,
    len: u64,
}

fn native_fill_descriptors(_host: &Host, dst: &ID3D12Resource, at: u64, len: u64)
    -> Option<FillPrepared> {
    let desc=unsafe{dst.GetDesc()};
    if desc.Dimension!=D3D12_RESOURCE_DIMENSION_BUFFER
        || !desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) {return None;}
    native_fill_descriptors_owned(dst,at,len,desc.Width)
}

fn native_fill_descriptors_owned(dst:&ID3D12Resource,at:u64,len:u64,width:u64)->Option<FillPrepared>{
    if len==0 || at.checked_add(len)? > width {return None;}
    native_fill_reserve(dst,at,len,None)
}

// Caller has proved the complete immutable buffer extent.
fn native_fill_reserve(dst:&ID3D12Resource,at:u64,len:u64,placed:Option<&std::sync::Arc<Shadow>>)->Option<FillPrepared>{
    if len==0 || (at|len)&3!=0 {return None;}
    u32::try_from(len/4).ok()?;
    let heap=crate::records::canon().host;
    let (cpu,cached_cpu)=heap.fill_staging(placed.is_some())?;
    if cached_cpu && let Some(owner) = placed {
        let cache = owner.native_fill_cache.get_or_init(FillCache::default);
        let mut entry = cache.entry.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((offset, size, slot)) = entry.as_ref() {
            if *offset == at && *size == len {
                return Some(FillPrepared {slot:FillLease::Shared(slot.clone()),cached_gpu:true,cpu,cached_cpu,at,len});
            }
        }
        // Never mutate a descriptor still owned by an earlier recording.
        // On replacement the old slot remains leased until its last owner.
        drop(entry.take());
        if FILL_CACHED.fetch_update(Ordering::Relaxed,Ordering::Relaxed,
            |n| (n < MAX_FILL_CACHED).then_some(n+1)).is_ok()
        {
            let Some(index) = heap.dynamic_fill() else {
                FILL_CACHED.fetch_sub(1,Ordering::Relaxed);
                return None;
            };
            let slot = std::sync::Arc::new(FillSlot {heap,index,_resource:dst.clone(),cached:true});
            // Only the dedicated per-thread CPU slot is used here.
            // Publish the immutable GPU descriptor before sharing its lease.
            heap.fill_slot(index,dst,at,len,cpu,Some(owner));
            *entry = Some((at,len,slot.clone()));
            return Some(FillPrepared {slot:FillLease::Shared(slot),cached_gpu:true,cpu,cached_cpu,at,len});
        }
    }
    let index=heap.dynamic_fill()?;
    Some(FillPrepared {slot:FillLease::Owned(FillSlot {heap,index,_resource:dst.clone(),cached:false}),cached_gpu:false,cpu,cached_cpu,at,len})
}

#[cfg(test)]
fn record_native_fill(host: &Host, list: &HostList, dst: &ID3D12Resource,
    prepared: FillPrepared, value: u32, bind_heap:bool) {
    record_native_fill_owned(host,list,dst,prepared,value,bind_heap,None);
}

fn record_native_fill_owned(host: &Host, list: &HostList, dst: &ID3D12Resource,
    prepared: FillPrepared, value: u32, bind_heap:bool,
    placed: Option<(&std::sync::Arc<crate::shadow::Shadow>,u64)>) {
    let FillPrepared {slot,cached_gpu,cpu,cached_cpu,at,len}=prepared;
    let heap=slot.heap;
    let index=slot.index;
    // The slot itself owns the resource until recording retirement.
    // Retain the slot before recording. CPU staging is written immediately
    // before Clear, so intervening refreshes cannot alter the descriptor.
    {
        let mut deferred = list.deferred();
        if let Some((shadow,address)) = placed {
            // Complete placed extent already proved by the caller.
            deferred.refresh(shadow,address as usize,len as usize);
        }
        deferred.native_fill_slots.push(slot);
    }
    let interface = all_barrier_interface(host,&list.list);
    unsafe {
        wait_for_all_with(&list.list,interface.as_ref());
        if bind_heap { list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]); }
        let owner = if cached_cpu {placed.map(|(owner,_)|owner)} else {None};
        if cached_gpu {
            // The GPU slot is immutable; only ensure this thread's CPU view.
            heap.fill_cpu_view(dst,at,len,cpu,owner);
        } else {
            heap.fill_slot(index,dst,at,len,cpu,owner);
        }
        list.list.ClearUnorderedAccessViewUint(heap.gpu_handle(index),cpu,dst,&[value;4],&[]);
        wait_for_all_with(&list.list,interface.as_ref());
    }
}

#[cfg(test)]
#[test]
fn dr32_native_fill_recording_exact() {
    let _turn=crate::indirect::tests::warp_turn();
    let host=host().expect("WARP host");
    for len in [65536u64,262144,1048576] {
        let (dst,b)=host.shared_buffer(len+256).unwrap();
        let words=(len/4) as usize;
        for value in [0u32,0x7fc00001] {
            unsafe { std::slice::from_raw_parts_mut(b.cast::<u32>(),words+64).fill(0x5a5a5a5a); }
            let list=host.new_list().unwrap();
            assert!(native_fill_descriptors(host,&dst,1,len).is_none());
            assert!(native_fill_descriptors(host,&dst,260,len).is_none());
            let descriptors=native_fill_descriptors(host,&dst,128,len).expect("exact UAV range");
            record_native_fill(host,&list,&dst,descriptors,value,true);
            list.close();host.execute(&[&list]);
            unsafe {
                let out=std::slice::from_raw_parts(b.cast::<u32>(),words+64);
                assert!(out[32..32+words].iter().all(|&v|v==value));
                assert!(out[..32].iter().chain(&out[32+words..]).all(|&v|v==0x5a5a5a5a));
                assert!(host.device.GetDeviceRemovedReason().is_ok());
            }
            println!("DR32_FILL_RECORD_EXACT bytes={len} value={value}");
        }
    }
}


#[cfg(test)]
#[test]
fn dr33_native_fill_lease_exact() {
    let _turn=crate::indirect::tests::warp_turn();
    let host=host().expect("WARP host");
    let len=65536u64;
    let (dst,b)=host.shared_buffer(2*len+256).unwrap();
    let words=(len/4) as usize;
    unsafe {std::slice::from_raw_parts_mut(b.cast::<u32>(),2*words+64).fill(0x5a5a5a5a);}
    let list=host.new_list().unwrap();
    let first=native_fill_descriptors(host,&dst,64,len).unwrap();
    let slot_a=first.slot.index;
    unsafe {list.list.SetDescriptorHeaps(&[Some(first.slot.heap.heap.clone())]);}
    record_native_fill(host,&list,&dst,first,0x11223344,false);
    let second=native_fill_descriptors(host,&dst,len+128,len).unwrap();
    let slot_b=second.slot.index;
    assert_ne!(slot_a,slot_b);
    record_native_fill(host,&list,&dst,second,0x7fc00001,false);
    assert_eq!(list.deferred().native_fill_slots.len(),2);
    list.close();
    host.execute(&[&list]);
    unsafe {
        let out=std::slice::from_raw_parts(b.cast::<u32>(),2*words+64);
        assert!(out[..16].iter().all(|&v|v==0x5a5a5a5a));
        assert!(out[16..16+words].iter().all(|&v|v==0x11223344));
        assert!(out[16+words..32+words].iter().all(|&v|v==0x5a5a5a5a));
        assert!(out[32+words..32+2*words].iter().all(|&v|v==0x7fc00001));
        assert!(out[32+2*words..].iter().all(|&v|v==0x5a5a5a5a));
        assert!(host.device.GetDeviceRemovedReason().is_ok());
    }
    list.reset();
    assert!(list.deferred().native_fill_slots.is_empty());
    println!("DR33_FILL_LEASE_EXACT two_slots distinct staging reuse retirement");
}

#[cfg(test)]
#[test]
fn dr33_native_fill_lease_exact_shared_placed() {
    let _turn=crate::indirect::tests::warp_turn();
    let host=host().expect("WARP host");
    let len=65536u64;
    let dst=crate::shadow::dr36_placed_fixture(2*len+256);
    let heap=crate::records::canon().host;
    let words=(2*len/4+64) as usize;
    unsafe {std::slice::from_raw_parts_mut(dst.data.cast::<u32>(),words).fill(0x5a5a5a5a);}
    let mut lists=Vec::new();
    let mut indices=Vec::new();
    let mut weak=Vec::new();
    for (offset,value) in [(64,1),(64,2),(len+128,3)] {
        let list=host.new_list().unwrap();
        unsafe {list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);}
        assert!(list.native_fill_in_place(dst.address+offset,len,value,||{}));
        {
            let deferred=list.deferred();
            let FillLease::Shared(slot)=&deferred.native_fill_slots[0] else {panic!("expected shared immutable slot")};
            indices.push(slot.index);
            weak.push(std::sync::Arc::downgrade(slot));
        }
        list.close();
        lists.push(list);
    }
    assert_eq!(indices[0],indices[1]);
    assert_ne!(indices[1],indices[2]);
    assert!(weak[0].upgrade().is_some());
    for list in &lists {host.execute(&[list]);}
    unsafe {
        let out=std::slice::from_raw_parts(dst.data.cast::<u32>(),words);
        let n=(len/4) as usize;
        assert!(out[..16].iter().all(|&v|v==0x5a5a5a5a));
        assert!(out[16..16+n].iter().all(|&v|v==2));
        assert!(out[16+n..32+n].iter().all(|&v|v==0x5a5a5a5a));
        assert!(out[32+n..32+2*n].iter().all(|&v|v==3));
        assert!(out[32+2*n..].iter().all(|&v|v==0x5a5a5a5a));
        assert!(host.device.GetDeviceRemovedReason().is_ok());
    }
    for list in &lists {list.reset();}
    assert!(weak[0].upgrade().is_none());
    assert!(weak[2].upgrade().is_some());
    drop(dst);
    assert!(weak[2].upgrade().is_none());
    println!("DR58_FILL_SHARED exact reused/replaced/retired");
}

#[cfg(test)]
#[test]
fn dr35_native_fill_preserves_bound_compute() {
    use windows::Win32::Graphics::Direct3D::{ID3DBlob,Fxc::D3DCompile};
    use windows::core::s;
    let _turn=crate::indirect::tests::warp_turn();
    let host=host().expect("WARP host");
    let (dst,data)=host.shared_buffer(131072).unwrap();
    let source=r#"
#define RS "UAV(u0), RootConstants(num32BitConstants=1,b0)"
RWByteAddressBuffer dst:register(u0);
cbuffer Params:register(b0){uint value;}
[RootSignature(RS)]
[numthreads(64,1,1)]
void main(uint3 id:SV_DispatchThreadID){dst.Store(id.x*4,value);}
"#;
    let (root,pso)=unsafe {
        let mut code:Option<ID3DBlob>=None;
        D3DCompile(source.as_ptr().cast(),source.len(),s!("dr35-fill"),None,None,s!("main"),s!("cs_5_1"),0,0,&mut code,None).unwrap();
        let code=code.unwrap();
        let bytes=std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(),code.GetBufferSize());
        let root:ID3D12RootSignature=host.device.CreateRootSignature(0,bytes).unwrap();
        let pso:ID3D12PipelineState=host.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC{
            pRootSignature:std::mem::transmute_copy(&root),
            CS:D3D12_SHADER_BYTECODE{pShaderBytecode:bytes.as_ptr().cast(),BytecodeLength:bytes.len()},..Default::default()
        }).unwrap();
        (root,pso)
    };
    let list=host.new_list().unwrap();
    let fill=native_fill_descriptors(host,&dst,0,65536).unwrap();
    unsafe {
        std::slice::from_raw_parts_mut(data.cast::<u32>(),32768).fill(0);
        list.list.SetDescriptorHeaps(&[Some(fill.slot.heap.heap.clone())]);
        list.list.SetComputeRootSignature(&root);
        list.list.SetPipelineState(&pso);
        list.list.SetComputeRootUnorderedAccessView(0,dst.GetGPUVirtualAddress()+65536);
        list.list.SetComputeRoot32BitConstant(1,0x87654321,0);
    }
    record_native_fill(host,&list,&dst,fill,0x12345678,false);
    // No heap/root/PSO/argument rebinding after the native operation.
    unsafe {list.list.Dispatch(256,1,1);}
    list.close();
    host.execute(&[&list]);
    unsafe {
        let out=std::slice::from_raw_parts(data.cast::<u32>(),32768);
        assert!(out[..16384].iter().all(|&x|x==0x12345678));
        assert!(out[16384..].iter().all(|&x|x==0x87654321));
        assert!(host.device.GetDeviceRemovedReason().is_ok());
    }
    println!("DR35_FILL_BOUND_COMPUTE_EXACT");
}

#[cfg(test)]
#[test]
fn dr32_native_fill_recording_timing() {
    use windows::Win32::Graphics::Direct3D::{ID3DBlob,Fxc::D3DCompile};
    use windows::core::s;
    let _turn=crate::indirect::tests::warp_turn();
    let host=host().expect("WARP host");
    let source=r#"
#define RS "UAV(u0), RootConstants(num32BitConstants=1,b0)"
RWByteAddressBuffer dst : register(u0);
cbuffer Params : register(b0) { uint value; }
[RootSignature(RS)]
[numthreads(64,1,1)]
void main(uint3 id : SV_DispatchThreadID) { dst.Store(id.x*4, value); }
"#;
    let (root,pso)=unsafe {
        let mut code:Option<ID3DBlob>=None;
        D3DCompile(source.as_ptr().cast(),source.len(),s!("dr32-fill"),None,None,s!("main"),s!("cs_5_1"),0,0,&mut code,None).unwrap();
        let code=code.unwrap();
        let bytes=std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(),code.GetBufferSize());
        let root:ID3D12RootSignature=host.device.CreateRootSignature(0,bytes).unwrap();
        let pso:ID3D12PipelineState=host.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature:std::mem::transmute_copy(&root),
            CS:D3D12_SHADER_BYTECODE{pShaderBytecode:bytes.as_ptr().cast(),BytecodeLength:bytes.len()},..Default::default()
        }).unwrap();
        (root,pso)
    };
    for len in [65536u64,65792,262144,262400,1048576,4194304,8388608] {
        let words=(len/4) as usize;
        let (dst,b)=host.shared_buffer(len+256).unwrap();
        
        for value in [0u32,0x7fc00001] {
            let run=|native:bool| {
                unsafe {std::slice::from_raw_parts_mut(b.cast::<u32>(),words+64).fill(0x5a5a5a5a);}
                let begin=std::time::Instant::now();
                let list=host.new_list().expect("recording");
                if native {
                    let descriptors=native_fill_descriptors(host,&dst,128,len).expect("UAV range");
                    record_native_fill(host,&list,&dst,descriptors,value,true);
                } else {
                    list.keep(&root);list.keep(&pso);list.keep(&dst);
                    
                    unsafe {
                        wait_for_all(host,&list.list);
                        list.list.SetComputeRootSignature(&root);
                        list.list.SetPipelineState(&pso);
                        list.list.SetComputeRootUnorderedAccessView(0,dst.GetGPUVirtualAddress()+128);
                        list.list.SetComputeRoot32BitConstant(1,value,0);
                        list.list.Dispatch((len/256) as u32,1,1);
                        wait_for_all(host,&list.list);
                    }
                }
                list.close();
                let record_ns=begin.elapsed().as_nanos();
                host.execute(&[&list]);
                let total_ns=begin.elapsed().as_nanos();
                unsafe {
                    let out=std::slice::from_raw_parts(b.cast::<u32>(),words+64);
                    assert!(out[32..32+words].iter().all(|&v|v==value));
                    assert!(out[..32].iter().chain(&out[32+words..]).all(|&v|v==0x5a5a5a5a));
                    assert!(host.device.GetDeviceRemovedReason().is_ok());
                }
                (record_ns,total_ns)
            };
            for _ in 0..3 {run(false);run(true);}
            for pair in 0..16 {
                let (base,candidate)=if pair%2==0{(run(false),run(true))}
                    else{let c=run(true);(run(false),c)};
                println!("DR32_TRANSFER_PAIR mode=fill bytes={len} value={value} pair={pair} baseline_record_ns={} candidate_record_ns={} baseline_total_ns={} candidate_total_ns={}",base.0,candidate.0,base.1,candidate.1);
            }
        }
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
