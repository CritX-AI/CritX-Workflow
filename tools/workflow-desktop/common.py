"""Private operator selection and native desktop launch; no credential discovery."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import signal
import stat
import subprocess
import time

FORMAT = "critx.workflow-desktop/2"
MAX_JSON = 1024 * 1024
class DesktopError(ValueError):
    """An operator-facing error that contains no secret or child output."""


def strict_json(raw):
    def pairs(items):
        result = {}
        for key, value in items:
            if key in result:
                raise DesktopError("Duplicate JSON member")
            result[key] = value
        return result
    try:
        return json.loads(raw, object_pairs_hook=pairs,
                          parse_constant=lambda _: (_ for _ in ()).throw(DesktopError("Nonfinite JSON value")))
    except (UnicodeError, json.JSONDecodeError) as error:
        raise DesktopError("Invalid UTF-8 JSON") from error


def absolute(value):
    if not isinstance(value, (str, Path)):
        raise DesktopError("Explicit absolute path required")
    text = str(value)
    path = Path(text)
    if not path.is_absolute() or ".." in path.parts or any(ord(c) < 32 for c in text):
        raise DesktopError("Explicit absolute path without traversal required")
    return path


def safe_path(value):
    path = absolute(value)
    for part in [path, *path.parents]:
        info = part.lstat()
        if stat.S_ISLNK(info.st_mode) or info.st_uid not in (0, os.getuid()) or info.st_mode & 0o022:
            raise DesktopError("Selected path has unsafe ownership, links or writable ancestry")
    return path


def private_directory(value):
    path = safe_path(value)
    info = path.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise DesktopError("An existing owned private directory is required")
    return path


def private_file(value, maximum=MAX_JSON):
    path = safe_path(value)
    info = path.stat()
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
            or info.st_mode & 0o077 or info.st_nlink != 1 or info.st_size > maximum):
        raise DesktopError("An owned private single-link regular file within the size bound is required")
    return path


def save_json(value, document):
    path = absolute(value)
    private_directory(path.parent)
    raw = (json.dumps(document, ensure_ascii=False, indent=2, allow_nan=False) + "\n").encode()
    if len(raw) > MAX_JSON:
        raise DesktopError("Private JSON exceeds 1 MiB")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as stream:
        stream.write(raw)
        stream.flush()
        os.fsync(stream.fileno())


def digest(path):
    with Path(path).open("rb") as stream:
        return "sha256:" + hashlib.file_digest(stream, "sha256").hexdigest()


def binding(value, *, executable=False):
    path = safe_path(value)
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or info.st_size > 512 * 1024 * 1024:
        raise DesktopError("Selected tool/source must be a bounded regular file")
    if executable and not os.access(path, os.X_OK):
        raise DesktopError("Selected tool is not executable")
    return {"path": str(path), "sha256": digest(path)}


def verify_binding(value, *, executable=False):
    if not isinstance(value, dict) or set(value) != {"path", "sha256"}:
        raise DesktopError("Exact path and SHA-256 tool/source binding required")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", str(value["sha256"])):
        raise DesktopError("Invalid selected SHA-256")
    if binding(value["path"], executable=executable) != value:
        raise DesktopError("Selected tool/source bytes changed; select and qualify a new installation")


def load_config(value):
    if os.getuid() == 0 or os.getuid() != os.geteuid():
        raise DesktopError("Use the ordinary non-root owner account")
    config = strict_json(private_file(value).read_bytes())
    if set(config) != {"format", "tools", "release"} or config["format"] != FORMAT:
        raise DesktopError("Unsupported desktop selection; run setup-workflow-desktop.py")
    tools = config["tools"]
    if "workflow" not in tools or set(tools) - {"workflow", "release", "herdr"}:
        raise DesktopError("Unknown or missing desktop executable")
    for selected in tools.values():
        verify_binding(selected, executable=True)
    selected = config["release"]
    if selected is not None:
        if set(selected) != {"state_dir", "database_url_file"} or "release" not in tools:
            raise DesktopError("Invalid release selection")
        state = absolute(selected["state_dir"])
        private_directory(state if state.exists() else state.parent)
        private_file(selected["database_url_file"])
    return config


def tool(config, name):
    # load_config has checked all bytes once for this invocation. Same-user
    # malicious replacement during launch is outside the trusted-owner boundary.
    return config["tools"][name]["path"]


def run(argv, *, cwd=None, timeout=30, env=None):
    """Bound both streams and the owned process group; never retry a command."""
    child = subprocess.Popen([str(a) for a in argv], cwd=cwd, env=env,
                             stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, start_new_session=True)
    streams = {"stdout": bytearray(), "stderr": bytearray()}
    deadline = time.monotonic() + timeout
    try:
        with selectors.DefaultSelector() as selector:
            for name in streams:
                selector.register(getattr(child, name), selectors.EVENT_READ, name)
            while selector.get_map():
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise DesktopError("Owned command timed out; no automatic retry")
                for key, _ in selector.select(remaining):
                    data = os.read(key.fileobj.fileno(), 65536)
                    if not data:
                        selector.unregister(key.fileobj)
                        continue
                    output = streams[key.data]
                    if len(output) + len(data) > MAX_JSON:
                        raise DesktopError("Owned command output exceeded 1 MiB; no automatic retry")
                    output.extend(data)
            code = child.wait(timeout=max(0.001, deadline - time.monotonic()))
        return subprocess.CompletedProcess(argv, code, bytes(streams["stdout"]), bytes(streams["stderr"]))
    except BaseException:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait()
        raise
    finally:
        child.stdout.close()
        child.stderr.close()


def herdr_pane(config, argv, cwd, label):
    if os.environ.get("HERDR_ENV") != "1" or not os.environ.get("HERDR_PANE_ID"):
        raise DesktopError("Run this action inside the existing Herdr-managed pane")
    host = tool(config, "herdr")
    current = run([host, "pane", "current", "--current"])
    if current.returncode:
        raise DesktopError("The calling Herdr pane is unavailable")
    created = run([host, "pane", "split", "--current", "--direction", "down",
                   "--cwd", str(absolute(cwd)), "--no-focus"])
    if created.returncode:
        raise DesktopError("Herdr refused creation; no existing pane was selected")
    try:
        pane = strict_json(created.stdout)["result"]["pane"]["pane_id"]
        if not isinstance(pane, str) or not re.fullmatch(r"w[0-9]+:p[0-9]+", pane):
            raise ValueError()
    except (ValueError, KeyError, TypeError) as error:
        raise DesktopError("Herdr did not return the new owned pane identity") from error
    renamed = run([host, "pane", "rename", pane, label])
    if renamed.returncode:
        raise DesktopError("Owned pane created but labeling failed; inspect it manually")
    launched = run([host, "pane", "run", pane, "exec " + shlex.join([str(x) for x in argv])])
    if launched.returncode:
        raise DesktopError("Owned pane command admission failed; inspect it before any retry")
    return pane
