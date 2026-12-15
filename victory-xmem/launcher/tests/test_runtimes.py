"""Unit tests for GE-Proton / FSR 4 / XeSS runtime discovery and SHA-512 verified install."""

from __future__ import annotations

import hashlib
import io
import tarfile
import tempfile
import unittest
from pathlib import Path

from victory_launcher.core.runtimes import (
    inspect_runtimes,
    install_ge_proton_archive,
    parse_ge_proton_release_json,
    parse_sha512sum,
    verify_file_sha512,
)


def _make_fake_ge_proton_tarball(dest_tar: Path, tag: str = "GE-Proton11-20", *, evil_traversal: bool = False) -> str:
    with tarfile.open(dest_tar, "w:gz") as tf:
        def _add_bytes(arcname: str, data: bytes) -> None:
            info = tarfile.TarInfo(name=arcname)
            info.size = len(data)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(data))

        _add_bytes(f"{tag}/files/bin/wine", b"#!/bin/sh\n")
        _add_bytes(f"{tag}/files/lib/wine/x86_64-windows/bcryptprimitives.dll", b"dll")
        _add_bytes(f"{tag}/files/lib/wine/x86_64-windows/amdxc64.dll", b"amdxc")
        if evil_traversal:
            _add_bytes("../../escape.txt", b"bad")
    return hashlib.sha512(dest_tar.read_bytes()).hexdigest()


class RuntimesCoreTests(unittest.TestCase):
    def test_discover_protons_fsr4_and_xess(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_home = root / "home"
            repo = root / "repo"
            compat = fake_home / ".local" / "share" / "Steam" / "compatibilitytools.d"

            # Older Proton lacking bcryptprimitives
            old_p = compat / "GE-Proton8-10"
            (old_p / "files" / "bin").mkdir(parents=True)
            (old_p / "files" / "bin" / "wine").write_text("#!/bin/sh\n", encoding="utf-8")

            # Compatible newer GE-Proton
            new_p = compat / "GE-Proton11-16"
            (new_p / "files" / "bin").mkdir(parents=True)
            (new_p / "files" / "bin" / "wine").write_text("#!/bin/sh\n", encoding="utf-8")
            (new_p / "files" / "lib" / "wine" / "x86_64-windows").mkdir(parents=True)
            (new_p / "files" / "lib" / "wine" / "x86_64-windows" / "bcryptprimitives.dll").write_bytes(b"ok")
            (new_p / "files" / "lib" / "wine" / "x86_64-windows" / "amdxc64.dll").write_bytes(b"ok")

            # Repo FSR 4 and XeSS
            (repo / "deps" / "fsr4" / "system32").mkdir(parents=True)
            (repo / "deps" / "fsr4" / "amd_fidelityfx_upscaler_dx12.dll").write_bytes(b"fsr")
            (repo / "deps" / "fsr4" / "system32" / "amdxcffx64.dll").write_bytes(b"drv")
            (repo / "deps" / "xess").mkdir(parents=True)
            (repo / "deps" / "xess" / "libxess.dll").write_bytes(b"xess")
            (repo / "deps" / "xefg").mkdir(parents=True)
            (repo / "deps" / "xefg" / "libxess_fg.dll").write_bytes(b"xefg")
            (repo / "deps" / "xefg" / "libxell.dll").write_bytes(b"xell")
            apex_dir = repo / "deps" / "apex-nr" / "Apex Neural Rendering FG" / "dlssg"
            apex_dir.mkdir(parents=True)
            (apex_dir / "nvngx_dlssg.dll").write_bytes(b"apex")
            (apex_dir / "nr_fg.ini").write_text("build = user\n", encoding="utf-8")

            inv = inspect_runtimes(repo, home=fake_home, include_system_paths=False)
            self.assertTrue(inv.has_compatible_proton)
            self.assertTrue(inv.fsr4_installed)
            self.assertTrue(inv.xess_installed)
            self.assertTrue(inv.xefg_installed)
            self.assertTrue(inv.apex_nr_installed)
            assert inv.selected_proton is not None
            self.assertEqual(inv.selected_proton.name, "GE-Proton11-16")
            self.assertTrue(inv.selected_proton.has_amdxc64)

    def test_release_parsing_sha512_verification_and_safe_install(self) -> None:
        rel = parse_ge_proton_release_json(
            {
                "tag_name": "GE-Proton11-20",
                "assets": [
                    {
                        "name": "GE-Proton11-20.tar.gz",
                        "browser_download_url": "https://example.invalid/GE-Proton11-20.tar.gz",
                        "size": 500_000_000,
                    },
                    {
                        "name": "GE-Proton11-20.sha512sum",
                        "browser_download_url": "https://example.invalid/GE-Proton11-20.sha512sum",
                    },
                ],
            }
        )
        assert rel is not None
        self.assertEqual(rel.tag, "GE-Proton11-20")

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / "GE-Proton11-20.tar.gz"
            digest = _make_fake_ge_proton_tarball(archive)
            sum_txt = f"{digest}  GE-Proton11-20.tar.gz\n"
            self.assertEqual(parse_sha512sum(sum_txt, "GE-Proton11-20.tar.gz"), digest)
            self.assertTrue(verify_file_sha512(archive, digest))
            self.assertFalse(verify_file_sha512(archive, "0" * 128))

            dest = root / "compat"
            # Wrong checksum fails closed without extracting
            ok_bad, msg_bad, _ = install_ge_proton_archive(archive, "f" * 128, dest_root=dest)
            self.assertFalse(ok_bad)
            self.assertIn("SHA-512", msg_bad)
            self.assertFalse((dest / "GE-Proton11-20").exists())

            # Valid checksum extracts cleanly
            ok_good, _msg, installed_dir = install_ge_proton_archive(archive, digest, dest_root=dest)
            self.assertTrue(ok_good)
            assert installed_dir is not None
            self.assertTrue((installed_dir / "files" / "bin" / "wine").is_file())

            # Path traversal archive rejected even with matching checksum
            evil_tar = root / "evil.tar.gz"
            evil_digest = _make_fake_ge_proton_tarball(evil_tar, evil_traversal=True)
            ok_evil, msg_evil, _ = install_ge_proton_archive(evil_tar, evil_digest, dest_root=dest)
            self.assertFalse(ok_evil)
            self.assertIn("traversal", msg_evil.lower())


if __name__ == "__main__":
    unittest.main()
