"""Consumer boundary tests; no provider or protected-terminal qualification substitutes."""
import os
from pathlib import Path
import socket
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import release


class ReleaseBoundaries(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="w3-unit-", dir=Path.home())
        self.root = Path(self.directory.name)
        self.addCleanup(self.directory.cleanup)

    def test_coordinate_override_and_unregistered_commands_fail_before_confirmation(self):
        for command in (["inspect", "--state-dir=/other"], ["inspect", "--database-url-file", "/other"],
                        ["mcp"], ["dashboard"], ["shell"]):
            with self.subTest(command=command), patch.object(release, "confirm") as confirm, patch.object(
                    release.os, "execv") as execute:
                with self.assertRaises(ValueError):
                    release.release({}, SimpleNamespace(native=command))
                confirm.assert_not_called()
                execute.assert_not_called()

    def test_no_terminal_or_piped_answer_cannot_approve(self):
        with patch("builtins.open", side_effect=OSError("no controlling terminal")), patch.object(
                release, "native_argv", return_value=["/native"]), patch.object(release.os, "execv") as execute:
            with self.assertRaises(OSError):
                release.release({}, SimpleNamespace(native=["approve", "--domain-accepted", "--approve-local-effects"]))
            execute.assert_not_called()

    def test_terminal_confirmation_requires_exact_operation(self):
        reader = Mock()
        reader.__enter__ = Mock(return_value=reader)
        reader.__exit__ = Mock(return_value=False)
        reader.fileno.return_value = 9
        reader.readline.return_value = "approve a-different-digest\n"
        writer = Mock()
        writer.__enter__ = Mock(return_value=writer)
        writer.__exit__ = Mock(return_value=False)
        writer.fileno.return_value = 10
        with patch("builtins.open", side_effect=[reader, writer]), patch.object(release.os, "isatty", return_value=True):
            with self.assertRaises(ValueError):
                release.confirm(["approve", "--candidate-digest", "sha256:exact"])
