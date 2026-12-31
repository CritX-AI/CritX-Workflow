#!/usr/bin/env python3
# SPDX-License-Identifier: SUL-1.0
"""Rehearse Workflow crates or publish selected archives from a sealed transfer."""

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
import hashlib
import http.client
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import tomllib
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

if __package__:
    from . import check_packages as packages
else:
    import check_packages as packages

ROOT, PACKAGES, VENDOR = packages.ROOT, packages.PACKAGES, packages.VENDOR
REPOSITORY = packages.REPOSITORY.removeprefix("https://github.com/")
WORKFLOW = ".github/workflows/release.yml"
FORMAT = "regen.release-inventory/1"
INVENTORY = "inventory.json"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
INDEX = "https://index.crates.io"
API = "https://crates.io/api/v1"
STATIC = "https://static.crates.io/crates"
MAX_INVENTORY = 1024 * 1024
MAX_INDEX = 4 * 1024 * 1024
MAX_API = 16 * 1024 * 1024
SHA256 = re.compile("[0-9a-f]{64}")
COMMIT = re.compile("[0-9a-f]{40}")
REPO = re.compile("[A-Za-z0-9-]+/[A-Za-z0-9._-]+")
PLATFORMS = {"x86_64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-pc-windows-msvc"}


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def read_bounded(stream, limit):
    data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"input exceeds {limit} bytes")
    return data


def read_file(path, limit=packages.MAX_ARCHIVE - 1):
    with path.open("rb") as stream:
        return read_bounded(stream, limit)


def strict_json(data):
    def unique(pairs):
        result = dict(pairs)
        if len(result) != len(pairs):
            raise ValueError("duplicate JSON field")
        return result

    def invalid(_):
        raise ValueError("invalid JSON number")

    return json.loads(data.decode("utf-8"), object_pairs_hook=unique, parse_constant=invalid)


def get(url, limit, *, github=False, asset=False, missing=False):
    request = Request(url, headers={"User-Agent": f"critx-workflow release ({packages.REPOSITORY})"})
    if github:
        # Asset downloads can redirect to a signed URL. Only the API sees the token.
        request.add_unredirected_header("Authorization", "Bearer " + os.environ["GH_TOKEN"])
        request.add_header("Accept", "application/octet-stream" if asset else "application/vnd.github+json")
    try:
        with urlopen(request, timeout=30) as response:
            if response.status != 200:
                raise ValueError(f"unexpected HTTP status {response.status}")
            data = read_bounded(response, limit)
            length = response.getheader("Content-Length")
            if length is not None and int(length) != len(data):
                raise ValueError("incomplete HTTP response")
            return data
    except HTTPError as error:
        error.close()
        if missing and error.code == 404:
            return None
        raise ValueError(f"HTTP {error.code} reading release data") from None


def github(path, *, limit=MAX_API, asset=False):
    repo = os.environ["GITHUB_REPOSITORY"]
    base = os.environ.get("GITHUB_API_URL", "https://api.github.com")
    data = get(f"{base}/repos/{repo}/{path}", limit, github=True, asset=asset)
    return data if asset else strict_json(data)


def archive_key(name):
    return f"{name}-{PACKAGES[name][0]}.crate"


def child_id(name):
    return f"crate:{name}@{PACKAGES[name][0]}"


@dataclass(frozen=True)
class Dispatch:
    version: str
    mode: str
    correlation: str
    commit: str
    workflow_sha256: str
    inventory_sha256: str = ""
    expires: datetime | None = None
    children: tuple = ()
    bundle: str = ""
    draft: str = ""
    rebuild: tuple = ()


def parse_dispatch(inputs):
    required = {"version", "mode", "correlation", "commit", "workflow_sha256"}
    optional = {"inventory_sha256", "expires", "children", "bundle", "draft", "rebuild"}
    if not isinstance(inputs, dict) or not required <= inputs.keys() <= required | optional:
        raise ValueError("unexpected or missing release dispatch fields")
    # GitHub can omit an optional string or send null for an unset value.
    fields = {k: "" if v is None and k in optional else v for k, v in inputs.items()}
    if not all(isinstance(v, str) for v in fields.values()):
        raise ValueError("dispatch inputs must be strings")
    if (fields["version"] != packages.VERSION or not COMMIT.fullmatch(fields["commit"])
            or not SHA256.fullmatch(fields["workflow_sha256"])
            or not re.fullmatch("[0-9a-f]{64}-[1-9][0-9]{0,19}", fields["correlation"])):
        raise ValueError("check the workspace version, commit, workflow SHA-256 and claim correlation")
    common = {k: fields[k] for k in required}
    if fields["mode"] == "rehearse":
        if any(fields.get(k) for k in optional):
            raise ValueError("remove publish inputs from the rehearsal")
        return Dispatch(**common)

    identifier = "[1-9][0-9]{0,19}"
    draft, bundle = fields.get("draft", ""), fields.get("bundle", "")
    if (fields["mode"] != "publish" or not SHA256.fullmatch(fields.get("inventory_sha256", ""))
            or not re.fullmatch(f"{identifier}/{identifier}", bundle)
            or draft and (not re.fullmatch(identifier, draft) or draft == bundle.split("/")[0])):
        raise ValueError("publish requires an inventory digest and a distinct draft/asset locator")
    expires = fields.get("expires", "")
    if not re.fullmatch("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z", expires):
        raise ValueError("give the publish deadline in UTC to the second")
    children = tuple(fields.get("children", "").split(","))
    if children != tuple(child_id(n) for n in PACKAGES if child_id(n) in children):
        raise ValueError("select crate children once each in dependency order")
    rebuild = tuple(fields["rebuild"].split(",")) if fields.get("rebuild") else ()
    if len(set(rebuild)) != len(rebuild) or set(rebuild) - set(map(archive_key, PACKAGES)):
        raise ValueError("select only unique Workflow .crate filenames for rebuild")
    return Dispatch(**common, inventory_sha256=fields["inventory_sha256"], children=children,
                    bundle=bundle, draft=draft, rebuild=rebuild, expires=datetime.fromisoformat(expires))


def check_expiry(dispatch):
    if dispatch.mode == "publish" and datetime.now(timezone.utc) >= dispatch.expires:
        raise ValueError("publication expired, settle the destinations")


def check_run_context(dispatch, env):
    ref = env.get("GITHUB_REF", "")
    repo = env.get("GITHUB_REPOSITORY", "")
    if (env.get("GITHUB_EVENT_NAME") != "workflow_dispatch" or not REPO.fullmatch(repo)
            or not re.fullmatch("[1-9][0-9]{0,19}", env.get("GITHUB_RUN_ID", ""))
            or env.get("GITHUB_WORKFLOW_REF") != f"{repo}/{WORKFLOW}@{ref}"
            or any(env.get(k) != dispatch.commit for k in ("GITHUB_SHA", "GITHUB_WORKFLOW_SHA"))):
        raise ValueError("dispatch the checked release workflow at its exact commit")
    if dispatch.mode == "rehearse":
        if ref != "refs/heads/main" and not re.fullmatch(r"refs/heads/ci/all/.+", ref):
            raise ValueError("rehearse on main or a ci/all/ branch")
    elif ref != f"refs/tags/v{dispatch.version}" or env.get("GITHUB_RUN_ATTEMPT") != "1":
        raise ValueError("publish only on the matching tag in the original run")
    check_expiry(dispatch)


def check_tag(dispatch):
    target = github(f"git/ref/tags/v{dispatch.version}")["object"]
    for _ in range(5):
        if target["type"] == "commit" and target["sha"] == dispatch.commit:
            return
        if target["type"] != "tag" or not COMMIT.fullmatch(target["sha"]):
            break
        target = github(f"git/tags/{target['sha']}")["object"]
    raise ValueError("the remote release tag does not resolve to the checked commit")


def checked_dispatch(*, publishing=True):
    data = os.environ["DISPATCH_INPUTS"].encode()
    if len(data) > 65536:
        raise ValueError("release inputs exceed 65536 bytes")
    dispatch = parse_dispatch(strict_json(data))
    check_run_context(dispatch, os.environ)
    if publishing and dispatch.mode != "publish":
        raise ValueError("this command requires a publish dispatch")
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    if head != dispatch.commit:
        raise ValueError("check out the dispatched commit")
    blob = subprocess.check_output(["git", "cat-file", "blob", f"HEAD:{WORKFLOW}"], cwd=ROOT)
    if sha256(blob) != dispatch.workflow_sha256:
        raise ValueError("release workflow digest differs at the checked commit")
    return dispatch


def ci_page(path, key):
    rows = github("actions/" + path)[key]
    if not isinstance(rows, list) or len(rows) > 100 or not all(isinstance(r, dict) for r in rows):
        raise ValueError(f"invalid ci.yml {key} page")
    return rows


def native_ci(commit):
    """CX-TEST-CI-ENV requires all three successful jobs in one standalone run."""
    for page in range(1, 11):
        runs = ci_page(f"workflows/ci.yml/runs?head_sha={commit}&status=completed&per_page=100&page={page}",
                       "workflow_runs")
        for run in runs:
            event, run_id = run.get("event"), run.get("id")
            if (run.get("head_sha") != commit or not isinstance(event, str) or not event.strip()
                    or event == "pull_request" or run.get("status") != "completed"
                    or run.get("conclusion") != "success" or type(run_id) is not int or not 0 < run_id < 2**64):
                continue
            jobs = ci_page(f"runs/{run_id}/jobs?per_page=100", "jobs")
            passed = {job.get("name") for job in jobs
                      if job.get("status") == "completed" and job.get("conclusion") == "success"}
            if PLATFORMS <= passed:
                return run_id
        if len(runs) < 100:
            break
    return None


def gate():
    dispatch = checked_dispatch(publishing=False)
    if dispatch.mode == "publish":
        check_tag(dispatch)
    try:
        run = native_ci(dispatch.commit)
    except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError, RecursionError):
        if dispatch.mode == "publish":
            raise
        print("ci.yml status unavailable. Rehearsal can run in parallel.")
    else:
        if run:
            print(f"ci.yml run {run} passed Linux, macOS and Windows at {dispatch.commit}.")
        elif dispatch.mode == "publish":
            raise ValueError("CX-TEST-CI-ENV requires one successful standalone ci.yml run on all three platforms")
        else:
            print("No completed full-matrix ci.yml success yet. Rehearsal can run in parallel.")
    check_expiry(dispatch)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        print("crates=" + str(bool(dispatch.children)).lower(), file=out)
        print("rebuild_crates=" + str(bool(dispatch.rebuild)).lower(), file=out)


# Crate subset of regen.release-inventory/1. Filenames and order come from the
# checked workspace. Only the exact published fork may be omitted from a seal.
def crate_child(name, digest):
    return dict(id=child_id(name), kind="crate", name=name, version=PACKAGES[name][0],
                file=archive_key(name), cksum=digest)


def load_inventory(raw, dispatch=None):
    if len(raw) > MAX_INVENTORY or dispatch and sha256(raw) != dispatch.inventory_sha256:
        raise ValueError("inventory size or SHA-256 differs from the seal")
    doc = strict_json(raw)
    if (not isinstance(doc, dict)
            or set(doc) != {"format", "repository", "version", "commit", "files", "children"}
            or doc["format"] != FORMAT or doc["version"] != packages.VERSION
            or not isinstance(doc["repository"], str) or not REPO.fullmatch(doc["repository"])
            or not isinstance(doc["commit"], str) or not COMMIT.fullmatch(doc["commit"])):
        raise ValueError("invalid Workflow release inventory")
    repo = os.environ.get("GITHUB_REPOSITORY", doc["repository"])
    if repo.lower() != doc["repository"].lower() or dispatch and doc["commit"] != dispatch.commit:
        raise ValueError("inventory repository or commit differs from the dispatch")
    if not isinstance(doc["files"], list) or not 1 <= len(doc["files"]) <= len(PACKAGES):
        raise ValueError("expected one inventory file per sealed crate")
    files = {}
    for entry in doc["files"]:
        if (not isinstance(entry, dict)
                or set(entry) - {"reproducible"} != {"key", "length", "sha256"}
                or type(entry.get("reproducible", False)) is not bool
                or type(entry["length"]) is not int or not 0 < entry["length"] < packages.MAX_ARCHIVE
                or not isinstance(entry["sha256"], str) or not SHA256.fullmatch(entry["sha256"])
                or not isinstance(entry["key"], str) or entry["key"] in files):
            raise ValueError("invalid or duplicate inventory file")
        files[entry["key"]] = entry
    expected = [n for n in PACKAGES if n != VENDOR or archive_key(n) in files]
    if set(files) != set(map(archive_key, expected)) or doc["children"] != [
            crate_child(n, files[archive_key(n)]["sha256"]) for n in expected]:
        raise ValueError("inventory must bind each Workflow crate once in dependency order")
    if dispatch:
        if tuple(child_id(n) for n in expected if child_id(n) in dispatch.children) != dispatch.children:
            raise ValueError("selected children differ from the sealed inventory")
        required = {key for key, entry in files.items() if entry.get("reproducible")}
        if not required <= set(dispatch.rebuild) <= files.keys():
            raise ValueError("rebuild must include all required comparisons and only sealed crates")
    return files


def make_inventory(directory, version, commit, repository, reproducible):
    names = [n for n in PACKAGES if n != VENDOR or (directory / archive_key(n)).exists()]
    keys = set(map(archive_key, names))
    if (len(set(reproducible)) != len(reproducible) or set(reproducible) - keys
            or {p.name for p in directory.iterdir()} != keys):
        raise ValueError("use a directory of sealed crates and unique reproducible keys")
    files, children = [], []
    for name in names:
        key = archive_key(name)
        data = read_file(directory / key)
        digest = sha256(data)
        files.append(dict(key=key, length=len(data), sha256=digest, reproducible=key in reproducible))
        children.append(crate_child(name, digest))
    doc = dict(format=FORMAT, repository=repository, version=version, commit=commit,
               files=files, children=children)
    raw = (json.dumps(doc, sort_keys=True, indent=2) + "\n").encode()
    load_inventory(raw)
    (directory / INVENTORY).write_bytes(raw)
    return sha256(raw)


def check_bytes(entry, data):
    if len(data) != entry["length"] or sha256(data) != entry["sha256"]:
        raise ValueError(f"{entry['key']} differs from its sealed length or SHA-256")
    return data


def fetch_bundle(output):
    dispatch = checked_dispatch()
    check_tag(dispatch)
    release, asset_id = dispatch.bundle.split("/")
    draft = github(f"releases/{release}")
    if (type(draft.get("id")) is not int or draft["id"] != int(release) or draft.get("draft") is not True
            or not isinstance(draft.get("tag_name"), str) or draft["tag_name"] in ("", f"v{dispatch.version}")):
        raise ValueError("bundle must be a separate unpublished transfer draft")
    assets = github(f"releases/{release}/assets?per_page=100")
    if (not isinstance(assets, list) or not 1 < len(assets) <= len(PACKAGES) + 1
            or any(type(a["id"]) is not int or a["id"] <= 0 for a in assets)
            or len({a["id"] for a in assets}) != len(assets)):
        raise ValueError("invalid transfer asset list")
    by_name = {a["name"]: a for a in assets}
    if len(by_name) != len(assets) or by_name.get(INVENTORY, {}).get("id") != int(asset_id):
        raise ValueError("transfer must identify a unique inventory asset")

    def download(key, digest, limit):
        asset = by_name[key]
        if (asset.get("state") != "uploaded" or type(asset["size"]) is not int
                or not 0 < asset["size"] <= limit or asset.get("digest") not in (None, f"sha256:{digest}")):
            raise ValueError(f"invalid transfer metadata for {key}")
        data = github(f"releases/assets/{asset['id']}", limit=limit, asset=True)
        return check_bytes(dict(key=key, length=asset["size"], sha256=digest), data)

    raw = download(INVENTORY, dispatch.inventory_sha256, MAX_INVENTORY)
    files = load_inventory(raw, dispatch)
    if set(by_name) != files.keys() | {INVENTORY}:
        raise ValueError("transfer assets differ from the sealed inventory")
    output.mkdir()
    for key, entry in files.items():
        data = download(key, entry["sha256"], entry["length"])
        (output / key).write_bytes(check_bytes(entry, data))
    (output / INVENTORY).write_bytes(raw)
    print(f"Verified {len(files)} archives against inventory {dispatch.inventory_sha256}")


def load_sealed(directory, dispatch):
    files = load_inventory(read_file(directory / INVENTORY, MAX_INVENTORY), dispatch)
    if {p.name for p in directory.iterdir()} != files.keys() | {INVENTORY}:
        raise ValueError("unexpected files in sealed handoff")
    return {key: check_bytes(entry, read_file(directory / key)) for key, entry in files.items()}


def compare_rebuild(sealed, rebuilt):
    dispatch = checked_dispatch()
    data = load_sealed(sealed, dispatch)
    for key in dispatch.rebuild:
        if read_file(rebuilt / key) != data[key]:
            raise ValueError(f"rebuilt {key} differs from the sealed archive")
        print(f"Matched {key} sha256={sha256(data[key])}")


def sparse_versions(name):
    data = get(f"{INDEX}/{index_path(name)}", MAX_INDEX, missing=True)
    if data is None:
        return None
    if not data or data.count(b"\n") > 4096:
        raise ValueError(f"empty or oversized sparse index for {name}")
    versions = {}
    for number, line in enumerate(data.splitlines(), 1):
        if number > 4096 or len(line) > 262144:
            raise ValueError(f"sparse index limit exceeded for {name}")
        row = strict_json(line)
        if (row["name"] != name or not isinstance(row["vers"], str) or not row["vers"]
                or row["vers"] in versions or not SHA256.fullmatch(row["cksum"])
                or not isinstance(row["yanked"], bool)):
            raise ValueError(f"invalid sparse index entry for {name} at line {number}")
        versions[row["vers"]] = row
    return versions


def lookup(name, version):
    row = (sparse_versions(name) or {}).get(version)
    if row and row["yanked"]:
        raise ValueError(f"{name} {version} has been yanked")
    return row and row["cksum"]


def wait_for(name, version):
    for attempt in range(36):
        if attempt:
            time.sleep(5)
        if checksum := lookup(name, version):
            return checksum
    raise TimeoutError(f"crates.io has not indexed {name} {version}")


def snapshot(directory):
    with (directory / "Cargo.lock").open("rb") as stream:
        rows = tomllib.load(stream)["package"]
    entries = {(p["name"], p["version"]): (p.get("source"), p.get("checksum")) for p in rows}
    if len(entries) != len(rows):
        raise ValueError("ambiguous package name and version in Cargo.lock")
    names = {name for name, _ in entries}
    for package in rows:
        for dependency in package.get("dependencies", []):
            name, *rest = dependency.split()
            if name not in names or rest and (name, rest[0]) not in entries:
                raise ValueError(f"missing Cargo.lock entry for {dependency}")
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


def published_fork():
    version = PACKAGES[VENDOR][0]
    checksum = lookup(VENDOR, version)
    if checksum is None:
        return None
    data = get(f"{STATIC}/{VENDOR}/{archive_key(VENDOR)}", packages.MAX_ARCHIVE - 1)
    if sha256(data) != checksum:
        raise ValueError(f"{VENDOR} download differs from its sparse index checksum")
    return data


def metadata(source):
    """Derive both wire formats from the normalized manifest Cargo put in the archive."""
    manifest = tomllib.loads((source / "Cargo.toml").read_text(encoding="utf-8"))
    package = manifest["package"]
    if package.get("readme") != "README.md":
        raise ValueError("the packaged manifest must use README.md")
    deps = []
    for target, table in [(None, manifest), *manifest.get("target", {}).items()]:
        for section, kind in (("dependencies", "normal"), ("build-dependencies", "build"),
                              ("dev-dependencies", "dev")):
            for alias, spec in table.get(section, {}).items():
                if isinstance(spec, str):
                    spec = {"version": spec}
                if set(spec) - {"version", "package", "features", "optional", "default-features"}:
                    raise ValueError(f"{alias} must resolve to a crates.io dependency")
                # Cargo expands an unqualified requirement into a caret range.
                req = spec["version"]
                if not re.fullmatch(r"[=~^]?[0-9]+(?:\.[0-9]+){0,2}(?:-[a-zA-Z0-9.-]+)?", req):
                    raise ValueError(f"unsupported requirement for {alias}")
                deps.append(dict(name=spec.get("package", alias), version_req="^" + req if req[0].isdigit() else req,
                                 features=spec.get("features", []), optional=spec.get("optional", False),
                                 default_features=spec.get("default-features", True), kind=kind, target=target,
                                 registry=None, explicit_name_in_toml=alias if "package" in spec else None))
    return dict(name=package["name"], vers=package["version"], deps=deps, features=manifest.get("features", {}),
                authors=package.get("authors", []), description=package["description"], homepage=package["homepage"],
                documentation=package.get("documentation"), repository=package["repository"], badges={},
                readme=(source / "README.md").read_text(encoding="utf-8"), readme_file=package["readme"],
                keywords=package.get("keywords", []), categories=package.get("categories", []),
                license=package["license"], license_file=package.get("license-file"),
                links=package.get("links"), rust_version=package.get("rust-version"))


def check_archive(archive, stage, locked, name, extracted):
    """Check packaged files, the local root and every upstream or previously sealed provider."""
    version, directory = PACKAGES[name]
    source, digest = packages.unpack(archive, extracted, name, stage)
    if (source / "Cargo.toml.orig").read_bytes() != (stage / directory / "Cargo.toml").read_bytes():
        raise ValueError(f"{name} source manifest differs from the checked commit")
    packaged = snapshot(source)
    if packaged.get((name, version)) != (None, None):
        raise ValueError(f"missing local package {name} {version}")
    for key, binding in packaged.items():
        if binding != locked.get(key) or (key != (name, version) and binding[0] != REGISTRY):
            raise ValueError(f"unlocked dependency {key} in {archive.name}")
    meta = metadata(source)
    if {d["name"] for d in meta["deps"]} - {n for n, _ in packaged}:
        raise ValueError(f"{name} has a manifest dependency missing from the packaged lock")
    locked[name, version] = (REGISTRY, digest)
    return meta


def index_path(name):
    name = name.lower()
    prefix = {1: "1", 2: "2", 3: f"3/{name[0]}"}.get(len(name), f"{name[:2]}/{name[2:4]}")
    return f"{prefix}/{name}"


def overlay_add(overlay, row, data):
    name, version = row["name"], row["vers"]
    index = overlay / "index" / index_path(name)
    index.parent.mkdir(parents=True, exist_ok=True)
    with (overlay / f"{name}-{version}.crate").open("xb") as archive:
        archive.write(data)
    with index.open("a", encoding="utf-8") as entries:
        print(json.dumps(row, separators=(",", ":")), file=entries)


def index_line(meta, checksum):
    deps = []
    for dep in meta["deps"]:
        item = {k: dep[k] for k in ("name", "features", "optional", "default_features", "target", "kind")}
        item["req"] = dep["version_req"]
        if alias := dep["explicit_name_in_toml"]:
            item.update(name=alias, package=dep["name"])
        deps.append(item)
    features, features2 = {}, {}
    for key, values in meta["features"].items():
        table = features2 if any(v.startswith("dep:") or "?/" in v for v in values) else features
        table[key] = values
    return dict(name=meta["name"], vers=meta["vers"], deps=deps, cksum=checksum, features=features, features2=features2,
                yanked=False, links=meta["links"], rust_version=meta["rust_version"], v=2)


def populate(home, overlay, locked):
    """Copy only the locked versions from Cargo's private sparse index and archive cache."""
    index, = (home / "registry/index").iterdir()
    cache, = (home / "registry/cache").iterdir()
    if not index.name.startswith("index.crates.io-") or index.name != cache.name:
        raise ValueError("expected one matching crates.io index and archive cache")
    for (name, version), (source, checksum) in locked.items():
        if name in PACKAGES:
            continue
        raw = read_file(index / ".cache" / index_path(name), MAX_API)
        if raw[:1] != b"\x03":
            raise ValueError("unknown Cargo sparse cache version")
        # Five header bytes, etag, then NUL-delimited version and JSON pairs.
        parts = raw[5:].split(b"\0")
        line, = (parts[i + 1] for i in range(1, len(parts) - 1, 2) if parts[i] == version.encode())
        row = strict_json(line)
        data = read_file(cache / f"{name}-{version}.crate", MAX_API)
        if (source != REGISTRY or row["name"] != name or row["vers"] != version
                or row["cksum"] != checksum or sha256(data) != checksum):
            raise ValueError(f"index, cache and lock disagree for {name} {version}")
        overlay_add(overlay, row, data)
    (home / "config.toml").write_text(
        '[source.crates-io]\nreplace-with = "sealed"\n[source.sealed]\n'
        f'local-registry = {json.dumps(str(overlay))}\n[net]\noffline = true\n', encoding="utf-8")


def cargo(cwd, home, *args):
    env = dict(os.environ, CARGO_HOME=str(home))
    subprocess.run(["cargo", *args], cwd=cwd, env=env, check=True)


def install(work, home, offline):
    """Install from the selected registry without path dependencies or workspace patches."""
    root = work / "installed"
    for name in ("critx-runners", "critx-workflow"):
        flags = ["--offline"] if offline else []
        if name == "critx-workflow":
            flags += ["--features", "mcp"]
        cargo(work if offline else ROOT, home, "install", name, "--version", "=" + packages.VERSION, "--locked",
              *flags, "--root", root)
    for name in ("critx-workflow", "critx-workflow-mcp", "critx-runners"):
        text = subprocess.check_output([root / "bin" / name, "--version"], cwd=work, text=True).strip()
        reported = text.partition(" (")[0] if name == "critx-workflow" else text
        if reported != f"{name} {packages.VERSION}":
            raise ValueError(f"installed {name} reported an unexpected version")
        print(text, flush=True)


def package_crates(work, locked, published_vendor, install_bins, rebuild=()):
    stage, home, overlay = work / "stage", work / "cargo-home", work / "overlay"
    populate(home, overlay, locked)
    lock = (stage / "Cargo.lock").read_bytes()
    sealed = {}
    target = Path(os.environ.get("CARGO_TARGET_DIR", work / "target"))
    for name, (version, _) in PACKAGES.items():
        cargo(stage, home, "package", "--no-verify", "--offline", "--locked", "--registry", "crates-io",
              "-p", name, "--target-dir", target)
        if (stage / "Cargo.lock").read_bytes() != lock:
            raise ValueError("packaging changed the staged lock")
        key = archive_key(name)
        archive = target / "package" / key
        meta = check_archive(archive, stage, locked, name, work / "extracted")
        data = read_file(archive)
        overlay_add(overlay, index_line(meta, locked[name, version][1]), data)
        if name == VENDOR and published_vendor is not None:
            if data != published_vendor:
                raise ValueError(f"published {key} differs from the packaged fork")
            print(f"{key} already published with identical bytes")
            if key not in rebuild:
                continue
        sealed[key] = data
    if install_bins:
        install(work, home, offline=True)
    return sealed


def seal_crates(version, output, install_bins=True):
    if version != packages.VERSION:
        raise ValueError("seal the checked workspace version")
    rebuild = checked_dispatch().rebuild if not install_bins and "DISPATCH_INPUTS" in os.environ else ()
    with tempfile.TemporaryDirectory(prefix="workflow-seal-") as directory:
        work = Path(directory).resolve()
        stage, home = work / "stage", work / "cargo-home"
        packages.stage_tree(ROOT, stage)
        home.mkdir()
        (work / "rust-toolchain.toml").write_bytes((stage / "rust-toolchain.toml").read_bytes())
        # Only the temporary export resolves sibling paths to their published versions.
        locked = registry_lock()
        cargo(stage, home, "update", "--workspace")
        if snapshot(stage) != locked:
            raise ValueError("unexpected package, version, source or checksum change in Cargo.lock")
        cargo(stage, home, "fetch", "--locked")
        published = published_fork()
        sealed = package_crates(work, locked, published, install_bins, rebuild)
        output.mkdir(parents=True)
        for key, data in sealed.items():
            (output / key).write_bytes(data)
            print(f"{key} sha256={sha256(data)}")


def owner():
    login = os.environ.get("CRATES_IO_OWNER", "")
    if not re.fullmatch(r"[a-zA-Z0-9._:-]{1,200}", login):
        raise ValueError("set CRATES_IO_OWNER in the release environment")
    return login


def confirm(name, data, checksum):
    if checksum != sha256(data):
        raise ValueError(f"{name} index checksum differs from the sealed archive")
    if get(f"{STATIC}/{name}/{archive_key(name)}", packages.MAX_ARCHIVE - 1) != data:
        raise ValueError(f"{name} registry download differs from the sealed archive")


def crate_state(name, data, login):
    """Only consistent API and index absence permits a new upload."""
    version = PACKAGES[name][0]
    indexed = sparse_versions(name)
    response = get(f"{API}/crates/{name}", MAX_API, missing=True)
    if indexed is None and response is None:
        return "new"
    if indexed is None or response is None:
        raise ValueError(f"{name} API and index disagree on crate existence")
    details = strict_json(response)
    if details["crate"]["id"] != name:
        raise ValueError(f"registry returned another crate for {name}")
    if login:
        owners = strict_json(get(f"{API}/crates/{name}/owners", MAX_INVENTORY))
        if login not in {user["login"] for user in owners["users"]}:
            raise ValueError(f"CRATES_IO_OWNER does not own {name}")
    versions = details["versions"]
    if not isinstance(versions, list) or not versions or len(versions) > 4096:
        raise ValueError(f"invalid API version list for {name}")
    by_version = {v["num"]: v for v in versions}
    if (len(by_version) != len(versions) or (version in by_version) != (version in indexed)
            or not all(isinstance(v, str) and v for v in by_version)):
        raise ValueError(f"{name} API and index disagree on the version")
    if version not in indexed:
        return "absent"
    api, row = by_version[version], indexed[version]
    if (row["yanked"] or api["yanked"] is not False or api["checksum"] != row["cksum"]
            or api.get("crate") != name):
        raise ValueError(f"{name} is yanked or the API and index disagree")
    confirm(name, data, row["cksum"])
    return "present"


def checked_crates(sealed, dispatch):
    """Inspect every archive before any write, including the providers of selected crates."""
    archives = load_sealed(sealed, dispatch)
    locked = registry_lock()
    selected = {}
    with tempfile.TemporaryDirectory(prefix="workflow-read-") as directory:
        work = Path(directory)
        stage = work / "stage"
        packages.stage_tree(ROOT, stage)
        for name in PACKAGES:
            key = archive_key(name)
            data = archives.get(key)
            if name == VENDOR and data is None:
                data = published_fork()
                if data is None:
                    raise ValueError(f"missing sealed or published {key}")
            archive = work / key
            archive.write_bytes(data)
            meta = check_archive(archive, stage, locked, name, work / "extracted")
            if child_id(name) in dispatch.children:
                selected[name] = (meta, data)
    return selected


def preflight(sealed):
    dispatch = checked_dispatch()
    login = owner()
    for name, (_, data) in checked_crates(sealed, dispatch).items():
        state = crate_state(name, data, login)
        print(f"Preflight {child_id(name)}: " + ("already written" if state == "present" else "not written yet"))
    check_expiry(dispatch)


def upload_body(meta, data):
    encoded = json.dumps(meta, separators=(",", ":")).encode()
    return len(encoded).to_bytes(4, "little") + encoded + len(data).to_bytes(4, "little") + data


def put(body, token, send):
    """Transmit the prepared PUT once. Never follow a redirect with registry credentials."""
    url = urlsplit(API + "/crates/new")
    transport = http.client.HTTPSConnection if url.scheme == "https" else http.client.HTTPConnection
    connection = transport(url.hostname, url.port, timeout=60)
    try:
        connection.connect()
        connection.putrequest("PUT", url.path)
        connection.putheader("Authorization", token)
        connection.putheader("User-Agent", f"critx-workflow release ({packages.REPOSITORY})")
        connection.putheader("Content-Type", "application/octet-stream")
        connection.putheader("Content-Length", str(len(body)))
        send()
        connection.endheaders(body)
        response = connection.getresponse()
        return response.status, response.getheader("Retry-After"), read_bounded(response, MAX_INVENTORY)
    finally:
        connection.close()


def retry_delay(header, new):
    if header and len(header) <= 64:
        if re.fullmatch("[0-9]{1,6}", header):
            return int(header) + 1
        try:
            return max(1, math.ceil(parsedate_to_datetime(header).timestamp() - time.time()) + 1)
        except (ValueError, OverflowError, TypeError):
            pass
    return 605 if new else 65


class Refused(ValueError):
    """The provider refused this child or the next send would exceed its limits."""


def publish_one(dispatch, name, meta, data, login, token, emit, budget):
    body = upload_body(meta, data)
    for attempt in range(1, 7):
        state = crate_state(name, data, login)
        if state == "present":
            return "already-present-identical", budget
        check_expiry(dispatch)
        check_tag(dispatch)
        sent = False

        def send():
            nonlocal sent
            emit("SEND", child_id(name), str(attempt))
            check_expiry(dispatch)
            sent = True

        try:
            status, retry, reply = put(body, token, send)
        except (OSError, http.client.HTTPException):
            if not sent:
                raise
            # A lost reply can mean the PUT succeeded. Read back, never blindly resend.
            break
        if status == 429:
            delay = retry_delay(retry, state == "new")
            if attempt == 6 or delay > budget or time.time() + delay >= dispatch.expires.timestamp():
                raise Refused("HTTP 429 exceeds the retry budget or dispatch deadline")
            print(f"HTTP 429 for {name}, waiting {delay} seconds", flush=True)
            time.sleep(delay)
            budget -= delay
            continue
        if status < 500:
            if status != 200 or not isinstance(result := strict_json(reply), dict) or result.get("errors"):
                raise Refused(f"registry refused {name} (HTTP {status})")
        break
    checksum = wait_for(name, PACKAGES[name][0])
    confirm(name, data, checksum)
    return "applied", budget


def publish_crates(sealed):
    dispatch = checked_dispatch()
    login = owner()
    token = os.environ.get("CRATES_IO_TOKEN", "")
    if not re.fullmatch(r"[A-Za-z0-9_.~+/=-]{16,512}", token):
        raise ValueError("set a valid CRATES_IO_TOKEN in the release environment")
    selected = checked_crates(sealed, dispatch)
    run = "run=" + os.environ["GITHUB_RUN_ID"]

    def emit(marker, *fields):
        print(redact(" ".join((marker, dispatch.correlation, *fields))), flush=True)

    emit("BEGIN", "crates", run, "attempt=1", "inventory=" + dispatch.inventory_sha256,
         "children=" + ",".join(dispatch.children))
    status = "stopped"
    budget = 2 * 60 * 60  # Total rate-limit sleep across the 180-minute job.
    try:
        for name, (meta, data) in selected.items():
            emit("START", child_id(name))
            try:
                outcome, budget = publish_one(dispatch, name, meta, data, login, token, emit, budget)
            except Exception as error:
                emit("END", child_id(name), "refused" if isinstance(error, Refused) else "failed", str(error))
                raise
            emit("END", child_id(name), outcome)
        status = "completed"
    finally:
        emit("FINISH", "crates", status, run)


def settle(inventory, children):
    """Read destinations after interruption. Only identical registry bytes count as applied."""
    files = load_inventory(read_file(inventory, MAX_INVENTORY))
    names = {child_id(n): n for n in PACKAGES if archive_key(n) in files}
    wanted = children.split(",") if children else list(names)
    if len(set(wanted)) != len(wanted) or set(wanted) - names.keys():
        raise ValueError("settle only unique children of this inventory")
    verdicts = {}
    for child, name in names.items():
        if child not in wanted:
            continue
        key = archive_key(name)
        try:
            data = check_bytes(files[key], read_file(inventory.parent / key))
            state = crate_state(name, data, os.environ.get("CRATES_IO_OWNER"))
            verdict = "applied" if state == "present" else "open"
            reason = "identical bytes" if verdict == "applied" else "absent"
        except Exception as error:
            verdict, reason = "held", redact(str(error))
        verdicts[child] = verdict
        print(child, verdict, reason, sep="\t")
    return verdicts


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
            source, local_sha256 = packages.unpack(archive, Path(tmp), name, stage)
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


def redact(message):
    for key in ("CRATES_IO_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"):
        secret = os.environ.get(key)
        if secret:
            message = message.replace(secret, "***")
    return " ".join(message.split())[:1024]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("gate")
    seal = commands.add_parser("seal-crates")
    seal.add_argument("version")
    seal.add_argument("output", type=Path)
    seal.add_argument("--no-install", action="store_true", help="build only for a publish comparison")
    commands.add_parser("fetch-bundle").add_argument("output", type=Path)
    compare = commands.add_parser("compare-rebuild")
    compare.add_argument("sealed", type=Path)
    compare.add_argument("rebuilt", type=Path)
    inventory = commands.add_parser("inventory", help="write inventory.json beside the sealed archives")
    inventory.add_argument("directory", type=Path)
    inventory.add_argument("--version", required=True)
    inventory.add_argument("--commit", required=True)
    inventory.add_argument("--repository", default=REPOSITORY)
    inventory.add_argument("--reproducible", action="append", default=[], metavar="KEY")
    for action in ("preflight", "publish-crates"):
        commands.add_parser(action).add_argument("sealed", type=Path)
    commands.add_parser("install", help="verify the live registry installations")
    settling = commands.add_parser("settle", help="read the current registry destinations without writing")
    settling.add_argument("inventory", type=Path)
    settling.add_argument("--children", default="", help="comma-separated child IDs, default all")
    args = parser.parse_args()
    if args.command == "gate":
        gate()
    elif args.command == "seal-crates":
        seal_crates(args.version, args.output, not args.no_install)
    elif args.command == "fetch-bundle":
        fetch_bundle(args.output)
    elif args.command == "compare-rebuild":
        compare_rebuild(args.sealed, args.rebuilt)
    elif args.command == "preflight":
        preflight(args.sealed)
    elif args.command == "publish-crates":
        publish_crates(args.sealed)
    elif args.command == "install":
        install(Path(os.environ["RUNNER_TEMP"]), Path(os.environ["CARGO_HOME"]), offline=False)
    elif args.command == "settle":
        if "held" in settle(args.inventory, args.children).values():
            sys.exit(1)
    elif args.command == "inventory":
        print(make_inventory(args.directory, args.version, args.commit, args.repository, args.reproducible))


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        sys.exit(f"Release stopped ({type(error).__name__}) {redact(str(error))}")
