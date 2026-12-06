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
        MADE.fetch_add(1, Ordering::Relaxed);
        LIVE.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(charge, Ordering::Relaxed);
        Ok(Self { block: Arc::new(MeshletBlock { buffer, gpu_va, charge }), ptr: ptr as usize, capacity, used: 0 })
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

pub(super) enum MeshletUpload {
    Dedicated { buffer: ID3D12Resource, gpu_va: u64, charge: u64 },
    Packed { block: Arc<MeshletBlock>, gpu_va: u64 },
}

impl MeshletUpload {
    pub(super) fn buffer(&self) -> &ID3D12Resource {
        match self { Self::Dedicated { buffer, .. } => buffer, Self::Packed { block, .. } => &block.buffer }
    }

    pub(super) fn gpu_va(&self) -> u64 {
        match self { Self::Dedicated { gpu_va, .. } | Self::Packed { gpu_va, .. } => *gpu_va }
    }

    pub(super) fn allocation(&self) -> (u64, u64) {
        match self {
            Self::Dedicated { gpu_va, charge, .. } => (*gpu_va, *charge),
            Self::Packed { block, .. } => (block.gpu_va, block.charge),
        }
    }
}

impl Drop for MeshletUpload {
    fn drop(&mut self) {
        if let Self::Dedicated { buffer, .. } = self {
            retire_resource(buffer.clone());
        }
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
    Ok(MeshletUpload::Dedicated { buffer, gpu_va, charge: width.next_multiple_of(BLOCK) })
}

pub(super) fn upload(device: &ID3D12Device, bytes: &[u8], uploads: &Mutex<MeshletUploads>) -> windows::core::Result<MeshletUpload> {
    let width = (bytes.len() as u64).max(256).next_multiple_of(256);
    if width >= BLOCK { return dedicated(device, bytes, width); }
    let mut uploads = uploads.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((block, gpu_va)) = uploads.current.as_mut().and_then(|w| w.append(bytes, width)) {
        return Ok(MeshletUpload::Packed { block, gpu_va });
    }
    // At most one extra partial block is owned by the cursor beyond
    // the unique cache block budget. No published bytes are overwritten.
    uploads.current = None;
    match Writer::new(device, BLOCK) {
        Ok(mut writer) => {
            let (block, gpu_va) = writer.append(bytes, width).expect("fresh block fits");
            uploads.current = Some(writer);
            Ok(MeshletUpload::Packed { block, gpu_va })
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
}
