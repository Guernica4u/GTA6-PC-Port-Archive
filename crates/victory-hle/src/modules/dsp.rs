//! The console's audio DSP (`chad.dll`): streams that convolve blocks of
//! float samples with an impulse response (reverb), or run other block
//! transforms, on a coprocessor.
//!
//! A title connects once with a memory block for the DSP, activates
//! streams, and submits one command per block (an output scale ramp, an
//! input and an output buffer). Activation hands back a status block whose
//! second word is the ticket of the last completed command and whose fourth
//! is its result; the title checks it one block later and treats a late
//! command as an overrun. Convolution commands run on our own threads and
//! complete there (`VICTORY_DSP_ASYNC`, on unless `0`; `VICTORY_DSP_THREADS`,
//! 2), as on the console's DSP beside its CPU; others complete when
//! submitted.
//!
//! Convolution streams are convolved here ([`convolve`]): the title runs
//! them in place on a submix's blocks and puts the result back, so a
//! convolution left silent silences everything that goes through it, not
//! only reverb: the effects an `audImpulseResponseSound` loads into a
//! submix (message 0x578, the title's `FUN_14007cf90`), such as the
//! speakers of the world's TVs and of phones. Responses are in the DSP's
//! frequency-domain blocks, with a reduction table at the end of each
//! channel ([`convolve`] tells how they are read back into taps); a stereo
//! response (option 8) has the stream's response length per channel, one
//! channel after the other. A command's two scales are a ramp over the
//! block's frames applied to every channel; stereo blocks are interleaved
//! unless the stream was activated deinterleaved (option 2).
//! `VICTORY_DSP_CONVOLUTION`: `auto`, the default (blocks, else a guess,
//! else dry); `samples` to convolve any response as plain samples; `dry` to
//! pass blocks through unconvolved; `0` for silence, as before the DSP was
//! emulated. Responses are cut at `VICTORY_DSP_IR_S`
//! seconds (6) (a 6 s stereo response takes about 0.6 ms per 1024-frame
//! block, 21 ms of sound, in a release build).
//!
//! Other block transforms (mono streams without a response) are not
//! computed: their outputs are silence.
// shortcut: other transforms output zeros; the title's only one (four
// channels of 1024 floats, `FUN_1443b3980`) never reads its output back
// into a mix.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

mod convolve;

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

use convolve::{Convolver, IrSpectra, Layout, Ramp, ir_fingerprint};

use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

/// What convolution streams do (`VICTORY_DSP_CONVOLUTION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Convolve responses whose layout is recognised; others pass dry.
    Auto,
    /// Convolve every response as samples.
    Samples,
    /// Pass blocks through.
    Dry,
    Silent,
}

fn parse_mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        None | Some("" | "auto" | "1") => Mode::Auto,
        Some("samples" | "time") => Mode::Samples,
        Some("dry") => Mode::Dry,
        Some("0" | "silent") => Mode::Silent,
        Some(other) => {
            tracing::warn!(
                value = other,
                "VICTORY_DSP_CONVOLUTION: expected auto, samples, dry or 0"
            );
            Mode::Auto
        }
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_mode(std::env::var("VICTORY_DSP_CONVOLUTION").ok().as_deref());
        tracing::info!(?mode, max_ir_s = max_ir_seconds(), "audio DSP convolution");
        mode
    })
}

/// Longest response kept, in seconds (`VICTORY_DSP_IR_S`).
fn max_ir_seconds() -> f32 {
    static S: OnceLock<f32> = OnceLock::new();
    *S.get_or_init(|| {
        std::env::var("VICTORY_DSP_IR_S")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|s| *s > 0.0)
            .unwrap_or(6.0)
    })
}

/// The DSP runs at 48 kHz.
const RATE: f32 = 48_000.0;

/// Activations logged at info level; later ones go to the debug log.
static ACTIVATIONS: AtomicU32 = AtomicU32::new(0);
const LOGGED_ACTIVATIONS: u32 = 48;

const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

const CONVOLUTION: u32 = 1;
/// Option bits that need a stereo stream, and one convolution refuses.
const STEREO_OPTIONS: u32 = 2 | 8;
/// Stereo blocks are one channel after the other (else interleaved).
const DEINTERLEAVED: u32 = 2;
/// The response has two channels (the title's `FUN_14003b770` sets it for
/// responses whose asset has two).
const STEREO_RESPONSE: u32 = 8;
const NOT_FOR_CONVOLUTION: u32 = 4;

pub struct Dsp {
    max_streams: u32,
    active: AtomicU32,
}

/// What activation describes.
#[repr(C, packed)]
pub struct StreamDesc {
    kind: u32,
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: *const f32,
}

/// The status block a stream's owner polls.
#[repr(C)]
pub struct Status {
    submitted: u32,
    completed: u32,
    reserved: u32,
    result: HRESULT,
}

const INIT_IDLE: u8 = 0;
const INIT_QUEUED: u8 = 1;
const INIT_RUNNING: u8 = 2;
const INIT_CANCELLED: u8 = 3;
const INIT_DONE: u8 = 4;

const MAX_SPARE_IR_BUFS: usize = 4;
const MAX_SPARE_IR_FLOATS: usize = 1 << 20;
const MAX_IR_WORK_CACHE: usize = 32;

pub struct Stream {
    dsp: *mut Dsp,
    frames: u32,
    channels: u32,
    /// Stereo blocks interleaved (activated without option 2).
    interleaved: bool,
    /// Read by the title; `submitted` written by the title's thread,
    /// `completed` and `result` by whichever thread runs the command.
    status: Box<UnsafeCell<Status>>,
    /// Its activation number: which of our threads runs its commands.
    id: u32,
    /// Commands run on our threads ([`asynchronous`]: convolution streams).
    asynchronous: bool,
    /// Lifecycle of async convolution init (`INIT_IDLE`..`INIT_DONE`).
    init_state: AtomicU8,
    /// True from when `InitJob::Init` is enqueued until `run_init` finishes touching `Stream`.
    init_job_pending: AtomicBool,
    /// Commands sent to our threads and not yet completed.
    in_flight: AtomicU32,
    engine: Mutex<Engine>,
    /// Input blocks to reuse (avoids heap allocations in `XDspSubmitCommand`).
    spare: Mutex<Vec<Vec<f32>>>,
}

/// What runs a stream's commands: one thread at a time, in order.
struct Engine {
    work: Work,
    flow: Flow,
    /// Reusable output scratch block.
    out_scratch: Vec<f32>,
}

/// Commands a title submitted while the stream's one before was still
/// running on our threads (the title sees those as late: an overrun).
static LATE: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_DSP_ASYNC` (on unless `0`): convolution blocks run on our own
/// threads, as on the console's DSP beside its CPU, instead of on the
/// title's mixer thread. The title submits a block and reads its status
/// one block later (21 ms at 1024 frames); a 6 s stereo response takes
/// about 0.6 ms. Never in unit tests, which drive the synchronous way.
fn asynchronous() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on =
            !cfg!(test) && std::env::var("VICTORY_DSP_ASYNC").map_or(true, |v| v.trim() != "0");
        tracing::info!(
            on,
            threads = threads(),
            "audio DSP: convolution on our own threads (VICTORY_DSP_ASYNC)"
        );
        on
    })
}

/// `VICTORY_DSP_THREADS` (2, 1..=8).
fn threads() -> usize {
    std::env::var("VICTORY_DSP_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map_or(2, |n| n.clamp(1, 8))
}

/// One submitted block.
struct Job {
    stream: *const Stream,
    /// The input block, one channel after the other (`None`: no input).
    input: Option<Vec<f32>>,
    ramp: Ramp,
    output: *mut f32,
    ticket: u32,
}

// SAFETY: `Stream` and `output` remain valid while `in_flight` is non-zero (`XDspDeactivate` waits).
unsafe impl Send for Job {}

/// The DSP threads, made at the first asynchronous stream; a stream's
/// commands go to thread `id % threads`, so they run in order.
fn workers() -> &'static [Mutex<Sender<Job>>] {
    static WORKERS: OnceLock<Vec<Mutex<Sender<Job>>>> = OnceLock::new();
    WORKERS.get_or_init(|| {
        (0..threads())
            .map(|i| {
                let (tx, rx) = channel::<Job>();
                std::thread::Builder::new()
                    .name(format!("victory-dsp-{i}"))
                    .spawn(move || {
                        victory_gpu::keep_on_other_cores("audio DSP");
                        use windows_sys::Win32::System::Threading::{
                            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
                        };
                        // SAFETY: our own thread's pseudo handle.
                        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
                        // Windows' class for sound threads on top, when the
                        // host has it (`audio_class`); reverted on exit.
                        let _class = crate::audio_class::join();
                        while let Ok(job) = rx.recv() {
                            run(job);
                        }
                    })
                    .expect("audio DSP thread");
                Mutex::new(tx)
            })
            .collect()
    })
}

struct IrPool {
    bufs: Vec<Vec<f32>>,
}

impl IrPool {
    const fn new() -> Self {
        Self { bufs: Vec::new() }
    }

    fn take(&mut self, raw: &[f32]) -> Vec<f32> {
        let mut buf = self.bufs.pop().unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(raw);
        buf
    }

    fn put(&mut self, mut buf: Vec<f32>) {
        if buf.capacity() == 0 || buf.capacity() > MAX_SPARE_IR_FLOATS {
            return;
        }
        buf.clear();
        if self.bufs.len() < MAX_SPARE_IR_BUFS {
            self.bufs.push(buf);
        }
    }
}

fn spare_ir_pool() -> &'static Mutex<IrPool> {
    static POOL: OnceLock<Mutex<IrPool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(IrPool::new()))
}

fn take_spare_ir(raw: &[f32]) -> Vec<f32> {
    spare_ir_pool()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(raw)
}

fn put_spare_ir(buf: Vec<f32>) {
    spare_ir_pool()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .put(buf);
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct IrWorkKey {
    h1: u64,
    h2: u64,
    head_bits: [u32; 4],
    tail_bits: [u32; 4],
    len: usize,
    ir_channels: usize,
    p: usize,
    max_taps: usize,
    mode_tag: u8,
}

#[derive(Clone)]
enum WorkTemplate {
    Silence,
    Dry,
    Spectra(Arc<IrSpectra>),
}

fn ir_work_cache() -> &'static Mutex<Vec<(IrWorkKey, convolve::Analysis, WorkTemplate)>> {
    static CACHE: OnceLock<Mutex<Vec<(IrWorkKey, convolve::Analysis, WorkTemplate)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::with_capacity(MAX_IR_WORK_CACHE)))
}

enum InitJob {
    Init(*const Stream),
    DropStream(*mut Stream),
    #[cfg(test)]
    Sync(Sender<()>),
}

// SAFETY: `Stream` outlives `InitJob` (`XDspDeactivate` never frees `Stream` inline while `init_job_pending` is true; it delegates drop to `InitJob::DropStream` in FIFO order).
unsafe impl Send for InitJob {}

fn init_worker() -> &'static Mutex<Sender<InitJob>> {
    static INIT_WORKER: OnceLock<Mutex<Sender<InitJob>>> = OnceLock::new();
    INIT_WORKER.get_or_init(|| {
        let (tx, rx) = channel::<InitJob>();
        std::thread::Builder::new()
            .name("victory-dsp-init".to_owned())
            .spawn(move || {
                victory_gpu::keep_on_other_cores("audio DSP init");
                use windows_sys::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                };
                // SAFETY: our own thread's pseudo handle.
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
                while let Ok(job) = rx.recv() {
                    match job {
                        InitJob::Init(stream) => run_init(stream),
                        InitJob::DropStream(stream) => finalize_stream(stream),
                        #[cfg(test)]
                        InitJob::Sync(tx) => {
                            let _ = tx.send(());
                        }
                    }
                }
            })
            .expect("audio DSP init thread");
        Mutex::new(tx)
    })
}

/// Deferred convolution setup executed on `victory-dsp-{id % n}` ahead of block 1.
struct PendingConvolve {
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: Vec<f32>,
    id: u32,
}

/// What a stream's commands do with their blocks.
enum Work {
    Silence,
    Dry,
    Pending(Box<PendingConvolve>),
    Convolve(Box<Convolver>),
}

/// What went through a stream, for the log.
#[derive(Default)]
struct Flow {
    /// Its activation number.
    id: u32,
    blocks: u64,
    /// Blocks with any sound in.
    heard: u64,
    peak_in: f32,
    peak_out: f32,
}

impl Flow {
    fn note(&mut self, input: &[f32], output: &[f32]) {
        let peak = |s: &[f32]| s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let (pin, pout) = (peak(input), peak(output));
        self.blocks += 1;
        if pin > 0.0 {
            self.heard += 1;
            if self.heard == 1 && self.id < LOGGED_ACTIVATIONS {
                tracing::info!(
                    stream = self.id,
                    peak_in = pin,
                    peak_out = pout,
                    "audio DSP stream: first block with sound"
                );
            }
        }
        self.peak_in = self.peak_in.max(pin);
        self.peak_out = self.peak_out.max(pout);
    }
}

/// What a convolution stream does with `ir`, logged.
fn convolution_work(desc: &StreamDesc, id: u32) -> Work {
    let (options, frames, channels, ir_floats, ir) = (
        desc.options,
        desc.frames,
        desc.channels,
        desc.ir_floats,
        desc.ir,
    );
    let ir_channels = if options & STEREO_RESPONSE != 0 { 2 } else { 1 };
    let ir: &[f32] = if ir.is_null() || ir_floats == 0 {
        &[]
    } else {
        // SAFETY: the title's response: `ir_floats` floats per channel, a
        // stereo response's channels one after the other.
        unsafe { std::slice::from_raw_parts(ir, ir_floats as usize * ir_channels) }
    };
    convolution_work_slice(options, frames, channels, ir_floats, ir, id)
}

fn convolution_work_slice(
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: &[f32],
    id: u32,
) -> Work {
    let ir_channels = if options & STEREO_RESPONSE != 0 { 2 } else { 1 };
    let p = frames as usize;
    let mode = mode();
    let max_taps = (max_ir_seconds() * RATE) as usize;
    let cache_key = (!ir.is_empty()).then(|| {
        let (h1, h2, head_bits, tail_bits) = ir_fingerprint(ir);
        IrWorkKey {
            h1,
            h2,
            head_bits,
            tail_bits,
            len: ir.len(),
            ir_channels,
            p,
            max_taps,
            mode_tag: mode as u8,
        }
    });
    let cached = cache_key.and_then(|key| {
        let mut guard = ir_work_cache().lock().unwrap_or_else(|e| e.into_inner());
        let pos = guard.iter().position(|(k, _, _)| *k == key)?;
        let entry = guard.remove(pos);
        let res = (entry.1, entry.2.clone());
        guard.push(entry);
        Some(res)
    });
    let (analysis, work) = if let Some((analysis, template)) = cached {
        let work = match template {
            WorkTemplate::Silence => Work::Silence,
            WorkTemplate::Dry => Work::Dry,
            WorkTemplate::Spectra(spectra) => {
                Work::Convolve(Box::new(Convolver::from_spectra(spectra, p, channels as usize)))
            }
        };
        (analysis, work)
    } else {
        let (analysis, taps) = convolve::analyse_with_taps(ir, ir_channels, p);
        let layout = match mode {
            Mode::Auto => analysis.layout,
            Mode::Samples => Some(match analysis.layout {
                Some(Layout::Samples { planar }) => Layout::Samples { planar },
                _ => Layout::Samples { planar: false },
            }),
            Mode::Dry | Mode::Silent => None,
        };
        let work = match (mode, layout) {
            (Mode::Silent, _) => Work::Silence,
            (_, Some(Layout::Blocks)) if !ir.is_empty() => {
                let conv = match taps {
                    Some(t) => Convolver::from_taps(t, ir_channels, p, channels as usize, max_taps),
                    None => Convolver::new(
                        ir,
                        ir_channels,
                        Layout::Blocks,
                        p,
                        channels as usize,
                        max_taps,
                    ),
                };
                Work::Convolve(Box::new(conv))
            }
            (_, Some(layout)) if !ir.is_empty() => Work::Convolve(Box::new(Convolver::new(
                ir,
                ir_channels,
                layout,
                p,
                channels as usize,
                max_taps,
            ))),
            // Unrecognised: the sound goes through unconvolved rather than
            // silencing everything on the submix.
            _ => Work::Dry,
        };
        if let Some(key) = cache_key {
            let template = match &work {
                Work::Silence => WorkTemplate::Silence,
                Work::Dry | Work::Pending(_) => WorkTemplate::Dry,
                Work::Convolve(c) => WorkTemplate::Spectra(Arc::clone(c.spectra())),
            };
            let mut guard = ir_work_cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = guard.iter().position(|(k, _, _)| *k == key) {
                guard.remove(pos);
            } else if guard.len() >= MAX_IR_WORK_CACHE {
                guard.remove(0);
            }
            guard.push((key, analysis, template));
        }
        (analysis, work)
    };
    let (what, partitions) = match &work {
        Work::Silence => ("silence", 0),
        Work::Dry | Work::Pending(_) => ("dry", 0),
        Work::Convolve(c) => ("convolved", c.partitions()),
    };
    let head: Vec<f32> = ir.iter().take(6).copied().collect();
    macro_rules! log {
        ($level:ident) => {
            tracing::$level!(
                stream = id,
                options,
                frames,
                channels,
                ir_channels,
                ir_floats,
                finite = analysis.finite,
                peak = analysis.peak,
                peak_at = analysis.peak_at,
                ?head,
                layout = ?analysis.layout,
                blocks = ?analysis.blocks,
                partitions,
                ir_ms = partitions as f32 * p as f32 / RATE * 1000.0,
                what,
                "audio DSP convolution stream"
            )
        };
    }
    if id < LOGGED_ACTIVATIONS {
        log!(info);
    } else {
        log!(debug);
    }
    if mode == Mode::Auto && analysis.layout.is_none() && id < LOGGED_ACTIVATIONS {
        tracing::warn!(
            stream = id,
            finite = analysis.finite,
            blocks = ?analysis.blocks,
            "audio DSP: impulse response layout not recognised; this stream passes its sound \
             through unconvolved (VICTORY_DSP_CONVOLUTION=samples to try it as samples)"
        );
    }
    work
}

/// One block of work.
#[repr(C)]
pub struct Command {
    /// The output scale at the first frame and the one it ramps towards.
    begin: f32,
    end: f32,
    input: *const f32,
    output: *mut f32,
    reserved: u64,
}

pub extern "system" fn XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut Dsp,
) -> HRESULT {
    if base.is_null()
        || !(0x1_0000..=0x1F40_0000).contains(&base_length)
        || ir_seconds > 0x80
        || max_streams > 0x100
        || max_channels > 2
    {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    tracing::info!(
        base_length,
        ir_seconds,
        max_streams,
        max_channels,
        "audio DSP connected"
    );
    let _ = init_worker();
    let dsp = Box::new(Dsp {
        max_streams,
        active: AtomicU32::new(0),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(dsp)) };
    S_OK
}

pub extern "system" fn XDspDisconnect(dsp: *mut Dsp) -> HRESULT {
    if dsp.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspConnectWithMaximumStreamLimit`; disconnected
    // once, after its streams.
    drop(unsafe { Box::from_raw(dsp) });
    S_OK
}

fn valid(desc: &StreamDesc) -> bool {
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    let shape = if kind == CONVOLUTION {
        (1..=2).contains(&channels)
            && matches!(frames, 0x200 | 0x400)
            && options & NOT_FOR_CONVOLUTION == 0
    } else {
        channels == 1 && matches!(frames, 0x200 | 0x400 | 0x800)
    };
    shape && (options & STEREO_OPTIONS == 0 || channels == 2)
}

pub extern "system" fn XDspActivate(
    dsp: *mut Dsp,
    desc: *const StreamDesc,
    status: *mut *const Status,
    stream: *mut *mut Stream,
) -> HRESULT {
    if status.is_null() || stream.is_null() {
        return E_POINTER;
    }
    if dsp.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes its description.
    let desc = unsafe { &*desc };
    if !valid(desc) {
        return E_INVALIDARG;
    }
    let _stall = victory_gpu::StallProbe::begin("audio_dsp_activate", desc.kind as usize, desc.frames as usize);
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    tracing::debug!(
        kind,
        options,
        frames,
        channels,
        "audio DSP stream activated"
    );
    {
        // SAFETY: a connection from `XDspConnectWithMaximumStreamLimit`.
        let dsp = unsafe { &*dsp };
        let mut active = dsp.active.load(Ordering::Relaxed);
        loop {
            if active >= dsp.max_streams {
                return E_OUTOFMEMORY;
            }
            match dsp.active.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => active = actual,
            }
        }
    }
    let id = ACTIVATIONS.fetch_add(1, Ordering::Relaxed);
    let mode_now = mode();
    let async_on = asynchronous();
    let offload = kind == CONVOLUTION
        && async_on
        && !matches!(mode_now, Mode::Silent | Mode::Dry)
        && !desc.ir.is_null()
        && desc.ir_floats > 0;
    let (work, is_async) = if offload {
        let ir_channels = if options & STEREO_RESPONSE != 0 { 2 } else { 1 };
        // SAFETY: title impulse response slice validated non-null and non-empty above.
        let raw_ir = unsafe {
            std::slice::from_raw_parts(desc.ir, desc.ir_floats as usize * ir_channels)
        };
        let ir = take_spare_ir(raw_ir);
        (
            Work::Pending(Box::new(PendingConvolve {
                options,
                frames,
                channels,
                ir_floats: desc.ir_floats,
                ir,
                id,
            })),
            true,
        )
    } else if kind == CONVOLUTION {
        let work = convolution_work(desc, id);
        let is_async = matches!(work, Work::Convolve(_)) && async_on;
        (work, is_async)
    } else {
        (Work::Silence, false)
    };
    let samples = desc.frames as usize * desc.channels as usize;
    let new = Box::new(Stream {
        dsp,
        frames: desc.frames,
        channels: desc.channels,
        interleaved: desc.channels == 2 && options & DEINTERLEAVED == 0,
        status: Box::new(UnsafeCell::new(Status {
            submitted: 0,
            completed: 0,
            reserved: 0,
            result: S_OK,
        })),
        id,
        asynchronous: is_async,
        init_state: AtomicU8::new(if offload { INIT_QUEUED } else { INIT_IDLE }),
        init_job_pending: AtomicBool::new(offload),
        in_flight: AtomicU32::new(0),
        engine: Mutex::new(Engine {
            work,
            flow: Flow {
                id,
                ..Flow::default()
            },
            out_scratch: vec![0.0f32; samples],
        }),
        spare: Mutex::new(vec![vec![0.0f32; samples]]),
    });
    let raw = Box::into_raw(new);
    // SAFETY: checked non-null.
    unsafe {
        status.write((*raw).status.get().cast_const());
        stream.write(raw);
    }
    if offload {
        let sent = init_worker()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(InitJob::Init(raw));
        if let Err(back) = sent
            && let InitJob::Init(s) = back.0
        {
            run_init(s);
        }
    }
    S_OK
}

fn ensure_initialized(s: &Stream, reclaim_cancelled: bool) {
    loop {
        match s.init_state.load(Ordering::Acquire) {
            INIT_IDLE | INIT_DONE => return,
            INIT_CANCELLED => {
                if reclaim_cancelled {
                    let pending_ir = {
                        let mut engine = s.engine.lock().unwrap_or_else(|e| e.into_inner());
                        if matches!(engine.work, Work::Pending(_))
                            && let Work::Pending(p) =
                                std::mem::replace(&mut engine.work, Work::Silence)
                        {
                            Some(p.ir)
                        } else {
                            None
                        }
                    };
                    if let Some(ir) = pending_ir {
                        put_spare_ir(ir);
                    }
                }
                return;
            }
            INIT_RUNNING => std::thread::yield_now(),
            INIT_QUEUED => {
                if s.init_state
                    .compare_exchange(
                        INIT_QUEUED,
                        INIT_RUNNING,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    let pending = {
                        let mut engine = s.engine.lock().unwrap_or_else(|e| e.into_inner());
                        if matches!(engine.work, Work::Pending(_))
                            && let Work::Pending(p) =
                                std::mem::replace(&mut engine.work, Work::Dry)
                        {
                            Some(p)
                        } else {
                            None
                        }
                    };
                    if let Some(p) = pending {
                        if s.init_state.load(Ordering::Acquire) == INIT_CANCELLED {
                            put_spare_ir(p.ir);
                            return;
                        }
                        let work = convolution_work_slice(
                            p.options,
                            p.frames,
                            p.channels,
                            p.ir_floats,
                            &p.ir,
                            p.id,
                        );
                        put_spare_ir(p.ir);
                        if s.init_state.load(Ordering::Acquire) == INIT_CANCELLED {
                            return;
                        }
                        {
                            let mut engine = s.engine.lock().unwrap_or_else(|e| e.into_inner());
                            if s.init_state.load(Ordering::Acquire) != INIT_CANCELLED {
                                engine.work = work;
                            }
                        }
                    }
                    let _ = s.init_state.compare_exchange(
                        INIT_RUNNING,
                        INIT_DONE,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    return;
                }
            }
            _ => return,
        }
    }
}

fn run_init(stream: *const Stream) {
    // SAFETY: `XDspDeactivate` never frees `Stream` inline while `init_job_pending` is true;
    // `DropStream` runs strictly after `Init` on the single `victory-dsp-init` channel.
    let s = unsafe { &*stream };
    ensure_initialized(s, true);
    s.init_job_pending.store(false, Ordering::Release);
}

fn finalize_stream(stream: *mut Stream) {
    // SAFETY: created by `XDspActivate`, `in_flight == 0`, and `InitJob` (if any) has completed.
    let stream = unsafe { Box::from_raw(stream) };
    let engine = stream.engine.lock().unwrap_or_else(|e| e.into_inner());
    let flow = &engine.flow;
    if !matches!(engine.work, Work::Silence) && flow.id < LOGGED_ACTIVATIONS {
        tracing::info!(
            stream = flow.id,
            blocks = flow.blocks,
            with_sound = flow.heard,
            peak_in = flow.peak_in,
            peak_out = flow.peak_out,
            on_our_threads = stream.asynchronous,
            late_commands_all_streams = LATE.load(Ordering::Relaxed),
            "audio DSP stream deactivated"
        );
    }
}

pub extern "system" fn XDspDeactivate(stream: *mut Stream) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    let _stall = victory_gpu::StallProbe::begin("audio_dsp_deactivate", 0, 0);
    // SAFETY: made by `XDspActivate`; deactivated once.
    let s = unsafe { &*stream };
    let since = std::time::Instant::now();
    while s.in_flight.load(Ordering::Acquire) != 0 {
        if since.elapsed() > std::time::Duration::from_secs(5) {
            tracing::warn!(
                "audio DSP: a stream's commands still running after 5 s; the stream is left in place"
            );
            return S_OK;
        }
        std::thread::yield_now();
    }
    // Decrement `dsp.active` before releasing ownership of `stream` so `InitJob::DropStream`
    // never touches `stream.dsp` after `XDspDisconnect` may have freed `Dsp`.
    // SAFETY: the connection outlives `XDspDeactivate`.
    unsafe { &*s.dsp }.active.fetch_sub(1, Ordering::AcqRel);
    if !s.init_job_pending.load(Ordering::Acquire) {
        finalize_stream(stream);
        return S_OK;
    }
    let mut state = s.init_state.load(Ordering::Acquire);
    loop {
        if matches!(state, INIT_IDLE | INIT_CANCELLED | INIT_DONE) {
            break;
        }
        match s.init_state.compare_exchange_weak(
            state,
            INIT_CANCELLED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(actual) => state = actual,
        }
    }
    if !s.init_job_pending.load(Ordering::Acquire) {
        finalize_stream(stream);
        return S_OK;
    }
    let sent = init_worker()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(InitJob::DropStream(stream));
    if let Err(back) = sent
        && let InitJob::DropStream(raw) = back.0
    {
        finalize_stream(raw);
    }
    S_OK
}

/// The command's block: its output is the input convolved (or passed
/// through, or silence; see the module comment). Convolution streams run it
/// on our threads ([`asynchronous`]) and complete it there; others at once.
pub extern "system" fn XDspSubmitCommand(
    stream: *mut Stream,
    command: *const Command,
    ticket: *mut u32,
) -> HRESULT {
    if stream.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a stream from `XDspActivate`, the title's command. Shared: our
    // threads may be running the stream's command before this one.
    let (s, command) = unsafe { (&*stream, &*command) };
    let status = s.status.get();
    // SAFETY: only the title's submitting thread writes `submitted`.
    let next = unsafe { std::ptr::read_volatile(&raw const (*status).submitted) }.wrapping_add(1);
    let input = if command.output.is_null() || command.input.is_null() {
        None
    } else {
        let frames = s.frames as usize;
        let samples = frames * s.channels as usize;
        // SAFETY: the title's input block, one block of the stream; copied
        // now, since it may be the output block and the title reuses it.
        let raw_in = unsafe { std::slice::from_raw_parts(command.input, samples) };
        let mut block = s
            .spare
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .unwrap_or_default();
        block.resize(samples, 0.0);
        if s.interleaved {
            let (left, right) = block.split_at_mut(frames);
            for (i, pair) in raw_in.chunks_exact(2).enumerate() {
                left[i] = pair[0];
                right[i] = pair[1];
            }
        } else {
            block.copy_from_slice(raw_in);
        }
        Some(block)
    };
    let job = Job {
        stream: s,
        input,
        ramp: Ramp {
            begin: command.begin,
            end: command.end,
        },
        output: command.output,
        ticket: next,
    };
    // SAFETY: the status block is read by title code on other threads.
    unsafe { std::ptr::write_volatile(&raw mut (*status).submitted, next) };
    if !ticket.is_null() {
        // SAFETY: optional out parameter.
        unsafe { ticket.write(next) };
    }
    if s.asynchronous {
        if s.in_flight.fetch_add(1, Ordering::AcqRel) != 0 {
            let late = LATE.fetch_add(1, Ordering::Relaxed);
            if late < 5 {
                tracing::warn!(
                    ticket = next,
                    "audio DSP: a block submitted while the stream's one before still runs on our threads (the title sees it late)"
                );
            }
        }
        let workers = workers();
        let sent = workers[s.id as usize % workers.len()]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(job);
        if let Err(back) = sent {
            run(back.0);
        }
    } else {
        run(job);
    }
    S_OK
}

/// Runs one block of a stream and completes its command.
fn run(job: Job) {
    let Job {
        stream,
        input,
        ramp,
        output,
        ticket,
    } = job;
    // SAFETY: see `Job`.
    let s = unsafe { &*stream };
    ensure_initialized(s, false);
    {
        let mut engine = s.engine.lock().unwrap_or_else(|e| e.into_inner());
        if !output.is_null() {
            let frames = s.frames as usize;
            let samples = frames * s.channels as usize;
            let Engine {
                work,
                flow,
                out_scratch,
            } = &mut *engine;
            out_scratch.resize(samples, 0.0);
            match (&mut *work, input.as_deref()) {
                (Work::Convolve(conv), Some(inp)) => conv.process(inp, out_scratch, ramp),
                (Work::Dry, Some(inp)) => {
                    for ch in 0..s.channels as usize {
                        let base = ch * frames;
                        let out = &mut out_scratch[base..base + frames];
                        for (i, (o, &v)) in
                            out.iter_mut().zip(&inp[base..base + frames]).enumerate()
                        {
                            *o = v * ramp.at(i, frames);
                        }
                    }
                }
                _ => out_scratch.fill(0.0),
            }
            // SAFETY: the title's output buffer holds one block of the stream,
            // one channel after the other when deinterleaved (the title's
            // `FUN_1443b2a40` reads it back that way), else interleaved.
            let out = unsafe { std::slice::from_raw_parts_mut(output, samples) };
            if s.interleaved {
                let (left, right) = out_scratch.split_at(frames);
                for (i, pair) in out.chunks_exact_mut(2).enumerate() {
                    pair[0] = left[i];
                    pair[1] = right[i];
                }
            } else {
                out.copy_from_slice(out_scratch);
            }
            if let Some(inp) = input.as_deref()
                && !matches!(work, Work::Silence)
            {
                flow.note(inp, out_scratch);
            }
        }
    }
    if let Some(block) = input {
        s.spare
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(block);
    }
    let status = s.status.get();
    // SAFETY: the status block is read by title code on other threads; the
    // output is written before `completed` says so.
    unsafe {
        std::ptr::write_volatile(&raw mut (*status).result, S_OK);
        std::sync::atomic::fence(Ordering::Release);
        std::ptr::write_volatile(&raw mut (*status).completed, ticket);
    }
    if s.asynchronous {
        s.in_flight.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dsp",
        dlls: &["chad.dll"],
        exports: vec![
            hle_export!(XDspConnectWithMaximumStreamLimit),
            hle_export!(XDspDisconnect),
            hle_export!(XDspActivate),
            hle_export!(XDspDeactivate),
            hle_export!(XDspSubmitCommand),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convolution_stream_as_the_title_drives_it() {
        let mut base = vec![0u8; 0x10_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                base.as_mut_ptr().cast(),
                0x10_0000,
                24,
                0x80,
                1,
                &mut dsp
            ),
            S_OK
        );
        let ir = vec![0f32; 0x800];
        // Stereo convolution with option 2, as the title asks for.
        let desc = StreamDesc {
            kind: CONVOLUTION,
            options: 2,
            frames: 0x400,
            channels: 2,
            ir_floats: 0x800,
            ir: ir.as_ptr(),
        };
        let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
        assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
        let mut output = vec![1f32; 0x800];
        let input = vec![0.5f32; 0x800];
        let command = Command {
            begin: 1.0,
            end: 1.0,
            input: input.as_ptr(),
            output: output.as_mut_ptr(),
            reserved: 0,
        };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        // SAFETY: the stream's status block.
        let (completed, result) = unsafe { ((*status).completed, (*status).result) };
        assert_eq!((completed, result), (ticket, S_OK));
        assert!(output.iter().all(|&s| s == 0.0));
        assert_eq!(XDspDeactivate(stream), S_OK);

        // A response that delays by 3 samples and halves, given in place
        // (input and output the same block, as the title's submix does).
        let mut ir = vec![0f32; 0x800];
        ir[3] = 0.5;
        let desc = StreamDesc {
            ir: ir.as_ptr(),
            ..desc
        };
        assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
        let mut block: Vec<f32> = (0..0x800).map(|i| (i % 7) as f32 / 7.0).collect();
        let original = block.clone();
        let command = Command {
            begin: 1.0,
            end: 1.0,
            input: block.as_ptr(),
            output: block.as_mut_ptr(),
            reserved: 0,
        };
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        for channel in 0..2 {
            let (got, sent) = (
                &block[channel * 0x400..][..0x400],
                &original[channel * 0x400..][..0x400],
            );
            assert!(got[..3].iter().all(|v| v.abs() < 1e-5));
            for i in 3..0x400 {
                assert!((got[i] - 0.5 * sent[i - 3]).abs() < 1e-4);
            }
        }
        assert_eq!(XDspDeactivate(stream), S_OK);

        // Mono streams refuse stereo options; transforms are mono only.
        let bad = StreamDesc {
            channels: 1,
            ..desc
        };
        assert_eq!(
            XDspActivate(dsp, &bad, &mut status, &mut stream),
            E_INVALIDARG
        );
        let transform = StreamDesc {
            kind: 2,
            options: 0,
            channels: 1,
            ir_floats: 0,
            ir: std::ptr::null(),
            ..desc
        };
        assert_eq!(
            XDspActivate(dsp, &transform, &mut status, &mut stream),
            S_OK
        );
        assert_eq!(XDspDeactivate(stream), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// Blocks convolved on our threads come out bit for bit as at once, in
    /// order, each complete when its ticket is, interleaved and in place as
    /// the title's submix gives them.
    #[test]
    fn convolves_on_our_threads_as_at_once() {
        let mut base = vec![0u8; 0x10_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                base.as_mut_ptr().cast(),
                0x10_0000,
                24,
                8,
                2,
                &mut dsp
            ),
            S_OK
        );
        let p = 0x400usize;
        // A long decaying response as samples: several partitions.
        let taps = 8 * p;
        let ir: Vec<f32> = (0..taps)
            .map(|i| ((i * 37 % 101) as f32 / 101.0 - 0.5) * (-(i as f32) / 2000.0).exp())
            .collect();
        let desc = StreamDesc {
            kind: CONVOLUTION,
            options: 0,
            frames: p as u32,
            channels: 2,
            ir_floats: taps as u32,
            ir: ir.as_ptr(),
        };
        let blocks = 40;
        let mut outputs = Vec::new();
        for on_threads in [false, true] {
            let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
            assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
            // SAFETY: the stream just made, before any command.
            unsafe { (*stream).asynchronous = on_threads };
            // SAFETY: as above.
            let convolved = matches!(
                unsafe { &(*stream).engine }.lock().unwrap().work,
                Work::Convolve(_)
            );
            assert!(convolved, "not convolved");
            let mut all = Vec::new();
            for b in 0..blocks {
                let mut block: Vec<f32> = (0..2 * p)
                    .map(|i| {
                        (((i + 13 * b) * 7919 % 211) as f32 / 211.0 - 0.5)
                            * if b % 9 == 4 { 0.0 } else { 1.0 }
                    })
                    .collect();
                let command = Command {
                    begin: (b % 3) as f32 / 2.0,
                    end: ((b + 1) % 3) as f32 / 2.0,
                    input: block.as_ptr(),
                    output: block.as_mut_ptr(),
                    reserved: 0,
                };
                let mut ticket = 0;
                assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
                assert_eq!(ticket, b as u32 + 1);
                let since = std::time::Instant::now();
                // SAFETY: the stream's status block.
                while unsafe { std::ptr::read_volatile(&(*status).completed) } != ticket {
                    assert!(since.elapsed().as_secs() < 10, "block {b} never completed");
                    std::thread::yield_now();
                }
                std::sync::atomic::fence(Ordering::Acquire);
                all.extend_from_slice(&block);
            }
            assert_eq!(XDspDeactivate(stream), S_OK);
            assert!(all.iter().any(|v| v.abs() > 1e-3), "silent");
            outputs.push(all);
        }
        assert!(
            outputs[0]
                .iter()
                .map(|v| v.to_bits())
                .eq(outputs[1].iter().map(|v| v.to_bits())),
            "differs on our threads"
        );
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    /// A stereo response in the DSP's blocks (the left channel passes, the
    /// right delays by 2 and halves), on an interleaved stereo stream, with
    /// a fade over the block.
    #[test]
    fn interleaved_stereo_with_a_stereo_response_and_a_ramp() {
        let mut base = vec![0u8; 0x10_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                base.as_mut_ptr().cast(),
                0x10_0000,
                24,
                8,
                2,
                &mut dsp
            ),
            S_OK
        );
        let p = 0x200usize;
        let blocks = 4;
        let per = blocks * 2 * p;
        let mut ir = vec![0f32; 2 * per];
        let tau = 2.0 * std::f64::consts::PI;
        for (c, (delay, gain)) in [(0usize, 1.0f64), (2, 0.5)].into_iter().enumerate() {
            for b in 0..p {
                // Block 0: the partition in its second half; block 1: first.
                for (k, at) in [(0usize, p + delay), (1, delay)] {
                    let a = -tau * (at * b) as f64 / (2 * p) as f64;
                    ir[c * per + k * 2 * p + 2 * b] = (gain * a.cos()) as f32;
                    ir[c * per + k * 2 * p + 2 * b + 1] =
                        if b == 0 { 0.0 } else { (gain * a.sin()) as f32 };
                }
            }
        }
        let desc = StreamDesc {
            kind: CONVOLUTION,
            options: STEREO_RESPONSE,
            frames: p as u32,
            channels: 2,
            ir_floats: per as u32,
            ir: ir.as_ptr(),
        };
        let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
        assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
        let left = |j: usize| 0.25 + (j % 5) as f32 / 10.0;
        let right = |j: usize| (j % 7) as f32 / 7.0 - 0.5;
        let mut block: Vec<f32> = (0..p).flat_map(|j| [left(j), right(j)]).collect();
        let command = Command {
            begin: 1.0,
            end: 0.0,
            input: block.as_ptr(),
            output: block.as_mut_ptr(),
            reserved: 0,
        };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        for j in 0..p {
            let scale = 1.0 - j as f32 / p as f32;
            let want_r = if j >= 2 { 0.5 * right(j - 2) } else { 0.0 };
            assert!((block[2 * j] - left(j) * scale).abs() < 1e-3, "left {j}");
            assert!(
                (block[2 * j + 1] - want_r * scale).abs() < 1e-3,
                "right {j}"
            );
        }
        assert_eq!(XDspDeactivate(stream), S_OK);
        assert_eq!(XDspDisconnect(dsp), S_OK);
    }

    #[test]
    fn spare_ir_pool_reuses_allocation_and_bounds_capacity() {
        let mut pool = IrPool::new();
        let large = vec![1.0f32; 4096];
        let cap = large.capacity();
        let ptr = large.as_ptr();
        pool.put(large);
        let reused = pool.take(&[0.25, 0.75]);
        assert_eq!(reused, [0.25, 0.75]);
        assert_eq!(reused.capacity(), cap);
        assert_eq!(reused.as_ptr(), ptr);
        let huge = Vec::<f32>::with_capacity(MAX_SPARE_IR_FLOATS + 64);
        pool.put(huge);
        assert!(pool.bufs.is_empty());
    }

    #[test]
    fn cancelled_async_init_deactivates_without_blocking_and_cleans_up() {
        let mut base = vec![0u8; 0x10_0000];
        let mut dsp = std::ptr::null_mut();
        assert_eq!(
            XDspConnectWithMaximumStreamLimit(
                base.as_mut_ptr().cast(),
                0x10_0000,
                24,
                4,
                2,
                &mut dsp
            ),
            S_OK
        );
        // SAFETY: `XDspConnectWithMaximumStreamLimit` initialized `dsp`.
        let dsp_ref = unsafe { &*dsp };
        dsp_ref.active.store(1, Ordering::Release);
        let ir = vec![0.01f32; 512];
        let stream = Box::into_raw(Box::new(Stream {
            dsp,
            frames: 512,
            channels: 1,
            interleaved: false,
            status: Box::new(UnsafeCell::new(Status {
                submitted: 0,
                completed: 0,
                reserved: 0,
                result: S_OK,
            })),
            id: 999,
            asynchronous: true,
            init_state: AtomicU8::new(INIT_QUEUED),
            init_job_pending: AtomicBool::new(true),
            in_flight: AtomicU32::new(0),
            engine: Mutex::new(Engine {
                work: Work::Pending(Box::new(PendingConvolve {
                    options: 0,
                    frames: 512,
                    channels: 1,
                    ir_floats: 512,
                    ir: take_spare_ir(&ir),
                    id: 999,
                })),
                flow: Flow {
                    id: 999,
                    ..Flow::default()
                },
                out_scratch: vec![0.0f32; 512],
            }),
            spare: Mutex::new(Vec::new()),
        }));
        {
            let worker = init_worker().lock().unwrap_or_else(|e| e.into_inner());
            worker.send(InitJob::Init(stream)).unwrap();
        }
        assert_eq!(XDspDeactivate(stream), S_OK);
        // `dsp.active` drops to 0 immediately even while init/drop are handled asynchronously.
        assert_eq!(dsp_ref.active.load(Ordering::Acquire), 0);
        // Disconnect must succeed immediately after deactivation without waiting for `DropStream`.
        assert_eq!(XDspDisconnect(dsp), S_OK);
        // Flush `victory-dsp-init` so `Init` + `DropStream` finish cleanly before test exit.
        let (tx, rx) = channel();
        {
            let worker = init_worker().lock().unwrap_or_else(|e| e.into_inner());
            worker.send(InitJob::Sync(tx)).unwrap();
        }
        rx.recv().unwrap();
    }

    #[test]
    fn convolution_work_slice_caches_shared_spectra() {
        let p = 512usize;
        let mut ir = vec![0.0f32; p * 4];
        for (i, v) in ir.iter_mut().enumerate() {
            *v = (-(i as f32) / 100.0).exp() * 0.25;
        }
        let w1 = convolution_work_slice(0, p as u32, 1, ir.len() as u32, &ir, 1000);
        let w2 = convolution_work_slice(0, p as u32, 2, ir.len() as u32, &ir, 1001);
        match (w1, w2) {
            (Work::Convolve(c1), Work::Convolve(c2)) => {
                assert!(Arc::ptr_eq(c1.spectra(), c2.spectra()));
            }
            _ => panic!("expected convolve work"),
        }
    }
}
