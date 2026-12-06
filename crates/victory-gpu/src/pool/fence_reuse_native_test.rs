//! Actual graphics-queue fences and Radeon readback under a controlled pool
//! miss. Run alone with tight alignment and early reuse independently set.
use super::*;
use crate::host::{Host, host};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_BC1_UNORM_SRGB, DXGI_SAMPLE_DESC};

const LEVELS: usize = 6;

fn round_trip(host: &Host, image: &ID3D12Resource, colors: [u16; LEVELS]) {
    let mut placed = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); LEVELS];
    let mut rows = [0; LEVELS];
    let mut widths = [0; LEVELS];
    let mut bytes = 0;
    // SAFETY: live texture and output arrays with one entry per mip.
    unsafe {
        host.device.GetCopyableFootprints(
            &image.GetDesc(), 0, LEVELS as u32, 0,
            Some(placed.as_mut_ptr()), Some(rows.as_mut_ptr()),
            Some(widths.as_mut_ptr()), Some(&mut bytes),
        );
    }
    let (upload, write) = host.upload_buffer(bytes).unwrap();
    let readback = host.read_back_buffer(bytes).unwrap();
    let block = |i: usize| {
        let mut b = [0u8; 8];
        b[..2].copy_from_slice(&colors[i].to_le_bytes());
        b
    };
    let for_each_row = |i: usize, mut f: Box<dyn FnMut(usize, usize) + '_>| {
        for y in 0..rows[i] as usize {
            let address = placed[i].Offset as usize + y * placed[i].Footprint.RowPitch as usize;
            let width = widths[i] as usize;
            assert!(width > 0 && width.is_multiple_of(8) && address + width <= bytes as usize);
            f(address, width);
        }
    };
    for i in 0..LEVELS {
        for_each_row(i, Box::new(|address, width| {
            for x in (0..width).step_by(8) {
                // SAFETY: these rows fit in the mapped upload buffer.
                unsafe { write.add(address + x).copy_from_nonoverlapping(block(i).as_ptr(), 8) };
            }
        }));
    }
    let list = host.new_list().unwrap();
    let location = |resource: &ID3D12Resource, layout: D3D12_PLACED_SUBRESOURCE_FOOTPRINT| {
        D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: the resource is already kept through execution below.
            pResource: unsafe { std::mem::transmute_copy(resource) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: layout },
        }
    };
    let subresource = |i: usize| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above. The pointer is borrowed, not released.
        pResource: unsafe { std::mem::transmute_copy(image) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
    };
    // SAFETY: open list, valid footprints and state transition. The resources
    // remain alive while the host waits for this list below.
    unsafe {
        for (i, layout) in placed.iter().copied().enumerate() {
            list.list.CopyTextureRegion(&subresource(i), 0, 0, 0, &location(&upload, layout), None);
        }
        list.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::transmute_copy(image),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                    StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                }),
            },
        }]);
        for (i, layout) in placed.iter().copied().enumerate() {
            list.list.CopyTextureRegion(&location(&readback, layout), 0, 0, 0, &subresource(i), None);
        }
    }
    list.close();
    host.execute(&[&list]);
    let mut address = std::ptr::null_mut();
    // SAFETY: the copies completed and the following extent is the complete
    // allocation. We read only the rows written by the GPU, not padding.
    let read = unsafe {
        readback.Map(0, None, Some(&mut address)).unwrap();
        std::slice::from_raw_parts(address.cast::<u8>(), bytes as usize)
    };
    for i in 0..LEVELS {
        for_each_row(i, Box::new(|address, width| {
            for chunk in read[address..address + width].chunks_exact(8) {
                assert_eq!(chunk, block(i), "incorrect contents in mip {i}");
            }
        }));
    }
    // SAFETY: the read mapping is not used after this point.
    unsafe { readback.Unmap(0, None) };
}

#[test]
#[ignore = "requires a D3D12 GPU with tight alignment and an otherwise idle texture pool"]
fn bc1_srgb_returned_window_uses_real_fence_and_preserves_all_mips() {
    let host = host().expect("D3D12 GPU required");
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 128,
        Height: 128,
        DepthOrArraySize: 1,
        MipLevels: LEVELS as u16,
        Format: DXGI_FORMAT_BC1_UNORM_SRGB,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    // SAFETY: valid descriptions for non-render-target textures.
    let image = |grow| unsafe {
        texture_with_growth(&host.device, &desc, D3D12_RESOURCE_STATE_COPY_DEST, grow)
    };
    let old = image(true).unwrap();
    let piece = piece_of(&old).unwrap();
    assert_eq!(piece.len, 12_288, "expected actual tight alignment on this Radeon");
    round_trip(host, &old, [0xf800, 0xf820, 0xf840, 0xf860, 0xf880, 0xf8a0]);

    // Make the old resource's exact range the only possible destination.
    // The other ranges are logically occupied for the rest of this isolated
    // process, so neither a spare block nor an ordinary hole can satisfy it.
    {
        let mut pool = lock(&TEXTURES);
        assert!(pool.resting.is_empty(), "requires an isolated test process");
        for block in pool.blocks.iter_mut().flatten() {
            block.free = Ranges(BTreeMap::new(), None);
        }
    }
    let empty = host.new_list().unwrap();
    empty.close();
    drop(old);
    let retired = {
        let pool = lock(&TEXTURES);
        *pool.resting.back().expect("old D3D12 resource returned its piece")
    };
    let enabled = crate::host::texture_reuse_enabled();
    assert_eq!(retired.after_submission.is_some(), enabled);
    assert_eq!(retired.piece, piece);
    assert!(image(false).is_none(), "released piece used without the fence margin");
    let target = retired.after_submission.unwrap_or_else(|| crate::host::submissions().0 + 128);
    for _ in 0..256 {
        if crate::host::submissions().1 >= target - 1 {
            break;
        }
        host.execute(&[&empty]);
    }
    assert_eq!(crate::host::submissions().1, target - 1);
    assert!(now() < retired.until_ms, "fixture crossed the timed cooldown");
    assert!(image(false).is_none(), "one submission too early");
    host.execute(&[&empty]);
    assert_eq!(crate::host::submissions().1, target);
    assert!(now() < retired.until_ms, "fixture crossed the timed cooldown");
    let ready = image(false);
    if !enabled {
        assert!(ready.is_none(), "control did not wait for the timed cooldown");
        println!("control: same 12 KiB range still unavailable after submission {target}");
        std::thread::sleep(std::time::Duration::from_millis(retired.until_ms.saturating_sub(now()) + 2));
    } else {
        assert_eq!(crate::host::texture_reuse_finished(), Some(target));
    }
    let new = if enabled { ready.unwrap() } else { image(false).unwrap() };
    assert_eq!(piece_of(&new), Some(piece));
    round_trip(host, &new, [0x07e0, 0x07e1, 0x07e2, 0x07e3, 0x07e4, 0x07e5]);
    println!("verified different BC1 sRGB data in all {LEVELS} mips in the same 12 KiB native range, early={enabled}");
}
