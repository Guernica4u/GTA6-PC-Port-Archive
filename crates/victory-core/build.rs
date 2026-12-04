//! Compile the UI catalogs into a static lookup and Rust-checked format strings.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

type Messages = BTreeMap<String, String>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Catalog {
    text: Messages,
    context: BTreeMap<String, Messages>,
    format: Messages,
    plural: BTreeMap<String, Messages>,
}

fn merge(all: &mut Messages, entries: Messages) {
    for (english, translated) in entries {
        assert!(
            !translated.trim().is_empty(),
            "empty translation for {english:?}"
        );
        if let Some(previous) = all.insert(english.clone(), translated.clone()) {
            assert_eq!(
                previous, translated,
                "conflicting translations for {english:?}"
            );
        }
    }
}

fn read_catalog(dir: &Path) -> Catalog {
    let mut catalog = Catalog::default();
    for entry in fs::read_dir(dir).unwrap() {
        let file = entry.unwrap().path();
        if file.file_name().is_some_and(|name| name == "locale.toml")
            || file.extension().is_none_or(|ext| ext != "toml")
        {
            continue;
        }
        let source = fs::read_to_string(&file).unwrap();
        let part: Catalog = toml::from_str(&source)
            .unwrap_or_else(|e| panic!("invalid UI catalog {}: {e}", file.display()));
        merge(&mut catalog.text, part.text);
        merge(&mut catalog.format, part.format);
        for (id, forms) in part.plural {
            merge(catalog.plural.entry(id).or_default(), forms);
        }
        for (name, entries) in part.context {
            merge(catalog.context.entry(name).or_default(), entries);
        }
    }
    catalog
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    windows_font: Option<String>,
    #[serde(default)]
    overlay_fonts: Vec<String>,
}

struct Pack {
    meta: Metadata,
    catalog: Catalog,
}

fn validate_id(key: &str) {
    assert!(
        !key.is_empty()
            && key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "invalid message ID {key:?}"
    );
}

fn validate_tag(tag: &str) {
    let mut parts = tag.split('-');
    let language = parts.next().unwrap();
    assert!(
        (2..=8).contains(&language.len()) && language.bytes().all(|c| c.is_ascii_alphabetic())
            && parts.all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_alphanumeric())),
        "invalid locale tag {tag:?}"
    );
}

fn parents<'a>(
    tag: &'a str,
    packs: &'a BTreeMap<String, Pack>,
) -> impl Iterator<Item = (usize, &'a Pack)> {
    std::iter::successors(Some(tag), |s| s.rsplit_once('-').map(|(prefix, _)| prefix))
        .skip(1)
        .filter_map(|parent| {
            packs
                .iter()
                .enumerate()
                .find(|(_, (t, _))| t.eq_ignore_ascii_case(parent))
                .map(|(i, (_, p))| (i, p))
        })
}

fn main() {
    println!("cargo:rerun-if-changed=locales");
    let mut packs = BTreeMap::new();
    let mut known_tags = BTreeSet::new();
    for entry in fs::read_dir("locales").unwrap() {
        let dir = entry.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let tag = dir.file_name().unwrap().to_str().unwrap().to_owned();
        let path = dir.join("locale.toml");
        let metadata =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let meta: Metadata =
            toml::from_str(&metadata).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(
            !meta.name.trim().is_empty(),
            "empty language name for {tag}"
        );
        for font in &meta.overlay_fonts {
            assert!(
                !font.trim().is_empty()
                    && font != "."
                    && font != ".."
                    && !font.contains(['/', '\\', ':', '\0']),
                "invalid overlay font file name {font:?} in {tag}"
            );
        }
        for alias in std::iter::once(&tag).chain(&meta.aliases) {
            validate_tag(alias);
            assert!(
                known_tags.insert(alias.to_ascii_lowercase()),
                "duplicate language tag or alias {alias}"
            );
        }
        packs.insert(
            tag,
            Pack {
                meta,
                catalog: read_catalog(&dir),
            },
        );
    }
    let english = &packs
        .get("en")
        .expect("missing English fallback catalog")
        .catalog;
    for (tag, pack) in &packs {
        for (section, entries, base) in [
            ("text", &pack.catalog.text, &english.text),
            ("format", &pack.catalog.format, &english.format),
        ] {
            for key in entries.keys() {
                assert!(
                    base.contains_key(key),
                    "{tag}.{section}.{key} missing from English catalog"
                );
                validate_id(key);
            }
        }
        for (key, forms) in &pack.catalog.plural {
            validate_id(key);
            assert!(
                english.plural.contains_key(key),
                "{tag}.plural.{key} missing from English catalog"
            );
            assert!(
                forms.contains_key("other"),
                "{tag}.plural.{key} requires an other form"
            );
            assert!(
                forms.keys().all(|form| matches!(
                    form.as_str(),
                    "zero" | "one" | "two" | "few" | "many" | "other"
                )),
                "invalid plural category in {tag}.plural.{key}"
            );
        }
        for (context, entries) in &pack.catalog.context {
            for key in entries.keys() {
                assert!(
                    english
                        .context
                        .get(context)
                        .is_some_and(|base| base.contains_key(key)),
                    "{tag}.{context}.{key} missing from English catalog"
                );
            }
        }
    }
    let mut code = String::new();
    let mut languages = Vec::new();
    let mut metadata = String::new();
    let mut labels = String::new();
    let mut contexts = String::new();
    for (idx, (tag, pack)) in packs.iter().enumerate() {
        let name = &pack.meta.name;
        let font = pack.meta.windows_font.as_deref().unwrap_or("Segoe UI");
        let aliases = &pack.meta.aliases;
        let overlay_fonts = &pack.meta.overlay_fonts;
        let parent = parents(tag, &packs).next().map(|(i, _)| i);
        languages.push(format!("Self({idx})"));
        writeln!(metadata, "Locale {{ tag: {tag:?}, name: {name:?}, windows_font: {font:?}, aliases: &{aliases:?}, overlay_fonts: &{overlay_fonts:?}, parent: {parent:?} }},").unwrap();
        if let Some(ident) = match tag.as_str() {
            "en" => Some("English"),
            "zh-CN" => Some("SimplifiedChinese"),
            _ => None,
        } {
            writeln!(code, "#[allow(non_upper_case_globals)] impl Language {{ pub const {ident}: Self = Self({idx}); }}").unwrap();
        }
        for (key, value) in &pack.catalog.text {
            writeln!(labels, "({idx}, {key:?}) => Some({value:?}),").unwrap();
        }
        for (context, entries) in &pack.catalog.context {
            for (key, value) in entries {
                writeln!(
                    contexts,
                    "({idx}, {context:?}, {key:?}) => Some({value:?}),"
                )
                .unwrap();
            }
        }
    }
    writeln!(code, "const LOCALES: &[Locale] = &[{metadata}];").unwrap();
    writeln!(
        code,
        "impl Language {{ pub const ALL: [Self; {}] = [{}]; }}",
        languages.len(),
        languages.join(", ")
    )
    .unwrap();
    writeln!(code, "fn lookup_text(lang: Language, key: &str) -> Option<&'static str> {{ match (lang.0, key) {{ {labels} _ => None }} }}").unwrap();
    writeln!(code, "fn lookup_context(lang: Language, context: &str, key: &str) -> Option<&'static str> {{ match (lang.0, context, key) {{ {contexts} _ => None }} }}").unwrap();
    code.push_str("/// Format a catalog message using explicit arguments.\n#[macro_export]\nmacro_rules! ui_format {\n");
    for (key, base) in &english.format {
        writeln!(
            code,
            "({key:?}, $($args:tt)+) => {{{{ match $crate::i18n::language().tag() {{"
        )
        .unwrap();
        for (tag, pack) in &packs {
            if tag != "en"
                && let Some(value) = std::iter::once(pack)
                    .chain(parents(tag, &packs).map(|(_, p)| p))
                    .find_map(|p| p.catalog.format.get(key))
            {
                writeln!(code, "{tag:?} => ::std::format!({value:?}, $($args)+),").unwrap();
            }
        }
        writeln!(code, "_ => ::std::format!({base:?}, $($args)+),\n}} }}}};").unwrap();
    }
    code.push_str("($key:literal, $($args:tt)+) => { compile_error!(concat!(\"missing format template in UI catalogs: \", $key)) };\n}\n");
    code.push_str("/// Format an integer count using the catalog language's CLDR cardinal rules.\n#[macro_export]\nmacro_rules! plural_format {\n");
    for key in english.plural.keys() {
        writeln!(code, "({key:?}, $count:expr $(, $arg:ident = $value:expr)* $(,)?) => {{{{ let count = $count; match $crate::i18n::language().tag() {{").unwrap();
        let english_idx = packs.keys().position(|tag| tag == "en").unwrap();
        for (idx, (tag, pack)) in packs.iter().enumerate() {
            let (owner_idx, forms) = std::iter::once((idx, pack))
                .chain(parents(tag, &packs))
                .chain(std::iter::once((english_idx, &packs["en"])))
                .find_map(|(idx, p)| p.catalog.plural.get(key).map(|forms| (idx, forms)))
                .unwrap();
            if forms.len() == 1 {
                writeln!(
                    code,
                    "{tag:?} => ::std::format!({:?}, count = count $(, $arg = $value)*),",
                    forms["other"]
                )
                .unwrap();
                continue;
            }
            writeln!(code, "{tag:?} => match $crate::i18n::Language::ALL[{owner_idx}].plural_category(count) {{").unwrap();
            for (form, text) in forms {
                if form != "other" {
                    writeln!(
                        code,
                        "{form:?} => ::std::format!({text:?}, count = count $(, $arg = $value)*),"
                    )
                    .unwrap();
                }
            }
            writeln!(
                code,
                "_ => ::std::format!({:?}, count = count $(, $arg = $value)*), }},",
                forms["other"]
            )
            .unwrap();
        }
        code.push_str("_ => unreachable!(), } }};\n");
    }
    code.push_str("($key:literal, $($args:tt)+) => { compile_error!(concat!(\"missing plural message in UI catalogs: \", $key)) };\n}\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("ui_catalog.rs"), code).unwrap();
}
