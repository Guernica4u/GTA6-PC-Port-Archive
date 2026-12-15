"""Unit tests for GNU gettext i18n scaffolding."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.i18n import _, ngettext, setup_translations


class I18nTests(unittest.TestCase):
    def test_fallback_translations_preserve_english_strings(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            setup_translations(Path(tmp), languages=["nl_NL", "de_DE"])
            self.assertEqual(_("Play & Status"), "Play & Status")
            self.assertEqual(ngettext("%d slot", "%d slots", 1), "%d slot")
            self.assertEqual(ngettext("%d slot", "%d slots", 3), "%d slots")


if __name__ == "__main__":
    unittest.main()
