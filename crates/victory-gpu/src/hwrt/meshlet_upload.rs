//! Immutable meshlet uploads share 64 KiB blocks. Slots are never recycled
//! within a live block: recorded lists and retained inputs may keep the
//! buffer independently of the cache. Dropping the last block owner uses
//! the original retirement path; no GPU address can alias a newer slot.
use super::*;

const BLOCK: u64 = 64 << 10;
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
    pub buffer: ID3D12Resource,
    pub gpu_va: u64,
    pub charge: u64,
}

// SAFETY: D3D12 resources are free-threaded; mapped writes are serialized
// by the owning cursor and never overlap any previously published slot.
unsafe impl Send for MeshletBlock {}
unsafe impl Sync for MeshletBlock {}

impl Drop for MeshletBlock {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
        BYTES.fetch_sub(self.charge, Ordering::Relaxed);
        retire_resource(self.buffer.clone());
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
            buffer.Map(0, None, Some(&mut ptr))?;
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
        Ok(Self { block: Arc::new(MeshletBlock { id, buffer, gpu_va, charge }), ptr: ptr as usize, capacity, used: 0 })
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
        // SAFETY: exactly one Map, no later CPU writes through this cursor.
        unsafe { self.block.buffer.Unmap(0, None); }
    }
}

#[derive(Default)]
pub(super) struct MeshletUploads {
    current: Option<Writer>,
}

// The hot lookup reads a direct COM handle, just like the original
// DecodedIb. Packed slots also own their immutable block's retirement
// token; the extra COM clone happens only once at admission.
pub(super) struct MeshletUpload {
    buffer: ID3D12Resource,
    gpu_va: u64,
    charge: u64,
    block: Option<Arc<MeshletBlock>>,
}

impl MeshletUpload {
    #[inline(always)]
    pub(super) fn buffer(&self) -> &ID3D12Resource { &self.buffer }

    #[inline(always)]
    pub(super) fn gpu_va(&self) -> u64 { self.gpu_va }

    fn packed(block:Arc<MeshletBlock>,gpu_va:u64)->Self {
        Self {buffer:block.buffer.clone(),gpu_va,charge:block.charge,block:Some(block)}
    }

    pub(super) fn cache_charge(&self)->(Option<u64>,u64) {
        (self.block.as_ref().map(|b|b.id),self.charge)
    }

    #[cfg(test)]
    pub(super) fn allocation(&self)->(u64,u64) {
        (self.block.as_ref().map_or(self.gpu_va,|b|b.gpu_va),self.charge)
    }
}

impl Drop for MeshletUpload {
    fn drop(&mut self) {
        if self.block.is_none() { retire_resource(self.buffer.clone()); }
    }
}

// Keep the original large allocation path and bypass the cursor lock.
fn dedicated(device: &ID3D12Device, bytes: &[u8], width: u64) -> windows::core::Result<MeshletUpload> {
    let buffer = create_cpu_buffer(device, D3D12_HEAP_TYPE_UPLOAD, width, D3D12_RESOURCE_STATE_GENERIC_READ)?;
    let gpu_va = unsafe {
        let mut ptr = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut ptr))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        buffer.Unmap(0, None);
        buffer.GetGPUVirtualAddress()
    };
    Ok(MeshletUpload { buffer, gpu_va, charge: width.next_multiple_of(BLOCK), block:None })
}

pub(super) fn upload(device: &ID3D12Device, bytes: &[u8], uploads: &Mutex<MeshletUploads>) -> windows::core::Result<MeshletUpload> {
    let width = (bytes.len() as u64).max(256).next_multiple_of(256);
    if width >= BLOCK { return dedicated(device, bytes, width); }
    let mut uploads = uploads.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((block, gpu_va)) = uploads.current.as_mut().and_then(|w| w.append(bytes, width)) {
        return Ok(MeshletUpload::packed(block,gpu_va));
    }
    // At most one extra partial block is owned by the cursor beyond
    // the unique cache block budget. No published bytes are overwritten.
    uploads.current = None;
    match Writer::new(device, BLOCK) {
        Ok(mut writer) => {
            let (block, gpu_va) = writer.append(bytes, width).expect("fresh block fits");
            uploads.current = Some(writer);
            Ok(MeshletUpload::packed(block,gpu_va))
        }
        Err(_) => {
            drop(uploads);
            dedicated(device, bytes, width)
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
        let uploads = Mutex::new(MeshletUploads::default());
        let mut blocks = HashMap::new();
        let mut entries = Vec::with_capacity(payloads.len());
        let started = Instant::now();
        for bytes in payloads {
            if packed {
                let entry = upload(&h.device, bytes, &uploads).unwrap();
                entries.push((entry.buffer().clone(), entry.gpu_va(), entry.allocation().1, Some(entry)));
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
        uploads: Mutex<MeshletUploads>,
        made: u64,
        misses: u64,
        charged: u64,
        peak: u64,
    }

    impl ActualCache {
        fn new(budget:u64)->Self {
            Self { old:RwLock::new(AddressMap::new(true)),
                packed:RwLock::new(MeshletCache::new_packed(true,budget)),
                uploads:Mutex::new(MeshletUploads::default()),made:0,misses:0,charged:0,peak:0 }
        }

        // Same lock, resource retention, Map/write and admission paths as
        // cached_meshlet_ib, with deterministic already-decoded input.
        fn read(&mut self,h:&crate::host::Host,list:&HostList,i:usize,bytes:&[u8],packed:bool)
            ->(ID3D12Resource,u64) {
            let k=key(i);
            if packed {
                if let Some(e)=self.packed.read().unwrap().get_packed(&k) {
                    list.keep(e.buffer());
                    return (e.buffer().clone(),e.gpu_va());
                }
                let e=upload(&h.device,bytes,&self.uploads).unwrap();
                let (group,charge)=e.cache_charge();
                list.keep(e.buffer());
                let ret=(e.buffer().clone(),e.gpu_va());
                self.packed.write().unwrap().insert_packed(k,e,group,charge);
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
        let mut cache=ActualCache::new(budget);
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

}
