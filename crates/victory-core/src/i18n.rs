//! Language shared by the native launcher and the in-game overlay.
//! The English catalog supplies fallback text for every stable message ID.

use std::cell::Cell;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

include!(concat!(env!("OUT_DIR"), "/ui_catalog.rs"));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Language(usize);

struct Locale {
    tag: &'static str,
    name: &'static str,
    aliases: &'static [&'static str],
    windows_font: &'static str,
    overlay_fonts: &'static [&'static str],
    parent: Option<usize>,
}

impl Language {
    pub const fn name(self) -> &'static str {
        LOCALES[self.0].name
    }

    pub const fn tag(self) -> &'static str {
        LOCALES[self.0].tag
    }

    pub const fn windows_font(self) -> &'static str {
        LOCALES[self.0].windows_font
    }

    pub const fn overlay_fonts(self) -> &'static [&'static str] {
        LOCALES[self.0].overlay_fonts
    }

    /// Match BCP 47 tags and POSIX locale names, from most to least specific.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let normalized = tag.trim().split(['.', '@']).next()?.replace('_', "-");
        let mut prefix = normalized.as_str();
        loop {
            if let Some(lang) = Self::ALL.into_iter().find(|l| {
                l.tag().eq_ignore_ascii_case(prefix)
                    || LOCALES[l.0]
                        .aliases
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(prefix))
            }) {
                return Some(lang);
            }
            prefix = prefix.rsplit_once('-')?.0;
        }
    }

    /// Called by the generated plural_format! macro using the language that
    /// supplied the message, even when a translation fell back to English.
    #[doc(hidden)]
    pub fn plural_category(
        self,
        count: impl TryInto<intl_pluralrules::operands::PluralOperands>,
    ) -> &'static str {
        use intl_pluralrules::{PluralCategory, PluralRuleType, PluralRules};
        static RULES: [OnceLock<Option<PluralRules>>; Language::ALL.len()] =
            [const { OnceLock::new() }; Language::ALL.len()];
        let rules = RULES[self.0].get_or_init(|| {
            std::iter::successors(Some(self.tag()), |tag| {
                tag.rsplit_once('-').map(|(parent, _)| parent)
            })
            .find_map(|tag| {
                let id = tag.parse::<unic_langid::LanguageIdentifier>().ok()?;
                PluralRules::create(id, PluralRuleType::CARDINAL).ok()
            })
        });
        match rules.as_ref().and_then(|r| r.select(count).ok()) {
            Some(PluralCategory::ZERO) => "zero",
            Some(PluralCategory::ONE) => "one",
            Some(PluralCategory::TWO) => "two",
            Some(PluralCategory::FEW) => "few",
            Some(PluralCategory::MANY) => "many",
            _ => "other",
        }
    }

    fn fallback(self) -> Option<Self> {
        if self == Self::English {
            return None;
        }
        Some(LOCALES[self.0].parent.map(Self).unwrap_or(Self::English))
    }
}

fn label(lang: Language, id: &str) -> &str {
    std::iter::successors(Some(lang), |l| l.fallback())
        .find_map(|l| lookup_text(l, id))
        .unwrap_or(id)
}

fn contextual_label<'a>(lang: Language, context: &str, source: &'a str) -> &'a str {
    std::iter::successors(Some(lang), |l| l.fallback())
        .find_map(|l| lookup_context(l, context, source))
        .unwrap_or(source)
}

#[cfg(windows)]
fn system_language() -> Language {
    use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let mut count = 0;
    let mut size = 0;
    // SAFETY: With a null buffer and zero size Windows reports the required
    // number of UTF-16 code units, including all null terminators.
    if unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            std::ptr::null_mut(),
            &mut size,
        )
    } == 0
        || size == 0
    {
        return Language::English;
    }
    let mut names = vec![0u16; size as usize];
    // SAFETY: The buffer contains exactly the requested number of writable units.
    if unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, names.as_mut_ptr(), &mut size)
    } == 0
    {
        return Language::English;
    }
    names
        .split(|c| *c == 0)
        .take_while(|tag| !tag.is_empty())
        .find_map(|tag| Language::from_tag(&String::from_utf16_lossy(tag)))
        .unwrap_or(Language::English)
}

#[cfg(not(windows))]
fn system_language() -> Language {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .and_then(|tag| Language::from_tag(&tag))
        .unwrap_or(Language::English)
}

fn preference_file() -> Option<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    #[cfg(not(windows))]
    let root = root
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    Some(root?.join("revictory").join("ui-language.txt"))
}

fn load(path: Option<&Path>, default: impl FnOnce() -> Language) -> Language {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|tag| Language::from_tag(&tag))
        .unwrap_or_else(default)
}

fn save(path: &Path, choice: Language) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing preferences directory"))?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(file, "{}", choice.tag())?;
    file.persist(path)?;
    Ok(())
}

fn active() -> &'static AtomicUsize {
    static ACTIVE: OnceLock<AtomicUsize> = OnceLock::new();
    ACTIVE.get_or_init(|| AtomicUsize::new(load(preference_file().as_deref(), system_language).0))
}

thread_local! {
    static OVERRIDE: Cell<Option<Language>> = const { Cell::new(None) };
}

/// The current UI language. Drawing frames never needs to read a file after startup.
pub fn language() -> Language {
    OVERRIDE
        .get()
        .unwrap_or_else(|| Language(active().load(Relaxed)))
}

pub fn tr(id: &str) -> &str {
    label(language(), id)
}

/// Translate a source label with a specific meaning, e.g. "Clear" in a weather list.
pub fn tr_in<'a>(context: &str, source: &'a str) -> &'a str {
    contextual_label(language(), context, source)
}

/// A UI message kept between frames. Labels and formatted messages follow the
/// current language even if the user changes it after the event occurred.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Message {
    Label(&'static str),
    Contextual(&'static str, String),
    Verbatim(String),
    Formatted(Box<[String; Language::ALL.len()]>),
}

impl Message {
    pub fn context(context: &'static str, source: impl Into<String>) -> Self {
        Self::Contextual(context, source.into())
    }

    /// Snapshot only the formatting of an event, once per supported language.
    /// Read counters and perform the actual operation before calling this.
    pub fn new(format: impl Fn() -> String) -> Self {
        Self::Formatted(Box::new(
            Language::ALL.map(|lang| with_language(lang, &format)),
        ))
    }

    pub fn as_str(&self) -> &str {
        self.in_language(language())
    }

    pub fn in_language(&self, lang: Language) -> &str {
        match self {
            Self::Label(source) => label(lang, source),
            Self::Contextual(context, source) => contextual_label(lang, context, source),
            Self::Verbatim(value) => value,
            Self::Formatted(values) => &values[lang.0],
        }
    }
}

impl Default for Message {
    fn default() -> Self {
        Self::Label("")
    }
}

impl From<&'static str> for Message {
    fn from(source: &'static str) -> Self {
        Self::Label(source)
    }
}

impl From<String> for Message {
    fn from(value: String) -> Self {
        Self::Verbatim(value)
    }
}

impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Store the text of an event for later display. Arguments must be pure values.
#[macro_export]
macro_rules! message_format {
    ($($arg:tt)+) => {
        $crate::i18n::Message::new(|| $crate::ui_format!($($arg)+))
    };
}

/// Apply the choice immediately. An error means it could not be kept for future runs.
pub fn set_language(choice: Language) -> io::Result<()> {
    active().store(choice.0, Relaxed);
    let path =
        preference_file().ok_or_else(|| io::Error::other("missing preferences directory"))?;
    save(&path, choice)
}

/// Refresh when returning to the launcher after a child process has changed the language.
pub fn reload_language() -> Language {
    let current = load(preference_file().as_deref(), system_language);
    active().store(current.0, Relaxed);
    current
}

/// Render or test one language on this thread, independently of the user's preference.
pub fn with_language<R>(choice: Language, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Language>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OVERRIDE.set(self.0);
        }
    }
    let _restore = Restore(OVERRIDE.replace(Some(choice)));
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_languages_and_aliases_resolve_from_os_locale_names() {
        for lang in Language::ALL {
            assert_eq!(Language::from_tag(lang.tag()), Some(lang));
            for alias in LOCALES[lang.0].aliases {
                assert_eq!(Language::from_tag(alias), Some(lang));
            }
        }
        assert_eq!(Language::from_tag("EN.UTF-8"), Some(Language::English));
        assert_eq!(
            Language::from_tag("zh_cn.UTF-8"),
            Some(Language::SimplifiedChinese)
        );
        assert_eq!(Language::from_tag(""), None);
    }

    #[test]
    fn shares_preferences_and_recovers_from_unknown_tags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revictory/ui-language.txt");
        let read = || load(Some(&path), || Language::English);
        assert_eq!(read(), Language::English);
        save(&path, Language::SimplifiedChinese).unwrap();
        assert_eq!(read(), Language::SimplifiedChinese);
        save(&path, Language::English).unwrap();
        assert_eq!(
            load(Some(&path), || Language::SimplifiedChinese),
            Language::English
        );
        std::fs::write(&path, "unsupported").unwrap();
        assert_eq!(read(), Language::English);
    }

    #[test]
    fn language_scopes_nest_and_leave_unknown_labels_alone() {
        with_language(Language::English, || {
            with_language(Language::SimplifiedChinese, || {
                assert_eq!(language(), Language::SimplifiedChinese);
                assert_eq!(tr("launcher.language"), "语言");
                assert_eq!(tr("overlay.clear"), "清除");
                assert_eq!(tr("Clear"), "Clear");
                assert_eq!(tr_in("weather", "Clear"), "晴朗");
                assert_eq!(tr_in("vehicle", "Clear"), "Clear");
                assert_eq!(tr("new upstream label"), "new upstream label");
            });
            assert_eq!(language(), Language::English);
            assert_eq!(tr("launcher.language"), "Language");
            assert_eq!(tr_in("weather", "Clear"), "Clear");
        });
    }

    #[test]
    fn stored_messages_follow_the_reader_and_keep_user_values_verbatim() {
        let status = with_language(Language::English, || {
            Message::new(|| format!("{} (2)", tr("launcher.language")))
        });
        let name = Message::from("Clear".to_owned());
        for (lang, expected) in [
            (Language::SimplifiedChinese, "语言 (2)"),
            (Language::English, "Language (2)"),
        ] {
            with_language(lang, || {
                assert_eq!(status.as_str(), expected);
                assert_eq!(name.as_str(), "Clear");
            });
        }
    }
}
