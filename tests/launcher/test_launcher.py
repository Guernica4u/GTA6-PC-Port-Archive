"""Tests for launcher.py. Run: python3 -B -m unittest discover -s tests/launcher"""
import importlib.machinery
import importlib.util
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "launcher.py"


def load(script=SCRIPT, name="launcher"):
    sys.dont_write_bytecode = True
    loader = importlib.machinery.SourceFileLoader(name, str(script))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    sys.modules[name] = module
    loader.exec_module(module)
    return module


v = load()


def hw(vram=12, ram=31, gen="RDNA2", screen=(1920, 1080)):
    return v.Hardware(gpu="a card", gen=gen, vram_gb=vram, ram_gb=ram, threads=16, cpu="cpu", screen=screen)


class Temp(unittest.TestCase):
    def setUp(self):
        self._t = tempfile.TemporaryDirectory()
        self.addCleanup(self._t.cleanup)
        self.root = Path(self._t.name)


def bash_reads(text, keys):
    """What bash itself makes of a run.conf: the judge of what the parser says."""
    with tempfile.NamedTemporaryFile("w", suffix=".conf") as f:
        f.write(text)
        f.flush()
        show = "".join(f'if [ -n "${{{k}+x}}" ]; then printf "%s\\0" "{k}=${k}"; fi\n' for k in keys)
        out = subprocess.run(["bash", "-c", f"source {f.name}\n{show}"], capture_output=True, text=True,
                             env={"PATH": os.environ["PATH"], "HOME": "/home/someone"}).stdout
    return dict(x.split("=", 1) for x in out.split("\0") if x)


class Reading(unittest.TestCase):
    """A run.conf is a bash file: what is shown must be what the run gets."""

    PLAIN = (
        "GAME=/path/to/dump\n",
        "# a comment\n\nCONSOLE=series-s\n",
        "CONSOLE=series-s # why\n",
        "A=a#b\n",
        "A='one two' \nB=\"three four\"\n",
        "A=one\\ two\n",
        "export A=1\n",
        "A=1\nA=2\n",
        "A=\n",
        "A=''\n",
        "A=x'y'\"z\"\n",
        "GAME=$HOME/dump\nB=\"${HOME}/b\"\nC='$HOME'\n",
        "GAME=~/dump\n",
        "A=1\nB=$A-$A\n",
        "A=$NOT_SET_ANYWHERE/x\n",
        "A=\"a\\\"b\\\\c\\$d\"\n",
        "A=1",
        "A=5$\n",
        "  # an indented comment\nA=1\n",
        "A=x=y\n",
        "A=1\u00a0\n",
        "A=\u00a0x\n",
    )

    def test_says_what_bash_says(self):
        for text in self.PLAIN:
            with self.subTest(text):
                conf = v.Conf(text, {"HOME": "/home/someone"})
                self.assertEqual(conf.values, bash_reads(text, ["A", "B", "C", "GAME", "CONSOLE"]))
                self.assertEqual(conf.fixed, {})

    def test_what_takes_more_than_reading_is_not_guessed(self):
        for text in ("A=$(echo 1)\n", "A=`echo 1`\n", "A=${B:-2}\n", "A=1; B=2\n", "A=1 B=2\n", "A=(1 2)\n", "A=1 true\n",
                     "export A=1 B=2\n", "if true; then\nA=1\nfi\n", "  A=1\n", "A=\"one\nB=2\"\n", "A=1 \\\n\n",
                     "cat <<X\nA=1\nX\n", "A=$$\n", "A=$1\n", "A=x:~/y\n", "A=~root/x\n", "A=1\r\n", "readonly A=1\n", "f() {\nA=1\n}\n", "A=$'x'\n",
                     "[ -d / ] && A=1\n", "B=`echo\nA=1\n`\n", "B=$(echo 1\nA=1\n)\n", "true &&\nA=1\n", "true |\nA=1\n"):
            with self.subTest(text):
                conf = v.Conf(text, {"HOME": "/home/someone"})
                self.assertIn("A", conf.fixed)
                self.assertNotIn("A", conf.values)

    def test_a_plain_line_after_one_not_understood_is_what_counts(self):
        conf = v.Conf("A=$(echo 1)\nA=2\n")
        self.assertEqual((conf.values, conf.fixed), ({"A": "2"}, {}))

    def test_a_line_not_understood_after_a_plain_one_is_what_counts(self):
        conf = v.Conf("A=2\nA=$(echo 1)\n")
        self.assertEqual((conf.values, conf.fixed), ({}, {"A": "$(echo 1)"}))

    def test_comments_that_look_like_settings_set_nothing(self):
        for text in ("#A=1\n # A=2\n", "if true; then\n# A=1\nfi\n"):
            conf = v.Conf(text)
            self.assertEqual((conf.values, conf.fixed), ({}, {}))


class Writing(Temp):
    TEXT = "# mine\nGAME='/a b'  # the dump\n\nexport CONSOLE=series-x\nVICTORY_ODD=1 # keep me\n"

    def conf(self, text=TEXT):
        path = self.root / "run.conf"
        path.write_text(text)
        return v.Conf.load(path)

    def test_a_value_is_replaced_in_its_place(self):
        conf = self.conf()
        conf.set("CONSOLE", "series-s")
        self.assertEqual(conf.text, self.TEXT.replace("series-x", "series-s"))

    def test_the_comment_behind_a_value_stays(self):
        conf = self.conf()
        conf.set("GAME", "/c")
        self.assertIn("GAME=/c  # the dump\n", conf.text)

    def test_a_new_value_goes_to_the_end(self):
        conf = self.conf("A=1")
        conf.set("B", "2")
        self.assertEqual(conf.text, "A=1\nB=2\n")

    def test_auto_takes_out_its_lines_and_no_others(self):
        conf = self.conf("A=1\n# x\nB=2\nA=3\n")
        conf.unset("A")
        self.assertEqual(conf.text, "# x\nB=2\n")

    def test_only_the_last_of_several_lines_counts(self):
        conf = self.conf("A=1\nA=2\n")
        conf.set("A", "3")
        self.assertEqual(conf.text, "A=1\nA=3\n")

    def test_bash_reads_back_every_value_as_it_was_given(self):
        for value in ("a b", "$HOME", "`id`", "a'b", 'a"b', "~", "a;b", "$(touch /tmp/x)", "", "#x", "a#b", "\\", "é ü", "-n",
                      "a&b|c>d"):
            with self.subTest(value):
                conf = self.conf("X=1\n")
                conf.set("A", value)
                self.assertEqual(bash_reads(conf.text, ["A", "X"]), {"A": value, "X": "1"})
                self.assertEqual(conf.values["A"], value)

    def test_more_than_a_line_is_refused(self):
        for value in ("a\nb", "a\rb", "a\0b"):
            with self.assertRaises(v.Problem):
                self.conf().set("A", value)

    def test_a_name_bash_would_not_take_is_refused(self):
        for key in ("A B", "1A", "A;B", "", "A-B", "A=B", "é"):
            with self.assertRaises(v.Problem):
                self.conf().set(key, "1")

    def test_a_line_not_understood_is_never_changed(self):
        text = "A=$(echo 1)\nB=2\n"
        conf = self.conf(text)
        conf.set("A", "5")
        self.assertEqual(conf.text, text + "A=5\n")
        self.assertEqual(bash_reads(conf.text, ["A"]), {"A": "5"})

    def test_auto_for_a_line_not_understood_says_where_it_is_and_changes_nothing(self):
        conf = self.conf("B=2\nA=1\nA=$(echo 1)\n")
        with self.assertRaisesRegex(v.Problem, "line 3"):
            conf.unset("A")
        self.assertEqual(conf.text, "B=2\nA=1\nA=$(echo 1)\n")

    def test_saved_through_a_link_and_with_its_mode(self):
        real = self.root / "real.conf"
        real.write_text("A=1\n")
        real.chmod(0o640)
        link = self.root / "run.conf"
        link.symlink_to(real)
        conf = v.Conf.load(link)
        conf.set("A", "2")
        conf.save()
        self.assertTrue(link.is_symlink())
        self.assertEqual((real.read_text(), stat.S_IMODE(real.stat().st_mode)), ("A=2\n", 0o640))

    def test_a_file_bash_could_not_read_is_never_written(self):
        conf = self.conf("if true; then\n")
        conf.set("A", "1")
        with self.assertRaises(v.Problem):
            conf.save()
        self.assertEqual((self.root / "run.conf").read_text(), "if true; then\n")

    def test_what_is_not_utf8_survives(self):
        path = self.root / "run.conf"
        path.write_bytes(b"# caf\xe9\nA=1\n")
        conf = v.Conf.load(path)
        conf.set("A", "2")
        conf.save()
        self.assertEqual(path.read_bytes(), b"# caf\xe9\nA=2\n")

    def test_without_a_file_there_is_nothing_set_and_one_is_made(self):
        conf = v.Conf.load(self.root / "new.conf")
        self.assertEqual(conf.values, {})
        conf.set("A", "1")
        conf.save()
        self.assertEqual((self.root / "new.conf").read_text(), "A=1\n")


class Auto(unittest.TestCase):
    """What Auto gives a PC. What the person set is theirs and is never given again."""

    SERIES_S = {"CONSOLE": "series-s", "VICTORY_OUTPUT": "1920x1080", "VICTORY_UPSCALER": "6"}
    SERIES_S_FSR = {"CONSOLE": "series-s", "VICTORY_OUTPUT": "1920x1080", "VICTORY_FSR_HOST": "1"}
    # The line a run writes when it made an FSR 4 context, as the log has it (with its colours).
    FSR4_LINE = ('\x1b[2m2026-12-02T12:40:28.261347Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mvictory_hle::modules::fidelityfx\x1b[0m'
                 '\x1b[2m:\x1b[0m FidelityFX: upscaler context on the host \x1b[3mprovider\x1b[0m\x1b[2m=\x1b[0m"{}" '
                 '\x1b[3mid\x1b[0m\x1b[2m=\x1b[0m0xf5a5ca1e01001002\n')

    def setUp(self):
        # Auto also goes by what this checkout holds (FSR 4 fetched, the runs' logs): here nothing, unless a test puts it.
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.root = Path(t.name)
        patch = mock.patch.object(v, "ROOT", self.root)
        patch.start()
        self.addCleanup(patch.stop)

    def fsr4(self, fetched=True, ran="4.1.2", name="play-20261202-094008.log", before=0):
        """FSR 4 fetched by setup.sh, and a run's log that made a context with `ran` (None: no such run)."""
        if fetched:
            dll = self.root / "deps/fsr4/amd_fidelityfx_upscaler_dx12.dll"
            dll.parent.mkdir(parents=True, exist_ok=True)
            dll.touch()
        if ran:
            log = self.root / "local/run" / name
            log.parent.mkdir(parents=True, exist_ok=True)
            log.write_text("x" * before + self.FSR4_LINE.format(ran) + "stats: frame fps=19.0\n")

    def preset(self, name, text):
        (self.root / "presets").mkdir(exist_ok=True)
        (self.root / "presets" / f"{name}.conf").write_text(text)

    def test_a_preset_is_the_base_auto_goes_by(self):
        self.preset("high", "VICTORY_BVH_BUILDER=0\nVICTORY_FSR_4K=quality\n")
        self.fsr4()
        p = v.resolve(hw(gen="RDNA4"), v.Conf("VICTORY_PRESET=high\n"))
        self.assertEqual(p.auto, {"CONSOLE": "series-x"})
        self.assertEqual(p.notes, [])
        self.assertRegex(p.summary, r"Series X, 3840x2160 \(FSR\), no ray tracing")

    def test_run_conf_wins_over_the_preset(self):
        self.preset("high", "VICTORY_FSR_4K=quality\n")
        p = v.resolve(hw(), v.Conf("VICTORY_PRESET=high\nVICTORY_FSR_4K=0\n"))
        self.assertEqual(p.auto, self.SERIES_S)

    def test_a_preset_with_no_file_is_no_base(self):
        for text in ("VICTORY_PRESET=nosuch\n", "VICTORY_PRESET=high\n"):
            self.assertEqual(v.resolve(hw(), v.Conf(text)).auto, self.SERIES_S, text)

    def test_a_preset_only_bash_can_tell_leaves_the_profile_to_run_sh(self):
        p = v.resolve(hw(), v.Conf("VICTORY_PRESET=$(echo high)\n"))
        self.assertEqual(p.auto, {})

    def test_most_cards_get_the_lighter_profile(self):
        for card in (hw(), hw(vram=8, gen="RDNA3"), hw(vram=16, gen="RDNA4"), hw(gen="Unknown", vram=0, screen=None),
                     hw(vram=24, gen="RDNA3", screen=(2560, 1440)), hw(vram=16, gen="RDNA2", screen=(3840, 2160)),
                     hw(vram=24, ram=15, gen="RDNA4", screen=(3840, 2160))):
            self.assertEqual(v.resolve(card, {}).auto, self.SERIES_S, card)

    def test_a_big_card_on_a_4k_screen_gets_series_x_at_4k(self):
        self.assertEqual(v.resolve(hw(vram=16, gen="RDNA4", screen=(3840, 2160)), {}).auto,
                         {"CONSOLE": "series-x", "VICTORY_OUTPUT": "3840x2160"})

    def test_what_was_set_by_hand_is_left_to_the_file(self):
        for key, value in (("CONSOLE", "series-x"), ("VICTORY_OUTPUT", "1280x720"), ("VICTORY_UPSCALER", "7"),
                           ("VICTORY_BVH_BUILDER", "0")):
            self.assertNotIn(key, v.resolve(hw(), {key: value}).auto)

    def test_series_x_by_hand_is_not_given_what_series_s_needs(self):
        self.assertEqual(v.resolve(hw(), {"CONSOLE": "series-x"}).auto, {})

    def test_a_size_series_s_stops_at_gives_series_x(self):
        self.assertEqual(v.resolve(hw(), {"VICTORY_OUTPUT": "2560x1440"}).auto, {"CONSOLE": "series-x"})

    def test_a_size_series_s_can_show_keeps_it(self):
        self.assertEqual(v.resolve(hw(), {"VICTORY_OUTPUT": "1280x720"}).auto,
                         {"CONSOLE": "series-s", "VICTORY_UPSCALER": "6"})

    def test_fsr_gives_the_series_x_it_needs_and_leaves_the_size_to_it(self):
        self.assertEqual(v.resolve(hw(gen="RDNA4"), {"VICTORY_FSR_4K": "quality"}).auto, {"CONSOLE": "series-x"})
        self.assertEqual(v.resolve(hw(), {"VICTORY_FSR_4K": "0"}).auto, self.SERIES_S)

    def test_fsr_on_series_s_is_left_the_upscaler_it_stands_in_for(self):
        """VICTORY_FSR_HOST serves FidelityFX, which Series S picks by itself: with the game's own there is nothing to serve."""
        on = {"VICTORY_FSR_HOST": "1"}
        self.assertEqual(v.resolve(hw(gen="RDNA3"), on).auto, {"CONSOLE": "series-s", "VICTORY_OUTPUT": "1920x1080"})
        self.assertEqual(v.resolve(hw(gen="RDNA3"), on).notes, v.resolve(hw(gen="RDNA3"), {**on, "VICTORY_UPSCALER": "7"}).notes)
        self.assertNotIn("black", " ".join(v.resolve(hw(gen="RDNA3"), on).notes))
        self.assertRegex(v.resolve(hw(gen="RDNA3"), on).summary, r"Series S, 1920x1080 \(FSR\)")
        for off in ("0", "", "yes"):  # (The game takes 1 and nothing else.)
            self.assertEqual(v.resolve(hw(gen="RDNA3"), {"VICTORY_FSR_HOST": off}).auto, self.SERIES_S, off)

    def test_series_s_gets_fsr_4_where_a_run_here_made_it(self):
        """FSR 4 in place of the game's own upscaler, 720p to 1080p: as fast and sharper (RX 6750 XT, 2026-12-02; #140). It is
        given where it is fetched and a run on this PC made an FSR 4 context, the proof the driver offers it to this card."""
        self.fsr4()
        for card in (hw(), hw(vram=8, gen="RDNA3"), hw(vram=16, gen="RDNA4")):
            p = v.resolve(card, {})
            self.assertEqual(p.auto, self.SERIES_S_FSR, card)
            self.assertRegex(p.summary, r"Series S, 1920x1080 \(FSR\)")
            self.assertNotRegex(" ".join(p.notes), "RX 6000|black|does nothing|setup.sh")

    def test_the_proof_may_be_anywhere_in_a_log_among_others(self):
        self.fsr4(ran="3.1.6", name="play-20261202-090000.log")
        self.fsr4(fetched=False, name="play-20261201-210000.log", before=3 << 20)  # past the first read
        self.assertEqual(v.resolve(hw(), {}).auto, self.SERIES_S_FSR)

    def test_rdna4_is_offered_fsr_4_without_a_run_to_show_it(self):
        self.fsr4(ran=None)
        self.assertEqual(v.resolve(hw(vram=16, gen="RDNA4"), {}).auto, self.SERIES_S_FSR)
        for card in (hw(), hw(vram=8, gen="RDNA3"), hw(gen="Unknown", vram=0, screen=None)):
            self.assertEqual(v.resolve(card, {}).auto, self.SERIES_S, card)

    def test_no_fsr_4_without_its_files_or_a_run_that_made_it(self):
        """An RX 6800 XT was offered FSR 3.1 only, and the game did not start with FSR 4 asked for (issue #89)."""
        self.fsr4(fetched=False)
        self.assertEqual(v.resolve(hw(), {}).auto, self.SERIES_S)
        self.assertEqual(v.resolve(hw(vram=16, gen="RDNA4"), {}).auto, self.SERIES_S)
        for ran in ("3.1.6", "2.3.4"):
            with self.subTest(ran):
                shutil.rmtree(self.root / "local", ignore_errors=True)
                self.fsr4(ran=ran)
                self.assertEqual(v.resolve(hw(), {}).auto, self.SERIES_S)

    def test_fsr_4_on_series_s_is_not_given_against_what_was_set_by_hand(self):
        self.fsr4()
        auto = lambda **conf: v.resolve(hw(), conf).auto
        self.assertEqual(auto(VICTORY_FSR_HOST="0"), self.SERIES_S)
        self.assertEqual(auto(VICTORY_UPSCALER="6"), {"CONSOLE": "series-s", "VICTORY_OUTPUT": "1920x1080"})
        self.assertEqual(auto(VICTORY_UPSCALER="7"), self.SERIES_S_FSR)  # (what FidelityFX needs to draw the world here)
        self.assertEqual(auto(CONSOLE="series-x"), {})
        self.assertEqual(auto(VICTORY_FSR_4K="quality"), {"CONSOLE": "series-x"})
        self.assertEqual(auto(VICTORY_OUTPUT="2560x1440"), {"CONSOLE": "series-x"})
        for text in ("VICTORY_UPSCALER=$(echo 6)", "VICTORY_FSR_HOST=$(echo 0)", "CONSOLE=$(echo series-s)"):
            with self.subTest(text):
                self.assertNotIn("VICTORY_FSR_HOST", v.resolve(hw(), v.Conf(text + "\n")).auto)

    def test_a_run_that_made_fsr_4_settles_the_rx_6000_doubt(self):
        def notes(**conf):
            return " ".join(v.resolve(hw(), conf).notes)

        self.fsr4(ran=None)
        self.assertRegex(notes(VICTORY_FSR_HOST="1"), "RX 6000.*not be offered")
        self.fsr4()
        self.assertNotRegex(notes(VICTORY_FSR_HOST="1"), "RX 6000")
        self.assertNotRegex(notes(VICTORY_FSR_4K="quality"), "RX 6000")

    def test_warns_of_fsr_where_it_does_nothing_or_stops_the_game(self):
        def notes(gen="RDNA3", **conf):
            return " ".join(v.resolve(hw(gen=gen), conf).notes)

        self.assertRegex(notes(VICTORY_FSR_HOST="1", VICTORY_UPSCALER="6"), "does nothing")
        self.assertRegex(notes(VICTORY_FSR_HOST="1", CONSOLE="series-x"), "does nothing")
        self.assertNotRegex(notes(VICTORY_FSR_HOST="1"), "does nothing")
        for switch in ({"VICTORY_FSR_HOST": "1"}, {"VICTORY_FSR_4K": "quality"}):
            # It was offered to an RX 6750 XT and not to an RX 6800 XT (issue #89): that is not for the card's name to tell.
            self.assertRegex(notes("RDNA2", **switch), "RX 6000.*not be offered")
            self.assertNotRegex(notes("RDNA3", **switch), "RX 6000")
            with tempfile.TemporaryDirectory() as t, mock.patch.object(v, "ROOT", Path(t)):
                self.assertRegex(notes(**switch), "setup.sh fsr4")
                dll = Path(t, "deps/fsr4/amd_fidelityfx_upscaler_dx12.dll")
                dll.parent.mkdir(parents=True)
                dll.touch()
                self.assertNotRegex(notes(**switch), "setup.sh fsr4")
        self.assertRegex(notes(CONSOLE="series-s", VICTORY_FSR_4K="quality"), "Series S.*FSR 4 on Series S")

    def test_picks_no_profile_or_size_where_only_bash_can_tell_what_they_depend_on(self):
        """Series S stops at the start above 1080p: it is not for Auto to pair it with a size it cannot read."""
        big = hw(vram=16, gen="RDNA4", screen=(3840, 2160))
        for text in ("VICTORY_OUTPUT=$(printf 3840x2160)", "CONSOLE=$(echo series-s)", "VICTORY_FSR_4K=$(echo 0)",
                     "VICTORY_OUTPUT=`cat size`", "if true; then\nVICTORY_OUTPUT=3840x2160\nfi"):
            for card in (big, hw()):
                with self.subTest(text, card=card.gen):
                    p = v.resolve(card, v.Conf(text + "\n"))
                    self.assertEqual(p.auto, {})
                    self.assertIn("only bash can tell", " ".join(p.notes).lower())
                    self.assertNotRegex(" ".join(p.notes), "interface|RX 6000|setup.sh")
        self.assertIn("Series X", v.resolve(hw(), v.Conf("VICTORY_OUTPUT=$(printf 3840x2160)\n")).summary)  # (run.sh's own.)

    def test_series_s_by_hand_with_a_size_only_bash_can_tell(self):
        p = v.resolve(hw(), v.Conf("CONSOLE=series-s\nVICTORY_OUTPUT=$(printf 3840x2160)\n"))
        self.assertEqual(p.auto, {"VICTORY_UPSCALER": "6"})
        self.assertRegex(" ".join(p.notes), "above 1080p.*only bash can tell")
        # Series S needs the size, whatever the FSR switch comes out as.
        self.assertEqual(v.resolve(hw(), v.Conf("CONSOLE=series-s\nVICTORY_FSR_4K=$(echo 0)\n")).auto,
                         {"VICTORY_OUTPUT": "1920x1080", "VICTORY_UPSCALER": "6"})

    def test_says_nothing_of_an_upscaler_only_bash_can_tell(self):
        p = v.resolve(hw(), v.Conf("VICTORY_UPSCALER=$(echo 6)\n"))
        self.assertEqual(p.auto, {"CONSOLE": "series-s", "VICTORY_OUTPUT": "1920x1080"})
        self.assertEqual(p.notes, [])

    def test_the_light_in_the_shade_is_left_to_the_game_on_auto(self):
        row = next(r for r in v.ROWS if r.key == "VICTORY_AMBIENT_MOST")
        self.assertEqual([x for x, _ in row.choices], ["4", "8", "20"])
        self.assertNotIn("VICTORY_AMBIENT_MOST", v.resolve(hw(), {}).auto)
        names, at = v.shown(row, {"VICTORY_AMBIENT_MOST": "20"}, {})
        self.assertEqual(names[at], dict(row.choices)["20"])

    def test_says_the_light_in_the_shade_does_nothing_with_ray_tracing(self):
        def notes(**conf):
            return " ".join(v.resolve(hw(), conf).notes)

        self.assertRegex(notes(VICTORY_AMBIENT_MOST="20"), "does nothing with ray tracing")
        self.assertRegex(notes(VICTORY_AMBIENT_MOST="20", VICTORY_BVH_BUILDER="1"), "does nothing with ray tracing")
        self.assertNotRegex(notes(VICTORY_AMBIENT_MOST="20", VICTORY_BVH_BUILDER="0"), "ray tracing")
        self.assertNotRegex(notes(VICTORY_BVH_BUILDER="1"), "shade")

    def test_warns_of_what_is_known_not_to_work(self):
        for conf, word in (({"CONSOLE": "series-x"}, "interface"),
                           ({"CONSOLE": "series-s", "VICTORY_OUTPUT": "2560x1440"}, "stops at the start"),
                           ({"VICTORY_UPSCALER": "7"}, "black"), ({"CONSOLE": "series-s", "VICTORY_FSR_4K": "quality"}, "Series X"),
                           ({"VICTORY_FSR_4K": "quality"}, "RX 6000")):
            with self.subTest(conf):
                self.assertRegex(" ".join(v.resolve(hw(), conf).notes), word)

    def test_warns_of_the_interface_where_series_x_draws_it_too_big(self):
        def warned(output, **conf):
            conf = {"CONSOLE": "series-x", **conf, **({"VICTORY_OUTPUT": output} if output else {})}
            return "interface" in " ".join(v.resolve(hw(gen="RDNA4"), conf).notes)

        for output in (None, "2560x1440", "1664x936", "1280x720"):  # (None: run.sh's 1440p.)
            with self.subTest(output):
                self.assertTrue(warned(output))
                self.assertTrue(warned(output, VICTORY_UI_PLANE="0"))
                self.assertTrue(warned(output, VICTORY_UI_PLANE="1920x1080"))
                self.assertFalse(warned(output, VICTORY_UI_PLANE="3840x2160"))
        for output in ("1920x1080", "3840x2160", "native"):
            with self.subTest(output):
                self.assertFalse(warned(output))
        self.assertTrue(warned("1920x1080", VICTORY_UI_PLANE="0"))
        self.assertTrue(warned("1920x1080", VICTORY_PLANES="0"))
        self.assertFalse(warned("1280x720", VICTORY_UI_PLANE="1"))
        self.assertFalse(warned("1280x720", VICTORY_UI_PLANE_720="1"))
        self.assertTrue(warned("1280x720", VICTORY_UI_PLANE="1", VICTORY_PLANES="0"))
        self.assertTrue(warned("2560x1440", VICTORY_UI_PLANE="1"))
        # With FSR the size is 4K unless it is set.
        self.assertFalse(warned(None, VICTORY_FSR_4K="quality"))
        self.assertFalse(warned("1920x1080", VICTORY_FSR_4K="quality"))
        self.assertTrue(warned("2560x1440", VICTORY_FSR_4K="quality"))

    def test_the_note_on_the_interface_says_what_gives_it_its_size(self):
        self.assertIn("VICTORY_UI_PLANE=3840x2160", " ".join(v.resolve(hw(), {"CONSOLE": "series-x"}).notes))

    def test_the_summary_has_the_size_fsr_goes_to(self):
        fsr = {"CONSOLE": "series-x", "VICTORY_FSR_4K": "quality"}
        self.assertRegex(v.resolve(hw(), fsr).summary, r"3840x2160 \(FSR\)")
        self.assertRegex(v.resolve(hw(), {**fsr, "VICTORY_OUTPUT": "native"}).summary, r"3840x2160 \(FSR\)")
        self.assertRegex(v.resolve(hw(), {**fsr, "VICTORY_OUTPUT": "1920x1080"}).summary, r"1920x1080 \(FSR\)")

    def test_every_switch_with_a_box_is_one_the_game_reads(self):
        conf = v.Conf("".join(f"{row.key}=x\n" for row in v.ROWS))
        with mock.patch.object(v, "ROOT", REPO), mock.patch.object(v, "_read", None):  # (this checkout's sources)
            self.assertEqual(v.unread(conf), [])

    def test_has_nothing_to_warn_of_on_auto(self):
        for card in (hw(), hw(vram=16, gen="RDNA4", screen=(3840, 2160))):
            self.assertEqual(v.resolve(card, {}).notes, [])

    def test_the_summary_tells_auto_from_by_hand(self):
        self.assertRegex(v.resolve(hw(), {}).summary, r"Series S.*1920x1080")
        self.assertRegex(v.resolve(hw(), {"CONSOLE": "series-x"}).summary, r"Series X.*2560x1440")


class Rows(unittest.TestCase):
    @staticmethod
    def documented():
        """docs/SETTINGS.md's tables: name -> (default, values), as written."""
        found = {}
        for line in (REPO / "docs/SETTINGS.md").read_text().splitlines():
            cells = [c.strip() for c in line.strip().strip("|").split("|")]
            if len(cells) >= 4 and re.fullmatch(r"`[A-Z0-9_]+`", cells[0]):
                found[cells[0].strip("`")] = (cells[1], cells[2])
        return found

    def test_every_box_is_documented_with_the_default_it_shows(self):
        """What a box tells of Auto, and what it offers, are those of docs/SETTINGS.md and run.conf.default: when the
        defaults move there, this fails rather than the window telling of old ones."""
        docs = self.documented()
        menu = dict(re.findall(r"(?m)^([A-Z][A-Z0-9_]*)=(.*)$", (REPO / "run.conf.default").read_text()))
        for row in v.ROWS:
            with self.subTest(row.key):
                self.assertTrue(row.key in docs, "not in docs/SETTINGS.md")
                default, values = docs[row.key]
                self.assertEqual(None if default == "unset" else default.strip("`"), row.default)
                self.assertTrue(row.key in menu, "not in run.conf.default")
                self.assertEqual(menu[row.key].strip() or None, row.default)
                listed = [x.strip() for x in values.split(",")]
                if all(re.fullmatch(r"[\w.x-]+", x) for x in listed):
                    for x, _ in row.choices:
                        self.assertIn(x, listed)

    def test_what_a_box_says_of_auto_is_its_default(self):
        for row in v.ROWS:
            if row.default is not None and row.key not in v.PICKED:
                with self.subTest(row.key):
                    self.assertIn("{auto}", row.help or "")
                    label = dict(row.choices).get(row.default, row.default)
                    self.assertIn(f"Auto: {label}", v.tip(row))

    def test_every_choice_is_one_the_game_takes(self):
        """The names and values are those of this source tree."""
        source = "".join(p.read_text(errors="replace") for d in ("apps", "crates") for p in (REPO / d).rglob("*.rs"))
        scripts = (REPO / "run.sh").read_text()
        for row in v.ROWS:
            with self.subTest(row.key):
                self.assertTrue(f'"{row.key}"' in source or f"{{{row.key}:-" in scripts)

    def test_the_preset_box_offers_the_presets_of_this_checkout(self):
        row = next(r for r in v.ROWS if r.key == "VICTORY_PRESET")
        self.assertEqual(sorted(x for x, _ in row.choices), sorted(p.stem for p in (REPO / "presets").glob("*.conf")))

    def test_auto_is_first_and_what_a_file_without_the_key_shows(self):
        for row in v.ROWS:
            self.assertEqual(v.shown(row, {}, {}), (["Auto"] + [label for _, label in row.choices], 0))

    def test_auto_says_what_the_preset_gives(self):
        row = next(r for r in v.ROWS if r.key == "VICTORY_BVH_BUILDER")
        base = {"VICTORY_BVH_BUILDER": "0"}
        self.assertEqual(v.shown(row, {}, {}, base), (["Auto (Off, from the preset)", "On", "Off"], 0))
        self.assertEqual(v.shown(row, {"VICTORY_BVH_BUILDER": "1"}, {}, base), (["Auto", "On", "Off"], 1))

    def test_a_value_set_by_hand_is_shown(self):
        row = next(r for r in v.ROWS if r.key == "CONSOLE")
        names, at = v.shown(row, {"CONSOLE": "series-s"}, {})
        self.assertEqual(names[at], "Series S")

    def test_a_value_of_no_choice_is_shown_as_it_stands(self):
        row = next(r for r in v.ROWS if r.key == "VICTORY_FRAME_INTERVAL_MS")
        names, at = v.shown(row, {row.key: "25"}, {})
        self.assertEqual((names[at], at), ("25 (run.conf)", len(names) - 1))

    def test_a_value_bash_works_out_is_shown_as_it_is_written(self):
        row = next(r for r in v.ROWS if r.key == "CONSOLE")
        names, at = v.shown(row, {}, {"CONSOLE": "$(pick)"})
        self.assertEqual(names[at], "$(pick) (run.conf)")

    def test_what_has_no_row_is_in_the_other_switches(self):
        conf = v.Conf("GAME=/g\nCONSOLE=series-s\nVICTORY_AMBIENT=0.5\nRADV_DEBUG='a b'\n")
        self.assertEqual(v.others(conf), "VICTORY_AMBIENT=0.5 RADV_DEBUG='a b'")

    def test_other_switches_are_put_in_changed_and_taken_out(self):
        conf = v.Conf("GAME=/g\nCONSOLE=series-s\nA=1\nB=2\n")
        v.set_others(conf, "B=3 'C=x y'")
        self.assertEqual(conf.values, {"GAME": "/g", "CONSOLE": "series-s", "B": "3", "C": "x y"})

    def test_other_switches_cannot_reach_what_has_a_row(self):
        for text in ("CONSOLE=series-x", "GAME=/x"):
            conf = v.Conf("A=1\n")
            with self.assertRaises(v.Problem):
                v.set_others(conf, text)
            self.assertEqual(conf.text, "A=1\n")

    def test_other_switches_that_are_not_switches_change_nothing(self):
        for text in ("A", "=1", "A=1 'B=2", "A-B=1"):
            conf = v.Conf("A=0\n")
            with self.assertRaises(v.Problem):
                v.set_others(conf, text)
            self.assertEqual(conf.text, "A=0\n")


class Detect(Temp):
    def card(self, name, vendor="0x1002", vram=12 * 2**30, slot="0000:09:00.0"):
        dev = self.root / "devices" / slot
        dev.mkdir(parents=True)
        (dev / "vendor").write_text(vendor + "\n")
        (dev / "mem_info_vram_total").write_text(f"{vram}\n")
        (self.root / "drm" / name).mkdir(parents=True)
        (self.root / "drm" / name / "device").symlink_to(dev)

    def output(self, name, status, modes=""):
        d = self.root / "drm" / name
        d.mkdir(parents=True)
        (d / "status").write_text(status + "\n")
        (d / "modes").write_text(modes)

    def test_takes_the_amd_card_with_the_most_memory(self):
        self.card("card0", vram=512 * 2**20, slot="0000:10:00.0")
        self.card("card1")
        self.card("card2", vendor="0x10de", vram=24 * 2**30, slot="0000:01:00.0")
        self.assertEqual(v.find_gpu(self.root / "drm"), ("0000:09:00.0", 12))

    def test_without_an_amd_card_there_is_none(self):
        self.card("card0", vendor="0x10de")
        self.assertIsNone(v.find_gpu(self.root / "drm"))

    def test_the_largest_screen_that_is_connected(self):
        self.output("card1-DP-1", "connected", "1920x1080\n1280x720\n")
        self.output("card1-DP-2", "disconnected", "7680x4320\n")
        self.output("card1-HDMI-A-1", "connected", "3840x2160\n")
        self.output("card1-Writeback-1", "unknown")
        self.assertEqual(v.find_screen(self.root / "drm"), (3840, 2160))

    def test_without_a_screen_there_is_none(self):
        self.output("card1-DP-1", "connected")
        self.assertIsNone(v.find_screen(self.root / "drm"))

    def test_the_generation_by_the_chips_name(self):
        for line, gen in (("Navi 22 [Radeon RX 6700/6700 XT/6750 XT / 6800M/6850M XT] (rev c0)", "RDNA2"),
                          ("Navi 31 [Radeon RX 7900 XT/7900 XTX/7900 GRE/7900M]", "RDNA3"), ("Navi 48 [Radeon RX 9070/9070 XT]", "RDNA4"),
                          ("Navi 10 [Radeon RX 5600 OEM/5600 XT / 5700/5700 XT]", "Unknown"), ("Phoenix1 [Radeon 780M]", "Unknown"),
                          ("[Radeon RX 9060 XT]", "RDNA4"), ("", "Unknown")):
            self.assertEqual(v.gpu_generation(line), gen, line)


class App(Temp):
    """The real script in a folder of its own, with a stand-in run.sh that writes down what it was given."""

    def setUp(self):
        super().setUp()
        self.app, self.game, self.bin = self.root / "app dir", self.root / "game dir", self.root / "bin"
        self.calls = self.root / "calls.jsonl"
        for d in (self.app / "tools", self.game, self.bin, self.app / "target/x86_64-pc-windows-msvc/release",
                  self.app / "deps/mesa-inst/share/vulkan/icd.d", self.app / "local/cache", self.app / "crates/a"):
            d.mkdir(parents=True)
        shutil.copy(SCRIPT, self.app / "launcher.py")
        (self.app / "target/x86_64-pc-windows-msvc/release/victory.exe").write_bytes(b"MZ")
        (self.app / "deps/mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json").write_text("{}")
        (self.app / "crates/a/a.rs").write_text('var("VICTORY_OUTPUT") var("VICTORY_AMBIENT")')
        (self.app / "env.sh").write_text("PROTON_DIR=/proton\nWINE_BIN=/proton/wine\n")
        (self.game / "game_scarlett_master.exe").write_bytes(b"MZ")
        self.write("run.sh", f"{sys.executable} - \"$@\" <<'X'\nimport json,os,sys\n"
                             f"open({str(self.calls)!r},'a').write(json.dumps([sys.argv[1:],os.getcwd(),os.environ.get('VICTORY_AUTO')])+'\\n')\nX\n"
                             "echo said by the run\nexit ${FAKE_EXIT:-0}\n")
        self.write("setup.sh", f"echo \"setup $*\" >> {str(self.root / 'setup')!r}\necho built\n")
        self.conf(f"GAME='{self.game}'\n")

    def write(self, name, body):
        path = self.app / name
        path.write_text("#!/bin/bash\n" + body)
        path.chmod(0o755)

    def conf(self, text=None):
        path = self.app / "run.conf"
        if text is not None:
            path.write_text(text)
        return path.read_text()

    def run_it(self, *args, **kw):
        env = {**os.environ, "HOME": str(self.root / "home"), **kw}
        return subprocess.run([sys.executable, "-B", str(self.app / "launcher.py"), *args], env=env, capture_output=True, text=True,
                              timeout=60)

    def seen(self):
        return [json.loads(x) for x in self.calls.read_text().splitlines()] if self.calls.exists() else []

    def module(self):
        return load(self.app / "launcher.py", "launcher_app")

    def wait(self, done, seconds=15):
        until = time.monotonic() + seconds
        while not done():
            self.assertLess(time.monotonic(), until, "took too long")
            time.sleep(0.02)


class Launch(App):
    def given(self):
        self.assertEqual(len(self.seen()), 1)
        (mode, *rest), _, auto = self.seen()[0]
        self.assertEqual(rest, [])  # (Auto is under run.conf: never an argument, which would be over it.)
        return mode, dict(x.split("=", 1) for x in (auto or "").split())

    def test_play_gives_run_sh_what_auto_is(self):
        r = self.run_it("play")
        self.assertEqual(r.returncode, 0, r.stderr)
        mode, pairs = self.given()
        self.assertEqual(mode, "play")
        self.assertIn(pairs["CONSOLE"], ("series-s", "series-x"))
        self.assertIn("VICTORY_OUTPUT", pairs)
        self.assertEqual(self.seen()[0][1], str(self.app))

    def test_what_run_conf_sets_is_not_given_again(self):
        self.conf(f"GAME='{self.game}'\nCONSOLE=series-x\nVICTORY_OUTPUT=$(echo 1280x720)\n")
        self.run_it("play")
        _, pairs = self.given()
        self.assertEqual(pairs, {})

    def test_auto_is_given_as_the_layer_under_the_preset_and_run_conf(self):
        self.run_it("play")
        (args, _, auto) = self.seen()[0]
        self.assertEqual(args, ["play"])
        self.assertRegex(auto, r"(^| )CONSOLE=series-[sx]( |$)")

    def test_a_preset_in_run_conf_is_what_auto_goes_by(self):
        (self.app / "presets").mkdir()
        (self.app / "presets/high.conf").write_text("# a preset\nVICTORY_BVH_BUILDER=0\nVICTORY_FSR_4K=quality\n")
        self.conf(f"GAME='{self.game}'\nVICTORY_PRESET=high\n")
        self.run_it("play")
        _, pairs = self.given()
        self.assertEqual(pairs, {"CONSOLE": "series-x"})  # (Series S does not start with FSR 4 to the output.)
        text = (self.app / "local/run/last.log").read_text()
        self.assertIn("launcher: VICTORY_FSR_4K=quality (preset high)\n", text)

    def test_play_leaves_run_conf_as_it_is(self):
        before = self.conf()
        self.run_it("play")
        self.assertEqual(self.conf(), before)

    def test_a_run_has_its_log_where_run_sh_puts_it_and_is_shown(self):
        r = self.run_it("play")
        logs = list((self.app / "local/run").glob("play-*.log"))
        self.assertEqual(len(logs), 1)
        self.assertIn("said by the run\n", logs[0].read_text())
        self.assertIn("said by the run\n", r.stdout)
        self.assertEqual((self.app / "local/run/last.log").resolve(), logs[0].resolve())

    def test_the_log_begins_with_the_settings_and_whose_they_are(self):
        self.conf(f"GAME='{self.game}'\nCONSOLE=series-s\nVICTORY_AMBIENT=0.5\n")
        self.run_it("play")
        text = (self.app / "local/run/last.log").read_text()
        self.assertIn("launcher: CONSOLE=series-s (run.conf)\n", text)
        self.assertIn("launcher: VICTORY_AMBIENT=0.5 (run.conf)\n", text)
        self.assertIn("launcher: VICTORY_OUTPUT=1920x1080 (auto)\n", text)
        self.assertNotIn(str(self.game), text)

    def test_the_exit_code_is_the_runs(self):
        self.assertEqual(self.run_it("play", FAKE_EXIT="7").returncode, 7)

    def test_warm_and_shaders_go_to_run_sh(self):
        for mode in ("warm", "shaders"):
            self.run_it(mode)
        self.assertEqual([c[0][0] for c in self.seen()], ["warm", "shaders"])

    def refuses(self, *args, saying):
        r = self.run_it(*args)
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertRegex(r.stderr, saying)
        self.assertNotIn("Traceback", r.stderr)
        self.assertEqual(self.seen(), [])

    def test_without_a_game_folder_it_says_so(self):
        self.conf("")
        self.refuses("play", saying="game folder")

    def test_with_the_wrong_game_folder_it_says_what_is_missing(self):
        (self.game / "game_scarlett_master.exe").unlink()
        self.refuses("play", saying="game_scarlett_master.exe")

    def test_before_setup_it_says_so(self):
        shutil.rmtree(self.app / "target")
        self.refuses("play", saying="setup")

    def test_an_exe_only_bash_can_tell_is_left_to_run_sh(self):
        shutil.rmtree(self.app / "target")
        self.conf(f"GAME='{self.game}'\nEXE=$(echo /somewhere/victory.exe)\n")
        self.assertEqual(self.run_it("play").returncode, 0)
        self.assertNotRegex(self.run_it("doctor").stdout, r"\[FAIL\] victory.exe")

    def test_an_exe_named_in_run_conf_is_enough(self):
        shutil.rmtree(self.app / "target")
        (self.root / "mine.exe").write_bytes(b"MZ")
        self.conf(self.conf() + f"EXE='{self.root}/mine.exe'\n")
        self.assertEqual(self.run_it("play").returncode, 0)

    def test_dry_run_starts_nothing(self):
        r = self.run_it("play", "--dry-run")
        self.assertEqual((r.returncode, self.seen()), (0, []))
        self.assertIn("CONSOLE=", r.stdout)
        self.assertFalse((self.app / "local/run").exists())


def scopes():
    return shutil.which("systemd-run") and subprocess.run(
        ["systemd-run", "--user", "--scope", "--collect", "-q", "true"], capture_output=True).returncode == 0


class Running(App):
    def proc(self, pid, cgroup, *cmdline):
        d = self.root / "proc" / str(pid)
        d.mkdir(parents=True)
        (d / "cgroup").write_text(f"0::{cgroup}\n")
        (d / "cmdline").write_bytes(b"\0".join(x.encode() for x in cmdline) + b"\0")

    def test_finds_the_runs_of_this_checkout_and_no_others(self):
        m, script = self.module(), str(self.app / "tools/play-wine.sh")
        app = "/user.slice/app.slice/"
        self.proc(10, app + "um-play-10.scope", "/bin/bash", script, "x")
        self.proc(11, app + "um-play-10.scope", "victory.exe")
        self.proc(20, app + "um-warm-20.scope", "/bin/bash", "/elsewhere/tools/play-wine.sh")
        self.proc(30, app + "kitty-30.scope", "vim", script)
        self.proc(40, app + "um-shaders-40.scope", "unshare", "-rnm", script)
        self.assertEqual(m.running(self.root / "proc"), {"um-play-10.scope", "um-shaders-40.scope"})

    def real_run(self):
        """A run.sh that ends as the real one does, over a game that does not answer."""
        self.write("tools/play-wine.sh", "trap '' TERM INT HUP\necho up\nsleep 120 & wait; sleep 120\n")
        self.write("run.sh", 'cd "$(dirname "$0")"\nexec systemd-run --user --scope --collect -q --unit "um-$1-$$" -- '
                             '"$PWD/tools/play-wine.sh" x\n')
        m = self.module()
        s = m.Session()
        self.addCleanup(lambda: s.child.wait())
        self.addCleanup(lambda: [subprocess.run(["systemctl", "--user", "kill", "-s", "SIGKILL", u], capture_output=True)
                                 for u in m.running()])
        s.start("play")
        self.wait(m.running)
        return m, s

    @unittest.skipUnless(scopes(), "needs systemd-run --user")
    def test_stop_ends_a_game_that_does_not_answer(self):
        m, s = self.real_run()
        s.stop()
        self.wait(lambda: not s.busy())
        self.assertEqual(m.running(), set())
        self.assertIsNotNone(s.code())

    @unittest.skipUnless(scopes(), "needs systemd-run --user")
    def test_play_refuses_to_start_beside_a_running_game(self):
        self.real_run()
        r = self.run_it("play")
        self.assertEqual(r.returncode, 2)
        self.assertIn("running", r.stderr)

    @unittest.skipUnless(scopes(), "needs systemd-run --user")
    def test_the_game_outlives_the_window(self):
        m, s = self.real_run()
        self.assertNotEqual(os.getpgid(s.child.pid), os.getpgid(0))
        self.assertTrue(self.module().Session().busy())


class Commands(App):
    def test_set_shows_and_changes_run_conf(self):
        r = self.run_it("set", "CONSOLE=series-x", "VICTORY_AMBIENT=0.5")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.conf(), f"GAME='{self.game}'\nCONSOLE=series-x\nVICTORY_AMBIENT=0.5\n")
        self.assertIn("CONSOLE=series-x", r.stdout)

    def test_set_back_to_auto(self):
        for word in ("CONSOLE=", "CONSOLE=Auto", "CONSOLE=auto"):
            self.conf(f"GAME='{self.game}'\nCONSOLE=series-x\n")
            self.run_it("set", word)
            self.assertEqual(self.conf(), f"GAME='{self.game}'\n", word)

    def test_set_with_a_mistake_changes_nothing(self):
        before = self.conf()
        for bad in ("NOEQUALS", "A-B=1"):
            r = self.run_it("set", "CONSOLE=series-x", bad)
            self.assertEqual(r.returncode, 2)
            self.assertEqual(self.conf(), before)

    def test_a_game_folder_is_written_whole(self):
        home = self.root / "home"
        home.mkdir()
        self.run_it("set", "GAME=~/dump")
        self.assertEqual(self.conf(), f"GAME={home}/dump\n" if " " not in str(home) else f"GAME='{home}/dump'\n")

    def test_fix_shaders_moves_the_cache_aside_and_keeps_the_newest(self):
        (self.app / "local/cache-old-20200101-000000").mkdir()
        (self.app / "local/cache/x").write_text("x")
        r = self.run_it("fix-shaders")
        self.assertEqual(r.returncode, 0, r.stderr)
        left = [p.name for p in (self.app / "local").glob("cache*")]
        self.assertEqual(len(left), 1)
        self.assertRegex(left[0], r"cache-old-2\d{7}-\d{6}")
        self.assertNotIn("cache-old-20200101-000000", left)
        self.assertTrue((self.app / "local" / left[0] / "x").exists())

    def test_fix_shaders_without_a_cache_deletes_nothing(self):
        (self.app / "local/cache").rmdir()
        (self.app / "local/cache-old-20200101-000000").mkdir()
        self.assertEqual(self.run_it("fix-shaders").returncode, 0)
        self.assertTrue((self.app / "local/cache-old-20200101-000000").exists())

    def test_setup_runs_setup_sh(self):
        r = self.run_it("setup")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue((self.root / "setup").exists())

    def test_doctor_names_what_is_missing(self):
        shutil.rmtree(self.app / "deps")
        (self.game / "game_scarlett_master.exe").unlink()
        r = self.run_it("doctor")
        self.assertEqual(r.returncode, 1, r.stderr)
        self.assertRegex(r.stdout, r"\[FAIL\].*[Mm]esa")
        self.assertRegex(r.stdout, r"\[FAIL\].*[Gg]ame")
        self.assertNotIn("Traceback", r.stderr)

    def test_doctor_says_which_proton_env_sh_picks(self):
        self.assertIn("/proton", self.run_it("doctor").stdout)

    def test_switches_the_game_does_not_read_are_named(self):
        """Switches of other forks do nothing here, and say nothing either."""
        self.conf(self.conf() + "VICTORY_AMBIENT=0.5\nVICTORY_PORT_ALL=0\nRADV_DEBUG=x\n")
        warned = "".join(re.findall(r"\[warn\].*reads it", self.run_it("doctor").stdout))
        self.assertIn("VICTORY_PORT_ALL", warned)
        self.assertNotIn("VICTORY_AMBIENT", warned)
        self.assertNotIn("RADV_DEBUG", warned)


class Frames(Temp):
    LINE = ("\x1b[2m2026-12-01T19:30:18.379191Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mstats\x1b[0m\x1b[2m:\x1b[0m frame "
            "\x1b[3mfps\x1b[0m\x1b[2m=\x1b[0m{} \x1b[3mframe_ms\x1b[0m\x1b[2m=\x1b[0m35.94 \x1b[3mpreparing_ms\x1b[0m\x1b[2m=\x1b[0m6.79 "
            "copy_ms=1.77 gpu_wait_ms={} \x1b[3mdraws\x1b[0m\x1b[2m=\x1b[0m{} dropped=1.0\n")

    def log(self, *rows, head=""):
        path = self.root / "play-x.log"
        path.write_text(head + "other line\n" + "".join(self.LINE.format(*r) for r in rows))
        return path

    def test_counts_only_the_world(self):
        stats = v.frame_stats(self.log((100.0, 0.0, 11.0), (30.0, 8.0, 3900.5), (20.0, 10.0, 4000), (25.0, 9.0, 3000), (99.0, 1.0, 120)))
        self.assertEqual((stats.samples, stats.median, stats.lowest, stats.gpu_wait_ms), (3, 25.0, 20.0, 9.0))

    def test_no_world(self):
        self.assertIsNone(v.frame_stats(self.log((100.0, 0.0, 11.0))))
        self.assertIsNone(v.frame_stats(self.log()))

    def test_the_settings_of_a_run_are_those_its_log_begins_with(self):
        path = self.log((30.0, 8.0, 3900), head="launcher: CONSOLE=series-s (auto)\nlauncher: A=b c (run.conf)\nlauncher: note\n")
        self.assertEqual(v.run_settings(path), {"CONSOLE": "series-s", "A": "b c"})

    def test_runs_side_by_side_show_what_differs(self):
        a = self.log((30.0, 8.0, 3900), head="launcher: CONSOLE=series-s (auto)\nlauncher: VICTORY_BVH_BUILDER=0 (run.conf)\n")
        b = self.root / "play-y.log"
        b.write_text(a.read_text().replace("launcher: VICTORY_BVH_BUILDER=0 (run.conf)\n", ""))
        lines = v.compare([a, b])
        self.assertIn("VICTORY_BVH_BUILDER=0", lines[0])
        self.assertIn("VICTORY_BVH_BUILDER unset", lines[1])
        self.assertNotIn("CONSOLE", "".join(lines))


class Window(App):
    """What the window does, without its widgets."""

    def setUp(self):
        super().setUp()
        self.m = self.module()

    def session(self):
        s = self.m.Session()
        self.addCleanup(lambda: s.child and (s.child.poll() is not None or s.child.kill(), s.child.wait()))
        return s

    def done(self, s):
        self.wait(lambda: not s.busy())

    def test_a_pick_is_written_at_once_and_auto_takes_it_out(self):
        s = self.session()
        s.set("CONSOLE", "series-x")
        self.assertIn("CONSOLE=series-x\n", self.conf())
        s.set("CONSOLE", None)
        self.assertEqual(self.conf(), f"GAME='{self.game}'\n")

    def test_a_pick_keeps_what_was_written_by_hand_meanwhile(self):
        s = self.session()
        self.conf(self.conf() + "# mine\nVICTORY_AMBIENT=0.5\n")
        s.set("CONSOLE", "series-x")
        self.assertEqual(self.conf(), f"GAME='{self.game}'\n# mine\nVICTORY_AMBIENT=0.5\nCONSOLE=series-x\n")

    def test_what_is_written_by_hand_is_noticed(self):
        s = self.session()
        self.assertFalse(s.changed())
        self.conf(self.conf() + "CONSOLE=series-x\n")
        self.assertTrue(s.changed())
        self.assertEqual(s.conf.values["CONSOLE"], "series-x")
        self.assertFalse(s.changed())

    def test_its_own_writing_is_not_news(self):
        s = self.session()
        s.set("CONSOLE", "series-x")
        self.assertFalse(s.changed())

    def test_the_same_again_writes_nothing(self):
        s = self.session()
        before = (self.app / "run.conf").stat().st_ino
        s.set("GAME", str(self.game))
        s.set("CONSOLE", None)
        self.assertEqual((self.app / "run.conf").stat().st_ino, before)

    def test_a_pick_that_cannot_be_written_leaves_everything_as_it_was(self):
        self.conf("CONSOLE=$(pick)\n")
        s = self.session()
        with self.assertRaises(self.m.Problem):
            s.set("CONSOLE", None)
        self.assertEqual((self.conf(), s.conf.text), ("CONSOLE=$(pick)\n",) * 2)

    def test_play_runs_and_what_it_says_is_shown(self):
        s = self.session()
        s.start("play")
        self.done(s)
        self.assertEqual(s.code(), 0)
        self.assertIn("said by the run", s.news())
        self.assertEqual([c[0][0] for c in self.seen()], ["play"])
        self.assertIn("said by the run", (self.app / "local/run/last.log").read_text())

    def test_a_command_that_is_no_run_leaves_the_last_runs_log(self):
        s = self.session()
        s.start("play")
        self.done(s)
        last = (self.app / "local/run/last.log").resolve()
        s.start("doctor")
        self.done(s)
        self.assertIn("run.conf", s.news())
        self.assertEqual((self.app / "local/run/last.log").resolve(), last)

    def test_play_says_what_is_missing_and_starts_nothing(self):
        self.conf("")
        s = self.session()
        with self.assertRaises(self.m.Problem):
            s.start("play")
        self.assertIsNone(s.child)

    def test_one_command_at_a_time(self):
        self.write("run.sh", "echo working\nsleep 60\n")
        s = self.session()
        s.start("play")
        with self.assertRaises(self.m.Problem):
            s.start("doctor")
        s.stop()
        self.wait(lambda: not s.busy())

    def test_the_games_own_log_is_not_shown(self):
        self.write("run.sh", "printf '\\033[2m2026-12-01T19:30:18.379191Z\\033[0m \\033[32m INFO\\033[0m chatter\\n'\n"
                             "echo '7193.855:00f8:02d0:info:vkd3d-proton:swapchain'\necho '2026-12-01T19:30:18.379191Z ERROR bad'\necho kept\n")
        s = self.session()
        s.start("play")
        self.done(s)
        text = s.news()
        self.assertNotIn("chatter", text)
        self.assertNotIn("swapchain", text)
        self.assertIn("ERROR bad", text)
        self.assertIn("kept", text)
        self.assertNotIn("\x1b", text)

    def test_half_a_line_waits_for_the_other_half_while_something_runs(self):
        self.write("run.sh", "printf 'one\\ntw'; sleep 60\n")
        s = self.session()
        s.start("play")
        got = []
        self.wait(lambda: got.append(s.news()) or "one\n" in "".join(got))
        time.sleep(0.2)
        self.assertNotIn("tw", "".join(got) + s.news())
        s.stop()
        self.wait(lambda: not s.busy())

    def test_a_long_output_shows_its_end(self):
        self.write("run.sh", "for i in $(seq 2000); do echo \"line $i\"; done\n")
        s = self.session()
        s.start("play")
        self.done(s)
        text = s.news(most=1000)
        self.assertIn("line 2000\n", text)
        self.assertLess(len(text), 1100)

    def test_without_gtk_the_window_says_what_to_install(self):
        (self.root / "nogtk/gi").mkdir(parents=True)
        (self.root / "nogtk/gi/__init__.py").write_text("raise ImportError('not here')\n")
        r = self.run_it(PYTHONPATH=str(self.root / "nogtk"))
        self.assertEqual(r.returncode, 2)
        self.assertIn("python-gobject", r.stderr)
        self.assertNotIn("Traceback", r.stderr)


def gtk():
    try:
        import gi
        gi.require_version("Gtk", "4.0")
        return shutil.which("gtk4-broadwayd")
    except (ImportError, ValueError):
        return None


DRIVER = """
import importlib.machinery, importlib.util, os, sys, time
sys.dont_write_bytecode = True
loader = importlib.machinery.SourceFileLoader("launcher_gui", os.environ["APP"])
v = importlib.util.module_from_spec(importlib.util.spec_from_loader("launcher_gui", loader))
loader.exec_module(v)
w = v.window()
from gi.repository import GLib
def run(seconds):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        while GLib.MainContext.default().iteration(False): pass
        time.sleep(.01)
def picked(key):
    box = w.boxes[key]
    return box.get_model().get_string(box.get_selected())
def pick(key, name):
    model = w.boxes[key].get_model()
    w.boxes[key].set_selected([model.get_string(i) for i in range(model.get_n_items())].index(name))
    run(.1)
def conf(): return v.CONF.read_text()
def ended():
    for _ in range(150):
        run(.1)
        if not w.session.busy() and w.play.get_label() == "PLAY": break
    run(.8)
w.present()
run(.3)
"""


@unittest.skipUnless(gtk(), "needs GTK 4 for Python and gtk4-broadwayd")
class Widgets(App):
    """The window itself, on a display nobody sees."""

    def runtime(self):
        path = self.root / "runtime"
        path.mkdir(mode=0o700, exist_ok=True)
        return str(path)

    def drive(self, script):
        """Runs `script` in a process that has the window open."""
        port = 8100 + os.getpid() % 800
        server = subprocess.Popen(["gtk4-broadwayd", "--address=127.0.0.1", f"--port={port}", f":{port}"],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                  env={**os.environ, "XDG_RUNTIME_DIR": self.runtime()})
        try:
            self.wait(lambda: (Path(self.runtime()) / f"broadway{port + 1}.socket").exists())
            env = {k: x for k, x in os.environ.items() if k not in ("WAYLAND_DISPLAY", "DISPLAY")}
            # (systemctl finds the user's systemd by the bus, as the runtime folder is another one.)
            env.update({"GDK_BACKEND": "broadway", "BROADWAY_DISPLAY": f":{port}", "XDG_RUNTIME_DIR": self.runtime(),
                        "HOME": str(self.root / "home"), "APP": str(self.app / "launcher.py")})
            r = subprocess.run([sys.executable, "-B", "-c", DRIVER + script], env=env, capture_output=True, text=True, timeout=90)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertNotIn("Traceback", r.stderr)
            self.assertNotRegex(r.stderr, "CRITICAL|Gtk-WARNING|[A-Za-z]Warning")
        finally:
            server.kill()
            server.wait()

    def test_without_a_display_it_says_so(self):
        r = self.run_it(GDK_BACKEND="broadway", BROADWAY_DISPLAY=":99", XDG_RUNTIME_DIR=self.runtime())
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIn("no display", r.stderr)
        self.assertNotIn("Traceback", r.stderr)

    def test_every_box_is_on_auto_until_run_conf_says_otherwise(self):
        self.drive("""
assert {picked(k) for k in w.boxes} == {"Auto"}, {k: picked(k) for k in w.boxes}
assert set(w.boxes) == {r.key for r in v.ROWS}
""")
        self.assertEqual(self.conf(), f"GAME='{self.game}'\n")

    def test_shows_what_run_conf_asks_for(self):
        self.conf(f"GAME='{self.game}'\nCONSOLE=series-x\nVICTORY_FRAME_INTERVAL_MS=25\nVICTORY_AMBIENT=0.5\nMUTE=$(echo 1)\n")
        self.drive(f"""
assert picked("CONSOLE") == "Series X (heavier)", picked("CONSOLE")
assert picked("VICTORY_FRAME_INTERVAL_MS") == "25 (run.conf)"
assert picked("MUTE") == "$(echo 1) (run.conf)"
assert picked("VICTORY_OUTPUT") == "Auto"
assert w.folder.get_text() == {str(self.game)!r}
assert w.extra.get_text() == "VICTORY_AMBIENT=0.5"
assert "Series X" in w.summary.get_text()
assert "interface" in w.notes.get_text()
""")

    def test_opening_and_closing_it_changes_nothing(self):
        text = f"# mine\nGAME='{self.game}'\nCONSOLE=series-x\nVICTORY_FRAME_INTERVAL_MS=25\nMUTE=$(echo 1)\nif true; then\nX=1\nfi\n"
        self.conf(text)
        self.drive("w.close(); run(.2)")
        self.assertEqual(self.conf(), text)

    def test_a_pick_is_written_and_auto_takes_it_out(self):
        self.drive("""
pick("CONSOLE", "Series X (heavier)")
assert "CONSOLE=series-x\\n" in conf(), conf()
assert "Series X" in w.summary.get_text()
pick("CONSOLE", "Auto")
assert "CONSOLE" not in conf(), conf()
assert w.notes.get_text() == "" or "Shaders" in w.notes.get_text(), w.notes.get_text()
""")

    def test_a_value_of_no_choice_goes_when_another_is_picked(self):
        self.conf(f"GAME='{self.game}'\nVICTORY_FRAME_INTERVAL_MS=25\n")
        self.drive("""
pick("VICTORY_FRAME_INTERVAL_MS", "60 fps")
assert "VICTORY_FRAME_INTERVAL_MS=16.667\\n" in conf(), conf()
box = w.boxes["VICTORY_FRAME_INTERVAL_MS"].get_model()
assert not any("run.conf" in box.get_string(i) for i in range(box.get_n_items()))
""")

    def test_what_is_written_by_hand_meanwhile_is_shown(self):
        self.drive("""
with open(v.CONF, "a") as f: f.write("# mine\\nCONSOLE=series-x\\n")
run(1.3)
assert picked("CONSOLE") == "Series X (heavier)"
pick("MUTE", "Muted")
assert "# mine\\nCONSOLE=series-x\\nMUTE=1\\n" in conf(), conf()
""")

    def test_what_is_being_typed_is_not_wiped_by_what_is_written_by_hand(self):
        self.drive("""
w.extra.grab_focus(); w.extra.set_text("VICTORY_AMBIENT=0.")
with open(v.CONF, "a") as f: f.write("CONSOLE=series-x\\n")
run(1.3)
assert picked("CONSOLE") == "Series X (heavier)"
assert w.extra.get_text() == "VICTORY_AMBIENT=0.", w.extra.get_text()
""")

    def test_auto_for_a_line_it_cannot_change_says_so_and_shows_what_is_there(self):
        self.conf(f"GAME='{self.game}'\nCONSOLE=$(pick)\n")
        self.drive("""
said = []
w.say = lambda text, detail="": said.append(text + detail)
pick("CONSOLE", "Auto")
assert said and "line 2" in said[0], said
assert picked("CONSOLE") == "$(pick) (run.conf)", picked("CONSOLE")
""")

    def test_the_folder_and_the_other_switches_are_written_when_it_closes(self):
        self.drive("""
w.folder.set_text("/some where"); w.extra.set_text("VICTORY_AMBIENT=0.5 RADV_DEBUG='a b'")
w.close(); run(.2)
""")
        self.assertEqual(self.conf(), "GAME='/some where'\nVICTORY_AMBIENT=0.5\nRADV_DEBUG='a b'\n")

    def test_a_mistake_in_the_other_switches_is_said_at_play(self):
        self.drive("""
said = []
w.say = lambda text, detail="": said.append(text + detail)
w.extra.set_text("VICTORY_AMBIENT"); w.play.emit("clicked"); run(.3)
assert said and "NAME=value" in said[0], said
""")
        self.assertEqual(self.seen(), [])

    def test_play_starts_the_title_and_comes_back(self):
        self.drive("""
assert w.play.get_label() == "PLAY"
w.play.emit("clicked")
assert w.pages.get_visible_child_name() == "output"
ended()
assert w.play.get_label() == "PLAY", w.play.get_label()
assert w.pages.get_visible_child_name() == "settings"
""")
        self.assertEqual([c[0][0] for c in self.seen()], ["play"])

    def test_play_says_what_is_missing(self):
        self.conf("")
        self.drive("""
said = []
w.say = lambda text, detail="": said.append(text + detail)
w.play.emit("clicked"); run(.2)
assert said and "game folder" in said[0], said
assert w.play.get_label() == "PLAY"
""")
        self.assertEqual(self.seen(), [])

    def test_play_becomes_stop_while_something_runs(self):
        self.write("run.sh", "sleep 60\n")
        self.drive("""
w.play.emit("clicked"); run(.8)
assert w.play.get_label() == "STOP", w.play.get_label()
assert not any(b.get_sensitive() for b in w.tools)
w.session.stop()
ended()
assert w.play.get_label() == "PLAY"
assert all(b.get_sensitive() for b in w.tools)
""")

    def test_output_is_of_the_last_command(self):
        self.drive("""
def text():
    b = w.text.get_buffer()
    return b.get_text(b.get_start_iter(), b.get_end_iter(), False)
w.start("doctor"); ended()
assert text().count("the patched Mesa") == 1, text()
w.start("fps"); ended()
assert "the patched Mesa" not in text(), text()
assert text().count("(ended with code 2)") == 1, text()
""")

    def test_output_follows_what_is_said_without_jumping(self):
        self.drive("""
w.session.log.parent.mkdir(parents=True, exist_ok=True)
w.session.log.write_text("".join(f"line {i}\\n" for i in range(300)))
w.show_page("output"); run(1.5)
at = w.told_at
def end(): return at.get_upper() - at.get_page_size()
assert end() > 500 and end() - at.get_value() <= 8, (at.get_value(), end())
top = at.get_value()
for n in range(3):
    with open(w.session.log, "a") as f: f.write(f"more {n}\\nand more\\n")
    run(.7)
assert end() - at.get_value() <= 8 and end() > top, (at.get_value(), end(), top)
at.set_value(40); run(.1)
with open(w.session.log, "a") as f: f.write("later\\n" * 20)
run(.8)
assert at.get_value() == 40, at.get_value()
""")

    def test_output_keeps_the_last_lines_of_very_many(self):
        self.drive("""
w.session.log.parent.mkdir(parents=True, exist_ok=True)
w.session.log.write_text("old\\n")
w.show_page("output"); run(.8)
for n in range(3):
    with open(w.session.log, "a") as f: f.write("".join(f"line {n} {i}\\n" for i in range(1500)))
    run(.8)
b = w.text.get_buffer()
assert b.get_line_count() <= 2001, b.get_line_count()
assert b.get_text(b.get_start_iter(), b.get_end_iter(), False).endswith("line 2 1499\\n")
""")


if __name__ == "__main__":
    unittest.main()
