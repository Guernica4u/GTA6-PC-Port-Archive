//! Sony pad output (`VICTORY_DUALSENSE=1` or `VICTORY_DUALSHOCK=1`): the PS5
//! build's light bar colours and, on a DualSense, adaptive trigger effects,
//! written straight to the controller.
//!
//! Wine opens Linux paths through its `Z:` drive, so the controller's
//! `/dev/hidrawN` node is opened as a file and output reports are written to it
//! (USB report 0x02 for a DualSense, 0x05 for a DualShock 4, or Bluetooth
//! reports 0x31/0x11 with their CRC). Only the light bar and trigger fields are
//! flagged as valid in our reports, so rumble keeps coming through the usual
//! XInput path. On a DualSense over USB, opening the pad also sends the audio
//! report that routes its right audio channel to the internal speaker and
//! unmutes it (unless `VICTORY_SPEAKER=0`); without that report the speaker
//! sink stays muted. A DualShock 4 has no adaptive triggers or actuator
//! haptics; only its light bar is used.
//!
//! The trigger effect encodings are the controller's own (as documented by
//! Nielk1's TriggerEffectGenerator); the effects themselves are the ones the
//! PS5 build passes to `scePadSetTriggerEffect`.

use std::sync::{Condvar, Mutex};

/// A trigger effect, as the title describes it (the PS5 build's modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Off,
    /// Resistance from `position` (0-9) on, `strength` 1-8.
    Feedback {
        position: u8,
        strength: u8,
    },
    /// Resistance between `start` (2-7) and `end` (start+1..=8) that gives way.
    Weapon {
        start: u8,
        end: u8,
        strength: u8,
    },
    /// Vibration from `position` (0-9) on.
    Vibration {
        position: u8,
        amplitude: u8,
        frequency: u8,
    },
    /// Resistance per zone, 0-8 each.
    MultiFeedback([u8; 10]),
    /// Vibration per zone, amplitude 0-8 each, at `frequency` Hz.
    MultiVibration {
        frequency: u8,
        amplitudes: [u8; 10],
    },
    /// Resistance rising (or falling) from `start` to `end`.
    Slope {
        start: u8,
        end: u8,
        start_strength: u8,
        end_strength: u8,
    },
}

/// The controller's 11 bytes for `effect`.
pub fn encode(effect: Trigger) -> [u8; 11] {
    let mut out = [0u8; 11];
    let zones = |out: &mut [u8; 11], mode: u8, strengths: &[u8; 10]| {
        let (mut active, mut force) = (0u16, 0u32);
        for (i, &s) in strengths.iter().enumerate() {
            if s > 0 {
                active |= 1 << i;
                force |= u32::from((s.min(8) - 1) & 7) << (3 * i);
            }
        }
        if active == 0 {
            out[0] = 0x05;
            return;
        }
        out[0] = mode;
        out[1..3].copy_from_slice(&active.to_le_bytes());
        out[3..7].copy_from_slice(&force.to_le_bytes());
    };
    match effect {
        Trigger::Off => out[0] = 0x05,
        Trigger::Feedback { position, strength } => {
            let mut s = [0u8; 10];
            for z in s.iter_mut().skip(usize::from(position.min(9))) {
                *z = strength;
            }
            zones(&mut out, 0x21, &s);
        }
        Trigger::Weapon {
            start,
            end,
            strength,
        } => {
            let (start, end) = (start.clamp(2, 7), end.clamp(start.clamp(2, 7) + 1, 8));
            if strength == 0 {
                out[0] = 0x05;
            } else {
                let mask: u16 = (1 << start) | (1 << end);
                out[0] = 0x25;
                out[1..3].copy_from_slice(&mask.to_le_bytes());
                out[3] = (strength.min(8) - 1) & 7;
            }
        }
        Trigger::Vibration {
            position,
            amplitude,
            frequency,
        } => {
            let mut s = [0u8; 10];
            for z in s.iter_mut().skip(usize::from(position.min(9))) {
                *z = amplitude;
            }
            if frequency == 0 {
                out[0] = 0x05;
            } else {
                zones(&mut out, 0x26, &s);
                if out[0] == 0x26 {
                    out[9] = frequency;
                }
            }
        }
        Trigger::MultiFeedback(s) => zones(&mut out, 0x21, &s),
        Trigger::MultiVibration {
            frequency,
            amplitudes,
        } => {
            if frequency == 0 {
                out[0] = 0x05;
            } else {
                zones(&mut out, 0x26, &amplitudes);
                if out[0] == 0x26 {
                    out[9] = frequency;
                }
            }
        }
        Trigger::Slope {
            start,
            end,
            start_strength,
            end_strength,
        } => {
            let (start, end) = (start.min(8), end.clamp(start.min(8) + 1, 9));
            let slope =
                (f32::from(end_strength) - f32::from(start_strength)) / f32::from(end - start);
            let mut s = [0u8; 10];
            for (i, z) in s.iter_mut().enumerate() {
                let i = i as u8;
                if i >= start {
                    *z = if i <= end {
                        (f32::from(start_strength) + slope * f32::from(i - start)).round() as u8
                    } else {
                        end_strength
                    };
                }
            }
            zones(&mut out, 0x21, &s);
        }
    }
    out
}

/// What the controller should show; `None` where the title has not said.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    /// Left (L2) and right (R2).
    pub triggers: [Option<Trigger>; 2],
    pub light_bar: Option<[u8; 3]>,
}

/// The light bar's colour after a reset: the system's player one blue.
pub const LIGHT_BAR_DEFAULT: [u8; 3] = [0, 0, 64];

/// The common part of an output report (after the report id, and for
/// Bluetooth after its two tag bytes): 47 bytes.
fn common(out: &Output) -> [u8; 47] {
    let mut c = [0u8; 47];
    if let Some(r) = out.triggers[1] {
        c[0] |= 0x04;
        c[10..21].copy_from_slice(&encode(r));
    }
    if let Some(l) = out.triggers[0] {
        c[0] |= 0x08;
        c[21..32].copy_from_slice(&encode(l));
    }
    if let Some([r, g, b]) = out.light_bar {
        c[1] |= 0x04;
        c[44] = r;
        c[45] = g;
        c[46] = b;
    }
    c
}

/// USB output report 0x02 (63 bytes).
pub fn usb_report(out: &Output) -> [u8; 63] {
    let mut r = [0u8; 63];
    r[0] = 0x02;
    r[1..48].copy_from_slice(&common(out));
    r
}

/// DualSense output report flags and values for the internal speaker, from
/// the controller's report layout (the same fields Linux's hid-playstation
/// driver sets when no headphones are plugged in).
const VALID_FLAG0_SPEAKER_VOLUME: u8 = 0x20;
const VALID_FLAG0_AUDIO_CONTROL: u8 = 0x80;
const VALID_FLAG1_AUDIO_CONTROL2: u8 = 0x80;
/// Output path 3: mute the headphone sinks and route the right source
/// channel to the internal speaker.
const AUDIO_CONTROL_SPEAKER: u8 = 0x30;
/// Speaker volume 100% (the accepted maximum).
const SPEAKER_VOLUME: u8 = 0x64;
/// Speaker preamp gain +6 dB.
const AUDIO_CONTROL2_SPEAKER_GAIN: u8 = 0x02;

/// Sets the audio fields that route audio to and unmute the controller's
/// internal speaker. The flags are ORed so the caller's light bar and trigger
/// fields stay valid.
fn apply_speaker(r: &mut [u8; 63]) {
    // Common report: valid_flag0, valid_flag1, ..., speaker_volume at +5,
    // audio_control at +7, ..., audio_control2 at +37.
    r[1] |= VALID_FLAG0_SPEAKER_VOLUME | VALID_FLAG0_AUDIO_CONTROL;
    r[2] |= VALID_FLAG1_AUDIO_CONTROL2;
    r[6] = SPEAKER_VOLUME;
    r[8] = AUDIO_CONTROL_SPEAKER;
    r[38] = AUDIO_CONTROL2_SPEAKER_GAIN;
}

/// USB output report 0x02 that routes audio to and unmutes the controller's
/// internal speaker. Only the audio fields are flagged as valid, so light
/// bar, trigger effects and rumble keep their state.
pub fn usb_speaker_report() -> [u8; 63] {
    let mut r = [0u8; 63];
    r[0] = 0x02;
    apply_speaker(&mut r);
    r
}

/// USB output report 0x02 carrying `out` and, when `speaker`, the audio
/// routing as well. Every report repeats the routing so a later light bar or
/// trigger report can never leave the speaker muted.
pub fn usb_report_with_speaker(out: &Output, speaker: bool) -> [u8; 63] {
    let mut r = usb_report(out);
    if speaker {
        apply_speaker(&mut r);
    }
    r
}

/// Bluetooth output report 0x31 (78 bytes) with sequence number `seq` (0-15).
pub fn bluetooth_report(out: &Output, seq: u8) -> [u8; 78] {
    let mut r = [0u8; 78];
    r[0] = 0x31;
    r[1] = (seq & 0x0f) << 4;
    r[2] = 0x10;
    r[3..50].copy_from_slice(&common(out));
    let crc = crc32(&[&[0xa2], &r[..74]]);
    r[74..].copy_from_slice(&crc.to_le_bytes());
    r
}

/// DualShock 4 USB output report 0x05 (32 bytes): the light bar only.
pub fn dualshock4_usb_report(out: &Output) -> [u8; 32] {
    let mut r = [0u8; 32];
    r[0] = 0x05;
    if let Some([red, green, blue]) = out.light_bar {
        r[1] = 0x02; // valid_flag0: light bar
        r[6] = red;
        r[7] = green;
        r[8] = blue;
    }
    r
}

/// DualShock 4 Bluetooth output report 0x11 (78 bytes): the light bar only,
/// with the report's CRC.
pub fn dualshock4_bluetooth_report(out: &Output) -> [u8; 78] {
    let mut r = [0u8; 78];
    r[0] = 0x11;
    r[1] = 0xc0; // hw_control: HID data and CRC
    if let Some([red, green, blue]) = out.light_bar {
        r[3] = 0x02; // valid_flag0: light bar
        r[8] = red;
        r[9] = green;
        r[10] = blue;
    }
    let crc = crc32(&[&[0xa2], &r[..74]]);
    r[74..].copy_from_slice(&crc.to_le_bytes());
    r
}

/// CRC-32 (IEEE, as zlib) over the concatenation of `parts`.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for part in parts {
        for &b in *part {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
    }
    !crc
}

/// A Sony pad found under `/sys/class/hidraw` (through Wine's `Z:` drive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    DualSense,
    DualShock4,
}

#[derive(Debug, Clone)]
pub struct Device {
    /// The Windows path of its `/dev/hidrawN`.
    pub path: String,
    pub kind: Kind,
    pub bluetooth: bool,
}

/// The `HID_ID` of a Sony pad in a `uevent` file: which kind, and whether over
/// Bluetooth.
fn sony_id(uevent: &str) -> Option<(Kind, bool)> {
    let id = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut parts = id.split(':');
    let bus = u32::from_str_radix(parts.next()?, 16).ok()?;
    let vendor = u32::from_str_radix(parts.next()?, 16).ok()?;
    let product = u32::from_str_radix(parts.next()?, 16).ok()?;
    if vendor != 0x054c {
        return None;
    }
    let kind = match product {
        0x0ce6 | 0x0df2 => Kind::DualSense,
        0x05c4 | 0x09cc => Kind::DualShock4,
        _ => return None,
    };
    Some((kind, bus == 0x0005))
}

/// The first DualSense or DualShock 4 connected.
pub fn find() -> Option<Device> {
    let mut found: Vec<(String, Kind, bool)> = std::fs::read_dir(r"Z:\sys\class\hidraw")
        .ok()?
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            let uevent =
                std::fs::read_to_string(format!(r"Z:\sys\class\hidraw\{name}\device\uevent"))
                    .ok()?;
            let (kind, bluetooth) = sony_id(&uevent)?;
            Some((name, kind, bluetooth))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
        .into_iter()
        .next()
        .map(|(name, kind, bluetooth)| Device {
            path: format!(r"Z:\dev\{name}"),
            kind,
            bluetooth,
        })
}

/// The latest output asked for, and whether it was written yet.
static WANTED: Mutex<(Output, bool)> = Mutex::new((
    Output {
        triggers: [None, None],
        light_bar: None,
    },
    true,
));
static CHANGED: Condvar = Condvar::new();

/// Asks for `out` to be shown; written by the output thread when it changed.
pub fn show(out: Output) {
    let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
    if wanted.0 != out {
        *wanted = (out, false);
        CHANGED.notify_one();
    }
}

/// How long to wait for an output change before looking for the controller
/// again while none is open, and how often to repeat the speaker enable while
/// one is open (the audio stack can reset the controller's routing).
const RETRY: std::time::Duration = std::time::Duration::from_secs(2);
const SPEAKER_RETRY: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether the controller's internal speaker should be enabled (`VICTORY_SPEAKER`,
/// on unless it is `0`).
fn speaker_enabled() -> bool {
    match std::env::var_os("VICTORY_SPEAKER") {
        None => true,
        Some(v) => v != "0",
    }
}

/// Opens the first Sony pad, if one is connected.
fn open() -> Option<(Device, std::fs::File)> {
    use std::io::Write;
    let d = find()?;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&d.path)
        .ok()?;
    // The controller starts with the speaker sink muted (audio routed to the
    // headphone sinks); ask it to route the right channel to the speaker and
    // unmute it. Bluetooth audio is not supported, so only do this over USB.
    if matches!(d.kind, Kind::DualSense) && !d.bluetooth && speaker_enabled() {
        match file.write_all(&usb_speaker_report()) {
            Ok(()) => tracing::info!("Sony pad: internal speaker enabled"),
            Err(e) => tracing::warn!(error = %e, "Sony pad: could not enable the internal speaker"),
        }
    }
    tracing::info!(
        path = %d.path,
        kind = ?d.kind,
        bluetooth = d.bluetooth,
        "Sony pad: writing light bar and trigger effects to it"
    );
    Some((d, file))
}

/// Sends the speaker routing report once, opening the pad just for it. The
/// speaker player calls this when its stream starts, so the routing is set
/// again if opening the audio interface reset it.
pub fn enable_speaker_once() {
    use std::io::Write;
    if !speaker_enabled() {
        return;
    }
    let Some(d) = find() else {
        return;
    };
    if !matches!(d.kind, Kind::DualSense) || d.bluetooth {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(&d.path) {
        let _ = file.write_all(&usb_speaker_report());
    }
}

/// Starts the thread that writes the controller's output reports. It finds
/// the controller at start, and again when it is plugged in later or a write
/// fails.
pub fn start() {
    let spawned = std::thread::Builder::new().name("victory-sony-pad".into()).spawn(|| {
        use std::io::Write;
        let mut device = open();
        let mut seq = 0u8;
        let mut announced = device.is_none();
        if announced {
            tracing::warn!("Sony pad: none found under /sys/class/hidraw; light bar and trigger effects are not shown");
        }
        loop {
            let out = {
                let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
                while wanted.1 {
                    if device.is_none() {
                        let (next, timeout) = CHANGED
                            .wait_timeout(wanted, RETRY)
                            .unwrap_or_else(|e| e.into_inner());
                        wanted = next;
                        if timeout.timed_out() {
                            break;
                        }
                    } else {
                        let (next, timeout) = CHANGED
                            .wait_timeout(wanted, SPEAKER_RETRY)
                            .unwrap_or_else(|e| e.into_inner());
                        wanted = next;
                        if timeout.timed_out() {
                            if let Some((d, file)) = device.as_mut() {
                                if matches!(d.kind, Kind::DualSense)
                                    && !d.bluetooth
                                    && speaker_enabled()
                                {
                                    let _ = file.write_all(&usb_speaker_report());
                                }
                            }
                            continue;
                        }
                    }
                }
                wanted.1 = true;
                wanted.0
            };
            if device.is_none() {
                device = open();
                if device.is_none() && !announced {
                    tracing::warn!("Sony pad: none found under /sys/class/hidraw; light bar and trigger effects are not shown");
                    announced = true;
                }
            }
            if let Some((d, file)) = device.as_mut() {
                let written = match (d.kind, d.bluetooth) {
                    (Kind::DualSense, true) => {
                        seq = (seq + 1) & 0x0f;
                        file.write_all(&bluetooth_report(&out, seq))
                    }
                    (Kind::DualSense, false) => {
                        file.write_all(&usb_report_with_speaker(&out, speaker_enabled()))
                    }
                    (Kind::DualShock4, true) => file.write_all(&dualshock4_bluetooth_report(&out)),
                    (Kind::DualShock4, false) => file.write_all(&dualshock4_usb_report(&out)),
                };
                if let Err(e) = written {
                    tracing::warn!(error = %e, "Sony pad: write failed; looking for it again");
                    device = None;
                    // Retry with this output once it is found again.
                    WANTED.lock().unwrap_or_else(|e| e.into_inner()).1 = false;
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "Sony pad: the output thread did not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_encodings() {
        assert_eq!(encode(Trigger::Off), [5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // Weapon from 2 to 6 at full strength: the bytes tested on a pad.
        assert_eq!(
            encode(Trigger::Weapon {
                start: 2,
                end: 6,
                strength: 8
            }),
            [0x25, 0x44, 0x00, 0x07, 0, 0, 0, 0, 0, 0, 0]
        );
        // Vibration from zone 4, amplitude 8, 30 Hz: zones 4-9, 7 in each.
        let v = encode(Trigger::Vibration {
            position: 4,
            amplitude: 8,
            frequency: 30,
        });
        let force: u32 = (4..10).map(|z| 7u32 << (3 * z)).sum();
        assert_eq!(v[..3], [0x26, 0xf0, 0x03]);
        assert_eq!(u32::from_le_bytes(v[3..7].try_into().unwrap()), force);
        assert_eq!(v[9], 30);
        // Feedback from zone 5 at strength 3.
        let f = encode(Trigger::Feedback {
            position: 5,
            strength: 3,
        });
        assert_eq!(f[0], 0x21);
        assert_eq!(u16::from_le_bytes([f[1], f[2]]), 0b11_1110_0000);
        assert_eq!(
            u32::from_le_bytes(f[3..7].try_into().unwrap()),
            (5..10).map(|z| 2u32 << (3 * z)).sum()
        );
        // Per zone, as the title's multi-position effects send it.
        let m = encode(Trigger::MultiFeedback([0, 0, 0, 0, 0, 0, 2, 3, 2, 2]));
        assert_eq!(u16::from_le_bytes([m[1], m[2]]), 0b11_1100_0000);
        assert_eq!(encode(Trigger::MultiFeedback([0; 10]))[0], 0x05);
        // Vibration per zone: zones 7 and 8 at amplitudes 2 and 8, 40 Hz.
        let mv = encode(Trigger::MultiVibration {
            frequency: 40,
            amplitudes: [0, 0, 0, 0, 0, 0, 0, 2, 8, 0],
        });
        assert_eq!(mv[..3], [0x26, 0x80, 0x01]);
        assert_eq!(
            u32::from_le_bytes(mv[3..7].try_into().unwrap()),
            (1 << 21) | (7 << 24)
        );
        assert_eq!(mv[9], 40);
        assert_eq!(
            encode(Trigger::MultiVibration {
                frequency: 0,
                amplitudes: [8; 10]
            })[0],
            0x05
        );
        // A slope from 1 to 8 over zones 0-7.
        let s = encode(Trigger::Slope {
            start: 0,
            end: 7,
            start_strength: 1,
            end_strength: 8,
        });
        assert_eq!(u16::from_le_bytes([s[1], s[2]]), 0x3ff);
        assert_eq!(s[3] & 7, 0);
    }

    #[test]
    fn reports() {
        let out = Output {
            triggers: [
                None,
                Some(Trigger::Weapon {
                    start: 2,
                    end: 6,
                    strength: 8,
                }),
            ],
            light_bar: Some([255, 0, 255]),
        };
        let usb = usb_report(&out);
        assert_eq!((usb[0], usb[1], usb[2]), (0x02, 0x04, 0x04));
        assert_eq!(usb[11..15], [0x25, 0x44, 0x00, 0x07]);
        assert_eq!(usb[45..48], [255, 0, 255]);
        let bt = bluetooth_report(&out, 3);
        assert_eq!(bt[..5], [0x31, 0x30, 0x10, 0x04, 0x04]);
        assert_eq!(bt[3..50], usb[1..48]);
        assert_eq!(crc32(&[b"123456789"]), 0xcbf4_3926);
        let crc = u32::from_le_bytes(bt[74..].try_into().unwrap());
        assert_eq!(crc, crc32(&[&[0xa2], &bt[..74]]));

        // Enabling the internal speaker only flags the audio fields.
        let audio = usb_speaker_report();
        assert_eq!((audio[0], audio[1], audio[2]), (0x02, 0xa0, 0x80));
        assert_eq!((audio[6], audio[8], audio[38]), (0x64, 0x30, 0x02));
        assert_eq!(audio[45..48], [0, 0, 0]);
        // A light bar report can carry the routing too, keeping its own fields.
        let with_speaker = usb_report_with_speaker(&out, true);
        assert_eq!((with_speaker[1], with_speaker[2]), (0xa4, 0x84));
        assert_eq!(with_speaker[45..48], [255, 0, 255]);
        assert_eq!(usb_report_with_speaker(&out, false), usb);
    }

    #[test]
    fn devices() {
        assert_eq!(
            sony_id("DRIVER=playstation\nHID_ID=0003:0000054C:00000CE6\n"),
            Some((Kind::DualSense, false))
        );
        assert_eq!(
            sony_id("HID_ID=0005:0000054C:00000DF2"),
            Some((Kind::DualSense, true))
        );
        assert_eq!(
            sony_id("HID_ID=0003:0000054C:000005C4"),
            Some((Kind::DualShock4, false))
        );
        assert_eq!(
            sony_id("HID_ID=0005:0000054C:000009CC"),
            Some((Kind::DualShock4, true))
        );
        assert_eq!(sony_id("HID_ID=0003:0000046D:0000C08B"), None);
    }

    #[test]
    fn dualshock4_reports() {
        let out = Output {
            triggers: [Some(Trigger::Off), None],
            light_bar: Some([10, 20, 30]),
        };
        let usb = dualshock4_usb_report(&out);
        assert_eq!(usb.len(), 32);
        assert_eq!((usb[0], usb[1]), (0x05, 0x02));
        assert_eq!(usb[6..9], [10, 20, 30]);

        let bt = dualshock4_bluetooth_report(&out);
        assert_eq!(bt.len(), 78);
        assert_eq!((bt[0], bt[1], bt[3]), (0x11, 0xc0, 0x02));
        assert_eq!(bt[8..11], [10, 20, 30]);
        let crc = u32::from_le_bytes(bt[74..].try_into().unwrap());
        assert_eq!(crc, crc32(&[&[0xa2], &bt[..74]]));
    }
}
