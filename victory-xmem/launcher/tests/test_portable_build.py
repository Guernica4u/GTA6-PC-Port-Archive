"""Unit tests for portable non-Flatpak AppDir & `.tar.gz` packaging."""

from __future__ import annotations

import shutil
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

LAUNCHER_ROOT = Path(__file__).resolve().parents[1]
if str(LAUNCHER_ROOT) not in sys.path:
    sys.path.insert(0, str(LAUNCHER_ROOT))

import build_portable  # noqa: E402


class PortableBuildTests(unittest.TestCase):
    def test_build_appdir_and_tarball_relocatable(self) -> None:
        if not (shutil.which("blueprint-compiler") and shutil.which("glib-compile-resources") and shutil.which("glib-compile-schemas")):
            self.skipTest("GTK build tools (blueprint-compiler / glib-compile-*) not available")

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            appdir = root / "Xmemlauncher.AppDir"
            built = build_portable.build_appdir(LAUNCHER_ROOT, appdir, validate=False)
            self.assertTrue((built / "AppRun").is_file())
            self.assertTrue((built / f"{build_portable.APP_ID}.desktop").is_file())
            self.assertTrue((built / f"{build_portable.APP_ID}.svg").is_file())
            self.assertTrue((built / ".DirIcon").is_file())
            self.assertTrue((built / "usr" / "share" / "xmemlauncher" / "xmemlauncher.gresource").is_file())
            self.assertTrue((built / "usr" / "share" / "glib-2.0" / "schemas" / "gschemas.compiled").is_file())

            # AppRun must not embed the temporary build directory path
            apprun_text = (built / "AppRun").read_text(encoding="utf-8")
            self.assertNotIn(str(root), apprun_text)
            self.assertIn("LAUNCHER_DATA_DIR", apprun_text)

            tar_out = root / "Xmemlauncher-portable.tar.gz"
            build_portable.pack_portable_tarball(built, tar_out)
            self.assertTrue(tar_out.is_file())
            self.assertTrue(tar_out.with_name(f"{tar_out.name}.sha256").is_file())
            with tarfile.open(tar_out, "r:gz") as tf:
                names = tf.getnames()
            self.assertTrue(any(n.endswith("/AppRun") for n in names))


if __name__ == "__main__":
    unittest.main()
