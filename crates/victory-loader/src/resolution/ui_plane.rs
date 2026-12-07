//! Keep the title's interface on a 3840x2160 plane of its own at 1080p/720p,
//! as SlaktarnVI does with `VICTORY_UI_PLANE=3840x2160`. The scene stays at
//! the output size, the interface is drawn at 4K, and the host's two-plane
//! compositor (`victory_gpu::compose`) downsamples the interface plane onto
//! the scene. Nothing scales fwui or Scaleform, so the phone,
//! subtitles and HUD keep their 4K proportions by construction.
//!
//! Ported from closed PR #79 (benlann, `resolution: enable 4K split UI plane
//! at 1080p`). Its 35-byte prefix fits exactly before the title's code at
//! `+0x224354e`, so the `OUTPUT` site keeps its 61 bytes and the original tail
//! (set screen size, call the height-change path) runs unchanged.
//!
//! [`super::ui_root_scale_for`] (PR #49) already gives the interface its 4K
//! root size below 2160 lines; this module adds the two settings fields that
//! make the title present it as a second plane instead of blending it into
//! the scene.

use super::OUTPUT;
use std::ffi::OsStr;

/// The Series X back-buffer pool the split-display path needs (82 MiB); the
/// single-plane path leaves the title's 64 MiB in place.
pub(super) const SPLIT_POOL_BYTES: u32 = 82 << 20;

/// Scale from the output to the 3840x2160 interface plane, for the outputs
/// whose packed size the 35-byte prefix can derive with one `lea`:
/// `2` at 1920x1080, `3` at 1280x720. `3840x2160` itself is already 1:1 and
/// is left alone (see [`plane_scale`]); 2560x1440 (1.5x), non-16:9 and other
/// sizes do not fit the prefix and are left on the existing path.
pub(super) fn scale_for(output: (u32, u32)) -> Option<u32> {
    match output {
        (1920, 1080) => Some(2),
        (1280, 720) => Some(3),
        _ => None,
    }
}

/// Scale from an output to the interface plane, `1` at 4K itself. A scale of
/// one means "no split needed": the title already presents one 4K plane.
pub(super) fn plane_scale(output: (u32, u32)) -> Option<u32> {
    match output {
        (3840, 2160) => Some(1),
        _ => scale_for(output),
    }
}

/// The interface plane's size for `output`: the scene times [`plane_scale`],
/// so `3840x2160` at 1080p and 720p and 1:1 at 4K. This is the `uiResolution`
/// value [`output_code`] writes into the settings (+0x1ec), and the size the
/// map family must lay the pause map out at when the plane carries the
/// interface (see `super::map_layout`). `None` for outputs the split path does
/// not carry (1440p, non-16:9, others).
pub(super) fn interface_size(output: (u32, u32)) -> Option<(u32, u32)> {
    let scale = plane_scale(output)?;
    Some((output.0 * scale, output.1 * scale))
}

/// `VICTORY_SPLIT_UI_4K` enables the separate interface plane at 1080p/720p.
/// The default is off: the root-size path (PR #49) is the default fix, this
/// is an alternative presentation path that a run must A/B first. `0`, `off`
/// and `false` keep it off; `1`, `on`, `true` and `yes` turn it on.
pub(super) fn enabled(var: Option<&OsStr>) -> bool {
    let Some(value) = var.and_then(OsStr::to_str) else {
        return false;
    };
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "on" | "true" | "yes"
    )
}

/// The interface-plane scale for `output` when `var` turns the switch on:
/// `Some(2)` at 1080p, `Some(3)` at 720p, and `None` otherwise (switch off,
/// 4K already 1:1, 1440p, non-16:9, other sizes).
pub(super) fn requested(output: (u32, u32), var: Option<&OsStr>) -> Option<u32> {
    if !enabled(var) {
        return None;
    }
    plane_scale(output).filter(|&scale| scale > 1)
}

/// Patch bytes for `OUTPUT` setting `resolutionFullscreen = w x h`,
/// `uiResolution = 3840 x 2160`, and `uiOverlay = true`. `None` for outputs
/// [`scale_for`] does not support.
pub(super) fn output_code(width: u32, height: u32) -> Option<Vec<u8>> {
    // Both modes derive packed 3840x2160 from packed w x h with one 4-byte
    // `lea rdx, ...`, which is what fits the prefix before +0x224354e.
    let scale_op: [u8; 4] = match scale_for((width, height))? {
        2 => [0x48, 0x8d, 0x14, 0x00], // lea rdx, [rax + rax]   -> 2x
        3 => [0x48, 0x8d, 0x14, 0x40], // lea rdx, [rax + 2*rax] -> 3x
        _ => return None,
    };
    let mut prefix = vec![0x48, 0x8d, 0x8e]; // lea rcx, [rsi + uiOverlay (+0x1e8)]
    prefix.extend(0x1e8u32.to_le_bytes());
    prefix.extend([0x48, 0xb8]); // mov rax, packed (width | (height << 32))
    prefix.extend(width.to_le_bytes());
    prefix.extend(height.to_le_bytes());
    prefix.extend([0x48, 0x89, 0x41, 0x1c]); // resolutionFullscreen (+0x204) = rax
    prefix.extend(scale_op); // rdx = packed 3840x2160
    prefix.extend([0x48, 0x89, 0x51, 0x04]); // uiResolution (+0x1ec) = rdx
    prefix.extend([0xc6, 0x01, 0x01]); // uiOverlay (+0x1e8) = true
    prefix.extend([0x8b, 0x79, 0x20]); // mov edi, [rcx + 0x20] (output height)

    let mut code = OUTPUT.bytes.to_vec();
    debug_assert_eq!(prefix.len(), 35);
    code[..prefix.len()].copy_from_slice(&prefix);
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_scale_is_one_at_4k_and_integer_at_1080p_and_720p() {
        // 4K is already one plane: the default must leave it untouched.
        assert_eq!(plane_scale((3840, 2160)), Some(1));
        assert_eq!(scale_for((3840, 2160)), None);
        assert_eq!(plane_scale((1920, 1080)), Some(2)); // 1920 * 2 = 3840
        assert_eq!(plane_scale((1280, 720)), Some(3)); // 1280 * 3 = 3840
    }

    #[test]
    fn unsupported_outputs_stay_on_the_existing_path() {
        // 1440p is 1.5x: the 35-byte prefix has no 4-byte lea for it.
        assert_eq!(plane_scale((2560, 1440)), None);
        // Non-16:9 outputs do not land on 3840x2160 at all.
        for output in [
            (1920, 1200),
            (2560, 1080),
            (3440, 1440),
            (5120, 2160),
            (1664, 936),
        ] {
            assert_eq!(plane_scale(output), None, "{output:?}");
        }
    }

    #[test]
    fn switch_is_off_by_default_and_parses_the_usual_spellings() {
        assert!(!enabled(None));
        for off in ["0", "off", "false", "no", ""] {
            assert!(!enabled(Some(OsStr::new(off))), "{off:?}");
        }
        for on in ["1", "on", "true", "yes", " ON "] {
            assert!(enabled(Some(OsStr::new(on))), "{on:?}");
        }
        assert!(!enabled(Some(OsStr::new("2"))));
    }

    #[test]
    fn requested_scales_only_when_the_switch_is_on_and_the_output_is_supported() {
        let on = Some(OsStr::new("1"));
        // Default: off, so the existing one-plane path runs at every size.
        assert_eq!(requested((1920, 1080), None), None);
        assert_eq!(requested((1920, 1080), Some(OsStr::new("0"))), None);
        // On: 1080p is 2x, 720p is 3x.
        assert_eq!(requested((1920, 1080), on), Some(2));
        assert_eq!(requested((1280, 720), on), Some(3));
        // 4K is already one 4K plane: never split it, switch or not.
        assert_eq!(requested((3840, 2160), None), None);
        assert_eq!(requested((3840, 2160), on), None);
        // 1440p (1.5x) and non-16:9 outputs are not supported.
        assert_eq!(requested((2560, 1440), on), None);
        for output in [(1920, 1200), (2560, 1080), (3440, 1440), (5120, 2160)] {
            assert_eq!(requested(output, on), None, "{output:?}");
        }
    }

    #[test]
    fn default_leaves_4k_alone_and_1080p_on_the_current_path() {
        // With the switch unset nothing asks for a split, so 4K is untouched
        // and 1080p keeps the one-plane output patch.
        assert!(!enabled(None));
        assert_eq!(requested((3840, 2160), None), None);
        assert_eq!(requested((1920, 1080), None), None);
        assert!(output_code(3840, 2160).is_none());
    }

    #[test]
    fn generates_exact_61_byte_patches_for_1080p_and_720p() {
        for (w, h, scale_byte) in [(1920, 1080, 0x00u8), (1280, 720, 0x40u8)] {
            let code = output_code(w, h).expect("supported mode");
            assert_eq!(code.len(), OUTPUT.bytes.len());
            assert_eq!(code.len(), 61);
            let packed = u64::from_le_bytes(code[9..17].try_into().unwrap());
            assert_eq!((packed as u32, (packed >> 32) as u32), (w, h));
            assert_eq!(code[21..25], [0x48, 0x8d, 0x14, scale_byte]);
            let factor = if scale_byte == 0x00 { 2 } else { 3 };
            let ui = packed * factor;
            assert_eq!((ui as u32, (ui >> 32) as u32), (3840, 2160));
            assert_eq!(code[25..29], [0x48, 0x89, 0x51, 0x04]);
            assert_eq!(code[29..32], [0xc6, 0x01, 0x01]);
            assert_eq!(code[32..35], [0x8b, 0x79, 0x20]);
            assert_eq!(code[35..], OUTPUT.bytes[35..]);
        }
        assert!(output_code(2560, 1440).is_none());
        assert!(output_code(3840, 2160).is_none());
    }

    #[test]
    fn the_interface_plane_is_4k_at_1080p_and_720p() {
        // Both split outputs derive 3840x2160 with one integer lea; 4K is
        // already the interface.
        assert_eq!(interface_size((1920, 1080)), Some((3840, 2160)));
        assert_eq!(interface_size((1280, 720)), Some((3840, 2160)));
        assert_eq!(interface_size((3840, 2160)), Some((3840, 2160)));
        // Unsupported outputs have no interface plane of their own.
        for output in [(2560, 1440), (1920, 1200), (3440, 1440)] {
            assert_eq!(interface_size(output), None, "{output:?}");
        }
    }

    #[test]
    fn split_pool_is_the_82_mib_the_two_plane_path_needs() {
        assert_eq!(SPLIT_POOL_BYTES, 82 * 1024 * 1024);
    }
}
