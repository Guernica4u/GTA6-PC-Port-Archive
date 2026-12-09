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
//! `VICTORY_REVERB_BYPASS=1` (off by default) skips that convolution work:
//! every convolution (impulse-response) stream passes its sound through dry,
//! scaled by the command's ramp as `VICTORY_DSP_CONVOLUTION=dry` does, and no
//! other DSP block changes. Said once in the log.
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
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};

use convolve::{Convolver, Layout, Ramp};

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

/// Whether convolution (reverb) streams skip their convolution
/// (`VICTORY_REVERB_BYPASS=1`; off unless asked): their blocks pass through
/// dry, so the convolution's CPU work is not done. Other DSP blocks are not
/// affected.
fn reverb_bypass() -> bool {
    static BYPASS: OnceLock<bool> = OnceLock::new();
    *BYPASS.get_or_init(|| {
        let bypass = parse_reverb_bypass(std::env::var("VICTORY_REVERB_BYPASS").ok().as_deref());
        if bypass {
            tracing::info!(
                "audio DSP: reverb convolution bypassed (VICTORY_REVERB_BYPASS=1): impulse-response \
                 streams pass their sound through dry and are not convolved"
            );
        }
        bypass
    })
}

/// Parses `VICTORY_REVERB_BYPASS`: on for `1`, `true`, `yes` or `on` (any
/// case, trimmed); off for nothing, empty or its off spellings; anything else
/// stays off (the default) with one warning.
fn parse_reverb_bypass(value: Option<&str>) -> bool {
    let Some(value) = value else { return false };
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "no" | "off" => false,
        "1" | "true" | "yes" | "on" => true,
        other => {
            tracing::warn!(
                value = other,
                "VICTORY_REVERB_BYPASS: expected 1 (or 0); the reverb is not bypassed"
            );
            false
        }
    }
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
    active: Mutex<u32>,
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

// SAFETY: the stream outlives its commands in flight (`XDspDeactivate`
// waits for them); the output block is the title's, untouched by it until
// the command completes, as on the console.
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

/// What a stream's commands do with their blocks.
enum Work {
    Silence,
    Dry,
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

/// What a convolution stream does with `ir`, logged: `mode` is
/// `VICTORY_DSP_CONVOLUTION`, `bypass` is [`reverb_bypass`] (both explicit so
/// the tests need no environment).
fn convolution_work(desc: &StreamDesc, id: u32, mode: Mode, bypass: bool) -> Work {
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
    let p = frames as usize;
    let analysis = convolve::analyse(ir, ir_channels, p);
    let layout = match mode {
        Mode::Auto => analysis.layout,
        Mode::Samples => Some(match analysis.layout {
            Some(Layout::Samples { planar }) => Layout::Samples { planar },
            _ => Layout::Samples { planar: false },
        }),
        Mode::Dry | Mode::Silent => None,
    };
    let max_taps = (max_ir_seconds() * RATE) as usize;
    let work = if bypass {
        // The reverb block: its sound passes through unconvolved rather than
        // costing the convolution's CPU (VICTORY_REVERB_BYPASS).
        Work::Dry
    } else {
        match (mode, layout) {
            (Mode::Silent, _) => Work::Silence,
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
        }
    };
    let (what, partitions) = match &work {
        Work::Silence => ("silence", 0),
        Work::Dry if bypass => ("dry (reverb bypass)", 0),
        Work::Dry => ("dry", 0),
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
    if !bypass && mode == Mode::Auto && analysis.layout.is_none() && id < LOGGED_ACTIVATIONS {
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
    let dsp = Box::new(Dsp {
        max_streams,
        active: Mutex::new(0),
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
        let mut active = dsp.active.lock().unwrap_or_else(|e| e.into_inner());
        if *active >= dsp.max_streams {
            return E_OUTOFMEMORY;
        }
        *active += 1;
    }
    let id = ACTIVATIONS.fetch_add(1, Ordering::Relaxed);
    let work = if kind == CONVOLUTION {
        convolution_work(desc, id, mode(), reverb_bypass())
    } else {
        Work::Silence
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
        asynchronous: matches!(work, Work::Convolve(_)) && asynchronous(),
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
    // SAFETY: checked non-null.
    unsafe {
        status.write(new.status.get().cast_const());
        stream.write(Box::into_raw(new));
    }
    S_OK
}

pub extern "system" fn XDspDeactivate(stream: *mut Stream) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspActivate`; deactivated once.
    let in_flight = unsafe { &(*stream).in_flight };
    let since = std::time::Instant::now();
    while in_flight.load(Ordering::Acquire) != 0 {
        if since.elapsed() > std::time::Duration::from_secs(5) {
            tracing::warn!(
                "audio DSP: a stream's commands still running after 5 s; the stream is left in place"
            );
            return S_OK;
        }
        std::thread::yield_now();
    }
    // SAFETY: as above; no command of it runs any more.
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
    drop(engine);
    // SAFETY: the connection outlives its streams.
    let dsp = unsafe { &*stream.dsp };
    *dsp.active.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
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
            match input.as_deref() {
                Some(inp) => block(work, inp, out_scratch, frames, s.channels as usize, ramp),
                None => out_scratch.fill(0.0),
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

/// One block of a stream's work: `out` (one channel after the other) gets
/// `input` convolved, passed through scaled by `ramp`, or silence.
fn block(
    work: &mut Work,
    input: &[f32],
    out: &mut [f32],
    frames: usize,
    channels: usize,
    ramp: Ramp,
) {
    match work {
        Work::Convolve(conv) => conv.process(input, out, ramp),
        Work::Dry => {
            for ch in 0..channels {
                let base = ch * frames;
                for (i, (o, &v)) in out[base..base + frames]
                    .iter_mut()
                    .zip(&input[base..base + frames])
                    .enumerate()
                {
                    *o = v * ramp.at(i, frames);
                }
            }
        }
        Work::Silence => out.fill(0.0),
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

    /// `VICTORY_REVERB_BYPASS`: off unless an on spelling is set; malformed
    /// values stay off, the default.
    #[test]
    fn reverb_bypass_switch_defaults_off_and_parses() {
        for off in [
            None,
            Some(""),
            Some("   "),
            Some("0"),
            Some("off"),
            Some("false"),
            Some("no"),
            Some(" OFF "),
        ] {
            assert!(!parse_reverb_bypass(off), "{off:?} must stay off");
        }
        for on in [
            Some("1"),
            Some("true"),
            Some("yes"),
            Some("on"),
            Some(" 1 "),
            Some("TRUE"),
        ] {
            assert!(parse_reverb_bypass(on), "{on:?} must bypass");
        }
        for malformed in [Some("2"), Some("1x"), Some("bypass"), Some("-1")] {
            assert!(
                !parse_reverb_bypass(malformed),
                "{malformed:?} falls back to the default"
            );
        }
    }

    /// The switch skips only the convolution: its streams pass the dry input
    /// through; without it the block is convolved exactly as before.
    #[test]
    fn reverb_bypass_passes_the_dry_block_and_keeps_the_convolution() {
        let p = 0x400usize;
        // A response that delays by 3 samples and halves, as plain samples.
        let mut ir = vec![0f32; p];
        ir[3] = 0.5;
        let desc = StreamDesc {
            kind: CONVOLUTION,
            options: DEINTERLEAVED,
            frames: p as u32,
            channels: 2,
            ir_floats: p as u32,
            ir: ir.as_ptr(),
        };
        let input: Vec<f32> = (0..2 * p).map(|i| (i % 11) as f32 / 11.0 - 0.5).collect();

        let mut bypassed = convolution_work(&desc, 0, Mode::Auto, true);
        assert!(
            matches!(bypassed, Work::Dry),
            "the bypass does not plan dry work"
        );
        let mut got = vec![0f32; 2 * p];
        block(&mut bypassed, &input, &mut got, p, 2, Ramp::ONE);
        assert!(
            got.iter()
                .map(|v| v.to_bits())
                .eq(input.iter().map(|v| v.to_bits())),
            "the bypass must return the dry input unchanged"
        );

        let mut convolved = convolution_work(&desc, 0, Mode::Auto, false);
        assert!(
            matches!(convolved, Work::Convolve(_)),
            "the default must still convolve"
        );
        let mut got = vec![0f32; 2 * p];
        block(&mut convolved, &input, &mut got, p, 2, Ramp::ONE);
        for ch in 0..2 {
            let (out, inp) = (&got[ch * p..][..p], &input[ch * p..][..p]);
            assert!(
                out[..3].iter().all(|v| v.abs() < 1e-5),
                "channel {ch} has a pre-delay"
            );
            for i in 3..p {
                assert!(
                    (out[i] - 0.5 * inp[i - 3]).abs() < 1e-4,
                    "channel {ch}, sample {i}"
                );
            }
        }
    }
}
