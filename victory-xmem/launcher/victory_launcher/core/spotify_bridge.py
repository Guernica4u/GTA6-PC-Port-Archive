"""Opt-in Linux PipeWire Spotify Radio bridge helper for the `GTA VI Spotify Radio` mod.

Zero GTK dependencies. Detects host `playerctl`, `pactl`, and `parec` tools,
parses live MPRIS track metadata, and builds a cleanly cancellable host helper
command spawned alongside Play and terminated automatically on game exit.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from victory_launcher.core.commands import HostCommand

SPOTIFY_MOD_ID = "spotify-radio"
NOW_PLAYING_REL = Path("local/mods/spotify_now_playing.json")


@dataclass(frozen=True)
class SpotifyBridgeStatus:
    """Host PipeWire/MPRIS tool availability and opt-in status."""

    playerctl_ok: bool
    pactl_ok: bool
    parec_ok: bool
    spotify_mod_installed: bool
    enabled: bool

    @property
    def tools_ready(self) -> bool:
        return self.playerctl_ok and (self.pactl_ok or self.parec_ok)

    @property
    def missing_tools(self) -> tuple[str, ...]:
        missing: list[str] = []
        if not self.playerctl_ok:
            missing.append("playerctl")
        if not self.pactl_ok:
            missing.append("pactl")
        if not self.parec_ok:
            missing.append("parec")
        return tuple(missing)

    @property
    def summary_text(self) -> str:
        if not self.spotify_mod_installed:
            return "Install the GTA VI Spotify Radio mod first to use the PipeWire bridge."
        if not self.tools_ready:
            return f"Missing Linux audio bridge tool(s): {', '.join(self.missing_tools)} (install playerctl & pipewire-pulse/pulseaudio-utils)."
        if self.enabled:
            return "Active on Play: syncs Spotify MPRIS metadata & PipeWire stream cleanly while playing."
        return "Host PipeWire tools ready (playerctl + pactl/parec). Toggle on to auto-start with Play."


def parse_playerctl_metadata(raw: str) -> tuple[str, str, str]:
    """Parse `playerctl -p spotify metadata --format '{{status}}\t{{artist}}\t{{title}}'`."""
    line = raw.strip().splitlines()[0] if raw.strip() else ""
    if not line:
        return ("Stopped", "", "")
    parts = line.split("\t")
    status = parts[0].strip() if len(parts) >= 1 and parts[0].strip() else "Stopped"
    artist = parts[1].strip() if len(parts) >= 2 else ""
    title = parts[2].strip() if len(parts) >= 3 else ""
    return (status, artist, title)


def build_spotify_bridge_command(repo: Path) -> HostCommand:
    """Build a cleanly-terminating PipeWire/MPRIS Spotify metadata bridge helper command.

    Runs only while VIctory Play is active and writes `<repo>/local/mods/spotify_now_playing.json`
    atomically whenever track state changes, exiting cleanly on SIGTERM/SIGINT.
    """
    out_file = repo / NOW_PLAYING_REL
    script = (
        'out="$1"; '
        'mkdir -p "$(dirname "$out")"; '
        'trap "rm -f \\"$out.tmp\\"; exit 0" TERM INT; '
        'prev=""; '
        'while true; do '
        '  raw=$(playerctl -p spotify metadata --format \'{{status}}	{{artist}}	{{title}}\' 2>/dev/null || printf "Stopped\\t\\t"); '
        '  if [ "$raw" != "$prev" ]; then '
        '    prev="$raw"; '
        '    python3 -c \'import json,os,sys; p=sys.argv[1]; parts=(sys.argv[2].split("\\t")+["","",""])[:3]; '
        'tmp=p+".tmp"; open(tmp,"w",encoding="utf-8").write(json.dumps({"status":parts[0],"artist":parts[1],"title":parts[2]})+"\\n"); '
        'os.replace(tmp,p)\' "$out" "$raw"; '
        '  fi; '
        '  sleep 1; '
        'done'
    )
    return HostCommand(
        argv=("sh", "-c", script, "sh", str(out_file)),
        cwd=repo,
    )
