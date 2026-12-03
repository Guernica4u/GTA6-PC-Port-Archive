//! A reader-writer lock for data read on many threads at once and written
//! rarely: each reader counts itself on a cache line of its own (one of
//! [`SLOTS`], picked per thread), so readers do not fight over one counter
//! the way they do over `std::sync::RwLock`'s. A writer raises its flag,
//! waits for every slot to empty, and works alone; readers that find the
//! flag up step back and wait for it to fall.
//!
//! Not reentrant: calling `read()` again on a thread that already holds a
//! read guard deadlocks if a writer starts waiting in between, the same as
//! `std::sync::RwLock`. Nothing under a guard may take the same lock again.

use std::cell::{Cell, UnsafeCell};
use std::ops::{Deref, DerefMut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::{Relaxed, Release, SeqCst}};

const SLOTS: usize = 32;

#[repr(align(128))]
struct Slot(AtomicU32);

pub(crate) struct BrLock<T> {
    slots: [Slot; SLOTS],
    writing: AtomicBool,
    writers: Mutex<()>,
    data: UnsafeCell<T>,
}

// SAFETY: access to `data` follows the reader/writer protocol below.
unsafe impl<T: Send> Send for BrLock<T> {}
unsafe impl<T: Send + Sync> Sync for BrLock<T> {}

static NEXT: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static MINE: Cell<usize> = const { Cell::new(usize::MAX) };
}

fn my_slot() -> usize {
    MINE.with(|m| {
        let mut s = m.get();
        if s == usize::MAX {
            s = NEXT.fetch_add(1, Relaxed) % SLOTS;
            m.set(s);
        }
        s
    })
}

fn pause(spins: &mut u32) {
    if *spins < 64 {
        std::hint::spin_loop();
    } else {
        std::thread::yield_now();
    }
    *spins += 1;
}

impl<T> BrLock<T> {
    pub(crate) const fn new(data: T) -> Self {
        Self {
            slots: [const { Slot(AtomicU32::new(0)) }; SLOTS],
            writing: AtomicBool::new(false),
            writers: Mutex::new(()),
            data: UnsafeCell::new(data),
        }
    }

    pub(crate) fn read(&self) -> ReadGuard<'_, T> {
        let slot = &self.slots[my_slot()].0;
        let mut spins = 0;
        loop {
            slot.fetch_add(1, SeqCst);
            if !self.writing.load(SeqCst) {
                return ReadGuard { lock: self, slot };
            }
            slot.fetch_sub(1, SeqCst);
            while self.writing.load(SeqCst) {
                pause(&mut spins);
            }
        }
    }

    pub(crate) fn write(&self) -> WriteGuard<'_, T> {
        let held = self.writers.lock().unwrap_or_else(|e| e.into_inner());
        self.writing.store(true, SeqCst);
        for slot in &self.slots {
            let mut spins = 0;
            while slot.0.load(SeqCst) != 0 {
                pause(&mut spins);
            }
        }
        WriteGuard { lock: self, _held: held }
    }
}

pub(crate) struct ReadGuard<'a, T> {
    lock: &'a BrLock<T>,
    slot: &'a AtomicU32,
}

impl<T> Deref for ReadGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: a reader is counted and no writer works.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> Drop for ReadGuard<'_, T> {
    fn drop(&mut self) {
        self.slot.fetch_sub(1, Release);
    }
}

pub(crate) struct WriteGuard<'a, T> {
    lock: &'a BrLock<T>,
    _held: std::sync::MutexGuard<'a, ()>,
}

impl<T> Deref for WriteGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the writer works alone.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for WriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the writer works alone.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for WriteGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.writing.store(false, Release);
    }
}

