# SPDX-License-Identifier: SUL-1.0
"""Registry operations for the tagged Workflow release job."""

import json
import os
import re
import subprocess
import tempfile
import time
import tomllib
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from ci.check_packages import PACKAGES, REPOSITORY, ROOT, VENDOR, unpack

REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
MAX_INDEX = 4 * 1024 * 1024


def unique_fields(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("duplicate sparse index field")
    return fields


def lookup(name, version):
    """Only a missing crate or a valid index without this version permits upload."""
    url = f"https://index.crates.io/{name[:2]}/{name[2:4]}/{name}"
    request = Request(url, headers={"User-Agent": f"critx-workflow release ({REPOSITORY})"})
    try:
        with urlopen(request, timeout=15) as response:
            data = response.read(MAX_INDEX + 1)
            if response.status != 200 or not data or len(data) > MAX_INDEX:
                raise ValueError(f"unexpected sparse index response for {name}")
    except HTTPError as error:
        if error.code == 404:
            return None
        raise

    versions = {}
    for number, line in enumerate(data.splitlines(), 1):
        if number > 4096 or len(line) > 262144:
            raise ValueError(f"sparse index limit exceeded for {name}")
        row = json.loads(line.decode("utf-8"), object_pairs_hook=unique_fields)
        if (row["name"] != name or not isinstance(row["vers"], str) or not row["vers"]
                or row["vers"] in versions or not re.fullmatch("[0-9a-f]{64}", row["cksum"])
                or not isinstance(row["yanked"], bool)):
            raise ValueError(f"invalid sparse index entry for {name} at line {number}")
        if row["vers"] == version and row["yanked"]:
            raise ValueError(f"{name} {version} has been yanked")
        versions[row["vers"]] = row["cksum"]
    return versions.get(version)


def wait_for(name, version):
    for attempt in range(36):
        if attempt:
            time.sleep(5)
        if checksum := lookup(name, version):
            return checksum
    raise TimeoutError(f"crates.io has not indexed {name} {version}")


def snapshot(directory):
    with (directory / "Cargo.lock").open("rb") as stream:
        packages = tomllib.load(stream)["package"]
    entries = {(p["name"], p["version"]): (p.get("source"), p.get("checksum")) for p in packages}
    if len(entries) != len(packages):
        raise ValueError("ambiguous package name and version in Cargo.lock")
    return entries


def registry_lock():
    """Only Foundation, CERT and ReGen (including its vendor packages) change source."""
    expected = snapshot(ROOT)
    for (name, version), binding in expected.items():
        if binding != (None, None) or name in PACKAGES:
            continue
        if name not in ("critx-wire", "critx-protocol", "critx-cert") and not name.startswith("regen-"):
            raise ValueError(f"unexpected path dependency {name}")
        expected[name, version] = (REGISTRY, wait_for(name, version))
    return expected


def publish(stage, token):
    locked = snapshot(stage)
    lock_bytes = (stage / "Cargo.lock").read_bytes()
    target = stage / "target"
    for name, (version, _) in PACKAGES.items():
        # Cargo replaces path edges in a dependent's archive with registry
        # bindings. Check that generated lock against the confirmed predecessors.
        flags = ["-p", name, "--registry", "crates-io", "--target-dir", target]
        if name in (VENDOR, "critx-state", "critx-context", "critx-review"):
            flags.append("--locked")  # No local edges to rewrite in these four archives.
        subprocess.run(["cargo", "package", "--no-verify", *flags], cwd=stage, check=True)
        if (stage / "Cargo.lock").read_bytes() != lock_bytes:
            raise ValueError("packaging changed the staged lock")
        archive = target / "package" / f"{name}-{version}.crate"
        with tempfile.TemporaryDirectory() as tmp:
            source, local_sha256 = unpack(archive, Path(tmp), name, stage)
            packaged = snapshot(source)
        if packaged.get((name, version)) != (None, None):
            raise ValueError(f"missing local package {name} {version}")
        for key, binding in packaged.items():
            if binding != locked.get(key) or (key != (name, version) and binding[0] != REGISTRY):
                raise ValueError(f"unlocked dependency {key} in {archive.name}")

        checksum = lookup(name, version)
        if checksum is None:
            subprocess.run(["cargo", "publish", *flags], cwd=stage, check=True,
                           env={**os.environ, "CARGO_REGISTRY_TOKEN": token})
            checksum = wait_for(name, version)
        elif checksum == local_sha256:
            print(f"{name} {version} already indexed, skipping upload", flush=True)
        if checksum != local_sha256:
            raise ValueError(f"crates.io checksum mismatch for {name} {version}")
        print(f"Confirmed {name} {version} sha256={checksum}", flush=True)
        locked[name, version] = (REGISTRY, checksum)
