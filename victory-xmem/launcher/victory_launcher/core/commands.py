"""Pure argv builders for executing VIctory-xmem scripts and host tools.

Follows the Dailies and pindu-launcher conventions:
- Always build argument lists, never shell-interpolated strings from user data.
- Inside Flatpak, wrap host commands with `flatpak-spawn --host` (never
  `--watch-bus`, passing `--directory=` and `--env=` explicitly, terminated by
  `--`).
"""

from __future__ import annotations

import shlex
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path

# Error returned by flatpak-session-helper when HostCommand is probed with empty args.
# Reaching the helper proves `--talk-name=org.freedesktop.Flatpak` is granted.
HELPER_REJECTED_ARGS = "org.freedesktop.DBus.Error.InvalidArgs"

# Host desktop session variables that flatpak-session-helper can miss when
# started before Xwayland or the compositor imported them into systemd --user.
HOST_SESSION_ENV_KEYS: tuple[str, ...] = (
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
)
_SESSION_ENV_SPLIT_MARKER = "---SYSTEMD---"


@dataclass(frozen=True)
class HostCommand:
    """A host command represented as a safe argv list with optional cwd and env."""

    argv: tuple[str, ...]
    cwd: Path | None = None
    env: dict[str, str] = field(default_factory=dict)

    def to_spawn_argv(self, *, in_flatpak: bool) -> list[str]:
        """Build the final argv to execute directly or via `flatpak-spawn --host`."""
        if not in_flatpak:
            return list(self.argv)
        out = ["flatpak-spawn", "--host"]
        if self.cwd is not None:
            out.append(f"--directory={self.cwd}")
        for key in sorted(self.env):
            out.append(f"--env={key}={self.env[key]}")
        out.append("--")
        out.extend(self.argv)
        return out


def with_extra_env(cmd: HostCommand, extra_env: Mapping[str, str]) -> HostCommand:
    """Return `cmd` with fallback `extra_env` entries added (explicit `cmd.env` wins)."""
    if not extra_env:
        return cmd
    additions = {k: v for k, v in extra_env.items() if k not in cmd.env and v}
    if not additions:
        return cmd
    merged = dict(additions)
    merged.update(cmd.env)
    return HostCommand(argv=cmd.argv, cwd=cmd.cwd, env=merged)


def host_session_env_probe_command() -> HostCommand:
    """Compare flatpak-session-helper's display env against `systemctl --user show-environment`."""
    keys = " ".join(HOST_SESSION_ENV_KEYS)
    script = (
        f"for k in {keys}; do "
        'v=$(printenv "$k" 2>/dev/null || true); '
        '[ -n "$v" ] && printf "CUR:%s=%s\\n" "$k" "$v"; '
        "done; "
        f'printf "%s\\n" "{_SESSION_ENV_SPLIT_MARKER}"; '
        "command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment 2>/dev/null || true"
    )
    return HostCommand(argv=("sh", "-c", script))


def _unquote_systemd_env_value(raw: str) -> str:
    value = raw.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in {"'", '"'}:
        try:
            parts = shlex.split(value)
            if len(parts) == 1:
                return parts[0]
        except ValueError:
            pass
    return value


def parse_missing_host_session_env(output: str) -> dict[str, str]:
    """Return host display/session vars present in systemd --user but missing in flatpak-spawn."""
    allowed = set(HOST_SESSION_ENV_KEYS)
    present: set[str] = set()
    missing: dict[str, str] = {}
    in_systemd = False
    for raw in output.splitlines():
        line = raw.strip()
        if not line:
            continue
        if line == _SESSION_ENV_SPLIT_MARKER:
            in_systemd = True
            continue
        if not in_systemd:
            if line.startswith("CUR:") and "=" in line:
                key, val = line[4:].split("=", 1)
                if key in allowed and val:
                    present.add(key)
            continue
        if "=" not in line:
            continue
        key, raw_val = line.split("=", 1)
        if key not in allowed or key in present:
            continue
        val = _unquote_systemd_env_value(raw_val)
        if not val:
            continue
        if key == "XAUTHORITY" and val.startswith("/run/flatpak/"):
            continue
        missing[key] = val
    return missing


def command_uses_wine_scope(cmd: HostCommand, step_id: str = "") -> bool:
    """Return True when `cmd` runs `./run.sh` (which shares the Wine prefix and `um-*.scope`)."""
    if step_id in {"play", "shaders", "warm", "benchmark"}:
        return True
    for token in cmd.argv:
        if token == "run.sh" or token.endswith("/run.sh"):
            return True
    # `wrap_nix_shell` packs the command into `nix-shell <file> --run <script>`.
    if len(cmd.argv) >= 4 and cmd.argv[0] == "nix-shell" and cmd.argv[2] == "--run":
        try:
            inner = shlex.split(cmd.argv[3])
        except ValueError:
            inner = cmd.argv[3].split()
        for token in inner:
            if token == "run.sh" or token.endswith("/run.sh"):
                return True
    return False


def wrap_nix_shell(cmd: HostCommand, shell_file: str) -> HostCommand:
    """Run an explicitly selected Nix expression, preserving cwd and argv."""
    if not shell_file:
        return cmd
    path = Path(shell_file).expanduser()
    if not path.is_absolute():
        path = (cmd.cwd or Path.cwd()) / path
    # nix-shell --run takes a shell string; quote every argument independently.
    # Preserve the script's environment even if the shell hook changes it.
    inner = ("env", *(f"{k}={v}" for k, v in cmd.env.items()), *cmd.argv)
    run = "exec " + shlex.join(inner)
    if cmd.cwd is not None:
        run = "cd -- " + shlex.quote(str(cmd.cwd)) + " && " + run
    return HostCommand(
        argv=("nix-shell", str(path), "--run", run),
        cwd=cmd.cwd,
        env=cmd.env,
    )


def host_access_granted(dbus_error_name: str | None) -> bool:
    """Return True only when the D-Bus HostCommand probe reached flatpak-session-helper."""
    return dbus_error_name == HELPER_REJECTED_ARGS


def wrap_distrobox(
    argv: Sequence[str],
    *,
    distrobox_name: str = "",
    use_distrobox: bool = False,
) -> tuple[str, ...]:
    """Optionally wrap a build/setup command inside `distrobox enter <name> -- ...`."""
    if use_distrobox and distrobox_name.strip():
        return ("distrobox", "enter", "--no-tty", distrobox_name.strip(), "--", *argv)
    return tuple(argv)


def build_play_wrapper(
    gamescope_argv: Sequence[str] = (),
    *,
    use_gamemode: bool = False,
    use_mangohud: bool = False,
    gamescope_has_mangoapp: bool = False,
) -> list[str]:
    """Compose `gamemoderun`, `gamescope ... --`, and `mangohud` in the right Linux order.

    - `gamemoderun` wraps the entire launch tree (outermost).
    - When Gamescope is enabled, `mangohud` sits after Gamescope's `--` separator
      unless Gamescope already uses `--mangoapp` (preventing double overlays).
    - When Gamescope is off, `mangohud` wraps `./run.sh play` directly.
    """
    out: list[str] = []
    if use_gamemode:
        out.append("gamemoderun")
    gs = list(gamescope_argv)
    has_mangoapp = gamescope_has_mangoapp or ("--mangoapp" in gs)
    if gs:
        out.extend(gs)
        if use_mangohud and not has_mangoapp:
            out.append("mangohud")
    elif use_mangohud:
        out.append("mangohud")
    return out


def run_script_command(
    repo: Path,
    mode: str,
    *,
    extra_vars: Mapping[str, str] | None = None,
    run_stale: bool = False,
    wrapper: Sequence[str] = (),
) -> HostCommand:
    """Build command for `./run.sh play|shaders|warm`.

    `wrapper` (for example `gamescope -f --`) goes in front of `bash run.sh`; it is only
    accepted for `play`, so shader translation and warming never open a compositor.
    """
    if mode not in {"play", "shaders", "warm"}:
        raise ValueError(f"Unsupported run.sh mode: {mode!r}")
    if wrapper and mode != "play":
        raise ValueError("A launch wrapper is only used for run.sh play")
    argv: list[str] = [*wrapper, "bash", str(repo / "run.sh"), mode]
    if extra_vars:
        for k, v in extra_vars.items():
            argv.append(f"{k}={v}")
    env: dict[str, str] = {}
    if run_stale:
        env["RUN_STALE"] = "1"
    return HostCommand(argv=tuple(argv), cwd=repo, env=env)


def setup_script_command(
    repo: Path,
    steps: Sequence[str] = (),
    *,
    distrobox_name: str = "",
    use_distrobox: bool = False,
) -> HostCommand:
    """Build command for `./setup.sh [step...]` (optionally via distrobox)."""
    valid_steps = {"sdk", "dlls", "mesa", "vkd3d", "wine", "prefix", "victory", "fsr4", "xess", "xefg", "apex-nr"}
    for step in steps:
        if step not in valid_steps:
            raise ValueError(f"Unsupported setup.sh step: {step!r}")
    inner = ["bash", str(repo / "setup.sh"), *steps]
    return HostCommand(
        argv=wrap_distrobox(inner, distrobox_name=distrobox_name, use_distrobox=use_distrobox),
        cwd=repo,
    )


def build_script_command(
    repo: Path,
    *,
    pkg: str = "victory",
    distrobox_name: str = "",
    use_distrobox: bool = False,
) -> HostCommand:
    """Build command for `PKG=victory ./build.sh build` (optionally via distrobox)."""
    inner = ["env", f"PKG={pkg}", "bash", str(repo / "build.sh"), "build"]
    return HostCommand(
        argv=wrap_distrobox(inner, distrobox_name=distrobox_name, use_distrobox=use_distrobox),
        cwd=repo,
    )


def list_active_scopes_command() -> HostCommand:
    """Query active VIctory systemd user scopes (`um-*.scope`)."""
    return HostCommand(
        argv=(
            "systemctl",
            "--user",
            "list-units",
            "--state=active",
            "--no-legend",
            "--plain",
            "um-*.scope",
        )
    )


def stop_scopes_command(units: Sequence[str]) -> HostCommand:
    """Stop one or more active `um-*.scope` systemd user units."""
    clean = [u for u in units if u.startswith("um-") and u.endswith(".scope")]
    if not clean:
        raise ValueError("No valid um-*.scope units to stop")
    return HostCommand(argv=("systemctl", "--user", "stop", *clean))


def parse_active_scopes(output: str) -> list[str]:
    """Extract `um-*.scope` unit names from `systemctl --user list-units` output."""
    units: list[str] = []
    for raw in output.splitlines():
        line = raw.strip()
        if not line:
            continue
        first = line.split()[0]
        if first.startswith("um-") and first.endswith(".scope"):
            units.append(first)
    return units


def parse_distrobox_list(output: str) -> list[str]:
    """Parse container names from `distrobox list` table output."""
    names: list[str] = []
    for line in output.splitlines():
        if "|" not in line:
            continue
        parts = [p.strip() for p in line.split("|")]
        if len(parts) < 2:
            continue
        header_id = parts[0].upper()
        name = parts[1]
        if header_id == "ID" or not name or name.upper() == "NAME":
            continue
        if name not in names:
            names.append(name)
    return names


def git_command(repo: Path, *args: str) -> HostCommand:
    """Build a read-only or explicit git command scoped to `repo`."""
    return HostCommand(argv=("git", "-C", str(repo), *args), cwd=repo)


# Relative path of the Xbox title's saves & profile settings folder inside a checkout.
PROFILE_DIR_REL = Path(
    "local/data/7952987A/saves/0009000000000001/00000000-0000-0000-0000-00007952987a"
)


def profile_dir_path(repo: Path) -> Path:
    """Return the saves & profile directory path for `repo`."""
    return repo / PROFILE_DIR_REL


def which_command(program: str) -> HostCommand:
    """`command -v <program>` on the host (exit 0 when it is installed)."""
    return HostCommand(argv=("sh", "-c", 'command -v "$1"', "sh", program))


def open_path_command(path: Path) -> HostCommand:
    """Build a host command to open a local folder or file in the desktop file manager."""
    return HostCommand(argv=("xdg-open", str(path)))


def mod_install_command(
    repo: Path,
    mod_id: str,
    *,
    with_deps: bool = False,
    replace_conflicts: bool = False,
    game_dir: str = "",
) -> HostCommand:
    """Build command for `./tools/mod-install.sh <mod-id>` on the host."""
    from victory_launcher.core.mods import is_valid_mod_id

    if not is_valid_mod_id(mod_id):
        raise ValueError(f"Invalid mod ID: {mod_id!r}")
    argv: list[str] = ["bash", str(repo / "tools" / "mod-install.sh"), mod_id]
    if with_deps:
        argv.append("--with-deps")
    if replace_conflicts:
        argv.append("--replace-conflicts")
    env: dict[str, str] = {}
    if game_dir.strip():
        env["GAME"] = game_dir.strip()
    return HostCommand(argv=tuple(argv), cwd=repo, env=env)


def mod_uninstall_command(
    repo: Path,
    mod_id: str,
    *,
    force: bool = False,
    purge_config: bool = False,
    game_dir: str = "",
) -> HostCommand:
    """Build command for `./tools/mod-uninstall.sh <mod-id>` on the host."""
    from victory_launcher.core.mods import is_valid_mod_id

    if not is_valid_mod_id(mod_id):
        raise ValueError(f"Invalid mod ID: {mod_id!r}")
    argv: list[str] = ["bash", str(repo / "tools" / "mod-uninstall.sh"), mod_id]
    if force:
        argv.append("--force")
    if purge_config:
        argv.append("--purge-config")
    env: dict[str, str] = {}
    if game_dir.strip():
        env["GAME"] = game_dir.strip()
    return HostCommand(argv=tuple(argv), cwd=repo, env=env)
