"""Unit tests for the host-side QAM local file-IPC daemon (`overlay_ipc.py`)."""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path

from victory_launcher.core import saves as saves_core
from victory_launcher.core.overlay_ipc import (
    OverlayIpcDaemon,
    extract_primary_hotkey,
    mangoapp_config_file,
    mangoapp_is_enabled,
    mangoapp_set_enabled,
    parse_pactl_sinks,
    probe_steam_overlay_state,
    set_mod_config_value,
)


def _make_fake_repo(root: Path) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    (root / "run.sh").write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
    (root / "run.conf.default").write_text("VICTORY_OUTPUT=2560x1440\n", encoding="utf-8")
    (root / "local" / "mods").mkdir(parents=True, exist_ok=True)
    # Seed a valid versioned save container so Wave 2 create_backup() succeeds.
    saves_dir = saves_core.resolve_saves_dir(root)
    cname = saves_core.canonical_container_dirname("SGTA60000")
    save_v0 = saves_dir / cname / "v1"
    save_v0.mkdir(parents=True, exist_ok=True)
    (save_v0 / "manifest").write_bytes(
        saves_core.encode_manifest_bytes("SGTA60000", "Story Slot 1", ["blob0"])
    )
    (save_v0 / "blob0").write_bytes(b"SGTA6-TEST-SAVE-DATA")
    return root


class OverlayIpcHelperTests(unittest.TestCase):
    def test_extract_primary_hotkey_handles_mod_controls_strings(self) -> None:
        self.assertEqual(extract_primary_hotkey("Press F4 or Insert in-game"), "F4")
        self.assertEqual(extract_primary_hotkey("Press F7 on keyboard (or RB + D-pad Left)"), "F7")
        self.assertEqual(extract_primary_hotkey("Press Delete in-game to open DriveLab"), "Delete")
        self.assertEqual(extract_primary_hotkey("Ctrl+Shift+F8 toggles restoration"), "Ctrl+Shift+F8")
        self.assertEqual(extract_primary_hotkey("Automatic on load."), "")

    def test_parse_pactl_sinks_filters_and_labels(self) -> None:
        raw = (
            "41\talsa_output.pci-0000_0c_00.1.hdmi-stereo\tPipeWire\ts32le 2ch 48000Hz\tRUNNING\n"
            "42\tbluez_output.AA_BB.a2dp-sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n"
        )
        sinks = parse_pactl_sinks(raw)
        self.assertEqual(len(sinks), 2)
        self.assertEqual(sinks[0]["name"], "alsa_output.pci-0000_0c_00.1.hdmi-stereo")
        self.assertEqual(sinks[0]["label"], "hdmi stereo")
        self.assertEqual(sinks[1]["name"], "bluez_output.AA_BB.a2dp-sink")

    def test_mangoapp_in_place_rewrite_preserves_inode(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cfg = Path(tmp) / "mangohud.conf"
            cfg.write_text("no_display\n", encoding="utf-8")
            inode_before = cfg.stat().st_ino

            found = mangoapp_config_file({"MANGOHUD_CONFIGFILE": str(cfg)})
            self.assertEqual(found, cfg)
            self.assertFalse(mangoapp_is_enabled(cfg))

            self.assertTrue(mangoapp_set_enabled(cfg, True))
            self.assertEqual(cfg.stat().st_ino, inode_before)
            self.assertEqual(cfg.read_text(encoding="utf-8"), "preset=2\n")
            self.assertTrue(mangoapp_is_enabled(cfg))

            self.assertTrue(mangoapp_set_enabled(cfg, False))
            self.assertEqual(cfg.stat().st_ino, inode_before)
            self.assertEqual(cfg.read_text(encoding="utf-8"), "no_display\n")

    def test_set_mod_config_value_edits_ini_and_json_and_blocks_traversal(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            mods_root = Path(tmp) / "mods"
            (mods_root / "vise").mkdir(parents=True)
            ini_file = mods_root / "vise" / "vise.ini"
            ini_file.write_text(
                "# user comment\n[overlay]\nenable_overlay = true\nother = 1\n",
                encoding="utf-8",
            )
            json_file = mods_root / "vise" / "settings.json"
            json_file.write_text('{"god_mode": false, "scale": 1.0}\n', encoding="utf-8")

            ok, _ = set_mod_config_value(mods_root, "vise/vise.ini", "overlay", "enable_overlay", "false")
            self.assertTrue(ok)
            updated_ini = ini_file.read_text(encoding="utf-8")
            self.assertIn("# user comment\n", updated_ini)
            self.assertIn("enable_overlay = false\n", updated_ini)
            self.assertIn("other = 1\n", updated_ini)

            ok2, _ = set_mod_config_value(mods_root, "vise/settings.json", "", "god_mode", "true")
            self.assertTrue(ok2)
            self.assertTrue(json.loads(json_file.read_text(encoding="utf-8"))["god_mode"])

            bad, msg = set_mod_config_value(mods_root, "../escape.ini", "", "k", "v")
            self.assertFalse(bad)
            self.assertIn("Invalid", msg)

    def test_probe_steam_overlay_state_modes(self) -> None:
        self.assertEqual(
            probe_steam_overlay_state({"WINE_WAYLAND_STEAM_OVERLAY_LAYER": "1", "VICTORY_WINE_LD_PRELOAD": "/x/gameoverlayrenderer.so"})["mode"],
            "Wayland (GE vkroots layer)",
        )
        self.assertEqual(
            probe_steam_overlay_state({"ENABLE_VK_LAYER_VALVE_steam_overlay_1": "1"})["mode"],
            "X11 / Gamescope Steam Overlay",
        )
        self.assertEqual(
            probe_steam_overlay_state({"DISABLE_VK_LAYER_VALVE_steam_overlay_1": "1"})["mode"],
            "Disabled",
        )
        self.assertEqual(
            probe_steam_overlay_state({})["mode"],
            "Stand-alone (not via Steam)",
        )


class OverlayIpcDaemonRoundTripTests(unittest.TestCase):
    def test_daemon_publishes_host_state_and_processes_requests(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = _make_fake_repo(root / "repo")
            overlay_dir = repo / "local" / "overlay"
            mango_cfg = root / "mango.conf"
            mango_cfg.write_text("no_display\n", encoding="utf-8")

            called: list[list[str]] = []

            def fake_cmd(argv, _timeout):
                args = list(argv)
                called.append(args)
                if args[:2] == ["pactl", "get-default-sink"]:
                    return 0, "alsa_output.hdmi\n"
                if args[:3] == ["pactl", "list", "short"]:
                    return 0, "1\talsa_output.hdmi\tPipeWire\ts32le\tRUNNING\n"
                if args[:2] == ["pactl", "get-sink-volume"]:
                    return 0, "Volume: front-left: 49152 /  75% / -7.5 dB\n"
                if args[:2] == ["pactl", "get-sink-mute"]:
                    return 0, "Mute: no\n"
                if args[0] == "playerctl" and "metadata" in args:
                    return 0, "Playing\tM83\tMidnight City\n"
                if args[0] in ("pactl", "playerctl"):
                    return 0, ""
                return 127, ""

            env = {
                "MANGOHUD_CONFIGFILE": str(mango_cfg),
                "WINE_WAYLAND_STEAM_OVERLAY_LAYER": "1",
                "VICTORY_WINE_LD_PRELOAD": "/fake/ubuntu12_64/gameoverlayrenderer.so",
            }
            daemon = OverlayIpcDaemon(repo=repo, overlay_dir=overlay_dir, run_cmd=fake_cmd, environ=env)
            daemon.run_once(force_publish=True)

            host_state = json.loads((overlay_dir / "host_state.json").read_text(encoding="utf-8"))
            self.assertEqual(host_state["audio"]["volume_pct"], 75)
            self.assertEqual(host_state["audio"]["media_title"], "Midnight City")
            self.assertTrue(host_state["mangoapp"]["available"])
            self.assertFalse(host_state["mangoapp"]["enabled"])
            self.assertTrue(host_state["steam_overlay"]["wayland_layer"])

            # Enqueue 3 requests: volume change, MangoApp toggle, and atomic quick save backup.
            req_dir = overlay_dir / "requests"
            req_dir.mkdir(parents=True, exist_ok=True)
            (req_dir / "00000001-audio_set_volume.json").write_text(
                json.dumps({"schema": 1, "seq": 1, "kind": "audio_set_volume", "volume_pct": 60}),
                encoding="utf-8",
            )
            (req_dir / "00000002-mangohud_toggle.json").write_text(
                json.dumps({"schema": 1, "seq": 2, "kind": "mangohud_toggle", "enabled": True}),
                encoding="utf-8",
            )
            (req_dir / "00000003-quick_backup.json").write_text(
                json.dumps({"schema": 1, "seq": 3, "kind": "quick_backup", "reason": "qam-test"}),
                encoding="utf-8",
            )

            handled = daemon.run_once()
            self.assertEqual(handled, 3)
            self.assertEqual(list(req_dir.iterdir()), [])

            resp1 = json.loads((overlay_dir / "responses" / "00000001.json").read_text(encoding="utf-8"))
            resp2 = json.loads((overlay_dir / "responses" / "00000002.json").read_text(encoding="utf-8"))
            resp3 = json.loads((overlay_dir / "responses" / "00000003.json").read_text(encoding="utf-8"))
            self.assertTrue(resp1["ok"])
            self.assertTrue(resp2["ok"])
            self.assertTrue(resp3["ok"])
            self.assertTrue(mangoapp_is_enabled(mango_cfg))

            updated_host = json.loads((overlay_dir / "host_state.json").read_text(encoding="utf-8"))
            self.assertTrue(updated_host["mangoapp"]["enabled"])
            self.assertGreaterEqual(updated_host["saves"]["backup_count"], 1)

    def test_ini_scanner_skips_hex_hashes_and_preserves_inline_comments(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            mods_root = Path(td)
            ini = mods_root / "sample.ini"
            ini.write_text(
                "[sets]\n"
                "b1944400 = 0\n"
                "0xdeadbeef = 1\n"
                "mute_game_radio = 1  ; keep this comment\n",
                encoding="utf-8",
            )
            from victory_launcher.core.overlay_ipc import _scan_ini_or_toml_configs
            scanned = _scan_ini_or_toml_configs("m", "Mod", "sample.ini", ini)
            self.assertEqual([c["key"] for c in scanned], ["mute_game_radio"])

            ok, _ = set_mod_config_value(mods_root, "sample.ini", "sets", "mute_game_radio", "0")
            self.assertTrue(ok)
            updated = ini.read_text(encoding="utf-8")
            self.assertIn("mute_game_radio = 0  ; keep this comment", updated)
            self.assertIn("b1944400 = 0", updated)


if __name__ == "__main__":
    unittest.main()
