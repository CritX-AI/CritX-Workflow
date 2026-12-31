#!/usr/bin/env python3
# SPDX-License-Identifier: SUL-1.0
"""Stage Workflow from HEAD and check the nine Cargo distributions offline."""

import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
HOMEPAGE = "https://critx.ai/workflow/"
REPOSITORY = "https://github.com/CritX-AI/CritX-Workflow"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
VENDOR = "critx-vendor-duroxide-pg"
# Insertion order is also the registry upload order.
PACKAGES = {
    VENDOR: ("0.1.35-critx.1", "vendor/duroxide-pg-0.1.35"),
    "critx-state": (VERSION, "crates/critx-state"),
    "critx-context": (VERSION, "crates/critx-context"),
    "critx-review": ("0.1.0", "crates/critx-review"),
    "critx-runners": (VERSION, "crates/critx-runners"),
    "critx-duroxide": (VERSION, "crates/critx-duroxide"),
    "critx-dash": (VERSION, "crates/critx-dash"),
    "critx-regen": (VERSION, "crates/critx-regen"),
    "critx-workflow": (VERSION, "crates/critx-workflow"),
}
BIN_FLAGS = {
    "critx-runners": ["--bins"],
    "critx-regen": ["--bins", "--features", "render"],
    "critx-workflow": ["--bins", "--features", "mcp,durable-release,durable-sqlite"],
}
MAX_ARCHIVE = 4 * 1024 * 1024
MAX_TAR = 10 * 1024 * 1024  # The distribution budget is tighter than the 16 MiB reader limit.
FORBIDDEN = {"..", ".critx", "proofs", "fuzz", "rc-next"}
PRIVATE_COMPONENT_DIGESTS = {
    "ac1ec04bf1fc334a0e38c8162616ee328b0c06f60656654b41b68d62833dd470",
    "162b445c8eb469bdf4e5e27cc6f98f1e06a9a795c7dc8d26c747afb60b096818",
}
# Match the two private prefixes without storing the account or mount in public source.
PRIVATE_PREFIXES = {
    b"/home/": (10, "7eaece587815ee2819ffcc3610036bf08fd5e41df37396351695cc8090701429"),
    b"/mnt/": (14, "8c3c699ec8e665f469c048935c0b67a6bea7542250b4992824f7c4685a4a78e6"),
}


def assets(crate):
    listing = crate / "package-assets.txt"
    if listing.is_file():
        for line in listing.read_text(encoding="utf-8").splitlines():
            path = PurePosixPath(line)
            if path.is_absolute() or ".." in path.parts or path.as_posix() != line:
                raise ValueError(f"invalid asset path in {listing.name}")
            yield path


def stage_tree(src, dst):
    """Export a new, disjoint staging tree without changing the case-bound checkout."""
    src, dst = src.resolve(), dst.resolve()
    if dst.is_relative_to(src) or src.is_relative_to(dst):
        raise ValueError("the package stage must be outside the checkout")
    dst.mkdir(parents=True, exist_ok=True)
    if any(dst.iterdir()):
        raise ValueError("the package stage must be empty")
    export = subprocess.check_output(["git", "archive", "--format=tar", "HEAD"], cwd=src)
    with tarfile.open(fileobj=io.BytesIO(export), mode="r:") as tree:
        tree.extractall(dst, filter="data")

    # Let Cargo treat the path provider as a member only here, so --locked uses
    # the workspace lock instead of resolving a second, independent vendor lock.
    manifest = dst / "Cargo.toml"
    original = manifest.read_text(encoding="utf-8")
    vendor = PACKAGES[VENDOR][1]
    workspace = tomllib.loads(original)["workspace"]
    if set(workspace["members"]) != {path for _, path in PACKAGES.values()} - {vendor}:
        raise ValueError("publish order does not cover the Workflow workspace")
    workspace["exclude"].remove(vendor)
    staged = original.replace(f'"{vendor}", ', "", 1)
    if tomllib.loads(staged)["workspace"] != workspace:
        raise ValueError("could not select the provider for packaging")
    manifest.write_text(staged, encoding="utf-8")

    for name, (_, directory) in PACKAGES.items():
        crate = dst / directory
        if name != VENDOR:
            for filename in ("LICENSE", "NOTICE.md"):
                if not (crate / filename).exists():
                    shutil.copyfile(dst / filename, crate / filename)
        for relative in assets(crate):
            target = crate / "packaged-assets" / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(dst / relative, target)


def scan(data):
    # Include file contents, binary assets, tar headers and names. Never log the match.
    lower = data.lower()
    for match in re.finditer(b"critx", lower):
        candidate = lower[match.start():match.start() + 10]
        if hashlib.sha256(candidate).hexdigest() in PRIVATE_COMPONENT_DIGESTS:
            raise ValueError("private component reference in distribution")
    for match in re.finditer(rb"/home/|/mnt/", lower):
        length, digest = PRIVATE_PREFIXES[match[0]]
        if hashlib.sha256(lower[match.start():match.start() + length]).hexdigest() == digest:
            raise ValueError("private host path in distribution")


def unpack(archive, destination, name, stage):
    """Inspect the same bytes in offline rehearsals and immediately before upload."""
    version, directory = PACKAGES[name]
    prefix = f"{name}-{version}"
    with archive.open("rb") as stream:
        compressed = stream.read(MAX_ARCHIVE)
    if len(compressed) >= MAX_ARCHIVE:
        raise ValueError(f"{name} reaches the compressed size limit")
    with gzip.GzipFile(fileobj=io.BytesIO(compressed)) as stream:
        data = stream.read(MAX_TAR)
    if len(data) >= MAX_TAR:
        raise ValueError(f"{name} reaches the expanded size limit")
    scan(data)
    paths = set()
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as package:
        for member in package:
            path = PurePosixPath(member.name)
            if (member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or member.issparse()
                    or len(path.parts) < 2 or path.parts[0] != prefix
                    or path.as_posix() != member.name or "\\" in member.name
                    or FORBIDDEN.intersection(part.lower() for part in path.parts) or path in paths):
                raise ValueError(f"unexpected archive entry in {name}")
            paths.add(path)
        required = {"Cargo.toml", "Cargo.lock", "README.md", "LICENSE", "src/lib.rs"}
        crate = stage / directory
        for file in ("NOTICE.md", "package-assets.txt", "CRITX-PROVENANCE.json"):
            if (crate / file).exists():
                required.add(file)
        if missing := {file for file in required if PurePosixPath(prefix, file) not in paths}:
            raise ValueError(f"{name} lacks {sorted(missing)}")
        package.extractall(destination, filter="data")

    source = destination / prefix
    metadata = tomllib.loads((source / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    expected = {
        "name": name, "version": version, "homepage": HOMEPAGE, "publish": ["crates-io"],
        "license": "MIT" if name == VENDOR else "SUL-1.0",
        "repository": "https://github.com/microsoft/duroxide-pg" if name == VENDOR else REPOSITORY,
    }
    for key, value in expected.items():
        if metadata.get(key) != value:
            raise ValueError(f"incorrect {key} for {name}")
    if not metadata["description"].strip():
        raise ValueError(f"empty description for {name}")
    for file in required - {"Cargo.toml", "Cargo.lock"}:
        if (source / file).read_bytes() != (crate / file).read_bytes():
            raise ValueError(f"changed {file} in {name}")
    for relative in assets(crate):
        if (source / "packaged-assets" / relative).read_bytes() != (stage / relative).read_bytes():
            raise ValueError(f"changed asset in {name}")
    print(f"{prefix}.crate verified ({len(paths)} files, {len(compressed)} bytes, "
          f"{len(data)} expanded)", flush=True)
    return source, hashlib.sha256(compressed).hexdigest()


def sibling_paths(siblings):
    config = tomllib.loads((ROOT / "ci/cargo-siblings.toml").read_text(encoding="utf-8"))
    return {name: siblings / Path(item["path"]).relative_to("..")
            for name, item in config["patch"]["crates-io"].items()}


def overlay(config, paths):
    lines = ["[patch.crates-io]"]
    for name, directory in paths.items():
        if not (directory / "Cargo.toml").is_file():
            raise ValueError(f"missing Cargo.toml for {name}, check --siblings-dir")
        lines.append(f"{name} = {{ path = {json.dumps(directory.as_posix(), ensure_ascii=False)} }}")
    config.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return config


def cargo(cwd, target, config, command, *args):
    prefix = []
    if guard := os.environ.get("GUARD"):
        prefix = [sys.executable, Path(guard).resolve(), "--memory-mib", "8192", "--seconds", "1800", "--"]
    subprocess.run([*prefix, "cargo", command, "--locked", "--offline", "--config", config,
                    "--target-dir", target, "--quiet", *args], cwd=cwd, check=True)


def check_packages(work, siblings):
    target = Path(os.environ.get("CARGO_TARGET_DIR", work / "target")).resolve()
    stage = work / "stage"
    stage_tree(ROOT, stage)
    external = sibling_paths(siblings)
    # Cargo resolves normalized path dependencies even with --no-verify.
    local = {name: stage / directory for name, (_, directory) in PACKAGES.items()}
    config = overlay(work / "stage.toml", external | local)
    extracted = work / "extracted"
    extracted.mkdir()
    shutil.copyfile(stage / "rust-toolchain.toml", extracted / "rust-toolchain.toml")
    sources = {}
    for name, (version, _) in PACKAGES.items():
        cargo(stage, target, config, "package", "--no-verify", "-p", name)
        archive = target / "package" / f"{name}-{version}.crate"
        sources[name], _ = unpack(archive, extracted, name, stage)

    # No Workflow source or asset from the packaging stage can satisfy a check.
    shutil.rmtree(stage)
    config = overlay(work / "archives.toml", external | sources)
    for name, source in sources.items():
        flags = BIN_FLAGS.get(name, [])
        print("Checking", name, *flags, flush=True)
        cargo(source, target, config, "check", *flags)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--siblings-dir", type=Path, default=ROOT.parent,
                        help="parent of critx-foundation, ReGen and critx-cert")
    parser.add_argument("--stage-only", type=Path, metavar="DIR", help="export HEAD for publication")
    args = parser.parse_args()
    if args.stage_only:
        stage_tree(ROOT, args.stage_only)
        return
    with tempfile.TemporaryDirectory(prefix="workflow-packages-") as directory:
        check_packages(Path(directory).resolve(), args.siblings_dir.resolve())


if __name__ == "__main__":
    main()
