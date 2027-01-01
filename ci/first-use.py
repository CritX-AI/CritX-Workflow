# SPDX-License-Identifier: SUL-1.0
"""Compare first-use examples with their printed output in a disposable checkout.

Exercise the locked build from a committed checkout or an exported source
tree with the same sibling sources as the documented Cargo configuration.
"""

import argparse
from contextlib import contextmanager
import json
import ntpath
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[1]
FOUNDATION_SHA = "b86812301dac7b67175e3c04f76fd519bd34865d"
CERT_SHA = "150f8b9e64521c27abe82c7b76f0840565685bc1"
PLATFORMS = {"linux": "sh", "macos": "sh", "windows": "powershell"}
DEPENDENCIES = "Resolve the locked dependencies"
SECTIONS = {
    DEPENDENCIES: "sh powershell",
    "Select a chapter edit": "sh text powershell text",
    "Review a JSON heading": "sh text powershell text",
    "Read the decision": "sh text powershell text",
}
EXAMPLES = dict.fromkeys(("README.md", "docs/content/en/pages/getting-started.md"), SECTIONS)
FENCE = re.compile(rb"^```([^\r\n]*)\r?\n(.*?)^```\r?$", re.M | re.S)


def examples(platform):
    blocks = []
    for page, sections in EXAMPLES.items():
        for pin in (FOUNDATION_SHA, CERT_SHA):
            if pin not in (ROOT / page).read_text(encoding="utf-8"):
                raise ValueError(f"{page}: missing candidate revision {pin}")
        chapters = re.split(rb"^## ([^\r\n]+)\r?$", (ROOT / page).read_bytes(), flags=re.M)
        for heading, shape in sections.items():
            location = f"{page}: {heading}"
            match = [body for title, body in zip(chapters[1::2], chapters[2::2])
                     if title == heading.encode()]
            parsed = FENCE.findall(match[0]) if len(match) == 1 else []
            if [kind for kind, _ in parsed] != shape.encode().split() or any(
                not body.strip() for _, body in parsed
            ):
                raise ValueError(f"{location}: expected these fences in order: {shape}")
            for index, (kind, commands) in enumerate(parsed):
                if kind == PLATFORMS[platform].encode():
                    # Cargo reports fetch progress on stderr.
                    expected = b"" if heading == DEPENDENCIES else parsed[index + 1][1]
                    blocks.append((location, commands, expected))
    return blocks


def shell_script(blocks, marker, powershell):
    if powershell:
        script = (b"[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n"
                  b"$ErrorActionPreference = 'Stop'\n"
                  b"[Console]::WriteLine($PSVersionTable.PSVersion.ToString())\n")
        proceed = b"if ([Console]::ReadLine() -ne 'continue') { exit 1 }\n"
    else:
        script = b"printf '%s\\n' ready\n"
        proceed = b"IFS= read -r reply && [ \"$reply\" = continue ] || exit 1\n"
    for _, commands, _ in blocks:
        # The documented examples use one complete command per line. Keep those
        # bytes intact; separate commands only to collect their exit statuses.
        for command in commands.splitlines(keepends=True):
            if powershell:
                script += (b"$global:LASTEXITCODE = 0\ntry {\n" + command
                           + b"$firstUseStatus = if ($?) { 0 } elseif ($LASTEXITCODE) { $LASTEXITCODE } else { 1 }\n"
                           + b"} catch { [Console]::Error.WriteLine($_); $firstUseStatus = 1 }\n"
                           + b"[Console]::WriteLine('" + marker + b"' + $firstUseStatus)\n"
                           + b"if ($firstUseStatus -ne 0) { exit $firstUseStatus }\n")
            else:
                script += (command + b"first_use_status=$?\n"
                           + b"printf '" + marker + b"%s\\n' \"$first_use_status\"\n"
                           + b"[ \"$first_use_status\" -eq 0 ] || exit \"$first_use_status\"\n")
        script += proceed
    return script


def read_result(pipe, marker):
    output = bytearray()
    for line in pipe:
        before, token, status = line.rpartition(marker)
        if token:
            output.extend(before)
            return int(status), bytes(output)
        output.extend(line)
    return None, bytes(output)


def compare_blocks(session, blocks, marker):
    passed = True
    for location, commands, expected in blocks:
        print(location)
        actual = b""
        running = True
        for command in commands.splitlines():
            if running:
                status, output = read_result(session.stdout, marker)
                actual += output
                result = "ok" if status == 0 else f"exit {status}" if status is not None else "no status"
                running = status == 0
            else:
                result = "not run"
            print(f"  {result}: {command.decode('utf-8')}")
        expected = expected.replace(b"\r\n", b"\n")
        actual = actual.replace(b"\r\n", b"\n")
        if expected != actual:
            for label, output in (("Expected", expected), ("Actual", actual)):
                print(f"  {label}:")
                for line in output.splitlines(keepends=True):
                    print(f"    {line.decode('utf-8', errors='backslashreplace')!r}")
                if not output:
                    print("    (no stdout)")
            passed = False
        if not running:
            return False
        session.stdin.write(b"continue\n")
        session.stdin.flush()
    return passed


def run(blocks, executable, powershell, scratch):
    # Neither the baseline nor later Git commands may use the caller's repository.
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    env.update(TMPDIR=str(scratch), TEMP=str(scratch), TMP=str(scratch),
               XDG_CONFIG_HOME=str(scratch / "config"), XDG_STATE_HOME=str(scratch / "state"))
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR="")
    checkout = scratch / "workflow"
    if (ROOT / ".git").exists():
        subprocess.run(["git", "clone", "--quiet", "--local", "--no-hardlinks", str(ROOT), str(checkout)], env=env, check=True)
        # A detached PR checkout may have no branches for the chapter clone to track.
        subprocess.run(["git", "checkout", "--quiet", "-B", "main"], env=env, cwd=checkout, check=True)
    else:
        # The examples and catalog fixtures contain their own .critx policies.
        ignore = shutil.ignore_patterns("target", ".git", ".dd-12", ".omp")
        shutil.copytree(ROOT, checkout, ignore=lambda directory, names:
                        ignore(directory, names) | ({".cargo", ".critx"} if Path(directory) == ROOT else set()),
                        symlinks=True)
        for args in (["init", "--quiet", "--initial-branch=main", "--template="],
                     ["add", "--", ".", ":!.cargo"],
                     ["-c", "user.name=First Use", "-c", "user.email=first-use@example.invalid",
                      "commit", "--no-gpg-sign", "--quiet", "-m", "First-use sources"]):
            subprocess.run(["git", *args], env=env, cwd=checkout, check=True)
    # Cargo resolves paths in ci/cargo-siblings.toml from the project root.
    # Preserve the selected sources when moving only Workflow into scratch.
    # The chapter clone below uses HEAD and never inherits these local paths.
    config = checkout / "ci/cargo-siblings.toml"
    if config.is_symlink() or not config.is_file():
        raise ValueError("expected a regular ci/cargo-siblings.toml")

    def sibling(match):
        path = ROOT / match[1]
        return "path = " + json.dumps(path.resolve().as_posix(), ensure_ascii=False)

    config.write_text(re.sub(
        r'path = "(\.\./[^"]+)"',
        sibling,
        config.read_text(encoding="utf-8"),
    ), encoding="utf-8")
    marker = f"first-use-{uuid4().hex}:".encode()
    source = scratch / "commands"
    source.write_bytes(shell_script(blocks, marker, powershell))
    if powershell:
        env["WORKFLOW_FIRST_USE_SCRIPT"] = str(source)
        args = ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                "& ([scriptblock]::Create([IO.File]::ReadAllText($env:WORKFLOW_FIRST_USE_SCRIPT)))"]
    else:
        args = [str(source)]
        version = subprocess.run([executable, "--version"], env=env, cwd=checkout, stdin=subprocess.DEVNULL,
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        lines = version.stdout.splitlines()
        if not lines and Path(executable).resolve().name == "dash" and shutil.which("dpkg-query"):
            version = subprocess.run(["dpkg-query", "-W", "dash"], stdout=subprocess.PIPE, text=True)
            lines = version.stdout.splitlines()
        print(f"Shell: {Path(executable).name} ({lines[0] if lines else 'version not reported'})", flush=True)
    with subprocess.Popen([executable, *args], cwd=checkout, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as session:
        try:
            ready = session.stdout.readline()
            if powershell:
                print(f"Shell: {Path(executable).name} ({ready.decode('utf-8').strip()})", flush=True)
            passed = bool(ready) and compare_blocks(session, blocks, marker)
        finally:
            session.stdin.close()
        return session.wait() == 0 and passed


def windows_extended_path(path):
    path = ntpath.abspath(path)
    if path.startswith(("\\\\?\\", "\\\\.\\")):
        return path
    if path.startswith("\\\\"):
        return "\\\\?\\UNC\\" + path[2:]
    return "\\\\?\\" + path


@contextmanager
def scratch_directory(local=None):
    # Python's recursive cleanup needs long paths even when PowerShell and Git don't.
    parent = windows_extended_path(local) if local is not None else None
    with tempfile.TemporaryDirectory(prefix="workflow-first-use-", dir=parent) as directory:
        path = Path(directory)
        yield path if local is None else local / path.name


def clean_run(blocks, executable, powershell):
    # Each page starts in a fresh standalone Workflow checkout.
    app_data = os.environ.get("LOCALAPPDATA") if powershell else None
    local = Path(app_data) if app_data else None
    with scratch_directory(local) as scratch:
        return run(blocks, executable, powershell, scratch)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--list", action="store_true", help="print the examples without running them")
    parser.add_argument("--platform", choices=PLATFORMS, help="choose a platform for --list")
    args = parser.parse_args()
    if args.platform and not args.list:
        parser.error("--platform requires --list")
    platform = args.platform or {"darwin": "macos", "win32": "windows"}.get(sys.platform, sys.platform)
    if platform not in PLATFORMS:
        parser.error(f"unsupported platform: {platform}")
    try:
        blocks = examples(platform)
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 2
    if args.list:
        for location, commands, expected in blocks:
            sys.stdout.buffer.write(f"{location}\n```{PLATFORMS[platform]}\n".encode() + commands + b"```\n")
            if expected:
                sys.stdout.buffer.write(b"```text\n" + expected + b"```\n")
        return 0
    if not shutil.which("git"):
        print("First use requires Git on PATH (Git for Windows in PowerShell).", file=sys.stderr)
        return 1
    if not shutil.which("jq"):
        print("First use requires jq on PATH to inspect JSON records.", file=sys.stderr)
        return 1
    powershell = platform == "windows"
    if powershell and not shutil.which("py"):
        print("First use on Windows requires the py launcher on PATH.", file=sys.stderr)
        return 1
    if powershell and not shutil.which("powershell.exe"):
        print("First use on Windows requires Windows PowerShell on PATH.", file=sys.stderr)
        return 1

    shells = ["powershell.exe"] if powershell else ["sh"]
    if powershell and (pwsh := shutil.which("pwsh.exe")):
        shells.append(pwsh)
    passed = True
    for shell in shells:
        executable = shutil.which(shell)
        try:
            if executable is None:
                raise OSError(f"required shell not found: {shell}")
            for page in EXAMPLES:
                chapter = [block for block in blocks if block[0].startswith(page + ":")]
                passed = clean_run(chapter, executable, powershell) and passed
        except (OSError, subprocess.CalledProcessError) as error:
            print(error, file=sys.stderr)
            passed = False
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
