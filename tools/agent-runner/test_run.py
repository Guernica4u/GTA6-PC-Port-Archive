"""Test command construction with synthetic paths and a mocked process."""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import run


class RunnerTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.binary = self.root / "layer.exe"
        self.title = self.root / "input with spaces.exe"
        self.binary.touch()
        self.title.touch()

    def options(self, action):
        return argparse.Namespace(
            action=action, binary=self.binary, title=self.title,
            runner=["example-runner"], state=self.root / "state",
            capture_dir=self.root / "captures", console="series-s",
        )

    @patch.object(run, "command")
    def test_smoke_inspects_without_executing_title(self, command):
        run.runtime(self.options("smoke"))
        commands = [call.args[0] for call in command.call_args_list]
        self.assertEqual(commands[0][-1], "--help")
        self.assertEqual(commands[1][-3:], [
            "inspect", run.windows_path(self.title.resolve(), ["example-runner"]), "--imports",
        ])

    @patch.object(run, "command")
    def test_launch_uses_explicit_paths_and_exits_on_existing_capture_dir(self, command):
        options = self.options("run")
        with patch.dict(os.environ, {"LARP_DATA_DIR": "from-environment"}):
            run.runtime(options)
        args = command.call_args.args[0]
        self.assertEqual(args[-3:], ["--console", "series-s", "--execute"])
        self.assertEqual(command.call_args.kwargs["cwd"], options.state.resolve())
        env = command.call_args.kwargs["env"]
        self.assertEqual(env["LARP_DATA_DIR"], run.windows_path(
            options.state.resolve() / "data", options.runner,
        ))
        self.assertTrue(options.capture_dir.is_dir())

        command.reset_mock()
        with self.assertRaises(FileExistsError):
            run.runtime(options)
        command.assert_not_called()

    def test_rejects_tree_marked_as_checkout(self):
        (self.root / ".larp-root").touch()
        with self.assertRaisesRegex(ValueError, "outside the source tree"):
            run.external_path(self.root / "capture")

    def test_cli_propagates_runner_failure(self):
        result = subprocess.run(
            [sys.executable, "-B", str(Path(run.__file__).resolve()), "smoke",
             "--binary", str(self.binary), "--runner", sys.executable,
             "--runner=-c", "--runner=raise SystemExit(7)"],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 7, result.stderr)
