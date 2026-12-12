use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MemoryClass {
    Unknown,
    Discrete,
    Uma,
    CoherentUma,
}

impl MemoryClass {
    fn classify(architecture: Option<(bool, bool)>) -> Self {
        match architecture {
            None | Some((false, true)) => Self::Unknown,
            Some((false, false)) => Self::Discrete,
            Some((true, false)) => Self::Uma,
            Some((true, true)) => Self::CoherentUma,
        }
    }

    pub(super) fn query(device: &ID3D12Device) -> (Self, Option<bool>) {
        let mut architecture = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
        // SAFETY: the feature query writes the structure of the specified size.
        let supported = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_ARCHITECTURE1,
                (&raw mut architecture).cast(),
                size_of_val(&architecture) as u32,
            )
        }
        .is_ok();
        let class = Self::classify(supported.then(|| {
            (
                architecture.UMA.as_bool(),
                architecture.CacheCoherentUMA.as_bool(),
            )
        }));
        (
            class,
            supported.then(|| architecture.TileBasedRenderer.as_bool()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_class_requires_a_successful_consistent_query() {
        use MemoryClass::*;
        assert_eq!(MemoryClass::classify(None), Unknown);
        assert_eq!(MemoryClass::classify(Some((false, true))), Unknown);
        assert_eq!(MemoryClass::classify(Some((false, false))), Discrete);
        assert_eq!(MemoryClass::classify(Some((true, false))), Uma);
        assert_eq!(MemoryClass::classify(Some((true, true))), CoherentUma);
    }

    /// The local adapter's CPU-write/GPU-read visibility, and CPU visibility
    /// after a fenced GPU write to writable shared L0.
    #[test]
    #[ignore = "uses the physical D3D12 adapter"]
    fn local_adapter_buffer_visibility() {
        let host = super::super::create().expect("D3D12 host");
        let device = &host.device;
        let size = 1 << 20;
        let (shared, shared_cpu) = host.shared_buffer(size).expect("shared L0 source");
        let (destination, destination_cpu) =
            host.shared_buffer(size).expect("shared L0 destination");
        let mapped = host.mapped_card_buffer(size, false);
        let class = host.memory_class;
        // SAFETY: the host holds the adapter while its description is queried.
        let adapter = host
            .adapter
            .as_ref()
            .and_then(|adapter| unsafe { adapter.GetDesc1().ok() })
            .map(|desc| {
                String::from_utf16_lossy(&desc.Description)
                    .trim_end_matches('\0')
                    .to_owned()
            });
        eprintln!(
            "UMA_BUFFER_ADAPTER adapter={adapter:?} class={class:?} upload_heap={}",
            host.mapped_card_memory()
        );
        // SAFETY: dedicated queue and allocator. The test owns the mappings,
        // and checks CPU visibility after the fence reports completion.
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let closed: ID3D12CommandList = list.cast().unwrap();
            let sources = std::iter::once(("shared_l0", &shared, shared_cpu)).chain(
                mapped
                    .as_ref()
                    .map(|(buffer, cpu)| ("gpu_upload", buffer, *cpu)),
            );

            for (index, (name, buffer, cpu)) in sources.enumerate() {
                let pattern: Vec<_> = (0..size)
                    .map(|i| (i * 7 + i / 251 + index as u64) as u8)
                    .collect();
                let started = std::time::Instant::now();
                std::ptr::copy_nonoverlapping(pattern.as_ptr(), cpu, size as usize);
                let fill = started.elapsed();
                list.CopyBufferRegion(&destination, 0, buffer, 0, size);
                list.Close().unwrap();
                queue.ExecuteCommandLists(&[Some(closed.clone())]);
                let value = index as u64 + 1;
                // Keep resources alive if submission fails or cannot be proven retired.
                let retired = queue.Signal(&fence, value).is_ok() && {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    loop {
                        let completed = fence.GetCompletedValue();
                        if completed == u64::MAX
                            || completed >= value
                            || std::time::Instant::now() >= until
                        {
                            break completed != u64::MAX && completed >= value;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                };
                if !retired {
                    std::mem::forget((
                        shared.clone(),
                        destination.clone(),
                        mapped.as_ref().map(|(buffer, _)| buffer.clone()),
                        queue.clone(),
                        allocator.clone(),
                        list.clone(),
                        closed.clone(),
                        fence.clone(),
                    ));
                    panic!("UMA probe submission did not retire");
                }
                let started = std::time::Instant::now();
                let equal = std::slice::from_raw_parts(destination_cpu, size as usize) == pattern;
                let compare = started.elapsed();
                eprintln!(
                    "UMA_BUFFER_PROBE class={class:?} source={name} bytes={size} fill_ns={} shared_l0_compare_ns={} equal={equal}",
                    fill.as_nanos(),
                    compare.as_nanos()
                );
                assert!(equal);
                allocator.Reset().unwrap();
                list.Reset(&allocator, None).unwrap();
            }
        }
    }
}
