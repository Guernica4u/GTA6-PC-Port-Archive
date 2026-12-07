"""Pure responsive layout math for proportional settings and page widths."""

from __future__ import annotations


def compute_proportional_content_width(
    available_width: int,
    *,
    min_margin: int = 16,
    max_width: int = 2000,
) -> int:
    """Compute content-box width proportionally to the available content pane width.

    Replaces Adw.PreferencesPage's fixed 600 px clamp so settings cards scale
    smoothly from compact windows (~600 px) through medium windowed (~900–1100 px)
    up to maximized 1080p/1440p screens (~1450–1950 px).
    """
    if available_width <= 0:
        return 600
    usable = max(240, available_width - 2 * min_margin)
    if available_width <= 560:
        return min(usable, max_width)
    # Smooth proportional fill ratio: ~92% on compact panes down to ~84% on wide panes.
    ratio = max(0.84, min(0.92, 0.94 - (available_width - 560) * 0.00006))
    target = int(round(available_width * ratio))
    floor = min(usable, 320)
    return max(floor, min(usable, max_width, target))
