"""Unit tests for `native-keys.txt` parser, conflict detection, GDK mapping, and serialization."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.keybinds import (
    gdk_keyname_to_native_key,
    load_keybinds,
    normalize_key_name,
    parse_native_keys_text,
    render_native_keys_text,
    save_custom_keybinds,
)

REPO_ROOT = Path(__file__).resolve().parents[2]


class KeybindsTests(unittest.TestCase):
    def test_key_validation_and_gdk_mapping(self) -> None:
        self.assertEqual(normalize_key_name("space"), "Space")
        self.assertEqual(normalize_key_name("w"), "W")
        self.assertEqual(normalize_key_name("f10"), "F10")
        self.assertEqual(normalize_key_name("numpad8"), "Numpad8")
        self.assertEqual(normalize_key_name("leftclick"), "LeftClick")
        self.assertIsNone(normalize_key_name("F13"))
        self.assertIsNone(normalize_key_name("NotAKey"))

        self.assertEqual(gdk_keyname_to_native_key("Shift_L"), "Shift")
        self.assertEqual(gdk_keyname_to_native_key("Control_L"), "Ctrl")
        self.assertEqual(gdk_keyname_to_native_key("Escape"), "Esc")
        self.assertEqual(gdk_keyname_to_native_key("KP_5"), "Numpad5")
        self.assertEqual(gdk_keyname_to_native_key("e"), "E")

    def test_parses_real_default_native_keys_without_conflicts(self) -> None:
        default_file = REPO_ROOT / "config" / "native-keys.default.txt"
        self.assertTrue(default_file.is_file())
        doc = parse_native_keys_text(default_file.read_text(encoding="utf-8"))
        self.assertGreaterEqual(len(doc.entries), 60)
        self.assertEqual(doc.duplicate_keys, {})
        keys = {e.key: e for e in doc.entries}
        self.assertIn("W", keys)
        self.assertEqual(keys["W"].category, "Movement")
        self.assertIn("LeftClick", keys)
        self.assertEqual(keys["LeftClick"].category, "Combat")

    def test_roundtrip_rebind_conflict_detection_and_save(self) -> None:
        sample = """\
# Custom header
W = INPUT_MOVE_UP_ONLY | INPUT_FRONTEND_UP
Space = INPUT_JUMP | INPUT_FRONTEND_ACCEPT
"""
        doc = parse_native_keys_text(sample)
        self.assertEqual(len(doc.entries), 2)
        self.assertEqual(doc.duplicate_keys, {})

        # Rebinding Space -> W creates a conflict on both rows
        rendered_conflict = render_native_keys_text(doc, {1: "W"})
        conflict_doc = parse_native_keys_text(rendered_conflict)
        self.assertIn("w", conflict_doc.duplicate_keys)
        self.assertEqual(conflict_doc.duplicate_keys["w"], (0, 1))

        # Saving valid rebind writes local/native-keys.txt cleanly
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            (repo / "config").mkdir()
            (repo / "config" / "native-keys.default.txt").write_text(sample, encoding="utf-8")
            loaded = load_keybinds(repo)
            self.assertFalse(loaded.is_custom)
            dest = save_custom_keybinds(repo, loaded, {0: "ArrowUp"})
            self.assertTrue(dest.is_file())
            reloaded = load_keybinds(repo)
            self.assertTrue(reloaded.is_custom)
            self.assertEqual(reloaded.entries[0].key, "ArrowUp")
            self.assertEqual(reloaded.entries[0].default_key, "W")


if __name__ == "__main__":
    unittest.main()
