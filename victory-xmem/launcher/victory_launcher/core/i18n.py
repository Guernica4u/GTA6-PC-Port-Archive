"""GNU gettext internationalization (i18n) scaffolding for Xmemlauncher.

Pure stdlib (zero GTK dependencies). Installs a `xmemlauncher` gettext domain
that gracefully falls back to English source strings when no compiled `.mo`
catalog exists for the user's locale.
"""

from __future__ import annotations

import gettext
from pathlib import Path

DOMAIN = "xmemlauncher"

_translator: gettext.NullTranslations = gettext.NullTranslations()


def default_locale_dir() -> Path:
    """Resolve the compiled locale directory (Flatpak `/app/share/locale` or repo `launcher/data/locale`)."""
    flatpak_locale = Path("/app/share/locale")
    if flatpak_locale.is_dir():
        return flatpak_locale
    return Path(__file__).resolve().parents[2] / "data" / "locale"


def setup_translations(
    locale_dir: Path | None = None,
    *,
    languages: list[str] | None = None,
) -> gettext.NullTranslations:
    """Load the `xmemlauncher` gettext catalog for `languages` (falling back safely to English)."""
    global _translator
    target_dir = locale_dir or default_locale_dir()
    _translator = gettext.translation(
        DOMAIN,
        localedir=str(target_dir),
        languages=languages,
        fallback=True,
    )
    return _translator


def _(message: str) -> str:
    """Translate a singular UI string."""
    return _translator.gettext(message)


def ngettext(singular: str, plural: str, n: int) -> str:
    """Translate a pluralized UI string."""
    return _translator.ngettext(singular, plural, n)
