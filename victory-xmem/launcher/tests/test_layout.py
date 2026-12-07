"""Unit tests for proportional responsive layout sizing."""

from __future__ import annotations

import unittest

from victory_launcher.core.layout import compute_proportional_content_width


class ProportionalLayoutTests(unittest.TestCase):
    def test_scales_proportionally_across_small_windowed_and_maximized_widths(self) -> None:
        widths = [
            compute_proportional_content_width(480),
            compute_proportional_content_width(660),
            compute_proportional_content_width(920),
            compute_proportional_content_width(1200),
            compute_proportional_content_width(1660),
            compute_proportional_content_width(2300),
        ]
        # Strictly increasing as the window gets wider (never stuck at 600px!).
        for smaller, larger in zip(widths, widths[1:]):
            self.assertLess(smaller, larger, f"Expected growth in {widths}")

        # Medium/large/maximized widths must be far wider than Libadwaita's 600px clamp.
        self.assertGreater(widths[2], 780)
        self.assertGreater(widths[3], 1000)
        self.assertGreater(widths[4], 1350)
        self.assertGreater(widths[5], 1800)

        # Always leaves side margins (never overflows available width).
        for avail, computed in zip((480, 660, 920, 1200, 1660, 2300), widths):
            self.assertLessEqual(computed, avail - 32)

    def test_respects_max_width_cap_and_handles_non_positive(self) -> None:
        self.assertEqual(compute_proportional_content_width(0), 600)
        self.assertEqual(compute_proportional_content_width(4000, max_width=2000), 2000)


if __name__ == "__main__":
    unittest.main()
