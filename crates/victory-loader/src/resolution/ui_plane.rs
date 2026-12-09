//! Keep the title's interface on a 3840x2160 plane of its own at 1080p/720p
//! and 1440p, as SlaktarnVI does with `VICTORY_UI_PLANE=3840x2160`. The scene
//! stays at the output size, the interface is drawn at 4K, and the host's
//! two-plane compositor (`victory_gpu::compose`) downsamples the interface
//! plane onto the scene. Nothing scales fwui or Scaleform, so the phone,
//! subtitles and HUD keep their 4K proportions by construction.
//!
//! Ported from closed PR #79 (benlann, `resolution: enable 4K split UI plane
//! at 1080p`). Its 35-byte prefix fits exactly before the title's code at
//! `+0x224354e`, so the `OUTPUT` site keeps its 61 bytes and the original tail
//! (set screen size, call the height-change path) runs unchanged. 1440p is
//! the native 4K plane at 1.5x, which no single `lea` derives from the packed
//! output size: there the whole 61-byte site is written, 54 bytes of it ours
//! and the title's own height-change call left at the end (see
//! [`output_code`]).
//!
//! [`super::ui_root_scale_for`] (PR #49) already gives the interface its 4K
//! root size below 2160 lines; this module adds the two settings fields that
//! make the title present it as a second plane instead of blending it into
//! the scene.

use super::{OUTPUT, SET_SCREEN_SIZE};
use std::ffi::OsStr;

/// The Series X back-buffer pool the split-display path needs at 1080p/720p
/// (82 MiB, the console's own); the single-plane path leaves the title's
/// 64 MiB in place.
pub(super) const SPLIT_POOL_BYTES: u32 = 82 << 20;

/// The pool at 1440p: two scene buffers of 2560x1440 and two 3840x2160
/// interface planes, 16 MiB to spare, up in 16 MiB steps — 112 MiB, which
/// the old `VICTORY_UI_PLANE` path computed for 1440p as well.
const SPLIT_POOL_1440P_BYTES: u32 = 112 << 20;

/// How far the interface plane is from the output, as a fraction
/// (`numerator, denominator`): `(2, 1)` at 1920x1080, `(3, 1)` at 1280x720,
/// and `(3, 2)` at 2560x1440 — the native 4K plane at 1.5x. `3840x2160`
/// itself is already 1:1 and is left alone (see [`plane_scale`]); non-16:9
/// and other sizes do not land on 3840x2160 at all and are left on the
/// existing path. The 1080p/720p prefixes derive the plane with one `lea`;
/// [`output_code`] writes 1440p's three-halves with a `lea` and a shift.
pub(super) fn scale_for(output: (u32, u32)) -> Option<(u32, u32)> {
    match output {
        (1920, 1080) => Some((2, 1)),
        (1280, 720) => Some((3, 1)),
        (2560, 1440) => Some((3, 2)),
        _ => None,
    }
}

/// The interface-plane scale for `output`, `1:1` at 4K itself. A scale of
/// one means "no split needed": the title already presents one 4K plane.
pub(super) fn plane_scale(output: (u32, u32)) -> Option<(u32, u32)> {
    match output {
        (3840, 2160) => Some((1, 1)),
        _ => scale_for(output),
    }
}

/// The interface plane's size for `output`: the scene times [`plane_scale`],
/// so `3840x2160` at 1080p, 720p, 1440p and 4K. This is the `uiResolution`
/// value [`output_code`] writes into the settings (+0x1ec), and the size the
/// map family must lay the pause map out at when the plane carries the
/// interface (see [`super::map_layout`]). `None` for outputs the split path
/// does not carry (non-16:9, others).
pub(super) fn interface_size(output: (u32, u32)) -> Option<(u32, u32)> {
    let (numerator, denominator) = plane_scale(output)?;
    Some((
        output.0.checked_mul(numerator)? / denominator,
        output.1.checked_mul(numerator)? / denominator,
    ))
}

/// The back-buffer pool the split path sizes for `output`: the Series S's
/// own 82 MiB at 1080p/720p, and 112 MiB at 1440p ([`SPLIT_POOL_1440P_BYTES`]).
pub(super) fn split_pool_bytes(output: (u32, u32)) -> u32 {
    match output {
        (2560, 1440) => SPLIT_POOL_1440P_BYTES,
        _ => SPLIT_POOL_BYTES,
    }
}

/// `VICTORY_SPLIT_UI_4K` enables the separate interface plane at
/// 1080p/720p/1440p. The default is off: the root-size path (PR #49) is the
/// default fix, this is an alternative presentation path that a run must A/B
/// first. `0`, `off` and `false` keep it off; `1`, `on`, `true` and `yes`
/// turn it on.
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
/// `Some((2, 1))` at 1080p, `Some((3, 1))` at 720p, `Some((3, 2))` at 1440p,
/// and `None` otherwise (switch off, 4K already 1:1, non-16:9, other sizes).
pub(super) fn requested(output: (u32, u32), var: Option<&OsStr>) -> Option<(u32, u32)> {
    if !enabled(var) {
        return None;
    }
    plane_scale(output).filter(|&(numerator, denominator)| numerator > denominator)
}

/// Patch bytes for `OUTPUT` setting `resolutionFullscreen = w x h`,
/// `uiResolution = 3840 x 2160`, and `uiOverlay = true`. `None` for outputs
/// [`scale_for`] does not support.
pub(super) fn output_code(width: u32, height: u32) -> Option<Vec<u8>> {
    match scale_for((width, height))? {
        // Both derive packed 3840x2160 from packed w x h with one 4-byte
        // `lea rdx, ...`, which is what fits the prefix before +0x224354e.
        (2, 1) => Some(scaled_output_code(width, height, [0x48, 0x8d, 0x14, 0x00])),
        (3, 1) => Some(scaled_output_code(width, height, [0x48, 0x8d, 0x14, 0x40])),
        (3, 2) => Some(native_4k_output_code(width, height)),
        _ => None,
    }
}

/// What goes at [`OUTPUT`] at 1080p/720p: a 35-byte prefix (the settings'
/// size and interface plane, and `edi`, the height, for the title's tail) in
/// front of the title's own long path, which sets the screen size and runs
/// the height-change path unchanged.
fn scaled_output_code(width: u32, height: u32, scale_op: [u8; 4]) -> Vec<u8> {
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
    code
}

/// What goes at [`OUTPUT`] at 1440p: 54 bytes of ours, then the title's own
/// `mov cl, 1; call +0xd8c3a0` (+0x36..+0x3d), which sets the screen size
/// first and then runs its height-change path. The 1.5x plane needs
/// `lea rdx, [rax + 2*rax]; shr rdx, 1` (three halves of the packed output:
/// 2560x1440 gives 3840x2160), which with the size, overlay and call leaves
/// no room for the title's optional skip of the height-change call: it runs
/// once at start-up whether or not the screen height changed (as the
/// title's only-else path does when the width differs; harmless after the
/// screen size is set).
fn native_4k_output_code(width: u32, height: u32) -> Vec<u8> {
    let at = OUTPUT.at;
    let packed = u64::from(width) | u64::from(height) << 32;
    let mut c = Vec::with_capacity(OUTPUT.bytes.len());
    c.extend([0x48, 0xb8]); // mov rax, packed (width | (height << 32))
    c.extend(packed.to_le_bytes());
    c.extend([0x48, 0x8d, 0x8e]); // lea rcx, [rsi + uiOverlay (+0x1e8)]
    c.extend(0x1e8u32.to_le_bytes());
    c.extend([0x48, 0x89, 0x41, 0x1c]); // resolutionFullscreen (+0x204) = rax
    c.extend([0x48, 0x8d, 0x14, 0x40]); // lea rdx, [rax + 2*rax] (three times)
    c.extend([0x48, 0xd1, 0xea]); // shr rdx, 1 (three halves: 3840x2160)
    c.extend([0x48, 0x89, 0x51, 0x04]); // uiResolution (+0x1ec) = rdx
    c.extend([0xc6, 0x01, 0x01]); // uiOverlay (+0x1e8) = true
    c.extend([0x8b, 0x79, 0x20]); // mov edi, [rcx + 0x20] (output height)
    c.push(0x91); // xchg eax, ecx (width for the setter)
    c.extend([0x89, 0xfa]); // mov edx, edi (height for the setter)
    c.push(0xe8); // call the screen size setter
    c.extend(rel(SET_SCREEN_SIZE, at + c.len() + 4));
    // The title's own height-change path (`mov cl, 1; call +0xd8c3a0`) runs
    // after this; the two nops keep the program to its 54 bytes.
    c.resize(54, 0x90);
    debug_assert_eq!(c.len(), 54);
    c
}

/// `rel32` from the end of an instruction at image offset `next` to `to`.
fn rel(to: usize, next: usize) -> [u8; 4] {
    ((to as i64 - next as i64) as i32).to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_scale_is_native_4k_at_every_supported_output() {
        // 4K is already one plane: the default must leave it untouched.
        assert_eq!(plane_scale((3840, 2160)), Some((1, 1)));
        assert_eq!(scale_for((3840, 2160)), None);
        assert_eq!(plane_scale((1920, 1080)), Some((2, 1))); // 1920 * 2 = 3840
        assert_eq!(plane_scale((1280, 720)), Some((3, 1))); // 1280 * 3 = 3840
        assert_eq!(plane_scale((2560, 1440)), Some((3, 2))); // 1.5x: 3840x2160
    }

    #[test]
    fn unsupported_outputs_stay_on_the_existing_path() {
        // Non-16:9 outputs do not land on 3840x2160 at all (1440p does, see
        // above).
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
        // On: 1080p is 2x, 720p is 3x, 1440p is the native 4K plane at 1.5x.
        assert_eq!(requested((1920, 1080), on), Some((2, 1)));
        assert_eq!(requested((1280, 720), on), Some((3, 1)));
        assert_eq!(requested((2560, 1440), on), Some((3, 2)));
        // 4K is already one 4K plane: never split it, switch or not.
        assert_eq!(requested((3840, 2160), None), None);
        assert_eq!(requested((3840, 2160), on), None);
        // Non-16:9 outputs are not supported.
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
        assert!(output_code(3840, 2160).is_none());
    }

    #[test]
    fn generates_the_three_halves_patch_for_1440p() {
        let code = output_code(2560, 1440).expect("1440p is the native 4K plane");
        // 54 bytes of ours; the title's `mov cl,1; call +0xd8c3a0` at
        // +0x36..+0x3d, which ends the site at +0x2243568, is left.
        assert_eq!(code.len(), 54);
        assert_eq!(OUTPUT.bytes[54], 0xb1); // mov cl, 1
        assert_eq!(OUTPUT.bytes[55], 0x01);
        assert_eq!(OUTPUT.bytes[56], 0xe8); // call +0xd8c3a0
        let packed = u64::from_le_bytes(code[2..10].try_into().unwrap());
        assert_eq!((packed as u32, (packed >> 32) as u32), (2560, 1440));
        assert_eq!(code[17..21], [0x48, 0x89, 0x41, 0x1c]);
        assert_eq!(code[21..25], [0x48, 0x8d, 0x14, 0x40]); // lea rdx, [rax + 2*rax]
        assert_eq!(code[25..28], [0x48, 0xd1, 0xea]); // shr rdx, 1
        assert_eq!(code[28..32], [0x48, 0x89, 0x51, 0x04]);
        assert_eq!(code[32..35], [0xc6, 0x01, 0x01]);
        assert_eq!(code[35..38], [0x8b, 0x79, 0x20]);
        assert_eq!(code[38], 0x91); // xchg eax, ecx
        assert_eq!(code[39..41], [0x89, 0xfa]); // mov edx, edi
        assert_eq!(code[41], 0xe8); // call the setter
        // The setter is the image offset, from the end of the call.
        let setter = OUTPUT.at + 46 + u32::from_le_bytes(code[42..46].try_into().unwrap()) as usize;
        assert_eq!(setter, SET_SCREEN_SIZE);
        // The three halves are the native 4K plane.
        let ui = (packed * 3) >> 1;
        assert_eq!((ui as u32, (ui >> 32) as u32), (3840, 2160));
        // The rest of the program is nops up to the title's own bytes.
        assert!(
            code[46..].iter().all(|&b| b == 0x90),
            "{:02x?}",
            &code[46..]
        );
    }

    #[test]
    fn the_title_height_change_call_is_its_own() {
        // The bytes the 1440p program leaves at +0x36..+0x3d are the title's
        // `mov cl,1; call +0xd8c3a0`, which runs after ours.
        assert_eq!(OUTPUT.bytes[54..56], [0xb1, 0x01]);
        let rel = i32::from_le_bytes(OUTPUT.bytes[57..61].try_into().unwrap()) as i64;
        let target = OUTPUT.at as i64 + 61 + rel;
        assert_eq!(target as usize, crate::resolution::HEIGHT_CHANGED);
    }

    #[test]
    fn the_interface_plane_is_4k_at_1080p_720p_and_1440p() {
        // Each split output derives 3840x2160; 4K is already the interface.
        assert_eq!(interface_size((1920, 1080)), Some((3840, 2160)));
        assert_eq!(interface_size((1280, 720)), Some((3840, 2160)));
        assert_eq!(interface_size((2560, 1440)), Some((3840, 2160)));
        assert_eq!(interface_size((3840, 2160)), Some((3840, 2160)));
        // Unsupported outputs have no interface plane of their own.
        for output in [(1920, 1200), (3440, 1440)] {
            assert_eq!(interface_size(output), None, "{output:?}");
        }
    }

    #[test]
    fn the_split_pool_is_the_82_mib_at_1080p_and_720p_and_112_mib_at_1440p() {
        assert_eq!(SPLIT_POOL_BYTES, 82 * 1024 * 1024);
        assert_eq!(split_pool_bytes((1920, 1080)), 82 << 20);
        assert_eq!(split_pool_bytes((1280, 720)), 82 << 20);
        // Two 2560x1440 scene buffers and two 3840x2160 interface planes,
        // 16 MiB to spare, in 16 MiB steps.
        let scene = 2 * 2560u64 * 1440 * 4;
        let plane = 2 * 3840u64 * 2160 * 4;
        let need = scene + plane + (16 << 20);
        assert_eq!(
            split_pool_bytes((2560, 1440)) as u64,
            need.div_ceil(16 << 20) * (16 << 20)
        );
        assert_eq!(split_pool_bytes((2560, 1440)), 112 << 20);
    }
}
