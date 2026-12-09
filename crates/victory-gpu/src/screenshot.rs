//! F12 screenshots: the next presented full-size frame, saved as a PNG in
//! `screenshots\` beside the executable (`VICTORY_SCREENSHOT_DIR` moves the
//! folder, `VICTORY_SCREENSHOT=0` turns the key off).
//!
//! The window procedure asks [`request`] for the key; the presenter, at the
//! present after one is asked for, reads the back buffer back into a
//! readback buffer of its own in the frame's command list ([`take`]) and
//! saves it once the GPU has run ([`complete`]). One screenshot is in flight
//! at most, and a frame with one waiting is presented synchronously, so the
//! map happens after the copy has finished. 8-bit RGBA and BGRA back buffers
//! and the 10-bit SDR format are saved; a PQ (HDR10) picture is refused with
//! a note, since its words are tone-mapped values, not colours.
//!
//! [`crate::capture`] is the diagnostics' half-size writer; this module is
//! the player's full-size one and works in release builds.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// A screenshot was asked for and the presenter has not taken it yet.
static PENDING: AtomicBool = AtomicBool::new(false);
/// One is being read back or saved: another request is dropped, not queued.
static IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// The colours a back buffer can be saved from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Colour {
    /// `R8G8B8A8_UNORM` / `_SRGB`.
    Rgba8,
    /// `B8G8R8A8_UNORM` / `_SRGB`.
    Bgra8,
    /// `R10G10B10A2_UNORM`, the SDR 10-bit output.
    Rgb10,
}

/// The colours `format` can be saved as; `None` for float and HDR formats.
pub(crate) fn colour_of(format: u32) -> Option<Colour> {
    match format {
        28 | 29 => Some(Colour::Rgba8),
        87 | 91 => Some(Colour::Bgra8),
        24 => Some(Colour::Rgb10),
        _ => None,
    }
}

/// One 10-bit channel as 8 bits, rounded.
fn ten_to_eight(value: u32) -> u8 {
    let value = value & 0x3ff;
    u8::try_from((value * 255 + 511) / 1023).unwrap_or(255)
}

/// `rows` (`pitch` bytes a row, top to bottom) as packed 8-bit RGB.
pub(crate) fn to_rgb(width: usize, height: usize, pitch: usize, colour: Colour, rows: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        let row = &rows[y * pitch..];
        for x in 0..width {
            let p = &row[x * 4..][..4];
            match colour {
                Colour::Rgba8 => out.extend([p[0], p[1], p[2]]),
                Colour::Bgra8 => out.extend([p[2], p[1], p[0]]),
                Colour::Rgb10 => {
                    let word = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    out.extend([
                        ten_to_eight(word),
                        ten_to_eight(word >> 10),
                        ten_to_eight(word >> 20),
                    ]);
                }
            }
        }
    }
    out
}

/// Bytes a readback copy of `height` rows `pitch` bytes apart takes.
pub(crate) fn readback_bytes(pitch: u32, height: u32) -> Option<u64> {
    u64::from(pitch).checked_mul(u64::from(height))
}

/// The file a screenshot is saved as.
pub(crate) fn file_name(n: u64) -> String {
    format!("screenshot-{n}.png")
}

/// The first number at or after `from` whose file is not there: a shot never
/// overwrites an earlier one.
pub(crate) fn free_number(from: u64, exists: impl Fn(u64) -> bool) -> u64 {
    let mut n = from;
    while exists(n) {
        n = n.saturating_add(1);
    }
    n
}

/// Whether `VICTORY_SCREENSHOT` turns the hotkey off.
pub(crate) fn disabled(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !disabled(std::env::var("VICTORY_SCREENSHOT").ok().as_deref()))
}

/// Where screenshots go: `VICTORY_SCREENSHOT_DIR`, else `screenshots\` beside
/// the executable. `None` when the hotkey is off.
pub(crate) fn folder() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if !enabled() {
            return None;
        }
        let dir = std::env::var_os("VICTORY_SCREENSHOT_DIR")
            .map(PathBuf::from)
            .or_else(|| Some(std::env::current_exe().ok()?.parent()?.join("screenshots")))?;
        Some(dir)
    })
    .as_ref()
}

/// Asks for a screenshot of the next presented frame. `true` when the key is
/// ours to take: a request that cannot be served (HDR10, a format this writer
/// does not know) is still taken and says why in the log.
pub fn request() -> bool {
    if folder().is_none() {
        return false;
    }
    if crate::hdr::hdr_active() {
        tracing::warn!(
            "screenshot: refused: HDR10 is on and the buffer holds a PQ picture, not colours \
             (unset VICTORY_HDR10 for an SDR screenshot)"
        );
        return true;
    }
    if PENDING.load(Relaxed) || IN_FLIGHT.load(Relaxed) {
        tracing::info!("screenshot: one is already on its way");
        return true;
    }
    PENDING.store(true, Relaxed);
    tracing::info!(
        frame = crate::frame::current(),
        "screenshot: the next presented frame will be saved"
    );
    true
}

/// Whether a screenshot waits for the next present (the presenter then keeps
/// that frame synchronous so its copy has run before it is mapped).
pub(crate) fn pending() -> bool {
    PENDING.load(Relaxed)
}

/// A readback buffer of the frame taken at a present, and where its rows are.
pub(crate) struct Taken {
    buffer: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
}

/// At a present: when a screenshot waits, records the copy of `back` into a
/// readback buffer in `list`, and leaves `back` in `COPY_DEST` where the
/// presenter's last transition expects it.
pub(crate) fn take(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    frame: u64,
) -> Option<Taken> {
    if !PENDING.swap(false, Relaxed) {
        return None;
    }
    if IN_FLIGHT.swap(true, Relaxed) {
        tracing::info!(frame, "screenshot: the last one is still being saved");
        return None;
    }
    let taken = record(device, list, back, frame);
    if taken.is_none() {
        IN_FLIGHT.store(false, Relaxed);
    }
    taken
}

/// Records the back buffer's copy; `None` when it cannot be saved.
fn record(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    frame: u64,
) -> Option<Taken> {
    // SAFETY: a live swap-chain buffer.
    let desc = unsafe { back.GetDesc() };
    if crate::hdr::hdr_active() {
        tracing::warn!(frame, "screenshot: refused: HDR10 presentation is on");
        return None;
    }
    if colour_of(desc.Format.0 as u32).is_none() {
        tracing::warn!(
            frame,
            format = desc.Format.0,
            "screenshot: refused: the back buffer is not 8-bit RGBA/BGRA or 10-bit"
        );
        return None;
    }
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut total = 0;
    // SAFETY: a live texture; outputs for one subresource.
    unsafe {
        device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut footprint), None, None, Some(&mut total));
    }
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        ..Default::default()
    };
    let buffer_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: total,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain creation, an open list, and locations naming live resources.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &buffer_desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
            .ok()?;
        let readback = buffer.as_ref()?;
        list.ResourceBarrier(&[crate::host::transition(
            back,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(readback),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: footprint,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(back),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        list.ResourceBarrier(&[crate::host::transition(
            back,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
    }
    Some(Taken {
        buffer: buffer?,
        footprint,
    })
}

/// Once the frame's commands have run: saves the frame taken by [`take`].
pub(crate) fn complete(frame: u64, taken: Option<Taken>) {
    let Some(taken) = taken else {
        return;
    };
    save(frame, &taken);
    IN_FLIGHT.store(false, Relaxed);
}

/// Maps the readback buffer and writes the frame as a PNG.
fn save(frame: u64, taken: &Taken) {
    let Some(folder) = folder() else {
        return;
    };
    let f = taken.footprint.Footprint;
    let Some(colour) = colour_of(f.Format.0 as u32) else {
        return;
    };
    let (width, height, pitch) = (f.Width as usize, f.Height as usize, f.RowPitch as usize);
    let Some(len) = readback_bytes(f.RowPitch, f.Height).and_then(|len| usize::try_from(len).ok()) else {
        tracing::warn!(frame, "screenshot: the readback size overflows");
        return;
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy finished (a screenshot's frame is presented
    // synchronously); the mapping spans the footprint's rows.
    unsafe {
        if let Err(error) = taken.buffer.Map(0, None, Some(&mut data)) {
            tracing::warn!(frame, %error, "screenshot: the readback could not be mapped");
            return;
        }
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), len);
        let rgb = to_rgb(width, height, pitch, colour, rows);
        taken.buffer.Unmap(0, None);
        let png = crate::png::rgb(f.Width, f.Height, &rgb);
        if let Err(error) = std::fs::create_dir_all(folder) {
            tracing::warn!(frame, %error, "screenshot: the folder could not be created");
            return;
        }
        let n = free_number(1, |n| folder.join(file_name(n)).exists());
        let path = folder.join(file_name(n));
        match std::fs::write(&path, png) {
            Ok(()) => tracing::info!(frame, width = f.Width, height = f.Height, path = %path.display(), "screenshot saved"),
            Err(error) => tracing::warn!(frame, %error, path = %path.display(), "screenshot not saved"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Colour, colour_of, disabled, file_name, free_number, readback_bytes, to_rgb};

    #[test]
    fn a_shot_never_overwrites_an_earlier_one() {
        assert_eq!(file_name(1), "screenshot-1.png");
        assert_eq!(file_name(12), "screenshot-12.png");
        assert_eq!(free_number(1, |_| false), 1);
        let taken = [1, 2, 4];
        assert_eq!(free_number(1, |n| taken.contains(&n)), 3);
        assert_eq!(free_number(3, |n| taken.contains(&n)), 3);
        assert_eq!(free_number(2, |n| (2..=9).contains(&n)), 10);
    }

    #[test]
    fn only_8_and_10_bit_colour_back_buffers_are_saved() {
        assert_eq!(colour_of(28), Some(Colour::Rgba8));
        assert_eq!(colour_of(29), Some(Colour::Rgba8));
        assert_eq!(colour_of(87), Some(Colour::Bgra8));
        assert_eq!(colour_of(91), Some(Colour::Bgra8));
        assert_eq!(colour_of(24), Some(Colour::Rgb10));
        // A float HDR picture and a typeless format have no colour to write.
        assert_eq!(colour_of(10), None);
        assert_eq!(colour_of(26), None);
        assert_eq!(colour_of(27), None);
        assert_eq!(colour_of(0), None);
    }

    #[test]
    fn readback_rows_are_a_pitch_and_a_height() {
        // 8-bit 4K, and a padded 10-bit row (the copy's footprint pitch).
        assert_eq!(readback_bytes(3840 * 4, 2160), Some(3840 * 4 * 2160));
        assert_eq!(readback_bytes(21_760, 1080), Some(21_760 * 1080));
        assert_eq!(readback_bytes(u32::MAX, 2), Some(u64::from(u32::MAX) * 2));
    }

    #[test]
    fn eight_bit_rows_keep_their_channels_and_skip_padding() {
        let rgba = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        assert_eq!(to_rgb(1, 2, 4, Colour::Rgba8, &rgba), [1, 2, 3, 5, 6, 7]);
        let bgra = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        assert_eq!(to_rgb(1, 2, 4, Colour::Bgra8, &bgra), [3, 2, 1, 7, 6, 5]);
        // A padded row: the second row starts at the pitch, not at the width.
        let padded = [1, 2, 3, 4, 99, 99, 5, 6, 7, 8, 99, 99];
        assert_eq!(to_rgb(1, 2, 6, Colour::Rgba8, &padded), [1, 2, 3, 5, 6, 7]);
    }

    #[test]
    fn ten_bit_rows_scale_each_channel_to_eight_bits() {
        // Red 0x3ff, green 0x200, blue 0 in the word's low thirty bits.
        let word = 0x3ffu32 | 0x200 << 10;
        let rows = word.to_le_bytes();
        let rgb = to_rgb(1, 1, 4, Colour::Rgb10, &rows);
        // 0x3ff is full, 0x200 is 512/1023 = 128, and the top bits are alpha.
        assert_eq!(rgb, [255, 128, 0]);
        // Alpha (the top two bits) is ignored, and 0 stays 0.
        let opaque_black = 0xc000_0000u32.to_le_bytes();
        assert_eq!(to_rgb(1, 1, 4, Colour::Rgb10, &opaque_black), [0, 0, 0]);
    }

    #[test]
    fn the_switch_turns_the_hotkey_off() {
        for off in ["0", " off ", "FALSE", "no"] {
            assert!(disabled(Some(off)), "{off}");
        }
        for on in ["1", "on", "", "yes", "true"] {
            assert!(!disabled(Some(on)), "{on}");
        }
        assert!(!disabled(None));
    }
}
