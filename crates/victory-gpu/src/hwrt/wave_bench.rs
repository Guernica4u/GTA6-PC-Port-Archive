//! Actual production BLAS wave recording and independent analytic ray/size oracle.
use super::*;
use std::time::Instant;

const N: usize = 8;
const VERTICES: [u32; N] = [3, 768, 3072, 12288, 768, 3072, 12288, 49152];
const ORACLE: &str = r#"
#define RS "RootConstants(num32BitConstants=1,b0), SRV(t0), UAV(u0)"
cbuffer C : register(b0) { uint n; };
RaytracingAccelerationStructure scene : register(t0);
RWByteAddressBuffer output : register(u0);
[RootSignature(RS)]
[numthreads(32,1,1)]
void main(uint id : SV_DispatchThreadID) {
    if (id >= n * 3) return;
    uint instance = id / 3;
    uint which = id % 3;
    uint counts[8] = {3,768,3072,12288,768,3072,12288,49152};
    uint primitive = which == 0 ? 0 : counts[instance] / 3 - 1;
    RayDesc ray;
    ray.Origin = float3(4 * primitive + 0.25, 8 * instance + (which == 2 ? 3.0 : 0.25), 0);
    ray.Direction = float3(0,0,1);
    ray.TMin = 0;
    ray.TMax = 256;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> q;
    q.TraceRayInline(scene, RAY_FLAG_NONE, 255, ray);
    while (q.Proceed()) {}
    bool hit = q.CommittedStatus() == COMMITTED_TRIANGLE_HIT;
    output.Store4(id * 16, hit ? uint4(1,q.CommittedInstanceID(),q.CommittedPrimitiveIndex(),asuint(q.CommittedRayT())) : uint4(0,0,0,0));
}
"#;


fn oracle_code() -> Vec<u8> {
    let dxc = std::env::var_os("VICTORY_DXC").map(std::path::PathBuf::from).or_else(|| {
        let mut paths: Vec<_> = std::fs::read_dir(r"C:\Program Files (x86)\Windows Kits\10\bin").ok()?
            .filter_map(Result::ok).map(|p| p.path().join(r"x64\dxc.exe")).filter(|p| p.exists()).collect();
        paths.sort();
        paths.pop()
    }).expect("DXC required for actual DXR oracle");
    let temp = std::env::temp_dir().join(format!("victory-wave-{}", std::process::id()));
    std::fs::create_dir_all(&temp).unwrap();
    let src = temp.join("oracle.hlsl");
    let dst = temp.join("oracle.dxil");
    std::fs::write(&src, ORACLE).unwrap();
    let result = std::process::Command::new(dxc).args(["-T","cs_6_6","-E","main","-O3","-Fo"])
        .arg(&dst).arg(&src).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let code = std::fs::read(dst).unwrap();
    let _ = std::fs::remove_dir_all(temp);
    code
}

fn verify(mgr: &HwRtManager, ids: &[Arc<HostAs>], root: &ID3D12RootSignature, pso: &ID3D12PipelineState, z: u32) {
    let host = host().unwrap();
    let list = host.new_list().unwrap();
    let (instances, ptr) = host.upload_buffer((N * 64) as u64).unwrap();
    // DXR instance descriptor: row-major 3x4 matrix, 24-bit ID + 8-bit mask, flags, BLAS VA.
    for (i,id) in ids.iter().enumerate() {
        let mut words = [0u32;16];
        words[0] = 1.0f32.to_bits(); words[5] = 1.0f32.to_bits(); words[10] = 1.0f32.to_bits();
        words[7] = ((8*i) as f32).to_bits();
        words[12] = (i as u32) | 0xff000000;
        let va = id.mem().expect("BLAS exists").gpu_va;
        words[14] = va as u32; words[15] = (va >> 32) as u32;
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(),ptr.add(i*64),64); }
        list.hold(Box::new(id.clone()));
    }
    list.keep(&instances);
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        NumDescs: N as u32, DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: unsafe { instances.GetGPUVirtualAddress() } },
        ..Default::default()
    };
    let mut sizes = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    unsafe { mgr.device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs,&mut sizes); }
    assert!(sizes.ResultDataMaxSizeInBytes > 0);
    let tlas = host_mem(&mgr.device, as_bytes(sizes.ResultDataMaxSizeInBytes), Origin::Tlas).unwrap();
    let (_,scratch) = mgr.lease(&list, sizes.ScratchDataSizeInBytes.max(256)).unwrap();
    let l = list4(&list).unwrap();
    unsafe {
        l.BuildRaytracingAccelerationStructure(&D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData:tlas.gpu_va, Inputs:inputs, SourceAccelerationStructureData:0,
            ScratchAccelerationStructureData:scratch
        },None);
        l.ResourceBarrier(&[uav_barrier()]);
    }
    verify_scene(mgr, &list, tlas.gpu_va, root, pso, Some(z));
}

// The same independent output oracle also checks the manager's empty scene.
fn verify_scene(mgr: &HwRtManager, list: &HostList, scene_va: u64,
    root: &ID3D12RootSignature, pso: &ID3D12PipelineState, z: Option<u32>) {
    let host = host().unwrap();
    let output = create_default_buffer(&mgr.device,(N*3*16) as u64,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_UNORDERED_ACCESS).unwrap();
    let back = host.read_back_buffer((N*3*16) as u64).unwrap();
    list.keep(&output); list.keep(&back);
    let l = list4(list).unwrap();
    unsafe {
        l.SetComputeRootSignature(root);
        l.SetPipelineState(pso);
        l.SetComputeRoot32BitConstant(0,N as u32,0);
        l.SetComputeRootShaderResourceView(1,scene_va);
        l.SetComputeRootUnorderedAccessView(2,output.GetGPUVirtualAddress());
        l.Dispatch(1,1,1);
        l.ResourceBarrier(&[crate::host::transition(&output,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        l.CopyBufferRegion(&back,0,&output,0,(N*3*16) as u64);
    }
    list.close();
    host.execute(&[list]);
    assert!(unsafe { mgr.device.GetDeviceRemovedReason() }.is_ok());
    let mut data = std::ptr::null_mut();
    unsafe { back.Map(0,None,Some(&mut data)).unwrap(); }
    assert!(!data.is_null());
    let got = unsafe { std::slice::from_raw_parts(data.cast::<u32>(),N*3*4) };
    for i in 0..N {
        for q in 0..3 {
            let want = match z {
                Some(z) if q != 2 => [1,i as u32,if q==0 {0} else {VERTICES[i]/3-1},(z as f32).to_bits()],
                _ => [0,0,0,0],
            };
            assert_eq!(&got[(i*3+q)*4..(i*3+q+1)*4],&want,"instance {i}, ray {q}");
        }
    }
    unsafe { back.Unmap(0,None); }
    assert_eq!(host.log_messages(),None);
    list.reset();
}


fn verify_sizes(mgr: &HwRtManager, ids: &[Arc<HostAs>], tickets: &[(u64, Arc<Ticket>)]) {
    let host = host().unwrap();
    let list = host.new_list().unwrap();
    let size_bytes = (N*8) as u64;
    let size_buf = create_default_buffer(&mgr.device,size_bytes,D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_UNORDERED_ACCESS).unwrap();
    let back = host.read_back_buffer(size_bytes).unwrap();
    let l = list4(&list).unwrap();
    // independent single-address queries; compare actual compacted sizes, not prebuild estimates.
    for (i,id) in ids.iter().enumerate() {
        let (_, ticket) = tickets.iter().find(|(va,_)| *va == 0x1000000000 + ((i as u64)<<28)).expect("ticket for each BLAS");
        assert!(Arc::ptr_eq(&ticket.clone, id));
        assert_eq!(ticket.va, 0x1000000000 + ((i as u64)<<28));
        list.hold(Box::new(id.clone()));
        unsafe {
            l.EmitRaytracingAccelerationStructurePostbuildInfo(
                &D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: size_buf.GetGPUVirtualAddress()+i as u64*8,
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                }, &[id.mem().unwrap().gpu_va]);
        }
    }
    unsafe {
        l.ResourceBarrier(&[crate::host::transition(&size_buf,D3D12_RESOURCE_STATE_UNORDERED_ACCESS,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        l.CopyBufferRegion(&back,0,&size_buf,0,size_bytes);
    }
    list.close(); host.execute(&[&list]);
    let mut ptr = std::ptr::null_mut();
    unsafe { back.Map(0,None,Some(&mut ptr)).unwrap(); }
    assert!(!ptr.is_null());
    let expected = unsafe { std::slice::from_raw_parts(ptr.cast::<u64>(),N) };
    for (i,id) in ids.iter().enumerate() {
        let (_,ticket) = tickets.iter().find(|(va,_)| *va == 0x1000000000+((i as u64)<<28)).unwrap();
        let size = mgr.size_at(ticket.slot.0);
        assert!(size > 0 && size <= id.mem().unwrap().size);
        assert_eq!(size,expected[i],"compacted size/ticket {i}");
    }
    unsafe { back.Unmap(0,None); }
    assert_eq!(host.log_messages(),None);
    list.reset();
}

#[test]
#[ignore = "requires actual DXR 1.1 with the replacement HWRT manager"]
fn wave_graph_production_exact() {
    let host = host().expect("native D3D12 host");
    assert!(supported(&host.device),"DXR 1.1 required");
    let adapter = host.adapter_id();
    assert_eq!(u32::from_le_bytes(adapter[..4].try_into().unwrap()),0x1002,"physical AMD required");
    println!("WAVE_GRAPH_DEVICE adapter={adapter:?} driver={}",host.driver());
    let mgr = manager().expect("actual replacement HWRT manager");
    let code = oracle_code();
    let root: ID3D12RootSignature = unsafe { mgr.device.CreateRootSignature(0,&code).unwrap() };
    let pso = root_pipeline(&mgr.device,&code,&root).unwrap();
    let frequency = host.test_timestamp_frequency();
    assert!(frequency > 0);
    let mut stamps = None;
    unsafe { mgr.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,Count:2,NodeMask:0 },&mut stamps).unwrap(); }
    let stamps: ID3D12QueryHeap = stamps.unwrap();
    let time_back = host.read_back_buffer(16).unwrap();
    // Different BLAS sizes make accidental size-slot swaps detectable.
    let mut geometry = Vec::new();
    let mut uploads = Vec::new();
    let mut sizes = Vec::new();
    let flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION;
    for &count in &VERTICES {
        let (upload, ptr) = host.upload_buffer(u64::from(count)*12).unwrap();
        for i in 0..count {
            let xyz = [(4*(i/3)+u32::from(i%3==1)) as f32,u32::from(i%3==2) as f32,16.0f32];
            unsafe { std::ptr::copy_nonoverlapping(xyz.as_ptr().cast::<u8>(),ptr.add(i as usize*12),12); }
        }
        let geom = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type:D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags:D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous:D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles:D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4:0,IndexFormat:DXGI_FORMAT_UNKNOWN,VertexFormat:DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount:0,VertexCount:count,IndexBuffer:0,
                    VertexBuffer:D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress:unsafe { upload.GetGPUVirtualAddress() },StrideInBytes:12
                    },
                },
            },
        };
        let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type:D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,Flags:flags,
            NumDescs:1,DescsLayout:D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous:D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs:&geom },
        };
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        unsafe { mgr.device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs,&mut info); }
        assert!(info.ResultDataMaxSizeInBytes>0 && info.ScratchDataSizeInBytes>0);
        geometry.push(geom); uploads.push(upload); sizes.push(info);
    }
    let blocks = std::env::var("VICTORY_WAVE_GRAPH_BLOCKS").unwrap_or("8".into()).parse::<usize>().unwrap();
    assert!(blocks==4 || blocks==8);
    let reuse = reuse_wave_scratch();
    let batch = batch_wave_sizes();
    assert_eq!(reuse,std::env::var("VICTORY_HW_RT_WAVE_SCRATCH").as_deref()==Ok("1"));
    assert_eq!(batch,std::env::var("VICTORY_HW_RT_WAVE_SIZES").as_deref()==Ok("1"));
    // Largest wave first ensures a valid reusable scratch capacity. Then overwrite
    // the first BLAS in a later wave; the earlier ticket must remain list-held.
    let waves = [&[6usize,7][..], &[0,1], &[2,3], &[4,5], &[0,1]];
    let run = |sample: usize| {
        let ids: Vec<_> = sizes.iter().map(|size| {
            let bytes=as_bytes(size.ResultDataMaxSizeInBytes);
            let id=blas_identity(bytes);
            assert!(id.mem.set(host_mem(&mgr.device,bytes,Origin::Built).unwrap()).is_ok());
            id
        }).collect();
        let list=host.new_list().unwrap();
        for b in &uploads { list.keep(b); }
        let l=list4(&list).unwrap();
        let mut out=BatchOut {seq:next_seq(),events:Vec::new(),tickets:Vec::new(),wave_scratch:None};
        let before_lease=LEASED[1].load(Ordering::Relaxed);
        let mut peak_lease=before_lease;
        let memory_probe=sample==usize::MAX;
        let local_before=host.video_memory().expect("physical DXGI memory budget")[1];
        let mut sampled_local=local_before;
        let before_saved=WAVE_SCRATCH_SAVED[0].load(Ordering::Relaxed);
        let before_queries=WAVE_SIZE_SAVED.load(Ordering::Relaxed);
        let not_done=NOT_DONE.load(Ordering::Relaxed);
        let begin=Instant::now();
        let mut record_ns=0;
        unsafe { l.EndQuery(&stamps,D3D12_QUERY_TYPE_TIMESTAMP,0); }
        for indices in waves {
            let mut scratch=0u64;
            let mut wave=Vec::new();
            for &i in indices {
                let id=&ids[i];
                let mem=id.mem().unwrap();
                wave.push(ReadyBlas {
                    was_update_req:false,is_refit:false,self_compact:true,flags,geoms:vec![geometry[i]],
                    dest_as:id.clone(),dest_buf:mem.kept.clone(),dest_gpu_va:mem.gpu_va,
                    src_as:None,src_buf:None,source_gpu_va:0,scratch_off:scratch,
                    dest_va:0x1000000000+((i as u64)<<28),source_va:0,base_flags:flags.0,
                    keys:Vec::new(),inputs:None,
                });
                scratch+=as_bytes(sizes[i].ScratchDataSizeInBytes);
            }
            let started=Instant::now();
            mgr.emit_blas_wave(&list,&mut wave,scratch,&mut out);
            record_ns+=started.elapsed().as_nanos();
            assert!(wave.is_empty());
            peak_lease=peak_lease.max(LEASED[1].load(Ordering::Relaxed));
            if memory_probe { sampled_local=sampled_local.max(host.video_memory().unwrap()[1]); }
        }
        unsafe {
            l.EndQuery(&stamps,D3D12_QUERY_TYPE_TIMESTAMP,1);
            l.ResolveQueryData(&stamps,D3D12_QUERY_TYPE_TIMESTAMP,0,2,&time_back,0);
        }
        list.close(); host.execute(&[&list]);
        let total_ns=begin.elapsed().as_nanos();
        sampled_local=sampled_local.max(host.video_memory().unwrap()[1]);
        let mut ptr=std::ptr::null_mut();
        let gpu_ns=unsafe {
            time_back.Map(0,None,Some(&mut ptr)).unwrap();
            let a=ptr.cast::<u64>().read_unaligned();let b=ptr.cast::<u64>().add(1).read_unaligned();
            time_back.Unmap(0,None);
            assert!(b>=a && b!=0);
            u128::from(b-a)*1_000_000_000/u128::from(frequency)
        };
        assert_eq!(NOT_DONE.load(Ordering::Relaxed),not_done);
        assert_eq!(out.tickets.len(),N);
        let slots: std::collections::HashSet<_> = out.tickets.iter().map(|(_,t)|t.slot.0).collect();
        assert_eq!(slots.len(),N);
        let (extra,_,_,_,_)=mgr.size_slot().unwrap();
        assert!(!slots.contains(&extra.0));
        drop(extra);
        verify_sizes(mgr,&ids,&out.tickets);
        verify(mgr,&ids,&root,&pso,16);
        // Replay the same recorded list before reset; original lease and ticket
        // must survive both submissions. Validate all outputs again.
        host.execute(&[&list]);
        verify_sizes(mgr,&ids,&out.tickets);
        verify(mgr,&ids,&root,&pso,16);
        let saved=WAVE_SCRATCH_SAVED[0].load(Ordering::Relaxed)-before_saved;
        let queries=WAVE_SIZE_SAVED.load(Ordering::Relaxed)-before_queries;
        if reuse { assert!(saved>0,"scratch reuse must activate"); } else { assert_eq!(saved,0); }
        if batch { assert!(queries>0,"size batching must activate"); } else { assert_eq!(queries,0); }
        assert_eq!(host.log_messages(),None);
        list.reset();
        assert!(out.tickets.iter().all(|(_,t)|t.list_done.load(Ordering::Acquire)));
        assert_eq!(LEASED[1].load(Ordering::Relaxed),before_lease);
        assert!(unsafe { mgr.device.GetDeviceRemovedReason() }.is_ok());
        if memory_probe {
            println!("WAVE_GRAPH_MEMORY scratch={} batch={} local_before={local_before} sampled_peak_local_bytes={sampled_local} peak_live_scratch_bytes={}", reuse as u8,batch as u8,peak_lease-before_lease);
        } else {
            println!("WAVE_GRAPH_EXACT scratch={} batch={} sample={sample} record_ns={record_ns} gpu_ns={gpu_ns} total_ns={total_ns} peak_live_scratch_bytes={} sampled_peak_local_bytes={sampled_local} saved_leases={saved} saved_queries={queries} oracle=exact",
                reuse as u8,batch as u8,peak_lease-before_lease);
        }
    };
    run(usize::MAX);
    for sample in 0..blocks { run(sample); }
}
