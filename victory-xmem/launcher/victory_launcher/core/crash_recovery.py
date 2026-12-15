"""Plain-English inline crash diagnosis and 1-click recovery actions for Play exits.

Pure stdlib (no GTK): inspects the exit code, live stdout/stderr tail, latest play log,
optional kernel GPU log lines, and active mod list to produce a concise `CrashDiagnosis`
card for the Play & Status page.
"""

from __future__ import annotations

import os
import re
from collections.abc import Sequence
from dataclasses import dataclass
from enum import Enum
from pathlib import Path

from victory_launcher.core.diagnostics import (
    _DRM_PANIC_REGISTRATION_RE,
    _HIGHLIGHT_RE,
    _PLAY_EXIT_RE,
    _SYSRQ_HELP_RE,
    _WINE_EXIT_RE,
    redact,
    tail_file,
)


class CrashKind(str, Enum):
    EXIT_53_PROTON_DLL = "exit_53_proton_dll"
    STALE_BINARY = "stale_binary"
    MISSING_GAME_FILES = "missing_game_files"
    PACKS_CORRUPT = "packs_corrupt"
    GPU_RESET_HANG = "gpu_reset_hang"
    OUT_OF_MEMORY = "out_of_memory"
    TITLE_WATCHDOG_HANG = "title_watchdog_hang"
    MOD_CRASH = "mod_crash"
    GENERIC_CRASH = "generic_crash"


@dataclass(frozen=True)
class RecoveryAction:
    """One actionable button displayed on the inline Crash Recovery Card."""

    action_id: str
    label: str
    suggested: bool = False
    destructive: bool = False
    tooltip: str = ""


@dataclass(frozen=True)
class CrashDiagnosis:
    """User-facing diagnosis and recovery actions after an unintended non-zero Play exit."""

    kind: CrashKind
    title: str
    summary: str
    evidence: str
    exit_code: int
    active_mods: tuple[str, ...] = ()
    actions: tuple[RecoveryAction, ...] = ()


# Specific matchers ordered by diagnostic precision.
_STALE_RE = re.compile(
    r"(the game is built from an older version|victory\.source|RUN_STALE=1)",
    re.IGNORECASE,
)
_MISSING_GAME_RE = re.compile(
    r"(?:\bno game:|game_scarlett_master\.exe.*not found|set GAME= in run\.conf|GAME directory .* does not exist)",
    re.IGNORECASE,
)
_EXIT_53_RE = re.compile(
    r"(?:err:module:import_dll|missing Windows DLL|outdated Proton|exit(?:ed)? with code 53\b)",
    re.IGNORECASE,
)
_PACKS_CORRUPT_RE = re.compile(
    r"(?:(?:packs|appdata0)\.rpf.*(?:zero|corrupt|failed|short read|crc)|title\+0x2237178|\+0x2237178\b)",
    re.IGNORECASE,
)
_GPU_RESET_RE = re.compile(
    r"(?:ring \S+ timeout|gpu reset|vk_error_device_lost|device[_ ]lost|"
    r"amdgpu.*(?:ring .* timeout|gpu reset|page fault|vm fault|fault|hang))",
    re.IGNORECASE,
)
_OOM_RE = re.compile(
    r"(?:amdgpu.*-enomem|\boom[- ]kill|out of memory|killed process.*victory|"
    r"not enough free memory|os error 1455|memorymax)",
    re.IGNORECASE,
)
_WATCHDOG_RE = re.compile(
    r"(?:title hang watchdog:|hang watch:|\+0x2215c35|\+0x2215da9|\+0x23cf683)",
    re.IGNORECASE,
)
_MOD_FAULT_RE = re.compile(
    r"(?:mods?:.*(?:failed|error|crash|fault)|vicehook|vise_core|kerosene|\b[a-z0-9_-]+\.asi\b)",
    re.IGNORECASE,
)
_EXCEPTION_RE = re.compile(
    r"(?:unhandled exception|0xc0000005|0x80000003|page fault|segmentation fault|sigsegv|sigabrt|panicked at)",
    re.IGNORECASE,
)


def _is_benign_noise(line: str) -> bool:
    return bool(_DRM_PANIC_REGISTRATION_RE.search(line) or _SYSRQ_HELP_RE.search(line))


def _is_generic_wrapper(line: str) -> bool:
    return bool(_PLAY_EXIT_RE.search(line) or _WINE_EXIT_RE.search(line))


def _clean_evidence(line: str, *, home: str, user: str) -> str:
    text = redact(" ".join(line.strip().split()), home=home, user=user)
    if len(text) > 180:
        return text[:177] + "..."
    return text


def _collect_lines(
    output_lines: Sequence[str],
    log_text: str,
    dmesg_text: str,
) -> list[str]:
    lines: list[str] = []
    for src in (output_lines, log_text.splitlines(), dmesg_text.splitlines()):
        for raw in src:
            stripped = raw.strip()
            if not stripped or _is_benign_noise(stripped):
                continue
            lines.append(stripped)
    return lines


def _find_best_match(lines: Sequence[str], pattern: re.Pattern[str]) -> str:
    """Return the last non-generic line matching `pattern`, if any."""
    fallback = ""
    for line in reversed(lines):
        if pattern.search(line):
            if not _is_generic_wrapper(line):
                return line
            if not fallback:
                fallback = line
    return fallback


def _extract_underlying_evidence(lines: Sequence[str]) -> str:
    """Pick the most informative underlying fault line from logs."""
    for pat in (_WATCHDOG_RE, _GPU_RESET_RE, _OOM_RE, _EXCEPTION_RE, _MOD_FAULT_RE):
        hit = _find_best_match(lines, pat)
        if hit:
            return hit
    generic = ""
    for line in reversed(lines):
        if _HIGHLIGHT_RE.search(line):
            if not _is_generic_wrapper(line):
                return line
            if not generic:
                generic = line
    return generic


def latest_play_log_tail(repo: Path, max_bytes: int = 96 * 1024) -> str:
    """Read the tail of the newest `local/run/play-*.log` (or `last.log`) in `repo`."""
    run_dir = repo / "local" / "run"
    if not run_dir.is_dir():
        return ""
    candidates: list[Path] = []
    try:
        for entry in run_dir.iterdir():
            if entry.is_file() and (
                (entry.name.startswith("play-") and entry.name.endswith(".log"))
                or entry.name == "last.log"
            ):
                candidates.append(entry)
    except OSError:
        return ""
    if not candidates:
        return ""
    candidates.sort(key=lambda p: p.stat().st_mtime if p.exists() else 0.0, reverse=True)
    return tail_file(candidates[0], max_bytes)


def _act_safe_mode() -> RecoveryAction:
    return RecoveryAction(
        action_id="safe_mode_play",
        label="Launch Safe Mode (No Mods)",
        suggested=True,
        tooltip="Start Play once with VICTORY_NO_MODS=1 without uninstalling your mods",
    )


def _act_report(*, destructive: bool = False) -> RecoveryAction:
    return RecoveryAction(
        action_id="create_report",
        label="Create Diagnostic Report",
        destructive=destructive,
        tooltip="Bundle logs, hardware facts, and active mods into a redacted report file",
    )


def diagnose_play_exit(
    exit_code: int,
    *,
    stopped_by_user: bool = False,
    output_lines: Sequence[str] = (),
    log_text: str = "",
    dmesg_text: str = "",
    active_mods: Sequence[str] = (),
    home: str = "",
    user: str = "",
) -> CrashDiagnosis | None:
    """Diagnose an unintended non-zero Play exit into an actionable `CrashDiagnosis`.

    Returns `None` for clean exits (`exit_code == 0`) or user-initiated Stop requests.
    """
    if exit_code == 0 or stopped_by_user:
        return None

    home_val = home or os.environ.get("HOME", "")
    user_val = user or os.environ.get("USER", "")
    mods_tuple = tuple(m.strip() for m in active_mods if m and m.strip())
    lines = _collect_lines(output_lines, log_text, dmesg_text)

    def _ev(raw: str) -> str:
        return _clean_evidence(raw, home=home_val, user=user_val) if raw else ""

    # 1. Stale binary (run.sh refuses before launching Wine)
    stale_hit = _find_best_match(lines, _STALE_RE)
    if stale_hit:
        return CrashDiagnosis(
            kind=CrashKind.STALE_BINARY,
            title="Binary is out of date with this checkout",
            summary=(
                "The repository moved ahead of the built victory.exe binary. "
                "Rebuild the binary to pick up the latest changes, or run the existing build once."
            ),
            evidence=_ev(stale_hit),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=(
                RecoveryAction(
                    action_id="rebuild_binary",
                    label="Rebuild Binary",
                    suggested=True,
                    tooltip="Run PKG=victory ./build.sh build",
                ),
                RecoveryAction(
                    action_id="run_stale",
                    label="Run Stale Build",
                    tooltip="Launch the existing binary once with RUN_STALE=1",
                ),
            ),
        )

    # 2. Missing game dump folder / executable
    missing_game_hit = _find_best_match(lines, _MISSING_GAME_RE)
    if missing_game_hit:
        return CrashDiagnosis(
            kind=CrashKind.MISSING_GAME_FILES,
            title="Game folder is missing or incomplete",
            summary=(
                "VIctory could not locate game_scarlett_master.exe in the configured GAME folder. "
                "Select your unpacked Xbox Series game dump folder and try again."
            ),
            evidence=_ev(missing_game_hit),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=(
                RecoveryAction(
                    action_id="choose_game_dir",
                    label="Select Game Folder…",
                    suggested=True,
                    tooltip="Pick the folder containing game_scarlett_master.exe",
                ),
                _act_report(),
            ),
        )

    # 3. Exit 53 / missing Windows DLL / incompatible Proton
    exit53_hit = _find_best_match(lines, _EXIT_53_RE)
    if exit_code == 53 or exit53_hit:
        return CrashDiagnosis(
            kind=CrashKind.EXIT_53_PROTON_DLL,
            title="Missing Windows DLL or outdated Proton (exit 53)",
            summary=(
                "Wine could not resolve a required runtime DLL. Switch to a newer GE-Proton "
                "in Game Settings or re-run Prepare & Build (DLLs & Prefix)."
            ),
            evidence=_ev(exit53_hit or _extract_underlying_evidence(lines)),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=(
                RecoveryAction(
                    action_id="open_settings",
                    label="Open Game Settings",
                    suggested=True,
                    tooltip="Check or change the configured Proton build",
                ),
                RecoveryAction(
                    action_id="open_prepare",
                    label="Open Prepare & Build",
                    tooltip="Re-run DLL and prefix setup steps",
                ),
                _act_report(),
            ),
        )

    # 4. Corrupt / zero-filled game archive reads
    packs_hit = _find_best_match(lines, _PACKS_CORRUPT_RE)
    if packs_hit:
        return CrashDiagnosis(
            kind=CrashKind.PACKS_CORRUPT,
            title="Corrupt or unreadable game archive detected",
            summary=(
                "The log shows failed or zero-filled archive reads (such as packs.rpf or appdata0.rpf). "
                "Verify the integrity of your unpacked game files on disk."
            ),
            evidence=_ev(packs_hit),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=(
                RecoveryAction(
                    action_id="choose_game_dir",
                    label="Check Game Folder…",
                    suggested=True,
                ),
                _act_report(),
            ),
        )

    # 5. Kernel GPU reset / hang / device lost
    gpu_hit = _find_best_match(lines, _GPU_RESET_RE)
    if gpu_hit:
        actions: list[RecoveryAction] = []
        if mods_tuple:
            actions.append(_act_safe_mode())
        actions.append(
            RecoveryAction(
                action_id="open_hardware",
                label="Open Hardware & Tuning",
                suggested=not mods_tuple,
                tooltip="Review GPU VRAM limits and hardware-tuned settings",
            )
        )
        actions.append(_act_report(destructive=True))
        return CrashDiagnosis(
            kind=CrashKind.GPU_RESET_HANG,
            title="GPU reset or driver timeout detected",
            summary=(
                "The graphics driver reported a ring timeout, GPU fault, or device reset. "
                "Check Hardware & Tuning recommendations (or retry without mods if any were active) "
                "and attach a diagnostic report if it repeats."
            ),
            evidence=_ev(gpu_hit),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=tuple(actions),
        )

    # 6. Out of memory (VRAM/GTT/RAM OOM or cgroup SIGKILL 137)
    oom_hit = _find_best_match(lines, _OOM_RE)
    if oom_hit or exit_code == 137:
        return CrashDiagnosis(
            kind=CrashKind.OUT_OF_MEMORY,
            title="Stopped by low RAM or VRAM (Out of Memory)",
            summary=(
                "The process hit the memory cap or kernel OOM killer (or amdgpu -ENOMEM). "
                "Review Hardware & Tuning for compact VRAM/Series S settings, close background apps, "
                "and retry."
            ),
            evidence=_ev(oom_hit or f"Process killed with signal 9 (exit {exit_code})"),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=(
                RecoveryAction(
                    action_id="open_hardware",
                    label="Open Hardware & Tuning",
                    suggested=True,
                    tooltip="Apply lower-VRAM or Series S recommended limits",
                ),
                RecoveryAction(
                    action_id="open_settings",
                    label="Adjust Memory Settings",
                ),
                _act_report(),
            ),
        )

    # 7. Title 30 s hang watchdog abort
    watchdog_hit = _find_best_match(lines, _WATCHDOG_RE)
    if watchdog_hit:
        actions = []
        if mods_tuple:
            actions.append(_act_safe_mode())
        actions.append(
            RecoveryAction(
                action_id="open_prepare",
                label="Check Shaders & Warm Cache",
                suggested=not mods_tuple,
                tooltip="Ensure shaders and early pipelines are warmed before launching",
            )
        )
        actions.append(_act_report(destructive=True))
        return CrashDiagnosis(
            kind=CrashKind.TITLE_WATCHDOG_HANG,
            title="Game stopped by its hang watchdog",
            summary=(
                "The title's 30-second hang watchdog aborted the session because a thread stalled. "
                "Make sure shaders and pipelines are warmed (and try Safe Mode if mods are active)."
            ),
            evidence=_ev(watchdog_hit),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=tuple(actions),
        )

    # 8. Crash while mods are active (explicit mod fault OR unhandled exception with mods enabled)
    mod_hit = _find_best_match(lines, _MOD_FAULT_RE)
    exc_hit = _find_best_match(lines, _EXCEPTION_RE)
    if mods_tuple and (mod_hit or exc_hit):
        mod_names = ", ".join(mods_tuple[:4]) + ("…" if len(mods_tuple) > 4 else "")
        return CrashDiagnosis(
            kind=CrashKind.MOD_CRASH,
            title="Game crashed while community mods were active",
            summary=(
                f"Active mods ({mod_names}) were loaded when this crash occurred. "
                "Retry in Safe Mode (No Mods) to check whether a mod or loader conflict caused it."
            ),
            evidence=_ev(mod_hit or exc_hit),
            exit_code=exit_code,
            active_mods=mods_tuple,
            actions=(
                _act_safe_mode(),
                RecoveryAction(
                    action_id="open_mods",
                    label="Manage Mods",
                    tooltip="Disable or uninstall conflicting mods",
                ),
                _act_report(),
            ),
        )

    # 9. Generic unexpected non-zero exit
    best = _extract_underlying_evidence(lines)
    actions = []
    if mods_tuple:
        actions.append(_act_safe_mode())
    actions.append(_act_report(destructive=not mods_tuple))
    return CrashDiagnosis(
        kind=CrashKind.GENERIC_CRASH,
        title=f"Game exited unexpectedly (code {exit_code})",
        summary=(
            "VIctory did not close cleanly. Create a redacted diagnostic report to inspect "
            "the full fault details or share them with the maintainers."
        ),
        evidence=_ev(best),
        exit_code=exit_code,
        active_mods=mods_tuple,
        actions=tuple(actions),
    )
