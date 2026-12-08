"""Unit tests for non-destructive `run.conf` parsing, editing, presets, and git-pull survival."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.run_conf import (
    RunConfDocument,
    apply_edits,
    parse_conf_values,
    parse_defaults,
)

REPO_ROOT = Path(__file__).resolve().parents[2]


class RunConfTests(unittest.TestCase):
    def test_parses_real_run_conf_default(self) -> None:
        defs_text = (REPO_ROOT / "run.conf.default").read_text(encoding="utf-8")
        defs = parse_defaults(defs_text)
        names = [d.name for d in defs]
        self.assertGreaterEqual(len(defs), 45)
        self.assertIn("VICTORY_PRESET", names)
        self.assertIn("VICTORY_FSR", names)
        self.assertIn("VICTORY_BVH_BUILDER", names)
        self.assertIn("VICTORY_CROSS_QUEUE_JOIN", names)
        self.assertIn("KEEP_FREE", names)

        fsr = next(d for d in defs if d.name == "VICTORY_FSR")
        self.assertEqual(fsr.choices, ("quality", "balanced", "performance"))
        self.assertEqual(fsr.group, "Graphics")

        bvh = next(d for d in defs if d.name == "VICTORY_BVH_BUILDER")
        self.assertEqual(bvh.choices, ("0", "1"))
        self.assertEqual(bvh.default, "1")

    def test_load_never_modifies_existing_run_conf(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            (repo / "run.conf.default").write_text(
                (REPO_ROOT / "run.conf.default").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            original = (
                "# My custom header comment\n"
                "GAME='/mnt/games/My GTA Dump'\n"
                "CUSTOM_USER_VAR=keep_me\n"
                "VICTORY_FSR=quality  # inline note\n"
                "VICTORY_BVH_BUILDER=0\n"
            )
            conf_path = repo / "run.conf"
            conf_path.write_text(original, encoding="utf-8")

            doc = RunConfDocument.load(repo)
            self.assertEqual(doc.explicit["GAME"], "/mnt/games/My GTA Dump")
            self.assertEqual(doc.explicit["CUSTOM_USER_VAR"], "keep_me")
            self.assertEqual(doc.explicit["VICTORY_FSR"], "quality")
            self.assertEqual(doc.explicit["VICTORY_BVH_BUILDER"], "0")
            # Reading must leave disk byte-for-byte untouched.
            self.assertEqual(conf_path.read_text(encoding="utf-8"), original)

            # Saving an empty or identical diff must NOT write the file.
            wrote = doc.save_changes({"VICTORY_FSR": "quality", "VICTORY_BVH_BUILDER": "0"})
            self.assertFalse(wrote)
            self.assertEqual(conf_path.read_text(encoding="utf-8"), original)

    def test_edit_preserves_comments_unknown_keys_and_ordering(self) -> None:
        original = (
            "# Personal config\n"
            "\n"
            "GAME=/home/user/Games/GTA6\n"
            "UNKNOWN_CUSTOM_FLAG=hello_world\n"
            "export LSFGVK_PROFILE=myprofile\n"
            "#VICTORY_SKIP_INTRO=1\n"
            "VICTORY_FSR=quality\n"
            "VICTORY_BVH_BUILDER=0\n"
        )
        updated = apply_edits(
            original,
            {
                "VICTORY_FSR": "balanced",  # update in place
                "VICTORY_SKIP_INTRO": "1",  # uncomment in place
                "VICTORY_BVH_BUILDER": None,  # comment out
                "VICTORY_CROSS_QUEUE_JOIN": "0",  # append new
            },
        )
        lines = updated.splitlines()
        self.assertEqual(lines[0], "# Personal config")
        self.assertEqual(lines[2], "GAME=/home/user/Games/GTA6")
        self.assertEqual(lines[3], "UNKNOWN_CUSTOM_FLAG=hello_world")
        self.assertEqual(lines[4], "export LSFGVK_PROFILE=myprofile")
        self.assertEqual(lines[5], "VICTORY_SKIP_INTRO=1")
        self.assertEqual(lines[6], "VICTORY_FSR=balanced")
        self.assertEqual(lines[7], "#VICTORY_BVH_BUILDER=0")
        self.assertEqual(lines[8], "VICTORY_CROSS_QUEUE_JOIN=0")

        parsed = parse_conf_values(updated)
        self.assertEqual(parsed["UNKNOWN_CUSTOM_FLAG"], "hello_world")
        self.assertEqual(parsed["LSFGVK_PROFILE"], "myprofile")
        self.assertEqual(parsed["VICTORY_FSR"], "balanced")
        self.assertEqual(parsed["VICTORY_SKIP_INTRO"], "1")
        self.assertNotIn("VICTORY_BVH_BUILDER", parsed)
        self.assertEqual(parsed["VICTORY_CROSS_QUEUE_JOIN"], "0")

    def test_simulated_git_pull_adding_new_defaults_keeps_user_conf_intact(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            defs_file = repo / "run.conf.default"
            defs_file.write_text(
                "# group: Graphics\n# label: Ray tracing\nVICTORY_BVH_BUILDER=1\n",
                encoding="utf-8",
            )
            user_conf = (
                "# Untouched user settings\n"
                "GAME=/data/dump\n"
                "VICTORY_BVH_BUILDER=0\n"
                "VICTORY_MY_EXPERIMENTAL=42\n"
            )
            (repo / "run.conf").write_text(user_conf, encoding="utf-8")

            # Simulate git pull updating run.conf.default with a brand-new setting.
            defs_file.write_text(
                "# group: Graphics\n# label: Ray tracing\nVICTORY_BVH_BUILDER=1\n\n"
                "# New upstream setting\n# label: New Future Feature\nVICTORY_FUTURE_FEATURE=0\n",
                encoding="utf-8",
            )
            reloaded = RunConfDocument.load(repo)
            self.assertEqual((repo / "run.conf").read_text(encoding="utf-8"), user_conf)
            self.assertEqual(reloaded.explicit["VICTORY_BVH_BUILDER"], "0")
            self.assertEqual(reloaded.explicit["VICTORY_MY_EXPERIMENTAL"], "42")
            self.assertIn("VICTORY_FUTURE_FEATURE", [d.name for d in reloaded.defaults])

    def test_presets_layer_under_explicit_run_conf(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            (repo / "run.conf.default").write_text(
                (REPO_ROOT / "run.conf.default").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            presets_dir = repo / "presets"
            presets_dir.mkdir()
            (presets_dir / "high.conf").write_text(
                "VICTORY_FSR=quality\nVICTORY_LOD_SCALE=0.5\nVICTORY_BVH_BUILDER=0\n",
                encoding="utf-8",
            )
            (repo / "run.conf").write_text(
                "VICTORY_PRESET=high\nVICTORY_FSR=balanced\n",
                encoding="utf-8",
            )
            doc = RunConfDocument.load(repo)
            self.assertEqual(doc.effective_value("VICTORY_FSR"), ("balanced", "explicit"))
            self.assertEqual(doc.effective_value("VICTORY_LOD_SCALE"), ("0.5", "preset:high"))
            self.assertEqual(doc.effective_value("CONSOLE"), ("series-x", "default"))

    def test_shell_quoting_for_game_paths_with_spaces(self) -> None:
        updated = apply_edits("", {"GAME": "/home/tim/My Games/GTA VI"})
        self.assertEqual(parse_conf_values(updated)["GAME"], "/home/tim/My Games/GTA VI")

    def test_real_presets_match_run_conf_default_choices(self) -> None:
        doc = RunConfDocument.load(REPO_ROOT)
        defs_by_name = {d.name: d for d in doc.defaults}
        preset_def = defs_by_name["VICTORY_PRESET"]
        self.assertEqual(sorted(doc.presets.keys()), sorted(preset_def.choices))
        for preset_name, values in doc.presets.items():
            self.assertTrue(values, f"preset {preset_name} is empty")
            for key, val in values.items():
                self.assertIn(key, defs_by_name, f"{preset_name}.conf sets unknown key {key}")
                sdef = defs_by_name[key]
                if sdef.choices:
                    self.assertIn(
                        val,
                        sdef.choices,
                        f"{preset_name}.conf sets {key}={val!r}, not in choices {sdef.choices}",
                    )


if __name__ == "__main__":
    unittest.main()
