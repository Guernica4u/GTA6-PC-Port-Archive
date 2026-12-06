//! Initialize the readiness words before publishing the ambient pass. Fresh
//! device-local memory is not the publication mechanism.

use std::time::{Duration, Instant};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{Error, Interface, Result};

use super::{CELLS, Pass};

pub(super) fn initialize(device: &ID3D12Device, pass: &Pass) -> Result<()> {
    let Some(points) = pass.points_ready_at else {
        return Ok(());
    };
    seed(device, [(&pass.cells, CELLS * 16), (&pass.points, points)], [0; 4])
}

/// The buffers start in COMMON, and decay back to COMMON once this private
/// copy batch finishes. No rendering submission, lock, or per-frame CPU
/// wait is involved. The caller must not use the buffers until this returns.
pub(super) fn seed(
    device: &ID3D12Device,
    destinations: [(&ID3D12Resource, u64); 2],
    value: [u32; 4],
) -> Result<()> {
    const BYTES: u64 = 16;
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: BYTES,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: transient copy objects, private buffers, and two full float4s
    // within their reserved cells. The render path cannot see them yet.
    unsafe {
        let mut upload: Option<ID3D12Resource> = None;
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut upload,
        )?;
        let upload = upload.ok_or_else(Error::empty)?;
        let mut mapped = std::ptr::null_mut();
        upload.Map(0, None, Some(&mut mapped))?;
        let mapped = std::ptr::NonNull::new(mapped.cast::<[u32; 4]>())
            .ok_or_else(|| Error::new(E_FAIL, "ambient readiness upload did not map"))?;
        mapped.as_ptr().write(value);
        upload.Unmap(0, None);
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_COPY,
            ..Default::default()
        })?;
        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        for (dest, offset) in destinations {
            debug_assert!(offset.is_multiple_of(BYTES) && offset + BYTES <= dest.GetDesc().Width);
            list.CopyBufferRegion(dest, offset, &upload, 0, BYTES);
        }
        list.Close()?;
        let command: ID3D12CommandList = list.cast()?;
        queue.ExecuteCommandLists(&[Some(command)]);
        let complete = queue.Signal(&fence, 1).and_then(|()| {
            let began = Instant::now();
            loop {
                match fence.GetCompletedValue() {
                    u64::MAX => {
                        break Err(device.GetDeviceRemovedReason().err().unwrap_or_else(|| {
                            Error::new(E_FAIL, "ambient readiness fence reported device removal")
                        }));
                    }
                    0 if began.elapsed() < Duration::from_secs(3) => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    0 => break Err(Error::new(E_FAIL, "ambient readiness copy did not finish")),
                    _ => break Ok(()),
                }
            }
        });
        if complete.is_err() {
            // Execute was issued. The driver may still reference these
            // objects. Keep this failed startup batch for process lifetime
            // and fall back to the unguarded passes on different buffers.
            std::mem::forget((
                queue,
                allocator,
                list,
                fence,
                upload,
                destinations[0].0.clone(),
                destinations[1].0.clone(),
            ));
        }
        complete
    }
}
