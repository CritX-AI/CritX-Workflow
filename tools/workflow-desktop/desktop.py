#!/usr/bin/env python3
"""Launch explicitly selected Workflow products from an existing desktop."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from common import DesktopError, herdr_pane, load_config, tool
import release


def doctor(config, _args):
    print(json.dumps({"selected_bytes": "matched", "release_selected": config["release"] is not None}))


def application(config, args):
    exe = tool(config, "workflow")
    command = ["review", "--studio", "--", args.work] if args.command == "review" else ["dash"]
    if args.command == "dashboard" and args.run:
        command += ["--run", args.run]
    argv = [exe, "--root", str(args.root), *command]
    if args.command == "review":
        excluded = {"OMP_PROFILE", "PI_PROFILE", "PI_CONFIG_FILES", "OMP_CONFIG_FILES",
                    "PI_CODING_AGENT_DIR", "OMP_CODING_AGENT_DIR"}
        prefixes = ("CLAUDE", "ANTHROPIC_", "HERDR_", "AWS_BEARER_TOKEN_BEDROCK")
        env = {k: v for k, v in os.environ.items()
               if k == "CLAUDE_CONFIG_DIR" or (k not in excluded and not k.startswith(prefixes))}
        env.update(CRITX_MEMORY_MODE="none", OMP_MEMORY_BACKEND="off")
        os.execve(exe, argv, env)
    else:
        os.execv(exe, argv)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--config", required=True, help="Explicit owner-private desktop selection JSON")
    parser.add_argument("--herdr", action="store_true", help="Launch in one new unfocused sibling of the calling Herdr pane")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("doctor", help="Verify selected bytes, not provider readiness or authority").set_defaults(handler=doctor)
    studio = commands.add_parser("review", help="Open the Workflow review studio for a work ID or file")
    studio.add_argument("work")
    dashboard = commands.add_parser("dashboard", help="Open the read-only workspace dashboard")
    dashboard.add_argument("--run")
    for command in (studio, dashboard):
        command.add_argument("--root", type=Path, default=Path.cwd())
        command.set_defaults(handler=application)
    release.register(commands)
    actual = list(sys.argv[1:] if argv is None else argv)
    args = parser.parse_args(actual)
    config = load_config(args.config)
    if args.herdr:
        if args.command in {"release-mcp", "doctor"} or args.command.startswith("_"):
            raise DesktopError("This stdio/internal command cannot be redirected into a terminal pane")
        # Root flag only: do not remove a native release argument of the same name.
        index = actual.index("--herdr")
        del actual[index]
        if "herdr" not in config["tools"]:
            raise DesktopError("Select herdr at desktop setup to open a pane")
        pane = herdr_pane(config, [sys.executable, str(Path(__file__).resolve()), *actual],
                          Path.cwd(), "CritX " + args.command)
        print(json.dumps({"pane": pane, "command_admitted": True,
                          "execution": "not_observed", "authority": "not_granted"}))
        return 0
    result = args.handler(config, args)
    return result if isinstance(result, int) else 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (ValueError, OSError, RuntimeError, subprocess.SubprocessError) as error:
        # Child diagnostics and paths may contain credentials. Preserve them only
        # in private native evidence, not in a terminal exception dump.
        message = str(error) if isinstance(error, DesktopError) else type(error).__name__
        print("critx-desktop: " + message, file=sys.stderr)
        raise SystemExit(2)
