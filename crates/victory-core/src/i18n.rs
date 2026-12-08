//! The menu's languages: a small table of texts per language, an English
//! fallback, and the run's choice (`VICTORY_LANGUAGE`, else the menu's saved
//! `language`, else English).
//!
//! Ported from gamingwithhomie/larp#2119 ("i18n: localize the classic F10
//! Controls tab", GPL-3.0-or-later): the tables are the same idea as larp's
//! `locales/*.json` (one asset per language, the key in the asset, English when
//! a language has none for it), with TOML assets — `toml` is already one of
//! this crate's dependencies, and the texts are sentences, not a tree.
//!
//! The first localized surface is the F1 menu's Keyboard & Mouse page — our
//! "classic F10 Controls tab". The rest of the menu is English until its
//! texts are moved here too.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// A language the menu can be shown in (the set larp's locales cover).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Language {
    #[default]
    English = 0,
    German,
    Spanish,
    French,
    Italian,
    Polish,
    PortugueseBrazil,
    Russian,
    Turkish,
    ChineseSimplified,
    ChineseTraditional,
}

impl Language {
    pub const ALL: [Language; 11] = [
        Language::English,
        Language::German,
        Language::Spanish,
        Language::French,
        Language::Italian,
        Language::Polish,
        Language::PortugueseBrazil,
        Language::Russian,
        Language::Turkish,
        Language::ChineseSimplified,
        Language::ChineseTraditional,
    ];

    /// The language's code as the mo file / `VICTORY_LANGUAGE` spells it.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::German => "de",
            Language::Spanish => "es",
            Language::French => "fr",
            Language::Italian => "it",
            Language::Polish => "pl",
            Language::PortugueseBrazil => "pt-BR",
            Language::Russian => "ru",
            Language::Turkish => "tr",
            Language::ChineseSimplified => "zh-CN",
            Language::ChineseTraditional => "zh-TW",
        }
    }

    /// The language's name in the language itself, as the menu's picker says it.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::German => "Deutsch",
            Language::Spanish => "Español",
            Language::French => "Français",
            Language::Italian => "Italiano",
            Language::Polish => "Polski",
            Language::PortugueseBrazil => "Português (BR)",
            Language::Russian => "Русский",
            Language::Turkish => "Türkçe",
            Language::ChineseSimplified => "简体中文",
            Language::ChineseTraditional => "繁體中文",
        }
    }

    /// The language `code` names (`de`, `pt-br`, `pt_BR`, `fr-FR`, case and
    /// dashes or underscores ignored; a region after `-` or `_` is accepted),
    /// if any.
    #[must_use]
    pub fn parse(code: &str) -> Option<Self> {
        let normalized = code.trim().replace('_', "-").to_ascii_lowercase();
        if normalized.is_empty() {
            return None;
        }
        let (base, region) = normalized.split_once('-').unwrap_or((normalized.as_str(), ""));
        // A Chinese region that is not the mainland's is the traditional set.
        if base == "zh" && matches!(region, "tw" | "hk" | "mo") {
            return Some(Language::ChineseTraditional);
        }
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.code().eq_ignore_ascii_case(&normalized))
            .or_else(|| {
                Self::ALL.into_iter().find(|candidate| {
                    let candidate = candidate.code().to_ascii_lowercase();
                    candidate == base || candidate.split_once('-').is_some_and(|(language, _)| language == base)
                })
            })
    }
}

/// The language the menu is drawn in now.
static LANGUAGE: AtomicU8 = AtomicU8::new(Language::English as u8);
/// The language the run started in; `u8::MAX` until [`init`] sets it.
static START: AtomicU8 = AtomicU8::new(u8::MAX);

fn from_u8(v: u8) -> Language {
    Language::ALL.get(usize::from(v)).copied().unwrap_or(Language::English)
}

/// The language the menu is drawn in now.
#[must_use]
pub fn language() -> Language {
    from_u8(LANGUAGE.load(Ordering::Relaxed))
}

/// The language the run started in (English when [`init`] was not called).
#[must_use]
pub fn start_language() -> Language {
    match START.load(Ordering::Relaxed) {
        u8::MAX => Language::English,
        v => from_u8(v),
    }
}

/// Changes the menu's language (the F1 menu's picker).
pub fn set_language(language: Language) {
    LANGUAGE.store(language as u8, Ordering::Relaxed);
}

/// The start of a run: the language named by `VICTORY_LANGUAGE` (or the menu's
/// saved setting), else English. Also what the menu's picker calls "the run's
/// start" for its changed mark.
pub fn init(from: Option<&str>) {
    let language = from.and_then(Language::parse).unwrap_or(Language::English);
    START.store(language as u8, Ordering::Relaxed);
    LANGUAGE.store(language as u8, Ordering::Relaxed);
}

/// A table of texts: the key is the English sentence's name (`controls.restore`).
type Table = HashMap<&'static str, &'static str>;

fn parse(text: &'static str) -> Table {
    let parsed: toml::Table = toml::from_str(text).expect("an embedded locale is valid TOML");
    parsed
        .into_iter()
        .map(|(key, value)| {
            let key: &'static str = Box::leak(key.into_boxed_str());
            let value: &'static str = Box::leak(value.as_str().unwrap_or_default().to_owned().into_boxed_str());
            (key, value)
        })
        .collect()
}

fn tables() -> &'static [Table; 11] {
    static TABLES: OnceLock<[Table; 11]> = OnceLock::new();
    TABLES.get_or_init(|| {
        let sources = [
            include_str!("../locales/en.toml"),
            include_str!("../locales/de.toml"),
            include_str!("../locales/es.toml"),
            include_str!("../locales/fr.toml"),
            include_str!("../locales/it.toml"),
            include_str!("../locales/pl.toml"),
            include_str!("../locales/pt-BR.toml"),
            include_str!("../locales/ru.toml"),
            include_str!("../locales/tr.toml"),
            include_str!("../locales/zh-CN.toml"),
            include_str!("../locales/zh-TW.toml"),
        ];
        sources.map(parse)
    })
}

/// The text `key` names in the menu's language, English when that language has
/// none for it, and the key itself when English has none either (a typo is
/// then visible in the menu instead of blank).
#[must_use]
pub fn text(key: &'static str) -> &'static str {
    let tables = tables();
    tables[language() as usize]
        .get(key)
        .or_else(|| tables[Language::English as usize].get(key))
        .copied()
        .unwrap_or(key)
}

/// [`text`] with `{0}`, `{1}`… filled in (the order of `args` is the number).
#[must_use]
pub fn format(key: &'static str, args: &[&str]) -> String {
    let mut out = text(key).to_owned();
    for (number, arg) in args.iter().enumerate() {
        out = out.replace(&format!("{{{number}}}"), arg);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `{n}` placeholders a text has, in the order they appear.
    fn placeholders(text: &str) -> Vec<u32> {
        let mut found = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            let Some(close) = rest[open..].find('}') else { break };
            let inside = &rest[open + 1..open + close];
            if let Ok(number) = inside.parse() {
                found.push(number);
            }
            rest = &rest[open + close + 1..];
        }
        found
    }

    #[test]
    fn every_locale_has_every_english_key_with_its_placeholders() {
        let tables = tables();
        let english = &tables[Language::English as usize];
        assert!(english.len() >= 50, "only {} English texts", english.len());
        for language in Language::ALL {
            let table = &tables[language as usize];
            for (key, text) in english {
                let translated = table
                    .get(key)
                    .unwrap_or_else(|| panic!("{} has no text for {key}", language.code()));
                assert!(!translated.trim().is_empty(), "{}: {key} is empty", language.code());
                assert_eq!(
                    placeholders(translated),
                    placeholders(text),
                    "{}: {key} has different placeholders",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn languages_are_parsed_from_their_codes() {
        assert_eq!(Language::parse("en"), Some(Language::English));
        assert_eq!(Language::parse("DE"), Some(Language::German));
        assert_eq!(Language::parse("pt-br"), Some(Language::PortugueseBrazil));
        assert_eq!(Language::parse("pt_BR"), Some(Language::PortugueseBrazil));
        assert_eq!(Language::parse("fr-FR"), Some(Language::French));
        assert_eq!(Language::parse("zh-CN"), Some(Language::ChineseSimplified));
        assert_eq!(Language::parse("zh-TW"), Some(Language::ChineseTraditional));
        assert_eq!(Language::parse("zh"), Some(Language::ChineseSimplified));
        assert_eq!(Language::parse("klingon"), None);
        assert_eq!(Language::parse(""), None);
    }

    #[test]
    fn switching_the_language_switches_the_texts() {
        let _guard = LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        init(Some("en"));
        assert_eq!(text("controls.state.unbound"), "Unbound");
        assert_eq!(format("controls.bound", &["Sprint", "Shift"]), "Sprint: Shift");
        init(Some("de"));
        assert_eq!(text("controls.state.unbound"), "Nicht belegt");
        assert_eq!(format("controls.bound", &["Sprint", "Shift"]), "Sprint: Shift");
        // A text a language has none for falls back to English; an unknown key
        // shows itself.
        assert_eq!(text("controls.unknown.key"), "controls.unknown.key");
        // The run's start is what the menu's picker marks against.
        assert_eq!(start_language(), Language::German);
        set_language(Language::English);
        assert_eq!(language(), Language::English);
        assert_eq!(start_language(), Language::German);
        init(None);
        assert_eq!((language(), start_language()), (Language::English, Language::English));
    }

    static LANGUAGE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
}
