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
        self.binary = self.root / "runtime" / "layer.exe"
        self.binary.parent.mkdir()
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
        for call in command.call_args_list:
            self.assertEqual(call.kwargs["cwd"], self.binary.parent.resolve())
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
        self.assertEqual(command.call_args.kwargs["cwd"], self.binary.parent.resolve())
        env = command.call_args.kwargs["env"]
        self.assertEqual(env["LARP_DATA_DIR"], run.windows_path(
            options.state.resolve() / "data", options.runner,
        ))
        self.assertTrue(options.capture_dir.is_dir())

        command.reset_mock()
        with self.assertRaises(FileExistsError):
            run.runtime(options)
        command.assert_not_called()

    @patch.object(run, "command")
    def test_smoke_rejects_directory_as_title(self, command):
        options = self.options("smoke")
        options.title = self.root
        with self.assertRaisesRegex(ValueError, "title must be an executable file"):
            run.runtime(options)
        command.assert_not_called()

    @patch.object(run, "command")
    def test_run_rejects_using_launcher_directory_as_state(self, command):
        options = self.options("run")
        options.state = self.binary.parent
        with self.assertRaisesRegex(ValueError, "separate from the launcher directory"):
            run.runtime(options)
        command.assert_not_called()

    def test_child_observes_launcher_directory_and_external_state(self):
        state = self.root / "state"
        capture = self.root / "captures"
        program = (
            "import os; from pathlib import Path; "
            "print(Path.cwd()); print(os.environ['LARP_DATA_DIR']); print(os.environ['LARP_CAPTURE'])"
        )
        result = subprocess.run(
            [sys.executable, "-B", str(Path(run.__file__).resolve()), "run",
             "--binary", str(self.binary), "--title", str(self.title), "--state", str(state),
             "--capture-dir", str(capture), "--runner", sys.executable,
             "--runner=-c", f"--runner={program}"],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            str(self.binary.parent.resolve()),
            run.windows_path(state.resolve() / "data", [sys.executable]),
            run.windows_path(capture.resolve(), [sys.executable]),
        ])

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
