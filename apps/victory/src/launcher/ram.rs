//! RAM speed / XMP-EXPO diagnostic.
//!
//! Memory kits rated above the platform's default JEDEC speed only run at their
//! rated speed when XMP or EXPO is enabled in the BIOS; out of the box, a
//! 6000 MT/s kit often runs at 4800 MT/s. The title is CPU-bound enough that
//! players measured a few frames per second from enabling it, so the launcher
//! says so when it can read the two speeds.
//!
//! Both are published in SMBIOS's Type 17 (`Memory Device`) structure: `Speed`
//! (offset 0x15) is the module's rated speed and `Configured Memory Speed`
//! (offset 0x20, SMBIOS 2.7+) is the speed the platform actually runs it at.
//! Windows hands the raw table over as `GetSystemFirmwareTable('RSMB', 0, ..)`
//! with the 8-byte `RawSMBIOSData` header in front of it. The parser here is
//! bounds-checked throughout: a firmware table is untrusted input, and a
//! malformed one must cost the diagnostic, not the launcher.

use std::ptr::null_mut;
use std::sync::OnceLock;

/// A gap of at least this many MT/s means XMP/EXPO is (almost certainly) off.
pub(super) const WARN_GAP_MT_S: u32 = 200;

/// One DIMM as SMBIOS Type 17 describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Dimm {
    /// `Speed`: the module's rated speed in MT/s.
    pub(super) rated_mts: u32,
    /// `Configured Memory Speed`: the speed the platform runs it at in MT/s.
    pub(super) configured_mts: u32,
}

impl Dimm {
    /// How much speed this DIMM leaves on the table (0 when unknown or equal).
    fn gap_mts(self) -> u32 {
        self.rated_mts.saturating_sub(self.configured_mts)
    }
}

/// What the diagnostic tells the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RamAdvice {
    /// The DIMMs found to run below their rated speed.
    pub(super) dimms: usize,
    /// The rated speed of the worst of them, in MT/s.
    pub(super) rated_mts: u32,
    /// The configured speed of the worst of them, in MT/s.
    pub(super) configured_mts: u32,
    /// One sentence for logs and dialogs.
    pub(super) text: String,
}

impl RamAdvice {
    /// The compact form for the launcher's status line.
    pub(super) fn short_text(&self) -> String {
        format!(
            "XMP/EXPO off: RAM at {} of {} MT/s \u{00b7} players measured +2\u{2013}3 fps when \
             enabled",
            self.configured_mts, self.rated_mts
        )
    }
}

/// The comparison behind the warning: `Some` when any DIMM runs at least
/// [`WARN_GAP_MT_S`] below its rated speed, naming the worst one.
///
/// A DIMM whose reported configured speed is unknown (0 or 0xffff, as some
/// firmware writes) or whose rated speed is unknown is skipped: a diagnostic
/// that cannot tell must not accuse.
pub(super) fn advise(dimms: &[Dimm]) -> Option<RamAdvice> {
    let warn: Vec<&Dimm> = dimms
        .iter()
        .filter(|d| {
            d.configured_mts != 0
                && d.rated_mts != 0
                && d.configured_mts != 0xffff
                && d.rated_mts != 0xffff
                && d.gap_mts() >= WARN_GAP_MT_S
        })
        .collect();
    let worst = warn.iter().max_by_key(|d| d.gap_mts())?;
    Some(RamAdvice {
        dimms: warn.len(),
        rated_mts: worst.rated_mts,
        configured_mts: worst.configured_mts,
        text: format!(
            "RAM runs at {} MT/s but is rated for {} MT/s: enable XMP/EXPO in the BIOS \
             (players measured +2\u{2013}3 fps)",
            worst.configured_mts, worst.rated_mts
        ),
    })
}

/// Parses one SMBIOS Type 17 formatted area into a [`Dimm`], if it carries both
/// speeds. `structure` is the formatted area (`Length` bytes, header included).
fn dimm_from(structure: &[u8]) -> Option<Dimm> {
    let word = |at: usize| {
        structure
            .get(at..at + 2)
            .map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])))
    };
    // Speed (0x15) and Configured Memory Speed (0x20; absent before SMBIOS 2.7,
    // in which case the fields are simply not there - `get` refuses).
    let rated_mts = word(0x15)?;
    let configured_mts = word(0x20)?;
    (rated_mts != 0 && rated_mts != 0xffff && configured_mts != 0 && configured_mts != 0xffff)
        .then_some(Dimm {
            rated_mts,
            configured_mts,
        })
}

/// Parses a raw SMBIOS firmware table, as `GetSystemFirmwareTable('RSMB', ..)`
/// returns it: the 8-byte `RawSMBIOSData` header, then the SMBIOS structures
/// (each a 4-byte header, its formatted area, and its NUL-terminated strings).
///
/// Malformed tables are answered with an error or a partial list, never a
/// panic; the table was written by the firmware and is read only when its
/// lengths stay inside the buffer.
pub(super) fn parse_table(raw: &[u8]) -> Result<Vec<Dimm>, String> {
    let header = raw
        .get(..8)
        .ok_or_else(|| "the SMBIOS firmware table is truncated".to_owned())?;
    let declared = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let table = raw
        .get(8..)
        .ok_or_else(|| "the SMBIOS firmware table is truncated".to_owned())?;
    if declared == 0 {
        return Ok(Vec::new());
    }
    if declared > table.len() {
        return Err(format!(
            "the SMBIOS firmware table is truncated: it says {declared} bytes and has {}",
            table.len()
        ));
    }
    let table = &table[..declared];

    let mut dimms = Vec::new();
    let mut pos = 0usize;
    while pos.saturating_add(4) <= table.len() {
        let kind = table[pos];
        if kind == 0x7f {
            break; // End-of-table.
        }
        let length = usize::from(table[pos + 1]);
        if length < 4 || pos + length > table.len() {
            break; // A structure that claims more bytes than the table has.
        }
        if kind == 17
            && let Some(dimm) = dimm_from(&table[pos..pos + length])
        {
            dimms.push(dimm);
        }
        // Skip the string set: NUL-terminated strings closed by an extra NUL.
        let mut next = pos + length;
        loop {
            let Some(rel) = table.get(next..).and_then(|rest| rest.iter().position(|&b| b == 0))
            else {
                next = table.len();
                break;
            };
            let at = next + rel;
            if table.get(at + 1) == Some(&0) {
                next = at + 2;
                break;
            }
            next = at + 1;
        }
        if next <= pos {
            break; // No forward progress: a structure with no closing NUL.
        }
        pos = next;
    }
    Ok(dimms)
}

/// Reads the raw SMBIOS table from Windows firmware.
///
/// `'RSMB'` is the raw SMBIOS table provider; the table is usually a few KiB,
/// and anything implausibly large is refused before allocating it.
pub(super) fn read() -> Result<Vec<Dimm>, String> {
    use windows_sys::Win32::System::SystemInformation::GetSystemFirmwareTable;

    /// `'RSMB'` as the Win32 firmware table provider signature.
    const RSMB: u32 = 0x5253_4d42;
    /// A real SMBIOS table is a few KiB; this is only a sanity bound.
    const MAX_TABLE_BYTES: u32 = 4 << 20;

    // SAFETY: a null buffer with size 0 asks kernel32 only for the size needed.
    let needed = unsafe { GetSystemFirmwareTable(RSMB, 0, null_mut(), 0) };
    if needed == 0 {
        return Err("Windows returned no SMBIOS firmware table".to_owned());
    }
    if needed > MAX_TABLE_BYTES {
        return Err(format!(
            "the SMBIOS firmware table is implausibly large ({needed} bytes)"
        ));
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: `buffer` has exactly the size the first call said is needed.
    let got = unsafe { GetSystemFirmwareTable(RSMB, 0, buffer.as_mut_ptr(), needed) };
    if got == 0 || got > needed {
        return Err(format!(
            "reading the SMBIOS firmware table failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    buffer.truncate(got as usize);
    parse_table(&buffer)
}

/// The probe result, done once per process (firmware does not change while the
/// launcher runs).
static DIAGNOSTIC: OnceLock<Option<RamAdvice>> = OnceLock::new();

/// The RAM-speed warning for this machine, if there is one. Never fails: a
/// machine whose firmware cannot be read simply gets no warning.
pub(super) fn diagnostic() -> Option<RamAdvice> {
    DIAGNOSTIC
        .get_or_init(|| read().ok().and_then(|dimms| advise(&dimms)))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A raw RSMB firmware table holding the given structures as
    /// `(type, formatted body)` pairs, no strings.
    fn table(structures: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (kind, fields) in structures {
            let length = 4 + fields.len();
            body.push(*kind);
            body.push(length as u8);
            body.extend_from_slice(&[0, 0]); // handle
            body.extend_from_slice(fields);
            body.extend_from_slice(&[0, 0]); // empty string set
        }
        body.push(0x7f);
        body.push(4);
        body.extend_from_slice(&[0, 0]);
        body.extend_from_slice(&[0, 0]);

        let mut raw = vec![0u8, 3, 5, 0]; // used calling method, SMBIOS 3.5, DMI revision
        raw.extend_from_slice(&(body.len() as u32).to_le_bytes());
        debug_assert_eq!(raw.len(), 8);
        raw.extend_from_slice(&body);
        raw
    }

    /// A Type 17 formatted body of `length` bytes with the two speeds set.
    fn memory_device(length: usize, speed: u16, configured: u16) -> Vec<u8> {
        let mut fields = vec![0u8; length.saturating_sub(4)];
        if fields.len() >= 0x15 + 2 {
            fields[0x15 - 4..0x17 - 4].copy_from_slice(&speed.to_le_bytes());
        }
        if fields.len() >= 0x20 + 2 {
            fields[0x20 - 4..0x22 - 4].copy_from_slice(&configured.to_le_bytes());
        }
        fields
    }

    #[test]
    fn reads_rated_and_configured_speeds_from_type_17() {
        let raw = table(&[
            (0x11, vec![0u8; 0x1b]), // a battery, ignored
            (17, memory_device(0x54, 6000, 4800)),
            (17, memory_device(0x54, 5600, 5600)),
        ]);
        let dimms = parse_table(&raw).expect("a well-formed table parses");
        assert_eq!(
            dimms,
            vec![
                Dimm {
                    rated_mts: 6000,
                    configured_mts: 4800
                },
                Dimm {
                    rated_mts: 5600,
                    configured_mts: 5600
                },
            ]
        );
        let advice = advise(&dimms).expect("XMP off is worth a warning");
        assert_eq!(advice.dimms, 1);
        assert_eq!(advice.rated_mts, 6000);
        assert_eq!(advice.configured_mts, 4800);
        assert!(advice.text.contains("XMP/EXPO") && advice.text.contains("+2\u{2013}3 fps"));
        assert!(advice.short_text().contains("4800 of 6000 MT/s"));
    }

    #[test]
    fn the_warning_needs_a_gap_of_200_mt_s() {
        let at = |rated, configured| {
            advise(&[Dimm {
                rated_mts: rated,
                configured_mts: configured,
            }])
        };
        assert!(at(6000, 5801).is_none(), "199 MT/s is not worth a warning");
        assert!(at(6000, 5800).is_some(), "200 MT/s is");
        assert!(at(6000, 5799).is_some());
        assert!(at(6000, 0).is_none(), "an unknown configured speed is skipped");
        assert!(at(0, 0).is_none());
        assert!(at(0xffff, 4800).is_none());
        assert!(at(6000, 0xffff).is_none());
        // Faster than rated (an overclock) is not a warning either.
        assert!(at(4800, 6000).is_none());
    }

    #[test]
    fn the_worst_dimm_of_several_is_reported() {
        let advice = advise(&[
            Dimm {
                rated_mts: 5200,
                configured_mts: 4800,
            },
            Dimm {
                rated_mts: 6400,
                configured_mts: 4800,
            },
            Dimm {
                rated_mts: 6400,
                configured_mts: 4800,
            },
        ])
        .unwrap();
        assert_eq!(advice.dimms, 3, "every DIMM running below its rating counts");
        assert_eq!((advice.rated_mts, advice.configured_mts), (6400, 4800));
    }

    #[test]
    fn empty_and_zero_tables_are_not_warnings() {
        assert_eq!(parse_table(&[]).unwrap_err(), "the SMBIOS firmware table is truncated");
        assert!(parse_table(&[0u8; 8]).unwrap().is_empty());
        // A zeroed table: a garbage structure of length 0 stops the walk.
        assert!(parse_table(&[0u8; 64]).is_ok());
        // A zero-length table area is fine: no DIMMs.
        let mut raw = vec![0u8; 8];
        raw[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_table(&raw).unwrap().is_empty());
    }

    #[test]
    fn malformed_tables_never_panic() {
        let raw = table(&[(17, memory_device(0x54, 6000, 4800))]);

        // Every truncation is answered, not panicked on.
        for len in 0..raw.len() {
            let _ = parse_table(&raw[..len]);
        }
        // Every prefix of the declared table length still parses as far as it can.
        for declared in 0..=raw.len() as u32 + 64 {
            let mut copy = raw.clone();
            copy[4..8].copy_from_slice(&declared.to_le_bytes());
            let _ = parse_table(&copy);
        }
        // A structure whose length points outside the table stops the walk.
        let mut short = raw.clone();
        short[8 + 1] = 0xff;
        assert!(parse_table(&short).is_ok());
        // A structure of length < 4 stops the walk.
        let mut tiny = raw.clone();
        tiny[8 + 1] = 2;
        assert!(parse_table(&tiny).is_ok());
        // Garbage bytes, all table lengths, never panic.
        for seed in 0..=255u8 {
            let mut junk: Vec<u8> = (0..512).map(|i| (i as u8).wrapping_add(seed)).collect();
            let declared = (junk.len() - 8) as u32;
            junk[4..8].copy_from_slice(&declared.to_le_bytes());
            let _ = parse_table(&junk);
        }
        // The strings area without its closing NUL consumes the rest of the table.
        let mut no_nul = raw;
        no_nul[8 + 0x54] = 1;
        no_nul.pop();
        let declared = (no_nul.len() - 8) as u32;
        no_nul[4..8].copy_from_slice(&declared.to_le_bytes());
        assert!(parse_table(&no_nul).is_ok());
    }

    #[test]
    fn a_short_memory_device_has_no_speeds() {
        // SMBIOS 2.6's Type 17 ends before Configured Memory Speed.
        let raw = table(&[(17, memory_device(0x17, 6000, 0))]);
        assert!(parse_table(&raw).unwrap().is_empty());
        // A zero rated speed is "unknown", not 0 MT/s.
        let raw = table(&[(17, memory_device(0x54, 0, 4800))]);
        assert!(parse_table(&raw).unwrap().is_empty());
    }
}
