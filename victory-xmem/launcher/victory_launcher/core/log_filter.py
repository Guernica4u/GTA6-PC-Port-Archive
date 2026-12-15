"""Pure-Python log line classification, search filtering, and privacy redaction.

Zero GTK dependencies so every filter category, search query, and redaction rule
can be verified headlessly in unit tests.
"""

from __future__ import annotations

import os
import re
import threading
from collections import deque
from collections.abc import Iterable
from dataclasses import dataclass

from victory_launcher.core.diagnostics import redact

DEFAULT_MAX_BUFFERED_LINES = 6000
DEFAULT_TRIM_SLACK = 500
_VALID_CATEGORIES = frozenset({"all", "errors", "warnings", "game", "build"})

LOG_CATEGORIES: tuple[tuple[str, str], ...] = (
    ("all", "All"),
    ("errors", "Errors"),
    ("warnings", "Warnings"),
    ("game", "Game"),
    ("build", "Build"),
)

_ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
_ERROR_RE = re.compile(
    r"\b(ERROR|FATAL|CRITICAL|PANIC|panicked at|unhandled exception|segfault|segmentation fault|"
    r"exited with code [1-9]|FAILED|error\[E\d+\]|error:|-ENOMEM|Out of memory|Killed process|"
    r"ring .* timeout|GPU reset|Access denied|No such file or directory)\b",
    re.IGNORECASE,
)
_WARN_RE = re.compile(
    r"\b(WARN|WARNING|deprecated|stale|fallback|skipped|missing|mismatch|outdated|refused)\b",
    re.IGNORECASE,
)
_GAME_RE = re.compile(
    r"(INFO\s+stats:|page residency:|mod loaded|victory::|Runtime:|bench_route:|picked_textures|"
    r"texture_late|\[saves\]|VIctory Play|Benchmark)",
    re.IGNORECASE,
)
_BUILD_RE = re.compile(
    r"(Compiling\s|Finished\s|Linking\s|cargo\s|rustc|meson|ninja|clang-cl|setup\.sh|build\.sh|"
    r"install first:|distrobox|nix-shell|git\s+(pull|fetch|checkout|clone)|translate|warming|pipeline)",
    re.IGNORECASE,
)


@dataclass(frozen=True)
class LogFilterResult:
    """Filtered output and counts across categories."""

    lines: tuple[str, ...]
    total_lines: int
    matched_lines: int
    error_count: int
    warning_count: int


def strip_ansi(text: str) -> str:
    if "\x1b" not in text:
        return text
    return _ANSI_RE.sub("", text)


def _classify_clean(clean: str) -> frozenset[str]:
    tags: set[str] = {"all"}
    if _ERROR_RE.search(clean):
        tags.add("errors")
    if _WARN_RE.search(clean):
        tags.add("warnings")
    if _GAME_RE.search(clean):
        tags.add("game")
    if _BUILD_RE.search(clean):
        tags.add("build")
    return frozenset(tags)


def classify_log_line(line: str) -> frozenset[str]:
    """Return all matching category tags for a single log line."""
    return _classify_clean(strip_ansi(line))


def filter_log_lines(
    lines: list[str] | tuple[str, ...],
    *,
    category: str = "all",
    query: str = "",
) -> LogFilterResult:
    """Filter log lines by category (`all|errors|warnings|game|build`) and case-insensitive substring."""
    cat = category if category in _VALID_CATEGORIES else "all"
    needle = query.strip().lower()
    out: list[str] = []
    err_count = 0
    warn_count = 0

    for raw in lines:
        clean = strip_ansi(raw)
        tags = _classify_clean(clean)
        if "errors" in tags:
            err_count += 1
        if "warnings" in tags:
            warn_count += 1
        if cat != "all" and cat not in tags:
            continue
        if needle and needle not in clean.lower():
            continue
        out.append(raw)

    return LogFilterResult(
        lines=tuple(out),
        total_lines=len(lines),
        matched_lines=len(out),
        error_count=err_count,
        warning_count=warn_count,
    )


@dataclass(frozen=True, slots=True)
class _LogEntry:
    raw: str
    clean_lower: str
    tags: frozenset[str]


def _make_entry(raw: str) -> _LogEntry:
    # Strip embedded NUL bytes and terminal ANSI SGR codes so Gtk.TextView never
    # renders [001B] missing-glyph fallback boxes and len(raw) matches TextBuffer offsets.
    safe_raw = raw.replace("\x00", "") if "\x00" in raw else raw
    clean = strip_ansi(safe_raw)
    return _LogEntry(
        raw=clean,
        clean_lower=clean.lower(),
        tags=_classify_clean(clean),
    )


@dataclass(frozen=True)
class LogAppendDelta:
    """Incremental buffer update produced by `IncrementalLogBuffer.append_lines`."""

    appended_text: str
    trimmed_visible_chars: int
    reset_buffer: bool
    total_lines: int
    matched_lines: int
    error_count: int
    warning_count: int


class IncrementalLogBuffer:
    """Bounded ring buffer of pre-classified log lines for O(batch) streaming updates."""

    def __init__(
        self,
        *,
        max_lines: int = DEFAULT_MAX_BUFFERED_LINES,
        trim_slack: int = DEFAULT_TRIM_SLACK,
    ) -> None:
        self.max_lines = max(1, max_lines)
        self.trim_slack = max(0, trim_slack)
        self._entries: deque[_LogEntry] = deque()
        self._category = "all"
        self._query = ""
        self._needle = ""
        self._error_count = 0
        self._warning_count = 0
        self._matched_lines = 0

    @property
    def category(self) -> str:
        return self._category

    @property
    def query(self) -> str:
        return self._query

    def _matches(self, entry: _LogEntry) -> bool:
        if self._category != "all" and self._category not in entry.tags:
            return False
        if self._needle and self._needle not in entry.clean_lower:
            return False
        return True

    def clear(self) -> None:
        self._entries.clear()
        self._error_count = 0
        self._warning_count = 0
        self._matched_lines = 0

    def full_text(self) -> str:
        return "".join(entry.raw for entry in self._entries)

    def visible_result(self) -> LogFilterResult:
        out = tuple(entry.raw for entry in self._entries if self._matches(entry))
        self._matched_lines = len(out)
        return LogFilterResult(
            lines=out,
            total_lines=len(self._entries),
            matched_lines=self._matched_lines,
            error_count=self._error_count,
            warning_count=self._warning_count,
        )

    def set_filter(
        self,
        *,
        category: str | None = None,
        query: str | None = None,
    ) -> LogFilterResult:
        if category is not None:
            self._category = category if category in _VALID_CATEGORIES else "all"
        if query is not None:
            self._query = query.strip()
            self._needle = self._query.lower()
        return self.visible_result()

    def set_text(self, text: str) -> LogFilterResult:
        self.clear()
        if not text:
            return self.visible_result()
        tail = text.splitlines(keepends=True)[-self.max_lines :]
        out: list[str] = []
        for raw in tail:
            entry = _make_entry(raw)
            self._entries.append(entry)
            if "errors" in entry.tags:
                self._error_count += 1
            if "warnings" in entry.tags:
                self._warning_count += 1
            if self._matches(entry):
                out.append(entry.raw)
        self._matched_lines = len(out)
        return LogFilterResult(
            lines=tuple(out),
            total_lines=len(self._entries),
            matched_lines=self._matched_lines,
            error_count=self._error_count,
            warning_count=self._warning_count,
        )

    def append_lines(self, texts: Iterable[str]) -> LogAppendDelta:
        chunks: list[str] = []
        for text in texts:
            if text:
                chunks.extend(text.splitlines(keepends=True))
        if not chunks:
            return LogAppendDelta(
                appended_text="",
                trimmed_visible_chars=0,
                reset_buffer=False,
                total_lines=len(self._entries),
                matched_lines=self._matched_lines,
                error_count=self._error_count,
                warning_count=self._warning_count,
            )

        # Single batch larger than or equal to max_lines: replace with the tail directly.
        if len(chunks) >= self.max_lines:
            tail = chunks[-self.max_lines :]
            self._entries.clear()
            self._error_count = 0
            self._warning_count = 0
            visible_out: list[str] = []
            for raw in tail:
                entry = _make_entry(raw)
                self._entries.append(entry)
                if "errors" in entry.tags:
                    self._error_count += 1
                if "warnings" in entry.tags:
                    self._warning_count += 1
                if self._matches(entry):
                    visible_out.append(entry.raw)
            self._matched_lines = len(visible_out)
            return LogAppendDelta(
                appended_text="".join(visible_out),
                trimmed_visible_chars=0,
                reset_buffer=True,
                total_lines=len(self._entries),
                matched_lines=self._matched_lines,
                error_count=self._error_count,
                warning_count=self._warning_count,
            )

        visible_new: list[str] = []
        for raw in chunks:
            entry = _make_entry(raw)
            self._entries.append(entry)
            if "errors" in entry.tags:
                self._error_count += 1
            if "warnings" in entry.tags:
                self._warning_count += 1
            if self._matches(entry):
                visible_new.append(entry.raw)
                self._matched_lines += 1

        # Hysteresis trim: only evict head once past max_lines + trim_slack.
        # Because len(chunks) < max_lines, every evicted entry predates this call.
        trimmed_visible_chars = 0
        if len(self._entries) > self.max_lines + self.trim_slack:
            excess = len(self._entries) - self.max_lines
            for _ in range(excess):
                old = self._entries.popleft()
                if "errors" in old.tags:
                    self._error_count -= 1
                if "warnings" in old.tags:
                    self._warning_count -= 1
                if self._matches(old):
                    trimmed_visible_chars += len(old.raw)
                    self._matched_lines -= 1

        return LogAppendDelta(
            appended_text="".join(visible_new),
            trimmed_visible_chars=trimmed_visible_chars,
            reset_buffer=False,
            total_lines=len(self._entries),
            matched_lines=self._matched_lines,
            error_count=self._error_count,
            warning_count=self._warning_count,
        )


class LogLineBatcher:
    """Thread-safe queue coalescing high-rate streaming lines into bounded UI flushes."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._queue: deque[str] = deque()
        self._scheduled = False

    def push(self, line: str) -> bool:
        """Enqueue `line`; return True iff the caller should schedule a UI flush."""
        if not line:
            return False
        with self._lock:
            self._queue.append(line)
            if self._scheduled:
                return False
            self._scheduled = True
            return True

    def drain(self, *, max_lines: int = 2000) -> tuple[list[str], bool]:
        """Pop up to `max_lines` queued lines; return `(batch, has_more)`.

        Clears the scheduled flag once drained so future `push` calls schedule a new flush.
        """
        limit = max(1, max_lines)
        with self._lock:
            if not self._queue:
                self._scheduled = False
                return [], False
            if len(self._queue) <= limit:
                batch = list(self._queue)
                self._queue.clear()
                self._scheduled = False
                return batch, False
            batch = [self._queue.popleft() for _ in range(limit)]
            return batch, True

    def drain_all(self) -> list[str]:
        """Drain all pending lines synchronously (e.g. before writing a task exit footer)."""
        with self._lock:
            batch = list(self._queue)
            self._queue.clear()
            self._scheduled = False
            return batch


def redact_log_for_sharing(
    text: str,
    *,
    home: str | None = None,
    user: str | None = None,
) -> str:
    """Strip ANSI codes and redact local home/username paths for safe sharing."""
    clean = strip_ansi(text)
    h = home if home is not None else os.path.expanduser("~")
    u = user if user is not None else (os.environ.get("USER") or "")
    return redact(clean, home=h, user=u)
