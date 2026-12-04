#!/usr/bin/env python3
"""VIctory xmem launcher: detects the PC, picks what run.sh is given, and keeps what was set by hand in run.conf.

Without a command it opens its window (GTK 4). What is on Auto is not in run.conf: it is worked out at each start and given
to run.sh behind the mode. What run.conf sets is never replaced by what is worked out here.
"""
import argparse
import functools
import os
import re
import shlex
import shutil
import signal
import statistics
import subprocess
import sys
import time
from collections import namedtuple
from pathlib import Path

ROOT = Path(__file__).resolve().parent
STATE = ROOT / "local"
CONF = ROOT / "run.conf"
TITLE = "game_scarlett_master.exe"  # the file of the game folder that run.sh starts

Hardware = namedtuple("Hardware", "gpu gen vram_gb ram_gb threads cpu screen")
Row = namedtuple("Row", "key label choices help default", defaults=[None, None])
Profile = namedtuple("Profile", "auto summary notes")


class Problem(Exception):
    """Something the user has to fix; shown without a traceback."""


# ---------- run.conf ----------
NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*\Z")
PLAIN = re.compile(r"((?:export[ \t]+)?)([A-Za-z_][A-Za-z0-9_]*)=(.*)\Z", re.S)
ASSIGNED = re.compile(r"(?:^|[\s;&|({])([A-Za-z_][A-Za-z0-9_]*)\+?=([^\n]*)")
# From a line like these on, a line by itself no longer says whether it is run, or is a line at all.
BLOCK = re.compile(r"\s*(?:if|for|while|until|case|select|function)\b|.*<<|.*(?:[({|]|&&)\s*(?:#.*)?$|.*\\$", re.S)


def read_word(text, names):
    """The value of the bash word `text` begins with, and what is behind it. None: it takes more than reading to know."""
    out, i, n = [], 0, len(text)

    def named(at):  # $NAME or ${NAME}, `at` being the $: its value and its end
        m = re.compile(r"\$(?:([A-Za-z_][A-Za-z0-9_]*)|\{([A-Za-z_][A-Za-z0-9_]*)\})").match(text, at)
        if m:
            return names.get(m[1] or m[2], ""), m.end()
        if at + 1 < n and re.match(r"[\w({\[@*#?$!'\"-]", text[at + 1]):
            return None
        return "$", at + 1

    if re.match(r"~(?=[/ \t]|$)", text):
        out, i = [names.get("HOME", "")], 1
    elif text.startswith("~"):
        return None
    while i < n and text[i] not in " \t":
        c = text[i]
        if c == "'":
            end = text.find("'", i + 1)
            if end < 0:
                return None
            out.append(text[i + 1:end])
            i = end + 1
        elif c == '"':
            i += 1
            while True:
                if i >= n or text[i] == "`":
                    return None
                if text[i] == '"':
                    i += 1
                    break
                if text[i] == "\\" and i + 1 < n and text[i + 1] in '$`"\\':
                    out.append(text[i + 1])
                    i += 2
                elif text[i] == "$" and text[i + 1:i + 2] != '"':
                    got = named(i)
                    if got is None:
                        return None
                    out.append(got[0])
                    i = got[1]
                else:
                    out.append(text[i])
                    i += 1
        elif c == "\\":
            if i + 1 >= n:
                return None
            out.append(text[i + 1])
            i += 2
        elif c == "$":
            got = named(i)
            if got is None:
                return None
            out.append(got[0])
            i = got[1]
        elif c in "`;&|<>()" or (c == "~" and text[i - 1:i] == ":"):
            return None
        else:
            out.append(c)
            i += 1
    return "".join(out), text[i:]


class Conf:
    """run.conf as bash would read it, as far as that can be told without running it, and changes that leave the rest of it
    as it is. `values` is what it sets; `fixed` is what it sets in a way only bash can tell (key: what is written)."""

    def __init__(self, text="", names=None, path=None):
        self.path = path
        self.names = dict(os.environ if names is None else names)
        self.names.setdefault("root", str(ROOT))  # env.sh sets it first
        self._read(text)

    @classmethod
    def load(cls, path):
        try:
            return cls(Path(path).read_bytes().decode(errors="surrogateescape"), path=Path(path))
        except FileNotFoundError:
            return cls(path=Path(path))

    def _read(self, text):
        self.text, self.values, self.fixed = text, {}, {}
        self.at, self.fixed_at = {}, {}  # key: the numbers of the lines that set it
        names, opaque = dict(self.names), False
        for i, line in enumerate(self._lines()):
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            m = None if opaque or "\r" in line else PLAIN.match(line)
            word = m and read_word(m[3], names)
            if word and re.match(r"[ \t]*\Z|[ \t]+#", word[1]):
                key = m[2]
                self.values[key] = names[key] = word[0]
                self.fixed.pop(key, None)
                self.at.setdefault(key, []).append(i)
                continue
            for key, written in ASSIGNED.findall(line):
                self.values.pop(key, None)
                self.fixed[key] = written.strip()
                self.fixed_at.setdefault(key, []).append(i)
            opaque = (opaque or bool(BLOCK.match(line)) or any(line.count(q) % 2 for q in "'\"`")
                      or line.count("(") != line.count(")"))

    def _lines(self):
        return self.text.split("\n")

    def get(self, key, default=None):
        return self.values.get(key, self.fixed.get(key, default))

    def set(self, key, value):
        if not NAME.match(key):
            raise Problem(f"{key!r} is not a name run.conf can set")
        if re.search(r"[\n\r\0]", value):
            raise Problem(f"{key}: one line only")
        lines, word = self._lines(), shlex.quote(value)
        if key in self.values:
            i = self.at[key][-1]
            m = PLAIN.match(lines[i])
            behind = read_word(m[3], self.names)[1]
            lines[i] = f"{m[1]}{key}={word}{behind.rstrip()}"
        else:
            if lines[-1]:
                lines.append("")
            lines.insert(len(lines) - 1, f"{key}={word}")
        self._read("\n".join(lines))

    def unset(self, key):
        if key in self.fixed_at:
            raise Problem(f"run.conf line {self.fixed_at[key][-1] + 1} sets {key} in a way of its own: change it there")
        gone = set(self.at.get(key, ()))
        self._read("\n".join(x for i, x in enumerate(self._lines()) if i not in gone))

    def save(self):
        data = self.text.encode(errors="surrogateescape")
        if said := subprocess.run(["bash", "-n"], input=data, capture_output=True).stderr:
            raise Problem(f"run.conf is not written, bash could not read it: {said.decode(errors='replace').strip()}")
        path = self.path.resolve()
        new = path.with_name(path.name + ".new")
        new.write_bytes(data)
        if path.exists():
            shutil.copymode(path, new)
        os.replace(new, path)


# ---------- settings ----------
ON_OFF = (("1", "On"), ("0", "Off"))
# A row's `default` is what a run gets when nothing sets it, as docs/SETTINGS.md and run.conf.default have it (a test holds
# the three together), and "{auto}" in its help is that default's name. Auto picks its own value only for PICKED.
ROWS = (
    Row("VICTORY_PRESET", "Preset", tuple((x, x.capitalize()) for x in ("potato", "low", "medium", "high", "ultra")),
        "A base of settings from presets/, under run.conf: what is set here or in run.conf wins over it.\n"
        "Auto: none. Every preset turns on FSR 4 on Series X, so Auto then picks Series X."),
    Row("CONSOLE", "Console profile", (("series-s", "Series S"), ("series-x", "Series X (heavier)")),
        "Series S (what Auto picks for most cards): lighter.\n"
        "Series X: fuller detail. At 720p, 936p and 1440p it draws the interface too big (issue #24).", "series-x"),
    Row("VICTORY_OUTPUT", "Output size", (("1280x720", "720p"), ("1664x936", "936p"), ("1920x1080", "1080p"),
                                          ("2560x1440", "1440p"), ("3840x2160", "4K"), ("native", "The profile's own")),
        "Auto: 1080p on Series S, 4K on Series X with a 4K screen.\nSeries S stops at the start above 1080p.", "2560x1440"),
    Row("VICTORY_UPSCALER", "Upscaler", (("6", "The game's own"), ("7", "FidelityFX")),
        "On Series S the game would pick FidelityFX, which leaves the world black here unless FSR 4 serves it: Auto gives it its own."),
    Row("VICTORY_RENDER_SCALE", "Render scale", (("0.67", "67%"), ("0.75", "75%"), ("0.8", "80%"), ("1.0", "100%")),
        "Of the output size, before the game's own upscaler. Auto: the game's 67%. Higher is sharper and slower."),
    Row("VICTORY_FSR_HOST", "FSR 4 on Series S", ON_OFF,
        "The card's FSR 4 in place of the game's own FidelityFX, 720p to 1080p, after ./setup.sh fsr4: as fast, sharper.\n"
        "Auto: on once a run here has made FSR 4 (the driver offers it to this card), and on RX 9000.\n"
        "The upscaler above has to be on Auto or FidelityFX."),
    Row("VICTORY_FSR_4K", "FSR 4 on Series X", (("0", "Off"), ("performance", "Performance"), ("balanced", "Balanced"),
                                                 ("quality", "Quality")),
        "After ./setup.sh fsr4. Auto: off, unless the preset turns it on. It goes to the output size, which is 4K while that\n"
        "is on Auto."),
    Row("VICTORY_FRAME_INTERVAL_MS", "Frame limit", (("title", "The game's own"), ("33.333", "30 fps"), ("16.667", "60 fps"),
                                                     ("0", "None")),
        "Auto: the game's own, 30 in the world and 60 in its menus."),
    Row("VICTORY_BVH_BUILDER", "Ray tracing", ON_OFF, "Auto: {auto}, unless the preset turns it off.", "1"),
    Row("VICTORY_BVH_HARDWARE", "Ray tracing on the card", ON_OFF,
        "Auto: the card's own node test where it works. Off: try it if things are black with ray tracing."),
    Row("VICTORY_AMBIENT_MOST", "Light in the shade", (("4", "More (4x)"), ("8", "Much more (8x)"), ("20", "All the sky's (20x)")),
        "Without ray tracing: how much of the game's own sky light the shade keeps, as a multiple of what is estimated\n"
        "from the screen. Auto: {auto}x, the game's own, with which shade by day can be nearly black (issue #141).\n"
        "Higher is brighter; indoors 8 and 20 looked like 2.2. With ray tracing it does nothing.", "2.2"),
    Row("VICTORY_PAGES", "Move memory to the card", ON_OFF, "Auto: on. Off: the game's memory stays where it starts."),
    Row("VICTORY_FULLSCREEN", "Window", (("0", "Windowed"), ("1", "Full screen (borderless)")),
        "Auto: windowed. Full screen scales the picture to the screen."),
    Row("VICTORY_PANEL", "F3 overlay at start", (("full", "Full"), ("compact", "Compact"), ("fps", "Frame rate only"),
                                                 ("off", "Off")), "Auto: {auto}.", "full"),
    Row("VICTORY_NATIVE_INPUT", "Mouse and keyboard", ON_OFF, "Auto: on. A controller works either way."),
    Row("VICTORY_SKIP_BINK", "Skip movies", (("0", "Off"), ("1", "Logos and intro"), ("all", "Menu backgrounds too")),
        "Auto: off. Cutscenes in the game are not affected."),
    Row("MUTE", "Sound", (("0", "On"), ("1", "Muted"))),
)
PICKED = {"CONSOLE", "VICTORY_OUTPUT", "VICTORY_UPSCALER", "VICTORY_FSR_HOST"}


def tip(row):
    """A row's help, with its default's name where it says {auto}."""
    if not row.help:
        return ""
    return row.help.replace("{auto}", dict(row.choices).get(row.default, row.default or ""))


HAS_PLACE = {row.key for row in ROWS} | {"GAME"}


def shown(row, values, fixed, base=None):
    """The names in a row's box, and which of them is the one run.conf asks for. On Auto, what the preset (`base`) gives."""
    names = ["Auto"] + [label for _, label in row.choices]
    if base and row.key in base and row.key not in values and row.key not in fixed:
        x = base[row.key].strip()
        names[0] = f"Auto ({next((label for c, label in row.choices if c == x.lower()), x)}, from the preset)"
    if row.key in fixed:
        return names + [f"{fixed[row.key]} (run.conf)"], len(names)
    if row.key not in values:
        return names, 0
    value = values[row.key].strip()
    for i, (x, _) in enumerate(row.choices, 1):
        if x == value.lower():
            return names, i
    return names + [f"{values[row.key]} (run.conf)"], len(names)


def others(conf):
    return " ".join(f"{k}={shlex.quote(x)}" for k, x in conf.values.items() if k not in HAS_PLACE)


def set_others(conf, text):
    """Makes the switches that have no row those of `text`. All of them or, at the first mistake, none."""
    try:
        pairs = [x.partition("=") for x in shlex.split(text)]
    except ValueError as e:
        raise Problem(f"Other switches: {e}")
    for key, sep, _ in pairs:
        if not sep or not NAME.match(key):
            raise Problem(f"Other switches: NAME=value, with a space between them (not {key!r})")
        if key in HAS_PLACE:
            raise Problem(f"Other switches: {key} has a place of its own in the window")
    wanted = {key: value for key, _, value in pairs}
    new = Conf(conf.text, conf.names, conf.path)
    for key in [k for k in new.values if k not in HAS_PLACE and k not in wanted]:
        new.unset(key)
    for key, value in wanted.items():
        if new.values.get(key) != value:
            new.set(key, value)
    conf._read(new.text)


# ---------- hardware ----------
def find_gpu(drm=Path("/sys/class/drm")):
    """PCI slot and VRAM (GB) of the AMD card with the most memory."""
    best = None
    for dev in drm.glob("card[0-9]*/device"):
        try:
            if (dev / "vendor").read_text().strip() != "0x1002":
                continue
            vram = int((dev / "mem_info_vram_total").read_text())
        except (OSError, ValueError):
            continue
        if best is None or vram > best[1]:
            best = (dev.resolve().name, vram)
    return best and (best[0], round(best[1] / 2**30))


def find_screen(drm=Path("/sys/class/drm")):
    """The size of the largest screen that is connected (a screen's first mode is its own)."""
    sizes = []
    for out in drm.glob("card[0-9]*-*"):
        try:
            if (out / "status").read_text().strip() == "connected":
                if m := re.match(r"(\d+)x(\d+)", (out / "modes").read_text()):
                    sizes.append((int(m[1]), int(m[2])))
        except OSError:
            continue
    return max(sizes, key=lambda s: s[0] * s[1], default=None)


def gpu_generation(name):
    if m := re.search(r"Navi\s*([234])\d", name):
        return f"RDNA{m[1]}"
    m = re.search(r"RX\s*([679])\d{3}\b", name)
    return {"6": "RDNA2", "7": "RDNA3", "9": "RDNA4"}[m[1]] if m else "Unknown"


def get_hardware():
    gpu = find_gpu()
    name, line = "no AMD card found", ""
    if gpu:
        name = "AMD Radeon"
        try:
            line = subprocess.run(["lspci", "-s", gpu[0]], capture_output=True, text=True).stdout
            if m := re.search(r"\[(Radeon[^\]]*)\]", line):
                name = m[1]
        except OSError:
            pass
    meminfo = re.search(r"MemTotal:\s+(\d+)", Path("/proc/meminfo").read_text())
    cpu = re.search(r"model name\s*:\s*(.+)", Path("/proc/cpuinfo").read_text())
    return Hardware(name, gpu_generation(line), gpu[1] if gpu else 0, round(int(meminfo[1]) / 2**20), os.cpu_count() or 1,
                    cpu[1].strip() if cpu else "?", find_screen())


# ---------- Auto ----------
def height(size):
    m = re.match(r"\s*\d+\s*[xX]\s*(\d+)\s*$", size or "")
    return int(m[1]) if m else 0


FSR4_DLL = "deps/fsr4/amd_fidelityfx_upscaler_dx12.dll"
# What a run logs when it made an FSR 4 context; the log keeps its colours between a field's name and its value.
FSR4_MADE = re.compile(rb'upscaler context on the host (?:\x1b\[[0-9;]*m)*provider(?:\x1b\[[0-9;]*m)*=(?:\x1b\[[0-9;]*m)*"4\.')
LOGS_LOOKED_AT = 30


def fsr4_ran():
    """Whether one of the latest runs here made an FSR 4 context: proof the driver offers it to this card, which the card's
    name does not tell (an RX 6750 XT is offered it; an RX 6800 XT was offered FSR 3.1 only, issue #89)."""
    logs = []
    for path in (ROOT / "local/run").glob("play-*.log"):
        try:
            logs.append((path.stat().st_mtime_ns, str(path)))
        except OSError:
            pass
    return _made_fsr4(tuple(sorted(logs, reverse=True)[:LOGS_LOOKED_AT]))


@functools.lru_cache(maxsize=8)
def _made_fsr4(logs):
    for _, path in logs:
        try:
            with open(path, "rb") as f:
                tail = b""
                while chunk := f.read(1 << 20):
                    if FSR4_MADE.search(tail + chunk):
                        return True
                    tail = chunk[-256:]
        except OSError:
            continue
    return False


def interface_fits(size, conf):
    """Whether Series X draws the interface, which is laid out for 4K, in its right size (as resolution.rs decides it)."""
    plane, planes = conf.get("VICTORY_UI_PLANE", "").strip(), conf.get("VICTORY_PLANES", "").strip() != "0"
    if height(size) == 1080:
        return planes and plane != "0"
    if height(size) == 720 and planes and "1" in (plane, conf.get("VICTORY_UI_PLANE_720", "").strip()):
        return True
    return height(size) >= 2160 or height(plane) >= 2160


class Layered:
    """run.conf over its preset (presets/NAME.conf), as run.sh layers them: `get` gives what a run gets of either, `fixed` and
    `values` are run.conf's own, and `whose` says where a value comes from."""

    def __init__(self, conf):
        self.conf, self.fixed = conf, getattr(conf, "fixed", {})
        self.values = getattr(conf, "values", conf)
        self.name = (conf.get("VICTORY_PRESET") or "").strip()
        self.base = {}
        if NAME.match(self.name or "-") and "VICTORY_PRESET" not in self.fixed:
            try:
                self.base = Conf((ROOT / "presets" / f"{self.name}.conf").read_text(errors="replace"), names={}).values
            except OSError:
                pass

    def get(self, key, default=None):
        x = self.conf.get(key)
        return self.base.get(key, default) if x is None else x

    def whose(self, key):
        return "run.conf" if self.conf.get(key) is not None else f"preset {self.name}"


def resolve(hw, conf):
    """What Auto is for this PC, given what was set by hand (`conf`, anything with get). Where nothing is known to be better
    than what run.sh and the game pick by themselves, Auto gives nothing."""
    auto, notes = {}, []
    conf = conf if isinstance(conf, Layered) else Layered(conf)
    # What the profile and the size go by, where only bash can tell it: Auto then picks neither. A wrong guess pairs Series S
    # with a size it stops at.
    fixed = getattr(conf, "fixed", {})
    unsure = [k for k in ("CONSOLE", "VICTORY_OUTPUT", "VICTORY_FSR_4K", "VICTORY_PRESET") if k in fixed]
    output = conf.get("VICTORY_OUTPUT")
    fsr = "VICTORY_FSR_4K" not in unsure and conf.get("VICTORY_FSR_4K", "0").strip().lower() not in ("", "0")
    big = (hw.gen in ("RDNA3", "RDNA4") and hw.vram_gb >= 16 and hw.ram_gb >= 30 and (hw.screen or (0, 0))[1] >= 2160)
    host = not fsr and conf.get("VICTORY_FSR_HOST", "").strip() == "1"
    console = conf.get("CONSOLE")
    if console is None and not unsure:
        console = auto["CONSOLE"] = ("series-x" if fsr or height(output) > 1080 or (output is None and big) else "series-s")
    small = console == "series-s"
    if output is None and not fsr:
        if small:
            output = auto["VICTORY_OUTPUT"] = "1920x1080"
        elif big and not unsure:
            output = auto["VICTORY_OUTPUT"] = "3840x2160"
    upscaler = conf.get("VICTORY_UPSCALER")
    fetched = (ROOT / FSR4_DLL).exists()
    # FSR 4 serves the FidelityFX Series S picks by itself: as fast here as the game's own upscaler, and sharper (RX 6750 XT,
    # 2026-12-02; issue #140). Only where it is fetched and the card is known to be offered it.
    if (small and not fsr and conf.get("VICTORY_FSR_HOST") is None and "VICTORY_UPSCALER" not in fixed
            and (upscaler or "").strip() != "6" and fetched and (hw.gen == "RDNA4" or fsr4_ran())):
        host, auto["VICTORY_FSR_HOST"] = True, "1"
    if upscaler is None and small and not fsr and not host:
        upscaler = auto["VICTORY_UPSCALER"] = "6"
    own = (upscaler or "").strip() == "6"

    size = (output or "").strip() or ("3840x2160" if fsr else "2560x1440")
    if fsr and size == "native":
        size = "3840x2160"
    if small and fsr:
        notes.append("On Series S the game will not start with FSR 4 on Series X: use FSR 4 on Series S.")
    elif small and height(output) > 1080:
        notes.append("Series S stops at the start above 1080p.")
    elif small and not own and not host and "VICTORY_UPSCALER" not in fixed:
        notes.append("On Series S the world was black without the game's own upscaler.")
    if host and (own or not small) and "CONSOLE" not in unsure:
        notes.append("FSR 4 on Series S does nothing " + ("on Series X (PR #51)." if not small else "with the game's own upscaler."))
    if small and "VICTORY_OUTPUT" in unsure:
        notes.append("Series S stops at the start above 1080p, and only bash can tell VICTORY_OUTPUT here.")
    elif unsure and not small:
        notes.append(f"Only bash can tell {' and '.join(unsure)} here, so Auto picks no profile and no size: "
                     "what run.conf does not set is run.sh's own (Series X).")
    if not small and not unsure and height(size) and not interface_fits(size, conf):
        notes.append(f"Series X draws the interface too big at {size} (issue #24): VICTORY_UI_PLANE=3840x2160 gives it its size.")
    if conf.get("VICTORY_AMBIENT_MOST") is not None and conf.get("VICTORY_BVH_BUILDER", "1").strip() != "0":
        notes.append("Light in the shade does nothing with ray tracing on.")
    if (fsr or host) and hw.gen == "RDNA2" and not fsr4_ran():
        notes.append("On RX 6000 FSR 4 may not be offered, and then the game will not start (issue #89).")
    if (fsr or host) and not fetched:
        notes.append("FSR 4 is not fetched yet, and without it the game will not start: ./setup.sh fsr4")
    profile = {"series-s": "Series S", "series-x": "Series X", None: "Series X"}.get(console, console)
    rays = "no ray tracing" if conf.get("VICTORY_BVH_BUILDER", "1").strip() == "0" else "ray tracing"
    return Profile(auto, f"{profile}, {size}{' (FSR)' if fsr or (host and small and not own) else ''}, {rays}", notes)


def effective(hw, conf):
    """Everything a run is given, by name: (value, whose it is). What bash works out is told as it is written."""
    layered = Layered(conf)
    given = {k: (x, f"preset {layered.name}") for k, x in layered.base.items()}
    given.update({k: (conf.get(k), "run.conf") for k in {**conf.values, **conf.fixed}})
    given.update({k: (x, "auto") for k, x in resolve(hw, conf).auto.items()})
    return dict(sorted(given.items()))


_read = None


def unread(conf):
    """The switches of run.conf that no source file here names: of another fork, or misspelt. The game says nothing of them."""
    global _read
    if _read is None:
        _read = set()
        for folder in ("apps", "crates"):
            for path in (ROOT / folder).rglob("*.rs"):
                _read.update(re.findall(r'"(VICTORY_[A-Z0-9_]+)"', path.read_text(errors="replace")))
    return [k for k in {**conf.values, **conf.fixed} if k.startswith("VICTORY_") and k not in _read]


# ---------- running ----------
def exe(conf):
    if conf.get("EXE"):
        return Path(conf.get("EXE"))
    target = ROOT / "target/x86_64-pc-windows-msvc"
    return next((p for p in (target / "release/victory.exe", target / "diag/victory.exe") if p.exists()), target / "release/victory.exe")


DRIVER = ROOT / "deps/mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json"


def running(proc=Path("/proc")):
    """The systemd scopes of the runs of this checkout, whoever started them."""
    script, found = str(ROOT / "tools/play-wine.sh").encode(), set()
    for d in proc.glob("[0-9]*"):
        try:
            m = re.search(r"/(um-(?:play|warm|shaders)-\d+\.scope)", (d / "cgroup").read_text())
            if m and script in (d / "cmdline").read_bytes().split(b"\0"):
                found.add(m[1])
        except OSError:
            pass
    return found


def check_ready(conf):
    game = conf.get("GAME")
    if not game:
        raise Problem("Set the game folder first, the one of your own dump: launcher.py set GAME=/path/to/your/dump")
    if "GAME" in conf.values and not (Path(game) / TITLE).is_file():
        raise Problem(f"There is no {TITLE} in {game}: set the game folder to that of your own dump")
    if ("EXE" not in conf.fixed and not exe(conf).is_file()) or not DRIVER.exists():
        raise Problem("Not built yet: launcher.py setup (or ./setup.sh)")
    if running():
        raise Problem("The game is running already (or its shaders are being prepared). Stop it first.")


def run_log(mode):
    """The log of a run where run.sh would put it: run.sh makes none itself when it is already being written to a file."""
    folder = STATE / "run"
    folder.mkdir(parents=True, exist_ok=True)
    log = folder / f"{mode}-{time.strftime('%Y%m%d-%H%M%S')}.log"
    last = folder / "last.log"
    last.unlink(missing_ok=True)
    last.symlink_to(log)
    return log


def cmd_run(a):
    conf, hw = Conf.load(CONF), get_hardware()
    profile = resolve(hw, conf)
    # (Under the preset and run.conf, as run.sh layers it: an argument would be over them, also after the F1 menu's restart.)
    auto = " ".join(f"{k}={x}" for k, x in profile.auto.items())
    command, env = [str(ROOT / "run.sh"), a.cmd], {**os.environ, "VICTORY_AUTO": auto}
    if a.dry_run:
        print(f"# {profile.summary}\nVICTORY_AUTO={shlex.quote(auto)} {shlex.join(command)}")
        return 0
    check_ready(conf)
    head = [f"launcher: {hw.gpu} ({hw.gen}, {hw.vram_gb} GB), {hw.cpu}, {hw.ram_gb} GB RAM"]
    # (Not the folder: logs are passed around.)
    head += [f"launcher: {k}={x} ({whose})" for k, (x, whose) in effective(hw, conf).items() if k not in ("GAME", "EXE", "PROTON")]
    head = "\n".join(head) + "\n"
    if os.path.isfile("/proc/self/fd/1"):  # the window's, which is the log
        print(head, end="", flush=True)
        os.chdir(ROOT)
        os.execve(command[0], command, env)
    log = run_log(a.cmd)
    log.write_text(head)
    with open(log, "ab") as out, open(log, "rb") as seen:
        child = subprocess.Popen(command, cwd=ROOT, env=env, stdout=out, stderr=subprocess.STDOUT)
        while True:
            try:
                ended = child.poll() is not None
                data = seen.read()
                sys.stdout.buffer.write(data)
                sys.stdout.flush()
                if ended and not data:
                    return child.returncode
                time.sleep(0.1)
            except KeyboardInterrupt:  # the run was told too, by the terminal
                pass


def cmd_setup(a):
    return subprocess.run([str(ROOT / "setup.sh"), *a.steps], cwd=ROOT).returncode


def cmd_fix_shaders(a):
    if running():
        raise Problem("Close the game first.")
    cache = STATE / "cache"
    if not cache.exists():
        print("There is no shader cache to reset.")
        return 0
    old = STATE / f"cache-old-{time.strftime('%Y%m%d-%H%M%S')}"
    cache.rename(old)
    for path in sorted(STATE.glob("cache-old-*"))[:-1]:
        shutil.rmtree(path)
    print(f"Shader cache moved to {old.name}. The next play prepares it anew: several minutes.")
    return 0


def cmd_set(a):
    conf = Conf.load(CONF)
    before = conf.text
    for pair in a.pairs:
        key, sep, value = pair.partition("=")
        if not sep:
            raise Problem(f"Use NAME=value, or NAME=Auto, not {pair!r}")
        put(conf, key, None if value.strip().lower() in ("", "auto") else value)
    if conf.text != before:
        conf.save()
    print("\n".join(f"{k}={conf.get(k)}" for k in {**conf.values, **conf.fixed}))
    return 0


def put(conf, key, value):
    """One setting; None is Auto."""
    if key == "GAME" and value:
        value = os.path.abspath(os.path.expanduser(value))
    if value is None:
        conf.unset(key)
    elif conf.values.get(key) != value:
        conf.set(key, value)


def cmd_doctor(a):
    conf, hw = Conf.load(CONF), get_hardware()
    profile, failed = resolve(hw, conf), []

    def say(ok, text, fix="", needed=True):
        print(f"[{'ok' if ok else 'FAIL' if needed else 'warn'}] {text}" + (f"  -> {fix}" if fix and not ok else ""))
        if needed and not ok:
            failed.append(text)

    screen = "x".join(map(str, hw.screen)) if hw.screen else "no screen found"
    print(f"{hw.gpu} ({hw.gen}, {hw.vram_gb} GB) | {hw.cpu}, {hw.threads} threads, {hw.ram_gb} GB RAM | {screen}")
    print(f"this run: {profile.summary}")
    for key, (value, whose) in effective(hw, conf).items():
        print(f"  {key}={value} ({whose})")
    game = conf.get("GAME")
    say(hw.gen != "Unknown", "AMD RX 6000 or newer", "not tested", needed=False)
    say(exe(conf).is_file(), f"victory.exe: {exe(conf)}", "launcher.py setup", needed="EXE" not in conf.fixed)
    say(DRIVER.exists(), "the patched Mesa", "launcher.py setup mesa")
    say((STATE / "prefix/system.reg").exists(), "the Wine prefix", "launcher.py setup prefix", needed=False)
    say(bool(game) and (Path(game) / TITLE).is_file(), f"game folder: {game or '(not set)'}",
        "launcher.py set GAME=/path/to/your/dump", needed="GAME" not in conf.fixed)
    for tool in ("systemd-run", "unshare"):
        say(bool(shutil.which(tool)), tool, "install it")
    # (As run.sh has it: env.sh picks, with run.conf.)
    said = subprocess.run(["bash", "-c", 'source "$0" >/dev/null 2>&1; echo "${PROTON_DIR:-$WINE_BIN}"', str(ROOT / "env.sh")],
                          capture_output=True, text=True).stdout.strip()
    say(bool(said), f"Proton or Wine: {said or 'none'}", "install Proton, or set PROTON")
    say(Path("/dev/ntsync").exists(), "ntsync", "slower locks: load the ntsync module", needed=False)
    for note in profile.notes:
        say(False, note, needed=False)
    for key in unread(conf):
        say(False, f"{key} is in run.conf, but nothing here reads it", needed=False)
    return 1 if failed else 0


# ---------- frame times ----------
NOT_TEXT = re.compile(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)?)|[\x00-\x08\x0b-\x1f\x7f]")
FrameStats = namedtuple("FrameStats", "samples median lowest preparing_ms gpu_wait_ms")


def frame_stats(path, min_draws=500):
    """Of the log's `stats: frame` lines, those of the 3D world: menus and loading run at the limit and hide its rate."""
    rows = []
    with open(path, errors="replace") as f:
        for line in f:
            if "stats" in line and "frame" in line:
                row = dict(re.findall(r"(\w+)=([\d.]+)", NOT_TEXT.sub("", line)))
                if float(row.get("draws", 0)) >= min_draws and "fps" in row:
                    rows.append({k: float(x) for k, x in row.items()})
    if not rows:
        return None

    def middle(key):
        return statistics.median(r.get(key, 0.0) for r in rows)

    return FrameStats(len(rows), middle("fps"), min(r["fps"] for r in rows), middle("preparing_ms"), middle("gpu_wait_ms"))


def run_settings(path):
    """The settings a run's log begins with."""
    found = {}
    with open(path, errors="replace") as f:
        for line in f:
            if not line.startswith("launcher: "):
                break
            if m := re.match(r"launcher: (\w+)=(.*) \((?:run\.conf|auto)\)$", line):
                found[m[1]] = m[2]
    return found


def compare(paths):
    """A line for each run: its frame rate in the world and, of several, the settings that are not the same in all."""
    settings = [run_settings(p) for p in paths]
    differ = sorted({k for s in settings for k in s if len({x.get(k) for x in settings}) > 1})
    lines = []
    for path, s in zip(paths, settings):
        r = frame_stats(path)
        text = (f"{r.samples} samples in the world, median {r.median:.1f} fps, lowest {r.lowest:.1f}, preparing {r.preparing_ms:.1f} ms, "
                f"waiting for the card {r.gpu_wait_ms:.1f} ms" if r else "nothing in the world")
        lines.append(f"{Path(path).name}: {text}" + "".join(f" | {k}={s[k]}" if k in s else f" | {k} unset" for k in differ))
    return lines


def cmd_fps(a):
    files = [Path(x) for x in a.files] or sorted((STATE / "run").glob("play-*.log"))[-1:]
    if not files:
        raise Problem("No play-*.log in local/run yet: play first.")
    print("\n".join(compare(files)))
    return 0


# ---------- window ----------
GAME_LOG = re.compile(r"\d{4}-\d\d-\d\dT\S+ +(TRACE|DEBUG|INFO|WARN) |[\d.]+:[0-9a-f]{4}:[0-9a-f]{4}:info:")


class Session:
    """What the window holds and does. Commands run in processes of their own, with their output in a file, so that the
    game goes on when the window is closed."""

    def __init__(self):
        self.hw, self.conf = get_hardware(), Conf.load(CONF)
        self.child = None
        self.stopping = 0.0  # until when runs of this checkout are ended wherever they come up
        self.log, self.at = STATE / "run/launcher.log", 0  # how far it has been read

    def profile(self):
        return resolve(self.hw, self.conf)

    def changed(self):
        """Takes up what was written into run.conf elsewhere. Whether there was any."""
        new = Conf.load(CONF)
        old, self.conf = self.conf, new
        return new.text != old.text

    def edit(self, change):
        """Changes run.conf as it is now on the disk. With a mistake in it, nothing is changed."""
        conf = Conf.load(CONF)
        before = conf.text
        change(conf)
        if conf.text != before:
            conf.save()
        self.conf = conf

    def set(self, key, value):
        self.edit(lambda conf: put(conf, key, value))

    def start(self, command):
        if self.busy():
            raise Problem("Something is running already (the game may still be starting). Stop it first.")
        self.changed()
        is_run = command in ("play", "warm", "shaders")
        if is_run:
            check_ready(self.conf)
        self.log = run_log(command) if is_run else STATE / "run/launcher.log"
        self.log.parent.mkdir(parents=True, exist_ok=True)
        self.at = 0
        with open(self.log, "wb") as out:
            self.child = subprocess.Popen([sys.executable, str(ROOT / "launcher.py"), command], stdin=subprocess.DEVNULL, stdout=out,
                                          stderr=subprocess.STDOUT, start_new_session=True, cwd=ROOT,
                                          env={**os.environ, "PYTHONUNBUFFERED": "1"})

    def code(self):
        """The exit code of the last command; None while it runs, and before the first one."""
        return self.child.poll() if self.child else None

    def busy(self):
        alive = bool(self.child and self.child.poll() is None)
        scopes = running()
        if self.stopping:
            # Not with a plain signal: a frozen game does not answer one.
            for scope in scopes:
                subprocess.run(["systemctl", "--user", "kill", "--signal=SIGKILL", scope], capture_output=True)
            if time.monotonic() > self.stopping:
                self.stopping = 0.0
        return bool(self.stopping or alive or scopes)

    def stop(self):
        """Ends the command that runs, then the game, and for a moment longer: one that was just being started is not there
        to be seen yet."""
        if self.child and self.child.poll() is None:
            os.killpg(self.child.pid, signal.SIGTERM)
        self.stopping = time.monotonic() + 3
        self.busy()

    def news(self, most=256 * 1024):
        """What the last command wrote since this was last called, without its colors and the log of the game (which stays
        in the file)."""
        ended = not self.busy()  # (asked first: what it writes last is read then too)
        try:
            with open(self.log, "rb") as f:
                size = f.seek(0, os.SEEK_END)
                cut = size - self.at > most
                self.at = size - most if cut else min(self.at, size)
                f.seek(self.at)
                data = f.read(size - self.at)
        except OSError:
            return ""
        data = data if ended else data[:data.rfind(b"\n") + 1]  # half a line is left for the next time
        self.at += len(data)
        text = data.decode(errors="replace").replace("\r\n", "\n").replace("\r", "\n")
        if cut:
            text = text.partition("\n")[2]
        lines = NOT_TEXT.sub("", text).split("\n")
        return "\n".join(x for x in lines if not GAME_LOG.match(x))


CSS = """
window { background: #141416; color: #e6e6e8; }
.brand { color: #ed1c24; font-size: 26pt; font-weight: 600; }
.muted { color: #96969c; }
.notes { color: #e0a94a; }
.play { background: #ed1c24; color: white; font-size: 14pt; font-weight: 600; border-radius: 0; min-height: 44px; }
.play:hover { background: #ff3b43; }
.play:disabled { background: #5a2024; color: #b0b0b4; }
.tool { background: #26262a; color: #e6e6e8; border: 1px solid #46161a; border-radius: 0; font-size: 9pt; min-height: 28px; padding: 0 8px; }
.tool:hover { background: #34343a; }
.tool:disabled { color: #6a6a70; }
dropdown > button, entry { background: #26262a; color: #e6e6e8; border: 1px solid #46464c; border-radius: 0; min-height: 26px;
                           padding-top: 0; padding-bottom: 0; box-shadow: none; }
textview, textview text { background: #0c0c0e; color: #c8c8cc; font-family: monospace; font-size: 9pt; }
"""


def window():
    # Drawn on the CPU: a window drawn on the card would take some of the video memory the game is short of.
    os.environ.setdefault("GSK_RENDERER", "cairo")
    try:
        import gi
        gi.require_version("Gdk", "4.0")
        gi.require_version("Gtk", "4.0")
        from gi.repository import Gdk, Gio, GLib, Gtk
        ok = (Gtk.get_major_version(), Gtk.get_minor_version()) >= (4, 10)
    except (ImportError, ValueError):
        ok = False
    if not ok:
        raise Problem("The window needs GTK 4.10 or newer for Python. On Arch: sudo pacman -S gtk4 python-gobject. "
                      "Everything in it is also a command: launcher.py --help")
    if not Gdk.Display.get_default():
        raise Problem("There is no display to open a window on. Everything in it is also a command: launcher.py --help")

    def named(widget, *classes):
        for name in classes:
            widget.add_css_class(name)
        return widget

    def wrapped(*classes):
        return named(Gtk.Label(xalign=0, wrap=True, max_width_chars=1, hexpand=True), *classes)

    class Window(Gtk.Window):
        def __init__(self):
            super().__init__(title="VIctory xmem", resizable=False)
            self.session = Session()
            self.boxes, self.tools, self.filled = {}, [], {}
            self.was_busy, self.game, self.filling, self.told_end = False, False, True, True
            css = Gtk.CssProvider()
            css.load_from_data(CSS.encode())
            Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
            theme = Gtk.Settings.get_default()
            theme.set_property("gtk-enable-animations", False)  # with them, the output rolls by at each line it gets
            if theme.find_property("gtk-interface-color-scheme"):  # GTK 4.20 and newer
                theme.set_property("gtk-interface-color-scheme", Gtk.InterfaceColorScheme.DARK)
            else:
                theme.set_property("gtk-application-prefer-dark-theme", True)

            hw = self.session.hw
            page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin_top=12, margin_bottom=16, margin_start=22,
                           margin_end=22)
            head = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
            head.append(named(Gtk.Label(label="VIctory xmem", xalign=0), "brand"))
            screen = f", {hw.screen[0]}x{hw.screen[1]}" if hw.screen else ""
            for line in (f"{hw.gpu} ({hw.gen}, {hw.vram_gb} GB)", f"{hw.cpu}, {hw.ram_gb} GB RAM{screen}"):
                head.append(named(Gtk.Label(label=line, xalign=0), "muted"))
            page.append(head)
            self.pages = Gtk.Stack(vexpand=True)
            self.pages.add_named(self.settings(), "settings")
            self.pages.add_named(self.told(), "output")
            page.append(self.pages)
            self.summary, self.notes = wrapped("muted"), wrapped("notes")
            page.append(self.summary)
            page.append(self.notes)
            self.play = named(Gtk.Button(label="PLAY"), "play")
            self.play.connect("clicked", lambda _: self.stop() if self.was_busy else self.start("play"))
            page.append(self.play)
            page.append(self.buttons())

            self.set_child(page)
            self.connect("close-request", self.closed)
            self.fill()
            self.look()
            GLib.timeout_add(500, self.look)

        def settings(self):
            grid = Gtk.Grid(row_spacing=8, column_spacing=12)
            for y, row in enumerate(ROWS):
                label = Gtk.Label(label=row.label + (" (?)" if row.help else ""), xalign=0, width_request=180)
                box = Gtk.DropDown.new_from_strings(["Auto"])
                box.set_hexpand(True)
                for widget in (label, box):
                    widget.set_tooltip_text(f"{tip(row)}\n({row.key})")
                box.connect("notify::selected", self.picked, row)
                grid.attach(label, 0, y, 1, 1)
                grid.attach(box, 1, y, 2, 1)
                self.boxes[row.key] = box
            self.folder = Gtk.Entry(hexpand=True, width_request=230, placeholder_text="/path/to/your/dump")
            pick = named(Gtk.Button(label="...", width_request=65), "tool")
            pick.connect("clicked", self.pick_folder)
            self.extra = Gtk.Entry(hexpand=True, placeholder_text="NAME=value NAME=value")
            self.extra.set_tooltip_text("What else run.conf sets, with a space between: VICTORY_AMBIENT=0.5 RADV_DEBUG='a b'")
            for entry in (self.folder, self.extra):
                entry.connect("activate", lambda _: self.read_or_say())
            y = len(ROWS)
            grid.attach(Gtk.Label(label="Game folder", xalign=0), 0, y, 1, 1)
            grid.attach(self.folder, 1, y, 1, 1)
            grid.attach(pick, 2, y, 1, 1)
            grid.attach(Gtk.Label(label="Other switches", xalign=0), 0, y + 1, 1, 1)
            grid.attach(self.extra, 1, y + 1, 2, 1)
            # On a screen too low for them all, the settings scroll and PLAY stays in sight.
            heights = [m.get_geometry().height for m in Gdk.Display.get_default().get_monitors()]
            scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, propagate_natural_height=True,
                                        propagate_natural_width=True, max_content_height=max(200, min(heights or [1080]) - 420))
            scroll.set_child(grid)
            return scroll

        def told(self):
            self.text = Gtk.TextView(editable=False, cursor_visible=False, wrap_mode=Gtk.WrapMode.WORD_CHAR, left_margin=8,
                                     right_margin=8, top_margin=8, bottom_margin=8)
            scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
            scroll.set_child(self.text)
            self.told_at = scroll.get_vadjustment()
            buffer = self.text.get_buffer()
            self.told_end_mark = buffer.create_mark(None, buffer.get_end_iter(), False)
            return scroll

        def tell(self, text):
            """Adds to the output, which stays at its end unless it was scrolled up to read."""
            at, buffer = self.told_at, self.text.get_buffer()
            # (With a page of 0 it is not laid out yet. The two lines are what the view may still have to lay out.)
            follow = not at.get_page_size() or at.get_value() + at.get_page_size() >= at.get_upper() - 40
            buffer.insert(buffer.get_end_iter(), text)
            if (over := buffer.get_line_count() - 2000) > 0:
                buffer.delete(buffer.get_start_iter(), buffer.get_iter_at_line(over)[1])
            if follow:
                self.to_end()
                GLib.timeout_add(100, self.to_end)  # a lot of text at once is not laid out yet at the first

        def to_end(self):
            self.text.scroll_to_mark(self.told_end_mark, 0, False, 0, 1)
            return False

        def buttons(self):
            row = Gtk.Box(spacing=4)

            def add(text, tip, act, tool=True):
                button = named(Gtk.Button(label=text, hexpand=True), "tool")
                button.set_tooltip_text(tip)
                button.connect("clicked", lambda _: act())
                row.append(button)
                if tool:
                    self.tools.append(button)
                return button

            add("Shaders", "Translates the shaders of your dump (once)", lambda: self.start("shaders"))
            add("Warm", "Prepares the pipelines of earlier sessions ahead of time", lambda: self.start("warm"))
            add("Fix Shaders", "Moves the shader cache aside so it is rebuilt", self.fix_shaders)
            add("Set up", "Fetches and builds what is missing", self.set_up)
            add("Check PC", "Says what is missing, and what a run is given", lambda: self.start("doctor"))
            add("FPS", "Frame rate in the 3D world of the last run", lambda: self.start("fps"))
            add("Logs", "Opens the folder of the logs", self.open_logs, tool=False)
            self.turn = add("Output", "What the last command said", lambda: self.show_page(
                "settings" if self.pages.get_visible_child_name() == "output" else "output"), tool=False)
            return row

        def say(self, text, detail=""):
            Gtk.AlertDialog(message=text, detail=detail, modal=True).show(self)

        def ask(self, text, detail, yes, act):
            dialog = Gtk.AlertDialog(message=text, detail=detail, modal=True, buttons=["Cancel", yes], cancel_button=0,
                                     default_button=0)

            def answered(_, result):
                try:
                    if dialog.choose_finish(result) == 1:
                        act()
                except GLib.Error:  # closed without an answer
                    pass

            dialog.choose(self, None, answered)

        def fill(self):
            """Shows what run.conf says. What is being typed is left alone."""
            self.filling = True
            conf = self.session.conf
            for row in ROWS:
                box = self.boxes[row.key]
                names, at = shown(row, conf.values, conf.fixed, Layered(conf).base)
                model = box.get_model()
                if [model.get_string(i) for i in range(model.get_n_items())] != names:
                    box.set_model(Gtk.StringList.new(names))
                box.set_selected(at)
            for entry, text in ((self.folder, conf.get("GAME", "")), (self.extra, others(conf))):
                if entry.get_text() == self.filled.get(entry, ""):
                    entry.set_text(text)
                    self.filled[entry] = text
            self.filling = False
            profile = self.session.profile()
            self.summary.set_label(f"This run: {profile.summary}")
            notes = list(profile.notes)
            if names := unread(conf):
                notes.append(f"Nothing here reads {', '.join(names)} (run.conf).")
            if not (STATE / "cache/shaders").exists():
                notes.append("The first time, press Shaders before PLAY.")
            self.notes.set_label("\n".join(notes))
            self.notes.set_visible(bool(notes))

        def picked(self, box, _, row):
            at = box.get_selected()
            if self.filling or at > len(row.choices):
                return
            try:
                self.session.set(row.key, row.choices[at - 1][0] if at else None)
            except (Problem, OSError) as e:
                self.say(str(e))
            GLib.idle_add(self.fill)  # (the box is still telling of its choice)

        def read(self):
            """Writes what was typed."""
            for entry, act in ((self.folder, lambda text: self.session.set("GAME", text or None)),
                               (self.extra, lambda text: self.session.edit(lambda conf: set_others(conf, text)))):
                text = entry.get_text().strip()
                if text != self.filled.get(entry, ""):
                    act(text)
                    self.filled[entry] = entry.get_text()
            self.fill()

        def read_or_say(self):
            try:
                self.read()
                return True
            except (Problem, OSError) as e:
                self.say(str(e))
                return False

        def start(self, command):
            if not self.read_or_say():
                return
            try:
                self.session.start(command)
            except (Problem, OSError) as e:
                self.say(str(e))
                return
            finally:
                self.fill()
            self.game = command == "play"
            self.told_end = False
            self.text.get_buffer().set_text("")
            self.show_page("output")
            self.look(once=True)

        def stop(self):
            self.ask("Stop it?", "The game ends at once. What it has not saved is lost.", "Stop", self.session.stop)

        def fix_shaders(self):
            self.ask("Move the shader cache aside?", "Every shader is built again (long, and several GB). The newest cache that "
                     "was moved aside is kept, older ones are deleted.", "Move it", lambda: self.start("fix-shaders"))

        def set_up(self):
            self.ask("Fetch and build what is missing?", "Mesa, vkd3d-proton, the Windows SDK and VIctory itself (setup.sh). "
                     "The first time it takes long; what is done already is skipped.", "Set up", lambda: self.start("setup"))

        def pick_folder(self, _):
            dialog = Gtk.FileDialog(title="Game folder", modal=True)
            now = self.folder.get_text().strip()
            if now and Path(now).is_dir():
                dialog.set_initial_folder(Gio.File.new_for_path(now))

            def chosen(_, result):
                try:
                    self.folder.set_text(dialog.select_folder_finish(result).get_path())
                except GLib.Error:  # cancelled
                    return
                self.read_or_say()

            dialog.select_folder(self, None, chosen)

        def open_logs(self):
            (STATE / "run").mkdir(parents=True, exist_ok=True)
            Gtk.FileLauncher(file=Gio.File.new_for_path(str(STATE / "run"))).launch(self, None, None)

        def show_page(self, name):
            self.pages.set_visible_child_name(name)
            self.turn.set_label("Settings" if name == "output" else "Output")

        def look(self, once=False):
            """Twice a second: what runs, what it says, and what was written into run.conf."""
            busy = self.session.busy()
            if busy != self.was_busy or once:
                ended, self.was_busy = self.was_busy and not busy, busy
                self.play.set_label("STOP" if busy else "PLAY")
                for button in self.tools:
                    button.set_sensitive(not busy)
                if ended and self.game and self.session.code() == 0:
                    self.show_page("settings")
                if ended:
                    self.fill()
            self.play.set_sensitive(not self.session.stopping)
            if self.session.changed():
                self.fill()
            text = self.session.news()
            if not busy and not self.told_end:
                self.told_end = True
                if code := self.session.code():
                    text += "\n(stopped)\n" if code < 0 else f"\n(ended with code {code})\n"
            if text:
                self.tell(text)
            return not once

        def closed(self, *_):
            try:
                self.read()
            except (Problem, OSError):
                pass
            return False

    return Window()


def cmd_window(a):
    w = window()
    from gi.repository import GLib
    loop = GLib.MainLoop()
    w.connect("close-request", lambda *_: loop.quit())
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGINT, loop.quit)
    w.present()
    loop.run()
    return 0


def main():
    p = argparse.ArgumentParser(prog="launcher.py", description=__doc__.splitlines()[0])
    p.set_defaults(fn=cmd_window)
    sub = p.add_subparsers(dest="cmd")
    for name, fn, text in (("config", cmd_window, "open the window (the same as no command)"),
                           ("play", cmd_run, "start the game"), ("warm", cmd_run, "prepare the pipelines of earlier sessions"),
                           ("shaders", cmd_run, "translate the shaders of the dump"),
                           ("setup", cmd_setup, "fetch and build what is missing (setup.sh)"),
                           ("doctor", cmd_doctor, "check this PC, and show what a run is given"),
                           ("fix-shaders", cmd_fix_shaders, "move the shader cache aside so it is rebuilt"),
                           ("set", cmd_set, "show or change run.conf (NAME=value, NAME=Auto)"),
                           ("fps", cmd_fps, "frame rate in the world of the last run, or of the logs named")):
        c = sub.add_parser(name, help=text, description=text)
        c.set_defaults(fn=fn)
        if fn is cmd_run:
            c.add_argument("--dry-run", action="store_true", help="print what would be run and stop")
        elif name == "setup":
            c.add_argument("steps", nargs="*", metavar="STEP", help="as of setup.sh (default: all)")
        elif name == "set":
            c.add_argument("pairs", nargs="*", metavar="NAME=value")
        elif name == "fps":
            c.add_argument("files", nargs="*")
    a = p.parse_args()
    try:
        return a.fn(a)
    except Problem as e:
        print(f"launcher: {e}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    sys.exit(main())
