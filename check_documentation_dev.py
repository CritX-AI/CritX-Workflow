#!/usr/bin/env python3
"""Exercise the native manual editing loop in disposable source/output custody.

No Cargo, network downloads, editor activation or mutation of caller sources.
Build with `cargo build --locked --release -p critx-regen --features dev`, then run
`python3 check_documentation_dev.py --binary target/release/critx-regen --workflow-root .`.
The 90-second readiness and edit deadlines apply to that release build.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import signal
import subprocess
import tempfile
import time
from urllib.parse import urlsplit
from urllib.error import HTTPError
from urllib.request import urlopen


def read_json(url):
    with urlopen(url, timeout=3) as response:
        body = response.read(16385)
        assert len(body) <= 16384, "status bound exceeded"
        return json.loads(body)


def wait_status(url, condition):
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        status = read_json(url)
        if condition(status):
            return status
        time.sleep(0.2)
    raise AssertionError("native generation did not reach the required transition")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--workflow-root", type=Path, required=True)
    args = parser.parse_args()
    binary, root = args.binary.resolve(strict=True), args.workflow_root.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="critx-docs-dev-") as temporary:
        work = Path(temporary)
        source = work / "original-docs"
        shutil.copytree(root / "docs", source, symlinks=True)
        assert not any(path.is_symlink() for path in source.rglob("*")), "source symlink refused"
        output = work / "private-output"
        book = source / "argument.json"
        shutil.copyfile(root / "examples/projects/corpus/isolette/argument.json", book)
        command = [str(binary), "--dev", "--offline", "--source", str(source), "--atlas-root", str(root / "examples/projects/corpus"),
                   "--glossary", str(root / "glossary.json"), "--case-book", str(book), "--output", str(output),
                   "--session", "documentation-smoke", "--http", "127.0.0.1:0"]
        with (work / "native.log").open("wb") as errors:
            child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=errors, start_new_session=True)
            try:
                selector = selectors.DefaultSelector()
                selector.register(child.stdout, selectors.EVENT_READ)
                assert selector.select(90), "native readiness timed out\n" + (work / "native.log").read_text()
                line = child.stdout.readline(16385)
                assert len(line) <= 16384, "readiness bound exceeded"
                if not line:
                    raise AssertionError((work / "native.log").read_text())
                ready = json.loads(line)
                assert ready["format"] == "regen.service-ready/1"
                assert ready["session_id"] == "documentation-smoke"
                status_address = urlsplit(ready["status_url"])
                assert status_address.scheme == "http" and status_address.hostname == "127.0.0.1" and status_address.port
                assert status_address.path == "/__regen/status.json" and not status_address.username and not status_address.password
                assert all(urlsplit(entry).scheme == status_address.scheme and urlsplit(entry).netloc == status_address.netloc
                           for entry in ready["entrypoints"]), "native entrypoint escaped loopback authority"
                initial = read_json(ready["status_url"])
                assert initial["latest_attempt"] == "installed"
                catalog = json.loads(Path(ready["editor_session"]).read_text())
                assert catalog["format"] == "regen.editor-session/2" and catalog["live"]
                page = source / "content/en/pages/index.md"
                original = page.read_bytes()
                selected = [entry for entry in catalog["sources"] if entry["path"] == "content/en/pages/index.md"]
                assert len(selected) == 1 and selected[0]["sha256"] == hashlib.sha256(original).hexdigest()
                roots = {entry["id"]: entry["path"] for entry in catalog["source_roots"]}
                assert Path(roots[selected[0]["root"]]) / selected[0]["path"] == page
                case = [entry for entry in catalog["sources"] if entry["path"] == book.name]
                assert len(case) == 1 and case[0]["sha256"] == hashlib.sha256(book.read_bytes()).hexdigest()
                assert Path(roots[case[0]["root"]]) / case[0]["path"] == book
                marker = "Native documentation edit is visible."
                page.write_bytes(original + ("\n\n" + marker + "\n").encode())
                edited = wait_status(ready["status_url"], lambda state: state["generation"] != initial["generation"])
                origin = ready["status_url"].split("/__regen/", 1)[0]
                entry = ready["entrypoints"][0].split("/g/", 1)[1].split("/", 1)[1]
                url = f"{origin}/g/{edited['generation']}/{entry}"
                with urlopen(url, timeout=3) as response:
                    assert marker in response.read(8 * 1024 * 1024).decode(), "original edit absent from generated page"
                template = source / "templates/page.html"
                template_bytes = template.read_bytes()
                template.write_bytes(template_bytes + b"\n{% unknown_documentation_statement %}\n")
                failed = wait_status(ready["status_url"], lambda state: state["latest_attempt"] == "failed")
                assert failed["generation"] == edited["generation"] == failed["last_good"]
                with urlopen(url, timeout=3) as response:
                    assert marker in response.read(8 * 1024 * 1024).decode(), "failed edit lost last-good page"
                template.write_bytes(template_bytes)
                repaired = wait_status(ready["status_url"], lambda state: state["generation"] != edited["generation"])
                refreshed = json.loads(Path(ready["editor_session"]).read_text())
                assert refreshed["generation"] == repaired["generation"]
                assert refreshed["source_roots"] == catalog["source_roots"], "live authority widened"
                private_site = f"/g/{repaired['generation']}/site/"
                for private in ["/editor-session.json", "/sources.code-workspace", "/.git/config", "/../editor-session.json",
                                private_site + "regen-site.json", private_site + "offline-packet.json"]:
                    try:
                        urlopen(origin + private, timeout=3)
                    except HTTPError as error:
                        assert error.code in (400, 404)
                    else:
                        raise AssertionError("private path was served: " + private)
                child.stdin.write(b"\n")
                child.stdin.flush()
                assert child.wait(timeout=10) == 0, "cooperative stop failed"
                print(json.dumps({"format": "critx.documentation-dev-check/1", "status": "pass",
                                  "transitions": ["initial", "original-edit", "failed-last-good", "repaired", "stopped"],
                                  "source_catalog": "actual-original", "private_routes": "refused",
                                  "browser_editor": "not_run", "external_authority": False}))
            finally:
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGTERM)
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL)
                        child.wait(timeout=5)
                child.stdin.close()
                child.stdout.close()


if __name__ == "__main__":
    main()
