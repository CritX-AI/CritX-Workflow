#!/usr/bin/env python3
"""Select installed Workflow desktop tools without changing their configuration."""
import argparse
import os
from pathlib import Path
import shlex
import sys

DESKTOP = Path(__file__).resolve().parents[1] / "workflow-desktop"
sys.path.insert(0, str(DESKTOP))
from common import DesktopError, FORMAT, absolute, binding, private_directory, private_file, safe_path, save_json


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--output", required=True, type=Path, help="New private installation directory")
    parser.add_argument("--workflow", required=True, type=Path, help="Installed critx-workflow with review support")
    parser.add_argument("--herdr", type=Path, help="Installed herdr for launching into a new pane")
    parser.add_argument("--release", type=Path, help="Installed native release operator")
    parser.add_argument("--release-state", type=Path)
    parser.add_argument("--database-url-file", type=Path)
    parser.add_argument("--launcher", type=Path, help="New launcher path")
    args = parser.parse_args()
    if os.getuid() == 0 or os.getuid() != os.geteuid():
        raise DesktopError("Run setup as the ordinary owner")
    output = absolute(args.output)
    private_directory(output.parent)
    tools = {name: binding(absolute(path).resolve(strict=True), executable=True)
             for name in ("workflow", "release", "herdr") if (path := getattr(args, name))}
    release = None
    if any((args.release, args.release_state, args.database_url_file)):
        if not all((args.release, args.release_state, args.database_url_file)):
            parser.error("Select --release, --release-state and --database-url-file together")
        state = absolute(args.release_state)
        private_directory(state if state.exists() else state.parent)
        release = {"state_dir": str(state), "database_url_file": str(private_file(args.database_url_file))}
    path = absolute(args.launcher) if args.launcher else None
    if path:
        safe_path(path.parent)
    output.mkdir(mode=0o700)
    config = output / "desktop.json"
    try:
        save_json(config, {"format": FORMAT, "tools": tools, "release": release})
        if path:
            argv = [sys.executable, str(DESKTOP / "desktop.py"), "--config", str(config)]
            fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o700)
            try:
                with os.fdopen(fd, "w") as stream:
                    stream.write("#!/bin/sh\nexec " + shlex.join(argv) + ' "$@"\n')
            except OSError:
                path.unlink()
                raise
    except (DesktopError, OSError):
        config.unlink(missing_ok=True)
        output.rmdir()
        raise
    print(config)


if __name__ == "__main__":
    try:
        main()
    except (DesktopError, OSError) as error:
        sys.exit(f"setup-workflow-desktop: {error}")
