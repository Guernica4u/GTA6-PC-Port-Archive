"""Unit tests for pure-Python save inspection, atomic backups, profiles, import, and sync."""

from __future__ import annotations

import json
import os
import tarfile
import tempfile
import time
import unittest
import zipfile
from pathlib import Path
from unittest import mock

from victory_launcher.core.saves import (
    BACKUP_RECORD_NAME,
    BACKUP_V1_PREFIX,
    DEFAULT_PROFILE_ID,
    DEFAULT_SCID,
    TITLE_ID,
    canonical_container_dirname,
    check_sync_folder,
    create_backup,
    create_save_profile,
    delete_backup,
    delete_save_profile,
    discover_external_save_sources,
    encode_manifest_bytes,
    execute_save_import,
    fnv1a_64,
    inspect_saves,
    list_backups,
    list_save_profiles,
    parse_manifest_bytes,
    preview_save_import,
    prune_backups,
    push_saves_to_sync_folder,
    restore_backup,
    switch_save_profile,
)


def _write_versioned_container(
    saves_root: Path,
    name: str,
    display: str,
    payload: bytes = b"save-bytes-v1",
    *,
    version: int = 1,
    mtime: float | None = None,
    profile: str = DEFAULT_PROFILE_ID,
    scid: str = DEFAULT_SCID,
) -> Path:
    cdir = saves_root / profile / scid / canonical_container_dirname(name)
    vdir = cdir / f"v{version}"
    vdir.mkdir(parents=True, exist_ok=True)
    mfile = vdir / "manifest"
    bfile = vdir / "0"
    mfile.write_bytes(encode_manifest_bytes(name, display, ["data"]))
    bfile.write_bytes(payload)
    if mtime is not None:
        os.utime(mfile, (mtime, mtime))
        os.utime(bfile, (mtime, mtime))
    return cdir


class SavesCoreTests(unittest.TestCase):
    def test_manifest_and_slot_inspection_with_fallback_and_legacy_precedence(self) -> None:
        raw = encode_manifest_bytes("SARC0000", "Welcome to Vice City", ["blob0", "blob1"])
        parsed = parse_manifest_bytes(raw)
        self.assertEqual(parsed, ("SARC0000", "Welcome to Vice City", ("blob0", "blob1")))
        self.assertIsNone(parse_manifest_bytes(b"\x04\x00"))
        # FNV-1a determinism check
        self.assertEqual(len(f"{fnv1a_64(b'SARC0000'):016x}"), 16)

        with tempfile.TemporaryDirectory() as tmp:
            saves = Path(tmp) / TITLE_ID / "saves"
            # Versioned slot 0 with valid v1 and torn v2 -> falls back cleanly to v1
            c0 = _write_versioned_container(saves, "SARC0000", "Prologue Complete", b"slot0-v1", version=1)
            torn_v2 = c0 / "v2"
            torn_v2.mkdir()
            (torn_v2 / "manifest").write_bytes(b"corrupt")
            # Also create a legacy SARC0000 folder that must be ignored because versioned exists
            leg0 = saves / DEFAULT_PROFILE_ID / DEFAULT_SCID / "SARC0000"
            leg0.mkdir(parents=True)
            (leg0 / "0").write_bytes(b"legacy-old")
            # Legacy-only slot 2
            leg2 = saves / DEFAULT_PROFILE_ID / DEFAULT_SCID / "SARC0002"
            leg2.mkdir(parents=True)
            (leg2 / ".display").write_text("Legacy Mission\n", encoding="utf-8")
            (leg2 / "0").write_bytes(b"legacy-slot2")
            # Non-story Player profile container
            _write_versioned_container(saves, "Player", "Settings", b"player-cfg", version=1)
            # Corrupt-only slot 3 (only torn v1)
            c3 = saves / DEFAULT_PROFILE_ID / DEFAULT_SCID / canonical_container_dirname("SARC0003") / "v1"
            c3.mkdir(parents=True)
            (c3 / "manifest").write_bytes(encode_manifest_bytes("SARC0003", "Missing Blob", ["data"]))

            inv = inspect_saves(saves)
            self.assertTrue(inv.exists)
            self.assertEqual(inv.readable_slot_count, 2)
            self.assertEqual(inv.other_containers, ("Player",))
            self.assertEqual(inv.corrupt_containers, ("SARC0003",))

            by_name = {s.container_name: s for s in inv.slots}
            self.assertEqual(by_name["SARC0000"].integrity, "fallback")
            self.assertEqual(by_name["SARC0000"].display_name, "Prologue Complete")
            self.assertEqual(by_name["SARC0000"].friendly_slot_label, "Autosave (Slot 0)")
            self.assertEqual(by_name["SARC0002"].is_legacy, True)
            self.assertEqual(by_name["SARC0002"].display_name, "Legacy Mission")
            self.assertEqual(by_name["SARC0003"].integrity, "corrupt")

    def test_backup_retention_and_atomic_restore_with_rollback(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            title_dir = Path(tmp) / TITLE_ID
            saves = title_dir / "saves"
            _write_versioned_container(saves, "SARC0000", "Mission Alpha", b"alpha-data")
            _write_versioned_container(saves, "Player", "Profile", b"profile-data")

            # Create backup 1
            res1 = create_backup(title_dir, reason="Manual backup", note="Before mod", source_commit="abc1234")
            self.assertTrue(res1.ok)
            assert res1.backup is not None
            self.assertEqual(res1.backup.slots, 1)
            self.assertEqual(res1.backup.note, "Before mod")

            # Mutate active save to Mission Beta
            _write_versioned_container(saves, "SARC0000", "Mission Beta", b"beta-data", version=2)
            self.assertEqual(inspect_saves(saves).slots[0].display_name, "Mission Beta")

            # Test rollback if the second os.replace (placing staged into active) fails!
            real_replace = os.replace
            calls = {"n": 0}

            def _fail_second_swap(src, dst):
                if Path(dst) == saves and Path(src).parent.name.startswith(".saves-restore-stage-"):
                    calls["n"] += 1
                    raise OSError("Simulated disk rename error")
                return real_replace(src, dst)

            with mock.patch("victory_launcher.core.saves.os.replace", side_effect=_fail_second_swap):
                fail_res = restore_backup(title_dir, res1.backup.backup_id)
            self.assertFalse(fail_res.ok)
            self.assertIn("rolled back", fail_res.message.lower())
            self.assertEqual(calls["n"], 1)
            # Active save must STILL be intact Mission Beta!
            self.assertEqual(inspect_saves(saves).slots[0].display_name, "Mission Beta")

            # Now real restore succeeds and creates an undo backup
            ok_res = restore_backup(title_dir, res1.backup.backup_id)
            self.assertTrue(ok_res.ok, ok_res.message)
            self.assertTrue(ok_res.undo_backup_id.startswith(BACKUP_V1_PREFIX))
            self.assertEqual(inspect_saves(saves).slots[0].display_name, "Mission Alpha")

            # Undo restores Mission Beta cleanly!
            undo_res = restore_backup(title_dir, ok_res.undo_backup_id)
            self.assertTrue(undo_res.ok, undo_res.message)
            self.assertEqual(inspect_saves(saves).slots[0].display_name, "Mission Beta")

            # Retention: create 12 old managed backups + 1 legacy + 1 with extra file + 1 recent (<24h)
            now = 2_000_000_000.0
            day = 86400.0
            for idx in range(12):
                ts = int((now - 5 * day + idx * 10) * 1e9)
                bid = f"{BACKUP_V1_PREFIX}{ts}"
                bdir = title_dir / bid
                (bdir / "saves").mkdir(parents=True)
                (bdir / BACKUP_RECORD_NAME).write_text(
                    json.dumps({"id": bid, "reason": "Old", "slots": 0, "created": ts // 10**9}),
                    encoding="utf-8",
                )
            # Add extra user file to the oldest one so prune skips it
            oldest_bid = sorted(p.name for p in title_dir.iterdir() if p.name.startswith(BACKUP_V1_PREFIX))[0]
            (title_dir / oldest_bid / "keep-me.txt").write_text("user note", encoding="utf-8")
            # Add legacy dir
            legacy_dir = title_dir / "saves-backup-123456"
            legacy_dir.mkdir()
            # Add recent (<24h) backup
            recent_ns = int((now - 3600) * 1e9)
            recent_bid = f"{BACKUP_V1_PREFIX}{recent_ns}"
            (title_dir / recent_bid / "saves").mkdir(parents=True)
            (title_dir / recent_bid / BACKUP_RECORD_NAME).write_text(
                json.dumps({"id": recent_bid, "reason": "Recent", "slots": 0, "created": recent_ns // 10**9}),
                encoding="utf-8",
            )

            removed = prune_backups(title_dir, now_ts=now, keep=10)
            self.assertGreater(len(removed), 0)
            self.assertTrue((title_dir / oldest_bid).exists())
            self.assertTrue(legacy_dir.exists())
            self.assertTrue((title_dir / recent_bid).exists())

            # Delete managed backup works, legacy is refused
            ok_del, _ = delete_backup(title_dir, recent_bid)
            self.assertTrue(ok_del)
            bad_del, _ = delete_backup(title_dir, "saves-backup-123456")
            self.assertFalse(bad_del)

    def test_restore_from_backup_saves_sh_tar_gz_archive(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "repo"
            title_dir = repo / "local" / "data" / TITLE_ID
            src_title = root / "src" / TITLE_ID
            _write_versioned_container(src_title / "saves", "SARC0001", "From Tar Archive", b"tar-save")
            tar_dir = repo / "saves-backup"
            tar_dir.mkdir(parents=True)
            archive = tar_dir / "victory-saves-7952987A-20261214-120000.tar.gz"
            with tarfile.open(archive, "w:gz") as tf:
                tf.add(src_title / "saves", arcname="saves")

            backups = list_backups(title_dir, repo=repo)
            self.assertEqual(len(backups), 1)
            self.assertEqual(backups[0].kind, "tar_gz")

            res = restore_backup(title_dir, backups[0].backup_id, archive_path=backups[0].path)
            self.assertTrue(res.ok, res.message)
            inv = inspect_saves(title_dir / "saves")
            self.assertEqual(inv.readable_slot_count, 1)
            self.assertEqual(inv.slots[0].display_name, "From Tar Archive")

    def test_named_save_profiles_create_switch_and_delete(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            title_dir = Path(tmp) / TITLE_ID
            _write_versioned_container(title_dir / "saves", "SARC0000", "Main Campaign", b"main-save")

            c_res = create_save_profile(title_dir, "Modded Sandbox", clone_current=False)
            self.assertTrue(c_res.ok, c_res.message)
            state = list_save_profiles(title_dir)
            self.assertEqual(state.active_slug, "default")
            self.assertEqual(len(state.profiles), 2)

            # Switch to empty Modded Sandbox
            sw = switch_save_profile(title_dir, "modded-sandbox")
            self.assertTrue(sw.ok, sw.message)
            self.assertEqual(inspect_saves(title_dir / "saves").readable_slot_count, 0)

            # Write a sandbox save and switch back to Main Story
            _write_versioned_container(title_dir / "saves", "SARC0005", "Sandbox Chaos", b"sandbox-save")
            sw_back = switch_save_profile(title_dir, "default")
            self.assertTrue(sw_back.ok, sw_back.message)
            inv_main = inspect_saves(title_dir / "saves")
            self.assertEqual(inv_main.readable_slot_count, 1)
            self.assertEqual(inv_main.slots[0].display_name, "Main Campaign")

            # Cannot delete active profile, can delete inactive profile
            self.assertFalse(delete_save_profile(title_dir, "default").ok)
            self.assertTrue(delete_save_profile(title_dir, "modded-sandbox").ok)

    def test_cross_emulator_discovery_preview_merge_import_and_archive_security(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_home = Path(tmp) / "home"
            active_title = fake_home / "Games" / "VIctory-xmem" / "local" / "data" / TITLE_ID
            vodka_title = fake_home / ".local" / "share" / "vodka" / "data" / TITLE_ID
            _write_versioned_container(active_title / "saves", "SARC0000", "Local Auto", b"local-0", mtime=1000.0)
            _write_versioned_container(active_title / "saves", "SARC0002", "Local Kept", b"local-2", mtime=1000.0)
            _write_versioned_container(vodka_title / "saves", "SARC0000", "VODKA Newer Auto", b"vodka-0", mtime=2000.0)
            _write_versioned_container(vodka_title / "saves", "SARC0001", "VODKA Slot 1", b"vodka-1", mtime=2000.0)

            sources = discover_external_save_sources(active_title, home=fake_home)
            self.assertEqual(len(sources), 1)
            self.assertEqual(sources[0].label, "VODKA Linux")
            self.assertEqual(sources[0].slot_count, 2)

            # Preview merge: SARC0000 overwritten, SARC0001 new, SARC0002 preserved
            prev = preview_save_import(sources[0].source_path, active_title, merge_existing_story_slots=True)
            self.assertTrue(prev.ok, prev.error)
            self.assertEqual([s.container_name for s in prev.overwrite_slots], ["SARC0000"])
            self.assertEqual([s.container_name for s in prev.new_slots], ["SARC0001"])
            self.assertEqual([s.container_name for s in prev.preserved_slots], ["SARC0002"])

            # Execute merge import
            imp = execute_save_import(
                sources[0].source_path,
                active_title,
                source_label="VODKA Linux",
                merge_existing_story_slots=True,
            )
            self.assertTrue(imp.ok, imp.message)
            self.assertEqual(imp.imported_slots, 3)
            merged_inv = inspect_saves(active_title / "saves")
            by_name = {s.container_name: s.display_name for s in merged_inv.slots}
            self.assertEqual(
                by_name,
                {
                    "SARC0000": "VODKA Newer Auto",
                    "SARC0001": "VODKA Slot 1",
                    "SARC0002": "Local Kept",
                },
            )

            # Overlap rejected
            self.assertFalse(preview_save_import(active_title, active_title).ok)

            # ZipSlip path traversal rejected fail-closed
            bad_zip = Path(tmp) / "evil.zip"
            with zipfile.ZipFile(bad_zip, "w") as zf:
                zf.writestr("../../escape.txt", "pwn")
            bad_prev = preview_save_import(bad_zip, active_title)
            self.assertFalse(bad_prev.ok)
            self.assertIn("escapes", bad_prev.error.lower())

    def test_sync_folder_status_and_push(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            local_saves = root / "local" / TITLE_ID / "saves"
            sync_dir = root / "SyncthingSaves"
            sync_dir.mkdir()
            now = time.time()
            _write_versioned_container(local_saves, "SARC0000", "Local Progress", b"local", mtime=now - 100)

            st_empty = check_sync_folder(local_saves, str(sync_dir))
            self.assertEqual(st_empty.status, "sync_empty")

            ok_push, msg = push_saves_to_sync_folder(local_saves, str(sync_dir))
            self.assertTrue(ok_push, msg)
            st_match = check_sync_folder(local_saves, str(sync_dir))
            self.assertEqual(st_match.status, "in_sync")

            # Simulate newer save arriving via Syncthing from another PC
            _write_versioned_container(
                sync_dir / "saves",
                "SARC0000",
                "Steam Deck Progress",
                b"deck-newer",
                version=2,
                mtime=now,
            )
            st_newer = check_sync_folder(local_saves, str(sync_dir))
            self.assertEqual(st_newer.status, "sync_newer")
            self.assertEqual(st_newer.sync_slots, 1)

            # Overlapping sync dir rejected
            st_overlap = check_sync_folder(local_saves, str(local_saves))
            self.assertEqual(st_overlap.status, "overlap")


if __name__ == "__main__":
    unittest.main()
