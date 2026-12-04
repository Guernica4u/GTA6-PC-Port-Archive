//! The console's audio DSP (`chad.dll`): streams that convolve blocks of
//! float samples with an impulse response (reverb), or run other block
//! transforms, on a coprocessor.
//!
//! A title connects once with a memory block for the DSP, activates
//! streams, and submits one command per block (gains, an input and an
//! output buffer). Activation hands back a status block whose second word is
//! the ticket of the last completed command and whose fourth is its result;
//! the title checks it one block later and treats a late command as an
//! overrun. Commands complete when submitted here.
//!
//! Convolutions are computed here, as the coprocessor would ([`conv`]): a
//! response comes in 2048-float blocks, block `k` the 2048-point spectrum of
//! the response's samples `(k-1)*1024 .. (k+1)*1024` (the first half of block
//! 0 zeros), bins 0 to 1023 as interleaved real and imaginary parts (no
//! Nyquist bin), then a footer block whose first word is `0xFFFFACE1`. Read
//! that way, the halves of neighbouring blocks agree to float rounding on all
//! 27 responses one play activated, and the speaker filters peak at 1.0. Each
//! block of input is transformed zero-padded, multiplied with every block
//! against the input it lines up with, and the second half of the inverse is
//! the output: the convolution with no latency of its own.
//!
//! Mono streams of 1024 frames are convolved (all the title activates). Any
//! other shape, or `VICTORY_DSP_REVERB=0`: a speaker filter (nearly all of the
//! response's energy in its first ~64 ms, like the phone that carries
//! callers' voices) passes its input through louder and every other output
//! is silence, so reverb returns are dry.
// shortcut: block transforms (kind 2) give silence; stereo or 512-frame
// convolutions are not computed (their layout is not seen).
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

const CONVOLUTION: u32 = 1;
/// Option bits that need a stereo stream, and one convolution refuses.
const STEREO_OPTIONS: u32 = 2 | 8;
const NOT_FOR_CONVOLUTION: u32 = 4;
const PASS_GAIN: f32 = 5.0;

/// Share of a response's energy in its first [`EARLY_BLOCKS`] blocks at or
/// above which its convolution passes the input through (see [`passes`]).
const PASS_EARLY_SHARE: f32 = 0.98;
/// Blocks of the coprocessor's layout: 2048 floats each (one 1024-frame
/// partition); 3 of them are about 64 ms.
const BLOCK_FLOATS: usize = 2048;
const EARLY_BLOCKS: usize = 3;
/// First word of the trailing block that is not a partition.
const FOOTER_MAGIC: u32 = 0xFFFF_ACE1;
/// The most floats of a response that are read: the title's largest has
/// 243712 (119 blocks).
const MAX_IR_FLOATS: u32 = 0x8_0000;

/// The share of a response's energy in its first [`EARLY_BLOCKS`] blocks,
/// the trailing footer block left out. Each block holds the spectrum of one
/// partition, so its energy is that partition's (Parseval), whatever the
/// bin order. `None` when there is nothing to measure or it is not finite.
/// Only whole blocks count: a response shorter than one block, or a lone
/// footer, gives `None` (no pass). [`response_of`] gives only whole blocks.
fn early_share(response: &[f32]) -> Option<f32> {
    let mut blocks = response.len() / BLOCK_FLOATS;
    if blocks > 0 && response[(blocks - 1) * BLOCK_FLOATS].to_bits() == FOOTER_MAGIC {
        blocks -= 1;
    }
    let energy = |b: usize| -> f64 {
        response[b * BLOCK_FLOATS..(b + 1) * BLOCK_FLOATS]
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum()
    };
    let total: f64 = (0..blocks).map(energy).sum();
    let early: f64 = (0..blocks.min(EARLY_BLOCKS)).map(energy).sum();
    (total.is_finite() && total > 0.0).then(|| (early / total) as f32)
}

/// Whether a stream's commands pass their input through louder instead of
/// giving silence. The transforms are not computed (see the module notes):
/// a speaker filter (a phone caller's voice), whose response is over within
/// a few blocks, is near enough to its input; a room's reverb is not, and
/// passed it would come back as a second, louder copy of the dry sound (an
/// echo on speech indoors). Of the title's 227 responses, 41 have at least
/// 98% of their energy in the first three blocks and the rest under 95%.
fn passes(kind: u32, response: &[f32]) -> (bool, Option<f32>) {
    if kind != CONVOLUTION {
        return (false, None);
    }
    let share = early_share(response);
    (share.is_some_and(|s| s >= PASS_EARLY_SHARE), share)
}

/// The response a description names, empty when it names none or one that
/// is not whole blocks or is larger than [`MAX_IR_FLOATS`]: the size comes
/// from the title's description, so it bounds the read. Activation does not
/// refuse such a response (it never did): it only does not pass.
fn response_of(desc: &StreamDesc) -> &[f32] {
    let (ir, ir_floats) = (desc.ir, desc.ir_floats);
    if ir.is_null()
        || ir_floats == 0
        || ir_floats > MAX_IR_FLOATS
        || !(ir_floats as usize).is_multiple_of(BLOCK_FLOATS)
    {
        &[]
    } else {
        // SAFETY: the title's description names `ir_floats` floats at `ir`,
        // read during activation as the hardware would.
        unsafe { std::slice::from_raw_parts(ir, ir_floats as usize) }
    }
}

/// Logs each stream shape the first time it is activated, at info level, so a
/// play log shows which impulse responses the title uses and which pass.
fn note_shape(desc: &StreamDesc, passes: bool, early_share: Option<f32>) {
    static SEEN: Mutex<Vec<(u32, u32, u32, u32, u32)>> = Mutex::new(Vec::new());
    let (kind, options, frames, channels, ir_floats) = (
        desc.kind,
        desc.options,
        desc.frames,
        desc.channels,
        desc.ir_floats,
    );
    let key = (kind, options, frames, channels, ir_floats);
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if seen.contains(&key) || seen.len() >= 256 {
            return;
        }
        seen.push(key);
    }
    tracing::info!(
        kind,
        options,
        frames,
        channels,
        ir_floats,
        passes,
        early_share = early_share.unwrap_or(f32::NAN),
        "audio DSP stream shape first activated"
    );
}

pub(crate) struct Dsp {
    max_streams: u32,
    active: Mutex<u32>,
}

/// What activation describes.
#[repr(C, packed)]
pub(crate) struct StreamDesc {
    kind: u32,
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: *const f32,
}

/// The status block a stream's owner polls.
#[repr(C)]
pub(crate) struct Status {
    submitted: u32,
    completed: u32,
    reserved: u32,
    result: HRESULT,
}

pub(crate) struct Stream {
    dsp: *mut Dsp,
    frames: u32,
    channels: u32,
    passes: bool,
    /// The first commands' gains still to log, when dumping.
    gains_to_log: u32,
    shared: Arc<Shared>,
}

/// What a stream shares with the DSP thread ([`dsp_thread`]): the status
/// block the title polls (where activation told it), and the convolution
/// for the shapes [`conv`] knows (`convolves`). Deactivation sets
/// `stopped`, so the stream's queued commands skip their work, then takes the
/// convolution out under its lock, so a command the thread runs after that
/// writes nothing into the title's buffers.
pub(crate) struct Shared {
    status: UnsafeCell<Status>,
    convolves: bool,
    stopped: AtomicBool,
    conv: Mutex<Option<conv::Convolver>>,
}

// SAFETY: the status block is only written through `volatile` stores (by
// the submitting thread before a command is queued, then by the DSP thread
// for that command), and read by the title as the hardware's would be.
unsafe impl Sync for Shared {}

impl Shared {
    fn status(&self) -> *mut Status {
        self.status.get()
    }

    /// The command with `ticket` done: its output written before the title
    /// can see it complete.
    fn complete(&self, ticket: u32) {
        std::sync::atomic::fence(Ordering::Release);
        let status = self.status();
        // SAFETY: the stream's status block, polled by the title.
        unsafe {
            std::ptr::write_volatile(&raw mut (*status).result, S_OK);
            std::ptr::write_volatile(&raw mut (*status).completed, ticket);
        }
    }
}

/// A convolution command for the DSP thread: its input copied at
/// submission (not-finite samples as silence), its output the title's
/// buffer (or none: the block still enters the convolution).
struct Job {
    shared: Arc<Shared>,
    input: Option<Box<[f32]>>,
    output: *mut f32,
    samples: usize,
    gains: [f32; 2],
    ticket: u32,
}

// SAFETY: `output` is the title's block for this command, which it reads
// only once the command is complete; it is written under the stream's
// convolution lock, which deactivation takes before the stream goes.
unsafe impl Send for Job {}

impl Job {
    fn run(self) {
        // A stream being deactivated: its queue drains without the work, so
        // deactivation waits for at most the command running now.
        if !self.shared.stopped.load(Ordering::Acquire) {
            let mut conv = self.shared.conv.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(conv) = conv.as_mut() {
                let mut scratch = Vec::new();
                let output: &mut [f32] = if self.output.is_null() {
                    scratch.resize(self.samples, 0.0);
                    &mut scratch
                } else {
                    // SAFETY: see `Job`'s `Send`.
                    unsafe { std::slice::from_raw_parts_mut(self.output, self.samples) }
                };
                conv.run(self.input.as_deref(), self.gains[0], output, self.gains[1]);
            }
        }
        self.shared.complete(self.ticket);
    }
}

/// Convolutions run on a thread of their own, "victory DSP", as they run
/// beside the processor on the console: the title's mixer only queues them
/// and finds them done a block later. The thread asks for the priority the
/// title gives its own audio threads (time critical), so a busy processor
/// does not hold a block back. `None` if it could not be started (they run in
/// the call then).
fn dsp_thread() -> Option<&'static Sender<Job>> {
    static THREAD: OnceLock<Option<Sender<Job>>> = OnceLock::new();
    THREAD
        .get_or_init(|| {
            let (send, receive) = std::sync::mpsc::channel::<Job>();
            match std::thread::Builder::new()
                .name("victory DSP".into())
                .spawn(move || {
                    #[cfg(windows)]
                    // SAFETY: this thread's own pseudo-handle.
                    unsafe {
                        use windows_sys::Win32::System::Threading::{
                            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
                        };
                        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                    }
                    while let Ok(job) = receive.recv() {
                        job.run();
                    }
                }) {
                Ok(_) => Some(send),
                Err(e) => {
                    tracing::warn!(%e, "audio DSP: no thread of its own; convolutions run in the call");
                    None
                }
            }
        })
        .as_ref()
}

/// One block of work.
#[repr(C)]
pub(crate) struct Command {
    gains: [f32; 2],
    input: *const f32,
    output: *mut f32,
    reserved: u64,
}

pub(crate) extern "system" fn XDspConnectWithMaximumStreamLimit(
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

pub(crate) extern "system" fn XDspDisconnect(dsp: *mut Dsp) -> HRESULT {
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

/// `VICTORY_DSP_DUMP=1`: every distinct impulse response a stream is
/// activated with is written to `<data>/dsp-dump`, and activations and the
/// first commands' gains are logged, so the coprocessor's layout can be
/// worked out from what the title hands it.
fn dump_dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if std::env::var("VICTORY_DSP_DUMP").ok().as_deref() != Some("1") {
            return None;
        }
        let data = std::env::var_os("VICTORY_DATA_DIR").filter(|v| !v.is_empty())?;
        let dir = PathBuf::from(data).join("dsp-dump");
        std::fs::create_dir_all(&dir).ok()?;
        tracing::info!(dir = %dir.display(), "audio DSP: dumping impulse responses");
        Some(dir)
    })
    .as_ref()
}

fn dump_ir(dir: &std::path::Path, desc: &StreamDesc) {
    static SEEN: Mutex<Option<HashSet<u64>>> = Mutex::new(None);
    static NEXT: Mutex<u32> = Mutex::new(0);
    let (kind, options, frames, channels, ir_floats, ir) = (
        desc.kind,
        desc.options,
        desc.frames,
        desc.channels,
        desc.ir_floats,
        desc.ir,
    );
    let bytes: &[u8] = if ir.is_null() || ir_floats == 0 {
        &[]
    } else {
        // SAFETY: the title's impulse response, `ir_floats` floats long.
        unsafe { std::slice::from_raw_parts(ir.cast::<u8>(), ir_floats as usize * 4) }
    };
    let hash = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut h);
        h.finish()
    };
    let new = SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(hash);
    let short = format!("{:08x}", hash >> 32);
    tracing::info!(
        kind,
        options,
        frames,
        channels,
        ir_floats,
        ir = ?ir,
        hash = %short,
        new,
        "audio DSP stream activated"
    );
    if new && !bytes.is_empty() {
        let n = {
            let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
            *next += 1;
            *next
        };
        let name =
            format!("{n:04}-k{kind}-o{options:x}-f{frames}-c{channels}-n{ir_floats}-{short}.f32");
        if let Err(e) = std::fs::write(dir.join(&name), bytes) {
            tracing::warn!(%e, name, "audio DSP: impulse response not dumped");
        }
    }
}

pub(crate) extern "system" fn XDspActivate(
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
    let dumping = dump_dir();
    if let Some(dir) = dumping {
        dump_ir(dir, desc);
    }
    let (kind, options, frames, channels, ir_floats) = (
        desc.kind,
        desc.options,
        desc.frames,
        desc.channels,
        desc.ir_floats,
    );
    let response = response_of(desc);
    let (passes, share) = passes(kind, response);
    note_shape(desc, passes, share);
    let conv = (kind == CONVOLUTION && channels == 1 && frames as usize == conv::N && reverb_on())
        .then(|| conv::Convolver::new(response))
        .flatten();
    if let Some(c) = &conv
        && let Some(what) = c.unlike_the_layout()
    {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                ir_floats,
                what,
                "audio DSP: a response not as the layout reads them"
            );
        });
    }
    tracing::debug!(
        kind,
        options,
        frames,
        channels,
        ir_floats,
        passes,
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
    let new = Box::new(Stream {
        dsp,
        frames,
        channels,
        passes,
        gains_to_log: if dumping.is_some() { 4 } else { 0 },
        shared: Arc::new(Shared {
            status: UnsafeCell::new(Status {
                submitted: 0,
                completed: 0,
                reserved: 0,
                result: S_OK,
            }),
            convolves: conv.is_some(),
            stopped: AtomicBool::new(false),
            conv: Mutex::new(conv),
        }),
    });
    // SAFETY: checked non-null.
    unsafe {
        status.write(new.shared.status().cast_const());
        stream.write(Box::into_raw(new));
    }
    S_OK
}

pub(crate) extern "system" fn XDspDeactivate(stream: *mut Stream) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspActivate`; deactivated once.
    let stream = unsafe { Box::from_raw(stream) };
    // A command of its own the DSP thread runs from now on writes nothing:
    // the title may free or reuse its buffers. Queued ones skip their work;
    // one running now finishes first, well under a millisecond.
    stream.shared.stopped.store(true, Ordering::Release);
    stream
        .shared
        .conv
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    // SAFETY: the connection outlives its streams.
    let dsp = unsafe { &*stream.dsp };
    *dsp.active.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
    S_OK
}

/// `VICTORY_DSP_REVERB=0`: convolutions are not computed; speaker filters,
/// by their shape, pass their input through louder and rooms are dry.
fn reverb_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_DSP_REVERB").ok().as_deref() != Some("0");
        if !on {
            tracing::info!("audio DSP: convolutions not computed (VICTORY_DSP_REVERB=0)");
        }
        on
    })
}

/// The gains a command carries: the title has only been seen to send
/// both at 1. They are taken as the input's and the output's, and the first
/// others are logged so a play shows them.
fn note_gains(gains: [f32; 2]) {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if gains != [1.0, 1.0] && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::info!(
            ?gains,
            "audio DSP: a command's gains are not 1 (taken as input and output gain)"
        );
    }
}

/// A convolution [`conv`] computes is queued for the DSP thread, which
/// writes its block and completes it (well within the block the title gives
/// it). Any other command completes at once: a speaker filter passes its
/// input through louder and any other output block is silence.
pub(crate) extern "system" fn XDspSubmitCommand(
    stream: *mut Stream,
    command: *const Command,
    ticket: *mut u32,
) -> HRESULT {
    if stream.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a stream from `XDspActivate`, the title's command.
    let (stream, command) = unsafe { (&mut *stream, &*command) };
    if stream.gains_to_log > 0 {
        stream.gains_to_log -= 1;
        let (gains, input, output) = (command.gains, command.input, command.output);
        let peak = if input.is_null() {
            0.0
        } else {
            let samples = (stream.frames * stream.channels) as usize;
            // SAFETY: the title's input buffer holds one block of the stream.
            unsafe { std::slice::from_raw_parts(input, samples) }
                .iter()
                .fold(0f32, |m, s| m.max(s.abs()))
        };
        tracing::info!(
            stream = ?(stream as *const Stream),
            ?gains,
            ?input,
            ?output,
            peak,
            "audio DSP command"
        );
    }
    let shared = &stream.shared;
    let status = shared.status();
    // SAFETY: the stream's status block; only this call moves `submitted`.
    let next = unsafe { std::ptr::read_volatile(&raw const (*status).submitted) }.wrapping_add(1);
    unsafe { std::ptr::write_volatile(&raw mut (*status).submitted, next) };
    if !ticket.is_null() {
        // SAFETY: optional out parameter.
        unsafe { ticket.write(next) };
    }
    let samples = (stream.frames * stream.channels) as usize;
    // Every command of a convolving stream goes to the DSP thread, so its
    // tickets complete in order.
    if shared.convolves {
        let gains = command.gains;
        note_gains(gains);
        // SAFETY: the title's input buffer holds one block of the stream.
        let input = (!command.input.is_null()).then(|| {
            unsafe { std::slice::from_raw_parts(command.input, samples) }
                .iter()
                .map(|&s| if s.is_finite() { s } else { 0.0 })
                .collect()
        });
        let job = Job {
            shared: shared.clone(),
            input,
            output: command.output,
            samples,
            gains,
            ticket: next,
        };
        match dsp_thread() {
            Some(thread) => {
                if let Err(e) = thread.send(job) {
                    e.0.run();
                }
            }
            None => job.run(),
        }
        return S_OK;
    }
    if !command.output.is_null() {
        if stream.passes && !command.input.is_null() {
            unsafe {
                std::ptr::copy(command.input, command.output, samples);
                for sample in std::slice::from_raw_parts_mut(command.output, samples) {
                    *sample = (*sample * PASS_GAIN).clamp(-1.0, 1.0);
                }
            }
        } else {
            // SAFETY: the title's output buffer holds one block of the stream.
            unsafe { std::ptr::write_bytes(command.output, 0, samples) };
        }
    }
    shared.complete(next);
    S_OK
}

/// The coprocessor's convolution, computed on the processor (see the module
/// notes for the response layout).
pub(crate) mod conv {
    use std::sync::OnceLock;

    /// Frames a block: the partition length.
    pub(crate) const N: usize = 1024;
    /// The transform size.
    const M: usize = 2 * N;
    /// Floats of a response block: `N` complex bins.
    const BLOCK: usize = 2 * N;

    /// A radix-2 transform of `M` points.
    struct Fft {
        /// `exp(-2πik/M)` for `k < M/2`.
        cos: Vec<f32>,
        sin: Vec<f32>,
        /// Each index's bit reversal.
        rev: Vec<u32>,
    }

    fn fft() -> &'static Fft {
        static FFT: OnceLock<Fft> = OnceLock::new();
        FFT.get_or_init(|| {
            let bits = M.trailing_zeros();
            Fft {
                cos: (0..M / 2)
                    .map(|k| (-2.0 * std::f64::consts::PI * k as f64 / M as f64).cos() as f32)
                    .collect(),
                sin: (0..M / 2)
                    .map(|k| (-2.0 * std::f64::consts::PI * k as f64 / M as f64).sin() as f32)
                    .collect(),
                rev: (0..M as u32)
                    .map(|i| i.reverse_bits() >> (32 - bits))
                    .collect(),
            }
        })
    }

    impl Fft {
        /// In place, unscaled; `inverse` turns the twiddles the other way.
        fn run(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
            debug_assert!(re.len() == M && im.len() == M);
            for i in 0..M {
                let j = self.rev[i] as usize;
                if i < j {
                    re.swap(i, j);
                    im.swap(i, j);
                }
            }
            let sign = if inverse { -1.0 } else { 1.0 };
            let mut len = 2;
            while len <= M {
                let half = len / 2;
                let step = M / len;
                for start in (0..M).step_by(len) {
                    for j in 0..half {
                        let (wr, wi) = (self.cos[j * step], sign * self.sin[j * step]);
                        let (a, b) = (start + j, start + j + half);
                        let vr = re[b] * wr - im[b] * wi;
                        let vi = re[b] * wi + im[b] * wr;
                        re[b] = re[a] - vr;
                        im[b] = im[a] - vi;
                        re[a] += vr;
                        im[a] += vi;
                    }
                }
                len *= 2;
            }
        }
    }

    /// One stream's convolution: the response's block spectra, the spectra
    /// of the last inputs (as many as blocks, newest at `at`), and scratch.
    pub(crate) struct Convolver {
        parts: usize,
        h_re: Vec<f32>,
        h_im: Vec<f32>,
        x_re: Vec<f32>,
        x_im: Vec<f32>,
        /// Which inputs held anything (silent ones are not multiplied).
        x_live: Vec<bool>,
        at: usize,
        /// Silent input blocks in a row: past `parts` the output is silence.
        quiet: usize,
        re: Vec<f32>,
        im: Vec<f32>,
        acc_re: Vec<f32>,
        acc_im: Vec<f32>,
        /// What of the response is not as the layout reads them, if any.
        unlike: Option<&'static str>,
    }

    impl Convolver {
        /// From a response in the coprocessor's layout: whole blocks, the
        /// footer block left out. `None` for none, or one not finite.
        pub(crate) fn new(response: &[f32]) -> Option<Self> {
            let mut parts = response.len() / BLOCK;
            if parts > 0 && response[(parts - 1) * BLOCK].to_bits() == super::FOOTER_MAGIC {
                parts -= 1;
            }
            let blocks = &response[..parts * BLOCK];
            if parts == 0 || !blocks.iter().all(|v| v.is_finite()) {
                return None;
            }
            let h_re: Vec<f32> = blocks.iter().step_by(2).copied().collect();
            let h_im: Vec<f32> = blocks.iter().skip(1).step_by(2).copied().collect();
            let unlike = unlike_the_layout(&h_re, &h_im, parts);
            Some(Convolver {
                parts,
                h_re,
                h_im,
                x_re: vec![0.0; parts * N],
                x_im: vec![0.0; parts * N],
                x_live: vec![false; parts],
                at: 0,
                quiet: usize::MAX,
                re: vec![0.0; M],
                im: vec![0.0; M],
                acc_re: vec![0.0; N],
                acc_im: vec![0.0; N],
                unlike,
            })
        }

        /// What of the response is not as the layout reads them: none of the
        /// title's responses so far (all 27 of one play).
        pub(crate) fn unlike_the_layout(&self) -> Option<&'static str> {
            self.unlike
        }

        /// One block: `input` (none is silence) times `gain_in`, convolved,
        /// times `gain_out` into `output`.
        pub(crate) fn run(
            &mut self,
            input: Option<&[f32]>,
            gain_in: f32,
            output: &mut [f32],
            gain_out: f32,
        ) {
            let output = &mut output[..N];
            let input = input
                .map(|i| &i[..N])
                .filter(|i| gain_in != 0.0 && i.iter().any(|&s| s != 0.0));
            self.at = (self.at + 1) % self.parts;
            let at = self.at;
            match input {
                None => {
                    self.x_live[at] = false;
                    self.quiet = self.quiet.saturating_add(1);
                    if self.quiet >= self.parts {
                        output.fill(0.0);
                        return;
                    }
                }
                Some(input) => {
                    self.quiet = 0;
                    for (r, &s) in self.re[..N].iter_mut().zip(input) {
                        *r = s * gain_in;
                    }
                    self.re[N..].fill(0.0);
                    self.im.fill(0.0);
                    fft().run(&mut self.re, &mut self.im, false);
                    self.x_re[at * N..(at + 1) * N].copy_from_slice(&self.re[..N]);
                    self.x_im[at * N..(at + 1) * N].copy_from_slice(&self.im[..N]);
                    self.x_live[at] = true;
                }
            }
            self.acc_re.fill(0.0);
            self.acc_im.fill(0.0);
            for k in 0..self.parts {
                let slot = (at + self.parts - k) % self.parts;
                if !self.x_live[slot] {
                    continue;
                }
                let (xr, xi) = (
                    &self.x_re[slot * N..(slot + 1) * N],
                    &self.x_im[slot * N..(slot + 1) * N],
                );
                let (hr, hi) = (
                    &self.h_re[k * N..(k + 1) * N],
                    &self.h_im[k * N..(k + 1) * N],
                );
                for b in 0..N {
                    self.acc_re[b] += xr[b] * hr[b] - xi[b] * hi[b];
                    self.acc_im[b] += xr[b] * hi[b] + xi[b] * hr[b];
                }
            }
            // The full spectrum of a real signal, no Nyquist bin, as stored.
            self.re[0] = self.acc_re[0];
            self.im[0] = 0.0;
            self.re[N] = 0.0;
            self.im[N] = 0.0;
            for b in 1..N {
                self.re[b] = self.acc_re[b];
                self.im[b] = self.acc_im[b];
                self.re[M - b] = self.acc_re[b];
                self.im[M - b] = -self.acc_im[b];
            }
            fft().run(&mut self.re, &mut self.im, true);
            let scale = gain_out / M as f32;
            for (o, &r) in output.iter_mut().zip(&self.re[N..]) {
                *o = r * scale;
            }
        }
    }

    /// Checks two things the layout counts on: bin 0 has no imaginary part
    /// (a packed real transform would keep the Nyquist bin there), and the
    /// first half of block 0 is silent (else it would act as a pre-echo
    /// within the block, and the output would not be the same at every
    /// time).
    fn unlike_the_layout(h_re: &[f32], h_im: &[f32], parts: usize) -> Option<&'static str> {
        if (0..parts).any(|k| h_im[k * N] != 0.0) {
            return Some("bin 0 has an imaginary part (a packed Nyquist bin?)");
        }
        let (mut re, mut im) = (vec![0f32; M], vec![0f32; M]);
        re[0] = h_re[0];
        for b in 1..N {
            re[b] = h_re[b];
            im[b] = h_im[b];
            re[M - b] = h_re[b];
            im[M - b] = -h_im[b];
        }
        fft().run(&mut re, &mut im, true);
        let energy = |r: &[f32]| r.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>();
        let (first, all) = (energy(&re[..N]), energy(&re));
        (all > 0.0 && first > all / 100.0).then_some("the first half of block 0 is not silent")
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_transform_is_the_discrete_fourier_transform() {
            let x: Vec<f32> = (0..M)
                .map(|i| ((i * 7919) % 101) as f32 / 50.0 - 1.0)
                .collect();
            let (mut re, mut im) = (x.clone(), vec![0.0; M]);
            fft().run(&mut re, &mut im, false);
            for k in [0, 1, 5, 333, N, M - 1] {
                let (mut sr, mut si) = (0f64, 0f64);
                for (n, &v) in x.iter().enumerate() {
                    let a = -2.0 * std::f64::consts::PI * (k * n) as f64 / M as f64;
                    sr += f64::from(v) * a.cos();
                    si += f64::from(v) * a.sin();
                }
                assert!(
                    (f64::from(re[k]) - sr).abs() < 1e-2 && (f64::from(im[k]) - si).abs() < 1e-2,
                    "bin {k}"
                );
            }
            fft().run(&mut re, &mut im, true);
            for (a, b) in re.iter().zip(&x) {
                assert!((a / M as f32 - b).abs() < 1e-4);
            }
        }

        /// A response in the coprocessor's layout: block `k` the spectrum of
        /// samples `(k-1)N .. (k+1)N`, bins 0..N interleaved, then the footer.
        /// A response of `p` partitions takes `p + 1` blocks: the last holds
        /// what its last partition gives the block after the input's.
        fn laid_out(h: &[f32]) -> Vec<f32> {
            let parts = h.len().div_ceil(N) + 1;
            let sample = |i: isize| {
                if i < 0 {
                    0.0
                } else {
                    h.get(i as usize).copied().unwrap_or(0.0)
                }
            };
            let mut out = Vec::new();
            for k in 0..parts as isize {
                let mut re: Vec<f32> = (0..M as isize)
                    .map(|n| sample((k - 1) * N as isize + n))
                    .collect();
                let mut im = vec![0.0; M];
                fft().run(&mut re, &mut im, false);
                for b in 0..N {
                    out.push(re[b]);
                    out.push(im[b]);
                }
            }
            let mut footer = vec![0.0; BLOCK];
            footer[0] = f32::from_bits(super::super::FOOTER_MAGIC);
            out.extend(footer);
            out
        }

        /// Block by block, with silences longer than the response between
        /// sounds, the output is the input convolved with the response. (Its
        /// samples come in equal pairs, so no window has a Nyquist bin, which
        /// the layout has no room for.)
        #[test]
        fn blocks_give_the_convolution_with_the_response() {
            let len = 3 * N + 300;
            let h: Vec<f32> = (0..len)
                .map(|i| {
                    let i = i & !1;
                    (-(i as f32) / 900.0).exp() * ((i * 31 % 17) as f32 / 8.5 - 1.0)
                })
                .collect();
            let mut c = Convolver::new(&laid_out(&h)).expect("a response");
            assert_eq!(c.parts, 5);
            let blocks = 16;
            let x: Vec<f32> = (0..blocks * N)
                .map(|i| match i / N {
                    0 | 1 | 9 => ((i * 13 % 29) as f32 / 14.5 - 1.0) * 0.5,
                    _ => 0.0,
                })
                .collect();
            let mut y = vec![0f32; blocks * N];
            for b in 0..blocks {
                let input = &x[b * N..(b + 1) * N];
                c.run(Some(input), 1.0, &mut y[b * N..(b + 1) * N], 1.0);
            }
            for (t, &got) in y.iter().enumerate() {
                let want: f64 = (0..=t.min(len - 1))
                    .map(|j| f64::from(h[j]) * f64::from(x[t - j]))
                    .sum();
                assert!(
                    (f64::from(got) - want).abs() < 2e-3,
                    "sample {t}: {got} against {want}"
                );
            }
            // Gains scale the input and the output.
            let mut c = Convolver::new(&laid_out(&h)).unwrap();
            let (mut a, mut b) = (vec![0f32; N], vec![0f32; N]);
            c.run(Some(&x[..N]), 2.0, &mut a, 0.5);
            let mut c = Convolver::new(&laid_out(&h)).unwrap();
            c.run(Some(&x[..N]), 1.0, &mut b, 1.0);
            assert!(a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-4));
        }

        /// Through the title's calls: a mono stream of 1024 frames convolves
        /// (here with `1, 1`: each sample plus the one before it), carrying
        /// the last sample of one block into the next.
        #[test]
        fn a_mono_stream_convolves_through_the_titles_calls() {
            use super::super::*;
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
            let ir = laid_out(&[1.0, 1.0]);
            let desc = StreamDesc {
                kind: CONVOLUTION,
                options: 0,
                frames: N as u32,
                channels: 1,
                ir_floats: ir.len() as u32,
                ir: ir.as_ptr(),
            };
            let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
            assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
            let x: Vec<f32> = (0..2 * N).map(|i| (i % 7) as f32 * 0.1).collect();
            let mut y = vec![9f32; 2 * N];
            for b in 0..2 {
                let command = Command {
                    gains: [1.0, 1.0],
                    input: x[b * N..].as_ptr(),
                    output: y[b * N..].as_mut_ptr(),
                    reserved: 0,
                };
                let mut ticket = 0;
                assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
                // The DSP thread completes it.
                let began = std::time::Instant::now();
                // SAFETY: the stream's status block.
                while unsafe { std::ptr::read_volatile(&raw const (*status).completed) } != ticket {
                    assert!(began.elapsed().as_secs() < 5, "command {b} never completed");
                    std::thread::yield_now();
                }
            }
            for t in 0..2 * N {
                let want = x[t] + if t > 0 { x[t - 1] } else { 0.0 };
                assert!(
                    (y[t] - want).abs() < 1e-4,
                    "sample {t}: {} against {want}",
                    y[t]
                );
            }
            assert_eq!(XDspDeactivate(stream), S_OK);
            assert_eq!(XDspDisconnect(dsp), S_OK);
        }

        /// The cost of a block of the longest room the title was seen to use
        /// (104 blocks, 2.2 s), with sound coming in all the time.
        #[test]
        #[ignore = "timing; run with --ignored --nocapture"]
        fn a_long_room_blocks_cost() {
            let h: Vec<f32> = (0..103 * N)
                .map(|i| (-(i as f32) / 30000.0).exp() * if i % 3 == 0 { 0.1 } else { -0.05 })
                .collect();
            let mut c = Convolver::new(&laid_out(&h)).unwrap();
            let x: Vec<f32> = (0..N).map(|i| (i % 13) as f32 * 0.01).collect();
            let mut y = vec![0f32; N];
            for _ in 0..200 {
                c.run(Some(&x), 1.0, &mut y, 1.0);
            }
            let runs = 2000;
            let began = std::time::Instant::now();
            for _ in 0..runs {
                c.run(Some(&x), 1.0, &mut y, 1.0);
            }
            let us = began.elapsed().as_secs_f64() * 1e6 / f64::from(runs);
            println!("{} blocks: {us:.1} µs a block of 21.3 ms", c.parts);
        }

        /// A command with no output still goes through the DSP thread, so
        /// tickets complete in order, and its block still counts; samples
        /// that are not finite come in as silence; deactivation takes the
        /// convolution away from commands that follow.
        #[test]
        fn commands_complete_in_order_and_survive_bad_input() {
            use super::super::*;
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
            let ir = laid_out(&[1.0, 1.0]);
            let desc = StreamDesc {
                kind: CONVOLUTION,
                options: 0,
                frames: N as u32,
                channels: 1,
                ir_floats: ir.len() as u32,
                ir: ir.as_ptr(),
            };
            let (mut status, mut stream) = (std::ptr::null(), std::ptr::null_mut());
            assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
            let mut x = vec![0.25f32; 3 * N];
            x[N + 5] = f32::NAN;
            x[N + 6] = f32::INFINITY;
            let mut y = vec![9f32; 3 * N];
            let mut tickets = Vec::new();
            for b in 0..3 {
                let command = Command {
                    gains: [1.0, 1.0],
                    input: x[b * N..].as_ptr(),
                    // The middle block's output is not asked for.
                    output: if b == 1 {
                        std::ptr::null_mut()
                    } else {
                        y[b * N..].as_mut_ptr()
                    },
                    reserved: 0,
                };
                let mut ticket = 0;
                assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
                tickets.push(ticket);
            }
            let began = std::time::Instant::now();
            let mut seen = 0;
            loop {
                // SAFETY: the stream's status block.
                let done = unsafe { std::ptr::read_volatile(&raw const (*status).completed) };
                assert!(done >= seen, "completed went back from {seen} to {done}");
                seen = done;
                if done == tickets[2] {
                    break;
                }
                assert!(began.elapsed().as_secs() < 5, "never completed");
                std::thread::yield_now();
            }
            assert!(
                y[N..2 * N].iter().all(|&v| v == 9.0),
                "an output not asked for was written"
            );
            // The block after the one with no output sees its last sample.
            assert!((y[2 * N] - 0.5).abs() < 1e-4, "{}", y[2 * N]);
            assert!(y.iter().all(|v| v.is_finite()));
            assert_eq!(XDspDeactivate(stream), S_OK);
            assert_eq!(XDspDisconnect(dsp), S_OK);
        }

        /// A command of a stopped stream skips its work without taking the
        /// stream's lock, so deactivation waits for the command running at
        /// most, not for the stream's whole queue (each command of which
        /// would otherwise take the lock in turn).
        #[test]
        fn a_stopped_streams_commands_do_not_wait_for_its_lock() {
            use super::super::*;
            let shared = Arc::new(Shared {
                status: UnsafeCell::new(Status {
                    submitted: 1,
                    completed: 0,
                    reserved: 0,
                    result: S_OK,
                }),
                convolves: true,
                stopped: AtomicBool::new(false),
                conv: Mutex::new(Convolver::new(&laid_out(&[1.0, 1.0]))),
            });
            let held = shared.conv.lock().unwrap();
            shared.stopped.store(true, Ordering::Release);
            let mut y = vec![9f32; N];
            let job = Job {
                shared: shared.clone(),
                input: Some(vec![0.5f32; N].into()),
                output: y.as_mut_ptr(),
                samples: N,
                gains: [1.0, 1.0],
                ticket: 1,
            };
            let ran = std::thread::spawn(move || job.run());
            let began = std::time::Instant::now();
            // SAFETY: the shared status block.
            while unsafe { std::ptr::read_volatile(&raw const (*shared.status()).completed) } != 1 {
                assert!(
                    began.elapsed().as_secs() < 5,
                    "the command waited for the lock"
                );
                std::thread::yield_now();
            }
            ran.join().unwrap();
            drop(held);
            assert!(
                y.iter().all(|&v| v == 9.0),
                "a stopped stream's command wrote"
            );
        }

        /// A response as the layout reads them says nothing; one with sound in
        /// the first half of block 0, or an imaginary bin 0, says what.
        #[test]
        fn a_response_unlike_the_layout_is_named() {
            let h: Vec<f32> = (0..3000)
                .map(|i| ((i & !1) as f32 / -700.0).exp())
                .collect();
            assert_eq!(
                Convolver::new(&laid_out(&h)).unwrap().unlike_the_layout(),
                None
            );
            // Block 0 as the spectrum of its whole window: sound in its first half.
            let mut early = laid_out(&h);
            let (mut re, mut im) = (vec![0f32; M], vec![0f32; M]);
            re[..N].fill(0.5);
            fft().run(&mut re, &mut im, false);
            for b in 0..N {
                early[2 * b] = re[b];
                early[2 * b + 1] = im[b];
            }
            assert!(
                Convolver::new(&early)
                    .unwrap()
                    .unlike_the_layout()
                    .is_some()
            );
            let mut packed = laid_out(&h);
            packed[1] = 0.25;
            assert!(
                Convolver::new(&packed)
                    .unwrap()
                    .unlike_the_layout()
                    .is_some()
            );
        }

        #[test]
        fn no_response_or_one_not_finite_is_refused() {
            assert!(Convolver::new(&[]).is_none());
            let mut footer_only = vec![0.0; BLOCK];
            footer_only[0] = f32::from_bits(super::super::FOOTER_MAGIC);
            assert!(Convolver::new(&footer_only).is_none());
            let mut bad = laid_out(&[1.0, 1.0]);
            bad[7] = f32::NAN;
            assert!(Convolver::new(&bad).is_none());
        }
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
    fn speaker_filters_pass_and_rooms_do_not() {
        let mut speaker = vec![0f32; 20 * BLOCK_FLOATS];
        speaker[..BLOCK_FLOATS].fill(1.0);
        speaker[3 * BLOCK_FLOATS..4 * BLOCK_FLOATS].fill(0.001);
        speaker[19 * BLOCK_FLOATS] = f32::from_bits(FOOTER_MAGIC);
        let (pass, share) = passes(CONVOLUTION, &speaker);
        assert!(pass && share.unwrap() > 0.99, "{share:?}");

        // A room: energy halving block by block over 20 blocks.
        let mut room = vec![0f32; 21 * BLOCK_FLOATS];
        for b in 0..20 {
            room[b * BLOCK_FLOATS..(b + 1) * BLOCK_FLOATS].fill(0.5f32.powf(b as f32 / 4.0));
        }
        room[20 * BLOCK_FLOATS] = f32::from_bits(FOOTER_MAGIC);
        let (pass, share) = passes(CONVOLUTION, &room);
        assert!(!pass && share.unwrap() < 0.9, "{share:?}");

        // Nothing to measure, or not a convolution: no pass.
        assert!(!passes(CONVOLUTION, &[]).0);
        assert!(!passes(2, &speaker).0);
    }

    #[test]
    fn a_response_is_read_only_within_its_bounds() {
        let ir = vec![1f32; BLOCK_FLOATS];
        let desc = |ir_floats| StreamDesc {
            kind: CONVOLUTION,
            options: 0,
            frames: 0x400,
            channels: 1,
            ir_floats,
            ir: ir.as_ptr(),
        };
        assert_eq!(response_of(&desc(BLOCK_FLOATS as u32)).len(), BLOCK_FLOATS);
        // Past the bound, or not whole blocks: nothing is read.
        assert!(response_of(&desc(u32::MAX)).is_empty());
        assert!(response_of(&desc(MAX_IR_FLOATS + BLOCK_FLOATS as u32)).is_empty());
        assert!(response_of(&desc(BLOCK_FLOATS as u32 - 1)).is_empty());
    }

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
        // One block whose energy is all early: a speaker filter, which passes.
        let ir = vec![0.25f32; 0x800];
        // A stereo convolution with option 2: not computed (the title's are
        // mono, 1024 frames), so the speaker rule applies.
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
            gains: [1.0, 1.0],
            input: input.as_ptr(),
            output: output.as_mut_ptr(),
            reserved: 0,
        };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        // SAFETY: the stream's status block.
        let (completed, result) = unsafe { ((*status).completed, (*status).result) };
        assert_eq!((completed, result), (ticket, S_OK));
        assert!(output.iter().all(|&s| s == 1.0));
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
}
