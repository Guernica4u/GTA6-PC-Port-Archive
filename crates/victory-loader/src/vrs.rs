//! Opt-in enabler for the title's native 8-pass Tier-1 Variable Rate Shading
//! (`VICTORY_VRS=1`, off by default).
//!
//! What the title does (`game_scarlett_master.exe` 1.0.2.1, image RVAs):
//!
//! - `sub_145778730` (`+0x5778730`, 46 B), invoked at graphics init with
//!   `ecx = 2`, calls `GetCurrentSettings()` (`+0x504c1b0`) and checks
//!   `byte ptr [rax + 0x1C9] == 1` (`<vrsEnabled>`, default `0` in stock
//!   `settings.xml`).
//! - When that byte is `1`, it sets `byte_148770388 = 1` and returns.
//! - Eleven pass boundaries across eight render passes call
//!   `sub_1425D01B0(pass_id)` (`+0x25d01b0`) to select the title's static
//!   per-pass shading rate table (`0x14877034C`, initialized from `.rdata`
//!   `0x146202A5C`: `2x2` for passes `0, 1, 2, 3, 6`, `2x1` for passes `4, 5`,
//!   and frame-alternating `1x2`/`2x1` for pass `7`), and `sub_1425D0250()`
//!   (`+0x25d0250`) to restore `1x1` at the end of each pass.
//! - `vic_flush_state_full` (`+0x325c0..+0x3263e`) forwards state changes to
//!   command list slot `126` (`+0x3F0`, `ID3D12GraphicsCommandList5::RSSetShadingRate`).
//!
//! When `VICTORY_VRS=1` is set, this patch verifies all 46 bytes of
//! `sub_145778730` and changes the conditional jump at `+0x577874A`
//! (`74 09`, `jz +9`) to an unconditional short jump (`eb 09`, `jmp +9`),
//! setting `byte_148770388 = 1` without touching `settings.xml`.

pub use crate::title_quality::Patched;

/// RVA of the VRS init selector `sub_145778730` in `game_scarlett_master.exe` 1.0.2.1.
pub const VRS_INIT_RVA: usize = 0x577_8730;

/// Byte offset inside `sub_145778730` of the `jz short loc_145778755` (`74 09`).
pub const VRS_JZ_OFFSET: usize = 0x1a;

/// Full 46-byte image signature of `sub_145778730` (`game_scarlett_master.exe` 1.0.2.1).
pub const VRS_INIT_EXPECTED: [u8; 46] = [
    0x48, 0x83, 0xec, 0x28, // sub rsp, 28h
    0x83, 0xf9, 0x02, // cmp ecx, 2
    0x74, 0x05, // jz +5
    0x48, 0x83, 0xc4, 0x28, // add rsp, 28h
    0xc3, // retn
    0xe8, 0x6d, 0x3a, 0x8d, 0xff, // call GetCurrentSettings (+0x504c1b0)
    0x80, 0xb8, 0xc9, 0x01, 0x00, 0x00, 0x01, // cmp byte ptr [rax+1C9h], 1
    0x74, 0x09, // jz short +9 (loc_145778755)
    0x48, 0x83, 0xc4, 0x28, // add rsp, 28h
    0xe9, 0xab, 0xf0, 0x00, 0x00, // jmp sub_145787800
    0xc6, 0x05, 0x2c, 0x7c, 0xff, 0x02, 0x01, // mov byte_148770388, 1
    0xeb, 0xdb, // jmp short ret
];

/// Whether `VICTORY_VRS` asks to enable the title's 8-pass Tier-1 VRS
/// (`1`, `on`, or `true`; off by default).
pub fn asked() -> bool {
    parse(std::env::var("VICTORY_VRS").ok().as_deref())
}

pub fn parse(set: Option<&str>) -> bool {
    matches!(
        set.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "on" | "true")
    )
}

/// Checks `sub_145778730` at `base + VRS_INIT_RVA` and, if all 46 bytes match
/// [`VRS_INIT_EXPECTED`], patches the branch at `+VRS_JZ_OFFSET` from `jz`
/// (`0x74`) to `jmp` (`0xeb`).
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> Patched {
    use crate::constant_ring::{matches, write_code};

    // SAFETY: caller's contract.
    match unsafe { matches(base, size, VRS_INIT_RVA, &VRS_INIT_EXPECTED) } {
        Ok(true) => {}
        Ok(false) => return Patched::Differs,
        Err(why) => return Patched::Failed(why),
    }

    // SAFETY: verified inside the mapped image and single-threaded before execution.
    match unsafe { write_code(base + VRS_INIT_RVA + VRS_JZ_OFFSET, &[0xeb]) } {
        Ok(()) => Patched::Done,
        Err(why) => Patched::Failed(why),
    }
}

/// Applies the VRS enabler if `VICTORY_VRS=1` is set and logs the outcome.
///
/// # Safety
/// Same as [`apply`].
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    if !asked() {
        return;
    }
    // SAFETY: caller's contract.
    match unsafe { apply(base, size) } {
        Patched::Done => {
            tracing::info!(
                rva = format_args!("{:#x}", VRS_INIT_RVA + VRS_JZ_OFFSET),
                "enabled title 8-pass Tier-1 VRS (VICTORY_VRS=1)"
            );
        }
        Patched::Differs => {
            tracing::warn!(
                rva = format_args!("{:#x}", VRS_INIT_RVA),
                "VICTORY_VRS=1: VRS init bytes differ from build 1.0.2.1; left untouched"
            );
        }
        Patched::Failed(why) => {
            tracing::warn!(why, "VICTORY_VRS=1: failed to patch VRS init");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_is_opt_in() {
        assert!(!parse(None));
        assert!(!parse(Some("")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some("off")));
        assert!(!parse(Some("false")));
        assert!(parse(Some("1")));
        assert!(parse(Some(" on ")));
        assert!(parse(Some("TRUE")));
    }

    #[test]
    fn expected_signature_has_jz_at_offset() {
        assert_eq!(VRS_INIT_EXPECTED[VRS_JZ_OFFSET], 0x74);
        assert_eq!(VRS_INIT_EXPECTED[VRS_JZ_OFFSET + 1], 0x09);
        // Verify jump target lands directly on `mov byte_148770388, 1` (`c6 05 ... 01`).
        let target = VRS_JZ_OFFSET + 2 + VRS_INIT_EXPECTED[VRS_JZ_OFFSET + 1] as usize;
        assert_eq!(VRS_INIT_EXPECTED[target], 0xc6);
        assert_eq!(VRS_INIT_EXPECTED[target + 1], 0x05);
        assert_eq!(VRS_INIT_EXPECTED[target + 6], 0x01);
    }

    #[cfg(windows)]
    #[test]
    fn apply_patches_matching_bytes_and_leaves_mismatch_alone() {
        let mut buf = vec![0x90u8; VRS_INIT_RVA + VRS_INIT_EXPECTED.len() + 16];
        buf[VRS_INIT_RVA..VRS_INIT_RVA + VRS_INIT_EXPECTED.len()]
            .copy_from_slice(&VRS_INIT_EXPECTED);

        // SAFETY: `buf` is a valid contiguous buffer of `buf.len()` bytes.
        let r = unsafe { apply(buf.as_mut_ptr() as usize, buf.len()) };
        assert_eq!(r, Patched::Done);
        assert_eq!(buf[VRS_INIT_RVA + VRS_JZ_OFFSET], 0xeb);
        assert_eq!(buf[VRS_INIT_RVA + VRS_JZ_OFFSET + 1], 0x09);

        // Second application sees the patched byte and reports Differs safely.
        let r2 = unsafe { apply(buf.as_mut_ptr() as usize, buf.len()) };
        assert_eq!(r2, Patched::Differs);
    }
}
