use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

#[test]
#[ignore = "records draws and reads the pixels back from a D3D12 device"]
fn native_triangle_selects_its_target_variant_on_each_draw() {
    use victory_shader::native::{header, primitive_header as prim};
    victory_core::logging::init("warn");
    let cache = tempfile::tempdir().unwrap();
    crate::pipeline::use_pipeline_cache(cache.path().into());
    let host = crate::host::host().expect("a D3D12 device");
    let mut regs = [0u32; 128];
    regs[prim::VS_OUT_CONFIG / 4] = 0x80;
    regs[prim::POS_FORMAT / 4] = 4;
    regs[prim::COL_FORMAT / 4] = 9;
    regs[(header::SHADER_MASK + prim::STATE_SHIFT) / 4] = 15;
    regs[(header::CB_COLOR_CONTROL + prim::STATE_SHIFT) / 4] = 0xcc0010;
    regs[(header::CB_TARGET_MASK + prim::STATE_SHIFT) / 4] = 15;
    // GFX10 merged-stage procedural triangle, one primitive indexing
    // vertices 0,1,2. Derive a full-screen triangle from the vertex ID.
    let primitive: &[u32] = &[
        0xbefc03ff, 0x1003, 0xbf900009, // m0 = 3 vertices + 1 primitive, alloc
        0x36040a81, 0x36060a82, // v2 = v5 & 1, v3 = v5 & 2
        0x7e040d02, 0x7e060d03, // convert to float
        0x100804ff, 0x40800000, 0x060808f3, // x = 4 * x - 1
        0x100a06ff, 0x40000000, 0x060a0af3, // y = 2 * y - 1
        0x7e0c02f0, 0x7e0e02f2, // z = .5, w = 1
        0x7e1202ff, 0x00200400, // v9 = triangle indices
        0xf8000941, 9, 0xf80008cf, 0x07060504, 0xbf810000,
    ];
    let pixel: &[u32] = &[0x7e0002f2, 0xf800180f, 0, 0xbf810000]; // white
    let meta = |n: usize| {
        let mut words = [0u32; 12];
        words[..5].copy_from_slice(&[2, 36, n as u32, 0x440, 0x43]);
        words
    };
    let (vs_meta, ps_meta) = (meta(primitive.len()), meta(pixel.len()));
    let mut desc = [0usize; 17];
    desc[1..3].copy_from_slice(&[regs.as_ptr() as usize, size_of_val(&regs)]);
    desc[5..9].copy_from_slice(&[
        pixel.as_ptr() as usize,
        size_of_val(pixel),
        ps_meta.as_ptr() as usize,
        size_of_val(&ps_meta),
    ]);
    desc[13..17].copy_from_slice(&[
        primitive.as_ptr() as usize,
        size_of_val(primitive),
        vs_meta.as_ptr() as usize,
        size_of_val(&vs_meta),
    ]);
    let null = std::ptr::null();
    let mut pipeline = null;
    assert_eq!(
        crate::device::native_graphics(
            desc.as_ptr() as usize,
            123,
            &crate::object::IUNKNOWN,
            &mut pipeline
        ),
        S_OK
    );
    let list = host.new_list().unwrap();
    let mut state = crate::draw::State::default();
    // The title normally binds its visible sampler heap before drawing.
    // The extended heap description carries a null placement address.
    let heap_desc = [1u64 | (1 << 32), 1, 0, 0];
    let mut heap = null;
    assert_eq!(
        crate::descriptor::create_heap(
            null,
            heap_desc.as_ptr().cast(),
            &crate::object::IUNKNOWN,
            &mut heap
        ),
        S_OK
    );
    state.set_heaps(&[heap]);
    state.set_pipeline(pipeline);
    state.set_topology(&list, 4);
    state.set_viewports(
        &list,
        &[D3D12_VIEWPORT {
            Width: 4.0,
            Height: 4.0,
            MaxDepth: 1.0,
            ..Default::default()
        }],
    );
    state.set_scissors(
        &list,
        &[RECT {
            left: 0,
            top: 0,
            right: 4,
            bottom: 4,
        }],
    );
    let readback = host.read_back_buffer(4096).unwrap();
    let mut resources = Vec::new();
    let mut descriptor_slot = [0u64; 16];
    let handle = descriptor_slot.as_mut_ptr() as u64;
    let mut variants = Vec::new();
    // Insert an incompatible topology between two valid uses.
    for (i, format) in [28u32, 61, 28, 28].into_iter().enumerate() {
        let mut desc = texture(4, 4, format, 1);
        desc.flags |= 1;
        let mut resource = null;
        assert_eq!(
            create_committed(
                null,
                &PROPERTIES,
                0,
                &desc,
                4,
                null.cast(),
                &RESOURCE_IIDS[0],
                &mut resource
            ),
            S_OK
        );
        resources.push(resource);
        crate::descriptor::create_rtv(null, resource, std::ptr::null(), handle);
        state.set_targets(&list, &[handle], 0);
        if i == 1 {
            // Changing the title descriptor after OMSetRenderTargets must not
            // change this draw's bound target or pipeline format.
            crate::descriptor::create_rtv(null, resources[0], std::ptr::null(), handle);
        }
        let target = host_resource(resource).unwrap();
        let rtv = host.rtv(Some(target), None);
        // SAFETY: target and its RTV are live and in RENDER_TARGET state.
        unsafe { list.list.ClearRenderTargetView(rtv, &[0.0; 4], None) };
        let bound = |topology| crate::pipeline::host::Bound {
            targets: vec![DXGI_FORMAT(format as i32)],
            depth: DXGI_FORMAT(0),
            samples: 1,
            topology,
        };
        if i == 2 {
            let bad = bound(0);
            assert!(crate::pipeline::host_pipeline_for_draw(pipeline, &bad).is_none());
        }
        let good = bound(4);
        let variant = crate::pipeline::host_pipeline_for_draw(pipeline, &good)
            .expect("native target pipeline");
        variants.push(variant.pso.as_raw());
        state.draw(&list, if i == 2 { 6 } else { 3 }, 1, 0, 0);
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(target.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            ..Default::default()
        };
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(readback.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: (i * 1024) as u64,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT(format as i32),
                        Width: 4,
                        Height: 4,
                        Depth: 1,
                        RowPitch: 256,
                    },
                },
            },
        };
        // SAFETY: the source is a live render target, and each aligned
        // footprint fits in a distinct 1024-byte portion of the readback.
        unsafe {
            list.list.ResourceBarrier(&[crate::host::transition(
                target,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        }
        let (mut src, mut dst) = (src, dst);
        // SAFETY: release exactly the temporary COM clones above.
        unsafe {
            std::mem::ManuallyDrop::drop(&mut src.pResource);
            std::mem::ManuallyDrop::drop(&mut dst.pResource);
        }
    }
    list.close();
    host.execute(&[&list]);
    assert_ne!(variants[0], variants[1]);
    assert_eq!(variants[0], variants[2]);
    assert_eq!(variants[0], variants[3]);
    let mut mapped = std::ptr::null_mut();
    // SAFETY: execute waits for the readback fence; only initialized pixels are inspected.
    unsafe {
        readback.Map(0, None, Some(&mut mapped)).unwrap();
        for (i, stride) in [4, 1, 4, 4].into_iter().enumerate() {
            for y in 0..4 {
                for x in 0..4 {
                    assert_eq!(
                        *mapped.cast::<u8>().add(i * 1024 + y * 256 + x * stride),
                        if i == 2 { 0 } else { 255 },
                        "draw {i}, pixel {x},{y}"
                    );
                }
            }
        }
        readback.Unmap(0, None);
    }
    drop(list);
    for resource in resources {
        slot::<Release>(resource, 0x10)(resource);
    }
    slot::<Release>(heap, 0x10)(heap);
    slot::<Release>(pipeline, 0x10)(pipeline);
}

#[cfg(feature = "diagnostics")]
#[test]
#[ignore = "production thin-list scheduling and WARP pixel oracle"]
fn phase8_thin_translation_baseline() {
    use victory_shader::native::{header, primitive_header as prim};
    victory_core::logging::init("warn");
    let cache = tempfile::tempdir().unwrap();
    crate::pipeline::use_pipeline_cache(cache.path().into());
    let host = crate::host::host().expect("a D3D12 device");
    let mut regs = [0u32; 128];
    regs[prim::VS_OUT_CONFIG / 4] = 0x80;
    regs[prim::POS_FORMAT / 4] = 4;
    regs[prim::COL_FORMAT / 4] = 9;
    regs[(header::SHADER_MASK + prim::STATE_SHIFT) / 4] = 15;
    regs[(header::CB_COLOR_CONTROL + prim::STATE_SHIFT) / 4] = 0xcc0010;
    regs[(header::CB_TARGET_MASK + prim::STATE_SHIFT) / 4] = 15;
    // GFX10 merged-stage procedural triangle, one primitive indexing
    // vertices 0,1,2. Derive a full-screen triangle from the vertex ID.
    let primitive: &[u32] = &[
        0xbefc03ff, 0x1003, 0xbf900009, // m0 = 3 vertices + 1 primitive, alloc
        0x36040a81, 0x36060a82, // v2 = v5 & 1, v3 = v5 & 2
        0x7e040d02, 0x7e060d03, // convert to float
        0x100804ff, 0x40800000, 0x060808f3, // x = 4 * x - 1
        0x100a06ff, 0x40000000, 0x060a0af3, // y = 2 * y - 1
        0x7e0c02f0, 0x7e0e02f2, // z = .5, w = 1
        0x7e1202ff, 0x00200400, // v9 = triangle indices
        0xf8000941, 9, 0xf80008cf, 0x07060504, 0xbf810000,
    ];
    let pixel: &[u32] = &[0x7e0002f2, 0xf800180f, 0, 0xbf810000]; // white
    let meta = |n: usize| {
        let mut words = [0u32; 12];
        words[..5].copy_from_slice(&[2, 36, n as u32, 0x440, 0x43]);
        words
    };
    let (vs_meta, ps_meta) = (meta(primitive.len()), meta(pixel.len()));
    let mut desc = [0usize; 17];
    desc[1..3].copy_from_slice(&[regs.as_ptr() as usize, size_of_val(&regs)]);
    desc[5..9].copy_from_slice(&[
        pixel.as_ptr() as usize,
        size_of_val(pixel),
        ps_meta.as_ptr() as usize,
        size_of_val(&ps_meta),
    ]);
    desc[13..17].copy_from_slice(&[
        primitive.as_ptr() as usize,
        size_of_val(primitive),
        vs_meta.as_ptr() as usize,
        size_of_val(&vs_meta),
    ]);
    let null = std::ptr::null();
    let mut pipeline = null;
    assert_eq!(
        crate::device::native_graphics(
            desc.as_ptr() as usize,
            123,
            &crate::object::IUNKNOWN,
            &mut pipeline
        ),
        S_OK
    );
    assert!(std::env::var_os("VICTORY_D3D12_WARP").is_some_and(|v| v == "1"));
    assert!(crate::list::thin::on(), "thin recording must be active");
    let heap_desc = [1u64 | (1 << 32), 1, 0, 0];
    let mut heap = null;
    assert_eq!(
        crate::descriptor::create_heap(
            null,
            heap_desc.as_ptr().cast(),
            &crate::object::IUNKNOWN,
            &mut heap
        ),
        S_OK
    );
    let mut heap_other = null;
    assert_eq!(crate::descriptor::create_heap(null, heap_desc.as_ptr().cast(), &crate::object::IUNKNOWN, &mut heap_other), S_OK);
    let mut pipeline_other = null;
    assert_eq!(crate::device::native_graphics(desc.as_ptr() as usize, 124, &crate::object::IUNKNOWN, &mut pipeline_other), S_OK);
    let mut allocator = null;
    assert_eq!(
        crate::list::create_allocator(null, 0, &crate::object::IUNKNOWN, &mut allocator),
        S_OK
    );
    let workers = std::thread::available_parallelism().unwrap().get().min(10);
    for draws in [256u32, 1500, 4096] {
        let mut split_samples = 0;
        let mut totals = Vec::new();
        let mut tails = Vec::new();
        let mut submits = Vec::new();
        for pass in 0..10 {
            let mut resource = null;
            let mut desc = texture(4, 4, 28, 1);
            desc.flags |= 1;
            assert_eq!(
                create_committed(
                    null, &PROPERTIES, 0, &desc, 4, null.cast(),
                    &RESOURCE_IIDS[0], &mut resource
                ),
                S_OK
            );
            let mut resource_other = null;
            assert_eq!(create_committed(null, &PROPERTIES, 0, &desc, 4, null.cast(), &RESOURCE_IIDS[0], &mut resource_other), S_OK);
            let mut other_slot = [0u64; 16];
            let other_handle = other_slot.as_mut_ptr() as u64;
            crate::descriptor::create_rtv(null, resource_other, null.cast(), other_handle);
            let mut descriptor_slot = [0u64; 16];
            let handle = descriptor_slot.as_mut_ptr() as u64;
            crate::descriptor::create_rtv(null, resource, null.cast(), handle);
            let mut title = null;
            assert_eq!(
                crate::list::create_list(
                    null, 0, 0, allocator, pipeline, &crate::object::IUNKNOWN, &mut title
                ),
                S_OK
            );
            let heaps = slot::<extern "system" fn(This, u32, *const This)>(title, 32 * 8);
            let targets = slot::<extern "system" fn(This, u32, *const u64, i32, *const u64)>(title, 50 * 8);
            let set_pipeline = slot::<extern "system" fn(This, This)>(title, 25 * 8);
            let topology = slot::<extern "system" fn(This, u32)>(title, 20 * 8);
            let viewports = slot::<extern "system" fn(This, u32, *const D3D12_VIEWPORT)>(title, 21 * 8);
            let scissors = slot::<extern "system" fn(This, u32, *const RECT)>(title, 22 * 8);
            let blend = slot::<extern "system" fn(This, *const [f32; 4])>(title, 23 * 8);
            let stencil = slot::<extern "system" fn(This, u32)>(title, 24 * 8);
            let draw = slot::<extern "system" fn(This, u32, u32, u32, u32)>(title, 12 * 8);
            let clear = slot::<extern "system" fn(This, u64, *const [f32; 4], u32, *const crate::list::Rect)>(title, 52 * 8);
            let viewport = D3D12_VIEWPORT {
                Width: 4.0, Height: 4.0, MaxDepth: 1.0, ..Default::default()
            };
            let full = RECT { left: 0, top: 0, right: 4, bottom: 4 };
            let left = RECT { right: 2, ..full };
            let before = crate::draw::drawn();
            let start = std::time::Instant::now();
            heaps(title, 1, &heap);
            targets(title, 1, &handle, 0, null.cast());
            clear(title, handle, &[0.0; 4], 0, null.cast());
            clear(title, other_handle, &[0.0; 4], 0, null.cast());
            for n in 0..draws {
                if n % 32 == 0 {
                    let other = n % 64 == 32;
                    let selected_heap = if other { heap_other } else { heap };
                    let selected_target = if other { other_handle } else { handle };
                    heaps(title, 1, &selected_heap);
                    set_pipeline(title, if other { pipeline_other } else { pipeline });
                    targets(title, 1, &selected_target, 0, null.cast());
                }
                if n == draws * 2 / 3 {
                    clear(title, handle, &[0.0; 4], 0, null.cast());
                    clear(title, other_handle, &[0.0; 4], 0, null.cast());
                    // Ensure both target resources receive a final draw after the clear.
                    targets(title, 1, &handle, 0, null.cast());
                    scissors(title, 1, &left);
                    draw(title, 3, 1, 0, 0);
                    targets(title, 1, &other_handle, 0, null.cast());
                }
                topology(title, 4);
                viewports(title, 1, &viewport);
                scissors(title, 1, if n < draws * 2 / 3 { &full } else { &left });
                blend(title, &[1.0; 4]);
                stencil(title, 0);
                draw(title, 3, 1, 0, 0);
            }
            let recordings = crate::list::thin::submitted(&[title]);
            assert!((1..=2).contains(&recordings.len()));
            split_samples += usize::from(recordings.len() > 1);
            let submitted = std::time::Instant::now();
            recordings.iter().for_each(|recording| recording.wait());
            let translated = std::time::Instant::now();
            assert_eq!(crate::draw::drawn() - before, u64::from(draws) + 1);
            let backs: Vec<_> = recordings.iter().map(|recording| recording.back()).collect();
            let parts = crate::list::detach_parts(&backs);
            assert!(!parts.is_empty());
            let mut part_count = 0;
            let gpu_start = std::time::Instant::now();
            for (waits, lists, order) in parts {
                assert!(waits.is_empty(), "fixture contains no memory waits");
                part_count += order.len();
                let runs: Vec<_> = order.iter().map(|&i| lists[i].host()).collect();
                host.execute(&runs);
                drop(runs);
                crate::list::recycle(lists, &order);
            }
            let gpu_elapsed = gpu_start.elapsed();
            for read_resource in [resource, resource_other] {
            let readback = host.read_back_buffer(1024).unwrap();
            let copy = host.new_list().unwrap();
            let target = host_resource(read_resource).unwrap();
            if let Some((texture, before)) = copy.transition(read_resource, D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32) {
                // SAFETY: the list tracks the preceding texture state.
                unsafe {
                    copy.list.ResourceBarrier(&[crate::host::transition(
                        texture, D3D12_RESOURCE_STATES(before as i32), D3D12_RESOURCE_STATE_COPY_SOURCE
                    )]);
                }
            }
            let mut src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(target.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                ..Default::default()
            };
            let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(readback.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT(28), Width: 4, Height: 4, Depth: 1, RowPitch: 256
                        },
                    },
                },
            };
            // SAFETY: live resources and an aligned, bounded readback footprint.
            unsafe {
                copy.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                std::mem::ManuallyDrop::drop(&mut src.pResource);
                std::mem::ManuallyDrop::drop(&mut dst.pResource);
            }
            copy.close();
            host.execute(&[&copy]);
            let mut mapped = std::ptr::null_mut();
            // SAFETY: completed GPU copy; all tested pixels are inside the footprint.
            unsafe {
                readback.Map(0, None, Some(&mut mapped)).unwrap();
                for y in 0..4 {
                    for x in 0..4 {
                        for channel in 0..4 {
                            assert_eq!(
                                *mapped.cast::<u8>().add(y * 256 + x * 4 + channel),
                                if x < 2 { 255 } else { 0 },
                                "draws {draws}, pass {pass}, pixel {x},{y}, channel {channel}"
                            );
                        }
                    }
                }
                readback.Unmap(0, None);
            }
            drop(copy);
            }
            drop(recordings);
            assert_eq!(slot::<Release>(title, 0x10)(title), 0);
            assert_eq!(slot::<Release>(resource, 0x10)(resource), 0);
            assert_eq!(slot::<Release>(resource_other, 0x10)(resource_other), 0);
            if pass >= 2 {
                let total = translated.duration_since(start).as_nanos();
                let tail = translated.duration_since(submitted).as_nanos();
                totals.push(total);
                tails.push(tail);
                submits.push(gpu_elapsed.as_nanos());
                println!(
                    "PHASE8_THIN_SAMPLE draws={draws} pass={pass} workers={workers} parts={part_count} total_ns={total} tail_ns={tail} submit_ns={}",
                    gpu_elapsed.as_nanos()
                );
            }
        }
        let median = |samples: &mut Vec<u128>| {
            samples.sort_unstable();
            (samples[3] + samples[4]) / 2
        };
        println!(
            "PHASE8_THIN_BASELINE draws={draws} samples=8 workers={workers} splits={split_samples} total_median_ns={} tail_median_ns={} submit_median_ns={} oracle=exact",
            median(&mut totals), median(&mut tails), median(&mut submits)
        );
    }
    for object in [allocator, heap, heap_other, pipeline, pipeline_other] {
        assert_eq!(slot::<Release>(object, 0x10)(object), 0);
    }
}
