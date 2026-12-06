//! Driver readback of the production same-key null recovery path.

use super::*;
use crate::host::{Host, compile, transition};
use windows::core::s;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

pub(in crate::descriptor::host) fn kernel(
    host: &Host,
    table: bool,
) -> (ID3D12RootSignature, ID3D12PipelineState) {
    let image = if table { "Texture1D" } else { "Texture2D" };
    let read = if table {
        "Image.GetDimensions(0, width, levels); height = 1; color = Image.Load(int2(0,0)).r;"
    } else {
        "Image.GetDimensions(0, width, height, levels); color = Image.Load(int3(0,0,0)).r;"
    };
    let shader = format!(
        r#"
        {image}<float4> Image : register(t0);
        RWByteAddressBuffer Result : register(u0);
        [RootSignature("DescriptorTable(SRV(t0)), UAV(u0)")]
        [numthreads(1, 1, 1)]
        void main() {{
            uint width, height, levels;
            float color;
            {read}
            Result.Store4(0, uint4(width, height, levels, asuint(color)));
        }}
    "#
    );
    let shader = compile(&shader, s!("main"), s!("cs_5_1")).unwrap();
    // SAFETY: the bytecode contains its root signature.
    unsafe {
        let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &shader).unwrap();
        let pipeline = host
            .device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: shader.as_ptr().cast(),
                    BytecodeLength: shader.len(),
                },
                ..Default::default()
            })
            .unwrap();
        (root, pipeline)
    }
}

pub(in crate::descriptor::host) fn sample(
    host: &Host,
    heap: &HostHeap,
    slot: u32,
    kernel: &(ID3D12RootSignature, ID3D12PipelineState),
    copy: Option<&std::sync::Arc<crate::resource::HostTexture>>,
) -> [u32; 4] {
    let output = host.uav_buffer(16).unwrap();
    let readback = host.read_back_buffer(16).unwrap();
    let list = host.new_list().unwrap();
    if let Some(copy) = copy {
        assert!(
            list.move_copy(
                copy.clone(),
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32
            )
            .is_none()
        );
    }
    // SAFETY: resources and descriptor heap live through the synchronous
    // execution. The output is mapped only after the GPU has written it.
    unsafe {
        let command = &list.list;
        let gpu = heap.heap.GetGPUDescriptorHandleForHeapStart().ptr
            + u64::from(slot) * u64::from(heap.step);
        command.ResourceBarrier(&[transition(
            &output,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
        command.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
        command.SetComputeRootSignature(&kernel.0);
        command.SetPipelineState(&kernel.1);
        command.SetComputeRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu });
        command.SetComputeRootUnorderedAccessView(1, output.GetGPUVirtualAddress());
        command.Dispatch(1, 1, 1);
        command.ResourceBarrier(&[transition(
            &output,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        command.CopyBufferRegion(&readback, 0, &output, 0, 16);
        list.close();
        host.execute(&[&list]);
        let mut p = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut p)).unwrap();
        let result = p.cast::<[u32; 4]>().read_unaligned();
        readback.Unmap(0, None);
        result
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Skin,
    Table,
    TableVisit,
    Ahead,
    LaterWrite,
    Replacement,
    MissingMip,
}

fn run(case: Case) {
    const SLOT: u32 = 1;
    const REFERENCE: u32 = 2;
    let host = host().expect("a native D3D12 queue");
    let heap = HostHeap::new(false, 4).unwrap();
    let table = matches!(case, Case::Table | Case::TableVisit);
    let kernel = kernel(host, table);
    let (shape, wanted, format) = if table {
        (
            [2, 0, 0, 0, 1024, 0, 1, 0x10001, 29, 1, 0, 0x100, 0, 0],
            0,
            29,
        )
    } else {
        (
            [3, 0, 0, 0, 512, 0, 1024, 0x80001, 99, 1, 0, 0x105, 0, 0],
            2,
            99,
        )
    };
    let bytes = crate::resource::placed_bytes(&shape).unwrap();
    assert_eq!(bytes, if table { 4096 } else { 700_416 });
    // SAFETY: an isolated, mapped title buffer for the whole fixture process.
    let memory = unsafe {
        let at = VirtualAlloc(
            std::ptr::null(),
            bytes as usize,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_READWRITE,
        );
        assert!(!at.is_null());
        std::ptr::write_bytes(at.cast::<u8>(), 0xff, bytes as usize);
        at as u64
    };
    let placed = crate::resource::texture_at(memory, &shape).unwrap();
    let resource = placed.this();
    crate::resource::want_level(resource, wanted);
    let copy = crate::resource::host_copy(resource).unwrap();
    assert_eq!(copy.base, wanted);

    let mut words = [0; 16];
    words[..7].copy_from_slice(&[
        format,
        if table { 2 } else { 4 },
        5768,
        0,
        wanted,
        if table { 1 } else { 6 },
        0,
    ]);
    (words[10], words[11]) = (memory as u32, (memory >> 32) as u32);
    let view = View::Placed(false, shape, words);
    let [word, generation] = crate::descriptor::words_for(view.clone());
    let record = [VIEW_TAG, word, generation, 0];
    let handle = std::ptr::from_ref(&record) as u64;
    let key = record_key(handle);
    assert_ne!(key, 0);
    // Reproduce exactly the hardware descriptor and CPU state left by a
    // failed mirror. The fallback must not need a title rewrite to repair it.
    {
        let _made = heap.made.lock(SLOT);
        null_for(&view, heap.at(SLOT));
        heap.put(SLOT);
        heap.made.set(SLOT, key);
        heap.quick_is(SLOT, key);
        heap.keep(SLOT, None);
    }
    let write = {
        let mut q = heap.textures.lock().unwrap();
        q.written(SLOT, 0, 0, false);
        q.writes
    };
    let blank = sample(host, &heap, SLOT, &kernel, None);
    if table {
        // A null 1D SRV has no width. Height is set by this test's shader.
        assert_eq!((blank[0], blank[3]), (0, 0));
    } else {
        // Post-#557 `null_for` binds the 1x1 neutral colour stand-in (0.502)
        // for 2D colour views rather than an all-zero null view; without repair
        // the keyed slot stays stuck on this 1x1 stand-in instead of the real
        // 128x256 6-mip BC7 texture.
        assert_eq!(blank[..3], [1, 1, 1]);
        assert!((f32::from_bits(blank[3]) - (128.0 / 255.0)).abs() < 1e-3);
    }
    let pending = heap.empty_upload(SLOT, handle, write, &view);
    assert_eq!(pending.is_some(), enabled());
    let wait_blank = || {
        assert_eq!(heap.texture_slots_flip(), 0);
        assert_eq!(sample(host, &heap, SLOT, &kernel, None), blank);
    };
    if case == Case::Ahead {
        use crate::texture::ahead::{Taken, send, take};
        let there = crate::resource::placed_bytes_from(&shape, wanted).unwrap();
        let Some(Taken::New(job)) = take(resource, wanted, there) else {
            panic!("the first exact texture upload should use the actual copy queue");
        };
        heap.empty_ahead(&job, pending.unwrap());
        let (signal, complete) = std::sync::mpsc::channel();
        job.then(move || {
            let _ = signal.send(());
        });
        heap.texture_slot_done(SLOT, write, None);
        wait_blank();
        send(&job);
        complete
            .recv_timeout(std::time::Duration::from_secs(8))
            .unwrap();
        assert_eq!(copy.mip_copies.as_ref().unwrap().required(0, 6), Some(0));
        println!("verified receipt from the separate native copy queue");
    } else {
        let list = host.new_list().unwrap();
        let first = if case == Case::MissingMip { 7 } else { wanted };
        crate::texture::PICKING.set(crate::resource::placed_bytes_from(&shape, first));
        crate::texture::upload_from(&list, resource, first);
        crate::texture::PICKING.set(None);
        if let Some(pending) = pending {
            heap.empty_after(&list, pending);
        } else {
            heap.texture_slot_show_after(&list, SLOT, handle);
        }
        list.close();
        // A table draw can take this visit out of the ordinary work queue.
        // The queued upload still has the same descriptor and generation.
        if case == Case::TableVisit {
            heap.tabled_in(SLOT, true, 5);
            assert!(!heap.textures.lock().unwrap().slots.contains_key(&SLOT));
        }
        heap.texture_slot_done(SLOT, write, None);
        wait_blank();
        host.execute(&[&list]);
    }
    let newer = if case == Case::Replacement {
        crate::resource::want_level(resource, 0);
        let replacement = crate::resource::host_copy(resource).unwrap();
        assert_ne!(replacement.serial, copy.serial);
        Some(replacement)
    } else {
        None
    };
    if case == Case::LaterWrite {
        let mut q = heap.textures.lock().unwrap();
        q.changed(SLOT, 1, 1);
        let new = q.writes;
        assert_ne!(new, write);
        q.done(SLOT, new);
    }
    let known_view = matches!(
        case,
        Case::Skin | Case::Table | Case::TableVisit | Case::Ahead
    );
    let restored = enabled() && known_view;
    heap.texture_slots_flip();
    assert_eq!(heap.kept_in(SLOT).is_some(), restored);
    if !restored {
        assert_eq!(sample(host, &heap, SLOT, &kernel, None), blank);
    }
    if known_view {
        let reference = make_descriptor(&view, heap.at(REFERENCE), None, true)
            .unwrap()
            .unwrap();
        heap.put(REFERENCE);
        heap.keep(REFERENCE, Some(reference));
        let present = sample(host, &heap, REFERENCE, &kernel, Some(&copy));
        assert_eq!(
            present[..3],
            if table { [1024, 1, 1] } else { [128, 256, 6] }
        );
        assert!(f32::from_bits(present[3]).is_finite() && f32::from_bits(present[3]) > 0.0);
        if restored {
            assert_eq!(sample(host, &heap, SLOT, &kernel, Some(&copy)), present);
        }
        println!(
            "verified native {}: keyed view {} after GPU upload",
            if table { "1D table" } else { "BC7 skin" },
            if restored {
                "matches its exact reference"
            } else {
                "still empty"
            }
        );
    } else {
        assert!(enabled());
        println!(
            "verified stale generation, wrong allocation, or incomplete mip fence did not publish"
        );
    }
    drop(newer);
    assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
}

#[test]
#[ignore = "native Radeon test. Run in both switch modes"]
fn bc7_mip_two_keyed_null() {
    run(Case::Skin);
}

#[test]
#[ignore = "native Radeon test. Run in both switch modes"]
fn srgb_table_keyed_null() {
    run(Case::Table);
}

#[test]
#[ignore = "native Radeon test. Run with the fix enabled"]
fn table_read_preserves_the_pending_same_key_upload() {
    run(Case::TableVisit);
}

#[test]
#[ignore = "native Radeon test. Run with the fix enabled"]
fn copy_queue_receipt_repairs_the_keyed_view() {
    run(Case::Ahead);
}

#[test]
#[ignore = "native Radeon test. Run with the fix enabled"]
fn consumed_newer_write_cancels_the_old_receipt() {
    run(Case::LaterWrite);
}

#[test]
#[ignore = "native Radeon test. Run with the fix enabled"]
fn replacement_does_not_inherit_a_completed_upload() {
    run(Case::Replacement);
}

#[test]
#[ignore = "native Radeon test. Run with the fix enabled"]
fn one_uploaded_mip_cannot_publish_the_whole_view() {
    run(Case::MissingMip);
}
