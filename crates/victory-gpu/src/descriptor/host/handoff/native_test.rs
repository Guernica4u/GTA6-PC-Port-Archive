use super::*;
use crate::descriptor::host::empty_view::native_test::{kernel, sample};
use crate::host::Host;
use crate::resource::{Placed, host_copy, placed_bytes, placed_bytes_from, texture_at, want_level};
use std::sync::Arc;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

const SHAPE: [u32; 14] = [3, 0, 0, 0, 512, 0, 1024, 0x80001, 99, 1, 0, 0x105, 0, 0];

struct Fixture {
    host: &'static Host,
    canon: &'static crate::records::Canon,
    address: u64,
    placed: Placed,
}

struct Slot {
    index: u32,
    key: u64,
    view: View,
}

impl Fixture {
    fn new() -> Self {
        let bytes = placed_bytes(&SHAPE).unwrap() as usize;
        // SAFETY: the test owns this mapped title-memory range until exit.
        let address = unsafe {
            let memory = VirtualAlloc(std::ptr::null(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!memory.is_null());
            std::ptr::write_bytes(memory.cast::<u8>(), 0xff, bytes);
            memory as u64
        };
        Self {
            host: host().expect("native D3D12"),
            canon: crate::records::canon(),
            address,
            placed: texture_at(address, &SHAPE).unwrap(),
        }
    }

    fn slot(&self, first: u32) -> Slot {
        let mut desc = [0; 16];
        desc[..7].copy_from_slice(&[99, 4, 5768, 0, first, 8 - first, 0]);
        (desc[10], desc[11]) = (self.address as u32, (self.address >> 32) as u32);
        let view = View::Placed(false, SHAPE, desc);
        let [low, high] = crate::descriptor::words_for(view.clone());
        let key = u64::from(high) << 32 | u64::from(low);
        let index = self.canon.slot(key, &view, false);
        assert_ne!(index, 0);
        {
            let heap = self.canon.host;
            let _made = heap.made.lock(index);
            heap.make_null(index);
            heap.made.set(index, 0);
            assert!(heap.note_buffer(index, Some(&view), false).is_empty());
        }
        Slot { index, key, view }
    }

    fn allocate(&self, first: u32) -> Arc<HostTexture> {
        let resource = self.placed.this();
        want_level(resource, first);
        let copy = host_copy(resource).unwrap();
        assert_eq!(copy.base, first);
        copy
    }

    fn upload(&self, first: u32) {
        let list = self.host.new_list().unwrap();
        crate::texture::PICKING.set(placed_bytes_from(&SHAPE, first));
        crate::texture::upload_from(&list, self.placed.this(), first);
        crate::texture::PICKING.set(None);
        list.close();
        self.host.execute(&[&list]);
    }

    fn publish(&self, slot: &Slot, copy: &HostTexture) {
        let heap = self.canon.host;
        let _made = heap.made.lock(slot.index);
        let image = make_descriptor(&slot.view, heap.at(slot.index), None, true)
            .unwrap()
            .unwrap();
        assert!(same_texture(&image, &copy.texture));
        heap.put(slot.index);
        heap.keep(slot.index, Some(image));
        heap.made.set(slot.index, slot.key);
        heap.quick_is(slot.index, slot.key);
    }

    fn shows(&self, slot: &Slot, copy: &HostTexture) -> bool {
        self.canon.host.kept_in(slot.index)
            .is_some_and(|image| same_texture(&image, &copy.texture))
    }
}

#[test]
#[ignore = "requires the Legion D3D12 driver, run in both switch modes"]
fn stand_in_samples_the_published_coarse_image_during_replacement() {
    let f = Fixture::new();
    let heap = f.canon.host;
    let kernel = kernel(f.host, false);
    let coarse = f.slot(3);
    let original = f.allocate(3);
    f.upload(3);
    f.publish(&coarse, &original);
    let before = sample(f.host, heap, coarse.index, &kernel, Some(&original));
    assert_eq!(before[..3], [64, 128, 5]);
    assert!(f32::from_bits(before[3]) > 0.0);

    let fine = f.slot(2);
    let new = f.allocate(2);
    assert_ne!(original.serial, new.serial);
    assert!(super::super::empty_view::requested(&fine.view, &new).is_none());
    assert!(heap.stand_in(fine.index, coarse.index));
    assert_eq!(heap.made.get(fine.index), Some(coarse.key));
    if enabled() {
        assert!(f.shows(&fine, &original));
        assert_eq!(sample(f.host, heap, fine.index, &kernel, Some(&original)), before);
        println!("verified donor retains the sampled BC7 image while the replacement has no uploaded mip");
    } else {
        // Inspect the binding without reading uninitialized GPU pixels.
        assert!(f.shows(&fine, &new));
        println!("verified control stand-in binds a native BC7 image with no uploaded mip");
    }
    assert!(unsafe { f.host.device.GetDeviceRemovedReason() }.is_ok());
}

#[test]
#[ignore = "requires the Legion D3D12 driver, run in both switch modes"]
fn completed_upload_never_publishes_a_newer_unfilled_allocation() {
    let f = Fixture::new();
    let heap = f.canon.host;
    let kernel = kernel(f.host, false);
    let coarse = f.slot(3);
    let original = f.allocate(3);
    f.upload(3);
    f.publish(&coarse, &original);
    let before = sample(f.host, heap, coarse.index, &kernel, Some(&original));
    assert_eq!(before[..3], [64, 128, 5]);
    assert!(f32::from_bits(before[3]) > 0.0);

    let middle = f.allocate(2);
    f.upload(2);
    let (_, complete) = super::super::empty_view::requested(&coarse.view, &middle).unwrap();
    assert!(reached(complete, crate::host::graphics_completed().unwrap()));
    let newest = f.allocate(1);
    assert_ne!(middle.serial, newest.serial);
    assert!(super::super::empty_view::requested(&coarse.view, &newest).is_none());

    if enabled() {
        assert_eq!(heap.texture_views_remade(), 0);
        assert!(f.shows(&coarse, &original));
        assert_eq!(sample(f.host, heap, coarse.index, &kernel, Some(&original)), before);
        println!("verified a completed upload cannot publish a different BC7 allocation");
    } else {
        assert_eq!(heap.texture_views_remade(), 1);
        assert!(f.shows(&coarse, &newest));
        println!("verified control applies a completed upload to an unfilled third allocation");
    }

    f.upload(1);
    if enabled() {
        assert_eq!(heap.texture_views_remade(), 1);
    } else {
        heap.texture_views_remade();
    }
    assert!(f.shows(&coarse, &newest));
    assert_eq!(sample(f.host, heap, coarse.index, &kernel, Some(&newest)), before);
    assert!(unsafe { f.host.device.GetDeviceRemovedReason() }.is_ok());
    println!("verified the newest BC7 allocation becomes visible after its own completed upload");
}

#[test]
#[ignore = "requires the Legion D3D12 driver and the fenced texture handoff"]
fn an_unproved_donor_cannot_fill_a_stand_in_slot() {
    assert!(enabled());
    let f = Fixture::new();
    let coarse = f.slot(3);
    let original = f.allocate(3);
    f.upload(7);
    f.publish(&coarse, &original);
    let fine = f.slot(2);
    f.allocate(2);
    let heap = f.canon.host;
    assert!(!heap.stand_in(fine.index, coarse.index));
    assert_eq!(heap.made.get(fine.index), Some(0));
    assert!(heap.kept_in(fine.index).is_none());
    assert!(unsafe { f.host.device.GetDeviceRemovedReason() }.is_ok());
    println!("verified one uploaded mip cannot stand in for an entire BC7 view");
}
