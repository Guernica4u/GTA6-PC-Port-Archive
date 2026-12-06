//! Debugging aid: `VICTORY_AUDIO_CAPTURE=<file.wav>` records what the title
//! plays, 48 kHz stereo 16-bit, through process loopback: our own process
//! tree only, never the rest of the host's mix. Stretches where nothing was
//! played are written as silence, so the file keeps real time.
//!
//! The recorder runs in a child copy of this executable: an audio client
//! in the title's process raises that process's timer resolution, which
//! changes how the title's own waits behave.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Once;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVE_FORMAT_PCM, WAVEFORMATEX,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, Sleep, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface, Ref, implement};

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const BITS_PER_SAMPLE: u16 = 16;
const FRAME_BYTES: usize = (CHANNELS as usize) * (BITS_PER_SAMPLE as usize / 8);

/// Environment variable specifying the target PID in the recorder child process.
const TARGET_ENV: &str = "VICTORY_AUDIO_CAPTURE_OF";
/// Environment variable specifying the output `.wav` path.
const CAPTURE_ENV: &str = "VICTORY_AUDIO_CAPTURE";

/// Activation completes asynchronously; the recording thread polls for it.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated;

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Starts the recorder if `VICTORY_AUDIO_CAPTURE` names a file. With this
/// module's debug log, also logs once a second what a `Sleep(1)` takes in
/// this process (the title's millisecond waits get the same).
pub fn start() {
    static PROBE_ONCE: Once = Once::new();

    if tracing::enabled!(tracing::Level::DEBUG) {
        PROBE_ONCE.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("victory timing probe".into())
                .spawn(|| {
                    loop {
                        std::thread::sleep(Duration::from_secs(1));
                        let at = Instant::now();
                        // SAFETY: `Sleep` is a plain Win32 thread wait with no preconditions.
                        unsafe { Sleep(1) };
                        let ms = at.elapsed().as_secs_f32() * 1000.0;
                        tracing::debug!(ms, "Sleep(1) took");
                    }
                });
        });
    }

    if let Some(output_path) = std::env::var_os(CAPTURE_ENV)
        && let Err(e) = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe)
                .env(TARGET_ENV, std::process::id().to_string())
                .env(CAPTURE_ENV, output_path)
                .spawn()
        })
    {
        tracing::warn!("audio capture not started: {e}");
    }
}

/// In the recorder (a child started by [`start`]): records until the
/// target exits and returns `true`; returns `false` in any other process.
pub fn child() -> bool {
    let Some(pid_raw) = std::env::var_os(TARGET_ENV) else {
        return false;
    };

    // Once `TARGET_ENV` is present, this process is unconditionally the recorder
    // child. Always return `true` so a malformed environment can never fall
    // through into `start()` and spawn recursively.
    let pid = pid_raw.to_str().and_then(|p| p.parse::<u32>().ok());
    let path = std::env::var_os(CAPTURE_ENV);

    match (pid, path) {
        (Some(pid), Some(path)) => {
            if let Err(e) = record(pid, Path::new(&path)) {
                tracing::warn!("audio capture stopped: {e}");
            }
        }
        _ => {
            tracing::warn!("audio capture child started with invalid environment");
        }
    }

    true
}

fn header(frames: u64) -> [u8; 44] {
    // RIFF/WAV stores payload size as u32 (~4 GiB max, ~6h12m at 48 kHz stereo).
    // Saturate cleanly if a debug capture exceeds that limit.
    let data = u32::try_from(frames.saturating_mul(FRAME_BYTES as u64)).unwrap_or(u32::MAX - 36);
    let byte_rate = RATE * (FRAME_BYTES as u32);
    let block_align = FRAME_BYTES as u16;

    let mut h = [0u8; 44];
    let fields: [(&[u8], usize); 11] = [
        (b"RIFF", 0),
        (&(36 + data).to_le_bytes(), 4),
        (b"WAVEfmt ", 8),
        (&16u32.to_le_bytes(), 16),
        (&1u16.to_le_bytes(), 20),
        (&CHANNELS.to_le_bytes(), 22),
        (&RATE.to_le_bytes(), 24),
        (&byte_rate.to_le_bytes(), 28),
        (&block_align.to_le_bytes(), 32),
        (&BITS_PER_SAMPLE.to_le_bytes(), 34),
        (b"data", 36),
    ];
    for (bytes, at) in fields {
        h[at..at + bytes.len()].copy_from_slice(bytes);
    }
    h[40..].copy_from_slice(&data.to_le_bytes());
    h
}

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: Matches a successful `CoInitializeEx` on this thread.
        unsafe { CoUninitialize() };
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid, owned Win32 handle not closed elsewhere.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct BufferGuard<'a> {
    capture: &'a IAudioCaptureClient,
    frames: u32,
}

impl Drop for BufferGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.frames` came directly from the matching `GetBuffer` call.
        unsafe {
            let _ = self.capture.ReleaseBuffer(self.frames);
        }
    }
}

fn write_silence<W: Write>(writer: &mut W, mut total_bytes: usize) -> std::io::Result<()> {
    const ZERO_BUF: [u8; 4096] = [0u8; 4096];
    while total_bytes > 0 {
        let chunk = total_bytes.min(ZERO_BUF.len());
        writer.write_all(&ZERO_BUF[..chunk])?;
        total_bytes -= chunk;
    }
    Ok(())
}

fn record(pid: u32, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: Standard MTA COM initialization on a dedicated worker thread.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _com_guard = ComGuard;

    // SAFETY: `OpenProcess` with `PROCESS_SYNCHRONIZE` requires no pointers;
    // the returned handle is immediately wrapped in `HandleGuard`.
    let target = HandleGuard(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? });

    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };

    /// ABI-compatible `PROPVARIANT` holding a `VT_BLOB` payload.
    #[repr(C)]
    struct BlobPropVariant {
        vt: u16,
        reserved: [u16; 3],
        size: u32,
        data: *const AUDIOCLIENT_ACTIVATION_PARAMS,
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = {
        assert!(size_of::<BlobPropVariant>() == 24);
        assert!(align_of::<BlobPropVariant>() == 8);
    };

    let blob = BlobPropVariant {
        vt: VT_BLOB.0,
        reserved: [0; 3],
        size: u32::try_from(size_of_val(&params))?,
        data: &params,
    };

    let handler: IActivateAudioInterfaceCompletionHandler = Activated.into();

    // SAFETY: `blob` matches the Win32 `PROPVARIANT` layout for `VT_BLOB`,
    // `params` outlives the call (WASAPI copies the activation parameters
    // synchronously before returning the async operation), and `handler` is a
    // valid COM object.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some((&raw const blob).cast()),
            &handler,
        )?
    };

    let activation_start = Instant::now();
    let client = loop {
        let (mut hr, mut client) = (HRESULT(0), None::<IUnknown>);
        // SAFETY: Output pointers are valid local stack variables.
        // Fails (`E_ILLEGAL_METHOD_CALL`) until activation completes.
        let ready = unsafe { operation.GetActivateResult(&mut hr, &mut client).is_ok() };
        if ready {
            hr.ok()?;
            break client.ok_or("no audio client")?.cast::<IAudioClient>()?;
        }
        if activation_start.elapsed() > Duration::from_secs(5) {
            return Err("audio interface activation timed out".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    let format = WAVEFORMATEX {
        wFormatTag: u16::try_from(WAVE_FORMAT_PCM)?,
        nChannels: CHANNELS,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * (FRAME_BYTES as u32),
        nBlockAlign: FRAME_BYTES as u16,
        wBitsPerSample: BITS_PER_SAMPLE,
        cbSize: 0,
    };
    // SAFETY: format is a valid initialized WAVEFORMATEX structure.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            10_000_000,
            0,
            &format,
            None,
        )?;
    }
    // SAFETY: client is initialized and IAudioCaptureClient is a valid service.
    let capture: IAudioCaptureClient = unsafe { client.GetService()? };
    let file = File::create(path)?;
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    writer.write_all(&header(0))?;
    // SAFETY: client is initialized and not yet started.
    unsafe { client.Start()? };
    tracing::info!(path = %path.display(), "recording the title's audio");
    let (mut written, mut first) = (0u64, None);
    let mut patched = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(10));
        // SAFETY: target.0 is a valid process handle kept alive by HandleGuard.
        let ended = unsafe { WaitForSingleObject(target.0, 0) == WAIT_OBJECT_0 };
        // SAFETY: capture is a valid IAudioCaptureClient for the active stream.
        while unsafe { capture.GetNextPacketSize()? } > 0 {
            let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0);
            // SAFETY: Output pointers are valid stack locals; the returned buffer
            // is released when _buf_guard drops at the end of this iteration.
            unsafe {
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
            }
            let _buf_guard = BufferGuard {
                capture: &capture,
                frames,
            };
            if frames == 0 {
                continue;
            }
            // Where this packet belongs, from its timestamp (100 ns units).
            let start_qpc = *first.get_or_insert(qpc);
            let delta_qpc = u128::from(qpc.saturating_sub(start_qpc));
            let at = ((delta_qpc * u128::from(RATE)) / 10_000_000) as u64;
            if at > written + u64::from(RATE / 500) {
                let gap_frames = at - written;
                let gap_bytes = usize::try_from(gap_frames)?
                    .checked_mul(FRAME_BYTES)
                    .ok_or("silence gap overflow")?;
                tracing::debug!(
                    ms = gap_frames * 1000 / u64::from(RATE),
                    "audio capture: nothing played"
                );
                write_silence(&mut writer, gap_bytes)?;
                written = at;
            }
            let bytes = (frames as usize)
                .checked_mul(FRAME_BYTES)
                .ok_or("packet byte count overflow")?;
            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
            if is_silent || data.is_null() {
                write_silence(&mut writer, bytes)?;
            } else {
                // SAFETY: GetBuffer guarantees data is valid for frames * FRAME_BYTES
                // bytes until ReleaseBuffer is called when _buf_guard drops.
                let pcm = unsafe { std::slice::from_raw_parts(data, bytes) };
                writer.write_all(pcm)?;
            }
            if (flags & (AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32)) != 0 && written > 0 {
                tracing::debug!("audio capture: discontinuity");
            }
            written += u64::from(frames);
        }
        if ended || patched.elapsed() >= Duration::from_secs(1) {
            // Keep WAV header sizes valid on disk at all times: runs often end by being killed.
            writer.flush()?;
            writer.seek(SeekFrom::Start(0))?;
            writer.write_all(&header(written))?;
            writer.seek(SeekFrom::End(0))?;
            writer.flush()?;
            patched = Instant::now();
        }
        if ended {
            // SAFETY: client is started and we are tearing down the capture loop.
            unsafe {
                let _ = client.Stop();
            }
            return Ok(());
        }
    }
}
