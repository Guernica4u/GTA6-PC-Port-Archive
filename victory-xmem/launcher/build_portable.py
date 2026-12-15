#!/usr/bin/env python3
"""Build a non-Flatpak relocatable Linux AppDir, portable `.tar.gz`, or `.AppImage` for Xmemlauncher.

Reuses `build_flatpak.build_and_install()` to compile Blueprint UI templates,
GResources, GSettings schemas, SVG icons, and desktop metadata into
`<AppDir>/usr/`, then installs a relocatable `AppRun` wrapper (zero hardcoded
prefix paths) compatible with both direct execution and `appimagetool`.
"""

from __future__ import annotations

import argparse
import hashlib
import shutil
import stat
import subprocess
import tarfile
from pathlib import Path

from build_flatpak import APP_ID, VERSION, build_and_install

APPRUN_SCRIPT = """#!/bin/sh
set -eu
HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
export LAUNCHER_DATA_DIR="$HERE/usr/share/xmemlauncher"
export GSETTINGS_SCHEMA_DIR="$HERE/usr/share/glib-2.0/schemas${GSETTINGS_SCHEMA_DIR:+:$GSETTINGS_SCHEMA_DIR}"
export XDG_DATA_DIRS="$HERE/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
export PYTHONPATH="$HERE/usr/share/xmemlauncher${PYTHONPATH:+:$PYTHONPATH}"
exec python3 -m victory_launcher "$@"
"""


def build_appdir(
    source_root: Path,
    appdir: Path,
    *,
    validate: bool = True,
) -> Path:
    """Populate a relocatable AppDir at `appdir` ready for direct launch, tarballing, or `appimagetool`."""
    if appdir.exists():
        shutil.rmtree(appdir)
    usr = appdir / "usr"
    build_and_install(source_root, usr, validate=validate)

    # Replace absolute-path usr/bin/xmemlauncher with a relocatable wrapper.
    relocatable_bin = usr / "bin" / "xmemlauncher"
    relocatable_bin.write_text(
        """#!/bin/sh
set -eu
HERE=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
exec "$HERE/AppRun" "$@"
""",
        encoding="utf-8",
    )
    relocatable_bin.chmod(0o755)

    # Top-level AppRun, desktop entry, and icon expected by AppImage / portable launches.
    apprun = appdir / "AppRun"
    apprun.write_text(APPRUN_SCRIPT, encoding="utf-8")
    apprun.chmod(0o755)

    desktop_src = usr / "share" / "applications" / f"{APP_ID}.desktop"
    desktop_dst = appdir / f"{APP_ID}.desktop"
    shutil.copy2(desktop_src, desktop_dst)

    icon_src = usr / "share" / "icons" / "hicolor" / "scalable" / "apps" / f"{APP_ID}.svg"
    shutil.copy2(icon_src, appdir / f"{APP_ID}.svg")
    shutil.copy2(icon_src, appdir / ".DirIcon")
    return appdir


def write_sha256_file(artifact: Path) -> Path:
    """Write `<artifact>.sha256` alongside `artifact`."""
    h = hashlib.sha256()
    with artifact.open("rb") as fh:
        while chunk := fh.read(1024 * 1024):
            h.update(chunk)
    digest_path = artifact.with_name(f"{artifact.name}.sha256")
    digest_path.write_text(f"{h.hexdigest()}  {artifact.name}\n", encoding="utf-8")
    return digest_path


def pack_portable_tarball(appdir: Path, dest_tar: Path) -> Path:
    """Package `appdir` as a relocatable `.tar.gz` archive + `.sha256`."""
    dest_tar.parent.mkdir(parents=True, exist_ok=True)
    root_name = f"Xmemlauncher-{VERSION}-x86_64"
    with tarfile.open(dest_tar, "w:gz") as tf:
        tf.add(appdir, arcname=root_name)
    write_sha256_file(dest_tar)
    return dest_tar


def pack_appimage(appdir: Path, dest_appimage: Path) -> Path:
    """Run `appimagetool` on `appdir` to emit a standalone `.AppImage` + `.sha256`."""
    tool = shutil.which("appimagetool")
    if not tool:
        raise RuntimeError(
            "appimagetool is not installed on PATH. Build with --tarball, or install appimagetool."
        )
    dest_appimage.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run([tool, str(appdir), str(dest_appimage)], check=True)
    st = dest_appimage.stat()
    dest_appimage.chmod(st.st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    write_sha256_file(dest_appimage)
    return dest_appimage


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Build a non-Flatpak portable AppDir, .tar.gz, or .AppImage for Xmemlauncher."
    )
    parser.add_argument(
        "--source",
        type=Path,
        default=Path(__file__).resolve().parent,
        help="Path to launcher/ source directory.",
    )
    parser.add_argument(
        "--appdir",
        type=Path,
        default=Path("Xmemlauncher.AppDir"),
        help="Output AppDir path (default: ./Xmemlauncher.AppDir).",
    )
    parser.add_argument(
        "--tarball",
        type=Path,
        default=None,
        help="Optional output .tar.gz portable archive path.",
    )
    parser.add_argument(
        "--appimage",
        type=Path,
        default=None,
        help="Optional output .AppImage path (requires appimagetool on PATH).",
    )
    parser.add_argument(
        "--no-validate",
        action="store_true",
        help="Skip desktop-file-validate and appstreamcli validation.",
    )
    args = parser.parse_args()

    appdir = build_appdir(args.source.resolve(), args.appdir.resolve(), validate=not args.no_validate)
    print(f"Built portable AppDir: {appdir}")
    if args.tarball is not None:
        tar_path = pack_portable_tarball(appdir, args.tarball.resolve())
        print(f"Packed portable archive: {tar_path}")
    if args.appimage is not None:
        img_path = pack_appimage(appdir, args.appimage.resolve())
        print(f"Packed AppImage: {img_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
