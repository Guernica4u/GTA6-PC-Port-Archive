//! A host list's D3D12 list, with barrier calls joined.
//!
//! The state changes the host asks for (`crate::list::ensure_state`, the
//! aliasing before a texture's first upload) and the title's own barriers
//! wait here instead of going to the list at once; they go, in the order
//! they were asked for, in one call, at the next use of the list for
//! anything else. Every use goes through [`Rec`]'s `Deref`, so nothing is
//! recorded before a barrier asked for earlier. In a replay of capture
//! replay5 joining the calls that had no work between them saved 2.4 ms of
//! 79.5 (2,490 calls joined, 1,619 of them a texture's state change after
//! its upload followed by the next texture's aliasing).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

/// Barriers held. Their resources are borrowed: the list's states hold the
/// textures (`HostList::transition`), and the title's barriers name what
/// the title keeps alive until the list has run.
struct Held(Vec<D3D12_RESOURCE_BARRIER>);

// SAFETY: borrowed interface pointers of free-threaded objects.
unsafe impl Send for Held {}

/// Since the last frame-rate line: barrier calls asked for while held, and
/// calls made of them.
pub(crate) static STATS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

pub(crate) struct Rec {
    list: ID3D12GraphicsCommandList,
    precise: std::sync::OnceLock<Option<ID3D12GraphicsCommandList7>>,
    any: AtomicBool,
    held: Mutex<Held>,
}

impl Rec {
    pub(crate) fn new(list: ID3D12GraphicsCommandList) -> Self {
        Self {
            list,
            precise: std::sync::OnceLock::new(),
            any: AtomicBool::new(false),
            held: Mutex::new(Held(Vec::new())),
        }
    }

    pub(crate) fn precise(&self) -> Option<&ID3D12GraphicsCommandList7> {
        use windows::core::Interface;
        let list = self
            .precise
            .get_or_init(|| {
                if crate::waits::precise() {
                    self.list.cast().ok()
                } else {
                    None
                }
            })
            .as_ref()?;
        if self.any.load(Relaxed) {
            self.flush();
        }
        Some(list)
    }

    /// Records `barriers` now, or holds them for the next use of the list.
    ///
    /// # Safety
    /// As `ResourceBarrier`'s: an open list, live resources.
    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        if barriers.is_empty() {
            return;
        }
        if batch_transitions()
            && let [barrier] = barriers
            && barrier.Type == D3D12_RESOURCE_BARRIER_TYPE_TRANSITION
            && barrier.Flags == D3D12_RESOURCE_BARRIER_FLAG_NONE
        {
            // SAFETY: this is a transition with resources kept by the caller.
            unsafe { self.hold_transition(barrier) };
            return;
        }
        if self.any.load(Relaxed) {
            self.flush();
        }
        // SAFETY: the caller's.
        unsafe { self.list.ResourceBarrier(barriers) };
    }

    /// Hold consecutive transitions of distinct resources until the next
    /// command. A repeated resource starts a new batch.
    unsafe fn hold_transition(&self, barrier: &D3D12_RESOURCE_BARRIER) {
        use windows::core::Interface;
        let resource = |b: &D3D12_RESOURCE_BARRIER| {
            // SAFETY: only transitions are held here.
            unsafe {
                b.Anonymous
                    .Transition
                    .pResource
                    .as_ref()
                    .map(Interface::as_raw)
            }
        };
        let resource_at = resource(barrier);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.0.len() == 16 || held.0.iter().any(|b| resource(b) == resource_at) {
            self.emit_transitions(&mut held);
        }
        // SAFETY: the descriptions borrow the pointers with ManuallyDrop.
        held.0.push(unsafe { std::ptr::read(barrier) });
        self.any.store(true, Relaxed);
        STATS[0].fetch_add(1, Relaxed);
    }

    /// What is held goes to the list, in one call.
    fn flush(&self) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        self.any.store(false, Relaxed);
        self.emit_transitions(&mut held);
    }

    fn emit_transitions(&self, held: &mut Held) {
        if held.0.is_empty() {
            return;
        }
        // SAFETY: the barriers were asked for on this open list, in order;
        // their resources are alive (`Held`).
        unsafe { self.list.ResourceBarrier(&held.0) };
        held.0.clear();
        STATS[1].fetch_add(1, Relaxed);
    }
}

impl std::ops::Deref for Rec {
    type Target = ID3D12GraphicsCommandList;

    /// The list, with what is held recorded first.
    fn deref(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        &self.list
    }
}

fn batch_transitions() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_BATCH_LEGACY_TRANSITIONS"))
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    let [asked, made] = [0, 1].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if asked > 0.0 {
        tracing::info!("barrier calls per frame: {asked:.0} asked for, {made:.0} made of them");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    use windows::core::Interface;

    #[test]
    #[ignore = "requires a hardware D3D12 device"]
    fn consecutive_transitions_flush_before_copies() {
        let host = super::super::host().expect("a D3D12 device");
        const BYTES: usize = 4096;
        let (source, source_map) = host.shared_buffer(BYTES as u64).unwrap();
        let (middle, middle_map) = host.shared_buffer(BYTES as u64).unwrap();
        let (target, target_map) = host.shared_buffer(BYTES as u64).unwrap();
        let bytes: Vec<u8> = (0..BYTES).map(|i| (i * 13 + i / 256) as u8).collect();
        let list = host.new_list().unwrap();
        let r = &list.list;
        let counts = || STATS.each_ref().map(|n| n.load(Relaxed));
        let before = counts();
        let transition = super::super::transition;
        let common = D3D12_RESOURCE_STATE_COMMON;
        let read = D3D12_RESOURCE_STATE_COPY_SOURCE;
        let write = D3D12_RESOURCE_STATE_COPY_DEST;
        // SAFETY: the three buffers are mapped and live through the fence.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), source_map, BYTES);
            std::ptr::write_bytes(middle_map, 0, BYTES);
            std::ptr::write_bytes(target_map, 0, BYTES);

            r.barriers(&[transition(&source, common, read)]);
            r.barriers(&[transition(&middle, common, write)]);
            r.CopyBufferRegion(&middle, 0, &source, 0, BYTES as u64);
            r.barriers(&[transition(&middle, write, common)]);
            r.barriers(&[transition(&middle, common, read)]);
            r.barriers(&[transition(&target, common, write)]);
            r.CopyBufferRegion(&target, 0, &middle, 0, BYTES as u64);

            list.close();
            let command: ID3D12CommandList = r.cast().unwrap();
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            host.queue.ExecuteCommandLists(&[Some(command)]);
            host.queue.Signal(&fence, 1).unwrap();
            fence.SetEventOnCompletion(1, event).unwrap();
            WaitForSingleObject(event, INFINITE);
            CloseHandle(event).unwrap();
            assert!(host.device.GetDeviceRemovedReason().is_ok());
            assert_eq!(std::slice::from_raw_parts(target_map, BYTES), &bytes);
        }
        let after = counts();
        let delta = [after[0] - before[0], after[1] - before[1]];
        assert_eq!(delta, if batch_transitions() { [5, 3] } else { [0, 0] });
    }
}
