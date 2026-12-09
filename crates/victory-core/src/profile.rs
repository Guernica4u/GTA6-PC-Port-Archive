//! The title profile: what we know about one specific build of the title,
//! as data.
//!
//! The engine patches exact byte windows of the title's image (a loader patch
//! site: what to find, where, and what to put there). Those offsets and bytes
//! are build-specific, so they live in `profiles/<label>.toml` next to the
//! binary instead of in Rust constants: an update to another build is a data
//! change, the build identity sits beside the data, and the code that uses it
//! cannot accidentally hard-code a table it checks.
//!
//! [`TitleProfile::parse`] reads one and validates it (schema, build hash,
//! unique names, hex); [`TitleProfile::decoded`] gives the sites as numbers.
//! The loader embeds its profile at build time (`frame_rate::PROFILE`).

use serde::Deserialize;

/// The only profile schema this build reads. A profile with another number is
/// refused rather than half-read.
pub const SCHEMA: u32 = 1;

/// The bytes a single site may hold. The comparison window of a patch site is
/// small by construction; a "profile" with a megabyte of bytes is not one.
pub const MAX_SITE_BYTES: usize = 512;

/// A title profile, as the TOML file gives it.
#[derive(Debug, Clone, Deserialize)]
pub struct TitleProfile {
    pub schema: u32,
    pub build: BuildIdentity,
    #[serde(default, rename = "site")]
    pub sites: Vec<SiteSpec>,
}

/// Which build the profile describes: a human label and the image's BLAKE3.
#[derive(Debug, Clone, Deserialize)]
pub struct BuildIdentity {
    pub label: String,
    pub blake3: String,
}

/// One patch site, as the profile gives it (strings until validated).
#[derive(Debug, Clone, Deserialize)]
pub struct SiteSpec {
    /// What the site is for (documentation).
    pub name: String,
    /// Where in the image, `0x`-prefixed hex or decimal.
    pub at: String,
    /// `load` or `sim_rate` (the two forms the frame-rate table knows); empty
    /// means `load`.
    #[serde(default)]
    pub kind: String,
    /// The expected bytes there, hex with optional spaces or `_`.
    pub bytes: String,
    /// A comment for the profile's reader.
    #[serde(default)]
    pub note: String,
}

/// The forms a site's replacement takes. The kinds are the loader's business;
/// this is the profile side of the same names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteKind {
    Load,
    SimRate,
}

/// A validated site: numbers the loader can use.
#[derive(Debug, Clone)]
pub struct DecodedSite {
    pub name: String,
    pub at: usize,
    pub kind: SiteKind,
    pub bytes: Vec<u8>,
}

impl TitleProfile {
    /// Parses and validates a profile. Every error says which part is wrong.
    pub fn parse(text: &str) -> Result<Self, String> {
        let profile: TitleProfile =
            toml::from_str(text).map_err(|error| format!("the profile does not parse: {error}"))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Checks what a reader would otherwise trust: the schema this build
    /// reads, a real build hash, at least one site, unique names, and
    /// hex/kind fields that decode.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!("profile schema {} is not {SCHEMA}", self.schema));
        }
        if self.build.label.trim().is_empty() {
            return Err("the build label is empty".to_owned());
        }
        if self.build.blake3.len() != 64 || !self.build.blake3.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("the build blake3 is not 64 hex digits".to_owned());
        }
        if self.sites.is_empty() {
            return Err("the profile has no sites".to_owned());
        }
        let mut names = std::collections::BTreeSet::new();
        for site in &self.sites {
            if site.name.trim().is_empty() {
                return Err("a site has an empty name".to_owned());
            }
            if !names.insert(site.name.clone()) {
                return Err(format!("two sites are named {:?}", site.name));
            }
            parse_offset(&site.at).map_err(|error| format!("site {:?}: {error}", site.name))?;
            let kind = parse_kind(&site.kind).map_err(|error| format!("site {:?}: {error}", site.name))?;
            let _ = kind;
            let bytes = parse_hex(&site.bytes).map_err(|error| format!("site {:?}: {error}", site.name))?;
            if bytes.is_empty() || bytes.len() > MAX_SITE_BYTES {
                return Err(format!("site {:?} has {} bytes, not 1..={MAX_SITE_BYTES}", site.name, bytes.len()));
            }
        }
        Ok(())
    }

    /// The validated sites as numbers.
    pub fn decoded(&self) -> Result<Vec<DecodedSite>, String> {
        self.validate()?;
        self.sites
            .iter()
            .map(|site| {
                Ok(DecodedSite {
                    name: site.name.clone(),
                    at: parse_offset(&site.at)?,
                    kind: parse_kind(&site.kind)?,
                    bytes: parse_hex(&site.bytes)?,
                })
            })
            .collect()
    }
}

/// `0x` hex or decimal, within `usize`.
fn parse_offset(value: &str) -> Result<usize, String> {
    let value = value.trim();
    let parsed = if let Some(hex) = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")) {
        u64::from_str_radix(&hex.replace('_', ""), 16)
    } else {
        value.parse::<u64>()
    }
    .map_err(|_| format!("{value:?} is not an offset"))?;
    usize::try_from(parsed).map_err(|_| format!("{value:?} does not fit a usize"))
}

/// Hex bytes, with spaces or `_` between them allowed.
pub fn parse_hex(value: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = value.chars().filter(|c| !c.is_whitespace() && *c != '_').collect();
    if !cleaned.len().is_multiple_of(2) {
        return Err(format!("{} hex digits is not whole bytes", cleaned.len()));
    }
    let mut bytes = Vec::with_capacity(cleaned.len() / 2);
    for pair in cleaned.as_bytes().chunks(2) {
        let pair = std::str::from_utf8(pair).map_err(|_| "bytes are not UTF-8".to_owned())?;
        bytes.push(u8::from_str_radix(pair, 16).map_err(|_| format!("{pair:?} is not a hex byte"))?);
    }
    Ok(bytes)
}

fn parse_kind(value: &str) -> Result<SiteKind, String> {
    match value.trim() {
        "" | "load" => Ok(SiteKind::Load),
        "sim_rate" => Ok(SiteKind::SimRate),
        other => Err(format!("{other:?} is not a site kind (load or sim_rate)")),
    }
}

#[cfg(test)]
mod tests {
    use super::{TitleProfile, parse_hex, parse_offset};

    const GOOD: &str = r#"
schema = 1

[build]
label = "game_scarlett_master.exe test"
blake3 = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93"

[[site]]
name = "the frame time"
at = "0x1e0fc62"
kind = "load"
bytes = "8b 87 10 02 00 00"

[[site]]
name = "the timers' step"
at = "0x2241fdb"
kind = "sim_rate"
bytes = "83 b8 10"
"#;

    #[test]
    fn a_profile_parses_and_decodes() {
        let profile = TitleProfile::parse(GOOD).unwrap();
        let sites = profile.decoded().unwrap();
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].at, 0x1e0fc62);
        assert_eq!(sites[0].bytes, [0x8b, 0x87, 0x10, 0x02, 0x00, 0x00]);
        assert_eq!(sites[1].kind, super::SiteKind::SimRate);
    }

    #[test]
    fn a_bad_profile_is_refused_with_the_reason() {
        let bad = |from: &str, to: &str| TitleProfile::parse(&GOOD.replace(from, to)).unwrap_err();
        assert!(bad("schema = 1", "schema = 2").contains("schema"));
        assert!(bad("b99f876b", "not-a-hash").contains("blake3"));
        assert!(bad(r#"at = "0x1e0fc62""#, r#"at = "zero""#).contains("offset"));
        assert!(bad(r#"kind = "sim_rate""#, r#"kind = "whatever""#).contains("kind"));
        assert!(bad("8b 87 10 02 00 00", "8b 87 1").contains("hex"));
        assert!(
            TitleProfile::parse(&GOOD.replace(
                r#"name = "the frame time""#,
                r#"name = "the timers' step""#
            ))
            .is_err(),
            "duplicate names"
        );
        assert!(
            TitleProfile::parse(
                "schema = 1\n[build]\nlabel = \"x\"\nblake3 = \"b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93\"\n"
            )
            .unwrap_err()
            .contains("no sites")
        );
    }

    #[test]
    fn offsets_and_hex_are_strict() {
        assert_eq!(parse_offset("0x10"), Ok(16));
        assert_eq!(parse_offset("16"), Ok(16));
        assert_eq!(parse_offset("0x1_000"), Ok(0x1000));
        assert!(parse_offset("0x").is_err());
        assert_eq!(parse_hex("00 ff"), Ok(vec![0, 255]));
        assert_eq!(parse_hex("00_ff"), Ok(vec![0, 255]));
        assert_eq!(parse_hex("0"), Err("1 hex digits is not whole bytes".to_owned()));
        assert!(parse_hex("zz").is_err());
    }
}
