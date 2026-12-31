"""A changed desktop executable is refused before it can open a review."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class Applications(unittest.TestCase):
    def test_launcher_refusal_is_clean_and_studio_environment_is_isolated(self):
        tools = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory(dir=tools) as tmp:
            root = Path(tmp)
            exe = root / "workflow"
            exe.write_text("#!/bin/sh\nenv\n")
            exe.chmod(0o700)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            launcher = bin_dir / "studio"
            output = root / "selection"
            setup = [sys.executable, "-B", tools / "scripts/setup-workflow-desktop.py",
                     "--workflow", exe, "--output", output, "--launcher", launcher]
            bin_dir.chmod(0o777)
            self.assertNotEqual(subprocess.run(setup, capture_output=True).returncode, 0)
            self.assertFalse(output.exists())
            bin_dir.chmod(0o755)
            launcher.touch()
            self.assertNotEqual(subprocess.run(setup, capture_output=True).returncode, 0)
            self.assertFalse(output.exists())
            launcher.unlink()
            subprocess.run(setup, check=True, capture_output=True)
            names = ("CLAUDECODE", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN",
                     "ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY", "AWS_BEARER_TOKEN_BEDROCK", "HERDR_PANE",
                     "OMP_PROFILE", "PI_PROFILE", "PI_CONFIG_FILES", "OMP_CONFIG_FILES",
                     "PI_CODING_AGENT_DIR", "OMP_CODING_AGENT_DIR")
            env = {"PATH": os.defpath, "CLAUDE_CONFIG_DIR": "ordinary", **dict.fromkeys(names, "outer-session")}
            studio = subprocess.run([launcher, "review", "chapter"], env=env, text=True,
                                    check=True, capture_output=True)
            self.assertNotIn("outer-session", studio.stdout)
            self.assertIn("CLAUDE_CONFIG_DIR=ordinary\n", studio.stdout)

    def test_replaced_workflow_cannot_launch_under_saved_selection(self):
        tools = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory(dir=tools) as tmp:
            root = Path(tmp)
            exe = root / "workflow"
            exe.write_text("#!/bin/sh\nexit 0\n")
            exe.chmod(0o700)
            setup = tools / "scripts/setup-workflow-desktop.py"
            subprocess.run([sys.executable, "-I", "-B", setup, "--workflow", exe, "--output", root / "selection"],
                           check=True, capture_output=True)
            cmd = [sys.executable, "-B", tools / "workflow-desktop/desktop.py",
                   "--config", root / "selection/desktop.json"]
            subprocess.run([*cmd, "doctor"], check=True, capture_output=True)
            exe.write_text("#!/bin/sh\ntouch launched\n")
            refused = subprocess.run([*cmd, "review", "chapter"], cwd=root, capture_output=True)
            self.assertNotEqual(refused.returncode, 0)
            self.assertFalse((root / "launched").exists())
