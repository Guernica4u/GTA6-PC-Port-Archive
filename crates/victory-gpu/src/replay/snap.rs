//! One frame written down: what its submissions run, what the card's
//! memory held at its start, and what the CPU put into memory both see
//! before each submission.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::gpu::{self, Seen, Worker};
use super::record::{
    At, Heap, MEMORY_ADDRESSES, MEMORY_ALL, MEMORY_MOST, MEMORY_SPAN, MEMORY_WINDOWS, Inside,
    Ours, Recorder, Res, edge_recorded, inside, lock, memory, not_recorded_calls, read,
};
use super::states::{COMMON, COPY_SOURCE, Change, States, UNORDERED_ACCESS};
use super::wire::{
    self, ALL, Cmd, Content, Delta, Loc, MISSING, NONE, Place, Slot, Va, ZERO, slot,
};

type Fault = Box<dyn std::error::Error + Send + Sync>;

/// A read-back buffer contents go through, and how many there are.
const STAGING: u64 = 256 << 20;
const STAGINGS: usize = 4;
/// The most of a buffer in one piece.
const PIECE: u64 = 32 << 20;
/// What the CPU changes is kept in units of.
const PAGE: usize = 4096;
/// What one thread compares at a time.
const CHUNK: usize = 1 << 20;
/// Frames waited, at the most, for one whose lists are all recorded.
const PATIENCE: u64 = 100;

#[derive(Default)]
enum Stage {
    #[default]
    Waiting,
    /// Lists are recorded, since this many presents.
    Armed(u64),
    Capturing(Box<Capture>),
    Done,
}

/// Where the recorder is.
#[derive(Default)]
pub struct Phase {
    presents: u64,
    stage: Stage,
    /// Submissions of this frame so far, and lists among them that were not
    /// recorded.
    submits: u32,
    missing: u32,
}

impl Phase {
    pub fn done(&self) -> bool {
        matches!(self.stage, Stage::Done)
    }
}

/// A submission to a queue other than the drawing one: its lists are recorded
/// with the drawing queue's (they are lists like any other), and the event says
/// on which queue they went and when, so a replay can send them there in the
/// frame's order.
pub(super) fn other_queue(r: &Recorder, queue: wire::Queue, lists: &[*mut std::ffi::c_void]) {
    if inside() {
        // The runtime sent this from inside one of our own capture hooks: it is
        // not the frame's work (and taking the lock would wait for itself).
        return;
    }
    let mut phase = lock(&r.submits);
    let _inside = Inside::new();
    let mut stage = match &mut phase.stage {
        Stage::Capturing(c) => Some(c),
        _ => None,
    };
    let Some(c) = stage.as_deref_mut() else {
        return;
    };
    let closed: Vec<Option<(Option<Arc<Vec<u8>>>, Arc<Vec<Change>>)>> = lists
        .iter()
        .map(|&p| r.list(p).and_then(|l| l.closed()))
        .collect();
    let _ours = Ours::new();
    if let Err(e) = c.other(r, queue, &closed) {
        drop(stage);
        stop(r, &mut phase, &*e);
        return;
    }
    let mut states = lock(&r.states);
    for change in closed.iter().flatten().flat_map(|c| c.1.iter()) {
        states.change(change);
    }
    states.decay();
}

/// A fence signal or a wait, with the queues it orders and the event it
/// happened after: the capture says when a replay's ordering depends on work
/// it may not have. Never waits for a capture's lock (the runtime calls the
/// hook from inside one when a submission is sent: taking it there waited for
/// itself — the load hang): the edges have a lock of their own, tried once.
pub(super) fn edge(r: &Recorder, queue: wire::Queue, wait: bool, fence: u32, value: u64) {
    if !edge_recorded(r.capturing.load(Ordering::Relaxed), inside()) {
        return;
    }
    let at = r.events.load(Ordering::Relaxed);
    match r.edges.try_lock() {
        Ok(mut all) => all.push(wire::Edge {
            at,
            wait: u8::from(wait),
            queue: queue.id,
            fence,
            value,
        }),
        Err(_) => {
            r.edges_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A submission to the drawing queue, made by `go`.
pub(super) fn submit(
    r: &Recorder,
    queue: &ID3D12CommandQueue,
    lists: &[*mut std::ffi::c_void],
    go: impl FnOnce(),
) {
    let mut phase = lock(&r.submits);
    let _inside = Inside::new();
    type Closed = (Option<Arc<Vec<u8>>>, Arc<Vec<Change>>);
    let closed: Vec<Option<Closed>> = lists
        .iter()
        .map(|&p| r.list(p).and_then(|l| l.closed()))
        .collect();
    phase.submits += 1;
    let whole = |c: &Option<Closed>| c.as_ref().is_some_and(|c| c.0.is_some());
    phase.missing += lists
        .iter()
        .zip(&closed)
        .filter(|(p, c)| !whole(c) && r.knows(**p))
        .count() as u32;
    if let Stage::Capturing(c) = &mut phase.stage {
        let commands: Vec<Option<Arc<Vec<u8>>>> = closed
            .iter()
            .map(|c| c.as_ref().and_then(|c| c.0.clone()))
            .collect();
        let _ours = Ours::new();
        if let Err(e) = c.submit(r, queue, &commands) {
            stop(r, &mut phase, &*e);
        }
    }
    go();
    let mut states = lock(&r.states);
    for change in closed.iter().flatten().flat_map(|c| c.1.iter()) {
        states.change(change);
    }
    states.decay();
}

/// The capture failed.
fn stop(r: &Recorder, phase: &mut Phase, e: &(dyn std::error::Error + Send + Sync)) {
    tracing::error!("frame recorder: the capture failed: {e}");
    r.capturing.store(false, Ordering::Relaxed);
    let _ = std::fs::write(r.folder.join("failed.txt"), e.to_string());
    phase.stage = Stage::Done;
    r.watching.store(false, Ordering::SeqCst);
    r.arm(false);
    let held = std::mem::take(&mut *lock(&r.held));
    drop(held);
}

pub(super) fn present(r: &Recorder, texture: &ID3D12Resource, state: u32) {
    let mut phase = lock(&r.submits);
    let _inside = Inside::new();
    phase.presents += 1;
    let presents = phase.presents;
    let (submits, missing) = (
        std::mem::take(&mut phase.submits),
        std::mem::take(&mut phase.missing),
    );
    let mut finished = None;
    match &mut phase.stage {
        Stage::Waiting => {
            let due = match r.settings.at {
                At::Seconds(s) => r.began.elapsed().as_secs_f64() >= s,
                At::Frame(f) => presents >= f,
                At::Trigger => false,
            };
            if due || r.settings.folder.join("go").exists() {
                tracing::info!(presents, "frame recorder: lists are recorded from now on");
                r.arm(true);
                phase.stage = Stage::Armed(presents);
            }
        }
        Stage::Armed(since) => {
            let waited = presents - *since;
            let whole = submits > 0 && missing == 0;
            if waited >= 2 && (whole || waited > PATIENCE) {
                if !whole {
                    r.problem("no frame was found whose lists were all recorded");
                }
                tracing::info!(
                    presents,
                    waited,
                    "frame recorder: the next frame is captured"
                );
                match Capture::new(r) {
                    Ok(c) => phase.stage = Stage::Capturing(Box::new(c)),
                    Err(e) => stop(r, &mut phase, &*e),
                }
            }
        }
        Stage::Capturing(c) if c.started => {
            let _ours = Ours::new();
            let done = c.present(r, texture, state).and_then(|()| {
                if c.frame < r.settings.frames {
                    return Ok(false);
                }
                c.finish(r)?;
                Ok(true)
            });
            match done {
                Ok(false) => {}
                Ok(true) => {
                    r.watching.store(false, Ordering::SeqCst);
                    r.arm(false);
                    if let Stage::Capturing(c) = std::mem::replace(&mut phase.stage, Stage::Done) {
                        finished = Some((c, std::mem::take(&mut *lock(&r.held))));
                    }
                }
                Err(e) => stop(r, &mut phase, &*e),
            }
        }
        // A frame without a submission: the next one.
        Stage::Capturing(_) | Stage::Done => {}
    }
    drop(phase);
    // What was kept alive goes without a lock held.
    drop(finished);
}

/// What a submission reads of buffers, by id: parts of them (copied from),
/// or all (read some other way).
#[derive(Default)]
struct Reads {
    all: HashSet<u32>,
    parts: HashMap<u32, Vec<(u64, u64)>>,
}

impl Reads {
    fn note(&mut self, cmds: &[Cmd]) {
        let (all, parts) = (&mut self.all, &mut self.parts);
        let mut whole = |va: &Va| {
            if let Va::At { res, .. } = va {
                all.insert(*res);
            }
        };
        for c in cmds {
            match c {
                Cmd::RootView { va, .. }
                | Cmd::IndexBuffer {
                    view: Some((va, _, _)),
                } => whole(va),
                Cmd::VertexBuffers {
                    views: Some(views), ..
                } => views.iter().for_each(|(va, _, _)| whole(va)),
                Cmd::Indirect { args, count, .. } => {
                    for res in [*args, *count] {
                        whole(&Va::At { res, offset: 0 });
                    }
                }
                Cmd::CopyResource { src, .. } => whole(&Va::At {
                    res: *src,
                    offset: 0,
                }),
                Cmd::CopyBuffer {
                    src, src_at, len, ..
                } => parts.entry(*src).or_default().push((*src_at, src_at + len)),
                Cmd::CopyTexture {
                    src:
                        Loc::Placed {
                            res,
                            offset,
                            size,
                            pitch,
                            ..
                        },
                    ..
                } => {
                    // At the most: compressed formats have fewer rows.
                    let len = u64::from(*pitch) * u64::from(size[1]) * u64::from(size[2].max(1));
                    parts.entry(*res).or_default().push((*offset, offset + len));
                }
                _ => {}
            }
        }
    }

    /// The whole pages read of a buffer of `size` bytes; `viewed` by a
    /// descriptor, all of it is.
    fn pages(&self, id: u32, size: usize, viewed: bool) -> Vec<(usize, usize)> {
        if viewed || self.all.contains(&id) {
            return vec![(0, size)];
        }
        let Some(parts) = self.parts.get(&id) else {
            return Vec::new();
        };
        let mut pages: Vec<(usize, usize)> = parts
            .iter()
            .map(|&(from, to)| {
                (
                    from as usize / PAGE * PAGE,
                    (to as usize).next_multiple_of(PAGE).min(size),
                )
            })
            .filter(|(from, to)| from < to)
            .collect();
        pages.sort_unstable();
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (from, to) in pages {
            match out.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => out.push((from, to)),
            }
        }
        out
    }
}

/// A buffer the CPU sees.
struct CpuBuffer {
    id: u32,
    /// Held by the recorder, not by this.
    res: std::mem::ManuallyDrop<ID3D12Resource>,
    /// Where it is read: its mapping, or the read-back copy of it.
    live: *const u8,
    /// The read-back buffer and the offset in it, for one that is slow to
    /// read.
    through: Option<(usize, u64)>,
    size: usize,
    /// What it held at the submission before (zeros before the first).
    kept: Vec<u8>,
}

// SAFETY: the mapping is of a buffer the struct holds.
unsafe impl Send for CpuBuffer {}
// SAFETY: as above; the mapping is only read.
unsafe impl Sync for CpuBuffer {}

struct Capture {
    worker: Worker,
    others: Vec<Worker>,
    started: bool,
    frame: u32,
    states: States,
    idle: HashSet<u32>,
    heaps: Vec<(Arc<Heap>, Vec<(u32, u32, Slot)>)>,
    contents: Vec<Content>,
    buffers: Vec<CpuBuffer>,
    known: HashSet<u32>,
    /// Resources descriptors name, or named during the frame.
    viewed: HashSet<u32>,
    /// Read-back buffers for the slow ones: the buffer, its mapping, size,
    /// and how much of it is taken.
    blocks: Vec<(ID3D12Resource, usize, u64, u64)>,
    deltas: File,
    delta_at: AtomicU64,
    lists: Vec<Arc<Vec<u8>>>,
    /// The kind of each list in [Self::lists] (D3D12_COMMAND_LIST_TYPE).
    list_kinds: Vec<i32>,
    submits: Vec<wire::Submit>,
    /// The frame's submissions in the order they were sent, with the queues
    /// of the work sent to queues other than the drawing one, and the fence
    /// signals and waits that order them.
    events: Vec<wire::Event>,
    /// Lists and submissions to queues other than the drawing one.
    other_lists: u32,
    other_submits: u32,
    presents: Vec<wire::Present>,
    present_file: File,
    present_at: u64,
    calls: Vec<(String, u64)>,
    /// The byte ranges the frame's clamp passes read from root views whose
    /// memory the capture has no object of, by that memory's address: what
    /// the card has to read for a replay to see the arguments the host's
    /// clamps saw. Taken when each submission is recorded (the job tables are
    /// current then).
    card_windows: BTreeMap<ClampSource, Vec<(u64, u64)>>,
    /// Clamp passes of such a root view whose job table could not be read.
    clamp_missing: u32,
    began: Instant,
    took: BTreeMap<&'static str, std::time::Duration>,
}

impl Capture {
    fn new(r: &Recorder) -> Result<Capture, Fault> {
        let _ours = Ours::new();
        // The folder is made at the start, with the shaders recorded since
        // in it: one deleted while the game runs (clearing old captures)
        // cannot be made again with them (2026-11-28: "path not found").
        if !r.folder.join("shaders.bin").is_file() {
            return Err(format!(
                "the capture's folder {} (or its shaders.bin) was deleted while the game ran: \
                 only `go` may be deleted between captures; start the game again",
                r.folder.display()
            )
            .into());
        }
        let device = r.device().ok_or("no device")?;
        let queues = lock(&r.queues).clone();
        let direct = queues
            .iter()
            .find(|q| q.1 == D3D12_COMMAND_LIST_TYPE_DIRECT.0)
            .ok_or("no drawing queue")?;
        let mut others = Vec::new();
        for (queue, _) in queues.iter().filter(|q| q.0 != direct.0) {
            others.push(Worker::new(&device, queue)?);
        }
        r.capturing.store(true, Ordering::Relaxed);
        r.events.store(0, Ordering::Relaxed);
        lock(&r.edges).clear();
        Ok(Capture {
            worker: Worker::new(&device, &direct.0)?,
            others,
            started: false,
            frame: 0,
            states: States::default(),
            idle: HashSet::new(),
            heaps: Vec::new(),
            contents: Vec::new(),
            buffers: Vec::new(),
            known: HashSet::new(),
            viewed: HashSet::new(),
            blocks: Vec::new(),
            deltas: File::create(r.folder.join("deltas.bin"))?,
            delta_at: AtomicU64::new(0),
            lists: Vec::new(),
            list_kinds: Vec::new(),
            submits: Vec::new(),
            events: Vec::new(),
            other_lists: 0,
            other_submits: 0,
            presents: Vec::new(),
            present_file: File::create(r.folder.join("present.bin"))?,
            present_at: 0,
            calls: not_recorded_calls(),
            card_windows: BTreeMap::new(),
            clamp_missing: 0,
            began: Instant::now(),
            took: BTreeMap::new(),
        })
    }

    fn timed<T>(
        &mut self,
        what: &'static str,
        f: impl FnOnce(&mut Self) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let began = Instant::now();
        let out = f(self);
        *self.took.entry(what).or_default() += began.elapsed();
        out
    }

    /// Before the first submission of the frame: what the card holds.
    fn start(&mut self, r: &Recorder) -> Result<(), Fault> {
        self.began = Instant::now();
        r.watching.store(true, Ordering::SeqCst);
        self.started = true;
        self.worker.idle()?;
        for w in &mut self.others {
            w.idle()?;
        }
        let mut all: Vec<Arc<Res>> = Vec::new();
        {
            let live = read(&r.resources);
            let mut held = lock(&r.held);
            for res in live.values().filter(|res| !res.late) {
                let object = res.object();
                // SAFETY: a live resource, or one whose end waits for the
                // lock held here (`Recorder::gone`): the count tells which.
                let count = unsafe {
                    (Interface::vtable(&*object)
                        .base__
                        .base__
                        .base__
                        .base__
                        .AddRef)(object.as_raw())
                };
                if count <= 1 {
                    // Dying: the reference does not bring it back, and
                    // giving it back would end it a second time.
                    continue;
                }
                // SAFETY: the reference just taken. (The count does not tell
                // all that are dying: `Recorder::gone` takes those out.)
                held.insert(res.id, unsafe { ID3D12Resource::from_raw(object.as_raw()) });
                all.push(res.clone());
            }
        }
        all.sort_by_key(|res| res.id);
        self.states = lock(&r.states).clone();
        self.idle = self.find_idle(&all);
        self.timed("contents of the card's memory", |c| c.snapshot(r, &all))?;
        Ok(())
    }

    /// Of placed resources that overlap, those that are not the one used
    /// last.
    fn find_idle(&self, all: &[Arc<Res>]) -> HashSet<u32> {
        let mut heaps: HashMap<u32, Vec<(u64, u64, u64, u32)>> = HashMap::new();
        for res in all {
            if let Place::Placed { heap, offset } = res.place {
                // SAFETY: a plain query.
                let info = unsafe {
                    self.worker
                        .device
                        .GetResourceAllocationInfo(0, &[gpu::to_desc(&res.desc)])
                };
                let size = if info.SizeInBytes == u64::MAX {
                    res.desc.width
                } else {
                    info.SizeInBytes
                };
                let used = self.states.used.get(&res.id).copied().unwrap_or(0);
                heaps
                    .entry(heap)
                    .or_default()
                    .push((used, offset, offset + size, res.id));
            }
        }
        let mut idle = HashSet::new();
        for (_, mut list) in heaps {
            list.sort_by(|a, b| b.cmp(a));
            let mut taken: BTreeMap<u64, u64> = BTreeMap::new();
            for (_, from, to, id) in list {
                let overlaps = taken
                    .range(..to)
                    .next_back()
                    .is_some_and(|(_, &end)| end > from);
                if overlaps {
                    idle.insert(id);
                } else {
                    taken.insert(from, to);
                }
            }
        }
        idle
    }

    fn snapshot(&mut self, r: &Recorder, all: &[Arc<Res>]) -> Result<(), Fault> {
        let device = self.worker.device.clone();
        let mut pieces: Vec<Piece> = Vec::new();
        for res in all.iter().filter(|res| res.seen == Seen::No) {
            if matches!(res.place, Place::BackBuffer {}) || self.idle.contains(&res.id) {
                continue;
            }
            if res.is_buffer() {
                // Of a reserved buffer only what has tiles: the arenas' pool
                // is 2 GB of addresses with a part of it mapped.
                let ranges = match &res.place {
                    Place::Reserved { .. } => {
                        let regions = lock(&r.tiles).get(&res.id).cloned().unwrap_or_default();
                        mapped_ranges(&regions, res.desc.width)
                    }
                    _ => vec![(0, res.desc.width)],
                };
                for (begin, length) in ranges {
                    let mut at = begin;
                    while at < begin + length {
                        let len = PIECE.min(begin + length - at);
                        pieces.push(Piece {
                            res: res.clone(),
                            first: at,
                            count: 1,
                            len,
                            at: 0,
                        });
                        at += len;
                    }
                }
                continue;
            }
            if res.desc.samples[0] > 1 {
                r.problem("contents of multisampled textures are not in the capture");
                continue;
            }
            let desc = gpu::to_desc(&res.desc);
            let (_, total) = gpu::footprints(&device, &desc, 0, res.subs);
            if total == u64::MAX {
                r.problem("contents of a texture without a copyable layout are not in the capture");
            } else if total <= STAGING {
                pieces.push(Piece {
                    res: res.clone(),
                    first: 0,
                    count: res.subs,
                    len: total,
                    at: 0,
                });
            } else {
                for sub in 0..res.subs {
                    let (_, len) = gpu::footprints(&device, &desc, sub, 1);
                    if len <= STAGING {
                        pieces.push(Piece {
                            res: res.clone(),
                            first: u64::from(sub),
                            count: 1,
                            len,
                            at: 0,
                        });
                    } else {
                        r.problem(
                            "contents of a texture level of over 256 MB are not in the capture",
                        );
                    }
                }
            }
        }
        // Into batches, one read-back buffer each.
        let mut batches: Vec<Vec<Piece>> = vec![Vec::new()];
        let mut at = 0u64;
        for mut p in pieces {
            at = at.next_multiple_of(512);
            if at + p.len > STAGING {
                batches.push(Vec::new());
                at = 0;
            }
            p.at = at;
            at += p.len;
            if let Some(b) = batches.last_mut() {
                b.push(p);
            }
        }
        let mut stagings = Vec::new();
        for _ in 0..STAGINGS.min(batches.len()) {
            stagings.push(gpu::buffer(
                &device,
                D3D12_HEAP_TYPE_READBACK,
                STAGING,
                D3D12_RESOURCE_FLAG_NONE,
            )?);
        }
        let file = File::create(r.folder.join("contents.bin"))?;
        let end = AtomicU64::new(0);
        let contents: std::sync::Mutex<Vec<Content>> = std::sync::Mutex::default();
        let failed: std::sync::Mutex<Option<std::io::Error>> = std::sync::Mutex::default();
        let (todo, work) = std::sync::mpsc::channel::<(usize, Vec<Piece>)>();
        let work = std::sync::Mutex::new(work);
        let (free, freed) = std::sync::mpsc::channel::<usize>();
        for i in 0..stagings.len() {
            free.send(i)?;
        }
        let maps: Vec<usize> = stagings.iter().map(|s| s.1 as usize).collect();
        std::thread::scope(|scope| -> Result<(), Fault> {
            for _ in 0..stagings.len() {
                let (work, free, maps, file, end, contents, failed) =
                    (&work, free.clone(), &maps, &file, &end, &contents, &failed);
                scope.spawn(move || {
                    loop {
                        let next = lock(work).recv();
                        let Ok((i, pieces)) = next else { break };
                        for p in pieces {
                            // SAFETY: inside the buffer's mapping; the copy
                            // into it has run.
                            let bytes = unsafe {
                                std::slice::from_raw_parts(
                                    (maps[i] + p.at as usize) as *const u8,
                                    p.len as usize,
                                )
                            };
                            let at = if zero(bytes) {
                                ZERO
                            } else {
                                end.fetch_add(p.len, Ordering::Relaxed)
                            };
                            if at != ZERO
                                && let Err(e) = write_at(file, bytes, at)
                            {
                                lock(failed).get_or_insert(e);
                            }
                            lock(contents).push(Content {
                                res: p.res.id,
                                first: p.first,
                                count: p.count,
                                len: p.len,
                                file: at,
                            });
                        }
                        let _ = free.send(i);
                    }
                });
            }
            // Moved in: the writers end when it goes.
            let todo = todo;
            for mut pieces in batches {
                {
                    let held = lock(&r.held);
                    pieces.retain(|p| held.contains_key(&p.res.id));
                }
                if pieces.is_empty() {
                    continue;
                }
                let i = freed.recv()?;
                let value = self
                    .worker
                    .send(|list| copy_out(&device, list, &self.states, &pieces, &stagings[i].0))?;
                self.worker.wait(value)?;
                todo.send((i, pieces))?;
            }
            Ok(())
        })?;
        if let Some(e) = lock(&failed).take() {
            return Err(e.into());
        }
        self.contents = contents.into_inner().unwrap_or_else(|e| e.into_inner());
        Ok(())
    }

    /// Buffers the CPU sees that were not known yet.
    fn new_buffers(&mut self, r: &Recorder) -> Result<(), Fault> {
        let fresh: Vec<Arc<Res>> = read(&r.resources)
            .values()
            .filter(|res| {
                matches!(res.seen, Seen::Cached | Seen::Combined) && !self.known.contains(&res.id)
            })
            .cloned()
            .collect();
        for res in fresh {
            self.known.insert(res.id);
            if !res.is_buffer() {
                r.problem("contents of textures in memory the CPU sees are not in the capture");
                continue;
            }
            // Those alive at the start are held, those made since too; what
            // is not is dying.
            if !lock(&r.held).contains_key(&res.id) {
                continue;
            }
            let object = res.object();
            let size = res.desc.width as usize;
            let (live, through) = if res.seen == Seen::Cached {
                let mut data = std::ptr::null_mut();
                // SAFETY: a live buffer in memory the CPU sees.
                unsafe { object.Map(0, None, Some(&mut data))? };
                (data.cast::<u8>().cast_const(), None)
            } else {
                let room = self.blocks.iter().position(|b| b.3 + size as u64 <= b.2);
                let i = match room {
                    Some(i) => i,
                    None => {
                        let len = STAGING.max(size as u64);
                        let (b, data) = gpu::buffer(
                            &self.worker.device,
                            D3D12_HEAP_TYPE_READBACK,
                            len,
                            D3D12_RESOURCE_FLAG_NONE,
                        )?;
                        self.blocks.push((b, data as usize, len, 0));
                        self.blocks.len() - 1
                    }
                };
                let b = &mut self.blocks[i];
                let at = b.3;
                b.3 = (at + size as u64).next_multiple_of(256);
                ((b.1 + at as usize) as *const u8, Some((i, at)))
            };
            self.buffers.push(CpuBuffer {
                id: res.id,
                res: object,
                live,
                through,
                size,
                kept: vec![0; size],
            });
        }
        Ok(())
    }

    /// What changed in the buffers the CPU sees, of what a submission reads
    /// of them, since they were last looked at (the first time: what is not
    /// zero).
    fn changed(&mut self, r: &Recorder, reads: &Reads) -> Result<Vec<Delta>, Fault> {
        self.new_buffers(r)?;
        {
            let held = lock(&r.held);
            self.buffers.retain(|b| held.contains_key(&b.id));
        }
        let parts: Vec<(usize, usize, usize)> = self
            .buffers
            .iter()
            .enumerate()
            .flat_map(|(i, b)| {
                reads
                    .pages(b.id, b.size, self.viewed.contains(&b.id))
                    .into_iter()
                    .map(move |(from, to)| (i, from, to))
            })
            .collect();
        if parts.iter().any(|p| self.buffers[p.0].through.is_some()) {
            let (buffers, blocks) = (&self.buffers, &self.blocks);
            self.worker.run(|list| {
                for &(i, from, to) in &parts {
                    let b = &buffers[i];
                    if let Some((block, at)) = b.through {
                        // SAFETY: an open list and live buffers.
                        unsafe {
                            list.CopyBufferRegion(
                                &blocks[block].0,
                                at + from as u64,
                                &*b.res,
                                from as u64,
                                (to - from) as u64,
                            )
                        };
                    }
                }
            })?;
        }
        let chunks: Vec<(usize, usize, usize)> = parts
            .iter()
            .flat_map(|&(i, from, to)| {
                (from..to)
                    .step_by(CHUNK)
                    .map(move |at| (i, at, CHUNK.min(to - at)))
            })
            .collect();
        // Each chunk is one thread's; threads share what is kept by parts.
        struct Kept(*mut u8);
        // SAFETY: parts of it are used by one thread each.
        unsafe impl Sync for Kept {}
        let kept: Vec<Kept> = self
            .buffers
            .iter_mut()
            .map(|b| Kept(b.kept.as_mut_ptr()))
            .collect();
        let next = AtomicUsize::new(0);
        let out: std::sync::Mutex<Vec<Delta>> = std::sync::Mutex::default();
        let failed: std::sync::Mutex<Option<std::io::Error>> = std::sync::Mutex::default();
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get() / 2)
            .clamp(1, 16)
            .min(chunks.len().max(1));
        let (buffers, file, end) = (&self.buffers, &self.deltas, &self.delta_at);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(b, at, len)) = chunks.get(i) else {
                            break;
                        };
                        // SAFETY: a chunk of the buffer's memory (it may
                        // change meanwhile: what is kept is what was read)
                        // and of what is kept, which no other thread has.
                        let runs = unsafe {
                            changed_runs(buffers[b].live.add(at), kept[b].0.add(at), len)
                        };
                        for (from, to) in runs {
                            // SAFETY: as above.
                            let bytes = unsafe {
                                std::slice::from_raw_parts(kept[b].0.add(at + from), to - from)
                            };
                            let file_at = end.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                            if let Err(e) = write_at(file, bytes, file_at) {
                                lock(&failed).get_or_insert(e);
                            }
                            mine.push(Delta {
                                res: buffers[b].id,
                                at: (at + from) as u64,
                                len: bytes.len() as u64,
                                file: file_at,
                            });
                        }
                    }
                    lock(&out).extend(mine);
                });
            }
        });
        if let Some(e) = lock(&failed).take() {
            return Err(e.into());
        }
        let mut out = out.into_inner().unwrap_or_else(|e| e.into_inner());
        out.sort_by_key(|d| (d.res, d.at));
        Ok(out)
    }

    fn submit(
        &mut self,
        r: &Recorder,
        _queue: &ID3D12CommandQueue,
        lists: &[Option<Arc<Vec<u8>>>],
    ) -> Result<(), Fault> {
        let first = !self.started;
        if first {
            self.start(r)?;
        } else {
            self.timed("waiting for the card", |c| Ok(c.worker.idle()?))?;
        }
        // Descriptors first: what they name is looked at below.
        let mut written = std::mem::take(&mut *lock(&r.writes));
        let mut views = Vec::new();
        if first {
            let heaps: Vec<Arc<Heap>> = read(&r.descriptors).visible().cloned().collect();
            for h in heaps {
                let runs = runs_of(r, &h.all());
                self.viewed
                    .extend(runs.iter().flat_map(|(_, _, s)| [s.res, s.counter]));
                self.heaps.push((h, runs));
            }
        } else {
            written.sort_unstable();
            let mut seen = HashSet::new();
            for (heap, at, n) in written {
                let h = match self.heaps.iter().find(|(h, _)| h.id == heap) {
                    Some((h, _)) => h.clone(),
                    None => {
                        let found = read(&r.descriptors)
                            .visible()
                            .find(|h| h.id == heap)
                            .cloned();
                        let Some(h) = found else { continue };
                        self.heaps.push((h.clone(), Vec::new()));
                        h
                    }
                };
                for i in at..at + n {
                    if seen.insert((heap, i)) {
                        let s = resolved(r, h.get(i));
                        self.viewed.extend([s.res, s.counter]);
                        views.push((heap, i, s));
                    }
                }
            }
        }
        let mut reads = Reads::default();
        for l in lists.iter().flatten() {
            reads.note(&Cmd::all(l)?);
        }
        let deltas = self.timed("what the CPU changed", |c| c.changed(r, &reads))?;
        // What the clamps of these lists read out of root views of memory the
        // capture has no object of: taken now, while their job tables are
        // still the ones the lists were recorded with.
        {
            let arc_lists: Vec<Arc<Vec<u8>>> = lists.iter().flatten().cloned().collect();
            let (found, missing) = clamp_ranges(&arc_lists, r, &mut self.worker);
            self.clamp_missing += missing;
            for (address, ranges) in found {
                self.card_windows.entry(address).or_default().extend(ranges);
            }
        }
        let mut numbers = Vec::new();
        for l in lists {
            numbers.push(match l {
                None => {
                    r.problem(
                        "a list was submitted that was not recorded whole: its work is missing",
                    );
                    MISSING
                }
                Some(commands) => self.list_number(D3D12_COMMAND_LIST_TYPE_DIRECT.0, commands),
            });
        }
        r.events.fetch_add(1, Ordering::Relaxed);
        self.events.push(wire::Event::Draw {
            submit: self.submits.len() as u32,
        });
        self.submits.push(wire::Submit {
            frame: self.frame,
            lists: numbers,
            deltas,
            views,
        });
        Ok(())
    }

    /// The number of `commands` among the frame's lists, recorded as one of
    /// `kind` the first time it is met: a list is one command list on the
    /// card, whichever queue it is sent to.
    fn list_number(&mut self, kind: i32, commands: &Arc<Vec<u8>>) -> u32 {
        match self
            .lists
            .iter()
            .position(|have| Arc::ptr_eq(have, commands))
        {
            Some(i) => i as u32,
            None => {
                self.lists.push(commands.clone());
                self.list_kinds.push(kind);
                self.lists.len() as u32 - 1
            }
        }
    }

    /// A submission to a queue other than the drawing one: its lists, numbered
    /// like the drawing queue's, and the event in the frame's order.
    fn other(
        &mut self,
        r: &Recorder,
        queue: wire::Queue,
        lists: &[Option<(Option<Arc<Vec<u8>>>, Arc<Vec<Change>>)>],
    ) -> Result<(), Fault> {
        let mut numbers = Vec::new();
        for l in lists {
            numbers.push(match l {
                None => {
                    r.problem(
                        "a list sent to another queue was not recorded whole: its work is missing",
                    );
                    MISSING
                }
                Some((Some(commands), _)) => self.list_number(queue.kind, commands),
                Some((None, _)) => {
                    r.problem(
                        "a list sent to another queue was not recorded whole: its work is missing",
                    );
                    MISSING
                }
            });
        }
        self.other_lists += lists.len() as u32;
        self.other_submits += 1;
        r.events.fetch_add(1, Ordering::Relaxed);
        self.events.push(wire::Event::Other {
            queue: queue.id,
            frame: self.frame,
            lists: numbers,
        });
        Ok(())
    }


    fn present(&mut self, r: &Recorder, texture: &ID3D12Resource, state: u32) -> Result<(), Fault> {
        self.worker.idle()?;
        // SAFETY: a live texture.
        let desc = unsafe { texture.GetDesc() };
        let (f, total) = gpu::footprints(&self.worker.device, &desc, 0, 1);
        let (back, data) = gpu::buffer(
            &self.worker.device,
            D3D12_HEAP_TYPE_READBACK,
            total,
            D3D12_RESOURCE_FLAG_NONE,
        )?;
        self.worker
            .run(|list| read_sub(list, texture, 0, state, &back, f[0]))?;
        // SAFETY: the buffer's mapping; the copy into it has run.
        let bytes = unsafe { std::slice::from_raw_parts(data, total as usize) };
        write_at(&self.present_file, bytes, self.present_at)?;
        let id = r.resource(texture.as_raw());
        let (width, height, pitch) = (desc.Width as u32, desc.Height, f[0].Footprint.RowPitch);
        self.presents.push(wire::Present {
            submits: self.submits.len() as u32,
            res: id,
            width,
            height,
            format: desc.Format.0,
            pitch,
            file: self.present_at,
        });
        self.present_at += total;
        match gpu::rgb(width, height, pitch, desc.Format.0, bytes) {
            Some(rgb) => std::fs::write(
                r.folder.join(format!("frame-{}.png", self.frame)),
                crate::capture::png(width, height, &rgb),
            )?,
            None => r.problem("the presented format is not shown in a PNG"),
        }
        self.frame += 1;
        Ok(())
    }

    /// Writes `frame.bin`.
    fn finish(&mut self, r: &Recorder) -> Result<(), Fault> {
        let mut resources: Vec<wire::Resource> = Vec::new();
        {
            let names = lock(&r.names);
            let tiles = lock(&r.tiles);
            for res in read(&r.resources).values() {
                let state = match (res.is_buffer(), res.late) {
                    (true, _) => vec![COMMON],
                    (_, true) => vec![res.made_in as u32],
                    _ => self.states.get(res.id).unwrap_or(vec![COMMON]),
                };
                // A reserved resource with the tiles mapped into it by now.
                let place = match &res.place {
                    Place::Reserved { .. } => Place::Reserved {
                        regions: tiles.get(&res.id).cloned().unwrap_or_default(),
                    },
                    other => other.clone(),
                };
                resources.push(wire::Resource {
                    id: res.id,
                    place,
                    desc: res.desc.clone(),
                    made_in: res.made_in,
                    clear: res.clear,
                    state,
                    idle: self.idle.contains(&res.id),
                    late: res.late,
                    name: names.get(&res.id).cloned().unwrap_or_default(),
                });
            }
        }
        resources.sort_by_key(|res| res.id);
        let mut heaps: Vec<wire::Heap> = {
            let all = lock(&r.heaps);
            let used: HashSet<u32> = resources
                .iter()
                .filter_map(|res| {
                    if let Place::Placed { heap, .. } = res.place {
                        Some(heap)
                    } else {
                        None
                    }
                })
                .collect();
            used.iter().filter_map(|id| all.get(id).cloned()).collect()
        };
        heaps.sort_by_key(|h| h.id);
        // What the lists name.
        let (mut psos, mut roots, mut signatures, mut queries) = (
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        );
        for l in &self.lists {
            for c in Cmd::all(l)? {
                match c {
                    Cmd::Pipeline { pso } => _ = psos.insert(pso),
                    Cmd::RootSignature { root, .. } => _ = roots.insert(root),
                    Cmd::Indirect { signature, .. } => _ = signatures.insert(signature),
                    Cmd::BeginQuery { heap, .. }
                    | Cmd::EndQuery { heap, .. }
                    | Cmd::ResolveQuery { heap, .. } => _ = queries.insert(heap),
                    _ => {}
                }
            }
        }
        let pipelines: Vec<wire::Pipeline> = {
            let all = lock(&r.pipelines);
            let names = lock(&r.names);
            let mut out: Vec<wire::Pipeline> = psos
                .iter()
                .filter_map(|id| {
                    let parts = all.get(id)?;
                    Some(wire::Pipeline {
                        id: *id,
                        parts: parts.to_vec(),
                        name: names.get(id).cloned().unwrap_or_default(),
                    })
                })
                .collect();
            out.sort_by_key(|p| p.id);
            out
        };
        roots.extend(pipelines.iter().flat_map(|p| &p.parts).filter_map(|p| {
            if let wire::Part::Root { root } = p {
                Some(*root)
            } else {
                None
            }
        }));
        let signatures: Vec<wire::Signature> = {
            let all = lock(&r.signatures);
            signatures
                .iter()
                .filter_map(|id| all.get(id).cloned())
                .collect()
        };
        roots.extend(signatures.iter().map(|s| s.root));
        roots.remove(&NONE);
        let roots: Vec<(u32, wire::Blob)> = {
            let all = lock(&r.roots);
            roots
                .iter()
                .filter_map(|id| Some((*id, wire::Blob(all.get(id)?.to_vec()))))
                .collect()
        };
        for ((what, before), (_, now)) in self.calls.iter().zip(not_recorded_calls()) {
            if now > *before {
                r.problem_times(what, now - before);
            }
        }
        let (adapter, vendor, device) = gpu::adapter(&self.worker.device);
        let mut notes = r.problems();
        let bytes: u64 = self
            .contents
            .iter()
            .filter(|c| c.file != ZERO)
            .map(|c| c.len)
            .sum();
        notes.push(format!(
            "{} submissions, {} lists ({} on {} submissions to queues other than the drawing one), {} resources, {} pipelines; {} MB of the card's memory, {} MB of changes by the CPU; {:.1} s: {}",
            self.submits.len(),
            self.lists.len(),
            self.other_lists,
            self.other_submits,
            resources.len(),
            pipelines.len(),
            bytes >> 20,
            self.delta_at.load(Ordering::Relaxed) >> 20,
            self.began.elapsed().as_secs_f64(),
            self.took.iter().map(|(what, d)| format!("{what} {:.1} s", d.as_secs_f64())).collect::<Vec<_>>().join(", ")
        ));
        r.capturing.store(false, Ordering::Relaxed);
        let edges = std::mem::take(&mut *lock(&r.edges));
        let dropped = r.edges_dropped.swap(0, Ordering::Relaxed);
        let incomplete = wire::waits_without_signal(&edges);
        if incomplete > 0 {
            notes.push(format!(
                "the frame waits {incomplete} times on work this capture does not have (a queue signals a fence value before the capture starts, or its lists were not recorded): those waits are in the frame's edges but not its work"
            ));
        }
        if dropped > 0 {
            notes.push(format!(
                "{dropped} fence signals or waits of the frame were not taken (the capture was busy): the ordering they stood for is not in the frame"
            ));
        }
        let memory_began = Instant::now();
        if self.clamp_missing > 0 {
            notes.push(format!(
                "{} clamp passes of a root view of unknown memory had no job table to say what they read: the start of the memory was taken instead",
                self.clamp_missing
            ));
        }
        let windows = std::mem::take(&mut self.card_windows);
        let (memory_views, root_memories) =
            root_view_memory(&self.lists, r, &mut self.worker, windows, &self.idle, &mut notes);
        if !root_memories.is_empty() {
            wire::Views { roots: root_memories }
                .write(&r.folder.join("views.bin"))
                .map_err(|e| -> Fault { Box::new(e) })?;
        }
        *self
            .took
            .entry("memory behind unknown root views")
            .or_default() += memory_began.elapsed();
        for n in &notes {
            tracing::info!("frame recorder: {n}");
        }
        let frame = wire::Frame {
            adapter,
            vendor,
            device,
            notes: notes.clone(),
            heaps,
            resources,
            roots,
            codes: lock(&r.codes).all.clone(),
            pipelines,
            signatures,
            descriptor_heaps: self
                .heaps
                .iter()
                .map(|(h, runs)| wire::DescriptorHeap {
                    id: h.id,
                    kind: h.kind,
                    count: h.count,
                    flags: h.flags,
                    runs: runs.clone(),
                })
                .collect(),
            query_heaps: {
                let all = lock(&r.queries);
                queries
                    .iter()
                    .filter_map(|id| all.get(id).cloned())
                    .collect()
            },
            lists: self
                .lists
                .iter()
                .zip(&self.list_kinds)
                .map(|(l, kind)| wire::List {
                    kind: *kind,
                    commands: wire::Blob(l.to_vec()),
                })
                .collect(),
            submits: std::mem::take(&mut self.submits),
            contents: std::mem::take(&mut self.contents),
            presents: std::mem::take(&mut self.presents),
            memory_views: wire::MemoryViews(memory_views),
            queues: lock(&r.queues_seen).clone(),
            events: std::mem::take(&mut self.events),
            edges,
        };
        frame.write(&r.folder.join("frame.bin"))?;
        std::fs::write(r.folder.join("notes.txt"), notes.join("\n"))?;
        tracing::info!(folder = %r.folder.display(), "frame recorder: the frame is captured");
        Ok(())
    }
}

/// A part of a resource in a read-back buffer, `at` bytes in.
struct Piece {
    res: Arc<Res>,
    first: u64,
    count: u32,
    len: u64,
    at: u64,
}

/// Records the copies of `pieces` into `to`. Textures are moved to a state
/// they can be copied from and back.
fn copy_out(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    states: &States,
    pieces: &[Piece],
    to: &ID3D12Resource,
) {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for p in pieces.iter().filter(|p| !p.res.is_buffer()) {
        if !seen.insert(p.res.id) {
            continue;
        }
        let from = states.get(p.res.id).unwrap_or(vec![COMMON]);
        // From the common state a texture is promoted by the copy.
        let to: Vec<u32> = from
            .iter()
            .map(|&s| {
                if s == COMMON || s & COPY_SOURCE != 0 {
                    s
                } else {
                    COPY_SOURCE
                }
            })
            .collect();
        gpu::moves(&p.res.object(), &from, &to, &mut before);
        gpu::moves(&p.res.object(), &to, &from, &mut after);
    }
    // SAFETY: an open list; live resources.
    unsafe {
        if !before.is_empty() {
            list.ResourceBarrier(&before);
        }
        for p in pieces {
            let object = p.res.object();
            if p.res.is_buffer() {
                list.CopyBufferRegion(to, p.at, &*object, p.first, p.len);
                continue;
            }
            let (all, _) =
                gpu::footprints(device, &gpu::to_desc(&p.res.desc), p.first as u32, p.count);
            for (i, mut f) in all.into_iter().enumerate() {
                f.Offset += p.at;
                list.CopyTextureRegion(
                    &gpu::placed_location(to, f),
                    0,
                    0,
                    0,
                    &gpu::sub_location(&object, p.first as u32 + i as u32),
                    None,
                );
            }
        }
        if !after.is_empty() {
            list.ResourceBarrier(&after);
        }
    }
}

/// Records the copy of a texture's subresource, in `state`, into `to`.
pub fn read_sub(
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
    sub: u32,
    state: u32,
    to: &ID3D12Resource,
    f: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) {
    let there = state == COMMON || state & COPY_SOURCE != 0;
    // SAFETY: an open list; live resources.
    unsafe {
        if !there {
            list.ResourceBarrier(&[gpu::transition(texture, ALL, state, COPY_SOURCE)]);
        }
        list.CopyTextureRegion(
            &gpu::placed_location(to, f),
            0,
            0,
            0,
            &gpu::sub_location(texture, sub),
            None,
        );
        if !there {
            list.ResourceBarrier(&[gpu::transition(texture, ALL, COPY_SOURCE, state)]);
        }
    }
}

/// A slot as it goes into the file: a constant buffer view's address as
/// buffer and offset.
fn resolved(r: &Recorder, mut s: Slot) -> Slot {
    let kind = i32::from_le_bytes([s.desc[4], s.desc[5], s.desc[6], s.desc[7]]);
    if s.kind == slot::SRV
        && s.described != 0
        && kind == D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE.0
    {
        r.problem("views of acceleration structures are null in the capture");
        return Slot {
            kind: slot::SRV,
            ..Slot::EMPTY
        };
    }
    if s.kind == slot::CBV && s.described != 0 {
        match r.va(s.address()) {
            Va::At { res, offset } => {
                s.res = res;
                s.set_address(offset);
            }
            Va::Null {} => {}
            Va::Unknown { .. } => {
                // Its buffer is gone: nothing may read it.
                s = Slot {
                    kind: slot::CBV,
                    ..Slot::EMPTY
                };
            }
        }
    }
    s
}

/// The slots as runs of equal ones, empty ones left out.
fn runs_of(r: &Recorder, all: &[Slot]) -> Vec<(u32, u32, Slot)> {
    let mut runs: Vec<(u32, u32, Slot)> = Vec::new();
    for (i, s) in all.iter().enumerate() {
        if s.kind == slot::EMPTY {
            continue;
        }
        match runs.last_mut() {
            Some((first, n, same)) if *first + *n == i as u32 && same == s => *n += 1,
            _ => runs.push((i as u32, 1, *s)),
        }
    }
    for run in &mut runs {
        run.2 = resolved(r, run.2);
    }
    runs
}

/// Whether all bytes are zero.
fn zero(bytes: &[u8]) -> bool {
    // SAFETY: any bytes are a number.
    let (a, b, c) = unsafe { bytes.align_to::<u128>() };
    a.iter().chain(c).all(|&x| x == 0) && b.iter().all(|&x| x == 0)
}

fn write_at(file: &File, mut bytes: &[u8], mut at: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let n = file.seek_write(bytes, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[n..];
        at += n as u64;
    }
    Ok(())
}

/// The addresses of the root views of the lists' commands that name no buffer
/// the capture knows ([`Va::Unknown`]), and how many views name each.
fn unknown_root_views(lists: &[Arc<Vec<u8>>]) -> BTreeMap<u64, u64> {
    let mut addresses: BTreeMap<u64, u64> = BTreeMap::new();
    for l in lists {
        let Ok(all) = Cmd::all(l) else { continue };
        for c in all {
            if let Cmd::RootView {
                va: Va::Unknown { address },
                ..
            } = c
            {
                *addresses.entry(address).or_default() += 1;
            }
        }
    }
    addresses
}

/// The shader of our read-back: 4-byte words from the GPU address bound as a
/// root SRV to the unordered-access buffer bound as a root UAV, 64 threads a
/// group, one word each. The same way the host's argument clamp reads an
/// address whose buffer it knows no object of; a capture uses it for the
/// root views whose memory is the card's, which this process cannot read.
const READ_SOURCE: &str = r#"
#define RS "RootFlags(0), RootConstants(num32BitConstants=1, b0), SRV(t0), UAV(u0)"
cbuffer Words : register(b0) { uint words; }
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i < words) {
        dst.Store(i * 4, src.Load(i * 4));
    }
}
"#;

/// Our read-back's root signature and pipeline, made once.
struct ReadPass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

/// The read-back pass on `device`, made at the first read.
fn read_pass(device: &ID3D12Device) -> Option<&'static ReadPass> {
    static PASS: std::sync::OnceLock<Option<ReadPass>> = std::sync::OnceLock::new();
    PASS.get_or_init(|| {
        let _ours = Ours::new();
        match make_read_pass(device) {
            Ok(pass) => Some(pass),
            Err(e) => {
                tracing::warn!(error = %e, "no read-back pass for memory the CPU cannot read");
                None
            }
        }
    })
    .as_ref()
}

fn make_read_pass(device: &ID3D12Device) -> windows::core::Result<ReadPass> {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::core::s;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            READ_SOURCE.as_ptr().cast(),
            READ_SOURCE.len(),
            s!("read"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    compiled?;
    let code = code.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: the blob's own bytes; the root signature is inside the shader.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        })?;
        Ok(ReadPass { root, pso })
    }
}

/// `len` bytes (a multiple of 4) at `address` of the card's memory, copied by
/// the card into a read-back buffer and read here: what a capture does for the
/// root views of memory the CPU cannot read. `None` if the pass cannot be made
/// or the card is lost; the card's own error of a lost read is the caller's
/// note.
fn read_with_the_card(worker: &mut Worker, address: u64, len: u64) -> Option<Vec<u8>> {
    let _ours = Ours::new();
    let device = worker.device.clone();
    let pass = read_pass(&device)?;
    let (uav, _) = gpu::buffer(
        &device,
        D3D12_HEAP_TYPE_DEFAULT,
        len,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    )
    .ok()?;
    let (back, data) = gpu::buffer(&device, D3D12_HEAP_TYPE_READBACK, len, D3D12_RESOURCE_FLAG_NONE).ok()?;
    // SAFETY: a live buffer.
    let uav_va = unsafe { uav.GetGPUVirtualAddress() };
    if uav_va == 0 {
        return None;
    }
    let words = len / 4;
    let groups = u32::try_from(words.div_ceil(64)).ok()?;
    let words = u32::try_from(words).ok()?;
    // SAFETY: an open list; live buffers (the mapping is of `back`, mapped
    // already, and the copy into it has run when `run` returns).
    let ran = worker.run(|list| unsafe {
        list.ResourceBarrier(&[gpu::transition(&uav, ALL, COMMON, UNORDERED_ACCESS)]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pso);
        list.SetComputeRoot32BitConstants(0, 1, (&raw const words).cast(), 0);
        list.SetComputeRootShaderResourceView(1, address);
        list.SetComputeRootUnorderedAccessView(2, uav_va);
        list.Dispatch(groups, 1, 1);
        list.ResourceBarrier(&[gpu::transition(&uav, ALL, UNORDERED_ACCESS, COPY_SOURCE)]);
        list.CopyBufferRegion(&back, 0, &uav, 0, len);
    });
    if ran.is_err() {
        return None;
    }
    // SAFETY: the read-back mapping, `len` bytes, the copy into it has run.
    Some(unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec())
}

/// What the capture knows of an address whose buffer it did not record: the
/// recorded buffer or heap it lies in (if any), the nearest recorded buffers,
/// and the buffer that died there (if one did): the note of a capture says it,
/// so a replay's remaining zeros can be traced to what they should have been.
fn describe_address(r: &Recorder, address: u64) -> String {
    let mut parts = Vec::new();
    match r.covering_buffer(address) {
        Some((id, offset, size, name)) => parts.push(format!(
            "in recorded buffer {id} '{}' at +{offset:#x} of 0x{size:x}",
            short(&name)
        )),
        None => parts.push("in no recorded buffer".to_owned()),
    }
    match r.heap_of_address(address) {
        Some((heap, base, size)) => {
            parts.push(format!("in recorded heap {heap} 0x{base:x}+0x{size:x}"))
        }
        None => parts.push("in no recorded heap".to_owned()),
    }
    let nearest = r.nearest_buffers(address);
    if !nearest.is_empty() {
        let said = nearest
            .iter()
            .map(|(start, size, id, name)| {
                let (what, by) = if *start < address {
                    ("below", address - start)
                } else {
                    ("above", start - address)
                };
                format!("{start:#x} res {id} '{}' 0x{size:x} ({by:#x} {what})", short(name))
            })
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("nearest: {said}"));
    }
    match r.dead_buffer(address) {
        Some((va, size, id, name)) => parts.push(format!(
            "a buffer that died: {id} '{}' 0x{va:x}+0x{size:x}",
            short(&name)
        )),
        None => parts.push("no buffer that died".to_owned()),
    }
    parts.join("; ")
}

/// A name for a note: at most 60 characters.
fn short(name: &str) -> String {
    if name.chars().count() <= 60 {
        return name.to_owned();
    }
    name.chars().take(60).collect::<String>() + "…"
}

/// A record of an indirect argument `kind` (PC numbering), in bytes: the same
/// table `crate::indirect::min_stride` has.
fn record_bytes(kind: u32) -> Option<u64> {
    match kind {
        0 => Some(16),
        1 => Some(20),
        2 | 10 => Some(12),
        _ => None,
    }
}

/// `len` bytes of a buffer the recorder keeps alive, copied down by the card
/// (a job table in upload memory is what the CPU wrote: the card sees it).
/// `None` if the card is lost.
fn read_buffer_with_the_card(
    worker: &mut Worker,
    buffer: &ID3D12Resource,
    offset: u64,
    len: u64,
) -> Option<Vec<u8>> {
    let _ours = Ours::new();
    let device = worker.device.clone();
    let (back, data) =
        gpu::buffer(&device, D3D12_HEAP_TYPE_READBACK, len, D3D12_RESOURCE_FLAG_NONE).ok()?;
    let ran = worker.run(|list| {
        // SAFETY: an open list; both buffers are live (the read-back mapping
        // has the copy when `run` returns).
        unsafe { list.CopyBufferRegion(&back, 0, buffer, offset, len) };
    });
    if ran.is_err() {
        return None;
    }
    // SAFETY: the read-back mapping, `len` bytes, the copy has run.
    Some(unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec())
}

/// The jobs of a batched clamp's job table, at most `jobs` of them:
/// `(source, kind, offset)` — the source the record is read from, its kind (PC
/// numbering) and the byte offset of the record in that source's buffer.
/// Each job is 16 bytes from byte 16 on: `<source, kind, words, times>`, then
/// the offset, then the place in the scratch buffer, then nothing.
fn table_jobs(table: &[u8], jobs: u64) -> Vec<(usize, u32, u64)> {
    let count = table
        .get(..4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .unwrap_or(0) as u64;
    let mut out = Vec::new();
    for k in 0..count.min(jobs) {
        let at = 16 + 16 * k as usize;
        let Some(entry) = table.get(at..at + 16) else {
            break;
        };
        let job = u32::from_le_bytes(entry[..4].try_into().unwrap_or_default());
        let offset = u64::from(u32::from_le_bytes(
            entry[4..8].try_into().unwrap_or_default(),
        ));
        out.push(((job & 0xf) as usize, (job >> 4) & 0xf, offset));
    }
    out
}

/// A root view a clamp pass reads its records from, by what a replay knows of
/// it: a recorded buffer and the offset into it the view names (a replay's own
/// buffer of that resource is elsewhere, so the capture has to say where it
/// read), or memory no buffer was known for (its bare address).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ClampSource {
    Root { res: u32, offset: u64 },
    Va(u64),
}

/// The clamp source a root view names.
fn clamp_source(va: &Va) -> Option<ClampSource> {
    match va {
        Va::At { res, offset } => Some(ClampSource::Root {
            res: *res,
            offset: *offset,
        }),
        Va::Unknown { address } => Some(ClampSource::Va(*address)),
        Va::Null {} => None,
    }
}

/// The byte ranges a clamp pass reads out of each of its source root views:
/// the offsets and lengths of its records, taken from the pass's own
/// arguments. The batched clamp names them in a job table (`<index, kind,
/// times>`, `<offset>`, ...) in memory the CPU sees; the single clamp has them
/// in its root constants. Called when a submission is recorded: the tables are
/// the ones its lists were recorded with then. Source views no job names read
/// nothing, so they have no ranges (and the replay may bind them freely).
fn clamp_ranges(
    lists: &[Arc<Vec<u8>>],
    r: &Recorder,
    worker: &mut Worker,
) -> (BTreeMap<ClampSource, Vec<(u64, u64)>>, u32) {
    let mut out: BTreeMap<ClampSource, Vec<(u64, u64)>> = BTreeMap::new();
    let mut missing = 0u32;
    for l in lists {
        let Ok(cmds) = Cmd::all(l) else { continue };
        let mut i = 0;
        while i < cmds.len() {
            let Cmd::Pipeline { pso } = &cmds[i] else {
                i += 1;
                continue;
            };
            if !r
                .pipeline_name(*pso)
                .is_some_and(|name| name.contains(wire::CLAMP))
            {
                i += 1;
                continue;
            }
            // The pass's root constants and root views, up to its dispatch.
            let mut constants: Option<&Vec<u32>> = None;
            let mut views: Vec<(u8, u32, &Va)> = Vec::new();
            let mut j = i + 1;
            while j < cmds.len() {
                match &cmds[j] {
                    Cmd::RootView {
                        graphics: false,
                        kind,
                        param,
                        va,
                    } => {
                        views.push((*kind, *param, va));
                        j += 1;
                    }
                    Cmd::Constants {
                        graphics: false,
                        param: 0,
                        values,
                        ..
                    } if values.len() >= 6 => {
                        constants = Some(values);
                        j += 1;
                    }
                    Cmd::Barriers { .. } | Cmd::Enhanced { .. } => j += 1,
                    _ => break,
                }
            }
            i = j.max(i + 1);
            let srv: Vec<(u8, u32, &Va)> = views
                .iter()
                .filter(|(kind, _, _)| *kind == slot::SRV)
                .copied()
                .collect();
            let uav = views.iter().any(|(kind, _, _)| *kind == slot::UAV);
            if srv.len() >= 3 && uav {
                // The batched clamp: sources, then the job table.
                let (sources, jobs) = srv.split_at(srv.len() - 1);
                let jobs = jobs[0].2;
                let Va::At { res, offset } = jobs else {
                    missing += 1;
                    continue;
                };
                let Some(size) = r.buffer_size(*res) else {
                    missing += 1;
                    continue;
                };
                let jobs = if sources.len() >= 8 { 1024u64 } else { 256 };
                // A copy's offset and length are multiples of 4.
                let offset = *offset & !3;
                let want = ((16 + 16 * jobs).min(size.saturating_sub(offset))) & !3;
                if want < 16 {
                    missing += 1;
                    continue;
                }
                let Some(buffer) = r.held_resource(*res) else {
                    missing += 1;
                    continue;
                };
                let Some(table) = read_buffer_with_the_card(worker, &buffer, offset, want) else {
                    missing += 1;
                    continue;
                };
                if table.len() < 16 {
                    missing += 1;
                    continue;
                }
                for (source, kind, offset) in table_jobs(&table, jobs) {
                    let Some(bytes) = record_bytes(kind) else { continue };
                    let Some((_, _, va)) = sources.get(source) else {
                        continue;
                    };
                    let Some(target) = clamp_source(va) else { continue };
                    out.entry(target).or_default().push((offset, bytes));
                }
            } else if srv.len() == 2 && uav {
                // The single clamp: its source, count and destination in the
                // constants (`kind, stride, records, offset, has count, ...`).
                let Some(values) = constants else { continue };
                let args_offset = u64::from(values[3]);
                let bytes = u64::from(values[1]) * u64::from(values[2]);
                if let Some(target) = clamp_source(srv[0].2) {
                    out.entry(target).or_default().push((args_offset, bytes));
                }
                if values[4] & 1 == 1
                    && let Some(target) = clamp_source(srv[1].2)
                {
                    out.entry(target)
                        .or_default()
                        .push((u64::from(values[5]), 4));
                }
            }
        }
    }
    (out, missing)
}

/// Whether `windows` (sorted, joined) hold every byte of `[at, at + len)`.
/// A record the windows do not hold in one is a record a replay reads zeros
/// in, which is what the note tells.
fn covered(windows: &[(u64, u64)], at: u64, len: u64) -> bool {
    windows.iter().any(|&(w, l)| at >= w && at + len <= w + l)
}

/// Ranges sorted and joined where they touch or are within `gap`: a window
/// the card reads as one. Empty ranges are left out.
fn merge_ranges(mut ranges: Vec<(u64, u64)>, gap: u64) -> Vec<(u64, u64)> {
    ranges.retain(|&(_, len)| len > 0);
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (at, len) in ranges {
        match out.last_mut() {
            Some(last) if at <= last.0 + last.1 + gap => {
                last.1 = (at + len).max(last.0 + last.1) - last.0;
            }
            _ => out.push((at, len)),
        }
    }
    out
}

/// The bytes behind the root views a replay cannot take from the buffers the
/// capture recorded for them, in two kinds:
///
/// - for a root view of memory no buffer was known for ([`Va::Unknown`]), the
///   CPU's readable pages or the card's bytes at its address, at the ranges
///   its clamp passes read (`frame.bin`'s `MemoryView`s);
/// - for a root view of a recorded buffer, the card's bytes at the address
///   that view was set to, at the ranges its clamp passes read, keyed by the
///   buffer and offset (`views.bin`'s [`wire::RootMemory`]s, so a replay finds
///   them where it puts that buffer); or, when they cannot be read, a zeros
///   marker so the replay does not bind the buffer's contents, which the
///   capture may not have.
///
/// `idle` buffers are placed over one another and the capture does not take
/// their contents: a root view of one gets a zeros marker too. The notes say,
/// per root view, where its memory comes from.
fn root_view_memory(
    lists: &[Arc<Vec<u8>>],
    r: &Recorder,
    worker: &mut Worker,
    ranges: BTreeMap<ClampSource, Vec<(u64, u64)>>,
    idle: &HashSet<u32>,
    notes: &mut Vec<String>,
) -> (Vec<wire::MemoryView>, Vec<wire::RootMemory>) {
    let addresses = unknown_root_views(lists);
    let mut out: Vec<wire::MemoryView> = Vec::new();
    let mut roots: Vec<wire::RootMemory> = Vec::new();
    let (mut taken, mut pc_bytes, mut card_bytes, mut left, mut pc, mut card, mut failed) =
        (0u64, 0u64, 0u64, 0u64, 0usize, 0usize, 0usize);
    let mut addresses_done = 0usize;
    let mut va_ready: HashSet<u64> = HashSet::new();
    for (&address, &named) in &addresses {
        if addresses_done >= MEMORY_ADDRESSES || taken >= MEMORY_ALL {
            left += named;
            continue;
        }
        addresses_done += 1;
        let len = (MEMORY_MOST.min(MEMORY_ALL - taken)) & !3;
        if len == 0 {
            left += named;
            continue;
        }
        let (bytes, readable) = memory(address, len);
        taken += len;
        if readable > 0 {
            pc_bytes += readable;
            pc += 1;
            va_ready.insert(address);
            out.push(wire::MemoryView {
                va: address,
                readable,
                source: wire::source::PC,
                at: 0,
                bytes: wire::Blob(bytes),
            });
            continue;
        }
        // The CPU cannot read it: the card can, from the same address its own
        // clamps read (a root view is read as a shader resource either way).
        // The ranges are the frame's own, merged into windows.
        let mut windows = ranges.get(&ClampSource::Va(address)).cloned().unwrap_or_default();
        let from_clamp = !windows.is_empty();
        if windows.is_empty() {
            windows.push((0, len));
        }
        windows = merge_ranges(windows, 64 << 10);
        let (mut read_here, mut bytes_here, mut skipped, mut furthest) = (0u64, 0u64, 0u64, 0u64);
        let mut done_windows = 0usize;
        for (at, want) in windows {
            if done_windows >= MEMORY_WINDOWS || taken + read_here >= MEMORY_ALL {
                skipped += want;
                continue;
            }
            let at = at & !3;
            let want = want.min(MEMORY_MOST).min(MEMORY_ALL - taken - read_here) & !3;
            if want == 0 || at + want > MEMORY_SPAN {
                skipped += want;
                continue;
            }
            match read_with_the_card(worker, address + at, want) {
                Some(bytes) => {
                    done_windows += 1;
                    read_here += want;
                    bytes_here += want;
                    furthest = furthest.max(at + want);
                    va_ready.insert(address);
                    out.push(wire::MemoryView {
                        va: address,
                        readable: want,
                        source: wire::source::CARD,
                        at,
                        bytes: wire::Blob(bytes),
                    });
                }
                None => {
                    skipped += want;
                }
            }
        }
        taken += read_here;
        card_bytes += bytes_here;
        if bytes_here > 0 {
            card += 1;
            let how = if from_clamp {
                format!("the ranges its clamp passes read ({read_here:#x} bytes)")
            } else {
                format!("the start of the memory ({read_here:#x} bytes: its clamp pass's table was not found)")
            };
            notes.push(format!(
                "{address:#x} ({named} root views): read with the card, {how}, furthest {furthest:#x} in{}; {}",
                if skipped > 0 { format!(", {skipped:#x} bytes left out") } else { String::new() },
                describe_address(r, address)
            ));
        } else {
            failed += 1;
            notes.push(format!(
                "{address:#x} ({named} root views): could not be read, with the card either (no read-back pass, or the card was lost); {}",
                describe_address(r, address)
            ));
        }
    }
    // Root views of recorded buffers: the card's bytes at the addresses they
    // were set to, at the ranges their clamp passes read.
    let mut root_ready: HashSet<(u32, u64)> = HashSet::new();
    for (target, ranges) in &ranges {
        let ClampSource::Root { res, offset } = *target else { continue };
        let Some(address) = r.view_address(res, offset) else {
            roots.push(wire::RootMemory {
                res,
                offset,
                readable: 0,
                source: wire::source::ZEROS,
                at: 0,
                bytes: wire::Blob(Vec::new()),
            });
            notes.push(format!(
                "root view of buffer {res} at {offset:#x} a clamp reads: its address was not recorded; a replay reads zeros"
            ));
            continue;
        };
        let (mut read_here, mut skipped, mut furthest) = (0u64, 0u64, 0u64);
        let records = ranges.len();
        let windows = merge_ranges(ranges.clone(), 64 << 10);
        let covered_records = ranges
            .iter()
            .filter(|&&(at, want)| covered(&windows, at & !3, want & !3))
            .count();
        let mut windows_done = 0usize;
        for (at, want) in windows {
            if taken >= MEMORY_ALL {
                skipped += want;
                continue;
            }
            let at = at & !3;
            let want = want.min(MEMORY_MOST).min(MEMORY_ALL - taken) & !3;
            if want == 0 || at + want > MEMORY_SPAN {
                skipped += want;
                continue;
            }
            match read_with_the_card(worker, address + at, want) {
                Some(bytes) => {
                    read_here += want;
                    taken += want;
                    card_bytes += want;
                    furthest = furthest.max(at + want);
                    windows_done += 1;
                    roots.push(wire::RootMemory {
                        res,
                        offset,
                        readable: want,
                        source: wire::source::CARD,
                        at,
                        bytes: wire::Blob(bytes),
                    });
                }
                None => skipped += want,
            }
        }
        if read_here > 0 {
            root_ready.insert((res, offset));
            let name = r.buffer_name(res);
            notes.push(format!(
                "root view of buffer {res} '{}' at {offset:#x} (its clamp's source, at {address:#x}): read with the card, {} bytes at {windows_done} of the windows its clamp pass reads ({records} record ranges){}; a replay's buffer for it reaches {furthest:#x} bytes (a shader resource view of a buffer: the PC's memory){}",
                short(&name),
                read_here,
                if covered_records == records { String::new() } else { format!(", {} ranges outside the windows", records - covered_records) },
                if skipped > 0 { format!(", {skipped:#x} bytes left out") } else { String::new() }
            ));
        } else {
            roots.push(wire::RootMemory {
                res,
                offset,
                readable: 0,
                source: wire::source::ZEROS,
                at: 0,
                bytes: wire::Blob(Vec::new()),
            });
            notes.push(format!(
                "root view of buffer {res} at {offset:#x} (a clamp's source): could not be read with the card; a replay reads zeros rather than the buffer's contents"
            ));
        }
    }
    // Root views of buffers whose contents the capture cannot know: idle
    // placed resources (their contents are not taken at all).
    for l in lists {
        let Ok(cmds) = Cmd::all(l) else { continue };
        for c in &cmds {
            let Cmd::RootView { va, .. } = c else { continue };
            let Va::At { res, offset } = va else { continue };
            if idle.contains(res) && !root_ready.contains(&(*res, *offset)) {
                if root_ready.insert((*res, *offset)) {
                    roots.push(wire::RootMemory {
                        res: *res,
                        offset: *offset,
                        readable: 0,
                        source: wire::source::ZEROS,
                        at: 0,
                        bytes: wire::Blob(Vec::new()),
                    });
                }
            }
        }
    }
    // Where every root view's memory comes from, for the report.
    let windowed: HashSet<(u32, u64)> = root_ready.clone();
    let (mut by_window, mut by_buffer, mut by_zeros, mut by_null, mut by_idle, mut by_late) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    for l in lists {
        let Ok(cmds) = Cmd::all(l) else { continue };
        for c in &cmds {
            let Cmd::RootView { va, .. } = c else { continue };
            match va {
                Va::Null {} => by_null += 1,
                Va::Unknown { address } => {
                    if va_ready.contains(address) {
                        by_window += 1;
                    } else {
                        by_zeros += 1;
                    }
                }
                Va::At { res, offset } => {
                    if windowed.contains(&(*res, *offset)) {
                        by_window += 1;
                    } else if idle.contains(res) {
                        by_idle += 1;
                    } else {
                        by_buffer += 1;
                        if r.resource_info(*res).is_some_and(|res| res.late) {
                            by_late += 1;
                        }
                    }
                }
            }
        }
    }
    notes.push(format!(
        "root views by where their memory comes from in a replay: {by_window} card-read windows, {by_buffer} recorded buffers, {by_zeros} zeros (no captured bytes), {by_null} null; {by_idle} idle buffers forced to zeros, {by_late} of them late (made during the frame)"
    ));
    if !addresses.is_empty() {
        notes.push(format!(
            "{} root views name memory in no known buffer: {} addresses, {taken} bytes taken from behind them: {pc} ({pc_bytes} bytes) from the PC's memory, {card} ({card_bytes} bytes) read with the card, {failed} could not be read; {} views left out",
            addresses.values().sum::<u64>(),
            addresses.len(),
            left
        ));
    }
    (out, roots)
}

/// Compares `len` bytes at `live` with those at `kept`, page by page, brings
/// the changed ones in `kept` up to date, and answers their runs.
///
/// # Safety
/// Both are `len` bytes; `kept` is the caller's alone.
unsafe fn changed_runs(live: *const u8, kept: *mut u8, len: usize) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < len {
        let n = PAGE.min(len - at);
        // SAFETY: the caller's.
        unsafe {
            let same = std::slice::from_raw_parts(live.add(at), n)
                == std::slice::from_raw_parts(kept.add(at), n);
            if !same {
                std::ptr::copy_nonoverlapping(live.add(at), kept.add(at), n);
                match runs.last_mut() {
                    Some(last) if last.1 == at => last.1 = at + n,
                    _ => runs.push((at, at + n)),
                }
            }
        }
        at += n;
    }
    runs
}

/// The byte ranges `(start, length)` of a reserved buffer of `width` bytes
/// that have tiles, by its regions (`Place::Reserved`) taken in order: a
/// buffer's region is a run of tiles from tile `x`; a later one maps or
/// unmaps over an earlier one. Runs that touch are one range.
pub fn mapped_ranges(regions: &[[u32; 10]], width: u64) -> Vec<(u64, u64)> {
    const TILE: u64 = 65536;
    let tiles = width.div_ceil(TILE) as usize;
    let mut held = vec![false; tiles];
    for region in regions {
        let (x, count, unmapped) = (region[1] as usize, region[4] as usize, region[9] != 0);
        for tile in held.iter_mut().skip(x).take(count) {
            *tile = !unmapped;
        }
    }
    let mut ranges = Vec::new();
    let mut at = 0;
    while at < tiles {
        if !held[at] {
            at += 1;
            continue;
        }
        let first = at;
        while at < tiles && held[at] {
            at += 1;
        }
        let start = first as u64 * TILE;
        ranges.push((start, (at as u64 * TILE).min(width) - start));
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_root_views_are_found_in_the_lists() {
        let root = |address: Va| {
            let mut bytes = Vec::new();
            // SAFETY-free: the enum's wire form is plain bytes.
            wire::Wire::put(
                &Cmd::RootView {
                    graphics: false,
                    kind: slot::SRV,
                    param: 1,
                    va: address,
                },
                &mut bytes,
            );
            bytes
        };
        let mut one = root(Va::Unknown { address: 0x2_61ac_0000 });
        one.extend(root(Va::Unknown { address: 0x2_61ac_0000 }));
        one.extend(root(Va::Unknown { address: 0x1_0000 }));
        one.extend(root(Va::At { res: 7, offset: 0 }));
        let lists = vec![Arc::new(one), Arc::new(Vec::new()), Arc::new(root(Va::Null {}))];
        let found = unknown_root_views(&lists);
        assert_eq!(found.len(), 2, "two addresses");
        assert_eq!(found.get(&0x2_61ac_0000), Some(&2));
        assert_eq!(found.get(&0x1_0000), Some(&1));
        // A name in a note is at most 60 characters.
        assert_eq!(short("a buffer"), "a buffer");
        assert_eq!(short(&"x".repeat(80)).chars().count(), 61);
    }

    #[test]
    fn the_read_back_source_compiles() {
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::core::s;
        let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
        // SAFETY: the source and names live through the call; out pointers ours.
        let compiled = unsafe {
            D3DCompile(
                READ_SOURCE.as_ptr().cast(),
                READ_SOURCE.len(),
                s!("read"),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        let text = errors.map(|e| {
            // SAFETY: the blob's own bytes.
            let bytes = unsafe { std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()) };
            String::from_utf8_lossy(bytes).into_owned()
        });
        assert!(compiled.is_ok() && code.is_some(), "{text:?}");
    }

    #[test]
    fn a_job_table_names_its_jobs() {
        // Two jobs: sources 1 and 0, kinds 10 and 0, at 0x5a3df80 and 0x1000.
        let mut table = vec![0u8; 16 + 2 * 16];
        table[..4].copy_from_slice(&2u32.to_le_bytes());
        let job = |source: u32, kind: u32, words: u32, times: u32| {
            source | (kind << 4) | (words << 8) | (times << 16)
        };
        table[16..20].copy_from_slice(&job(1, 10, 3, 5).to_le_bytes());
        table[20..24].copy_from_slice(&0x5a3df80u32.to_le_bytes());
        table[32..36].copy_from_slice(&job(0, 0, 4, 1).to_le_bytes());
        table[36..40].copy_from_slice(&0x1000u32.to_le_bytes());
        assert_eq!(
            table_jobs(&table, 16),
            [(1, 10, 0x5a3df80u64), (0, 0, 0x1000)]
        );
        // The count bounds it, and an empty table has no jobs.
        assert_eq!(table_jobs(&table, 1).len(), 1);
        assert!(table_jobs(&[], 16).is_empty());
    }

    #[test]
    fn a_clamp_source_is_its_buffer_or_its_address() {
        // A root view of a recorded buffer is keyed by the buffer and offset a
        // replay binds there; one of memory no buffer was known for by its
        // address; a null view names nothing.
        assert_eq!(
            clamp_source(&Va::At {
                res: 241,
                offset: 0x30
            }),
            Some(ClampSource::Root {
                res: 241,
                offset: 0x30
            })
        );
        assert_eq!(
            clamp_source(&Va::Unknown {
                address: 0x243_740000
            }),
            Some(ClampSource::Va(0x243_740000))
        );
        assert_eq!(clamp_source(&Va::Null {}), None);
        // The keys sort by buffer first, which the ranges map uses.
        assert!(ClampSource::Root { res: 1, offset: 0 } < ClampSource::Va(0));
    }

    #[test]
    fn a_record_lies_in_a_window() {
        let windows = merge_ranges(vec![(0x1000, 0x20), (0x1100, 0x40)], 64 << 10);
        assert_eq!(windows.len(), 1);
        assert!(covered(&windows, 0x1000, 0x20), "the first record");
        assert!(covered(&windows, 0x1130, 0x10), "the last record");
        assert!(!covered(&windows, 0x1138, 0x10), "past the window");
        assert!(!covered(&windows, 0x800, 0x10), "before the window");
        // A record wider than a window is not covered, and the note says so.
        assert!(!covered(&windows, 0x1120, 0x40));
    }

    #[test]
    fn ranges_are_merged_into_windows() {
        // Touching and close ranges are one; a gap wider than `gap` splits.
        assert_eq!(
            merge_ranges(vec![(0x1000, 0x100), (0x1100, 0x20), (0x2000, 0x10)], 0),
            [(0x1000, 0x120), (0x2000, 0x10)]
        );
        assert_eq!(
            merge_ranges(vec![(0x2000, 0x10), (0x1000, 0x100)], 0x1000),
            [(0x1000, 0x1010)]
        );
        // A gap wider than `gap`: two windows.
        assert_eq!(
            merge_ranges(vec![(0x2000, 0x10), (0x1000, 0x100)], 0x100),
            [(0x1000, 0x100), (0x2000, 0x10)]
        );
        assert!(merge_ranges(Vec::new(), 0).is_empty());
        // The bytes of a record, as the batch clamp's jobs have them.
        assert_eq!(record_bytes(0), Some(16));
        assert_eq!(record_bytes(1), Some(20));
        assert_eq!(record_bytes(2), Some(12));
        assert_eq!(record_bytes(10), Some(12));
        assert_eq!(record_bytes(9), None);
    }

    #[test]
    fn mapped_ranges_follow_the_regions_in_order() {
        const TILE: u64 = 65536;
        let region = |x: u32, n: u32, unmapped: u32| [0, x, 0, 0, n, 0, 0, 0, 0, unmapped];
        assert!(mapped_ranges(&[], 8 * TILE).is_empty());
        // Two runs that touch are one; an unmapped tile splits one; tiles
        // past the end are left out, and so is a last tile's room past it.
        let regions = [
            region(0, 2, 0),
            region(2, 3, 0),
            region(3, 1, 1),
            region(6, 4, 0),
        ];
        assert_eq!(
            mapped_ranges(&regions, 7 * TILE + 100),
            [(0, 3 * TILE), (4 * TILE, TILE), (6 * TILE, TILE + 100)]
        );
        // Mapped again after it was unmapped.
        let regions = [region(0, 4, 0), region(0, 4, 1), region(1, 1, 0)];
        assert_eq!(mapped_ranges(&regions, 4 * TILE), [(TILE, TILE)]);
    }

    #[test]
    fn changes_are_found_by_page() {
        let mut live = vec![0u8; 5 * PAGE + 100];
        let mut kept = live.clone();
        let find = |live: &[u8], kept: &mut [u8]| {
            // SAFETY: two arrays of one length.
            unsafe { changed_runs(live.as_ptr(), kept.as_mut_ptr(), live.len()) }
        };
        assert!(find(&live, &mut kept).is_empty());
        live[PAGE + 5] = 1;
        live[2 * PAGE] = 2;
        live[5 * PAGE + 99] = 3;
        assert_eq!(
            find(&live, &mut kept),
            [(PAGE, 3 * PAGE), (5 * PAGE, 5 * PAGE + 100)]
        );
        assert_eq!(live, kept);
        assert!(find(&live, &mut kept).is_empty());
    }

    #[test]
    fn what_a_submission_reads() {
        let mut reads = Reads::default();
        let part = |from, len| Cmd::CopyBuffer {
            dst: 9,
            dst_at: 0,
            src: 1,
            src_at: from,
            len,
        };
        reads.note(&[
            part(100, 50),
            part(4000, 200),
            part(20_000, 1),
            Cmd::CopyTexture {
                dst: Loc::Sub { res: 9, sub: 0 },
                at: [0; 3],
                src: Loc::Placed {
                    res: 2,
                    offset: 4096,
                    format: 28,
                    size: [16, 16, 1],
                    pitch: 256,
                },
                part: None,
            },
            Cmd::Indirect {
                signature: 1,
                most: 1,
                args: 3,
                at: 8,
                count: 0,
                count_at: 0,
            },
            Cmd::RootView {
                graphics: true,
                kind: slot::CBV,
                param: 0,
                va: Va::At { res: 4, offset: 5 },
            },
        ]);
        assert_eq!(reads.pages(1, 1 << 20, false), [(0, 8192), (16384, 20480)]);
        assert_eq!(
            reads.pages(1, 20_100, false),
            [(0, 8192), (16384, 20_100)],
            "its end"
        );
        assert_eq!(reads.pages(2, 1 << 20, false), [(4096, 8192)]);
        assert_eq!(reads.pages(3, 100, false), [(0, 100)]);
        assert_eq!(reads.pages(4, 100, false), [(0, 100)]);
        assert_eq!(
            reads.pages(5, 100, true),
            [(0, 100)],
            "a descriptor names it"
        );
        assert!(reads.pages(5, 100, false).is_empty() && reads.pages(9, 100, false).is_empty());
    }

    #[test]
    fn zeros() {
        assert!(zero(&[]));
        assert!(zero(&[0; 1001]));
        for i in [0, 7, 500, 1000] {
            let mut b = [0u8; 1001];
            b[i] = 1;
            assert!(!zero(&b));
        }
    }
}
