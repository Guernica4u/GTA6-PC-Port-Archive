//! Opt-in DirectStorage fast decode + detile + OS-slab controls and
//! native SIMD `libdeflate` RFC 1950 zlib inflater (`VICTORY_DSTORAGE_FAST`, default OFF).
//!
//! `VICTORY_DSTORAGE_FAST` accepts:
//! - unset / `0` / `false` / `off` / `no`: all 4 sub-features OFF (baseline behavior).
//! - `1` / `true` / `yes` / `on` / `all`: enables all 4 sub-features (`zlib,bcpack,detile,scratch`).
//! - Comma-separated subset of `zlib`, `bcpack`, `detile`, `scratch` (e.g. `zlib,bcpack,detile`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::fmt;
use std::mem::MaybeUninit;
use std::sync::OnceLock;

/// Individual sub-feature switches parsed from `VICTORY_DSTORAGE_FAST`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub zlib: bool,
    pub bcpack: bool,
    pub detile: bool,
    pub scratch: bool,
}

impl Flags {
    /// All four sub-features enabled.
    pub const fn all() -> Self {
        Self {
            zlib: true,
            bcpack: true,
            detile: true,
            scratch: true,
        }
    }

    /// Whether any sub-feature is enabled.
    #[inline]
    pub const fn any(self) -> bool {
        self.zlib || self.bcpack || self.detile || self.scratch
    }
}

impl fmt::Display for Flags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.any() {
            return f.write_str("off");
        }
        let mut first = true;
        for (on, name) in [
            (self.zlib, "zlib"),
            (self.bcpack, "bcpack"),
            (self.detile, "detile"),
            (self.scratch, "scratch"),
        ] {
            if on {
                if !first {
                    f.write_str(",")?;
                }
                f.write_str(name)?;
                first = false;
            }
        }
        Ok(())
    }
}

/// Parses `VICTORY_DSTORAGE_FAST` into split sub-flags.
/// Strictly default-OFF (`Flags::default()`) when unset, empty, or unrecognized.
pub fn parse_env_flags(val: Option<&str>) -> Flags {
    let Some(raw) = val else {
        return Flags::default();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Flags::default();
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "0" | "false" | "no" | "off" => return Flags::default(),
        "1" | "true" | "yes" | "on" | "all" => return Flags::all(),
        _ => {}
    }
    let mut flags = Flags::default();
    for tok in lower.split(',') {
        match tok.trim() {
            "zlib" => flags.zlib = true,
            "bcpack" => flags.bcpack = true,
            "detile" => flags.detile = true,
            "scratch" => flags.scratch = true,
            "all" | "1" => flags = Flags::all(),
            _ => {}
        }
    }
    flags
}

/// Parses a boolean value for `VICTORY_DSTORAGE_FAST` (true if any sub-flag is enabled).
pub fn parse_env_value(val: Option<&str>) -> bool {
    parse_env_flags(val).any()
}

/// Parsed `VICTORY_DSTORAGE_FAST` sub-flags for this process (cached once).
#[inline]
pub fn flags() -> Flags {
    static FLAGS: OnceLock<Flags> = OnceLock::new();
    *FLAGS.get_or_init(|| {
        parse_env_flags(std::env::var("VICTORY_DSTORAGE_FAST").ok().as_deref())
    })
}

/// Whether any `VICTORY_DSTORAGE_FAST` sub-flag is enabled.
#[inline]
pub fn enabled() -> bool {
    flags().any()
}

/// Whether the `zlib` (`libdeflate`) fast-path is enabled.
#[inline]
pub fn zlib_enabled() -> bool {
    flags().zlib
}

/// Whether the `bcpack` fast-path is enabled.
#[inline]
pub fn bcpack_enabled() -> bool {
    flags().bcpack
}

/// Whether the `detile` (layout + walk-plan + SIMD detiler) fast-path is enabled.
#[inline]
pub fn detile_enabled() -> bool {
    flags().detile
}

/// Whether the OS-backed `scratch` fixed slab pool is enabled.
#[inline]
pub fn scratch_enabled() -> bool {
    flags().scratch
}

/// Reusable `libdeflate` decompressor handle (one per worker thread).
pub struct ZlibDecompressor {
    raw: *mut libdeflate_sys::libdeflate_decompressor,
}

impl ZlibDecompressor {
    /// Allocates a new `libdeflate` decompressor.
    pub fn new() -> Option<Self> {
        // SAFETY: `libdeflate_alloc_decompressor` returns null on OOM or a valid handle.
        let raw = unsafe { libdeflate_sys::libdeflate_alloc_decompressor() };
        if raw.is_null() {
            None
        } else {
            Some(Self { raw })
        }
    }

    /// Inflates a single RFC 1950 zlib stream from `src` into raw output pointer
    /// `out_ptr..out_ptr + dst_len`, returning the exact number of bytes written.
    #[inline]
    unsafe fn inflate_raw(
        &mut self,
        src: &[u8],
        out_ptr: *mut u8,
        dst_len: usize,
    ) -> Result<usize, ()> {
        // RFC 1950 minimum overhead is 2-byte header + 4-byte Adler-32 trailer.
        if src.len() < 6 {
            return Err(());
        }
        let mut dummy = [0u8; 1];
        let (ptr, cap) = if dst_len == 0 {
            (dummy.as_mut_ptr(), 1usize)
        } else {
            (out_ptr, dst_len)
        };
        let mut actual_in: usize = 0;
        let mut actual_out: usize = 0;
        // SAFETY: `self.raw` is a valid non-null handle owned exclusively by `&mut self`;
        // `src` and `ptr..ptr + cap` are valid non-overlapping byte regions.
        let res = unsafe {
            libdeflate_sys::libdeflate_zlib_decompress_ex(
                self.raw,
                src.as_ptr().cast::<c_void>(),
                src.len(),
                ptr.cast::<c_void>(),
                cap,
                &mut actual_in,
                &mut actual_out,
            )
        };
        if res == libdeflate_sys::libdeflate_result_LIBDEFLATE_SUCCESS && actual_out <= dst_len {
            Ok(actual_out)
        } else {
            Err(())
        }
    }

    /// Inflates a single RFC 1950 zlib stream from `src` into `dst`, validating
    /// the header and Adler-32 trailer and returning the exact number of bytes
    /// written.
    #[inline]
    pub fn inflate(&mut self, src: &[u8], dst: &mut [u8]) -> Result<usize, ()> {
        // SAFETY: `dst` is a valid writable slice of length `dst.len()`.
        unsafe { self.inflate_raw(src, dst.as_mut_ptr(), dst.len()) }
    }

    /// Inflates a single RFC 1950 zlib stream from `src` into uninitialized `dst`
    /// (`MaybeUninit<u8>`), avoiding zero-fill overhead. On `Ok(n)`, `dst[..n]`
    /// is guaranteed initialized.
    #[inline]
    pub fn inflate_uninit(
        &mut self,
        src: &[u8],
        dst: &mut [MaybeUninit<u8>],
    ) -> Result<usize, ()> {
        // SAFETY: `dst` is a valid writable uninit slice of length `dst.len()`.
        unsafe { self.inflate_raw(src, dst.as_mut_ptr().cast::<u8>(), dst.len()) }
    }
}

impl Drop for ZlibDecompressor {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` came from `libdeflate_alloc_decompressor` and is freed once.
            unsafe {
                libdeflate_sys::libdeflate_free_decompressor(self.raw);
            }
        }
    }
}

/// Inflates a single RFC 1950 zlib stream using this thread's reusable
/// `libdeflate` decompressor.
pub fn inflate_zlib_fast(src: &[u8], dst: &mut [u8]) -> Result<usize, ()> {
    thread_local! {
        static DECOMP: RefCell<Option<ZlibDecompressor>> = const { RefCell::new(None) };
    }
    DECOMP.with(|cell| {
        let mut slot = cell.borrow_mut();
        let decomp = match slot.as_mut() {
            Some(d) => d,
            None => slot.insert(ZlibDecompressor::new().ok_or(())?),
        };
        decomp.inflate(src, dst)
    })
}

/// Inflates a single RFC 1950 zlib stream into uninitialized `MaybeUninit<u8>`
/// storage without zero-fill overhead. On `Ok(n)`, `dst[..n]` is initialized.
pub fn inflate_zlib_fast_uninit(
    src: &[u8],
    dst: &mut [MaybeUninit<u8>],
) -> Result<usize, ()> {
    thread_local! {
        static DECOMP: RefCell<Option<ZlibDecompressor>> = const { RefCell::new(None) };
    }
    DECOMP.with(|cell| {
        let mut slot = cell.borrow_mut();
        let decomp = match slot.as_mut() {
            Some(d) => d,
            None => slot.insert(ZlibDecompressor::new().ok_or(())?),
        };
        decomp.inflate_uninit(src, dst)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compress_zlib(plain: &[u8], level: i32) -> Vec<u8> {
        let mut buf = vec![0u8; zlib_rs::compress_bound(plain.len())];
        let (packed, rc) =
            zlib_rs::compress_slice(&mut buf, plain, zlib_rs::DeflateConfig::new(level));
        assert_eq!(rc, zlib_rs::ReturnCode::Ok);
        packed.to_vec()
    }

    #[test]
    fn default_off_env_parsing() {
        assert_eq!(parse_env_flags(None), Flags::default());
        assert_eq!(parse_env_flags(Some("")), Flags::default());
        assert_eq!(parse_env_flags(Some("0")), Flags::default());
        assert_eq!(parse_env_flags(Some("false")), Flags::default());
        assert_eq!(parse_env_flags(Some("off")), Flags::default());
        assert_eq!(parse_env_flags(Some("bogus")), Flags::default());
        assert!(!parse_env_value(None));
        assert!(!parse_env_value(Some("0")));

        assert_eq!(parse_env_flags(Some("1")), Flags::all());
        assert_eq!(parse_env_flags(Some("all")), Flags::all());
        assert_eq!(parse_env_flags(Some(" TRUE ")), Flags::all());
        assert_eq!(parse_env_flags(Some("yes")), Flags::all());
        assert_eq!(parse_env_flags(Some("on")), Flags::all());

        let subset = parse_env_flags(Some("zlib, bcpack, detile"));
        assert!(subset.zlib && subset.bcpack && subset.detile && !subset.scratch);
        assert_eq!(subset.to_string(), "zlib,bcpack,detile");

        let scratch_only = parse_env_flags(Some("SCRATCH"));
        assert!(!scratch_only.zlib && !scratch_only.bcpack && !scratch_only.detile && scratch_only.scratch);
        assert_eq!(scratch_only.to_string(), "scratch");
    }

    #[test]
    fn libdeflate_matches_zlib_rs_bit_exact_and_edge_cases() {
        for &(len, level) in &[
            (0usize, 6),
            (1, 1),
            (17, 6),
            (4096, 1),
            (65536, 6),
            (262144, 9),
        ] {
            let plain: Vec<u8> = (0..len)
                .map(|i| ((i.wrapping_mul(31) ^ (i >> 5)) & 0xff) as u8)
                .collect();
            let packed = compress_zlib(&plain, level);

            let mut out = vec![0xAAu8; len];
            let n = inflate_zlib_fast(&packed, &mut out).expect("exact inflate");
            assert_eq!(n, len);
            assert_eq!(out, plain);

            // Also verify zero-fill-free `inflate_zlib_fast_uninit`
            let mut uninit_out: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); len + 16];
            let n_uninit =
                inflate_zlib_fast_uninit(&packed, &mut uninit_out).expect("uninit inflate");
            assert_eq!(n_uninit, len);
            let got: Vec<u8> = uninit_out[..n_uninit]
                .iter()
                .map(|b| unsafe { b.assume_init() })
                .collect();
            assert_eq!(got, plain);

            // Short stream inside larger destination + trailing junk in source.
            let mut packed_with_junk = packed.clone();
            packed_with_junk.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
            let mut big_out = vec![0x55u8; len + 128];
            let n2 = inflate_zlib_fast(&packed_with_junk, &mut big_out)
                .expect("short stream + trailing junk");
            assert_eq!(n2, len);
            assert_eq!(&big_out[..len], &plain[..]);

            // Corrupt Adler-32 must fail.
            let mut bad = packed.clone();
            if let Some(last) = bad.last_mut() {
                *last ^= 0x01;
            }
            let mut err_out = vec![0u8; len.max(1)];
            assert!(inflate_zlib_fast(&bad, &mut err_out).is_err());

            // Truncated stream must fail.
            if packed.len() > 2 {
                assert!(inflate_zlib_fast(&packed[..packed.len() - 2], &mut err_out).is_err());
            }
        }
    }
}
