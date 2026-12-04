//! Keep egui's bundled faces first. Register a fallback for each language so
//! the language selector can show all autonyms before a language is selected.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use victory_core::i18n::Language;

pub(super) fn install(ctx: &egui::Context) {
    static FONTS: OnceLock<Vec<(String, Arc<egui::FontData>)>> = OnceLock::new();
    let faces = FONTS.get_or_init(|| {
        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts");
        load_faces(Language::ALL.map(Language::overlay_fonts), |name| {
            std::fs::read(system.join(name)).ok()
        })
    });
    if faces.is_empty() {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    for (name, face) in faces {
        fonts.font_data.insert(name.clone(), Arc::clone(face));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.clone());
        }
    }
    ctx.set_fonts(fonts);
}

fn load_faces<'a>(
    languages: impl IntoIterator<Item = &'a [&'a str]>,
    mut read: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Vec<(String, Arc<egui::FontData>)> {
    let mut loaded = HashSet::new();
    let mut missing = HashSet::new();
    let mut faces = Vec::new();
    for candidates in languages {
        for &name in candidates {
            let key = name.to_ascii_lowercase();
            if loaded.contains(&key) {
                break;
            }
            if missing.contains(&key) {
                continue;
            }
            if let Some(bytes) = read(name) {
                loaded.insert(key);
                faces.push((name.to_owned(), Arc::new(egui::FontData::from_owned(bytes))));
                break;
            }
            missing.insert(key);
        }
    }
    faces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_the_first_available_face_once_for_each_language() {
        let mut reads = Vec::new();
        let candidates: [&[&str]; 3] = [
            &["missing.ttf", "shared.ttc"],
            &["SHARED.ttc", "unused.ttf"],
            &["MISSING.ttf", "another.ttf"],
        ];
        let faces = load_faces(candidates, |name| {
            reads.push(name.to_owned());
            (name != "missing.ttf").then(Vec::new)
        });
        assert_eq!(reads, ["missing.ttf", "shared.ttc", "another.ttf"]);
        assert_eq!(
            faces
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["shared.ttc", "another.ttf"]
        );
    }
}
