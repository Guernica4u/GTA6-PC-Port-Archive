//! `VICTORY_AUDIO_GAIN`: the title's sound made louder (or softer) on its
//! way out, a factor such as `1.5`; unset, `0` or `1` leave it as it is.
//!
//! The title mixes by itself and hands its mix to the host's Spatial Audio
//! API through COM: `CoCreateInstance` gives it the `MMDeviceEnumerator`,
//! an endpoint's `IMMDevice::Activate` an `ISpatialAudioClient`, and that
//! client an `ISpatialAudioObjectRenderStream`. Each update fills one buffer
//! per audio object between `BeginUpdatingAudioObjects` and
//! `EndUpdatingAudioObjects`. `ISpatialAudioObject::SetVolume` stops at 1.0,
//! so the samples themselves are scaled: every buffer `GetBuffer` handed out
//! on a thread is scaled when that thread ends the update. What then goes
//! over full scale is left to the host audio engine's limiter.
//!
//! The hooks are slots of the host's vtables, patched in place as the title
//! first meets each interface. A vtable is shared by every object of its
//! class, so other users of these classes (our haptics) pass through them:
//! only Spatial Audio objects are scaled.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::{
    MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_READWRITE, VirtualProtect, VirtualQuery,
};

type Hresult = i32;

/// Larger factors are cut to this.
const MAX_GAIN: f32 = 4.0;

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

/// The factor asked for, `None` when the sound is left as it is.
fn gain() -> Option<f32> {
    static GAIN: OnceLock<Option<f32>> = OnceLock::new();
    *GAIN.get_or_init(|| {
        let text = std::env::var("VICTORY_AUDIO_GAIN").ok()?;
        let gain = parse_gain(&text);
        if gain.is_err() {
            tracing::warn!(value = %text, "VICTORY_AUDIO_GAIN: expected a factor such as 1.5");
        }
        gain.ok().flatten()
    })
}

fn parse_gain(text: &str) -> Result<Option<f32>, ()> {
    match text.trim().parse::<f32>() {
        Ok(g) if g.is_finite() && g >= 0.0 => Ok((g != 0.0 && g != 1.0).then_some(g.min(MAX_GAIN))),
        _ => Err(()),
    }
}

/// What a title import of `name`, bound to the host's `address`, is bound
/// to instead.
pub(crate) fn import(name: &str, address: usize) -> usize {
    if name != "CoCreateInstance" || gain().is_none() {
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
            None => tracing::warn!(index, "audio gain: could not hook a vtable slot"),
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

/// The object sample format of each render stream, by stream.
static STREAMS: RwLock<Vec<(usize, Option<Sample>)>> = RwLock::new(Vec::new());

thread_local! {
    /// The buffers handed out since this thread's update began.
    static PENDING: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
    /// What this thread's updates sent out since its last report.
    static METER: RefCell<Meter> = RefCell::new(Meter::new());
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

    fn add(&mut self, level: Level) {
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
                over,
                samples,
                "audio gain: samples over full scale"
            );
        } else {
            tracing::debug!(peak_db, samples, "audio gain: level");
        }
        *self = Meter::new();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sample {
    F32,
    I16,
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
            let sample = stream_sample(params.cast());
            match sample {
                Some(sample) => tracing::info!(
                    ?sample,
                    gain = gain(),
                    "audio gain on a spatial audio stream"
                ),
                None => tracing::warn!(
                    "audio gain: a spatial audio stream of another sample format is left as it is"
                ),
            }
            {
                let mut all = STREAMS.write().unwrap_or_else(|e| e.into_inner());
                all.retain(|&(s, _)| s != stream as usize);
                all.push((stream as usize, sample));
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
    let sample = {
        let all = STREAMS.read().unwrap_or_else(|e| e.into_inner());
        all.iter()
            .find(|&&(s, _)| s == this as usize)
            .and_then(|&(_, f)| f)
    };
    PENDING.with(|p| {
        let mut pending = p.borrow_mut();
        if let (Some(sample), Some(gain)) = (sample, gain()) {
            let mut level = Level::default();
            for &(at, len) in pending.iter() {
                // SAFETY: buffers `GetBuffer` handed out for the update this call ends.
                level.add(unsafe { scale(sample, gain, at as *mut u8, len) });
            }
            METER.with(|m| m.borrow_mut().add(level));
        }
        pending.clear();
    });
    // SAFETY: called through the vtable we hooked.
    let real: Real = unsafe { std::mem::transmute(STREAM_END_HOOK.original(this)) };
    // SAFETY: the caller's own argument.
    unsafe { real(this) }
}

/// The object sample format a stream activation asks for, from its
/// `PROPVARIANT` (a blob of `SpatialAudioObjectRenderStreamActivationParams`,
/// whose first field is the `WAVEFORMATEX`).
///
/// # Safety
/// `params` is null or a valid `PROPVARIANT`.
unsafe fn stream_sample(params: *const u8) -> Option<Sample> {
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
    unsafe { wave_sample(format) }
}

/// # Safety
/// `format` is null or a valid `WAVEFORMATEX` (with its extension when it
/// says it has one).
unsafe fn wave_sample(format: *const u8) -> Option<Sample> {
    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;
    if format.is_null() {
        return None;
    }
    // SAFETY: as the caller says.
    let (tag, bits, extra) = unsafe {
        (
            format.cast::<u16>().read_unaligned(),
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
    match (tag, bits) {
        (WAVE_FORMAT_IEEE_FLOAT, 32) => Some(Sample::F32),
        (WAVE_FORMAT_PCM, 16) => Some(Sample::I16),
        _ => None,
    }
}

/// Multiplies the samples of `bytes` bytes at `at` by `gain`; their level
/// after.
///
/// # Safety
/// `at` points at `bytes` writable bytes no one else touches meanwhile.
unsafe fn scale(sample: Sample, gain: f32, at: *mut u8, bytes: usize) -> Level {
    let mut level = Level::default();
    let mut meet = |v: f32| {
        let v = v.abs();
        level.peak = level.peak.max(v);
        level.over += u64::from(v > 1.0);
        level.samples += 1;
    };
    match sample {
        Sample::F32 if at.align_offset(4) == 0 => {
            // SAFETY: as the caller says, aligned.
            let all = unsafe { std::slice::from_raw_parts_mut(at.cast::<f32>(), bytes / 4) };
            for s in all {
                *s *= gain;
                meet(*s);
            }
        }
        Sample::I16 if at.align_offset(2) == 0 => {
            // SAFETY: as the caller says, aligned.
            let all = unsafe { std::slice::from_raw_parts_mut(at.cast::<i16>(), bytes / 2) };
            for s in all {
                let v = f32::from(*s) * gain;
                meet(v / 32767.0);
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

    #[test]
    fn the_factor_is_read() {
        assert_eq!(parse_gain("1.5"), Ok(Some(1.5)));
        assert_eq!(parse_gain(" 2 "), Ok(Some(2.0)));
        assert_eq!(parse_gain("0.5"), Ok(Some(0.5)));
        assert_eq!(parse_gain("9"), Ok(Some(MAX_GAIN)));
        assert_eq!(parse_gain("1"), Ok(None));
        assert_eq!(parse_gain("0"), Ok(None));
        assert_eq!(parse_gain("-1"), Err(()));
        assert_eq!(parse_gain("loud"), Err(()));
        assert_eq!(parse_gain("inf"), Err(()));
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
        let f = |w: Vec<u8>| unsafe { wave_sample(w.as_ptr()) };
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
        assert_eq!(unsafe { wave_sample(std::ptr::null()) }, None);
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
            unsafe { stream_sample(variant.as_ptr()) },
            Some(Sample::F32)
        );
        variant[0] = 0;
        // SAFETY: as above.
        assert_eq!(unsafe { stream_sample(variant.as_ptr()) }, None);
    }

    #[test]
    fn samples_are_scaled() {
        let mut f = [0.25f32, -0.5, 0.8];
        // SAFETY: the array's own bytes.
        let level = unsafe { scale(Sample::F32, 2.0, f.as_mut_ptr().cast(), size_of_val(&f)) };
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
        // SAFETY: as above.
        let level = unsafe { scale(Sample::I16, 1.5, i.as_mut_ptr().cast(), size_of_val(&i)) };
        assert_eq!(i, [1500, -1500, i16::MAX, i16::MIN]);
        assert_eq!((level.over, level.samples), (2, 4));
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
            std::env::set_var("VICTORY_AUDIO_GAIN", "2");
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
            assert!(STREAMS.read().unwrap().iter().any(|&(s, f)| s == stream as usize && f == Some(Sample::F32)));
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
                samples.fill(0.001);
                assert_eq!(PENDING.with(|p| p.borrow().len()), 1);
                let end: unsafe extern "system" fn(*mut c_void) -> i32 = std::mem::transmute(slot(stream, 9));
                assert!(end(stream) >= 0);
                assert_eq!(PENDING.with(|p| p.borrow().len()), 0);
                if round == 0 {
                    eprintln!("frames {frames} bytes {len} after end: {}", samples[0]);
                    assert_eq!(samples[0], 0.002);
                }
            }
            eprintln!("live spatial audio ok");
        }
    }
    // TEMP-LIVE-END
}
