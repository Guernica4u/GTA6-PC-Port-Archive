"""Create, inspect, and safely remove freedesktop Quick Play `.desktop` shortcuts.

Pure stdlib (no GTK): builds a `.desktop` entry pointing to our zero-GTK direct-launch
CLI (`--play --repo <repo>`), marks managed files with `X-XmemLauncher-Managed=true`,
and refuses to overwrite or delete unmanaged files.
"""

from __future__ import annotations

import os
import sys
from dataclasses import dataclass
from pathlib import Path

from victory_launcher import config

DESKTOP_FILENAME = "xmemlauncher-quick-play.desktop"
MANAGED_MARKER = "X-XmemLauncher-Managed=true"


@dataclass(frozen=True)
class DesktopShortcutResult:
    ok: bool
    message: str
    path: Path | None = None


def applications_dir(*, xdg_data_home: str | None = None, home: Path | None = None) -> Path:
    """Return the host desktop applications folder (`~/.local/share/applications`).

    Ignores Flatpak's sandbox-redirected `XDG_DATA_HOME` (`~/.var/app/.../data`)
    so the created `.desktop` entry appears in the host desktop app menu.
    """
    data_home = xdg_data_home if xdg_data_home is not None else os.environ.get("XDG_DATA_HOME", "")
    if data_home.strip() and "/.var/app/" not in data_home:
        return Path(data_home).expanduser() / "applications"
    return (home or Path.home()) / ".local" / "share" / "applications"


def quick_play_desktop_path(*, xdg_data_home: str | None = None, home: Path | None = None) -> Path:
    return applications_dir(xdg_data_home=xdg_data_home, home=home) / DESKTOP_FILENAME


def _quote_desktop_arg(arg: str) -> str:
    """Quote an argument per the Freedesktop Desktop Entry `Exec` specification."""
    escaped = arg.replace("\\", "\\\\").replace('"', '\\"').replace("$", "\\$").replace("`", "\\`")
    if any(ch in arg for ch in (' ', '\t', '\n', '"', "'", '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`')):
        return f'"{escaped}"'
    return escaped


def build_quick_play_exec(
    repo: Path,
    *,
    in_flatpak: bool,
    python_exe: str = "",
    launcher_dir: Path | None = None,
) -> str:
    """Build the `Exec=` command line for launching VIctory directly via `xmemlauncher --play`."""
    resolved = str(repo.expanduser().resolve())
    if in_flatpak:
        argv = [
            "flatpak",
            "run",
            "--user",
            config.APP_ID,
            "--play",
            "--repo",
            resolved,
        ]
    else:
        py = python_exe or sys.executable or "python3"
        ldir = str((launcher_dir or (repo / "launcher")).expanduser().resolve())
        argv = [
            "env",
            f"PYTHONPATH={ldir}",
            py,
            "-m",
            "victory_launcher",
            "--play",
            "--repo",
            resolved,
        ]
    return " ".join(_quote_desktop_arg(a) for a in argv)


def render_quick_play_desktop(
    repo: Path,
    *,
    in_flatpak: bool,
    name: str = "Play VIctory-xmem",
    python_exe: str = "",
    launcher_dir: Path | None = None,
) -> str:
    """Render the full `.desktop` file content for Quick Play."""
    exec_line = build_quick_play_exec(
        repo,
        in_flatpak=in_flatpak,
        python_exe=python_exe,
        launcher_dir=launcher_dir,
    )
    resolved = str(repo.expanduser().resolve())
    lines = [
        "[Desktop Entry]",
        "Type=Application",
        "Version=1.0",
        f"Name={name}",
        "Comment=Launch VIctory-xmem directly using your saved Xmemlauncher configuration",
        f"Exec={exec_line}",
        f"Path={resolved}",
        f"Icon={config.APP_ID}",
        "Terminal=false",
        "Categories=Game;",
        "StartupNotify=true",
        "Keywords=VIctory;xmem;GTA;Game;QuickPlay;",
        MANAGED_MARKER,
        "",
    ]
    return "\n".join(lines)


def is_managed_desktop_file(path: Path) -> bool:
    """Return True if `path` exists as a regular file containing our managed marker."""
    try:
        if path.is_symlink() or not path.is_file():
            return False
        return MANAGED_MARKER in path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False


def quick_play_shortcut_installed(*, xdg_data_home: str | None = None, home: Path | None = None) -> bool:
    return is_managed_desktop_file(quick_play_desktop_path(xdg_data_home=xdg_data_home, home=home))


def install_quick_play_shortcut(
    repo: Path,
    *,
    in_flatpak: bool,
    name: str = "Play VIctory-xmem",
    xdg_data_home: str | None = None,
    home: Path | None = None,
    python_exe: str = "",
    launcher_dir: Path | None = None,
) -> DesktopShortcutResult:
    """Write or update the Quick Play `.desktop` entry safely (atomic replace)."""
    path = quick_play_desktop_path(xdg_data_home=xdg_data_home, home=home)
    if path.exists() and not is_managed_desktop_file(path):
        return DesktopShortcutResult(
            ok=False,
            message=f"Refused to overwrite unmanaged desktop entry at {path}.",
            path=path,
        )
    content = render_quick_play_desktop(
        repo,
        in_flatpak=in_flatpak,
        name=name,
        python_exe=python_exe,
        launcher_dir=launcher_dir,
    )
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".desktop.tmp")
        tmp.write_text(content, encoding="utf-8")
        tmp.chmod(0o755)
        tmp.replace(path)
    except OSError as exc:
        return DesktopShortcutResult(
            ok=False,
            message=f"Could not write Quick Play shortcut: {exc}",
            path=path,
        )
    return DesktopShortcutResult(
        ok=True,
        message=f"Quick Play shortcut saved to {path.name} (appears in your desktop app launcher).",
        path=path,
    )


def remove_quick_play_shortcut(
    *,
    xdg_data_home: str | None = None,
    home: Path | None = None,
) -> DesktopShortcutResult:
    """Remove the managed Quick Play `.desktop` entry without touching unmanaged files."""
    path = quick_play_desktop_path(xdg_data_home=xdg_data_home, home=home)
    if not path.exists():
        return DesktopShortcutResult(ok=True, message="No Quick Play shortcut to remove.", path=path)
    if not is_managed_desktop_file(path):
        return DesktopShortcutResult(
            ok=False,
            message=f"Refused to remove unmanaged file at {path}.",
            path=path,
        )
    try:
        path.unlink()
    except OSError as exc:
        return DesktopShortcutResult(
            ok=False,
            message=f"Could not remove Quick Play shortcut: {exc}",
            path=path,
        )
    return DesktopShortcutResult(ok=True, message="Removed Quick Play desktop shortcut.", path=path)
