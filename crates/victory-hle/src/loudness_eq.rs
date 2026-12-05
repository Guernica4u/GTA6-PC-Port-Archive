//! `VICTORY_LOUDNESS_EQ`: loudness equalization of the title's sound on its
//! way out, `low`, `medium` or `high`; unset or `off` leave it as it is.
//!
//! Quiet sound is raised toward the preset's target level, by at most its
//! boost. Loud sound is not raised past a ceiling just below full scale,
//! and nothing is made softer than the title made it.
//!
//! The title mixes by itself and hands its mix to the host's Spatial Audio
//! API through COM: `CoCreateInstance` gives it the `MMDeviceEnumerator`,
//! an endpoint's `IMMDevice::Activate` an `ISpatialAudioClient`, and that
//! client an `ISpatialAudioObjectRenderStream`. Each update fills one buffer
//! per audio object between `BeginUpdatingAudioObjects` and
//! `EndUpdatingAudioObjects`. `ISpatialAudioObject::SetVolume` stops at 1.0,
//! so the samples themselves are scaled: every buffer `GetBuffer` handed out
//! on a thread is scaled when that thread ends the update, all of one update
//! by the same gain so the objects keep their balance. What the host's mix
//! of them still puts over full scale is left to its audio engine's limiter.
//!
//! The hooks are slots of the host's vtables, patched in place as the title
//! first meets each interface. A vtable is shared by every object of its
//! class, so other users of these classes (our haptics) pass through them:
//! only Spatial Audio objects are scaled.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::{
    MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_READWRITE, VirtualProtect, VirtualQuery,
};

type Hresult = i32;

/// Peaks are kept below this, -1 dBFS.
const CEILING: f32 = 0.891;
/// Below this level, in dBFS, the gain is held: silence and hiss are not raised.
const GATE_DB: f32 = -60.0;
/// Time constants in seconds: of the level going up and down, and of the
/// gain going down and up.
const LEVEL_ATTACK_TIME: f32 = 0.01;
const LEVEL_RELEASE_TIME: f32 = 0.3;
const ATTACK_TIME: f32 = 0.05;
const RELEASE_TIME: f32 = 1.5;

/// A GUID as it lies in memory.
const fn guid(value: u128) -> [u8; 16] {
    let b = value.to_be_bytes();
    [
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15],
    ]
}

const CLSID_MM_DEVICE_ENUMERATOR: [u8; 16] = guid(0xbcde0395_e52f_467c_8e3d_c4579291692e);
const IID_MM_DEVICE_ENUMERATOR: [u8; 16] = guid(0xa95664d2_9614_4f35_a746_de8db63617e6);
const IID_SPATIAL_AUDIO_CLIENT: [u8; 16] = guid(0xbbf8e066_aaaa_49be_9a4d_fd2a858ea27f);
const IID_SPATIAL_AUDIO_RENDER_STREAM: [u8; 16] = guid(0xbab5f473_b423_477b_85f5_b5a332a04153);
const SUBTYPE_PCM: [u8; 16] = guid(0x00000001_0000_0010_8000_00aa00389b71);
const SUBTYPE_IEEE_FLOAT: [u8; 16] = guid(0x00000003_0000_0010_8000_00aa00389b71);

// Vtable slots, counted from `QueryInterface`.
const RELEASE: usize = 2;
const ENUMERATOR_GET_DEFAULT_AUDIO_ENDPOINT: usize = 4;
const DEVICE_ACTIVATE: usize = 3;
const CLIENT_ACTIVATE_SPATIAL_AUDIO_STREAM: usize = 10;
const STREAM_END_UPDATING_AUDIO_OBJECTS: usize = 9;
const STREAM_ACTIVATE_SPATIAL_AUDIO_OBJECT: usize = 10;
const OBJECT_GET_BUFFER: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Preset {
    /// The most quiet sound is raised by, in dB.
    max_boost_db: f32,
    /// The level quiet sound is raised toward, in dBFS.
    target_db: f32,
}

/// The preset asked for, `None` when the sound is left as it is.
fn preset() -> Option<Preset> {
    static PRESET: OnceLock<Option<Preset>> = OnceLock::new();
    *PRESET.get_or_init(|| {
        let text = std::env::var("VICTORY_LOUDNESS_EQ").ok()?;
        let preset = parse_preset(&text);
        if preset.is_err() {
            tracing::warn!(value = %text, "VICTORY_LOUDNESS_EQ: expected low, medium or high");
        }
        preset.ok().flatten()
    })
}

fn parse_preset(text: &str) -> Result<Option<Preset>, ()> {
    let (max_boost_db, target_db) = match text.trim().to_ascii_lowercase().as_str() {
        "" | "off" => return Ok(None),
        "low" => (6.0, -24.0),
        "medium" => (9.0, -20.0),
        "high" => (12.0, -18.0),
        _ => return Err(()),
    };
    Ok(Some(Preset {
        max_boost_db,
        target_db,
    }))
}

/// What a title import of `name`, bound to the host's `address`, is bound
/// to instead.
pub(crate) fn import(name: &str, address: usize) -> usize {
    if name != "CoCreateInstance" || preset().is_none() {
        return address;
    }
    if *REAL_CO_CREATE_INSTANCE.get_or_init(|| address) != address {
        return address;
    }
    co_create_instance as *const () as usize
}

static REAL_CO_CREATE_INSTANCE: OnceLock<usize> = OnceLock::new();

/// Whether the 16 bytes at `at` are `id`.
///
/// # Safety
/// `at` is null or points at 16 readable bytes.
unsafe fn is(at: *const c_void, id: &[u8; 16]) -> bool {
    // SAFETY: as the caller says.
    !at.is_null() && unsafe { at.cast::<[u8; 16]>().read_unaligned() } == *id
}

/// Function `index` of the vtable of COM object `this`.
///
/// # Safety
/// `this` is a live COM object with at least `index + 1` slots.
unsafe fn slot(this: *mut c_void, index: usize) -> usize {
    // SAFETY: as the caller says.
    unsafe { (*this.cast::<*const usize>()).add(index).read() }
}

/// # Safety
/// `this` is a live COM object the caller holds a reference to.
unsafe fn release(this: *mut c_void) {
    // SAFETY: slot 2 of every COM vtable is `Release`.
    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
        unsafe { std::mem::transmute(slot(this, RELEASE)) };
    // SAFETY: as the caller says.
    unsafe { release(this) };
}

/// One hooked vtable slot: the host's function it held, by vtable.
struct Hook(RwLock<Vec<(usize, usize)>>);

impl Hook {
    const fn new() -> Self {
        Hook(RwLock::new(Vec::new()))
    }

    /// Points slot `index` of `this`'s vtable at `ours`, once per vtable.
    ///
    /// # Safety
    /// `this` is a live COM object with at least `index + 1` slots.
    unsafe fn install(&self, this: *mut c_void, index: usize, ours: usize) {
        // SAFETY: as the caller says.
        let vtable = unsafe { *this.cast::<usize>() };
        let mut all = self.0.write().unwrap_or_else(|e| e.into_inner());
        if all.iter().any(|&(v, _)| v == vtable) {
            return;
        }
        let at = (vtable as *mut usize).wrapping_add(index);
        // SAFETY: the slot is in the vtable, readable memory of a loaded module.
        match unsafe { swap(at, ours) } {
            Some(original) => all.push((vtable, original)),
            None => tracing::warn!(index, "loudness eq: could not hook a vtable slot"),
        }
    }

    /// The host's function behind our hook in `this`'s vtable.
    ///
    /// # Safety
    /// `this` is a live COM object.
    unsafe fn original(&self, this: *mut c_void) -> usize {
        // SAFETY: as the caller says.
        let vtable = unsafe { *this.cast::<usize>() };
        let all = self.0.read().unwrap_or_else(|e| e.into_inner());
        all.iter()
            .find(|&&(v, _)| v == vtable)
            .map(|&(_, o)| o)
            .expect("hooked vtable")
    }
}

/// Puts `value` in the read-only word at `at`; what it held, or `None`
/// when the page could not be made writable.
///
/// # Safety
/// `at` is an aligned word of mapped memory.
unsafe fn swap(at: *mut usize, value: usize) -> Option<usize> {
    let size = size_of::<usize>();
    // SAFETY: a plain-data struct, all zeros.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a plain query of `at`'s page.
    if unsafe { VirtualQuery(at.cast(), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return None;
    }
    let executable =
        PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;
    let writable = if info.Protect & executable != 0 {
        PAGE_EXECUTE_READWRITE
    } else {
        PAGE_READWRITE
    };
    let mut old = 0;
    // SAFETY: `at`'s page, made writable for the swap and put back after it.
    if unsafe { VirtualProtect(at.cast(), size, writable, &mut old) } == 0 {
        return None;
    }
    // SAFETY: aligned and now writable; other threads may call through it meanwhile.
    let original = unsafe { AtomicUsize::from_ptr(at) }.swap(value, Ordering::SeqCst);
    // SAFETY: as above.
    unsafe { VirtualProtect(at.cast(), size, old, &mut old) };
    Some(original)
}

static DEVICE_HOOKED: AtomicBool = AtomicBool::new(false);
static DEVICE_ACTIVATE_HOOK: Hook = Hook::new();
static CLIENT_STREAM_HOOK: Hook = Hook::new();
static STREAM_END_HOOK: Hook = Hook::new();
static STREAM_OBJECT_HOOK: Hook = Hook::new();
static OBJECT_BUFFER_HOOK: Hook = Hook::new();

/// The loudness equalization of each render stream, by stream: `None` for
/// one of a sample format left as it is.
static STREAMS: Mutex<Vec<(usize, Option<Leveler>)>> = Mutex::new(Vec::new());

thread_local! {
    /// The buffers handed out since this thread's update began.
    static PENDING: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sample {
    F32,
    I16,
}

impl Sample {
    fn bytes(self) -> usize {
        match self {
            Sample::F32 => 4,
            Sample::I16 => 2,
        }
    }
}

/// The object format of a render stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    sample: Sample,
    channels: u16,
    rate: u32,
}

/// The level of scaled samples, as a fraction of full scale.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Level {
    peak: f32,
    /// Samples over full scale.
    over: u64,
    samples: u64,
}

impl Level {
    fn add(&mut self, other: Level) {
        self.peak = self.peak.max(other.peak);
        self.over += other.over;
        self.samples += other.samples;
    }
}

/// Reports the level once a second, as a warning when samples went over.
struct Meter {
    level: Level,
    since: Instant,
}

impl Meter {
    fn new() -> Self {
        Meter {
            level: Level::default(),
            since: Instant::now(),
        }
    }

    fn add(&mut self, level: Level, gain_db: f32) {
        self.level.add(level);
        if self.since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let Level {
            peak,
            over,
            samples,
        } = self.level;
        let peak_db = 20.0 * peak.max(1e-6).log10();
        if over > 0 {
            tracing::warn!(
                peak_db,
                gain_db,
                over,
                samples,
                "loudness eq: samples over full scale"
            );
        } else {
            tracing::debug!(peak_db, gain_db, samples, "loudness eq: level");
        }
        *self = Meter::new();
    }
}

/// The part of the way to a new value taken in `seconds`, for a time
/// constant of `time` seconds.
fn smoothing(seconds: f32, time: f32) -> f32 {
    1.0 - (-seconds / time).exp()
}

/// The loudness equalization of one render stream.
struct Leveler {
    format: Format,
    preset: Preset,
    /// The level: a smoothed mean square, summed over the objects.
    power: f32,
    /// The gain, in dB.
    gain_db: f32,
    meter: Meter,
}

impl Leveler {
    fn new(format: Format, preset: Preset) -> Self {
        Leveler {
            format,
            preset,
            power: 0.0,
            gain_db: 0.0,
            meter: Meter::new(),
        }
    }

    /// Moves the gain on by `seconds` of sound of mean square `power` whose
    /// samples reach `peak`; the linear gains to go from and to over them.
    fn step(&mut self, power: f32, peak: f32, seconds: f32) -> (f32, f32) {
        let level_time = if power > self.power {
            LEVEL_ATTACK_TIME
        } else {
            LEVEL_RELEASE_TIME
        };
        self.power += smoothing(seconds, level_time) * (power - self.power);
        let level_db = 10.0 * self.power.max(1e-12).log10();
        let wanted = if level_db < GATE_DB {
            self.gain_db
        } else {
            (self.preset.target_db - level_db).clamp(0.0, self.preset.max_boost_db)
        };
        let time = if wanted < self.gain_db {
            ATTACK_TIME
        } else {
            RELEASE_TIME
        };
        let mut gain_db = self.gain_db + smoothing(seconds, time) * (wanted - self.gain_db);
        if peak > 0.0 {
            gain_db = gain_db.min(20.0 * (CEILING / peak).log10());
        }
        let gain_db = gain_db.max(0.0);
        let linear = |db: f32| 10f32.powf(db / 20.0);
        // Down at once, so no sample of these passes the ceiling; up gradually.
        let from = if gain_db < self.gain_db {
            gain_db
        } else {
            self.gain_db
        };
        self.gain_db = gain_db;
        (linear(from), linear(gain_db))
    }

    /// Scales the buffers of one update.
    ///
    /// # Safety
    /// Each buffer is `(address, bytes)` of writable bytes no one else
    /// touches meanwhile.
    unsafe fn update(&mut self, buffers: &[(usize, usize)]) {
        let Format {
            sample,
            channels,
            rate,
        } = self.format;
        let (mut power, mut peak, mut frames) = (0.0, 0.0f32, 0);
        for &(at, len) in buffers {
            // SAFETY: as the caller says.
            let (sum, p, count) = unsafe { measure(sample, at as *const u8, len) };
            power += sum;
            peak = peak.max(p);
            frames = frames.max(count / usize::from(channels.max(1)));
        }
        if frames == 0 {
            return;
        }
        let seconds = frames as f32 / rate.max(1) as f32;
        let (from, to) = self.step(power / frames as f32, peak, seconds);
        let mut level = Level::default();
        for &(at, len) in buffers {
            // SAFETY: as the caller says.
            level.add(unsafe { scale(sample, from, to, at as *mut u8, len) });
        }
        self.meter.add(level, self.gain_db);
    }
}

unsafe extern "system" fn co_create_instance(
    clsid: *const c_void,
    outer: *mut c_void,
    context: u32,
    iid: *const c_void,
    out: *mut *mut c_void,
) -> Hresult {
    type Real = unsafe extern "system" fn(
        *const c_void,
        *mut c_void,
        u32,
        *const c_void,
        *mut *mut c_void,
    ) -> Hresult;
    // SAFETY: set before this function is handed out, to the host's own.
    let real: Real = unsafe { std::mem::transmute(*REAL_CO_CREATE_INSTANCE.get().unwrap()) };
    // SAFETY: the title's own arguments.
    let hr = unsafe { real(clsid, outer, context, iid, out) };
    // SAFETY: the title's GUIDs; on success `out` holds an enumerator.
    unsafe {
        if hr >= 0
            && is(clsid, &CLSID_MM_DEVICE_ENUMERATOR)
            && is(iid, &IID_MM_DEVICE_ENUMERATOR)
            && !(*out).is_null()
        {
            hook_devices(*out);
        }
    }
    hr
}

/// Hooks `IMMDevice::Activate` through the default render endpoint.
///
/// # Safety
/// `enumerator` is a live `IMMDeviceEnumerator`.
unsafe fn hook_devices(enumerator: *mut c_void) {
    if DEVICE_HOOKED.load(Ordering::Acquire) {
        return;
    }
    type GetDefault = unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> Hresult;
    const E_RENDER: i32 = 0;
    const E_CONSOLE: i32 = 0;
    // SAFETY: as the caller says.
    let get: GetDefault =
        unsafe { std::mem::transmute(slot(enumerator, ENUMERATOR_GET_DEFAULT_AUDIO_ENDPOINT)) };
    let mut device = std::ptr::null_mut();
    // SAFETY: as above; `device` takes the endpoint.
    if unsafe { get(enumerator, E_RENDER, E_CONSOLE, &mut device) } < 0 || device.is_null() {
        return;
    }
    // SAFETY: a live `IMMDevice`, released after.
    unsafe {
        DEVICE_ACTIVATE_HOOK.install(
            device,
            DEVICE_ACTIVATE,
            device_activate as *const () as usize,
        );
        release(device);
    }
    DEVICE_HOOKED.store(true, Ordering::Release);
}

unsafe extern "system" fn device_activate(
    this: *mut c_void,
    iid: *const c_void,
    context: u32,
    params: *const c_void,
    out: *mut *mut c_void,
) -> Hresult {
    type Real = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        u32,
        *const c_void,
        *mut *mut c_void,
    ) -> Hresult;
    // SAFETY: called through the vtable we hooked.
    let real: Real = unsafe { std::mem::transmute(DEVICE_ACTIVATE_HOOK.original(this)) };
    // SAFETY: the caller's own arguments.
    let hr = unsafe { real(this, iid, context, params, out) };
    // SAFETY: on success `out` holds an object of interface `iid`.
    unsafe {
        if hr >= 0 && is(iid, &IID_SPATIAL_AUDIO_CLIENT) && !(*out).is_null() {
            let client = *out;
            let ours = client_activate_stream as *const () as usize;
            CLIENT_STREAM_HOOK.install(client, CLIENT_ACTIVATE_SPATIAL_AUDIO_STREAM, ours);
        }
    }
    hr
}

unsafe extern "system" fn client_activate_stream(
    this: *mut c_void,
    params: *const c_void,
    iid: *const c_void,
    out: *mut *mut c_void,
) -> Hresult {
    type Real = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        *const c_void,
        *mut *mut c_void,
    ) -> Hresult;
    // SAFETY: called through the vtable we hooked.
    let real: Real = unsafe { std::mem::transmute(CLIENT_STREAM_HOOK.original(this)) };
    // SAFETY: the caller's own arguments.
    let hr = unsafe { real(this, params, iid, out) };
    // SAFETY: on success `out` holds an object of interface `iid`; `params`
    // is the activation `PROPVARIANT` the call just took.
    unsafe {
        if hr >= 0 && is(iid, &IID_SPATIAL_AUDIO_RENDER_STREAM) && !(*out).is_null() {
            let stream = *out;
            let format = stream_format(params.cast());
            match format {
                Some(format) => tracing::info!(
                    ?format,
                    preset = ?preset(),
                    "loudness eq on a spatial audio stream"
                ),
                None => tracing::warn!(
                    "loudness eq: a spatial audio stream of another sample format is left as it is"
                ),
            }
            let leveler = format.and_then(|f| preset().map(|p| Leveler::new(f, p)));
            {
                let mut all = STREAMS.lock().unwrap_or_else(|e| e.into_inner());
                all.retain(|&(s, _)| s != stream as usize);
                all.push((stream as usize, leveler));
            }
            let end = stream_end_updating as *const () as usize;
            STREAM_END_HOOK.install(stream, STREAM_END_UPDATING_AUDIO_OBJECTS, end);
            let object = stream_activate_object as *const () as usize;
            STREAM_OBJECT_HOOK.install(stream, STREAM_ACTIVATE_SPATIAL_AUDIO_OBJECT, object);
        }
    }
    hr
}

unsafe extern "system" fn stream_activate_object(
    this: *mut c_void,
    kind: u32,
    out: *mut *mut c_void,
) -> Hresult {
    type Real = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult;
    // SAFETY: called through the vtable we hooked.
    let real: Real = unsafe { std::mem::transmute(STREAM_OBJECT_HOOK.original(this)) };
    // SAFETY: the caller's own arguments.
    let hr = unsafe { real(this, kind, out) };
    // SAFETY: on success `out` holds an `ISpatialAudioObject`.
    unsafe {
        if hr >= 0 && !(*out).is_null() {
            let ours = object_get_buffer as *const () as usize;
            OBJECT_BUFFER_HOOK.install(*out, OBJECT_GET_BUFFER, ours);
        }
    }
    hr
}

unsafe extern "system" fn object_get_buffer(
    this: *mut c_void,
    buffer: *mut *mut u8,
    bytes: *mut u32,
) -> Hresult {
    type Real = unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32) -> Hresult;
    // SAFETY: called through the vtable we hooked.
    let real: Real = unsafe { std::mem::transmute(OBJECT_BUFFER_HOOK.original(this)) };
    // SAFETY: the caller's own arguments.
    let hr = unsafe { real(this, buffer, bytes) };
    if hr >= 0 && !buffer.is_null() && !bytes.is_null() {
        // SAFETY: on success both hold the object's buffer for this update.
        let (at, len) = unsafe { (*buffer as usize, *bytes as usize) };
        if at != 0 {
            PENDING.with(|p| p.borrow_mut().push((at, len)));
        }
    }
    hr
}

unsafe extern "system" fn stream_end_updating(this: *mut c_void) -> Hresult {
    type Real = unsafe extern "system" fn(*mut c_void) -> Hresult;
    PENDING.with(|p| {
        let mut pending = p.borrow_mut();
        let mut all = STREAMS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, Some(leveler))) = all.iter_mut().find(|(s, _)| *s == this as usize) {
            // SAFETY: buffers `GetBuffer` handed out for the update this call ends.
            unsafe { leveler.update(&pending) };
        }
        pending.clear();
    });
    // SAFETY: called through the vtable we hooked.
    let real: Real = unsafe { std::mem::transmute(STREAM_END_HOOK.original(this)) };
    // SAFETY: the caller's own argument.
    unsafe { real(this) }
}

/// The object format a stream activation asks for, from its
/// `PROPVARIANT` (a blob of `SpatialAudioObjectRenderStreamActivationParams`,
/// whose first field is the `WAVEFORMATEX`).
///
/// # Safety
/// `params` is null or a valid `PROPVARIANT`.
unsafe fn stream_format(params: *const u8) -> Option<Format> {
    const VT_BLOB: u16 = 65;
    if params.is_null() {
        return None;
    }
    // SAFETY: as the caller says: `vt`, then a `BLOB` at offset 8.
    let (vt, size, data) = unsafe {
        (
            params.cast::<u16>().read_unaligned(),
            params.add(8).cast::<u32>().read_unaligned(),
            params.add(16).cast::<*const u8>().read_unaligned(),
        )
    };
    if vt != VT_BLOB || size < 8 || data.is_null() {
        return None;
    }
    // SAFETY: the blob's first field.
    let format = unsafe { data.cast::<*const u8>().read_unaligned() };
    // SAFETY: the stream's `WAVEFORMATEX`, as the API takes it.
    unsafe { wave_format(format) }
}

/// # Safety
/// `format` is null or a valid `WAVEFORMATEX` (with its extension when it
/// says it has one).
unsafe fn wave_format(format: *const u8) -> Option<Format> {
    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;
    if format.is_null() {
        return None;
    }
    // SAFETY: as the caller says.
    let (tag, channels, rate, bits, extra) = unsafe {
        (
            format.cast::<u16>().read_unaligned(),
            format.add(2).cast::<u16>().read_unaligned(),
            format.add(4).cast::<u32>().read_unaligned(),
            format.add(14).cast::<u16>().read_unaligned(),
            format.add(16).cast::<u16>().read_unaligned(),
        )
    };
    let tag = match tag {
        // SAFETY: an extensible format's `SubFormat`, 24 bytes in.
        WAVE_FORMAT_EXTENSIBLE if extra >= 22 => unsafe {
            if is(format.add(24).cast(), &SUBTYPE_IEEE_FLOAT) {
                WAVE_FORMAT_IEEE_FLOAT
            } else if is(format.add(24).cast(), &SUBTYPE_PCM) {
                WAVE_FORMAT_PCM
            } else {
                return None;
            }
        },
        tag => tag,
    };
    let sample = match (tag, bits) {
        (WAVE_FORMAT_IEEE_FLOAT, 32) => Sample::F32,
        (WAVE_FORMAT_PCM, 16) => Sample::I16,
        _ => return None,
    };
    Some(Format {
        sample,
        channels,
        rate,
    })
}

/// The sum of squares, the peak and the count of the samples of `bytes`
/// bytes at `at`, as fractions of full scale.
///
/// # Safety
/// `at` points at `bytes` readable bytes.
unsafe fn measure(sample: Sample, at: *const u8, bytes: usize) -> (f32, f32, usize) {
    let (mut sum, mut peak, mut count) = (0.0f32, 0.0f32, 0);
    let mut meet = |v: f32| {
        sum += v * v;
        peak = peak.max(v.abs());
        count += 1;
    };
    match sample {
        Sample::F32 if at.align_offset(4) == 0 => {
            // SAFETY: as the caller says, aligned.
            let all = unsafe { std::slice::from_raw_parts(at.cast::<f32>(), bytes / 4) };
            all.iter().for_each(|&s| meet(s));
        }
        Sample::I16 if at.align_offset(2) == 0 => {
            // SAFETY: as the caller says, aligned.
            let all = unsafe { std::slice::from_raw_parts(at.cast::<i16>(), bytes / 2) };
            all.iter().for_each(|&s| meet(f32::from(s) / 32768.0));
        }
        _ => {}
    }
    (sum, peak, count)
}

/// Multiplies the samples of `bytes` bytes at `at` by a gain going from
/// `from` to `to` over them; their level after.
///
/// # Safety
/// `at` points at `bytes` writable bytes no one else touches meanwhile.
unsafe fn scale(sample: Sample, from: f32, to: f32, at: *mut u8, bytes: usize) -> Level {
    let mut level = Level::default();
    let mut meet = |v: f32| {
        let v = v.abs();
        level.peak = level.peak.max(v);
        level.over += u64::from(v > 1.0);
        level.samples += 1;
    };
    let n = (bytes / sample.bytes()).max(1) as f32;
    let gain = |i: usize| from + (to - from) * (i + 1) as f32 / n;
    match sample {
        Sample::F32 if at.align_offset(4) == 0 => {
            // SAFETY: as the caller says, aligned.
            let all = unsafe { std::slice::from_raw_parts_mut(at.cast::<f32>(), bytes / 4) };
            for (i, s) in all.iter_mut().enumerate() {
                *s *= gain(i);
                meet(*s);
            }
        }
        Sample::I16 if at.align_offset(2) == 0 => {
            // SAFETY: as the caller says, aligned.
            let all = unsafe { std::slice::from_raw_parts_mut(at.cast::<i16>(), bytes / 2) };
            for (i, s) in all.iter_mut().enumerate() {
                let v = f32::from(*s) * gain(i);
                meet(v / 32768.0);
                // (`as` saturates.)
                *s = v as i16;
            }
        }
        _ => {}
    }
    level
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGH: Preset = Preset {
        max_boost_db: 12.0,
        target_db: -18.0,
    };

    #[test]
    fn the_preset_is_read() {
        assert_eq!(parse_preset("high"), Ok(Some(HIGH)));
        assert_eq!(parse_preset(" Low "), Ok(parse_preset("low").unwrap()));
        assert!(parse_preset("medium").unwrap().is_some());
        assert_eq!(parse_preset(""), Ok(None));
        assert_eq!(parse_preset("off"), Ok(None));
        assert_eq!(parse_preset("2"), Err(()));
    }

    #[test]
    fn guids_are_laid_out_as_in_memory() {
        assert_eq!(
            guid(0x00000003_0000_0010_8000_00aa00389b71),
            [
                3, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71
            ]
        );
    }

    fn wave(tag: u16, bits: u16, sub: Option<[u8; 16]>) -> Vec<u8> {
        let mut w = vec![0u8; 40];
        w[0..2].copy_from_slice(&tag.to_le_bytes());
        w[2..4].copy_from_slice(&2u16.to_le_bytes());
        w[4..8].copy_from_slice(&48000u32.to_le_bytes());
        w[14..16].copy_from_slice(&bits.to_le_bytes());
        if let Some(sub) = sub {
            w[16..18].copy_from_slice(&22u16.to_le_bytes());
            w[24..40].copy_from_slice(&sub);
        }
        w
    }

    #[test]
    fn sample_formats_are_told() {
        // SAFETY: a whole extensible format.
        let f = |w: Vec<u8>| unsafe { wave_format(w.as_ptr()) }.map(|f| f.sample);
        assert_eq!(
            // SAFETY: as above.
            unsafe { wave_format(wave(3, 32, None).as_ptr()) },
            Some(Format {
                sample: Sample::F32,
                channels: 2,
                rate: 48000
            })
        );
        assert_eq!(f(wave(3, 32, None)), Some(Sample::F32));
        assert_eq!(f(wave(1, 16, None)), Some(Sample::I16));
        assert_eq!(f(wave(1, 24, None)), None);
        assert_eq!(
            f(wave(0xfffe, 32, Some(SUBTYPE_IEEE_FLOAT))),
            Some(Sample::F32)
        );
        assert_eq!(f(wave(0xfffe, 16, Some(SUBTYPE_PCM))), Some(Sample::I16));
        assert_eq!(f(wave(0xfffe, 32, Some([7; 16]))), None);
        // SAFETY: null is allowed.
        assert_eq!(unsafe { wave_format(std::ptr::null()) }, None);
    }

    #[test]
    fn the_stream_format_is_found_in_its_activation() {
        let format = wave(3, 32, None);
        let blob: [usize; 4] = [format.as_ptr() as usize, 0, 0, 0];
        let mut variant = [0u8; 24];
        variant[0..2].copy_from_slice(&65u16.to_le_bytes());
        variant[8..12].copy_from_slice(&(size_of_val(&blob) as u32).to_le_bytes());
        variant[16..24].copy_from_slice(&(blob.as_ptr() as usize).to_le_bytes());
        // SAFETY: a `PROPVARIANT` blob of the format, both alive.
        assert_eq!(
            unsafe { stream_format(variant.as_ptr()) }.map(|f| f.sample),
            Some(Sample::F32)
        );
        variant[0] = 0;
        // SAFETY: as above.
        assert_eq!(unsafe { stream_format(variant.as_ptr()) }, None);
    }

    #[test]
    fn samples_are_scaled() {
        let mut f = [0.25f32, -0.5, 0.8];
        let (at, n) = (f.as_mut_ptr().cast(), size_of_val(&f));
        // SAFETY: the array's own bytes.
        let level = unsafe { scale(Sample::F32, 2.0, 2.0, at, n) };
        assert_eq!(f, [0.5, -1.0, 1.6]);
        assert_eq!(
            level,
            Level {
                peak: 1.6,
                over: 1,
                samples: 3
            }
        );
        let mut i = [1000i16, -1000, 30000, -30000];
        let (at, n) = (i.as_mut_ptr().cast(), size_of_val(&i));
        // SAFETY: as above.
        let level = unsafe { scale(Sample::I16, 1.5, 1.5, at, n) };
        assert_eq!(i, [1500, -1500, i16::MAX, i16::MIN]);
        assert_eq!((level.over, level.samples), (2, 4));
        let mut ramp = [1.0f32; 4];
        let (at, n) = (ramp.as_mut_ptr().cast(), size_of_val(&ramp));
        // SAFETY: as above.
        unsafe { scale(Sample::F32, 1.0, 2.0, at, n) };
        assert_eq!(ramp, [1.25, 1.5, 1.75, 2.0]);
    }

    fn leveler() -> Leveler {
        let format = Format {
            sample: Sample::F32,
            channels: 1,
            rate: 48000,
        };
        Leveler::new(format, HIGH)
    }

    /// Runs `leveler` for `seconds` of 10 ms updates of steady sound.
    fn run(leveler: &mut Leveler, power: f32, peak: f32, seconds: f32) {
        for _ in 0..(seconds / 0.01) as usize {
            leveler.step(power, peak, 0.01);
        }
    }

    #[test]
    fn quiet_sound_is_raised_by_at_most_the_boost() {
        let mut l = leveler();
        // -40 dBFS: 22 dB under the target.
        run(&mut l, 1e-4, 0.01, 10.0);
        assert!((l.gain_db - HIGH.max_boost_db).abs() < 0.1, "{}", l.gain_db);
        // -24 dBFS: 6 dB under the target.
        run(&mut l, 10f32.powf(-2.4), 0.1, 2.0);
        assert!((l.gain_db - 6.0).abs() < 0.1, "{}", l.gain_db);
    }

    #[test]
    fn loud_sound_is_not_raised() {
        let mut l = leveler();
        run(&mut l, 0.1, 0.5, 5.0);
        assert_eq!(l.gain_db, 0.0);
    }

    #[test]
    fn a_loud_peak_lowers_the_gain_at_once() {
        let mut l = leveler();
        run(&mut l, 1e-4, 0.01, 10.0);
        let (from, to) = l.step(1e-4, 0.5, 0.01);
        assert_eq!(from, to);
        assert!(0.5 * to <= CEILING, "{to}");
        // Over the ceiling already: left as the title made it.
        assert_eq!(l.step(1e-4, 0.95, 0.01), (1.0, 1.0));
    }

    #[test]
    fn sound_under_the_gate_is_not_raised() {
        let mut l = leveler();
        // -70 dBFS.
        run(&mut l, 1e-7, 0.001, 10.0);
        assert_eq!(l.gain_db, 0.0);
    }

    #[test]
    fn loud_sound_after_quiet_is_not_raised_for_long() {
        let mut l = leveler();
        run(&mut l, 1e-4, 0.01, 10.0);
        // -10 dBFS, peaks at -6 dBFS.
        run(&mut l, 0.1, 0.5, 0.2);
        assert!(l.gain_db < 0.5, "{}", l.gain_db);
    }

    #[test]
    fn an_update_scales_all_its_buffers_alike() {
        let mut l = leveler();
        let (mut a, mut b) = (vec![0.0f32; 480], vec![0.0f32; 480]);
        for _ in 0..1000 {
            a.fill(0.01);
            b.fill(-0.005);
            let buffers = [
                (a.as_mut_ptr() as usize, a.len() * 4),
                (b.as_mut_ptr() as usize, b.len() * 4),
            ];
            // SAFETY: both vectors' own bytes.
            unsafe { l.update(&buffers) };
        }
        let gain = 10f32.powf(HIGH.max_boost_db / 20.0);
        assert!((a[0] / 0.01 - gain).abs() < 0.01, "{}", a[0]);
        assert_eq!(a[0] / 0.01, b[0] / -0.005);
    }

    unsafe extern "system" fn host_get(_: *mut c_void) -> u32 {
        7
    }

    unsafe extern "system" fn our_get(_: *mut c_void) -> u32 {
        9
    }

    #[test]
    fn a_vtable_slot_is_hooked_once() {
        let vtable: Box<[usize; 4]> = Box::new([0, 0, 0, host_get as *const () as usize]);
        let mut object = vtable.as_ptr() as usize;
        let this = (&raw mut object).cast::<c_void>();
        let hook = Hook::new();
        // SAFETY: a stand-in object whose vtable has 4 slots, alive throughout.
        unsafe {
            hook.install(this, 3, our_get as *const () as usize);
            hook.install(this, 3, our_get as *const () as usize);
            assert_eq!(slot(this, 3), our_get as *const () as usize);
            assert_eq!(hook.original(this), host_get as *const () as usize);
        }
        assert_eq!(hook.0.read().unwrap().len(), 1);
    }

    // TEMP-LIVE-BEGIN
    #[test]
    #[ignore]
    #[allow(clippy::undocumented_unsafe_blocks)]
    fn live_spatial_audio() {
        unsafe {
            std::env::set_var("VICTORY_LOUDNESS_EQ", "high");
            let co = crate::host::function("combase.dll", "CoCreateInstance").unwrap();
            let init: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(crate::host::function("combase.dll", "CoInitializeEx").unwrap());
            init(std::ptr::null_mut(), 0);
            assert_eq!(import("CoCreateInstance", co), co_create_instance as *const () as usize);
            let mut e = std::ptr::null_mut();
            let hr = co_create_instance(
                CLSID_MM_DEVICE_ENUMERATOR.as_ptr().cast(),
                std::ptr::null_mut(),
                0x17,
                IID_MM_DEVICE_ENUMERATOR.as_ptr().cast(),
                &mut e,
            );
            assert!(hr >= 0, "{hr:x}");
            assert!(DEVICE_HOOKED.load(Ordering::SeqCst));
            type GetDefault =
                unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
            let get: GetDefault = std::mem::transmute(slot(e, 4));
            let mut dev = std::ptr::null_mut();
            assert!(get(e, 0, 0, &mut dev) >= 0);
            type Activate = unsafe extern "system" fn(
                *mut c_void,
                *const c_void,
                u32,
                *const c_void,
                *mut *mut c_void,
            ) -> i32;
            assert_eq!(slot(dev, 3), device_activate as *const () as usize);
            let act: Activate = std::mem::transmute(slot(dev, 3));
            let mut client = std::ptr::null_mut();
            let hr = act(dev, IID_SPATIAL_AUDIO_CLIENT.as_ptr().cast(), 0x17, std::ptr::null(), &mut client);
            assert!(hr >= 0, "activate {hr:x}");
            assert_eq!(slot(client, 10), client_activate_stream as *const () as usize);
            // mono float 48k
            let mut wfx = [0u8; 18];
            wfx[0..2].copy_from_slice(&3u16.to_le_bytes());
            wfx[2..4].copy_from_slice(&1u16.to_le_bytes());
            wfx[4..8].copy_from_slice(&48000u32.to_le_bytes());
            wfx[8..12].copy_from_slice(&192000u32.to_le_bytes());
            wfx[12..14].copy_from_slice(&4u16.to_le_bytes());
            wfx[14..16].copy_from_slice(&32u16.to_le_bytes());
            let event = windows_sys::Win32::System::Threading::CreateEventW(
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
            );
            let mut params = [0u8; 40];
            params[0..8].copy_from_slice(&(wfx.as_ptr() as usize).to_le_bytes());
            params[8..12].copy_from_slice(&0x6u32.to_le_bytes()); // FrontLeft|FrontRight
            params[20..24].copy_from_slice(&0u32.to_le_bytes());
            params[24..32].copy_from_slice(&(event as usize).to_le_bytes());
            let mut pv = [0u8; 24];
            pv[0..2].copy_from_slice(&65u16.to_le_bytes());
            pv[8..12].copy_from_slice(&40u32.to_le_bytes());
            pv[16..24].copy_from_slice(&(params.as_ptr() as usize).to_le_bytes());
            type ActStream = unsafe extern "system" fn(
                *mut c_void,
                *const c_void,
                *const c_void,
                *mut *mut c_void,
            ) -> i32;
            let a: ActStream = std::mem::transmute(slot(client, 10));
            let mut stream = std::ptr::null_mut();
            let hr = a(client, pv.as_ptr().cast(), IID_SPATIAL_AUDIO_RENDER_STREAM.as_ptr().cast(), &mut stream);
            assert!(hr >= 0, "stream {hr:x}");
            assert_eq!(slot(stream, 9), stream_end_updating as *const () as usize);
            assert_eq!(slot(stream, 10), stream_activate_object as *const () as usize);
            assert!(STREAMS.lock().unwrap().iter().any(|(s, l)| *s == stream as usize && l.as_ref().map(|l| l.format.sample) == Some(Sample::F32)));
            type ActObj = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
            let ao: ActObj = std::mem::transmute(slot(stream, 10));
            let mut obj = std::ptr::null_mut();
            let hr = ao(stream, 2, &mut obj);
            assert!(hr >= 0, "object {hr:x}");
            assert_eq!(slot(obj, 3), object_get_buffer as *const () as usize);
            let start: unsafe extern "system" fn(*mut c_void) -> i32 = std::mem::transmute(slot(stream, 5));
            assert!(start(stream) >= 0);
            for round in 0..20 {
                windows_sys::Win32::System::Threading::WaitForSingleObject(event, 200);
                type Begin = unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32;
                let begin: Begin = std::mem::transmute(slot(stream, 8));
                let (mut dynamic, mut frames) = (0u32, 0u32);
                let hr = begin(stream, &mut dynamic, &mut frames);
                assert!(hr >= 0, "begin {hr:x}");
                type GetBuf = unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32) -> i32;
                let gb: GetBuf = std::mem::transmute(slot(obj, 3));
                let (mut buf, mut len) = (std::ptr::null_mut(), 0u32);
                assert!(gb(obj, &mut buf, &mut len) >= 0);
                let samples = std::slice::from_raw_parts_mut(buf.cast::<f32>(), len as usize / 4);
                samples.fill(0.01);
                assert_eq!(PENDING.with(|p| p.borrow().len()), 1);
                let end: unsafe extern "system" fn(*mut c_void) -> i32 = std::mem::transmute(slot(stream, 9));
                assert!(end(stream) >= 0);
                assert_eq!(PENDING.with(|p| p.borrow().len()), 0);
                if round == 19 {
                    eprintln!("frames {frames} bytes {len} after end: {}", samples[0]);
                    assert!(samples[0] > 0.01);
                }
            }
            eprintln!("live spatial audio ok");
        }
    }
    // TEMP-LIVE-END
}
