//! Immutable meshlet uploads share bounded small and medium blocks. Slots are never recycled
//! within a live block: recorded lists and retained inputs may keep the
//! buffer independently of the cache. Dropping the last block owner uses
//! the original retirement path; no GPU address can alias a newer slot.
use super::*;

const BLOCK: u64 = 64 << 10;
const MEDIUM_BLOCK: u64 = 512 << 10;
const MEDIUM_MAX: u64 = 128 << 10;
static MADE: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

pub(super) struct Stats {
    pub made: u64,
    pub live: u64,
    pub bytes: u64,
}

pub(super) fn stats() -> Stats {
    Stats { made: MADE.load(Ordering::Relaxed), live: LIVE.load(Ordering::Relaxed), bytes: BYTES.load(Ordering::Relaxed) }
}

pub(super) struct MeshletBlock {
    id: u64,
    buffer: std::mem::ManuallyDrop<ID3D12Resource>,
    pub gpu_va: u64,
    pub charge: u64,
    #[cfg(test)]
    reference_retirement: bool,
}

// SAFETY: D3D12 resources are free-threaded; mapped writes are serialized
// by the owning cursor and never overlap any previously published slot.
unsafe impl Send for MeshletBlock {}
unsafe impl Sync for MeshletBlock {}

impl Drop for MeshletBlock {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
        BYTES.fetch_sub(self.charge, Ordering::Relaxed);
        #[cfg(test)]
        if self.reference_retirement {
            retire_resource((&*self.buffer).clone());
            // SAFETY: reproduce the old clone-then-drop ownership.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.buffer); }
            return;
        }
        // SAFETY: the last Arc owner is dropping, and ManuallyDrop does
        // not release the transferred handle again after this destructor.
        retire_resource(unsafe { std::mem::ManuallyDrop::take(&mut self.buffer) });
    }
}

struct Writer {
    block: Arc<MeshletBlock>,
    ptr: usize,
    capacity: u64,
    used: u64,
}

impl Writer {
    fn new(device: &ID3D12Device, capacity: u64) -> windows::core::Result<Self> {
        let buffer = create_cpu_buffer(device, D3D12_HEAP_TYPE_UPLOAD, capacity, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let mut ptr = std::ptr::null_mut();
        let gpu_va = unsafe {
            // No CPU reads from this immutable upload block.
            let read = D3D12_RANGE { Begin: 0, End: 0 };
            buffer.Map(0, Some(&read), Some(&mut ptr))?;
            buffer.GetGPUVirtualAddress()
        };
        if ptr.is_null() {
            unsafe { buffer.Unmap(0, None); }
            return Err(windows::core::Error::empty());
        }
        let charge = capacity.next_multiple_of(BLOCK);
        let id=MADE.fetch_add(1, Ordering::Relaxed)+1;
        assert!(id<=u64::MAX>>1,"meshlet block identity exhausted");
        LIVE.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(charge, Ordering::Relaxed);
        Ok(Self { block: Arc::new(MeshletBlock { id, buffer: std::mem::ManuallyDrop::new(buffer), gpu_va, charge, #[cfg(test)] reference_retirement:false }), ptr: ptr as usize, capacity, used: 0 })
    }

    fn append(&mut self, bytes: &[u8], width: u64) -> Option<(Arc<MeshletBlock>, u64)> {
        let end = self.used.checked_add(width)?;
        if end > self.capacity || bytes.len() as u64 > width { return None; }
        let off = self.used;
        // SAFETY: range is mapped, in bounds, and has never been published
        // or written before. Later calls write disjoint, aligned slots.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (self.ptr as *mut u8).add(off as usize), bytes.len()); }
        self.used = end;
        Some((self.block.clone(), self.block.gpu_va + off))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: exactly one Map, no later writes through this cursor.
        // Include all published slots (including any alignment gaps).
        let written = D3D12_RANGE { Begin: 0, End: self.used as usize };
        unsafe { self.block.buffer.Unmap(0, Some(&written)); }
    }
}

#[derive(Default)]
pub(super) struct MeshletUploads {
    current: Mutex<Option<Writer>>,
    medium: Mutex<Option<Writer>>,
    seen_medium: std::sync::atomic::AtomicBool,
    skip_zero: bool,
}

impl MeshletUploads {
    pub(super) fn new(device: &ID3D12Device) -> Self {
        Self { skip_zero: device.cast::<ID3D12Device8>().is_ok(), ..Self::default() }
    }
}

// Each upload owns exactly one resource lifetime token. Packed slots
// borrow the block's COM handle through their own Arc; dedicated slots
// own the handle directly until it moves into the retirement queue.
pub(super) struct MeshletUpload {
    buffer: Option<ID3D12Resource>,
    gpu_va: u64,
    block: Option<Arc<MeshletBlock>>,
}

impl MeshletUpload {
    #[inline(always)]
    pub(super) fn buffer(&self) -> &ID3D12Resource {
        if let Some(buffer)=&self.buffer {buffer}
        else {&self.block.as_ref().expect("packed owner").buffer}
    }

    #[inline(always)]
    pub(super) fn gpu_va(&self) -> u64 { self.gpu_va }

    fn packed(block:Arc<MeshletBlock>,gpu_va:u64)->Self {
        Self {buffer:None,gpu_va,block:Some(block)}
    }

    #[inline(always)]
    pub(super) fn cache_charge(&self, len: usize)->(Option<u64>,u64) {
        if let Some(block)=&self.block { (Some(block.id),block.charge) }
        else { (None,dedicated_charge(len)) }
    }

    #[cfg(test)]
    pub(super) fn allocation(&self, len: usize)->(u64,u64) {
        (self.block.as_ref().map_or(self.gpu_va,|b|b.gpu_va),self.cache_charge(len).1)
    }
}

impl Drop for MeshletUpload {
    fn drop(&mut self) {
        if let Some(buffer)=self.buffer.take() { retire_resource(buffer); }
    }
}

// Retain the previous size-specific predicate as a regression oracle.
#[cfg(test)]
fn skip_zero_admitted(supported: bool, below_pressure: bool, width: u64, len: usize) -> bool {
    supported && below_pressure && width >= BLOCK && width == len as u64
}

// Only an entirely overwritten visible resource can omit initialization.
// Preserve the zeroed allocation for padding, pressure and old devices.
#[inline(always)]
fn cold_skip_zero_admitted(supported:bool,below_pressure:bool,width:u64,len:usize)->bool {
    supported && below_pressure && width>=256 && width==len as u64
}

#[cfg(test)]
fn small_skip_zero_admitted(supported:bool,below_pressure:bool,width:u64,len:usize)->bool {
    width<BLOCK && cold_skip_zero_admitted(supported,below_pressure,width,len)
}

#[cfg(all(test, feature="diagnostics"))]
fn try_unzeroed_small(device:&ID3D12Device,width:u64)->Option<ID3D12Resource> {
    let mut res:Option<ID3D12Resource>=None;
    let created=unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type:D3D12_HEAP_TYPE_UPLOAD,..Default::default() },
            D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
            &buffer_desc(width,D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_GENERIC_READ,None,&mut res,
        )
    };
    match (created,res) {
        (Ok(()),Some(buffer))=>Some(buffer),
        _=>None,
    }
}

// A successful Map must still provide a writable CPU address.
#[inline(always)]
fn checked_upload_mapping(ptr: *mut u8, unmap_empty: impl FnOnce()) -> windows::core::Result<std::ptr::NonNull<u8>> {
    match std::ptr::NonNull::new(ptr) {
        Some(ptr) => Ok(ptr),
        None => {
            unmap_empty();
            Err(windows::core::Error::empty())
        }
    }
}

// Use a single committed-resource call site for small and medium cold
// uploads. Only a rejected initialization flag needs the original retry.
#[inline]
fn dedicated(device:&ID3D12Device,bytes:&[u8],width:u64,skip_zero:bool)->windows::core::Result<MeshletUpload> {
    let mut res:Option<ID3D12Resource>=None;
    let flags=if skip_zero {D3D12_HEAP_FLAG_CREATE_NOT_ZEROED} else {D3D12_HEAP_FLAG_NONE};
    let created=unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type:D3D12_HEAP_TYPE_UPLOAD,..Default::default() },
            flags,&buffer_desc(width,D3D12_RESOURCE_FLAG_NONE),
            D3D12_RESOURCE_STATE_GENERIC_READ,None,&mut res,
        )
    };
    let buffer=match (created,res) {
        (Ok(()),Some(buffer))=>buffer,
        (Err(err),_) if !skip_zero=>return Err(err),
        (Ok(()),None) if !skip_zero=>return Err(windows::core::Error::empty()),
        _=>retry_initialized(device,width)?,
    };
    let gpu_va=unsafe {
        let mut ptr=std::ptr::null_mut();
        let read=D3D12_RANGE { Begin:0,End:0 };
        let written=D3D12_RANGE { Begin:0,End:bytes.len() };
        buffer.Map(0,Some(&read),Some(&mut ptr))?;
        let ptr = checked_upload_mapping(ptr.cast::<u8>(), || {
            let empty = D3D12_RANGE { Begin: 0, End: 0 };
            buffer.Unmap(0, Some(&empty));
        })?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(),ptr.as_ptr(),bytes.len());
        buffer.Unmap(0,Some(&written));
        buffer.GetGPUVirtualAddress()
    };
    Ok(MeshletUpload {buffer:Some(buffer),gpu_va,block:None})
}

#[cold]
#[inline(never)]
fn retry_initialized(device:&ID3D12Device,width:u64)->windows::core::Result<ID3D12Resource> {
    create_cpu_buffer(device,D3D12_HEAP_TYPE_UPLOAD,width,D3D12_RESOURCE_STATE_GENERIC_READ)
}

#[inline(always)]
fn dedicated_charge(len: usize) -> u64 {
    (len as u64).max(256).next_multiple_of(BLOCK)
}

#[inline(always)]
pub(super) fn is_small(bytes: usize) -> bool {
    bytes <= (BLOCK - 256) as usize
}

#[inline]
pub(super) fn upload(device: &ID3D12Device, bytes: &[u8], uploads: &MeshletUploads, (small_started, medium_pressure): (bool, bool)) -> windows::core::Result<MeshletUpload> {
    let width = (bytes.len() as u64).max(256).next_multiple_of(256);
    if width < BLOCK {
        if small_started {return upload_small_packed(device,bytes,width,uploads);}
    } else if medium_pressure && width<=MEDIUM_MAX {
        return upload_medium(device,bytes,width,uploads);
    }
    // Both dedicated size classes use the same full-overwrite proof.
    // Width is already rounded to at least 256; the packed routes
    // and pressure fallback never request an uninitialized resource.
    dedicated(device,bytes,width,cold_skip_zero_admitted(uploads.skip_zero,!medium_pressure,width,bytes.len()))
}

#[inline(never)]
fn upload_small_packed(device: &ID3D12Device, bytes: &[u8], width: u64, uploads: &MeshletUploads) -> windows::core::Result<MeshletUpload> {
    let mut current = uploads.current.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((block, gpu_va)) = current.as_mut().and_then(|w| w.append(bytes, width)) {
        return Ok(MeshletUpload::packed(block,gpu_va));
    }
    // At most one extra partial block is owned by the cursor beyond
    // the unique cache block budget. No published bytes are overwritten.
    *current = None;
    match Writer::new(device, BLOCK) {
        Ok(mut writer) => {
            let (block, gpu_va) = writer.append(bytes, width).expect("fresh block fits");
            *current = Some(writer);
            Ok(MeshletUpload::packed(block,gpu_va))
        }
        Err(_) => {
            drop(current);
            dedicated(device,bytes,width,false)
        }
    }
}

// a separate cursor prevents small slots from fragmenting medium blocks.
// one additional partial medium block (512 KiB) may be cursor-owned.
#[cold]
#[inline(never)]
fn upload_medium(device: &ID3D12Device, bytes: &[u8], width: u64, uploads: &MeshletUploads) -> windows::core::Result<MeshletUpload> {
    if !uploads.seen_medium.load(Ordering::Relaxed)
        && !uploads.seen_medium.swap(true, Ordering::Relaxed) {
        return dedicated(device,bytes,width,false);
    }
    let mut current = uploads.medium.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((block, gpu_va)) = current.as_mut().and_then(|w| w.append(bytes, width)) {
        return Ok(MeshletUpload::packed(block, gpu_va));
    }
    *current = None;
    match Writer::new(device, MEDIUM_BLOCK) {
        Ok(mut writer) => {
            let (block, gpu_va) = writer.append(bytes, width).expect("fresh medium block fits");
            *current = Some(writer);
            Ok(MeshletUpload::packed(block, gpu_va))
        }
        Err(_) => {
            drop(current);
            dedicated(device,bytes,width,false)
        }
    }
}

#[cfg(all(test, feature = "diagnostics"))]
mod tests {
    use super::*;
    use std::time::Instant;

    // Original allocation and Map/Unmap path, without candidate telemetry.
    fn original(device: &ID3D12Device, bytes: &[u8]) -> (ID3D12Resource, u64, u64) {
        let width = (bytes.len() as u64).max(256).next_multiple_of(256);
        let buffer = create_cpu_buffer(device, D3D12_HEAP_TYPE_UPLOAD, width, D3D12_RESOURCE_STATE_GENERIC_READ).unwrap();
        let va = unsafe {
            let mut ptr = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut ptr)).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            buffer.Unmap(0, None);
            buffer.GetGPUVirtualAddress()
        };
        (buffer, va, width.next_multiple_of(BLOCK))
    }

    fn arm(h: &crate::host::Host, payloads: &[Vec<u8>], packed: bool) -> (u128, usize, u64) {
        let uploads = MeshletUploads::new(&h.device);
        let mut blocks = HashMap::new();
        let mut entries = Vec::with_capacity(payloads.len());
        let mut small_started = false;
        let started = Instant::now();
        for bytes in payloads {
            if packed {
                let entry = upload(&h.device, bytes, &uploads, (small_started, false)).unwrap();
                small_started |= is_small(bytes.len());
                entries.push((entry.buffer().clone(), entry.gpu_va(), entry.allocation(bytes.len()).1, Some(entry)));
            } else {
                let (buffer, va, charge) = original(&h.device, bytes);
                entries.push((buffer, va, charge, None));
            }
        }
        let elapsed = started.elapsed().as_nanos();
        let total: usize = payloads.iter().map(Vec::len).sum();
        let back = h.read_back_buffer(total as u64).unwrap();
        let list = h.new_list().unwrap();
        let l = list4(&list).unwrap();
        let mut offset = 0u64;
        for ((buffer, va, charge, _), data) in entries.iter().zip(payloads) {
            let base = unsafe { buffer.GetGPUVirtualAddress() };
            assert!(va >= &base);
            assert_eq!(va % 256, 0);
            blocks.insert(base, *charge);
            list.keep(buffer);
            unsafe { l.CopyBufferRegion(&back, offset, buffer, va-base, data.len() as u64); }
            offset += data.len() as u64;
        }
        list.keep(&back);
        // Release the cache/cursor owners before submission. The recorded
        // list's resource references must keep every disjoint slot alive.
        drop(entries);
        drop(uploads);
        list.close();
        h.execute(&[&list]);
        assert!(unsafe { h.device.GetDeviceRemovedReason() }.is_ok());
        let mut ptr = std::ptr::null_mut();
        unsafe { back.Map(0, None, Some(&mut ptr)).unwrap(); }
        let actual = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), total) };
        let mut at = 0;
        for data in payloads {
            assert_eq!(&actual[at..at+data.len()], data);
            at += data.len();
        }
        unsafe { back.Unmap(0, None); }
        list.reset();
        (elapsed, blocks.len(), blocks.values().sum())
    }

    #[test]
    #[ignore="requires WARP device; paired real COM retirement transfer"]
    fn meshlet_block_retirement_transfer_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
        let h=host().expect("software D3D12 host");
        assert_eq!(u32::from_le_bytes(h.adapter_id()[..4].try_into().unwrap()),0x1414);
        for size in [BLOCK,MEDIUM_BLOCK] {
            let arm=|transfer:bool| {
                let payload:Vec<u8>=(0..size as usize).map(|i|((i*73+19)&255) as u8).collect();
                let mut blocks=Vec::new();
                let mut list=h.new_list().unwrap();
                let l=list4(&list).unwrap();
                let back=h.read_back_buffer(size*16).unwrap();
                for i in 0..16 {
                    let mut writer=Writer::new(&h.device,size).unwrap();
                    let (mut block,_)=writer.append(&payload,size).unwrap();
                    drop(writer);
                    Arc::get_mut(&mut block).expect("last owner").reference_retirement=!transfer;
                    list.keep_hwrt_resource(&*block.buffer);
                    unsafe {l.CopyBufferRegion(&back,i*size,&*block.buffer,0,size);}
                    blocks.push(block);
                }
                list.keep(&back);
                // Both arms start with the same live list-owned references.
                // The old arm's clone and original release are preserved.
                let start=Instant::now();
                for block in blocks {drop(block);}
                let ns=start.elapsed().as_nanos();
                list.close();h.execute(&[&list]);
                assert!(unsafe {h.device.GetDeviceRemovedReason()}.is_ok());
                let mut ptr=std::ptr::null_mut();
                unsafe {back.Map(0,None,Some(&mut ptr)).unwrap();}
                let actual=unsafe {std::slice::from_raw_parts(ptr.cast::<u8>(),(size*16) as usize)};
                for chunk in actual.chunks_exact(size as usize) {assert_eq!(chunk,payload.as_slice());}
                unsafe {back.Unmap(0,None);}
                list.reset();
                ns
            };
            arm(false);arm(true);
            for b in 0..24 {
                for new in if b%2==0 {[false,true,true,false]} else {[true,false,false,true]} {
                    println!("block_retire,{size},{b},{new},{}",arm(new));
                }
            }
        }
    }

    #[test]
    fn upload_mapping_rejects_null_and_unmaps_exactly_once() {
        let calls = std::cell::Cell::new(0);
        let null = checked_upload_mapping(std::ptr::null_mut(), || calls.set(calls.get() + 1));
        assert!(null.is_err());
        assert_eq!(calls.get(), 1);
        let mut byte = 0u8;
        let ptr = checked_upload_mapping(&mut byte, || calls.set(calls.get() + 1)).unwrap();
        assert_eq!(ptr.as_ptr(), &mut byte as *mut u8);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn zero_skip_admission_preserves_original_small_padded_and_pressure_routes() {
        for width in [256u64,768,65536,98304,262144] {
            for supported in [false,true] {
                for below_pressure in [false,true] {
                    for len in [width as usize,width as usize-2] {
                        assert_eq!(skip_zero_admitted(supported,below_pressure,width,len),
                            supported && below_pressure && width>=BLOCK && len as u64==width);
                    }
                }
            }
        }
    }

    #[test]
    fn small_initialization_requires_full_visible_width() {
        for len in 0..=2*BLOCK as usize {
            let width=(len as u64).max(256).next_multiple_of(256);
            for supported in [false,true] {
                for below_pressure in [false,true] {
                    assert_eq!(small_skip_zero_admitted(supported,below_pressure,width,len),
                        supported && below_pressure && len>=256 && len<BLOCK as usize && len%256==0);
                    assert_eq!(cold_skip_zero_admitted(supported,below_pressure,width,len),
                        small_skip_zero_admitted(supported,below_pressure,width,len)
                        || skip_zero_admitted(supported,below_pressure,width,len));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_small_initialization_warp_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
        let h=host().expect("software D3D12 host");
        assert_eq!(u32::from_le_bytes(h.adapter_id()[..4].try_into().unwrap()),0x1414);
        let uploads=MeshletUploads::new(&h.device);
        let accepted=uploads.skip_zero && try_unzeroed_small(&h.device,768).is_some();
        println!("SMALL_INIT_FLAG supported={} accepted={accepted}",uploads.skip_zero);
        for size in [1,254,256,257,512,766,768,4096,BLOCK as usize-256] {
            let data:Vec<u8>=(0..size).map(|i|((i*73+11)&255) as u8).collect();
            let original=arm(h,&[data.clone()],false);
            let candidate=arm(h,&[data],true);
            assert_eq!((original.1,original.2),(1,BLOCK));
            assert_eq!((candidate.1,candidate.2),(1,BLOCK));
        }
    }

    #[test]
    fn compact_upload_charge_matches_aligned_width() {
        for len in 0..=3 * BLOCK as usize + 257 {
            let width=(len as u64).max(256).next_multiple_of(256);
            assert_eq!(dedicated_charge(len),width.next_multiple_of(BLOCK));
        }
        assert_eq!(std::mem::size_of::<MeshletUpload>(),24);
    }

    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_startup_warp_exact() {
        let h = host().expect("software D3D12 host");
        let uploads = MeshletUploads::new(&h.device);
        let cold_a = upload(&h.device, &vec![0u8; BLOCK as usize], &uploads, (false, false)).unwrap();
        let cold_b = upload(&h.device, &vec![0u8; BLOCK as usize], &uploads, (false, false)).unwrap();
        assert!(cold_a.block.is_none() && cold_b.block.is_none());
        assert_eq!(cold_a.cache_charge(BLOCK as usize).1 + cold_b.cache_charge(BLOCK as usize).1, 2 * BLOCK);
        assert!(uploads.medium.lock().unwrap().is_none());
        let oversized = upload(&h.device, &vec![0u8; 2 * MEDIUM_MAX as usize], &uploads, (false, true)).unwrap();
        assert!(oversized.block.is_none());
        let large = upload(&h.device, &vec![0u8; BLOCK as usize], &uploads, (false, true)).unwrap();
        assert!(large.block.is_none());
        let medium_a = upload(&h.device, &vec![1u8; BLOCK as usize], &uploads, (false, true)).unwrap();
        let medium_b = upload(&h.device, &vec![2u8; BLOCK as usize], &uploads, (false, true)).unwrap();
        assert!(Arc::ptr_eq(medium_a.block.as_ref().unwrap(), medium_b.block.as_ref().unwrap()));
        assert_eq!(medium_a.cache_charge(BLOCK as usize).1, MEDIUM_BLOCK);
        assert_eq!(medium_b.gpu_va()-medium_a.gpu_va(), BLOCK);
        let first = upload(&h.device, &[1; 768], &uploads, (false, false)).unwrap();
        assert!(first.block.is_none());
        assert!(first.buffer.is_some());
        let second = upload(&h.device, &[2; 768], &uploads, (true, false)).unwrap();
        let third = upload(&h.device, &[3; 768], &uploads, (true, false)).unwrap();
        assert!(second.buffer.is_none() && third.buffer.is_none());
        assert!(Arc::ptr_eq(second.block.as_ref().unwrap(), third.block.as_ref().unwrap()));
        assert_eq!(third.gpu_va() - second.gpu_va(), 768);
    }

    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_upload_warp_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(), Ok("1"));
        let h = host().expect("software D3D12 host");
        let id = h.adapter_id();
        assert_eq!(u32::from_le_bytes(id[..4].try_into().unwrap()), 0x1414, "WARP adapter required");
        println!("meshlet_upload,scenario,block,variant,ns,allocations,charged_bytes");
        for (scenario, sizes) in [
            ("single", vec![768]),
            ("small", (0..256).map(|i| [128, 512, 768, 1536, 4096][i%5]).collect()),
            ("mixed", (0..128).map(|i| [128, 4096, 32768, 65536, 98304][i%5]).collect()),
            ("large", vec![98304; 16]),
        ] {
            let payloads: Vec<Vec<u8>> = sizes.iter().enumerate().map(|(i, &size)| {
                (0..size).map(|j| ((j*31+i*73) & 255) as u8).collect()
            }).collect();
            // Warm both paths outside the measurement.
            arm(h, &payloads, false); arm(h, &payloads, true);
            for block in 0..8 {
                let mut values = [(0, 0, 0); 2];
                for packed in if block % 2 == 0 { [false,true] } else { [true,false] } {
                    let result = arm(h, &payloads, packed);
                    values[usize::from(packed)] = result;
                    println!("meshlet_upload,{scenario},{block},{},{},{},{}", if packed {"packed"} else {"original"}, result.0,result.1,result.2);
                }
                assert!(values[1].1 <= values[0].1);
                assert!(values[1].2 <= values[0].2);
            }
        }
    }
    struct OldEntry {
        buffer: ID3D12Resource,
        va: u64,
        charge: u64,
    }

    impl Drop for OldEntry {
        fn drop(&mut self) { retire_resource(self.buffer.clone()); }
    }

    type Key = (u64,u32,bool);
    #[derive(Clone,Copy)]
    enum CacheStep { Read(usize), Free(u64,u64) }
    fn key(i:usize)->Key {(0x100000+i as u64*256,3,false)}

    struct ActualCache {
        old: RwLock<AddressMap<Key,Arc<OldEntry>>>,
        packed: RwLock<MeshletCache<MeshletUpload>>,
        uploads: MeshletUploads,
        made: u64,
        misses: u64,
        charged: u64,
        peak: u64,
    }

    impl ActualCache {
        fn new(device:&ID3D12Device,budget:u64)->Self {
            Self { old:RwLock::new(AddressMap::new(true)),
                packed:RwLock::new(MeshletCache::new_packed(true,budget)),
                uploads:MeshletUploads::new(device),made:0,misses:0,charged:0,peak:0 }
        }

        // Same lock, resource retention, Map/write and admission paths as
        // cached_meshlet_ib, with deterministic already-decoded input.
        fn read(&mut self,h:&crate::host::Host,list:&HostList,i:usize,bytes:&[u8],packed:bool)
            ->(ID3D12Resource,u64) {
            let k=key(i);
            if packed {
                let admission = {
                    let cache = self.packed.read().unwrap();
                    if let Some(e)=cache.get_packed(&k) {
                        list.keep_hwrt_resource(e.buffer());
                        return (e.buffer().clone(),e.gpu_va());
                    }
                    cache.upload_admission()
                };
                let e=upload(&h.device,bytes,&self.uploads,admission).unwrap();
                let (group,charge)=e.cache_charge(bytes.len());
                list.keep_hwrt_resource(e.buffer());
                let ret=(e.buffer().clone(),e.gpu_va());
                {
                    let mut cache=self.packed.write().unwrap();
                    cache.note_small_upload(is_small(bytes.len()));
                    cache.insert_packed(k,e,group,charge);
                }
                self.misses+=1;
                ret
            } else {
                if let Some(e)=self.old.read().unwrap().get(&k) {
                    list.keep(&e.buffer);
                    return (e.buffer.clone(),e.va);
                }
                let (buffer,va,charge)=original(&h.device,bytes);
                list.keep(&buffer);
                let ret=(buffer.clone(),va);
                self.old.write().unwrap().insert(k,Arc::new(OldEntry{buffer,va,charge}));
                self.misses+=1;self.made+=1;self.charged+=charge;self.peak=self.peak.max(self.charged);
                ret
            }
        }

        fn free(&mut self,lo:u64,hi:u64,packed:bool) {
            let spans=freed::Spans::One((lo,hi));
            if packed { self.packed.write().unwrap().invalidate(&spans); }
            else {
                let mut removed=0;
                self.old.write().unwrap().invalidate(&spans,|_,e,_|removed+=e.charge);
                self.charged-=removed;
            }
        }
    }

    fn actual_arm(h:&crate::host::Host,payloads:&[Vec<u8>],ops:&[CacheStep],warm:usize,budget:u64,packed:bool,hot:bool)
        ->(u128,u64,u64,u64) {
        let list=h.new_list().unwrap();
        let mut cache=ActualCache::new(&h.device,budget);
        let before=MADE.load(Ordering::Relaxed);
        for i in 0..warm {
            std::hint::black_box(cache.read(h,&list,i,&payloads[i],packed));
        }
        let warm_misses=cache.misses;
        let mut verify=Vec::new();
        let mut unique=HashMap::new();
        let start=Instant::now();
        for (n,&op) in ops.iter().enumerate() {
            match op {
                CacheStep::Read(i)=>{
                    let (buffer,va)=cache.read(h,&list,i,&payloads[i],packed);
                    if !hot || n%1024==0 {verify.push((buffer,va,i));}
                    else {std::hint::black_box((buffer,va));}
                }
                CacheStep::Free(lo,hi)=>cache.free(lo,hi,packed)
            }
        }
        let ns=start.elapsed().as_nanos();
        let misses=cache.misses-warm_misses;
        let peak=if packed {cache.packed.read().unwrap().stats().peak} else {cache.peak};
        // Count actual dedicated and shared resources appearing in recorded
        // reads; keep all old versions through submission.
        for (buffer,_,_) in &verify {
            unique.insert(unsafe{buffer.GetGPUVirtualAddress()},());
        }
        let made=if packed {MADE.load(Ordering::Relaxed)-before} else {cache.made};
        let total:usize=verify.iter().map(|(_,_,i)|payloads[*i].len()).sum();
        let back=h.read_back_buffer(total as u64).unwrap();
        let l=list4(&list).unwrap();
        let mut at=0u64;
        for (buffer,va,i) in &verify {
            let size=payloads[*i].len() as u64;
            let base=unsafe{buffer.GetGPUVirtualAddress()};
            unsafe{l.CopyBufferRegion(&back,at,buffer,va-base,size);}
            at+=size;
        }
        list.keep(&back);
        // All cache and cursor references disappear before execution. The
        // real command list must preserve every resource/slot it names.
        drop(cache);
        list.close();h.execute(&[&list]);
        assert!(unsafe{h.device.GetDeviceRemovedReason()}.is_ok());
        let mut ptr=std::ptr::null_mut();
        unsafe{back.Map(0,None,Some(&mut ptr)).unwrap();}
        let got=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),total)};
        let mut at=0;
        for (_,_,i) in &verify {
            let data=&payloads[*i];
            assert_eq!(&got[at..at+data.len()],data);
            at+=data.len();
        }
        unsafe{back.Unmap(0,None);}
        list.reset();
        if packed {assert!(peak<=budget);}
        // Unique observed resources are exact for the streaming workloads;
        // the hot workload samples verification reads and reports no total.
        (ns,misses,peak,if hot {made} else {unique.len() as u64})
    }

    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_cold_cache_warp_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
        let h=host().expect("software D3D12 host");
        assert_eq!(u32::from_le_bytes(h.adapter_id()[..4].try_into().unwrap()),0x1414);
        for (scenario,size,count) in [
            ("single_small",768usize,1usize),
            ("single_medium",65536,1),
            ("pair_medium",65536,2),
            ("series_medium",98304,16),
            ("series_large",262144,16),
        ] {
            let payloads:Vec<Vec<u8>>=(0..count).map(|id|(0..size).map(|j|((id*71+j*31)&255) as u8).collect()).collect();
            let ops:Vec<_>=(0..count).map(CacheStep::Read).collect();
            actual_arm(h,&payloads,&ops,0,meshlet_cache::BUDGET,false,false);
            actual_arm(h,&payloads,&ops,0,meshlet_cache::BUDGET,true,false);
            for b in 0..16 {
                for packed in if b%2==0 {[false,true,true,false]} else {[true,false,false,true]} {
                    let r=actual_arm(h,&payloads,&ops,0,meshlet_cache::BUDGET,packed,false);
                    assert_eq!(r.1,count as u64);
                    assert_eq!(r.2,count as u64*(size as u64).next_multiple_of(BLOCK));
                    assert_eq!(r.3,count as u64);
                    println!("cold_cache,{scenario},{b},{packed},{},{},{},{}",r.0,r.1,r.2,r.3);
                }
            }
        }
    }

    // Independently created cold caches, not repeated hits of one cache.
    // Keep the existing one-allocation paired gate; this additional
    // blocked A/A and A/B test estimates the size of allocation noise.
    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_singleton_blocked_warp_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
        let h=host().expect("software D3D12 host");
        assert_eq!(u32::from_le_bytes(h.adapter_id()[..4].try_into().unwrap()),0x1414);
        let payloads=vec![(0..768usize).map(|i|((i*31)&255) as u8).collect::<Vec<_>>()];
        let ops=[CacheStep::Read(0)];
        let arm=|packed:bool| {
            let mut total=0u128;
            for _ in 0..16 {
                let r=actual_arm(h,&payloads,&ops,0,meshlet_cache::BUDGET,packed,false);
                assert_eq!((r.1,r.2,r.3),(1,BLOCK,1));
                total+=r.0;
            }
            total
        };
        arm(false);arm(true);
        for b in 0..24 {
            for new in if b%2==0 {[false,true,true,false]} else {[true,false,false,true]} {
                // In the control both labels run the same original allocation path.
                let aa=arm(false);
                let ab=arm(new);
                println!("cold_blocked,aa,{b},{new},{aa}");
                println!("cold_blocked,ab,{b},{new},{ab}");
            }
        }
    }

    // Independently allocated raw uploads. Retain the original eight-pair
    // raw singleton gate and add an independent A/A control.
    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_raw_singleton_blocked_warp_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
        let h=host().expect("software D3D12 host");
        assert_eq!(u32::from_le_bytes(h.adapter_id()[..4].try_into().unwrap()),0x1414);
        let payloads=vec![(0..768usize).map(|i|((i*31)&255) as u8).collect::<Vec<_>>()];
        let sample=|packed:bool| {
            let mut total=0u128;
            for _ in 0..16 {
                let r=arm(h,&payloads,packed);
                assert_eq!((r.1,r.2),(1,BLOCK));
                total+=r.0;
            }
            total
        };
        sample(false);sample(true);
        for b in 0..24 {
            for new in if b%2==0 {[false,true,true,false]} else {[true,false,false,true]} {
                let aa=sample(false);
                let ab=sample(new);
                println!("raw_blocked,aa,{b},{new},{aa}");
                println!("raw_blocked,ab,{b},{new},{ab}");
            }
        }
    }

    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_revisit_warp_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
        let h=host().expect("software D3D12 host");
        assert_eq!(u32::from_le_bytes(h.adapter_id()[..4].try_into().unwrap()),0x1414);
        for (scenario,budget,size,count) in [
            ("packed_fits",4u64<<20,768usize,128usize),
            ("packed_pressure",256u64<<10,4096usize,128usize),
            ("dedicated_pressure",4u64<<20,65536usize,128usize),
        ] {
            let payloads:Vec<Vec<u8>>=(0..count).map(|id|(0..size).map(|j|((id*71+j*31+(id>>8))&255) as u8).collect()).collect();
            let ops:Vec<_>=(0..count*4).map(|i|CacheStep::Read(i%count)).collect();
            actual_arm(h,&payloads,&ops,0,budget,false,false);
            actual_arm(h,&payloads,&ops,0,budget,true,false);
            for b in 0..16 {
                for packed in if b%2==0 {[false,true,true,false]} else {[true,false,false,true]} {
                    let r=actual_arm(h,&payloads,&ops,0,budget,packed,false);
                    assert!(r.1>=count as u64);
                    if !packed || scenario=="packed_fits" {assert_eq!(r.1,count as u64);}
                    println!("packed_revisit,{scenario},{b},{packed},{},{},{},{}",r.0,r.1,r.2,r.3);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires WARP device; run explicitly"]
    fn hwrt_meshlet_cache_warp_exact() {
        assert_eq!(std::env::var("VICTORY_D3D12_WARP").as_deref(),Ok("1"));
        let h=host().expect("software D3D12 host");
        let id=h.adapter_id();
        assert_eq!(u32::from_le_bytes(id[..4].try_into().unwrap()),0x1414);
        println!("actual_meshlet_cache,scenario,block,variant,ns,misses,peak,observed_allocations");
        for (name,hot,pressure) in [("hot",true,false),("streaming",false,false),("pressure",false,true)] {
            let warm=if hot {256} else {16};
            let n=if hot {warm} else {256};
            let payloads:Vec<Vec<u8>>=(0..n).map(|i|{
                let sizes=if pressure {[4096,32768,65536,98304,8192]} else {[128,512,768,1536,4096]};
                (0..sizes[i%5]).map(|j|((i*73+j*31)&255) as u8).collect()
            }).collect();
            let mut ops=Vec::new();
            if hot {
                for i in 0..32000 {ops.push(CacheStep::Read(i%warm));}
            } else {
                for i in warm..n {
                    ops.push(CacheStep::Read(i%warm));ops.push(CacheStep::Read(i));
                    if i%32==31 {ops.push(CacheStep::Free(key(i-15).0,key(i+1).0));}
                }
            }
            let budget=if pressure {2<<20} else {meshlet_cache::BUDGET};
            actual_arm(h,&payloads,&ops,warm,budget,false,hot);
            actual_arm(h,&payloads,&ops,warm,budget,true,hot);
            for b in 0..8 {
                let mut misses=[0;2];
                for packed in if b%2==0 {[false,true]} else {[true,false]} {
                    let r=actual_arm(h,&payloads,&ops,warm,budget,packed,hot);
                    misses[packed as usize]=r.1;
                    println!("actual_meshlet_cache,{name},{b},{},{},{},{},{}",if packed {"packed"} else {"original"},r.0,r.1,r.2,r.3);
                }
                if !pressure {assert_eq!(misses[0],misses[1]);}
            }
        }
    }


    const RAY_ORACLE:&str=r#"
#define RS "SRV(t0), UAV(u0)"
RaytracingAccelerationStructure scene:register(t0);
RWByteAddressBuffer output:register(u0);
[RootSignature(RS)]
[numthreads(4,1,1)]
void main(uint id:SV_DispatchThreadID){
    RayDesc r;
    r.Origin=float3(id==0?0.25:id==1?8.25:id==2?16.25:4.25,0.25,0);
    r.Direction=float3(0,0,1);r.TMin=0;r.TMax=64;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> q;
    q.TraceRayInline(scene,RAY_FLAG_NONE,255,r);
    while(q.Proceed()){}
    bool hit=q.CommittedStatus()==COMMITTED_TRIANGLE_HIT;
    output.Store4(id*16,hit?uint4(1,q.CommittedInstanceID(),q.CommittedPrimitiveIndex(),asuint(q.CommittedRayT())):uint4(0,0,0,0));
}
"#;
    fn oracle_code()->Vec<u8>{
        let dxc=std::env::var_os("VICTORY_DXC").map(std::path::PathBuf::from).or_else(||{
            let mut paths:Vec<_>=std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin").ok()?
                .filter_map(Result::ok).map(|p|p.path().join(r"x64\dxc.exe")).filter(|p|p.exists()).collect();
            paths.sort();paths.pop()
        }).expect("DXC required");
        let dir=std::env::temp_dir().join(format!("victory-meshlet-oracle-{}",std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src=dir.join("oracle.hlsl");let dst=dir.join("oracle.dxil");
        std::fs::write(&src,RAY_ORACLE).unwrap();
        let out=std::process::Command::new(dxc).args(["-T","cs_6_6","-E","main","-O3","-Fo"])
            .arg(&dst).arg(&src).output().unwrap();
        assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
        let code=std::fs::read(&dst).unwrap();let _=std::fs::remove_dir_all(dir);code
    }

    fn ray_build(h:&crate::host::Host,device5:&ID3D12Device5,list:&HostList,
        inputs:D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS)->ID3D12Resource {
        let mut sizes=D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        unsafe{device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs,&mut sizes);}
        assert!(sizes.ResultDataMaxSizeInBytes>0);
        let result=create_default_buffer(&h.device,as_bytes(sizes.ResultDataMaxSizeInBytes),
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE).unwrap();
        let scratch=create_default_buffer(&h.device,as_bytes(sizes.ScratchDataSizeInBytes),
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_UNORDERED_ACCESS).unwrap();
        list.keep(&result);list.keep(&scratch);
        let l=list4(list).unwrap();
        unsafe{
            l.BuildRaytracingAccelerationStructure(&D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData:result.GetGPUVirtualAddress(),
                Inputs:inputs,SourceAccelerationStructureData:0,
                ScratchAccelerationStructureData:scratch.GetGPUVirtualAddress(),
            },None);
            l.ResourceBarrier(&[uav_barrier()]);
        }
        result
    }

    #[test]
    #[ignore="explicit DXR oracle; requires WARP DXR 1.1 or physical AMD"]
    fn hwrt_meshlet_ray_oracle_exact(){
        let h=host().expect("D3D12 device");
        assert!(supported(&h.device),"DXR 1.1 required");
        let vendor=u32::from_le_bytes(h.adapter_id()[..4].try_into().unwrap());
        assert!(matches!(vendor,0x1414|0x1002),"WARP or AMD required");
        let dev5:ID3D12Device5=h.device.cast().unwrap();
        let code=oracle_code();
        let root:ID3D12RootSignature=unsafe{h.device.CreateRootSignature(0,&code).unwrap()};
        let pso=root_pipeline(&h.device,&code,&root).unwrap();
        let vertices:[f32;27]=[0.,0.,5.,1.,0.,5.,0.,1.,5.,8.,0.,9.,9.,0.,9.,8.,1.,9.,16.,0.,13.,17.,0.,13.,16.,1.,13.];
        for (packed, medium) in [(false,false),(true,false),(false,true),(true,true)]{
            let list=h.new_list().unwrap();
            let l=list4(&list).unwrap();
            let (vb,ptr)=h.upload_buffer((vertices.len()*4) as u64).unwrap();
            unsafe{std::ptr::copy_nonoverlapping(vertices.as_ptr().cast::<u8>(),ptr,vertices.len()*4);}
            list.keep(&vb);
            let va=unsafe{vb.GetGPUVirtualAddress()};
            let uploads=MeshletUploads::new(&h.device);
            let mut owners=Vec::new();let mut buffers=Vec::new();let mut ibs=Vec::new();
            for (slot,indices) in [[0u16,1,2],[3u16,4,5],[6u16,7,8]].into_iter().enumerate(){
                let mut bytes:Vec<_>=indices.into_iter().flat_map(u16::to_le_bytes).collect();
                if medium {bytes.resize(BLOCK as usize,0);}
                if packed{
                    let entry=upload(&h.device,&bytes,&uploads,(slot!=0,medium)).unwrap();
                    ibs.push(entry.gpu_va());buffers.push(entry.buffer().clone());owners.push(entry);
                }else{
                    let(buffer,va,_)=original(&h.device,&bytes);
                    ibs.push(va);buffers.push(buffer);
                }
            }
            if packed{
                assert!(owners[0].block.is_none());
                assert_ne!(unsafe{buffers[0].GetGPUVirtualAddress()},unsafe{buffers[1].GetGPUVirtualAddress()});
                assert_eq!(unsafe{buffers[1].GetGPUVirtualAddress()},unsafe{buffers[2].GetGPUVirtualAddress()});
                assert_eq!(ibs[2]-ibs[1],if medium {BLOCK} else {256});
            }
            for b in &buffers{list.keep(b);}
            let mut blases=Vec::new();
            for ib in ibs{
                let geom=D3D12_RAYTRACING_GEOMETRY_DESC{
                    Type:D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                    Flags:D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
                    Anonymous:D3D12_RAYTRACING_GEOMETRY_DESC_0{
                        Triangles:D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC{
                            Transform3x4:0,IndexFormat:DXGI_FORMAT_R16_UINT,VertexFormat:DXGI_FORMAT_R32G32B32_FLOAT,
                            IndexCount:3,VertexCount:9,IndexBuffer:ib,
                            VertexBuffer:D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE{StartAddress:va,StrideInBytes:12},
                        }
                    }
                };
                let inputs=D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS{
                    Type:D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,NumDescs:1,
                    DescsLayout:D3D12_ELEMENTS_LAYOUT_ARRAY,
                    Anonymous:D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0{pGeometryDescs:&geom},
                    ..Default::default()
                };
                blases.push(ray_build(h,&dev5,&list,inputs));
            }
            // Only list-held resource references may remain when the card runs.
            drop(owners);drop(uploads);drop(buffers);
            let (instances,ptr)=h.upload_buffer(192).unwrap();
            for (i,b) in blases.iter().enumerate(){
                let mut words=[0u32;16];
                words[0]=1f32.to_bits();words[5]=1f32.to_bits();words[10]=1f32.to_bits();
                words[12]=(i as u32+10)|0xff000000;
                let va=unsafe{b.GetGPUVirtualAddress()};words[14]=va as u32;words[15]=(va>>32) as u32;
                unsafe{std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(),ptr.add(i*64),64);}
            }
            list.keep(&instances);
            let tlas=ray_build(h,&dev5,&list,D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS{
                Type:D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,NumDescs:3,DescsLayout:D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous:D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0{InstanceDescs:unsafe{instances.GetGPUVirtualAddress()}},
                ..Default::default()
            });
            let output=create_default_buffer(&h.device,64,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_UNORDERED_ACCESS).unwrap();
            let back=h.read_back_buffer(64).unwrap();list.keep(&output);list.keep(&back);
            unsafe{
                l.SetComputeRootSignature(&root);l.SetPipelineState(&pso);
                l.SetComputeRootShaderResourceView(0,tlas.GetGPUVirtualAddress());
                l.SetComputeRootUnorderedAccessView(1,output.GetGPUVirtualAddress());
                l.Dispatch(1,1,1);
                l.ResourceBarrier(&[crate::host::transition(&output,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                l.CopyBufferRegion(&back,0,&output,0,64);
            }
            list.close();h.execute(&[&list]);
            assert!(unsafe{h.device.GetDeviceRemovedReason()}.is_ok());
            let mut ptr=std::ptr::null_mut();unsafe{back.Map(0,None,Some(&mut ptr)).unwrap();}
            let got=unsafe{std::slice::from_raw_parts(ptr.cast::<u32>(),16)};
            assert_eq!(got,&[1,10,0,5f32.to_bits(),1,11,0,9f32.to_bits(),1,12,0,13f32.to_bits(),0,0,0,0],"packed={packed}");
            unsafe{back.Unmap(0,None);}
            assert_eq!(h.log_messages(),None);list.reset();
            println!("MESHLET_DXR_EXACT packed={packed} medium={medium} vendor={vendor:#x}");
        }
    }

}
