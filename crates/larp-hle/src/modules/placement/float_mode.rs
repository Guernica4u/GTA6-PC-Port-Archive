/// MXCSR's flush-to-zero (results) and denormals-are-zero (inputs) bits.
pub(super) const FTZ_DAZ: u32 = 0x8000 | 0x0040;

/// Whether title threads get [`FTZ_DAZ`]: on unless `LARP_DENORMALS=keep`.
pub(super) fn flush_denormals() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let keep = std::env::var("LARP_DENORMALS").is_ok_and(|v| v.trim().eq_ignore_ascii_case("keep"));
        tracing::info!(
            flush = !keep,
            "title threads: denormal floats flushed to zero as on the console (LARP_DENORMALS=keep turns it off)"
        );
        !keep
    })
}

/// Sets flush-to-zero and denormals-are-zero on the calling thread, as the
/// console runs title code. A Windows thread starts with both off, and the
/// title's audio (reverb tails, filters and voices fading out) then decays
/// into denormal floats, which the processor handles 10 to 100 times
/// slower: the more tails a session has left decaying, the more CPU the
/// mixer needs, until it misses its 5 ms blocks and the sound crackles
/// (after 20 to 30 minutes of play, the CPU time rising all the while).
pub fn console_float_mode() {
    if !flush_denormals() {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    {
        let mut csr = 0u32;
        // SAFETY: reads and writes this thread's SSE control word; only the
        // two denormal bits change.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut csr, options(nostack));
            csr |= FTZ_DAZ;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const csr, options(nostack));
        }
    }
}
