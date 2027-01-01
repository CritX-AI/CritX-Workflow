#!/usr/bin/env python3
"""Run native x64 and ARM64 release suites from an ordinary CachyOS account (Python 3.11+)."""
import argparse
import base64
import contextlib
from fnmatch import fnmatchcase
import hashlib
import inspect
import json
import ntpath
import os
from pathlib import Path, PureWindowsPath
import platform
import re
import runpy
import shlex
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import uuid
import zlib

HERE = Path(__file__).resolve().parent
CONFIG = HERE / "x64-cachyos-winboat.toml"
WORKFLOW = "critx-workflow"
RUNNER = "critx-runners"
LINUX, CONTAINER, WINDOWS, MAC = "linux-x64", "container-x64", "winboat-win11-x64", "macos-arm64"
ARM_LINUX, ARM_WINDOWS, ARM_CONTAINER = "linux-arm64", "windows-arm64", "container-arm64"
GUESTS = (ARM_LINUX, ARM_WINDOWS, ARM_CONTAINER)
REPOS = {"ReGen", "critx-foundation", "critx-guidelines", WORKFLOW, "critx-integrations", "critx-cert"}
RUST_REPOS = ("critx-foundation", "ReGen", "critx-cert", WORKFLOW)
CATALOG = "crates/critx-runners/catalog/"
CATALOG_INPUTS = tuple(CATALOG + group for group in ("tools/", "suites/", "presets/", "cases/", "nextest.toml"))
WORKSPACE_CONFIG = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "ci/cargo-siblings.toml",
                    "critx-guidelines.lock", ".config/nextest.toml", "deny.toml", ".cargo/config.toml", ".cargo/config"}
# Embedded and test inputs outside their consumers' Cargo directories. These
# add consumers even when the file already belongs to another member.
EXTRA_PACKAGE_INPUTS = {
    WORKFLOW: {
        "glossary.json": {"critx-regen"},
        "docs/": {"critx-regen"},
        "examples/": {"critx-regen"},
        "crates/critx-workflow/tests/fixtures/release-description/suite.json": {"critx-dash"},
        "crates/critx-review/tests/fixtures/review-r1.json": {"critx-state"},
        "skills/": {WORKFLOW},
        "fuzz/corpus/": {RUNNER},
    },
    "ReGen": {
        "docs/": {"regen-render", "regen-cli"},
        "libraries/": {"regen-render", "regen-cli"},
        "crates/regen-cli/starters/": {"regen-render", "regen-cli"},
        "crates/regen-state/contracts/architecture.json": {"regen-render"},
        "examples/": {"regen-core", "regen-formats", "regen-render", "regen-state", "regen-cli"},
        "skills/": {"regen-cli"},
        "providers/site-images/": {"regen-cli"},
        "scripts/fixtures/": {"regen-core"},
        "fuzz/corpus/": {"regen-formats"},
    },
    # CERT's parity and lint-site tests embed these otherwise gate-only files.
    "critx-cert": {"assurance-case.json": {"critx-cert"}, "ci/lint-sites.toml": {"critx-cert"}},
}
COMMON_GATE_INPUTS = ("assurance-case.json", "ci/", ".github/", ".githooks/", ".gitattributes", ".gitignore",
                      "CHANGELOG.md", "CONTRIBUTING.md", "SECURITY.md")
GATE_ONLY_INPUTS = {
    WORKFLOW: (*COMMON_GATE_INPUTS, "tools/test-environments/", "fuzz/"),
    "ReGen": (*COMMON_GATE_INPUTS, "extensions/regen-inspector/", "proofs/lean/", "scripts/", "fuzz/"),
    "critx-foundation": (*COMMON_GATE_INPUTS, "fuzz/"),
    "critx-cert": COMMON_GATE_INPUTS,
}
GATES = ("rustfmt", "clippy", "cargo-deny", "linux-nextest", "miri", "kani-wire",
         "kani-protocol", "kani-regen-route", "lean-build", "lean-rust-agreement",
         "trace", "gsn-completeness", "add-bundle",
         "fuzz", "native-portable", "native-extended", "vscodium", "chromium", "firefox")
PRIVATE = {".git", ".omp", ".codex", ".ssh", ".aws", ".env", ".gnupg"}
MAX_FILE = 256 << 20
MAX_BYTES = 4 << 30
MAX_ENTRIES = 100_000
COMPAT_UNITS = ("plugins/agy", "plugins/claude-code", "plugins/codex", "plugins/herdr", "plugins/vibe",
                "plugins/omp", "plugins/pi")
INSPECTOR_COMMANDS = ("inspector-package", "inspector-test", "vsix-unpack", "vsix-pairing", "vscodium-install",
                      "vscodium", "chromium-archive", "firefox-source", "firefox-rebuild", "firefox-checksums",
                      "firefox-compare")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_json(path, data):
    path.write_text(json.dumps(data, sort_keys=True, indent=2, allow_nan=False) + "\n", encoding="utf-8")


def load_json(path, maximum=4 << 20):
    def unique(pairs):
        data = dict(pairs)
        require(len(data) == len(pairs), f"duplicate field in {path.name}")
        return data
    require(path.stat().st_size <= maximum, f"oversized {path.name}")
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def read_toml(path):
    require(path.stat().st_size <= 4 << 20, f"oversized {path.name}")
    with path.open("rb") as stream:
        return tomllib.load(stream)


def read_config():
    config = tomllib.loads(CONFIG.read_text(encoding="utf-8"))
    require(sorted(config["repositories"]) == sorted(REPOS), "expected six case-exact release repositories")
    require(tuple(config["gates"]) == GATES, "incomplete release matrix")
    require(config["fuzz_release_seconds"] == 3600, "release fuzz budget differs")
    require(config["miri_allowlist"] == ["critx-wire", "critx-protocol"], "unexpected Miri selection")
    win = config["targets"][WINDOWS]
    require((win["host"], win["port"]) == ("127.0.0.1", 2222), "WinBoat requires loopback port 2222")
    return config


def catalog(workflow, tier, target):
    selected = {}
    for path in sorted((workflow / CATALOG / "suites").glob("*.toml")):
        row = read_toml(path)
        if row["profile"] == tier and target in row["targets"]:
            require(row["id"] == path.stem, "suite ID differs from catalog path")
            require(isinstance(row["stages"], list) and row["stages"]
                    and all(re.fullmatch(r"[a-z0-9_-]+", role) for role in row["stages"]), "invalid suite stages")
            selected[row["id"]] = row
    return selected


def catalog_digest(workflow):
    root = workflow / CATALOG
    entries = []
    for group in ("cases", "presets", "suites", "tools"):
        for path in sorted((root / group).iterdir()):
            require(path.is_file() and path.stat().st_size <= MAX_FILE, "invalid catalog entry")
            entries.append(dict(key=path.relative_to(root).as_posix(), byte_len=path.stat().st_size, sha256=digest(path)))
    body = json.dumps(dict(entries=entries, format="critx.inventory/1"), sort_keys=True,
                      ensure_ascii=False, separators=(",", ":")).encode()
    return hashlib.sha256(body).hexdigest()


def make_plan(cfg, mode, mac=False, workflow=HERE.parents[1], *, parallels=False, container_arm64=False,
              fuzz_seconds=None):
    require(not parallels or mac, "--arm64-parallels requires an enrolled Mac host")
    require(not container_arm64 or parallels, "--container-arm64 requires --arm64-parallels")
    overridden = fuzz_seconds is not None
    if overridden:
        require(mode in ("rehearsal", "release") and type(fuzz_seconds) is int and fuzz_seconds >= 1,
                "--fuzz-seconds requires a positive integer and rehearsal or release mode")
    else:
        fuzz_seconds = 0 if mode == "preflight" else cfg[f"fuzz_{mode}_seconds"]
    stages = {}
    targets = [LINUX, CONTAINER, WINDOWS] + ([MAC] if mac else [])
    if parallels:
        targets += [ARM_LINUX, ARM_WINDOWS] + ([ARM_CONTAINER] if container_arm64 else [])
    pin = catalog_digest(workflow)
    for name in targets:
        target = cfg["targets"][name]["triple"]
        selected = {}
        for tier in ("portable", "extended"):
            available = catalog(workflow, tier, target)
            require(sorted(cfg["suites"][tier]) == sorted(available), f"{target} {tier} catalog drift")
            names = cfg["suites"]["rehearsal"] if mode == "rehearsal" and tier == "portable" else cfg["suites"][tier]
            require(names and len(set(names)) == len(names), "empty or duplicate suite selection")
            if mode != "preflight":
                selected.update({s: available[s]["stages"] for s in names})
        gates = list(GATES) if name == LINUX else ["native-portable", "native-extended"]
        stages[name] = dict(triple=target, catalog_sha256=pin, suites=selected, gates=[] if mode == "preflight" else gates)
    return dict(controller=cfg.get("controller", ""), mode=mode, stages=stages,
                repositories=cfg["repositories"], targets=cfg["targets"],
                fuzz_seconds=fuzz_seconds, fuzz_seconds_overridden=overridden,
                force_runner_bootstrap=False, release_authorized=False)


def select_plan(plan, args):
    def selection(raw, available, flag):
        if raw is None:
            return list(available)
        names = [s.strip() for s in raw.split(",")]
        require(all(names) and len(set(names)) == len(names) and set(names) <= set(available),
                f"--{flag} requires distinct names from the {plan['mode']} plan")
        return [s for s in available if s in names]

    stages = selection(args.stages, plan["stages"], "stages")
    plan["stages"] = {name: plan["stages"][name] for name in stages}
    suites = selection(args.suites, plan["stages"][stages[0]]["suites"], "suites")
    for stage in plan["stages"].values():
        stage["suites"] = {s: stage["suites"][s] for s in suites}
        stage["pending_suites"] = list(suites)
        if args.suites is not None:
            stage["gates"] = []
    plan.update(selected_stages=stages, selected_suites=suites, keep_build_cache=args.keep_build_cache,
                incremental=bool(args.resume_from is not None or args.keep_build_cache or args.stages or args.suites),
                reused_from=None, repo_graph_impact={}, force_runner_bootstrap=False, reused_gates=[],
                reused_suites={name: [] for name in stages}, executed_suites={name: list(suites) for name in stages})


def capture(argv, cwd=None, timeout=60, limit=1 << 20):
    with tempfile.TemporaryFile() as output:
        subprocess.run(argv, cwd=cwd, stdin=subprocess.DEVNULL, stdout=output, check=True, timeout=timeout)
        require(output.tell() <= limit, f"oversized output from {argv[0]}")
        output.seek(0)
        return output.read()


def commits(root):
    names = {p.name for p in root.iterdir()}
    pins = {}
    for name in sorted(REPOS):
        path = root / name
        require(name in names and path.is_dir() and not path.is_symlink(), f"missing exact sibling {name}")
        require(capture(["git", "rev-parse", "--show-prefix"], path) == b"\n", f"{name} is not a Git root")
        pin = capture(["git", "rev-parse", "--verify", "HEAD^{commit}"], path).decode().strip()
        require(re.fullmatch(r"[a-f0-9]{40}|[a-f0-9]{64}", pin), f"invalid commit for {name}")
        pins[name] = pin
    return pins


def reserved(item):
    if hasattr(ntpath, "isreserved"):
        return ntpath.isreserved(item)
    return PureWindowsPath(item).is_reserved()


def safe_key(key):
    parts = key.split("/")
    require(0 < len(key.encode()) <= 1024 and not re.search(r'[\x00-\x1f\\:*?"<>|]', key),
            "unsafe archive path")
    for item in parts:
        require(item and item not in (".", "..") and not item.endswith((" ", "."))
                and item.casefold() not in PRIVATE and not reserved(item),
                f"private or unsafe archive entry {key!r}")
    return key


def tracked(root):
    for name in sorted(REPOS):
        base = root / name
        raw = capture(["git", "ls-files", "-z", "--cached"], base, limit=16 << 20)
        require(raw.endswith(b"\0"), f"empty or incomplete tracked input for {name}")
        for key in raw[:-1].decode("utf-8").split("\0"):
            parts = [part.casefold() for part in key.split("/")]
            if PRIVATE.intersection(parts) or any(part.startswith(".env.") for part in parts):
                continue
            if any(parent == ".critx" and leaf in {"work", "runs", "journals"}
                   for parent, leaf in zip(parts, parts[1:])):
                continue
            safe_key(key)
            path = base / key
            require(path.resolve() == path and path.is_file(), f"missing or linked input {name}/{key}")
            yield f"{name}/{key}", path


def locked_crates(path):
    require(path.stat().st_size <= 4 << 20, "Cargo.lock exceeds 4 MiB")
    try:
        with path.open("rb") as stream:
            rows = tomllib.load(stream).get("package", [])
    except RecursionError as error:
        raise ValueError("excessive Cargo.lock nesting") from error
    require(isinstance(rows, list) and len(rows) <= MAX_ENTRIES, "invalid Cargo.lock package list")
    for row in rows:
        require(isinstance(row, dict) and isinstance(row.get("source", ""), str), "invalid Cargo.lock package")
        if not row.get("source", "").startswith("registry+"):
            continue
        name, version, checksum = (row.get(field) for field in ("name", "version", "checksum"))
        require(all(isinstance(value, str) for value in (name, version, checksum))
                and re.fullmatch(r"[a-zA-Z0-9_-]+", name) and re.fullmatch(r"[0-9][a-zA-Z0-9.+-]*", version)
                and len(f"{name}-{version}.crate") <= 255 and re.fullmatch(r"[0-9a-f]{64}", checksum),
                "invalid registry name, version or SHA-256 in Cargo.lock")
        yield (name, version), checksum


def sparse_key(name):
    name = name.lower()
    if len(name) < 3:
        return f"{len(name)}/{name}"
    if len(name) == 3:
        return f"3/{name[0]}/{name}"
    return f"{name[:2]}/{name[2:4]}/{name}"


def cargo_cache(packages):
    """Include only locked crate archives and their sparse index files, never the host's Cargo config."""
    homes = [Path(os.environ["CARGO_HOME"]).expanduser()] if os.environ.get("CARGO_HOME") else []
    homes += [Path.home() / ".cargo", Path.home() / ".local/share/critx-test-env/cargo"]
    roots = [home / "registry" for home in dict.fromkeys(homes)]
    # Cargo looks up every archive and index entry under the same registry hash.
    registry = "index.crates.io-1949cf8c6b5b557f"
    registries = {folder.name for root in roots for kind in ("cache", "index")
                  for folder in (root / kind).glob("index.crates.io-*") if folder.is_dir()}
    if registry not in registries:
        require(len(registries) == 1, "expected a single offline Cargo registry for crates.io")
        registry = registries.pop()
    caches = [root / "cache" / registry for root in roots]
    indexes = set()
    for (name, version), checksum in sorted(packages.items()):
        filename = f"{name}-{version}.crate"
        crate = next((base / filename for base in caches if (base / filename).is_file()), None)
        require(crate, f"missing offline Cargo archive {filename}")
        require(crate.stat().st_size <= MAX_FILE, f"oversized Cargo archive {filename}")
        require(digest(crate) == checksum, f"Cargo.lock checksum mismatch for {filename}")
        yield f"cargo-home/registry/cache/{registry}/{filename}", crate
        indexes.add(f"index/{registry}/config.json")
        indexes.add(f"index/{registry}/.cache/{sparse_key(name)}")
    for key in sorted(indexes):
        # A second Cargo home may have a newer, more complete index for the same crate.
        files = [root / key for root in roots if (root / key).is_file()]
        require(files, f"missing offline Cargo index file {key}")
        entry = files[0] if key.endswith("/config.json") else max(files, key=lambda p: p.stat().st_size)
        yield f"cargo-home/registry/{key}", entry


def campaign_inputs(root, plan_file, bundle_cargo_cache, expected=None):
    yield "campaign.json", plan_file
    packages = {}
    for key, path in tracked(root):
        if expected is not None:
            require(expected.pop(key, None) == digest(path), "tracked inputs changed after impact analysis")
        yield key, path
        if bundle_cargo_cache and (key == "Cargo.lock" or key.endswith("/Cargo.lock")):
            for package, checksum in locked_crates(path):
                require(packages.setdefault(package, checksum) == checksum,
                        f"conflicting Cargo.lock checksums for {package[0]} {package[1]}")
                require(len(packages) <= MAX_ENTRIES, "excessive locked registry packages")
    require(not expected, "tracked inputs disappeared after impact analysis")
    if packages:
        yield from cargo_cache(packages)


def pack(destination, members):
    seen, size = set(), 0
    with tarfile.open(destination, "x:gz", compresslevel=3) as archive:
        for key, path in members:
            folded = safe_key(key).casefold()
            require(folded not in seen and len(seen) < MAX_ENTRIES, "duplicate or excessive archive members")
            seen.add(folded)
            meta = path.lstat()
            size += meta.st_size
            require(stat.S_ISREG(meta.st_mode) and meta.st_size <= MAX_FILE and size <= MAX_BYTES,
                    f"irregular or oversized member {key}")
            member = tarfile.TarInfo(key)
            member.size = meta.st_size
            member.mode = 0o755 if meta.st_mode & 0o111 else 0o644
            with path.open("rb") as src:
                archive.addfile(member, src)
    require(seen and destination.stat().st_size <= MAX_BYTES, "empty or excessive archive")
    return digest(destination)


def archive_files(source, expected=None):
    require(source.stat().st_size <= MAX_BYTES, "oversized archive")
    seen, total = set(), 0
    sha = hashlib.sha256()

    class HashingReader:
        def read(self, size):
            block = stream.read(size)
            sha.update(block)
            return block

    with source.open("rb") as stream:
        reader = stream if expected is None else HashingReader()
        with tarfile.open(fileobj=reader, mode="r|gz") as archive:
            for item in archive:
                key = safe_key(item.name)
                total += item.size
                require(item.isfile() and not item.issparse() and 0 <= item.size <= MAX_FILE and total <= MAX_BYTES,
                        f"invalid archive member {key}")
                require(len(seen) < MAX_ENTRIES and key.casefold() not in seen, "duplicate or excessive archive members")
                seen.add(key.casefold())
                with archive.extractfile(item) as src:
                    yield item, src
        if expected is not None:
            while reader.read(1 << 20):  # Include any compressed bytes after the tar end marker.
                pass
            require(sha.hexdigest() == expected, "previous input digest differs")
    require(seen, "empty archive")


def unpack(source, expected, destination):
    require(source.stat().st_size <= MAX_BYTES and digest(source) == expected, "archive SHA-256 mismatch")
    destination.mkdir(mode=0o700)
    for item, src in archive_files(source):
        path = destination / item.name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as dst:
            shutil.copyfileobj(src, dst, 1 << 20)
        require(path.stat().st_size == item.size, "short archive member")
        path.chmod(0o700 if item.mode & 0o111 else 0o600)


def previous_digests(run):
    source = run / "inputs.tgz"
    summary = run / "summary.json"
    sha = load_json(summary).get("inputs_sha256") if summary.is_file() else None
    pins = {}
    for item, stream in archive_files(source, sha):
        if item.name.startswith("cargo-home/"):
            continue
        require(item.name == "campaign.json" or item.name.partition("/")[0] in REPOS, "unknown previous input")
        pins[item.name] = hashlib.file_digest(stream, "sha256").hexdigest()
    require(pins.pop("campaign.json", None) == digest(run / "campaign.json"), "previous campaign binding differs")
    return pins


def dependencies(manifest, inherited):
    for table in (manifest, *manifest.get("target", {}).values()):
        for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, spec in table.get(kind, {}).items():
                if isinstance(spec, dict) and spec.get("workspace"):
                    spec = inherited[name]
                yield spec.get("package", name) if isinstance(spec, dict) else name


def cargo_graph(root, files):
    """Resolve member dependencies by package name, including renamed sibling patches."""
    owners = {repo: {} for repo in RUST_REPOS}
    reverse = {}
    for repo in RUST_REPOS:
        workspace = read_toml(root / repo / "Cargo.toml").get("workspace", {})
        members, excluded = workspace.get("members", []), workspace.get("exclude", [])
        manifests = [key.removeprefix(repo + "/") for key in files
                     if key.startswith(repo + "/") and key.endswith("/Cargo.toml")]
        require("Cargo.toml" in manifests and all(any(fnmatchcase(p, m + "/Cargo.toml") for p in manifests)
                for m in members), f"incomplete tracked Cargo workspace in {repo}")
        for rel in manifests:
            prefix = rel.removesuffix("Cargo.toml")
            directory = prefix.rstrip("/")
            # Only explicit workspace extensions (e.g. regen-db) participate.
            # Vendored patch providers can also feed a sibling workspace.
            if prefix and not prefix.startswith("vendor/") and (
                    not any(fnmatchcase(directory, m) for m in members)
                    or any(fnmatchcase(directory, m) for m in excluded)):
                continue
            row = read_toml(root / repo / rel)
            if "package" not in row:
                continue
            package = row["package"]["name"]
            require(isinstance(package, str) and re.fullmatch(r"[a-zA-Z0-9_-]+", package),
                    f"invalid Cargo package in {repo}/{rel}")
            owners[repo][prefix] = package
            for name in dependencies(row, workspace.get("dependencies", {})):
                reverse.setdefault(name, set()).add(package)
        require(owners[repo], f"no Cargo packages found for {repo}")
    return owners, reverse


def graph_packages(repo, paths, workflow_bin):
    # Data files have no graph nodes. Their owners are handled by path below.
    indexed = [p for p in paths if p.endswith((".rs", ".py", ".js", ".mjs", ".ts", ".tsx", ".c", ".h",
                                               ".cc", ".cpp", ".cxx", ".hh", ".hpp", ".hxx", ".schema.json",
                                               "/Cargo.toml", "assurance-case.json")) and (repo / p).is_file()]
    if not indexed:
        return set()
    with tempfile.TemporaryDirectory() as overlay:
        command = [workflow_bin, "repo-graph", "--root", str(repo), "--overlay", overlay]
        capture([*command, "build"], timeout=180)
        require(not any("," in path for path in indexed), "ambiguous graph paths")
        raw = capture([*command, "impact", "--changed", ",".join(indexed), "--json"], timeout=180, limit=8 << 20)
        report = json.loads(raw)
        packages = report["result"]["affected_packages"]
        require(report.get("ok", True) is True and isinstance(packages, list)
                and all(isinstance(p, str) and p for p in packages), "invalid repository impact")
        return {p.removeprefix("pkg:") for p in packages}


def affected_suites(root, impact):
    changed = impact["changed_by_repo"]
    packages = set(impact["affected_packages"])
    catalog_root = root / WORKFLOW / CATALOG
    edits = set(changed[WORKFLOW])
    all_suites = runner_inputs_changed(impact)
    catalog_changed = any(p.startswith(CATALOG_INPUTS) for p in edits)
    affected = []
    for path in sorted((catalog_root / "suites").glob("*.toml")):
        row = read_toml(path)
        if row["profile"] not in ("portable", "extended"):
            continue
        repo = "ReGen" if row["workspace"] == "regen" else row["workspace"]
        files = set(changed[repo])
        definitions = {f"{CATALOG}suites/{path.name}"}
        for role in row["stages"]:
            require(re.fullmatch(r"[a-z0-9_-]+", role), "invalid suite stage")
            tool = read_toml(catalog_root / "tools" / f"{role}.toml")
            definitions.add(f"{CATALOG}tools/{role}.toml")
            definitions.add(f"{CATALOG}tools/{tool['policy']}.policy.json")
            if "mapping" in tool:
                definitions.add(CATALOG + "tools/" + tool["mapping"])
            if "identity" in tool:
                definitions.add(CATALOG + tool["identity"])
            for arg in tool["argv"]:
                definitions.update(CATALOG + "tools/" + name for name in re.findall(r"\{tool:([^}]+)\}", arg))
        # Workflow's Node checks read two JS files, never the controller.
        if repo == WORKFLOW:
            files = {p for p in files if p != "assurance-case.json" and not p.startswith("tools/test-environments/")}
        smoke = (("cli-smoke" in row["stages"] and any(p.startswith("scripts/") for p in files))
                 or ("diagram-smoke" in row["stages"] and any(p.startswith(("examples/", "docs/")) for p in files)))
        if (all_suites or definitions & edits or packages.intersection(row["packages"]) or smoke
                or (catalog_changed and not {RUNNER, WORKFLOW}.isdisjoint(row["packages"]))
                or "critx-guidelines.lock" in files or (not row["packages"] and files)):
            affected.append(row["id"])
    return affected


def package_owners(repo, mapping, path):
    def matches(key):
        return path.startswith(key) if key.endswith("/") else path == key

    packages = {package for prefix, package in mapping.items() if prefix and path.startswith(prefix)}
    for key, consumers in EXTRA_PACKAGE_INPUTS.get(repo, {}).items():
        if matches(key):
            packages.update(consumers)
    if not packages and not any(matches(key) for key in GATE_ONLY_INPUTS[repo]):
        # CERT has a single root package. An unknown input in a multi-crate workspace
        # takes the same workspace-wide fallback as a failed graph query.
        require(mapping.keys() == {""}, f"unmapped workspace input {repo}/{path}")
        packages.add(mapping[""])
    return packages


def compute_impact(prev_run, root, workflow_bin=WORKFLOW, *, current=None):
    before = previous_digests(prev_run)
    after = {} if current is None else current
    total = 0
    for key, path in tracked(root):
        size = path.stat().st_size
        total += size
        require(size <= MAX_FILE and total <= MAX_BYTES and len(after) < MAX_ENTRIES, "excessive campaign inputs")
        after[key] = digest(path)
    changed = {repo: [] for repo in sorted(REPOS)}
    for key in sorted(before.keys() | after.keys()):
        if before.get(key) != after.get(key):
            repo, _, rel = key.partition("/")
            changed[repo].append(rel)

    owners, reverse = cargo_graph(root, after)
    non_test_affected, runner_test_affected, fallback = set(), set(), []
    for repo, mapping in owners.items():
        files = changed[repo]
        if WORKSPACE_CONFIG.intersection(files):
            non_test_affected.update(mapping.values())
            continue
        # Keep integration tests separate through graph lookup and reverse dependencies.
        # They exercise the runner and its consumers without changing the runner binary.
        paths, tests = [], []
        for path in files:
            # Suites and fuzz track catalog data directly. build.rs also compiles Rust helpers.
            if repo == WORKFLOW and path.startswith(CATALOG_INPUTS) and not path.endswith(".rs"):
                continue
            if repo == WORKFLOW and path.startswith("crates/critx-runners/tests/"):
                tests.append(path)
            else:
                paths.append(path)
        try:
            for inputs, packages in ((paths, non_test_affected), (tests, runner_test_affected)):
                if not inputs:
                    continue
                for path in inputs:
                    packages.update(package_owners(repo, mapping, path))
                packages.update(graph_packages(root / repo, inputs, workflow_bin).intersection(mapping.values()))
        except (OSError, KeyError, TypeError, ValueError, RecursionError, subprocess.SubprocessError):
            fallback.append(repo)
            non_test_affected.update(mapping.values())
    # Protocol and Workflow tests read the sibling guidelines outside the Cargo graph.
    if changed["critx-guidelines"]:
        non_test_affected.update({"critx-protocol", WORKFLOW})
    for packages in (non_test_affected, runner_test_affected):
        queue = list(packages)
        while queue:
            for package in reverse.get(queue.pop(), ()):
                if package not in packages:
                    packages.add(package)
                    queue.append(package)
    runner_binary_affected = RUNNER in non_test_affected or CATALOG + "nextest.toml" in changed[WORKFLOW]
    impact = dict(changed_by_repo=changed, affected_packages=sorted(non_test_affected | runner_test_affected),
                  runner_binary_affected=runner_binary_affected, fallback_repos=fallback,
                  repo_packages={repo: sorted(mapping.values()) for repo, mapping in owners.items()})
    impact["affected_suites"] = affected_suites(root, impact)
    return impact


@contextlib.contextmanager
def locked_state(path):
    import fcntl
    path.mkdir(parents=True, mode=0o700, exist_ok=True)
    require(not path.is_symlink() and path.is_dir() and path.stat().st_uid == os.getuid(), "invalid state owner")
    path.chmod(0o700)
    with (path / "controller.lock").open("a+b") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def guarded(guard, receipt, command, cwd, out, seconds=3600, memory=8192, *, allowed_codes=(0,)):
    args = [sys.executable, "-I", "-B", str(guard), "--seconds", str(seconds), "--memory-mib", str(memory),
            "--admission-receipt", str(receipt), "--", *command]
    result = subprocess.run(args, cwd=cwd, stdout=out, stderr=subprocess.STDOUT, timeout=seconds + 120)
    code = guard_exit(runpy.run_path(str(guard)), receipt, seconds, memory)
    require(code == result.returncode and code in allowed_codes,
            f"guarded command failed or did not settle ({receipt.name})")
    return code


def guard_exit(api, receipt, seconds, memory):
    admission = api["validate_admission"](load_json(receipt), seconds=seconds, memory_mib=memory)
    require(admission["state"] == "admitted", "guard did not admit command")
    completion = api["validate_completion"](load_json(api["completion_path"](receipt)), admission,
                                             "sha256:" + digest(receipt))
    require(completion["quiescent"], f"guarded command did not settle ({receipt.name})")
    return completion["wrapper_exit_code"]


def host_key_alias(alias):
    require(isinstance(alias, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,252}", alias),
            "invalid SSH host key alias")
    return alias


def ssh_options(args, name):
    """Keep local paths out of the plan, archive and sealed evidence."""
    endpoint = "windows" if name == WINDOWS else "mac"
    identity = getattr(args, endpoint + "_identity", None) or args.identity
    known_hosts = getattr(args, endpoint + "_known_hosts", None)
    return dict(identity=identity.expanduser() if identity else None,
                known_hosts=known_hosts.expanduser() if known_hosts else None)


def known_hosts_option(path):
    value = str(path)
    require(not re.search(r'[\x00-\x1f"\\]', value), "invalid known-hosts path")
    # OpenSSH parses UserKnownHostsFile as a list even inside a single argv element.
    return "UserKnownHostsFile=" + (f'"{value}"' if " " in value else value)


def python_loader(program):
    code = base64.b64encode(program.encode()).decode()
    return f"import base64;exec(base64.b64decode('{code}'))"


def msvc_args(triple):
    arm = triple.startswith("aarch64-")
    arch, component = ("arm64", "ARM64") if arm else ("x64", "x86.x64")
    linker = "CARGO_TARGET_" + ("AARCH64" if arm else "X86_64") + "_PC_WINDOWS_MSVC_LINKER"
    return arch, "Microsoft.VisualStudio.Component.VC.Tools." + component, linker


def msvc(arch, component, linker):
    env = os.environ
    base = env.get('ProgramFiles(x86)')
    if not base:
        return
    vs = Path(base) / 'Microsoft Visual Studio/Installer/vswhere.exe'
    if not vs.is_file():
        return
    import winreg
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r'SOFTWARE\Microsoft\Windows Kits\Installed Roots') as key:
            kits = winreg.QueryValueEx(key, 'KitsRoot10')[0]
    except FileNotFoundError:
        return
    if not kits:
        return
    root = Path(kits)
    query = [vs, '-products', '*', '-requires', component, '-format', 'json', '-utf8']
    installs = json.loads(subprocess.check_output(query, stdin=subprocess.DEVNULL, timeout=15))
    for install in installs:
        tools = Path(install['installationPath']) / 'VC/Tools/MSVC'
        for vc in sorted(tools.glob('*'), reverse=True):
            vc_bin = vc / 'bin' / ('Host' + arch) / arch
            lib = vc / 'lib' / arch
            files = vc_bin / 'cl.exe', vc_bin / 'link.exe', vc / 'include/vcruntime.h', lib / 'libcmt.lib'
            if not all(p.is_file() for p in files):
                continue
            for inc in sorted((root / 'Include').iterdir(), reverse=True):
                v = inc.name
                sdk = root / 'bin' / v / arch
                um = root / 'Lib' / v / 'um' / arch
                ucrt = root / 'Lib' / v / 'ucrt' / arch
                files = (inc / 'um/Windows.h', inc / 'ucrt/stdio.h', inc / 'shared/sdkddkver.h',
                         sdk / 'rc.exe', um / 'kernel32.lib', ucrt / 'ucrt.lib')
                if not all(p.is_file() for p in files):
                    continue
                headers = [vc / 'include', inc / 'ucrt', inc / 'shared', inc / 'um', inc / 'winrt']
                env.update(PATH=f'{vc_bin};{sdk};' + env['PATH'], INCLUDE=';'.join(map(str, headers)),
                           LIB=f'{lib};{ucrt};{um}', VCToolsInstallDir=str(vc) + '\\', WindowsSdkDir=kits,
                           WindowsSDKVersion=v + '\\', UCRTVersion=v)
                env[linker] = str(vc_bin / 'link.exe')
                env['LIBPATH'] = env['LIB']
                return


MSVC_SOURCE = inspect.getsource(msvc)


def windows_argv(triple, program, *, msvc_source=MSVC_SOURCE):
    # Keep both archive handles attached to Python. Only discovery output is captured.
    setup = r"""$ErrorActionPreference='Stop';$ProgressPreference='SilentlyContinue'
$a="$env:LOCALAPPDATA\CritX\test-env\activate.ps1";if(Test-Path -LiteralPath $a){. $a}
$env:RUSTUP_TOOLCHAIN='1.100.1'"""
    if msvc_source:
        program = ("import json, os, subprocess\nfrom pathlib import Path\n"
                   f"{msvc_source}\nmsvc{msvc_args(triple)!r}\n" + program)
    compressed = zlib.compress(program.encode("utf-8"), 9)

    # -EncodedCommand already base64-encodes UTF-16LE. A second Base64 layer
    # would exceed the Parallels limit. Carry 15 bits per code unit in
    # U+4000..U+BFFF, clear of quotes, whitespace and UTF-16 surrogates.
    require(len(compressed) <= 3500, "Windows command exceeds Parallels exec limit")
    value = int.from_bytes(compressed, "little")
    packed = "".join(chr(0x4000 + ((value >> i) & 0x7fff)) for i in range(0, len(compressed) * 8, 15))
    loader = (f"import zlib;data=sum((ord(c)-0x4000)<<(15*i) for i,c in enumerate('{packed}'));"
              f"exec(zlib.decompress(data.to_bytes({len(compressed)},'little')))")
    script = f'{setup}\n& python.exe -I -B -c "{loader}";exit $LASTEXITCODE'
    encoded = base64.b64encode(script.encode("utf-16le")).decode()
    argv = ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", encoded]
    require(len(" ".join(argv)) <= 3500, "Windows command exceeds Parallels exec limit")
    return argv


def ssh(target, program, identity=None, known_hosts=None, *, msvc_source=MSVC_SOURCE):
    user, host = target["user"], target["host"]
    require(re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]*", user) and
            re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", host), "invalid SSH endpoint")
    opts = ["BatchMode=yes", "StrictHostKeyChecking=yes", "ForwardAgent=no", "ForwardX11=no",
            "ClearAllForwardings=yes", "PermitLocalCommand=no", "ControlMaster=no", "ControlPath=none",
            "UpdateHostKeys=no", "ConnectTimeout=10", "ServerAliveInterval=30", "ServerAliveCountMax=3"]
    if "host_key_alias" in target:
        opts.append("HostKeyAlias=" + host_key_alias(target["host_key_alias"]))
    if known_hosts:
        opts.append(known_hosts_option(known_hosts))
    require(type(target["port"]) is int and 1 <= target["port"] <= 65535, "invalid SSH port")
    triple = target["triple"]
    if triple.endswith("msvc"):
        command = " ".join(windows_argv(triple, program, msvc_source=msvc_source))
    else:
        homebrew = ":/opt/homebrew/bin" if triple.endswith("apple-darwin") else ""
        script = f"""set -e
export PATH="$HOME/.local/bin:$HOME/.local/share/critx-test/bin:$HOME/.cargo/bin{homebrew}:$PATH"
if [ -f "$HOME/.local/share/critx-test-env/activate.sh" ]; then . "$HOME/.local/share/critx-test-env/activate.sh"; fi
export RUSTUP_TOOLCHAIN=1.100.1
exec python3 -I -B -c "{python_loader(program)}"
"""
        command = "/bin/sh -c " + shlex.quote(script)
    return ["ssh", "-T", "-F", "/dev/null", *(v for option in opts for v in ("-o", option)),
            *(["-o", "IdentitiesOnly=yes", "-i", str(identity)] if identity else []),
            "-p", str(target["port"]), "--", f"{user}@{host}", command]


def remote_code(name):
    system, arch = {WINDOWS: ("win32", "amd64"), MAC: ("darwin", "arm64"),
                    ARM_LINUX: ("linux", "aarch64"), ARM_CONTAINER: ("linux", "aarch64"),
                    ARM_WINDOWS: ("win32", "arm64")}[name]
    code = f"""
import os, platform, sys, shutil, subprocess
from pathlib import Path
if sys.platform != {system!r} or platform.machine().lower() != {arch!r}:
    raise SystemExit("wrong remote platform")
if sys.version_info < (3,11) or not shutil.which("cargo") or not shutil.which("rustc"):
    raise SystemExit("Require Python 3.11+ and offline Rust on PATH")
"""
    if system == "win32":
        # Only the Parallels guest can use a filtered Administrators token.
        return code + rf"""
import csv, ctypes
def whoami(option):
    data = subprocess.check_output(["whoami.exe", option, "/fo", "csv", "/nh"],
                                   stdin=subprocess.DEVNULL, timeout=15, text=True)
    return list(csv.reader(data.splitlines(), strict=True))
v = sys.getwindowsversion()
try:
    (user, sid), = whoami("/user")
    groups = whoami("/groups")
    if not groups or any(len(row) != 4 or not row[2] for row in groups):
        raise ValueError
except (csv.Error, ValueError):
    raise SystemExit("Invalid whoami output")
leaf = user.split("\\")[-1].lower()
if (v.product_type != 1 or v.build < 22000 or ctypes.windll.shell32.IsUserAnAdmin()
        or not leaf or leaf.startswith("defaultuser") or not sid or sid == "S-1-5-18"):
    raise SystemExit("Require a standard Windows 11 account")
for _, _, group, flags in groups:
    if group == "S-1-5-32-544" and ({name == WINDOWS} or "Enabled group" in flags
                                    or "Group used for deny only" not in map(str.strip, flags.split(","))):
        raise SystemExit("Require a standard Windows 11 account")
lab = Path(os.environ["LOCALAPPDATA"]) / "CritX/lab"
"""
    lab = "Library/Caches/CritX/lab" if system == "darwin" else ".local/share/critx-test/lab"
    return code + f"""
if not os.getuid():
    raise SystemExit("ordinary runner account required")
lab = Path.home() / {lab!r}
"""


def ready(command, seconds=300):
    deadline = time.monotonic() + seconds
    while (left := deadline - time.monotonic()) > 0:
        try:
            if capture(command, timeout=min(20, left), limit=128).strip() == b"admitted":
                return
        except subprocess.CalledProcessError as error:
            if error.returncode != 255:
                raise
        except subprocess.TimeoutExpired:
            pass
        time.sleep(min(3, max(0, deadline - time.monotonic())))
    raise ValueError("timed out waiting for authenticated SSH")


@contextlib.contextmanager
def winboat(target, identity, manage, known_hosts=None):
    container = target["container"]
    require(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", container), "invalid WinBoat container")
    started = False
    try:
        if manage:
            state = capture(["podman", "inspect", "--format", "{{.State.Status}}", container]).strip()
            require(state in (b"running", b"exited", b"stopped", b"created"), "unexpected WinBoat state")
            if state != b"running":
                capture(["podman", "start", container], timeout=120)
                started = True
            ready(ssh(target, remote_code(WINDOWS) + "print('admitted')", identity, known_hosts))
        yield
    finally:
        if started:
            capture(["podman", "stop", container], timeout=180)


# Run on the enrolled Mac. Guest identities and transport settings stay there.
PARALLELS = r"""
import json, os, re, subprocess, sys, tempfile
from pathlib import Path
if sys.platform != "darwin" or not os.getuid():
    raise SystemExit("ordinary macOS account required")
path = Path.home() / ".local/share/critx-test/guests.json"
if not path.is_file() or path.stat().st_size > 65536:
    raise SystemExit("expected bounded guest registrations")
def unique(pairs):
    result = dict(pairs)
    if len(result) != len(pairs): raise SystemExit("ambiguous guest registration")
    return result
data = json.loads(path.read_bytes(), object_pairs_hook=unique)
guests = data.get("guests", data) if isinstance(data, dict) else None
row = guests.get(guest) if isinstance(guests, dict) else None
if not isinstance(row, (str, dict)):
    raise SystemExit("missing or invalid guest registration")
vm = row if isinstance(row, str) else (row.get("vm") or row.get("name") or row.get("uuid"))
if not isinstance(vm, str) or not re.fullmatch(r"[A-Za-z0-9{][A-Za-z0-9 _{}.()-]{0,127}", vm):
    raise SystemExit("invalid guest identifier")
ctl = "/usr/local/bin/prlctl"
def prl(action):
    return subprocess.check_output([ctl, action, vm], stdin=subprocess.DEVNULL, timeout=120, text=True)
"""


def vm_state(mac, identity, guest, action, known_hosts=None):
    require(action in ("status", "resume", "suspend") and guest in ("linux", "windows"), "invalid guest action")
    program = f"guest = {guest!r}\n" + PARALLELS + f"print(prl({action!r}).strip())"
    reply = capture(ssh(mac, program, identity, known_hosts), timeout=150, limit=4096).decode().strip()
    if action == "status":
        state = re.search(r"\b(running|suspended)\.?$", reply, re.I)
        require(state, f"{guest}: expected running or suspended Parallels guest")
        return state[1].lower()


def linux_guest_loader(program):
    # runuser starts the system Python. Read the bound shell environment on
    # a separate pipe, then replace the launcher without consuming the archive.
    return f"""import os, subprocess
home = "/home/critx-test"
root = home + "/.local/share/critx-test-env"
env = dict(os.environ, HOME=home)
activate = root + "/activate.sh"
if os.path.isfile(activate):
    raw = subprocess.check_output(["/bin/bash", "-ec", '. "$1"; exec /usr/bin/env -0', "activate", activate],
                                  env=env, stdin=subprocess.DEVNULL, timeout=15)
    env = dict(item.split("=", 1) for item in os.fsdecode(raw).split("\\0") if item)
else:
    env.update(CARGO_HOME=root + "/cargo", RUSTUP_HOME=root + "/rustup")
    env["PATH"] = ":".join([root + "/bin", root + "/cargo/bin",
                           root + "/python/cpython-3.14.0-linux-aarch64-gnu/bin", env["PATH"]])
env["RUSTUP_TOOLCHAIN"] = "1.100.1"
os.execvpe("python3", ["python3", "-I", "-B", "-c", {python_loader(program)!r}], env)
"""


def guest_argv(ctl, vm, row, guest, triple, program, unique):
    if isinstance(row, dict) and "host" in row:
        endpoint = dict(user=row["user"], host=row["host"], port=row.get("port", 22), triple=triple)
        if "host_key_alias" in row:
            endpoint["host_key_alias"] = row["host_key_alias"]
        key = row.get("identity") or row.get("identity_file")
        if key:
            key = Path(key).expanduser()
            require(key.is_absolute() and key.is_file(), "missing guest identity")
        return ssh(endpoint, program, key)

    raw = capture([ctl, "list", "-i", "-j", vm], timeout=120)
    info = json.loads(raw, object_pairs_hook=unique)
    if isinstance(info, list):
        require(len(info) == 1, "expected one Parallels guest")
        info = info[0]
    require(isinstance(info, dict) and info.get("State") == "running" and info.get("BIOS type") == "efi-arm64"
            and isinstance(info.get("GuestTools"), dict) and info["GuestTools"].get("state") == "installed",
            "expected a running ARM64 guest with Parallels Tools installed")
    require(info.get("Host defined sharing") == "Off"
            and all(isinstance(info.get(k), dict) and info[k].get("enabled") is False
                    for k in ("Host Shared Folders", "Shared Profile")), "disable Parallels host and profile sharing")
    if guest == "windows":
        return [ctl, "exec", vm, "--current-user", *windows_argv(triple, program)]
    # Parallels joins the Linux arguments with spaces and runs bash -c.
    return [ctl, "exec", vm, "/usr/sbin/runuser", "-u", "critx-test", "--", "/usr/bin/python3",
            "-I", "-B", "-c", shlex.quote(linux_guest_loader(program))]


def route(target, program, identity=None, known_hosts=None):
    msvc_source = MSVC_SOURCE if target.get("discover_msvc", True) else ""
    if "guest" not in target:
        return ssh(target, program, identity, known_hosts, msvc_source=msvc_source)
    guest = target["guest"]
    require(guest in ("linux", "windows"), "unknown Parallels guest")
    # Resolve the enrollment on the Mac. Replace the routing process so both
    # SSH and prlctl inherit the original, unbuffered transport handles.
    source = f"guest = {guest!r}\nimport base64, shlex, zlib\n" + PARALLELS
    source += f"MSVC_SOURCE = {msvc_source!r}\n"
    source += "\n".join(inspect.getsource(fn) for fn in
                        (require, capture, host_key_alias, known_hosts_option, python_loader,
                         msvc_args, windows_argv, ssh, linux_guest_loader, guest_argv))
    source += f"""
argv = guest_argv(ctl, vm, row, guest, {target['triple']!r}, {program!r}, unique)
os.execvp(argv[0], argv)
"""
    return ssh(target["via"], source, identity, known_hosts)


@contextlib.contextmanager
def parallels(targets, identity, enabled, known_hosts=None, stages=GUESTS):
    with contextlib.ExitStack() as restore:
        if enabled:
            for name in (ARM_LINUX, ARM_WINDOWS):
                if name not in stages and not (name == ARM_LINUX and ARM_CONTAINER in stages):
                    continue
                target = targets[name]
                guest = target["guest"]
                if vm_state(targets[MAC], identity, guest, "status", known_hosts) == "suspended":
                    restore.callback(vm_state, targets[MAC], identity, guest, "suspend", known_hosts)
                    vm_state(targets[MAC], identity, guest, "resume", known_hosts)
                ready(route(target, remote_code(name) + "print('admitted')", identity, known_hosts))
        yield


def release_tools():
    tools = (WORKFLOW, "bash", "find", "codium", "lake", "lean", "cargo-kani", "cargo-deny", "cargo-fuzz",
             "wasm-bindgen", "node", "chromium", "firefox", "git", "unzip", "sha256sum", "cmp", "cargo", "rustc")
    missing = [tool for tool in tools if not shutil.which(tool)]
    require(not missing, "install the missing campaign tools on PATH: " + ", ".join(missing))
    for browser in ("chromium", "firefox"):
        require(shutil.which(f"/usr/bin/{browser}"), f"ci/manual-browser.mjs needs /usr/bin/{browser}")
    module = Path(os.environ.get("PLAYWRIGHT_MODULE", ""))
    hint = "set PLAYWRIGHT_MODULE to the absolute path of playwright-core 1.62.1 index.mjs"
    require(module.is_absolute() and module.name == "index.mjs" and module.is_file()
            and (module.parent / "package.json").is_file(), hint)
    package = load_json(module.parent / "package.json")
    require(isinstance(package, dict) and package.get("name") == "playwright-core"
            and package.get("version") == "1.62.1", hint)
    return str(module)


@contextlib.contextmanager
def doctor_environment(run, known_hosts):
    # setup-linux.sh accepts a key but has no known-hosts option. Supply the
    # same strict SSH option to its child process for this invocation only.
    if not known_hosts:
        yield None
        return
    client = shutil.which("ssh")
    require(client, "missing ssh")
    with tempfile.TemporaryDirectory(dir=run) as folder:
        launcher = Path(folder) / "ssh"
        command = shlex.join([client, "-o", known_hosts_option(known_hosts)])
        launcher.write_text(f'#!/bin/sh\nexec {command} "$@"\n', encoding="utf-8")
        launcher.chmod(0o700)
        yield dict(os.environ, PATH=folder + os.pathsep + os.environ["PATH"])


def doctor(args, targets, run, stages=None):
    win = targets[WINDOWS]
    command = [str(HERE / "setup-linux.sh"), "doctor", "--remote-access", "--winboat-container",
               args.winboat_container or win["container"], "--winboat-storage",
               str(Path(args.winboat_storage or win["storage"]).expanduser().resolve()), "--check-remotes",
               "--windows-host", win["host"], "--windows-port", str(win["port"]), "--windows-user", win["user"]]
    windows = ssh_options(args, WINDOWS)
    checks = [("windows", windows)] if stages is None or WINDOWS in stages else []
    if args.mac_host and (stages is None or MAC in stages or set(GUESTS).intersection(stages)):
        command += ["--mac-host", args.mac_host, "--mac-user", args.mac_user]
        mac = ssh_options(args, MAC)
        checks = [("both", windows)] if checks and mac == windows else [*checks, ("mac", mac)]
    for endpoint, name in (("mac", MAC), ("windows", WINDOWS)):
        if "host_key_alias" in targets[name]:
            command += [f"--{endpoint}-host-key-alias", targets[name]["host_key_alias"]]
    with (run / "doctor.log").open("xb") as out:
        if not checks:
            subprocess.run(command[:2], stdout=out, stderr=subprocess.STDOUT, check=True, timeout=600)
        for endpoint, options in checks:
            argv = command + ["--remote-target", endpoint]
            if options["identity"]:
                argv += ["--ssh-identity-file", str(options["identity"])]
            with doctor_environment(run, options["known_hosts"]) as env:
                subprocess.run(argv, env=env, stdout=out, stderr=subprocess.STDOUT, check=True, timeout=600)


def active_stages(plan):
    return {name for name, stage in plan["stages"].items()
            if plan["mode"] == "preflight" or stage.get("pending_suites", stage["suites"])
            or (name == LINUX and stage["gates"])}


def preflight(args, cfg, plan, run):
    active = active_stages(plan)
    for tool in (RUNNER, "critx-cert", *(["podman"] if CONTAINER in active else [])):
        require(shutil.which(tool), f"missing {tool}")
    if LINUX in active and plan["stages"][LINUX]["gates"]:
        release_tools()
    require(sys.platform == "linux" and os.getuid() and platform.machine() == "x86_64", "ordinary x64 Linux account required")
    require(platform.freedesktop_os_release().get("ID") == "cachyos", "expected CachyOS x64 Linux host")
    expected_controller = (args.controller or os.environ.get("CRITX_CAMPAIGN_CONTROLLER")
                           or cfg.get("controller") or "").strip()
    if expected_controller:
        require(platform.node().split(".")[0].casefold() == expected_controller.casefold(),
                "unexpected CachyOS controller hostname")
    targets = cfg["targets"]
    doctor(args, targets, run, active)
    plan["image_id"] = None
    if CONTAINER in active:
        require(capture(["podman", "info", "--format", "{{.Host.Security.Rootless}}"]).strip() == b"true",
                "rootless Podman required")
        image = targets[CONTAINER]["image"]
        image_id = capture(["podman", "image", "inspect", "--format", "{{.Id}}", image]).decode().strip()
        require(re.fullmatch(r"(sha256:)?[0-9a-f]{64}", image_id), "missing container image")
        plan["image_id"] = image_id
    plan["commits"] = commits(args.root)
    if args.commits:
        require(load_json(args.commits) == plan["commits"], "selected sibling commits differ")
    guard = HERE.parents[1] / targets[LINUX]["guard"]
    plan["guard_sha256"] = digest(guard)
    with (run / "guard.log").open("xb") as out:
        guarded(guard, run / "guard.json", ["/usr/bin/true"], run, out, 60, cfg["memory_mib"])
    for name in (WINDOWS, MAC):
        if name in active or (name == MAC and active.intersection(GUESTS)):
            probe = remote_code(name) + "print('admitted')"
            require(capture(ssh(targets[name], probe, **ssh_options(args, name))).strip() == b"admitted",
                    "SSH admission failed")


def tree(root):
    for path in sorted(root.rglob("*")):
        require(not path.is_symlink(), "linked evidence refused")
        if not path.is_dir():
            yield path.relative_to(root).as_posix(), path


REPORTS = {"discover": "discovery.json", "test": "junit.xml"}


def check_report(record, rid, path, suite):
    size = path.stat().st_size
    require(0 < size <= MAX_FILE, f"{suite}: invalid {path.name}")
    pin = dict(key=f"{rid}/report", byte_len=size, sha256=digest(path))
    outputs = record.get("outputs")
    require(isinstance(outputs, list) and all(isinstance(row, dict) for row in outputs)
            and [row for row in outputs if row.get("key") == pin["key"]] == [pin],
            f"{suite}: {rid} report binding differs")


def record_bindings(folder):
    paths = sorted(folder.glob("a*-*.json"))
    require(0 < len(paths) <= 1024, "missing or excessive stage records")
    if (folder / "matrix.json").exists():
        paths.append(folder / "matrix.json")
    require(all(p.is_file() and not p.is_symlink() and p.stat().st_size <= MAX_FILE for p in paths),
            "invalid stage record")
    return [dict(key=p.name, byte_len=p.stat().st_size, sha256=digest(p)) for p in paths]


def check_matrix(folder, stage, suite):
    matrix = load_json(folder / "matrix.json")
    pin = stage.get("reused_catalog_sha256", {}).get(suite, stage["catalog_sha256"])
    require(matrix["catalog_sha256"] == pin and matrix["target"] == stage["triple"]
            and isinstance(matrix["cell_id"], str) and matrix["cell_id"].startswith(suite + "-")
            and matrix["suite"]["id"] == suite and matrix["suite"]["stages"] == stage["suites"][suite],
            f"{suite}: runner catalog, stages or target mismatch")
    return matrix["cell_id"]


def verify_ignored_only_examination(exam, suite) -> int:
    """Count required ignored tests only when a required test also passed."""
    require(isinstance(exam, dict) and exam.get("format") == "critx.examination/1",
            f"{suite}: invalid test examination")
    obligations = exam.get("obligations")
    require(isinstance(obligations, list) and obligations, f"{suite}: missing test obligations")
    passed = ignored = 0
    for ob in obligations:
        require(isinstance(ob, dict) and "required" in ob and type(ob["required"]) is bool,
                f"{suite}: invalid test obligation")
        if not ob["required"]:
            continue
        if ob.get("outcome") == "pass":
            if ob.get("criterion") == "test-member" and ob.get("reason") == "observed_pass":
                passed += 1
            continue
        require(ob.get("criterion") == "test-member" and ob.get("outcome") == "unknown"
                and ob.get("reason") == "ignored",
                f"{suite}: unaccepted test obligation {ob.get('criterion')}:{ob.get('outcome')}:{ob.get('reason')}")
        ignored += 1
    require(passed > 0 and ignored > 0, f"{suite}: expected both observed passes and ignored tests")
    return ignored


def verify_suite_exit(attempt: Path, suite: str, stages: list[str], code: int | None, *, recover=False) -> None:
    if code == 0 and not recover:
        return
    require((code == 2 and "test" in stages) or (recover and code in (None, 0)),
            f"{suite}: runner exited {code}")
    attempts = sorted({p.name.partition("-")[0] for p in attempt.glob("a*-*.json")})
    require(attempts and all(a in ("a1", "a2", "a3") for a in attempts), f"{suite}: invalid runner attempts")
    last = attempts[-1]
    observed = 0
    for role in stages:
        run_rec = load_json(attempt / f"{last}-{role}.json", maximum=64 << 20)
        check_rec = load_json(attempt / f"{last}-{role}-check.json", maximum=64 << 20)
        require(isinstance(run_rec, dict) and run_rec.get("format") == "critx.run/1"
                and run_rec.get("outcome") == "completed", f"{suite}: incomplete stage {role}")
        require(isinstance(check_rec, dict) and type(check_rec.get("exit")) is int,
                f"{suite}: invalid check for {role}")
        detail = check_rec.get("detail")
        require(isinstance(detail, dict) and "error" not in detail and not detail.get("refusals"),
                f"{suite}: check refused for {role}")
        if role != "test" or check_rec["exit"] == 0:
            require(check_rec["exit"] == 0 and check_rec.get("outcome") == "pass"
                    and not detail.get("recorded_failing_tests") and not detail.get("unlisted_suites")
                    and not detail.get("limitation"),
                    f"{suite}: stage {role} did not pass")
            continue
        require(check_rec.get("exit") == 2 and check_rec.get("outcome") == "unknown"
                and detail.get("recorded_failing_tests") == [] and detail.get("unlisted_suites") == []
                and detail.get("limitation") is None, f"{suite}: unexpected test result")
        verify_ignored_only_examination(detail.get("examination"), suite)
        observed = 2
    require(code is None or observed == code, f"{suite}: runner exit and final checks disagree")


def copy_receipts(files, source, output, inventory=None):
    total = 0
    for index, key in enumerate(files):
        path = source / safe_key(key)
        size = path.lstat().st_size
        total += size
        require(index < MAX_ENTRIES and path.is_file() and not path.is_symlink()
                and size <= MAX_FILE and total <= MAX_BYTES, "invalid or excessive prior receipts")
        if inventory is not None:
            require(inventory.get(path) == (size, digest(path)), f"prior inventory mismatch for {key}")
        dest = output / key
        dest.parent.mkdir(parents=True, exist_ok=True)
        with path.open("rb") as src, dest.open("xb") as dst:
            shutil.copyfileobj(src, dst, 1 << 20)


def runner_receipts(attempt, suite, stages, output, stage=None):
    """Retain the original stage records and the exact population and report pair."""
    output.mkdir()
    records = sorted(attempt.glob("a*-*.json"))
    require(0 < len(records) <= 1024, "missing or excessive runner records")
    copy_receipts((p.name for p in records), attempt, output)
    if stage is not None:
        check_matrix(attempt, stage, suite)
        shutil.copyfile(attempt / "matrix.json", output / "matrix.json")
    write_json(output / "records.json", record_bindings(output))
    attempts = sorted({p.name.partition("-")[0] for p in records})
    require(attempts and all(a in ("a1", "a2", "a3") for a in attempts), f"{suite}: missing runner receipts")
    last = attempts[-1]
    for stage in stages:
        rid = f"{last}-{stage}"
        record = load_json(output / f"{rid}.json")
        require(isinstance(record, dict) and record.get("format") == "critx.run/1", f"{suite}: expected run for {stage}")
        if "discover" in stages and stage in REPORTS:
            path = attempt / rid / "report"
            check_report(record, rid, path, suite)
            shutil.copyfile(path, output / REPORTS[stage])


def browser_check(manual, captures, module):
    import functools
    from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
    from threading import Thread
    handler = functools.partial(SimpleHTTPRequestHandler, directory=manual)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            subprocess.run(["node", "ci/manual-browser.mjs", f"http://127.0.0.1:{server.server_port}", captures],
                           check=True, env=dict(os.environ, PLAYWRIGHT_MODULE=module))
        finally:
            server.shutdown()
            thread.join()


def assurance_gates(src, cfg, run):
    wf = src / WORKFLOW
    require((wf / "ci/check_trace.py").is_file() and (wf / "assurance-case.json").is_file(),
            "missing Workflow trace checker or assurance case")
    for name in cfg["repositories"]:
        repo = src / name
        if (repo / "ci/check_trace.py").is_file():
            # The input archive contains tracked files only. Recreate their index in the
            # disposable snapshot for trace checkers that select sources via git ls-files.
            with tempfile.TemporaryDirectory(dir=src.parent) as index:
                env = ["env", f"GIT_DIR={index}", f"GIT_WORK_TREE={repo}"]
                run(f"trace-index-{name}", repo, [*env, "bash", "-eo", "pipefail", "-c",
                    "git init -q && find . -type f -printf '%P\\0' | git update-index --add -z --stdin"])
                run(f"trace-{name}", repo, [*env, sys.executable, "-B", "ci/check_trace.py"])
        if (repo / "assurance-case.json").is_file():
            run(f"gsn-completeness-{name}", repo, [sys.executable, "-B", str(wf / "ci/cert_gate.py"),
                                                     "case", "--repo", "."])


def wire_jobs(path):
    """Validate the entire selection before starting the first proof."""
    require(path.is_file() and path.stat().st_size <= 1 << 20, "missing or oversized Kani jobs.tsv")
    jobs = {}
    with path.open(encoding="utf-8") as table:
        header = table.readline().rstrip("\n").split("\t")
        require(len(set(header)) == len(header) and {"stem", "wall_limit", "memory_mib"} <= set(header),
                "invalid Kani jobs.tsv header")
        for number, line in enumerate(table, 2):
            row = dict(zip(header, line.rstrip("\n").split("\t"), strict=True))
            stem = row["stem"]
            # The stem also names the guard completion receipt in the portable inventory.
            require(len(jobs) < 1024 and stem not in jobs
                    and len(f"kani-wire-{stem}.guard.json.completion.json") <= 128
                    and re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]*", stem),
                    f"invalid, duplicate or excessive Kani stem at row {number}")
            require(all(re.fullmatch(r"[0-9]{1,5}", row[key]) for key in ("wall_limit", "memory_mib")),
                    f"invalid Kani guard limits at row {number}")
            seconds, memory = int(row["wall_limit"]), int(row["memory_mib"])
            require(1 <= seconds <= 3600 and 64 <= memory <= 16384, f"invalid Kani guard limits at row {number}")
            jobs[stem] = (seconds, memory)
    require(jobs, "empty Kani jobs.tsv")
    return jobs


def wire_proofs(foundation, output, run):
    proofs = "crates/critx-wire/proofs"
    jobs = wire_jobs(foundation / proofs / "results/jobs.tsv")
    for stem, (seconds, memory) in jobs.items():
        run(f"kani-wire-{stem}", foundation, [sys.executable, "-B", f"{proofs}/run-kani.py",
                                             str(output / "kani-wire"), "--stem", stem],
            seconds=seconds, memory=memory)


def proof_gates(src, output, cfg, run, build):
    foundation = src / "critx-foundation"
    regen = src / "ReGen"
    lean = src / cfg["lean_project"]
    wire_proofs(foundation, output, run)
    run("kani-protocol", foundation, ["cargo", "kani", "-p", "critx-protocol"], proof=True)
    run("kani-regen-route", regen, ["cargo", "kani", "-p", "regen-formats", "--harness", "route::formal"],
        proof=True)
    run("lean-build", lean, ["lake", "build"])
    run("lean-audit", lean, ["lake", "env", "lean", "Audit.lean"])
    cases = output / "cases.tsv"
    run("lean-conformance", lean, ["bash", "-ec", 'lake env lean --run Conformance.lean > "$1"',
                                   "conformance", str(cases)])
    require(0 < cases.stat().st_size <= MAX_FILE, "missing or excessive Lean conformance cases")
    run("lean-rust-agreement", foundation, ["cargo", "run", "--release", "--locked", "--offline",
        "--manifest-path", "crates/critx-wire/proofs/agreement/Cargo.toml", "--", str(cases)])
    run("regen-cli", regen, ["cargo", "build", "--release", "--locked", "--offline", "-p", "regen-cli",
                             "--bin", "regen", "--target-dir", str(build)])
    run("lean-regen-agreement", regen, [sys.executable, "-B", "proofs/lean/check.py",
                                       "--regen", str(build / "release/regen")])


def host_compat(src, output, run, build=None, reused=()):
    repo = src / "critx-integrations"
    cases = src / WORKFLOW / "crates/critx-runners/catalog/cases"
    compat = [sys.executable, "-B", "ci/compat"]
    for unit in COMPAT_UNITS:
        run("host-compat-" + unit.replace("/", "-"), repo, [*compat, unit, "--catalog", str(cases), "--validate"])

    if "host-theme-argent" in reused:
        return
    argent = repo / "themes/argent/generated"
    regen_bin = (build or output.parent / "build") / "release/regen"
    run("host-theme-argent", repo, [str(regen_bin), "run", "--root", "themes/argent", "--evidence", "none"])
    receipts = {}
    for variant in ("dark", "light"):
        theme_file = argent / variant / "vscodium.json"
        require(theme_file.is_file() and not theme_file.is_symlink(),
                f"missing rendered Argent VSCodium theme ({variant})")
        payload = load_json(theme_file)
        require(isinstance(payload, dict) and isinstance(payload.get("colors"), dict) and payload["colors"],
                f"invalid rendered Argent VSCodium theme ({variant})")
        receipts[f"{variant}/vscodium.json"] = digest(theme_file)
    write_json(output / "argent-theme-packages.json", receipts)


def inspector_archives(packages, cfg):
    version = cfg["inspector_version"]
    vsix = packages / f"critx.regen-{version}.vsix"
    chromium = packages / f"regen-dev-inspector-chromium-{version}.zip"
    firefox = packages / f"regen-dev-inspector-firefox-{version}.zip"
    source = packages / f"regen-dev-inspector-firefox-{version}-source.zip"
    return vsix, chromium, firefox, source


def inspector_gates(src, output, cfg, run):
    regen = src / "ReGen"
    work = output.parent
    packages = work / "packages"
    vsix, chromium, firefox, source = inspector_archives(packages, cfg)
    inspector = "extensions/regen-inspector"
    run("inspector-package", regen, ["env", "-u", "CARGO_BUILD_BUILD_DIR", f"CARGO_TARGET_DIR={work / 'target'}", sys.executable,
                                     "-B", f"{inspector}/package.py", str(packages)])
    artifacts = {}
    for path in (vsix, chromium, firefox, source):
        require(path.is_file() and 0 < path.stat().st_size <= MAX_FILE, f"invalid inspector archive {path.name}")
        artifacts[path.name] = digest(path)
    write_json(output / "inspector-packages.json", artifacts)
    run("inspector-test", regen, ["cargo", "test", "--locked", "--offline", "--manifest-path",
                                  f"{inspector}/Cargo.toml"], nonempty=True)
    editor = work / "editor"
    run("vsix-unpack", regen, ["unzip", "-q", str(vsix), "-d", str(editor)])
    run("vsix-pairing", regen, ["env", f"REGEN_VSIX_ROOT={editor / 'extension'}", "node",
                                "--test", f"{inspector}/test/pairing.test.js"])
    isolated = ["--extensions-dir", str(work / "codium-ext"), "--user-data-dir", str(work / "codium-user")]
    run("vscodium-install", regen, ["codium", "--install-extension", str(vsix), *isolated])
    run("vscodium", regen, ["codium", "--list-extensions", *isolated])
    check_vscodium(output)

    run("chromium-archive", regen, ["unzip", "-tq", str(chromium)])
    reviewer = work / "reviewer"
    run("firefox-source", regen, ["unzip", "-q", str(source), "-d", str(reviewer)])
    roots = [p.parent for p in reviewer.rglob("build.py") if (p.parent / "SHA256SUMS").is_file()]
    require(len(roots) == 1, "expected one Firefox reviewer build with SHA256SUMS")
    review = roots[0]
    originals = set(review.rglob("*.zip"))
    run("firefox-rebuild", review, ["env", "-u", "CARGO_BUILD_BUILD_DIR", f"CARGO_TARGET_DIR={work / 'review-target'}",
                                    sys.executable, "-B", "build.py"])
    run("firefox-checksums", review, ["sha256sum", "--check", "SHA256SUMS"])
    rebuilt = [path for path in review.rglob("*.zip") if path not in originals]
    require(len(rebuilt) == 1 and rebuilt[0].is_file(), "expected one rebuilt Firefox archive")
    run("firefox-compare", review, ["cmp", str(rebuilt[0]), str(firefox)])


def check_vscodium(output):
    with (output / "vscodium.log").open("rb") as log:
        require(any(line.strip().lower() == b"critx.regen" for line in log), "codium did not list critx.regen")


def gates(src, output, cfg, plan, execute):
    reused = set(plan.get("reused_gates", ()))

    def run(label, *args, **kwargs):
        if label not in reused:
            execute(label, *args, **kwargs)

    foundation = src / "critx-foundation"
    wf = src / WORKFLOW
    assurance_gates(src, cfg, run)
    for name in cfg["repositories"]:
        repo = src / name
        if not (repo / "Cargo.toml").is_file():
            continue
        overlay = repo / "ci/cargo-siblings.toml"
        if overlay.is_file():
            # Only the disposable copy gets an auto-discovered overlay for Cargo subcommands.
            local = repo / ".cargo/config.toml"
            local.parent.mkdir(exist_ok=True)
            require(not local.exists() or local.read_bytes() == overlay.read_bytes(), "conflicting Cargo configuration")
            shutil.copyfile(overlay, local)
        run(f"rustfmt-{name}", repo, ["cargo", "fmt", "--all", "--", "--check"])
        # Respect each workspace's lint levels and the Workflow site baseline.
        lint = ([sys.executable, "-I", "-B", "ci/lint-sites.py"]
                if name == WORKFLOW else ["cargo", "clippy", "--locked", "--offline", "--workspace", "--all-targets"])
        run(f"clippy-{name}", repo, lint)
        run(f"cargo-deny-{name}", repo, ["cargo", "deny", "--locked", "--offline", "check", "advisories", "bans", "licenses", "sources"])
    # The Linux portable suites already produced nextest list/run pairs. CERT
    # examines them on the controller, after recovering the sealed stage.
    require((output / "workflow-combined/junit.xml").is_file(), "missing Linux nextest run")
    for package in cfg["miri_allowlist"]:
        run(f"miri-{package}", foundation, ["cargo", "+" + cfg["nightly"], "miri", "test",
            "--locked", "--offline", "-p", package, "--lib"], nonempty=True)
    build = build_path(LINUX, output.parent, plan)
    proof_gates(src, output, cfg, run, build)
    # This exact CLI test seals current unit-bound evidence and calls the external
    # critx-cert verify reader on it when CRITX_CERT_BIN is supplied.
    cert = shutil.which("critx-cert")
    require(cert, "missing critx-cert")
    run("add-bundle", wf, ["env", "CRITX_CERT_BIN=" + str(Path(cert).resolve()),
                            "cargo", "test", "--locked", "--offline", "-p", WORKFLOW, "--features", "cli",
                            "--test", "add_loop", "candidate_delivery_requires_current_units_and_all_other_gates",
                            "--", "--exact"], nonempty=True)
    if "fuzz" not in reused:
        fuzz_gate(wf, output, cfg, plan)
    if "inspector" not in reused:
        inspector_gates(src, output, cfg, run)
    host_compat(src, output, run, build, reused)
    if "manual" not in reused:
        manual = output.parent / "manual"
        run("manual", wf, ["cargo", "run", "--release", "--locked", "--offline", "-p", "critx-regen",
                            "--features", "dev", "--", "--source", "docs", "--output", str(manual), "--offline"])
        run("chromium-firefox", wf, [sys.executable, "-I", "-B", str(Path(__file__).resolve()), "--browsers",
                                      str(manual), str(output / "captures"), release_tools()])


def fuzz_gate(wf, output, cfg, plan):
    # fuzz/run.py splits each target's budget into <=1200 s sessions.
    # Guard the metadata, build and each individual session.
    fuzz = output.parent / "fuzz"
    guard = wf / cfg["targets"][LINUX]["guard"]
    args = [sys.executable, "-I", "-B", "fuzz/run.py", "all", "--seconds", str(plan["fuzz_seconds"]),
            "--output", str(fuzz), "--runner",
            sys.executable, "-I", "-B", str(Path(__file__).resolve()), "--guard-batch", str(guard), str(output)]
    with (output / "fuzz.log").open("xb") as log:
        subprocess.run(args, cwd=wf, stdout=log, stderr=subprocess.STDOUT, check=True, timeout=48 * 3600)
    for name in fuzz_targets(wf):
        result = fuzz / name / "result.json"
        check_fuzz_result(result, name, plan)
        shutil.copyfile(result, output / f"fuzz-{name}.json")


def fuzz_targets(wf):
    targets = [p.name for p in (wf / "fuzz/corpus").iterdir() if p.is_dir()]
    require(targets, "no fuzz targets")
    return targets


def check_fuzz_result(result, name, plan):
    row = load_json(result)
    require(row.get("target", name) == name and row["completed"] is True and type(row["runs"]) is int
            and row["runs"] > 0 and type(row["seconds"]) is int and row["seconds"] >= plan["fuzz_seconds"],
            f"incomplete fuzz session {name}")


def check_log(log, label, nonempty=False, proof=False):
    require(log.stat().st_size <= MAX_FILE, f"oversized {label} log")
    if nonempty or proof:
        with log.open("rb") as stream:
            match = rb"VERIFICATION:- SUCCESSFUL|[1-9]\d* successfully verified" if proof else rb"test result: ok\. [1-9]\d* passed"
            require(any(re.search(match, line) for line in stream), f"no passing selections for {label}")


def worker_runner(name, guard, output, cfg):
    def run(label, cwd, command, *, nonempty=False, proof=False, seconds=cfg["seconds"], memory=cfg["memory_mib"],
            allowed_codes=(0,)):
        log = output / f"{label}.log"
        with log.open("xb") as stream:
            if name == LINUX:
                code = guarded(guard, output / f"{label}.guard.json", command, cwd, stream, seconds, memory,
                               allowed_codes=allowed_codes)
            else:
                res = subprocess.run(command, cwd=cwd, stdin=subprocess.DEVNULL, stdout=stream,
                                     stderr=subprocess.STDOUT, timeout=seconds)
                require(res.returncode in allowed_codes, f"{label} exited {res.returncode}")
                code = res.returncode
        check_log(log, label, nonempty, proof)
        return code

    return run


def build_path(name, work, plan):
    if not plan.get("keep_build_cache"):
        return work / "build"
    if name in (CONTAINER, ARM_CONTAINER):
        return Path("/cache")
    if name == LINUX:
        return work.parent.parent / "build-cache" / name
    return work.parent / f"build-cache-{name}"


def configure_build(name, work, plan, stack=None):
    target = build_path(name, work, plan)
    os.environ.update(CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(target))
    if not plan.get("keep_build_cache"):
        os.environ.pop("CARGO_BUILD_BUILD_DIR", None)
        return []
    build_dir = (target / "build-dir").resolve()
    build_dir.mkdir(parents=True, exist_ok=True)
    os.environ["CARGO_BUILD_BUILD_DIR"] = str(build_dir)
    if os.name == "nt" or name in (CONTAINER, ARM_CONTAINER):
        scratch = target
        configured_build_dir = "build-dir"
    else:
        # The runner puts TMPDIR under scratch. Workflow requires it outside HOME on POSIX.
        home = Path.home().resolve()
        default_tmp = Path(tempfile.gettempdir()).resolve()
        base_tmp = Path("/tmp").resolve() if default_tmp.is_relative_to(home) else default_tmp
        require(not base_tmp.is_relative_to(home), "runner scratch requires a temporary directory outside home")
        options = dict(prefix=f"critx-scratch-{name}-", dir=base_tmp)
        if stack is None:
            scratch = Path(tempfile.mkdtemp(**options))
        else:
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(**options)))
        configured_build_dir = build_dir.as_posix()
    # critx-runners clears the environment. Cargo still discovers this parent config.
    config = scratch / ".cargo/config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(f"[build]\nbuild-dir = {json.dumps(configured_build_dir)}\n", encoding="utf-8")
    return ["--scratch", str(scratch)]


def runner_inputs_changed(impact):
    # Older plans did not distinguish integration tests from binary inputs.
    packages = impact.get("affected_packages", ())
    edits = impact.get("changed_by_repo", {}).get(WORKFLOW, ())
    return impact.get("runner_binary_affected", RUNNER in packages or CATALOG + "nextest.toml" in edits)


def select_runner(name, plan, wf, work, run):
    stage = plan["stages"][name]
    require(catalog_digest(wf) == stage["catalog_sha256"], "snapshot catalog differs from the plan")

    def matches(binary):
        try:
            result = json.loads(capture([binary, "capabilities"], wf, timeout=60))
            detail = result["detail"]
            return (result["exit"] == 0 and detail["host"] == stage["triple"]
                    and detail["catalog_sha256"] == stage["catalog_sha256"])
        except (OSError, KeyError, TypeError, ValueError, subprocess.SubprocessError):
            return False

    force = ((name not in (LINUX, CONTAINER) and plan.get("bootstrap_remote_runner", False))
             or plan.get("force_runner_bootstrap", False)
             or runner_inputs_changed(plan.get("repo_graph_impact", {})))
    if not force and matches(RUNNER):
        return RUNNER
    config = ["--config", "ci/cargo-siblings.toml"] if (wf / "ci/cargo-siblings.toml").is_file() else []
    run("bootstrap-runner", wf, ["cargo", "build", "--release", "--locked", "--offline",
                                 *config, "-p", RUNNER, "--bin", RUNNER])
    binary = str(build_path(name, work, plan) / "release" / (RUNNER + (".exe" if os.name == "nt" else "")))
    require(matches(binary), "snapshot runner target or catalog mismatch")
    return binary


def worker(name, expected):
    work = Path.cwd()
    src = work / "inputs"
    unpack(work / "inputs.tgz", expected, src)
    plan = load_json(src / "campaign.json")
    cfg = plan["config"]
    stage = plan["stages"][name]
    if name in (WINDOWS, ARM_WINDOWS):
        msvc(*msvc_args(stage["triple"]))
    wf = src / WORKFLOW
    output = work / "receipts"
    output.mkdir(mode=0o700, exist_ok=True)
    guard = wf / cfg["targets"][LINUX]["guard"]
    require(digest(guard) == plan["guard_sha256"], "snapshot guard differs from the preflight guard")
    cargo_home = src / "cargo-home"
    if cargo_home.is_dir():
        default = Path.home() / ".cargo"
        previous = Path(os.environ.get("CARGO_HOME") or default).expanduser()
        # Keep enrolled tools and native linkers ahead of the old Cargo proxies.
        cargo_bin = str(previous / "bin")
        path = os.environ.get("PATH", "")
        if cargo_bin not in path.split(os.pathsep):
            os.environ["PATH"] = path + os.pathsep + cargo_bin if path else cargo_bin
        if name == LINUX:
            # Only the Linux gates need the host's offline cargo-deny databases.
            for directory in ("advisory-dbs", "advisory-db"):
                for home in (previous, default):
                    if (home / directory).is_dir():
                        shutil.copytree(home / directory, cargo_home / directory, ignore=shutil.ignore_patterns("*.lock"))
                        break
        os.environ["CARGO_HOME"] = str(cargo_home)
    with contextlib.ExitStack() as stack:
        scratch = configure_build(name, work, plan, stack)
        seconds = cfg["seconds"]
        run = worker_runner(name, guard, output, cfg)
        require(f"host: {stage['triple']}" in capture(["rustc", "-vV"], wf).decode().splitlines(),
                "worker Rust host differs")
        pending = stage.get("pending_suites", stage["suites"])
        if pending:
            runner = select_runner(name, plan, wf, work, run)
        for suite in pending:
            stages = stage["suites"][suite]
            definition = read_toml(wf / CATALOG / "suites" / f"{suite}.toml")
            require(definition["stages"] == stages and stage["triple"] in definition["targets"], "suite changed")
            repo = definition["workspace"]
            workspace = src / ("ReGen" if repo == "regen" else repo)
            attempt = work / ("attempt-" + suite)
            args = [runner, "run", suite, "--workspace", str(workspace), "--out", str(attempt),
                    "--seconds", str(seconds), "--memory-mib", str(cfg["memory_mib"]), *scratch]
            overlay = workspace / "ci/cargo-siblings.toml"
            if overlay.is_file():
                args += ["--cargo-config", str(overlay)]
            code = run(suite, work, args, allowed_codes=(0, 2))
            verify_suite_exit(attempt, suite, stages, code)
            runner_receipts(attempt, suite, stages, output / suite, stage)
            shutil.rmtree(attempt)
        if name == LINUX and stage.get("gates"):
            gates(src, output, cfg, plan, run)
        finish_stage(work, name, plan, expected)


def finish_stage(work, name, plan, sha):
    output = work / "receipts"
    write_json(output / "stage.json", dict(name=name, inputs_sha256=sha, mode=plan["mode"], **plan["stages"][name]))
    return pack(work / "evidence.tgz", tree(output))


def podman(image, work, cache=None):
    return ["podman", "run", "--rm", "--pull=never", "--network=none", "--read-only",
            "--userns=keep-id", "--cap-drop=ALL", "--security-opt=no-new-privileges",
            "--memory=8192m", "--memory-swap=8192m", "--pids-limit=256", "--tmpfs=/tmp:rw,exec",
            "-v", f"{work}:/lab:rw", *(["-v", f"{cache}:/cache:rw"] if cache else []),
            "-w", "/lab", "--entrypoint=python3", image]


def local_stage(name, plan, work, sha):
    worker_file = work / "driver.py"
    shutil.copyfile(Path(__file__), worker_file)
    cache = None
    if name == CONTAINER and plan.get("keep_build_cache"):
        cache = work.parent.parent / "build-cache" / name
        cache.mkdir(parents=True, exist_ok=True)
    command = podman(plan["image_id"], work, cache) if name == CONTAINER else [sys.executable]
    command.extend(["-I", "-B", "driver.py", "--worker", name, sha])
    with (work / "dispatch.log").open("xb") as log:
        subprocess.run(command, cwd=work, stdout=log, stderr=subprocess.STDOUT, check=True, timeout=96 * 3600)
    return digest(work / "evidence.tgz")


def transfer(target, identity, code, source, sha, known_hosts=None):
    size = source.stat().st_size
    program = code + f"""
import hashlib
dest = work / {source.name!r}
with dest.open("xb") as output:
    left = {size}
    while left:
        data = sys.stdin.buffer.read(min(left, 1 << 20))
        if not data: raise SystemExit("short transfer")
        output.write(data)
        left -= len(data)
with dest.open("rb") as data:
    if hashlib.file_digest(data, "sha256").hexdigest() != {sha!r}: raise SystemExit("transfer mismatch")
"""
    with source.open("rb") as data:
        subprocess.run(route(target, program, identity, known_hosts), stdin=data, check=True, timeout=1800)


def remote_stage(name, plan, work, sha, identity, known_hosts=None):
    # Keep stage commands within the Parallels limit. The transferred driver
    # performs the same MSVC discovery as preflight before running any tools.
    target = dict(plan["targets"][name], discover_msvc=False)
    code = remote_code(name) + f"work = lab / '{uuid.uuid4().hex}'\n"
    driver = work / "driver.py"
    shutil.copyfile(Path(__file__), driver)
    transfer(target, identity, code + "work.mkdir(mode=0o700,parents=True)\n", driver, digest(driver), known_hosts)
    transfer(target, identity, code, work / "inputs.tgz", sha, known_hosts)
    worker_args = ["-I", "-B", "driver.py", "--worker", name, sha]
    runner = f"[sys.executable, *{worker_args!r}]"
    if name == ARM_CONTAINER:
        image = target["image"]
        require(re.fullmatch(r"[a-z0-9./:_-]+", image) and not image.startswith("-"), "invalid container image")
        cache = "GUEST_CACHE" if plan.get("keep_build_cache") else None
        code += f"cache = lab / 'build-cache-{name}'\n"
        if cache:
            code += "cache.mkdir(exist_ok=True)\n"
        command = podman(image, "GUEST_WORK", cache) + worker_args
        runner = f"[arg.replace('GUEST_WORK', str(work)).replace('GUEST_CACHE', str(cache)) for arg in {command!r}]"
    program = code + f"""
import hashlib
with (work / "dispatch.log").open("xb") as log:
    subprocess.run({runner}, cwd=work, stdout=log, stderr=subprocess.STDOUT, check=True, timeout=345600)
with (work / "evidence.tgz").open("rb") as data:
    print(hashlib.file_digest(data, "sha256").hexdigest(), data.seek(0, 2))
"""
    receipt = capture(route(target, program, identity, known_hosts), timeout=96 * 3600 + 60, limit=128)
    expected, length = receipt.decode().split()
    require(re.fullmatch(r"[a-f0-9]{64}", expected) and 0 < int(length) <= MAX_BYTES, "invalid evidence header")
    fetch = code + "with (work / 'evidence.tgz').open('rb') as src: shutil.copyfileobj(src,sys.stdout.buffer)\n"
    destination = work / "evidence.tgz"
    with destination.open("xb") as output:
        subprocess.run(route(target, fetch, identity, known_hosts), stdout=output, timeout=1800, check=True)
    require(destination.stat().st_size == int(length) and digest(destination) == expected, "remote evidence mismatch")
    subprocess.run(route(target, code + "shutil.rmtree(work)\n", identity, known_hosts), check=True, timeout=300)
    return expected


def reconcile_suite(folder, stage, suite, ignored_tests):
    stages = stage["suites"][suite]
    bindings = load_json(folder / "records.json")
    require(bindings == record_bindings(folder), f"{suite}: stage record binding differs")
    cell = check_matrix(folder, stage, suite) if "catalog_sha256" in stage else None
    attempts = set()
    for binding in bindings:
        key = binding["key"]
        if key == "matrix.json":
            continue
        attempt, _, rest = key.partition("-")
        require(attempt in ("a1", "a2", "a3"), "unexpected attempt number")
        attempts.add(attempt)
        role = rest.removesuffix(".json")
        if role not in stages:
            require(any(role == f"{s}-{suffix}" for s in stages for suffix in ("check", "inputs", "selection")),
                    f"{suite}: unexpected stage record")
            continue
        record = load_json(folder / key)
        require(record["format"] == "critx.run/1" and record["target"] == stage["triple"]
                and record["id"] == key.removesuffix(".json") and record["stage_id"] == role
                and (cell is None or record["cell_id"] == cell), f"{suite}: mismatched stage identity")
        if "inputs" in record:
            inputs = folder / (record["id"] + "-inputs.json")
            require(record["inputs"] == dict(format="critx.inventory/1", key=inputs.name,
                    byte_len=inputs.stat().st_size, sha256=digest(inputs)), f"{suite}: mismatched run inputs")
    attempts = sorted(attempts)
    require(attempts, f"{suite}: missing receipts")
    last = attempts[-1]
    for role in stages:
        rid = f"{last}-{role}"
        record = load_json(folder / f"{rid}.json")
        require(record["format"] == "critx.run/1" and record["outcome"] == "completed"
                and record["id"] == rid and record["stage_id"] == role and record["target"] == stage["triple"]
                and isinstance(record["cell_id"], str) and record["cell_id"].startswith(suite + "-"),
                f"{suite}: invalid or incomplete {role}")
        if "discover" in stages and role in REPORTS:
            check_report(record, rid, folder / REPORTS[role], suite)
    if "discover" not in stages:
        return 0
    with (folder / "cert.log").open("xb") as log:
        result = subprocess.run(["critx-cert", "test", "junit.xml", "--reader", "nextest-junit",
                                 "--discovery", "discovery.json", "--format", "json"], cwd=folder,
                                timeout=300, stdout=log, stderr=subprocess.STDOUT)
    require(result.returncode in (0, 1), f"{suite}: critx-cert refused or failed ({result.returncode})")
    if result.returncode == 1:
        ignored_tests[suite] = verify_ignored_only_examination(
            load_json(folder / "cert.log", maximum=64 << 20), suite)
    return 1


def reconcile(stage_dir, name, plan, sha, ignored_out=None):
    stage = plan["stages"][name]
    expected = dict(name=name, inputs_sha256=sha, mode=plan["mode"], **stage)
    require(load_json(stage_dir / "stage.json") == expected, f"{name}: mismatched stage bindings")
    ignored_tests = {}
    pairs = sum(reconcile_suite(stage_dir / suite, stage, suite, ignored_tests) for suite in stage["suites"])
    require(pairs > 0 or (stage["suites"] and all("discover" not in roles for roles in stage["suites"].values())),
            "empty nextest selection")
    if ignored_out is not None:
        ignored_out.update(ignored_tests)
    return pairs


def seal(folder):
    entries, total = [], 0
    for key, path in tree(folder):
        safe_key(key)
        size = path.stat().st_size
        total += size
        require(re.fullmatch(r"[a-zA-Z0-9_./-]+", key) and all(len(part) <= 128 for part in key.split("/")),
                f"nonportable inventory key {key}")
        require(key != "inventory.json" and len(entries) < 16_384 and size <= MAX_FILE and total <= MAX_BYTES,
                "inventory exceeds CritX bounds")
        entries.append(dict(key=key, byte_len=size, sha256=digest(path)))
    require(entries, "cannot seal empty inventory")
    inventory = folder / "inventory.json"
    write_json(inventory, {"format": "critx.inventory/1", "entries": sorted(entries, key=lambda row: row["key"])})
    return digest(inventory)


def previous_run(state, run, choice):
    def candidate(path):
        return (path != run and path.is_dir() and not path.is_symlink()
                and all((path / key).is_file() for key in ("campaign.json", "inputs.tgz")))

    if choice == "latest":
        choices = (p for p in state.iterdir() if candidate(p))
        prev = max(choices, key=lambda p: (p.name.partition("-")[0], p.stat().st_mtime_ns, p.name), default=None)
        require(prev, "no previous campaign under --state")
        return prev
    path = Path(choice).expanduser()
    if not path.is_absolute() and path.parent == Path("."):
        path = state / path
    path = path.absolute()
    require(path.resolve().parent == state.resolve() and candidate(path) and path.resolve() != run.resolve(),
            "--resume-from must name a previous campaign under --state")
    return path


def previous_inventory(prev):
    path = prev / "bundle/inventory.json"
    summary = prev / "summary.json"
    pin = load_json(summary).get("inventory_sha256") if summary.is_file() else None
    if pin is None and not path.exists():
        return None
    data = load_json(path, maximum=8 << 20)
    require(pin is None or digest(path) == pin, "previous inventory digest differs")
    entries = data["entries"]
    require(data["format"] == "critx.inventory/1" and 0 < len(entries) <= 16_384, "invalid previous inventory")
    inventory = {path.parent / safe_key(e["key"]): (e["byte_len"], e["sha256"]) for e in entries}
    require(len(inventory) == len(entries), "duplicate prior inventory entry")
    campaign = prev / "campaign.json"
    require(inventory.get(path.parent / campaign.name) == (campaign.stat().st_size, digest(campaign)),
            "previous inventory belongs to a different campaign")
    return inventory


def recover_suite(prev, name, suite, stage, old, output, cfg, api, inventory):
    """Recheck a private copy. Nothing from the previous run is modified or executed."""
    bundle = prev / "bundle" / name
    receipts = prev / name / "receipts"
    attempt = prev / name / ("attempt-" + suite)
    source = next((base for base in (bundle, receipts) if (base / suite / "records.json").is_file()), None)
    if source is None and not (attempt / "matrix.json").is_file():
        return False
    old_stage = old["stages"][name]
    roles = stage["suites"][suite]
    require(old_stage["suites"].get(suite) == roles and old_stage["triple"] == stage["triple"],
            "previous suite or platform differs")
    original = attempt if source is None else source / suite
    pin = load_json(original / "matrix.json")["catalog_sha256"]
    old_pin = old_stage.get("reused_catalog_sha256", {}).get(suite, old_stage["catalog_sha256"])
    require(pin in (stage["catalog_sha256"], old_pin), f"{suite}: unrelated catalog")
    expected = dict(stage, reused_catalog_sha256={suite: pin})
    sidecars = source or receipts
    code = None
    extras = [f"{suite}.log"] if (sidecars / f"{suite}.log").exists() else []
    if name == LINUX:
        require(old.get("guard_sha256") == digest(HERE.parents[1] / cfg["targets"][LINUX]["guard"]),
                "previous Linux guard differs")
        guard = sidecars / f"{suite}.guard.json"
        code = guard_exit(api, guard, cfg["seconds"], cfg["memory_mib"])
        extras.extend([guard.name, api["completion_path"](guard).name])
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        temp = Path(tmp)
        folder = temp / suite
        if source is None:
            runner_receipts(attempt, suite, roles, folder, expected)
        else:
            files = [row["key"] for row in record_bindings(original)] + ["records.json"]
            if "discover" in roles:
                files.extend(REPORTS.values())
            copy_receipts(files, original, folder, inventory if source == bundle else None)
        copy_receipts(extras, sidecars, temp, inventory if source == bundle else None)
        verify_suite_exit(folder, suite, roles, code, recover=True)
        if reconcile_suite(folder, expected, suite, {}):
            (folder / "cert.log").unlink()  # Reconcile the merged archive again before sealing.
        output.mkdir(exist_ok=True)
        for path in temp.iterdir():
            path.rename(output / path.name)
    if pin != stage["catalog_sha256"]:
        stage.setdefault("reused_catalog_sha256", {})[suite] = pin
    return True


def gate_units(root, cfg, plan, old, jobs):
    """Yield groups whose inputs still match. Share generated outputs only as a unit."""
    impact = plan["repo_graph_impact"]
    changed = impact["changed_by_repo"]
    packages = set(impact["affected_packages"])
    foundation = changed["critx-foundation"]
    workflow = changed[WORKFLOW]
    integrations = changed["critx-integrations"]
    prior = old["config"]
    for repo in cfg["repositories"]:
        if changed[repo]:
            continue
        if (root / repo / "ci/check_trace.py").is_file():
            yield (f"trace-index-{repo}", f"trace-{repo}")
        if (root / repo / "assurance-case.json").is_file() and "ci/cert_gate.py" not in workflow:
            yield (f"gsn-completeness-{repo}",)
        if repo in RUST_REPOS:
            yield (f"rustfmt-{repo}",)
            # The reverse closure includes consumers of modified sibling crates.
            if packages.isdisjoint(impact["repo_packages"][repo]):
                yield (f"clippy-{repo}",)
                yield (f"cargo-deny-{repo}",)
    if prior["nightly"] == cfg["nightly"] and not {"Cargo.lock", "rust-toolchain.toml"}.intersection(foundation):
        for package in cfg["miri_allowlist"]:
            if package not in packages:
                yield ("miri-" + package,)
    if not any(p.startswith("crates/critx-wire/proofs/") for p in foundation):
        if "critx-wire" not in packages:
            for stem in jobs:
                yield ("kani-wire-" + stem,)
        if "critx-protocol" not in packages:
            yield ("kani-protocol",)
    if "regen-formats" not in packages:
        yield ("kani-regen-route",)
    if not foundation and prior["lean_project"] == cfg["lean_project"]:
        yield ("lean-build", "lean-audit", "lean-conformance", "lean-rust-agreement")
    if WORKFLOW not in packages and not changed["critx-cert"]:
        yield ("add-bundle",)
    if (old["fuzz_seconds"] == plan["fuzz_seconds"] and not any(p.startswith("fuzz/") for p in workflow)
            and not any(p.startswith(CATALOG_INPUTS) for p in workflow)
            and packages.isdisjoint({"critx-wire", "critx-protocol", "regen-formats", "regen-core"})
            and packages.isdisjoint(dependencies(read_toml(root / WORKFLOW / "fuzz/Cargo.toml"), {}))):
        yield ("fuzz",)
    if prior["inspector_version"] == cfg["inspector_version"] and not any(
            p.startswith("extensions/regen-inspector/") for p in changed["ReGen"]):
        yield ("inspector",)
    if not any(p.startswith(CATALOG + "cases/") for p in workflow):
        for unit in COMPAT_UNITS:
            if not any(p.startswith((unit + "/", "ci/", "qualification/")) for p in integrations):
                yield ("host-compat-" + unit.replace("/", "-"),)
    if "regen-cli" not in packages:
        if not any(p.startswith("themes/argent/") for p in integrations):
            yield ("host-theme-argent",)
        if not any(p.startswith("proofs/lean/") for p in changed["ReGen"]):
            yield ("regen-cli", "lean-regen-agreement")
    if "critx-regen" not in packages and not any(
            p == "glossary.json" or p.startswith(("docs/", "examples/projects/", "ci/manual-browser.mjs"))
            for p in workflow):
        yield ("manual", "chromium-firefox")


def gate_files(source, unit, root, cfg, plan, jobs, api):
    label = unit[0]
    commands = unit
    files = []
    seconds, memory = cfg["seconds"], cfg["memory_mib"]
    if label.startswith("kani-wire-"):
        stem = label.removeprefix("kani-wire-")
        seconds, memory = jobs[stem]
        files.extend([f"kani-wire/log/{stem}.json", f"kani-wire/log/{stem}.log"])
    elif label == "lean-build":
        require(0 < (source / "cases.tsv").stat().st_size <= MAX_FILE, "invalid Lean cases")
        files.append("cases.tsv")
    elif label == "manual":
        for engine in ("chromium", "firefox"):
            captures = [f"captures/{engine}/{key}" for key, _ in tree(source / "captures" / engine)]
            require(captures, f"missing {engine} captures")
            files.extend(captures)
    elif label in ("inspector", "host-theme-argent"):
        if label == "inspector":
            commands = INSPECTOR_COMMANDS
            manifest = "inspector-packages.json"
            expected = {p.name for p in inspector_archives(Path(), cfg)}
        else:
            manifest = "argent-theme-packages.json"
            expected = {"dark/vscodium.json", "light/vscodium.json"}
        receipts = load_json(source / manifest)
        require(isinstance(receipts, dict) and set(receipts) == expected
                and all(re.fullmatch(r"[a-f0-9]{64}", v) for v in receipts.values()),
                f"invalid {manifest}")
        files.append(manifest)
    elif label == "fuzz":
        targets = fuzz_targets(root / WORKFLOW)
        for target in targets:
            result = f"fuzz-{target}.json"
            check_fuzz_result(source / result, target, plan)
            files.append(result)
        commands = [p.name.removesuffix(".guard.json") for p in source.glob("fuzz-*.guard.json")]
        # Metadata, build, then one guarded invocation per target per 1200-second session.
        sessions = (plan["fuzz_seconds"] + 1199) // 1200
        require(len(commands) == 2 + sessions * len(targets)
                and all(re.fullmatch(r"fuzz-[0-9a-f]{32}", c) for c in commands), "missing fuzz guards")
        seconds, memory = 3600, 8192
        files.append("fuzz.log")
    for command in commands:
        receipt = source / f"{command}.guard.json"
        require(guard_exit(api, receipt, seconds, memory) == 0, f"{command} did not pass")
        files.extend([receipt.name, api["completion_path"](receipt).name])
        if label != "fuzz":
            log = f"{command}.log"
            check_log(source / log, command, command.startswith("miri-") or command in ("add-bundle", "inspector-test"),
                      command in ("kani-protocol", "kani-regen-route"))
            files.append(log)
    if label == "inspector":
        check_vscodium(source)
    return files


def recover_gates(prev, root, output, cfg, plan, old, api, inventory):
    source = prev / "bundle" / LINUX
    if not source.is_dir():
        source = prev / LINUX / "receipts"
        inventory = None
    if (old.get("mode") != plan["mode"] or not old["stages"][LINUX].get("gates")
            or old["stages"][LINUX]["triple"] != plan["stages"][LINUX]["triple"]
            or old.get("guard_sha256") != digest(HERE.parents[1] / cfg["targets"][LINUX]["guard"])):
        return
    jobs = wire_jobs(root / "critx-foundation/crates/critx-wire/proofs/results/jobs.tsv")
    reused = plan["reused_gates"]
    for unit in gate_units(root, cfg, plan, old, jobs):
        label = unit[0]
        first = "inspector-package" if label == "inspector" else label
        if not (source / (first + ".log")).is_file():
            continue
        try:
            files = gate_files(source, unit, root, cfg, plan, jobs, api)
            # Theme rendering needs the executable, which is never carried as evidence.
            if label == "regen-cli" and "host-theme-argent" not in reused:
                unit = unit[1:]
                files = [key for key in files if not key.startswith("regen-cli.")]
            with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
                copy_receipts(files, source, Path(tmp), inventory)
                for key, path in tree(Path(tmp)):
                    (output / key).parent.mkdir(exist_ok=True, parents=True)
                    path.rename(output / key)
            reused.extend(unit)
        except (OSError, KeyError, TypeError, ValueError, RecursionError) as error:
            print(f"{label}: prior gate unusable ({error}), running again", file=sys.stderr)


def plan_resume(prev, root, run, cfg, plan):
    old = load_json(prev / "campaign.json")
    inventory = previous_inventory(prev)
    current = {}
    impact = compute_impact(prev, root, current=current)
    # A previous bootstrap built a private binary and left the runner on PATH unchanged.
    plan.update(reused_from=prev.name, repo_graph_impact=impact,
                force_runner_bootstrap=bool(old.get("force_runner_bootstrap", False) or runner_inputs_changed(impact)))
    catalog_pin = catalog_digest(root / WORKFLOW)
    api = runpy.run_path(str(HERE.parents[1] / cfg["targets"][LINUX]["guard"]))
    for name, stage in plan["stages"].items():
        require(stage["catalog_sha256"] == catalog_pin, "source catalog differs from the controller plan")
        old_stage = old["stages"].get(name)
        if not old_stage or old.get("mode") != plan["mode"]:
            continue
        output = run / name / "receipts"
        output.parent.mkdir(exist_ok=True)
        for suite in stage["suites"]:
            if suite in impact["affected_suites"] or suite not in old_stage["suites"]:
                continue
            try:
                if recover_suite(prev, name, suite, stage, old, output, cfg, api, inventory):
                    plan["reused_suites"][name].append(suite)
            except (OSError, KeyError, TypeError, ValueError, RecursionError, subprocess.SubprocessError) as error:
                print(f"{name}/{suite}: prior receipts unusable ({error}), running again", file=sys.stderr)
        stage["pending_suites"] = [s for s in stage["suites"] if s not in plan["reused_suites"][name]]
        plan["executed_suites"][name] = stage["pending_suites"]
        if name == LINUX and stage["gates"]:
            recover_gates(prev, root, output, cfg, plan, old, api, inventory)
            stage["reused_gates"] = plan["reused_gates"]
    return current


def dispatch_stage(args, name, plan, work, sha):
    if name not in active_stages(plan):
        return finish_stage(work, name, plan, sha)
    os.link(work.parent / "inputs.tgz", work / "inputs.tgz")
    if name in (LINUX, CONTAINER):
        return local_stage(name, plan, work, sha)
    evidence_sha = remote_stage(name, plan, work, sha, **ssh_options(args, name))
    if not plan["reused_suites"][name]:
        return evidence_sha
    # Keep prior receipts on the controller. A worker cannot replace one
    # of them, or change which suites were selected for this input archive.
    received = (work / "evidence.tgz").rename(work / "returned.tgz")
    incoming = work / "returned"
    unpack(received, evidence_sha, incoming)
    for path in incoming.iterdir():
        dest = work / "receipts" / path.name
        require(not dest.exists(), f"{name}: remote evidence overlaps reused receipts")
        path.rename(dest)
    return pack(work / "evidence.tgz", tree(work / "receipts"))


def campaign(args):
    cfg = read_config()
    if args.windows_user:
        cfg["targets"][WINDOWS]["user"] = args.windows_user
    require(bool(args.mac_host) == bool(args.mac_user), "supply both --mac-host and --mac-user")
    if args.mac_host:
        cfg["targets"][MAC].update(host=args.mac_host, user=args.mac_user)
    targets = cfg["targets"]
    if args.winboat_container:
        targets[WINDOWS]["container"] = args.winboat_container
    if args.windows_host_key_alias is not None:
        targets[WINDOWS]["host_key_alias"] = host_key_alias(args.windows_host_key_alias)
    if args.mac_host_key_alias is not None:
        require(args.mac_host, "--mac-host-key-alias requires --mac-host")
        targets[MAC]["host_key_alias"] = host_key_alias(args.mac_host_key_alias)
    if args.arm64_parallels:
        for name in GUESTS:
            targets[name]["via"] = targets[MAC]
    plan = make_plan(cfg, args.mode, bool(args.mac_host), parallels=args.arm64_parallels,
                     container_arm64=args.container_arm64, fuzz_seconds=args.fuzz_seconds)
    select_plan(plan, args)
    plan.update(bootstrap_remote_runner=args.bootstrap_remote_runner, manage_winboat=args.manage_winboat,
                bundle_cargo_cache=args.bundle_cargo_cache)
    if args.dry_run:
        print(json.dumps(plan, indent=2))
        return
    os.umask(0o077)
    args.root = args.root.expanduser().resolve()
    state = args.state.expanduser().absolute()
    require(not any(state.resolve().is_relative_to(args.root / name) for name in REPOS),
            "keep campaign state outside the source trees")
    with locked_state(state), contextlib.ExitStack() as boat, contextlib.ExitStack() as guests:
        run = Path(tempfile.mkdtemp(prefix=time.strftime("%Y%m%dT%H%M%SZ-", time.gmtime()), dir=state))
        print(f"Campaign state {run}", flush=True)
        current = None
        if args.resume_from is not None:
            prev = previous_run(state, run, args.resume_from)
            current = plan_resume(prev, args.root, run, cfg, plan)
        summary = dict(mode=args.mode, status="incomplete", stages={}, fuzz_seconds=plan["fuzz_seconds"],
                       fuzz_seconds_overridden=plan["fuzz_seconds_overridden"], release_authorized=False,
                       domain_acceptance=False)
        summary.update({key: plan[key] for key in ("incremental", "keep_build_cache", "selected_stages",
                        "selected_suites", "reused_from", "repo_graph_impact", "reused_suites", "reused_gates")})
        summary["executed_suites"] = {}
        write_json(run / "summary.json", summary)
        active = active_stages(plan)
        if WINDOWS in active:
            boat.enter_context(winboat(targets[WINDOWS], manage=args.manage_winboat, **ssh_options(args, WINDOWS)))
        if active.intersection(GUESTS):
            guests.enter_context(parallels(targets, enabled=True, stages=active, **ssh_options(args, MAC)))
        preflight(args, cfg, plan, run)
        plan["config"] = cfg
        write_json(run / "campaign.json", plan)
        summary.update(commits=plan["commits"], image_id=plan["image_id"])
        if args.mode == "preflight":
            summary.update(status="preflight_passed")
            write_json(run / "summary.json", summary)
            print(json.dumps(summary, indent=2))
            return
        inputs = run / "inputs.tgz"
        sha = pack(inputs, campaign_inputs(args.root, run / "campaign.json", args.bundle_cargo_cache, current))
        require(commits(args.root) == plan["commits"], "sibling commits changed during capture")
        summary.update(inputs_sha256=sha, controller_sha256=digest(Path(__file__)))
        write_json(run / "summary.json", summary)
        bundle = run / "pending"
        bundle.mkdir()
        for filename in ("campaign.json", "guard.json", "guard.json.completion.json"):
            shutil.copyfile(run / filename, bundle / filename)
        for name in plan["stages"]:
            print(f"Running {name}", flush=True)
            work = run / name
            work.mkdir(exist_ok=True)
            evidence_sha = dispatch_stage(args, name, plan, work, sha)
            if name == WINDOWS:
                boat.close()
            unpack(work / "evidence.tgz", evidence_sha, bundle / name)
            ignored = {}
            pairs = reconcile(bundle / name, name, plan, sha, ignored)
            summary["executed_suites"][name] = plan["executed_suites"][name]
            summary["stages"][name] = dict(evidence_sha256=evidence_sha, reconciled_pairs=pairs, ignored_tests=ignored,
                                           status="passed", gates=plan["stages"][name]["gates"])
            write_json(run / "summary.json", summary)
        summary["status"] = "incremental_passed" if plan["incremental"] else f"{args.mode}_passed"
        write_json(bundle / "summary.json", summary)
        inventory_sha = seal(bundle)
        bundle.rename(run / "bundle")
        summary.update(inventory_sha256=inventory_sha)
        write_json(run / "summary.json", summary)
        print(json.dumps(summary, indent=2))


def main(argv):
    if argv[:1] == ["--worker"]:
        worker(*argv[1:])
    elif argv[:1] == ["--browsers"]:
        browser_check(*argv[1:])
    elif argv[:1] == ["--guard-batch"]:
        receipt = Path(argv[2]) / f"fuzz-{uuid.uuid4().hex}.guard.json"
        guarded(Path(argv[1]), receipt, argv[3:], Path.cwd(), sys.stdout)
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--mode", choices=["preflight", "rehearsal", "release"], default="preflight")
        parser.add_argument("--fuzz-seconds", type=int, help="override seconds per fuzz target in rehearsal or release")
        parser.add_argument("--dry-run", action="store_true", help="print the catalog plan without contacting any host")
        parser.add_argument("--root", type=Path, default=HERE.parents[2], help="parent of the six worktrees")
        parser.add_argument("--state", type=Path, default=Path("~/.local/state/critx/x64-campaign"))
        parser.add_argument("--resume-from", metavar="DIR|latest", help="reuse verified unaffected results under --state")
        parser.add_argument("--keep-build-cache", action="store_true", help="retain Cargo build files per stage")
        parser.add_argument("--stages", help="comma-separated subset of planned stages")
        parser.add_argument("--suites", help="comma-separated subset of planned suites, skipping Linux gates")
        parser.add_argument("--commits", type=Path, help="expected JSON repository-to-commit map")
        parser.add_argument("--controller", default="", help="Optional expected short hostname of the CachyOS controller")
        parser.add_argument("--manage-winboat", action="store_true", help="Start a stopped WinBoat and restore it after Windows x64")
        parser.add_argument("--windows-host-key-alias")
        parser.add_argument("--mac-host-key-alias")
        parser.add_argument("--arm64-parallels", action="store_true", help="Run the enrolled Linux and Windows guests through the Mac")
        parser.add_argument("--container-arm64", action="store_true", help="Also test the enrolled Linux ARM64 Podman image")
        parser.add_argument("--bootstrap-remote-runner", action="store_true", help="Build remote runners offline from the captured inputs")
        parser.add_argument("--no-bundle-cargo-cache", dest="bundle_cargo_cache", action="store_false",
                            help="use each worker's offline Cargo registry instead of bundling locked crates")
        parser.add_argument("--windows-user")
        parser.add_argument("--winboat-container")
        parser.add_argument("--winboat-storage")
        parser.add_argument("--identity", type=Path, help="private SSH key path for both the doctor and dispatch")
        for endpoint in ("windows", "mac"):
            parser.add_argument(f"--{endpoint}-identity", type=Path, help="override --identity for this endpoint")
            parser.add_argument(f"--{endpoint}-known-hosts", type=Path, help="enrolled SSH host keys for this endpoint")
        parser.add_argument("--mac-host")
        parser.add_argument("--mac-user")
        campaign(parser.parse_args(argv))


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (OSError, EOFError, ValueError, KeyError, TypeError, RecursionError, subprocess.SubprocessError,
            tarfile.TarError) as error:
        print(f"Campaign incomplete ({error})", file=sys.stderr)
        sys.exit(2)
