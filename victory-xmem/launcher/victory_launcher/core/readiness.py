"""Setup, build, binary staleness (`victory.source`), and prepare workflow checks."""

from __future__ import annotations

import hashlib
from dataclasses import dataclass
from enum import Enum
from pathlib import Path

from victory_launcher.core.cache_status import CacheReport, inspect_cache
from victory_launcher.core.run_conf import RunConfDocument


class StepStatus(Enum):
    """Readiness state for one setup/prepare milestone."""

    OK = "ok"
    NEEDS_ACTION = "needs-action"
    OPTIONAL = "optional"
    WARNING = "warning"


@dataclass(frozen=True)
class ReadinessItem:
    """One row of the Prepare / Setup readiness checklist."""

    step_id: str
    title: str
    status: StepStatus
    summary: str
    action_label: str = ""


@dataclass(frozen=True)
class BinaryStatus:
    """Status of `victory.exe` and its `victory.source` hash against git HEAD."""

    exe_path: Path | None
    profile: str
    built_source_id: str
    expected_source_id: str

    @property
    def exists(self) -> bool:
        return self.exe_path is not None and self.exe_path.is_file()

    @property
    def is_stale(self) -> bool:
        if not self.exists:
            return False
        if not self.expected_source_id:
            return False
        return self.built_source_id != self.expected_source_id


@dataclass(frozen=True)
class ReadinessReport:
    """Complete operational readiness state of a VIctory-xmem checkout."""

    repo: Path
    game_dir: str
    game_dir_valid: bool
    mesa_icd_exists: bool
    msvc_sdk_exists: bool
    dxc_exists: bool
    prefix_exists: bool
    fsr4_upscaler_exists: bool
    fsr4_framegen_exists: bool
    fsr4_requested: bool
    framegen_requested: bool
    binary: BinaryStatus
    cache: CacheReport
    items: tuple[ReadinessItem, ...]

    @property
    def can_play(self) -> bool:
        """True when all hard prerequisites for `./run.sh play` are satisfied."""
        if not self.game_dir_valid:
            return False
        if not self.mesa_icd_exists or not self.binary.exists or self.binary.is_stale:
            return False
        if self.framegen_requested and not self.fsr4_framegen_exists:
            return False
        return True

    @property
    def missing_prepare_steps(self) -> list[str]:
        """Ordered prepare steps needed to bring the checkout to ready-to-play state."""
        steps: list[str] = []
        if not (self.msvc_sdk_exists and self.dxc_exists and self.mesa_icd_exists and self.prefix_exists):
            steps.append("setup")
        if (self.fsr4_requested or self.framegen_requested) and not (
            self.fsr4_upscaler_exists and self.fsr4_framegen_exists
        ):
            steps.append("fsr4")
        if not self.binary.exists or self.binary.is_stale:
            if "setup" not in steps:
                steps.append("build")
        if self.game_dir_valid and not self.cache.shaders_translated:
            steps.append("shaders")
        if self.game_dir_valid and not self.cache.pipelines_warmed:
            steps.append("warm")
        return steps


def compute_source_id_from_rev_parse(rev_parse_output: str) -> str:
    """Compute the 16-hex `source_id` matching `tools/built.sh::source_id`.

    `tools/built.sh` runs:
        git rev-parse HEAD:crates HEAD:apps HEAD:Cargo.toml HEAD:Cargo.lock HEAD:rust-toolchain.toml | sha256sum | cut -c1-16
    """
    lines = [line.strip() for line in rev_parse_output.splitlines() if line.strip()]
    if len(lines) != 5:
        return ""
    payload = ("\n".join(lines) + "\n").encode("utf-8")
    return hashlib.sha256(payload).hexdigest()[:16]


def locate_victory_binary(repo: Path, expected_source_id: str = "") -> BinaryStatus:
    """Locate release (or diag) `victory.exe` and read its companion `victory.source`."""
    release_exe = repo / "target" / "x86_64-pc-windows-msvc" / "release" / "victory.exe"
    diag_exe = repo / "target" / "x86_64-pc-windows-msvc" / "diag" / "victory.exe"
    if release_exe.is_file():
        exe_path = release_exe
        profile = "release"
    elif diag_exe.is_file():
        exe_path = diag_exe
        profile = "diag"
    else:
        return BinaryStatus(
            exe_path=None,
            profile="release",
            built_source_id="",
            expected_source_id=expected_source_id,
        )

    source_file = exe_path.with_suffix(".source")
    built_id = ""
    if source_file.is_file():
        try:
            built_id = source_file.read_text(encoding="utf-8").strip()
        except OSError:
            built_id = ""
    return BinaryStatus(
        exe_path=exe_path,
        profile=profile,
        built_source_id=built_id,
        expected_source_id=expected_source_id,
    )


def inspect_readiness(
    repo: Path,
    doc: RunConfDocument,
    *,
    expected_source_id: str = "",
    cache: CacheReport | None = None,
) -> ReadinessReport:
    """Build a complete readiness checklist for the dashboard and Prepare tab."""
    cache_report = cache if cache is not None else inspect_cache(repo)
    game_dir = doc.explicit.get("GAME", "")
    game_dir_valid = bool(game_dir) and (Path(game_dir).expanduser() / "game_scarlett_master.exe").is_file()

    deps = repo / "deps"
    mesa_icd_exists = (deps / "mesa-inst" / "share" / "vulkan" / "icd.d" / "radeon_icd.x86_64.json").is_file()
    msvc_sdk_exists = (deps / "msvc" / "VC").is_dir()
    dxc_exists = (deps / "dxc" / "dxil.dll").is_file()
    prefix_exists = (repo / "local" / "prefix" / "drive_c" / "windows" / "system32" / "d3d12.dll").is_file()
    fsr4_upscaler_exists = (deps / "fsr4" / "amd_fidelityfx_upscaler_dx12.dll").is_file()
    fsr4_framegen_exists = (deps / "fsr4" / "amd_fidelityfx_framegeneration_dx12.dll").is_file()

    fsr_eff, _ = doc.effective_value("VICTORY_FSR")
    fsr_host_eff, _ = doc.effective_value("VICTORY_FSR_HOST")
    fg_eff, _ = doc.effective_value("VICTORY_FIDELITYFX_FRAMEGEN")
    fsr4_requested = bool(fsr_eff) or fsr_host_eff == "1"
    framegen_requested = fg_eff == "1"

    binary = locate_victory_binary(repo, expected_source_id=expected_source_id)

    items: list[ReadinessItem] = []

    # 1. Game dump
    if game_dir_valid:
        items.append(
            ReadinessItem(
                step_id="game",
                title="Game Dump Folder",
                status=StepStatus.OK,
                summary=f"Found game_scarlett_master.exe in {game_dir}",
            )
        )
    else:
        items.append(
            ReadinessItem(
                step_id="game",
                title="Game Dump Folder",
                status=StepStatus.NEEDS_ACTION,
                summary=(
                    f"GAME={game_dir} does not contain game_scarlett_master.exe"
                    if game_dir
                    else "Set GAME=/path/to/your/dump so VIctory can locate your game files."
                ),
                action_label="Choose Game Folder",
            )
        )

    # 2. Dependencies & patched Mesa / vkd3d
    missing_deps: list[str] = []
    if not msvc_sdk_exists:
        missing_deps.append("MSVC SDK")
    if not dxc_exists:
        missing_deps.append("DXC DLLs")
    if not mesa_icd_exists:
        missing_deps.append("Patched Mesa RADV")
    if not prefix_exists:
        missing_deps.append("Wine prefix + vkd3d-proton")
    if not missing_deps:
        items.append(
            ReadinessItem(
                step_id="setup",
                title="Patched Drivers & Dependencies",
                status=StepStatus.OK,
                summary="Patched Mesa RADV, vkd3d-proton, Windows SDK, DXC, and Wine prefix are installed.",
            )
        )
    else:
        items.append(
            ReadinessItem(
                step_id="setup",
                title="Patched Drivers & Dependencies",
                status=StepStatus.NEEDS_ACTION,
                summary=f"Missing: {', '.join(missing_deps)}. Run ./setup.sh to download and build them.",
                action_label="Run Setup",
            )
        )

    # 3. FSR 4 DLLs
    if fsr4_upscaler_exists and fsr4_framegen_exists:
        items.append(
            ReadinessItem(
                step_id="fsr4",
                title="AMD FSR 4 & Frame Generation DLLs",
                status=StepStatus.OK,
                summary="Upscaler and Frame Generation DLLs are installed in deps/fsr4/.",
            )
        )
    elif framegen_requested or fsr4_requested:
        items.append(
            ReadinessItem(
                step_id="fsr4",
                title="AMD FSR 4 & Frame Generation DLLs",
                status=StepStatus.NEEDS_ACTION,
                summary="Your run.conf enables FSR 4 or Frame Generation, but deps/fsr4/ DLLs are missing.",
                action_label="Install FSR 4",
            )
        )
    else:
        items.append(
            ReadinessItem(
                step_id="fsr4",
                title="AMD FSR 4 & Frame Generation DLLs",
                status=StepStatus.OPTIONAL,
                summary="Optional — install if you want FSR 4 upscaling or AMD Frame Generation.",
                action_label="Install FSR 4",
            )
        )

    # 4. VIctory binary & victory.source freshness
    if not binary.exists:
        items.append(
            ReadinessItem(
                step_id="build",
                title="VIctory Binary",
                status=StepStatus.NEEDS_ACTION,
                summary="victory.exe has not been compiled yet.",
                action_label="Build VIctory",
            )
        )
    elif binary.is_stale:
        items.append(
            ReadinessItem(
                step_id="build",
                title="VIctory Binary",
                status=StepStatus.NEEDS_ACTION,
                summary=(
                    f"Built from an older commit ({binary.built_source_id or 'unknown'} ≠ "
                    f"{binary.expected_source_id}). Rebuild so ./run.sh play can start."
                ),
                action_label="Rebuild VIctory",
            )
        )
    else:
        src_note = f"source {binary.built_source_id}" if binary.built_source_id else binary.profile
        items.append(
            ReadinessItem(
                step_id="build",
                title="VIctory Binary",
                status=StepStatus.OK,
                summary=f"Up to date ({binary.profile} build, {src_note}).",
            )
        )

    # 5. Shaders
    if cache_report.shaders_translated:
        items.append(
            ReadinessItem(
                step_id="shaders",
                title="Translated Shaders",
                status=StepStatus.OK,
                summary=(
                    f"{cache_report.shader_file_count:,} cached shader files"
                    + (
                        f" · known-shaders.bin present"
                        if cache_report.known_shaders_exists
                        else ""
                    )
                ),
            )
        )
    else:
        items.append(
            ReadinessItem(
                step_id="shaders",
                title="Translated Shaders",
                status=StepStatus.NEEDS_ACTION,
                summary="Shaders have not been translated yet. Run './run.sh shaders' once.",
                action_label="Translate Shaders",
            )
        )

    # 6. Pipeline warming
    active = cache_report.active_folder
    if active and active.pso_count > 0:
        items.append(
            ReadinessItem(
                step_id="warm",
                title="Warmed GPU Pipelines",
                status=StepStatus.OK,
                summary=f"{active.pso_count:,} compiled pipelines ready in active cache ({active.key_hash}).",
            )
        )
    else:
        items.append(
            ReadinessItem(
                step_id="warm",
                title="Warmed GPU Pipelines",
                status=StepStatus.WARNING,
                summary=(
                    "No warmed pipeline cache found yet. Run './run.sh warm' (or first './run.sh play' will learn "
                    "and compile them automatically)."
                ),
                action_label="Warm Pipelines",
            )
        )

    return ReadinessReport(
        repo=repo,
        game_dir=game_dir,
        game_dir_valid=game_dir_valid,
        mesa_icd_exists=mesa_icd_exists,
        msvc_sdk_exists=msvc_sdk_exists,
        dxc_exists=dxc_exists,
        prefix_exists=prefix_exists,
        fsr4_upscaler_exists=fsr4_upscaler_exists,
        fsr4_framegen_exists=fsr4_framegen_exists,
        fsr4_requested=fsr4_requested,
        framegen_requested=framegen_requested,
        binary=binary,
        cache=cache_report,
        items=tuple(items),
    )
