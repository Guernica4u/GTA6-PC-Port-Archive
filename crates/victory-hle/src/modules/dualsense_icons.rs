//! PlayStation button icons for a DualSense (`VICTORY_DUALSENSE=1`).
//!
//! The Xbox build draws its controller prompts from two assets: the Scaleform
//! movie `platform_xbsx.input_icons` inside `data.rpf` (the button glyphs) and
//! `data/ttdb/ui/platform.ttpf` (the controller picture).  The PS5 build has
//! the same two assets with PlayStation glyphs and a DualSense picture.
//!
//! `VICTORY_DUALSENSE_ICONS_PATH` names a folder holding those PS5 assets:
//!
//! - `platform_ps5.input_icons.gfx`, the PS5 glyphs in the Xbox movie;
//! - `platform.ttpf`, the DualSense picture in an Xbox `RDS5` pool.
//!
//! The movie lives inside `data.rpf`, so it cannot be shadowed by a file.  The
//! title asks DirectStorage to inflate it; [`substitute_gfx`] recognises the
//! inflated Xbox movie by its own asset name and writes the converted movie
//! into the same destination instead.  The converted movie keeps the Xbox
//! names, classes and hold prompts and only swaps the button artwork, so both
//! the title's lookup string and the Xbox UI's own lookups find it.  Nothing
//! on disk is modified.  The texture pool is a normal file, so [`redirect`]
//! opens the converted one.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The movie's asset name, as the Xbox build asks for it.
const XBOX_MOVIE: &[u8] = b"platform_xbsx.input_icons";
/// The icon movie is about 28 KiB. UI movies are far larger, so a cap keeps
/// one that happens to mention the same name from being taken for the icons.
const MAX_MOVIE_BYTES: usize = 512 * 1024;
/// The converted movie's file name.
pub const GFX_FILE: &str = "platform_ps5.input_icons.gfx";
/// The converted texture pool's file name.
pub const TTPF_FILE: &str = "platform.ttpf";

/// Whether the too-large warning has been printed.
static TOO_BIG: AtomicBool = AtomicBool::new(false);

/// The converted assets, loaded once on first use.
pub(crate) struct Icons {
    dir: PathBuf,
    gfx: Vec<u8>,
}

impl Icons {
    /// The movie to use in place of the Xbox one, if `out` is that movie.
    ///
    /// `out` is the title's DirectStorage destination: the whole inflated
    /// movie.  The replacement is padded with zeroes to the same length.
    pub(crate) fn replace_gfx(&self, out: &mut [u8]) -> bool {
        if !is_xbox_movie(out) {
            return false;
        }
        if out.len() < self.gfx.len() {
            if !TOO_BIG.swap(true, Ordering::Relaxed) {
                // `out` is this request's whole destination, never a fragment
                // of it, so the movie cannot be substituted here.
                tracing::warn!(
                    converted = self.gfx.len(),
                    destination = out.len(),
                    "DualSense icons: the converted movie is larger than this request's destination; keeping the Xbox icons"
                );
            }
            return false;
        }
        out[..self.gfx.len()].copy_from_slice(&self.gfx);
        out[self.gfx.len()..].fill(0);
        true
    }

    /// The file to open instead of `path`, if it names the texture pool.
    pub(crate) fn redirect(&self, path: &str) -> Option<PathBuf> {
        if !is_platform_ttpf(path) {
            return None;
        }
        let ttp = self.dir.join(TTPF_FILE);
        ttp.is_file().then_some(ttp)
    }
}

/// Whether `data` is a Scaleform `GFX` movie whose name table mentions `name`.
fn is_movie(data: &[u8], name: &[u8]) -> bool {
    !name.is_empty()
        && data.len() >= 4
        && &data[..4] == b"GFX*"
        && data.windows(name.len()).any(|window| window == name)
}

/// Whether `data` is the Xbox input-icon movie, or the converted movie that
/// keeps its names.
fn is_xbox_movie(data: &[u8]) -> bool {
    data.len() <= MAX_MOVIE_BYTES && is_movie(data, XBOX_MOVIE)
}

/// Whether `path` is the title's `data/ttdb/ui/platform.ttpf`, in any case and
/// with either separator (the title uses `G:\.\data\ttdb\ui\platform.ttpf`).
fn is_platform_ttpf(path: &str) -> bool {
    let normal = path.to_ascii_lowercase().replace('/', r"\");
    normal.ends_with(r"\data\ttdb\ui\platform.ttpf")
}

/// `VICTORY_DUALSENSE=1` and `VICTORY_DUALSENSE_ICONS_PATH` naming a folder.
/// Unset or incomplete settings leave the Xbox assets alone.
fn asked() -> Option<PathBuf> {
    let on = std::env::var_os("VICTORY_DUALSENSE").is_some_and(|v| v == "1");
    if !on {
        return None;
    }
    let dir = std::env::var_os("VICTORY_DUALSENSE_ICONS_PATH")?;
    Some(PathBuf::from(dir))
}

fn load() -> Option<Icons> {
    let dir = asked()?;
    let gfx_path = dir.join(GFX_FILE);
    let gfx = match std::fs::read(&gfx_path) {
        Ok(gfx) => gfx,
        Err(error) => {
            tracing::warn!(
                path = %gfx_path.display(),
                %error,
                "DualSense icons: the converted button icons are missing; keeping the Xbox icons"
            );
            return None;
        }
    };
    if !is_xbox_movie(&gfx) {
        tracing::warn!(
            path = %gfx_path.display(),
            "DualSense icons: the button icons are not a converted platform_xbsx.input_icons GFX; keeping the Xbox icons"
        );
        return None;
    }
    let ttp = dir.join(TTPF_FILE);
    if !ttp.is_file() {
        tracing::warn!(
            path = %ttp.display(),
            "DualSense icons: the controller picture is missing; keeping the Xbox one"
        );
    }
    tracing::info!(
        dir = %dir.display(),
        gfx_bytes = gfx.len(),
        controller = ttp.is_file(),
        "DualSense icons: using the PlayStation button icons"
    );
    Some(Icons { dir, gfx })
}

/// The configured icons, loaded once.  `None` keeps the Xbox assets.
pub(crate) fn active() -> Option<&'static Icons> {
    static ICONS: OnceLock<Option<Icons>> = OnceLock::new();
    ICONS.get_or_init(load).as_ref()
}

/// Whether `out` is the title's inflated Xbox icon movie, and replaces it
/// with the configured PlayStation one when it is.
pub(crate) fn substitute_gfx(out: &mut [u8]) -> bool {
    active().is_some_and(|icons| icons.replace_gfx(out))
}

/// The host file to open instead of the title's `path`, if configured.
pub(crate) fn redirect(path: &str) -> Option<PathBuf> {
    active().and_then(|icons| icons.redirect(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_icons(gfx: &[u8]) -> Icons {
        Icons {
            dir: PathBuf::from("unused"),
            gfx: gfx.to_vec(),
        }
    }

    fn movie(name: &[u8]) -> Vec<u8> {
        let mut out = b"GFX*".to_vec();
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&[0; 32]);
        out
    }

    #[test]
    fn recognises_the_icon_movie() {
        assert!(is_xbox_movie(&movie(XBOX_MOVIE)));
        assert!(!is_xbox_movie(&movie(b"some.other.movie")));
        assert!(!is_xbox_movie(b"not a movie"));
    }

    #[test]
    fn an_empty_name_is_never_a_movie() {
        assert!(!is_movie(b"GFX*", b""));
        assert!(!is_movie(b"", b""));
    }

    #[test]
    fn a_large_movie_is_not_the_icon_movie() {
        let mut big = movie(XBOX_MOVIE);
        big.resize(MAX_MOVIE_BYTES + 1, 0);
        assert!(!is_xbox_movie(&big));

        let mut at_cap = movie(XBOX_MOVIE);
        at_cap.resize(MAX_MOVIE_BYTES, 0);
        assert!(is_xbox_movie(&at_cap));
    }

    #[test]
    fn replaces_the_movie_and_pads() {
        let converted = movie(b"platform_xbsx.input_icons.Main_Button_1");
        let icons = make_icons(&converted);
        let mut out = movie(XBOX_MOVIE);
        out.resize(converted.len() + 7, 0xaa);
        assert!(icons.replace_gfx(&mut out));
        assert_eq!(&out[..converted.len()], &converted[..]);
        assert!(out[converted.len()..].iter().all(|&b| b == 0));
    }

    #[test]
    fn leaves_other_assets_alone() {
        let icons = make_icons(b"GFX*platform_xbsx.input_icons");
        let mut other = b"GFX*some.other.movie".to_vec();
        let before = other.clone();
        assert!(!icons.replace_gfx(&mut other));
        assert_eq!(other, before);
        // A replacement that would not fit is refused.
        let mut short = movie(XBOX_MOVIE);
        let too_big = make_icons(&vec![0u8; short.len() + 1]);
        assert!(!too_big.replace_gfx(&mut short));
    }

    #[test]
    fn finds_the_platform_pool() {
        assert!(is_platform_ttpf(r"G:\data\ttdb\ui\platform.ttpf"));
        assert!(is_platform_ttpf(r"g:\.\data\ttdb\ui\PLATFORM.TTPF"));
        assert!(is_platform_ttpf("G:/data/ttdb/ui/platform.ttpf"));
        assert!(!is_platform_ttpf(r"G:\data\ttdb\ui\platform_ps5.ttpf"));
        assert!(!is_platform_ttpf(r"G:\data\ttdb\ui\other.ttpf"));
    }
}
