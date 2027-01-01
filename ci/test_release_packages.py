# SPDX-License-Identifier: SUL-1.0
"""Release contracts. Hosted and registry requests stay in the test process or on loopback."""

from contextlib import redirect_stdout
from http.server import BaseHTTPRequestHandler, HTTPServer
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
from threading import Thread
import unittest
from unittest.mock import patch

from ci import release_packages as release

VERSION = release.packages.VERSION
COMMIT = "a" * 40
COMMON = dict(version=VERSION, mode="rehearse", commit=COMMIT, workflow_sha256="b" * 64,
              correlation="c" * 64 + "-42")
NAMES = list(release.PACKAGES)
SELECTED = list(map(release.child_id, NAMES[1:3]))
KEY = release.archive_key(NAMES[1])
PUBLISH = dict(COMMON, mode="publish", expires="2099-12-31T23:59:59Z", inventory_sha256="d" * 64,
               children=",".join(SELECTED), bundle="12/34", draft="", rebuild=KEY)


def environment(ref, commit=COMMIT):
    repo = release.REPOSITORY.lower()
    return dict(GITHUB_REPOSITORY=repo, GITHUB_REF=ref, GITHUB_SHA=commit, GITHUB_WORKFLOW_SHA=commit,
                GITHUB_WORKFLOW_REF=f"{repo}/{release.WORKFLOW}@{ref}", GITHUB_EVENT_NAME="workflow_dispatch",
                GITHUB_RUN_ID="123", GITHUB_RUN_ATTEMPT="1")


class DispatchTests(unittest.TestCase):
    def test_adapter_inputs(self):
        self.assertFalse(release.parse_dispatch(dict(COMMON, rebuild=None)).children)
        dispatch = release.parse_dispatch(PUBLISH)
        self.assertEqual(dispatch.children, tuple(SELECTED))
        self.assertEqual(dispatch.rebuild, (KEY,))
        self.assertEqual(release.parse_dispatch(dict(PUBLISH, draft="56")).draft, "56")
        for bad in (dict(COMMON, mode="push"), dict(COMMON, bundle="1/2"), dict(COMMON, unexpected=""),
                    dict(COMMON, commit="short"), dict(COMMON, version="9.9.9"),
                    dict(COMMON, correlation="c" * 64 + "-0"), dict(COMMON, workflow_sha256="g" * 64),
                    dict(PUBLISH, bundle="12/0"), dict(PUBLISH, draft="12"), dict(PUBLISH, expires="tomorrow"),
                    dict(PUBLISH, children=""), dict(PUBLISH, children=",".join(reversed(SELECTED))),
                    dict(PUBLISH, children="image"), dict(PUBLISH, rebuild="../" + KEY),
                    dict(PUBLISH, rebuild=f"{KEY},{KEY}"), dict(PUBLISH, inventory_sha256=None)):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                release.parse_dispatch(bad)

    def test_context_and_deadline(self):
        rehearsal = release.parse_dispatch(COMMON)
        publish = release.parse_dispatch(PUBLISH)
        tag = environment(f"refs/tags/v{VERSION}")
        for ref in ("refs/heads/main", "refs/heads/ci/all/check"):
            release.check_run_context(rehearsal, environment(ref))
            with self.assertRaises(ValueError):
                release.check_run_context(publish, environment(ref))
        for ref in (tag["GITHUB_REF"], "refs/heads/ci/all/", "refs/heads/ci/linux/check"):
            with self.assertRaises(ValueError):
                release.check_run_context(rehearsal, environment(ref))
        release.check_run_context(publish, tag)
        for key in ("GITHUB_RUN_ATTEMPT", "GITHUB_SHA", "GITHUB_WORKFLOW_SHA", "GITHUB_EVENT_NAME",
                    "GITHUB_WORKFLOW_REF", "GITHUB_REF", "GITHUB_RUN_ID"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                release.check_run_context(publish, tag | {key: "invalid"})
        expired = release.parse_dispatch(dict(PUBLISH, expires="2000-01-01T00:00:00Z"))
        with self.assertRaisesRegex(ValueError, "expired"):
            release.check_run_context(expired, tag)

    def test_checkout_and_annotated_tag(self):
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=release.ROOT, text=True).strip()
        digest = release.sha256(subprocess.check_output(
            ["git", "cat-file", "blob", f"HEAD:{release.WORKFLOW}"], cwd=release.ROOT))
        inputs = dict(PUBLISH, commit=head, workflow_sha256=digest)
        env = environment(f"refs/tags/v{VERSION}", head)
        with patch.dict(os.environ, env, DISPATCH_INPUTS=json.dumps(inputs)):
            dispatch = release.checked_dispatch()
            os.environ["DISPATCH_INPUTS"] = json.dumps(dict(inputs, workflow_sha256="0" * 64))
            with self.assertRaisesRegex(ValueError, "digest"):
                release.checked_dispatch()
        tag = {"object": {"type": "tag", "sha": "e" * 40}}
        with patch.object(release, "github", side_effect=[tag, {"object": {"type": "commit", "sha": head}}]):
            release.check_tag(dispatch)
        with patch.object(release, "github", return_value={"object": {"type": "commit", "sha": COMMIT}}):
            with self.assertRaisesRegex(ValueError, "tag"):
                release.check_tag(dispatch)


class NativeCiTests(unittest.TestCase):
    run_ok = dict(id=10, head_sha=COMMIT, event="push", status="completed", conclusion="success")
    jobs = [dict(name=name, status="completed", conclusion="success") for name in sorted(release.PLATFORMS)]

    def test_one_run_must_pass_all_jobs(self):
        runs = [dict(self.run_ok, event="pull_request"), dict(self.run_ok, head_sha="e" * 40),
                dict(self.run_ok, status="queued"), dict(self.run_ok, conclusion="failure"),
                self.run_ok, dict(self.run_ok, id=11)]
        partial = self.jobs[:2] + [dict(self.jobs[2], conclusion="skipped")]
        with patch.object(release, "github", side_effect=[
                {"workflow_runs": runs}, {"jobs": partial}, {"jobs": self.jobs[2:]}]) as api:
            self.assertIsNone(release.native_ci(COMMIT))
            self.assertEqual(api.call_count, 3)
            self.assertIn(f"ci.yml/runs?head_sha={COMMIT}&status=completed", api.call_args_list[0].args[0])

    def test_pagination_and_bounds(self):
        page = {"workflow_runs": [dict(self.run_ok, event="pull_request")] * 100}
        with patch.object(release, "github", side_effect=[
                page, {"workflow_runs": [self.run_ok]}, {"jobs": self.jobs}]):
            self.assertEqual(release.native_ci(COMMIT), 10)
        with patch.object(release, "github", return_value=page) as api:
            self.assertIsNone(release.native_ci(COMMIT))
            self.assertEqual(api.call_count, 10)
        with patch.object(release, "github", return_value={"workflow_runs": [self.run_ok] * 101}):
            with self.assertRaises(ValueError):
                release.native_ci(COMMIT)

    def test_only_rehearsal_can_proceed_without_ci(self):
        with tempfile.TemporaryDirectory() as work, patch.object(release, "check_tag"), \
                patch.object(release, "checked_dispatch") as check, patch.object(release, "native_ci") as ci, \
                patch.dict(os.environ, GITHUB_OUTPUT=str(Path(work) / "outputs")), redirect_stdout(io.StringIO()):
            for result in (None, OSError("unavailable")):
                ci.side_effect = [result, result]
                check.return_value = release.parse_dispatch(COMMON)
                release.gate()
                check.return_value = release.parse_dispatch(PUBLISH)
                with self.assertRaises((ValueError, OSError)):
                    release.gate()
            ci.side_effect = [10]
            release.gate()
            self.assertEqual((Path(work) / "outputs").read_text(),
                             "crates=false\nrebuild_crates=false\n" * 2 + "crates=true\nrebuild_crates=true\n")


class InventoryTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.sealed = self.root / "sealed"
        self.sealed.mkdir()
        for name in NAMES:
            (self.sealed / release.archive_key(name)).write_bytes(name.encode())
        digest = release.make_inventory(self.sealed, VERSION, COMMIT, release.REPOSITORY, [KEY])
        self.raw = (self.sealed / release.INVENTORY).read_bytes()
        self.dispatch = release.parse_dispatch(dict(PUBLISH, inventory_sha256=digest))

    def test_exact_bytes_repository_and_coverage(self):
        with patch.dict(os.environ, GITHUB_REPOSITORY=release.REPOSITORY.lower()):
            self.assertEqual(release.load_sealed(self.sealed, self.dispatch)[KEY], NAMES[1].encode())
        with patch.dict(os.environ, GITHUB_REPOSITORY="another/repo"), self.assertRaises(ValueError):
            release.load_inventory(self.raw, self.dispatch)
        for bad in (self.raw + b"\n", self.raw.replace(b'"files":', b'"files":[], "files":'),
                    b" " * (release.MAX_INVENTORY + 1)):
            with self.assertRaises(ValueError):
                release.load_inventory(bad, self.dispatch)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            release.load_inventory(self.raw.replace(b'"files":', b'"files":[], "files":'))
        for field in (dict(rebuild=""), dict(commit="0" * 40)):
            with self.assertRaises(ValueError):
                release.load_inventory(self.raw, release.parse_dispatch(
                    dict(PUBLISH, inventory_sha256=self.dispatch.inventory_sha256, **field)))

    def test_inventory_refuses_ambiguous_destinations(self):
        for mutate in (lambda d: d.update(extra=True), lambda d: d["children"].reverse(),
                       lambda d: d["children"][0].update(cksum="f" * 64),
                       lambda d: d["files"][0].update(key="../x"), lambda d: d["files"][0].update(length=True),
                       lambda d: d["files"][0].update(reproducible=1), lambda d: d["children"].pop(),
                       lambda d: d["files"].append(d["files"][0])):
            doc = json.loads(self.raw)
            mutate(doc)
            with self.assertRaises(ValueError):
                release.load_inventory(json.dumps(doc).encode())

    def test_bundle_requires_unpublished_draft_and_every_asset(self):
        data = {34: self.raw, **{i: n.encode() for i, n in enumerate(NAMES, 35)}}
        keys = [release.INVENTORY, *map(release.archive_key, NAMES)]
        assets = [dict(id=i, name=key, size=len(data[i]), state="uploaded") for i, key in enumerate(keys, 34)]
        draft = dict(id=12, draft=True, tag_name="transfer-1")

        def api(path, **kwargs):
            if path == "releases/12":
                return draft
            if path == "releases/12/assets?per_page=100":
                return assets
            return data[int(path.split("/")[-1])]

        with patch.object(release, "checked_dispatch", return_value=self.dispatch), \
                patch.object(release, "check_tag"), patch.object(release, "github", side_effect=api):
            release.fetch_bundle(self.root / "verified")
            self.assertEqual((self.root / "verified" / KEY).read_bytes(), NAMES[1].encode())
            draft["draft"] = False
            with self.assertRaises(ValueError):
                release.fetch_bundle(self.root / "published")
            draft["draft"] = True
            data[35] = b"x" * len(data[35])
            with self.assertRaises(ValueError):
                release.fetch_bundle(self.root / "changed")
            assets.pop()
            with self.assertRaises(ValueError):
                release.fetch_bundle(self.root / "partial")

    def test_compare_requested_rebuild_and_recheck_all_transferred_bytes(self):
        rebuilt = self.root / "rebuilt"
        rebuilt.mkdir()
        shutil.copyfile(self.sealed / KEY, rebuilt / KEY)
        with patch.object(release, "checked_dispatch", return_value=self.dispatch):
            release.compare_rebuild(self.sealed, rebuilt)
            (rebuilt / KEY).write_bytes(b"other")
            with self.assertRaisesRegex(ValueError, "rebuilt"):
                release.compare_rebuild(self.sealed, rebuilt)
            (self.sealed / release.archive_key(NAMES[-1])).write_bytes(b"other")
            with self.assertRaisesRegex(ValueError, "sealed length"):
                release.compare_rebuild(self.sealed, rebuilt)


class ArchiveTests(unittest.TestCase):
    def test_registry_lock_preserves_published_dependencies(self):
        locked = release.snapshot(release.ROOT)
        self.assertEqual(release.registry_lock(), locked)
        self.assertEqual({key for key, binding in locked.items() if binding == (None, None)},
                         {(name, version) for name, (version, _) in release.PACKAGES.items()})
        for binding in ((None, None), (release.REGISTRY, "short")):
            with self.subTest(binding=binding), patch.object(release, "snapshot", return_value={
                    ("critx-wire", "0.4.0"): binding}):
                with self.assertRaisesRegex(ValueError, "crates.io checksum"):
                    release.registry_lock()

    def test_metadata_and_overlay_share_registry_dependency_semantics(self):
        with tempfile.TemporaryDirectory() as work:
            source = Path(work)
            (source / "README.md").write_text("package readme")
            manifest = source / "Cargo.toml"
            manifest.write_text("""
[package]
name = "app"
version = "1.0.0"
license = "MIT"
description = "Application"
homepage = "https://example.test/"
repository = "https://example.test/src"
readme = "README.md"
[features]
extra = ["dep:renamed"]
[dependencies]
renamed = { version = "=1.2.3-critx.1", package = "fork", optional = true, default-features = false }
[build-dependencies]
build = "1.3"
[target.'cfg(unix)'.dev-dependencies]
test = { version = "2", features = ["derive"] }
""")
            meta = release.metadata(source)
            self.assertEqual(meta["readme"], "package readme")
            normal, build, dev = meta["deps"]
            self.assertEqual((normal["name"], normal["explicit_name_in_toml"]), ("fork", "renamed"))
            self.assertEqual((build["kind"], build["version_req"]), ("build", "^1.3"))
            self.assertEqual((dev["target"], dev["kind"], dev["features"]), ("cfg(unix)", "dev", ["derive"]))
            row = release.index_line(meta, release.sha256(b"bytes"))
            release.overlay_add(source, row, b"bytes")
            self.assertEqual(json.loads((source / "index/3/a/app").read_bytes()), row)
            self.assertEqual(row["features2"], {"extra": ["dep:renamed"]})
            self.assertEqual((source / "app-1.0.0.crate").read_bytes(), b"bytes")
            dep = row["deps"][0]
            self.assertEqual((dep["name"], dep["package"], dep["req"]), ("renamed", "fork", "=1.2.3-critx.1"))
            self.assertTrue(dep["optional"])
            self.assertFalse(dep["default_features"])
            manifest.write_text(manifest.read_text().replace('package = "fork"', 'path = "../fork"'))
            with self.assertRaisesRegex(ValueError, "crates.io"):
                release.metadata(source)

    def test_overlay_checks_cache_against_lock_and_index(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            index = root / "registry/index/index.crates.io-xyz/.cache/3/d"
            cache = root / "registry/cache/index.crates.io-xyz"
            index.mkdir(parents=True)
            cache.mkdir(parents=True)
            checksum = release.sha256(b"locked")
            row = json.dumps(dict(name="dep", vers="1.0.0", cksum=checksum)).encode()
            (index / "dep").write_bytes(b"\x03\x02\0\0\0etag\x001.0.0\0" + row + b"\0")
            lock = {("dep", "1.0.0"): (release.REGISTRY, checksum)}
            archive = cache / "dep-1.0.0.crate"
            archive.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "disagree"):
                release.populate(root, root / "overlay", lock)
            archive.write_bytes(b"locked")
            release.populate(root, root / "overlay", lock)
            config = release.tomllib.loads((root / "config.toml").read_text())
            self.assertTrue(config["net"]["offline"])
            self.assertEqual(config["source"]["crates-io"]["replace-with"], "sealed")
            self.assertEqual(config["source"]["sealed"]["local-registry"], str(root / "overlay"))


TOKEN = "fixture-secret-registry"
OWNER = "fixture-owner"


class MockRegistry(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, data):
        if not isinstance(data, bytes):
            data = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        if status == 429:
            self.send_header("Retry-After", "2")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        registry = self.server
        if self.headers.get("Authorization"):
            return self.reply(403, {})
        for name, data in registry.crates.items():
            version, _ = release.PACKAGES[name]
            checksum = release.sha256(data)
            if self.path == f"/api/v1/crates/{name}/owners":
                return self.reply(200, {"users": [{"login": registry.owner}]})
            if self.path == f"/api/v1/crates/{name}":
                entry = dict(crate=name, num=version, yanked=False, checksum=registry.api_checksum or checksum)
                return self.reply(200, dict(crate=dict(id=name), versions=[entry]))
            if self.path == f"/index/{release.index_path(name)}" and not registry.hide_index:
                return self.reply(200, dict(name=name, vers=version, yanked=False, cksum=checksum))
            if self.path == f"/crates/{name}/{release.archive_key(name)}":
                return self.reply(200, registry.download or data)
        self.reply(404, {})

    def do_PUT(self):
        if self.path != "/api/v1/crates/new" or self.headers.get("Authorization") != TOKEN:
            return self.reply(403, {})
        body = self.rfile.read(int(self.headers["Content-Length"]))
        end = 4 + int.from_bytes(body[:4], "little")
        meta = json.loads(body[4:end])
        data = body[end + 4:]
        if len(data) != int.from_bytes(body[end:end + 4], "little"):
            return self.reply(400, {})
        name = meta["name"]
        registry = self.server
        registry.puts.append((name, data))
        status = registry.replies.pop(0) if registry.replies else 200
        if status in (200, 503):
            registry.crates[name] = data
            return self.reply(status, {"ok": True})
        self.reply(status, {"errors": [{"detail": "denied " + TOKEN}]})


class RegistryTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.stage, self.sealed = root / "stage", root / "sealed"
        self.sealed.mkdir()
        catalog = {name: release.PACKAGES[name] for name in NAMES[:3]}
        self.enterContext(patch.object(release, "PACKAGES", catalog))
        self.data = {n: self.archive(n) for n in catalog}
        self.inventory = self.sealed / release.INVENTORY
        self.head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=release.ROOT, text=True).strip()
        workflow = subprocess.check_output(["git", "cat-file", "blob", f"HEAD:{release.WORKFLOW}"], cwd=release.ROOT)
        digest = release.make_inventory(self.sealed, VERSION, self.head, release.REPOSITORY, [])
        inputs = dict(PUBLISH, commit=self.head, workflow_sha256=release.sha256(workflow),
                      inventory_sha256=digest, rebuild="")
        env = environment(f"refs/tags/v{VERSION}", self.head)
        self.enterContext(patch.dict(os.environ, env, DISPATCH_INPUTS=json.dumps(inputs), NO_PROXY="127.0.0.1",
                                     CRATES_IO_OWNER=OWNER, CRATES_IO_TOKEN=TOKEN))
        self.enterContext(patch.object(release, "github", return_value={"object": {"type": "commit", "sha": self.head}}))
        self.enterContext(patch.object(release.packages, "stage_tree",
                                      side_effect=lambda _, dst: shutil.copytree(self.stage, dst)))
        self.enterContext(patch.object(release, "registry_lock", side_effect=lambda: {
            (name, version): (None, None) for name, (version, _) in catalog.items()}))
        self.server = server = HTTPServer(("127.0.0.1", 0), MockRegistry)
        self.addCleanup(server.server_close)
        server.crates, server.puts, server.replies = {}, [], []
        server.owner, server.hide_index, server.api_checksum, server.download = OWNER, False, None, None
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01})
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        base = f"http://127.0.0.1:{server.server_port}"
        self.enterContext(patch.multiple(release, API=base + "/api/v1", INDEX=base + "/index", STATIC=base + "/crates"))
        self.log = self.enterContext(redirect_stdout(io.StringIO()))

    def archive(self, name):
        version, directory = release.PACKAGES[name]
        crate = self.stage / directory
        (crate / "src").mkdir(parents=True)
        vendor = name == release.VENDOR
        repo = "https://github.com/microsoft/duroxide-pg" if vendor else release.packages.REPOSITORY
        manifest = f"""[package]
name = "{name}"
version = "{version}"
description = "Fixture"
readme = "README.md"
license = "{"MIT" if vendor else "SUL-1.0"}"
repository = "{repo}"
homepage = "{release.packages.HOMEPAGE}"
publish = ["crates-io"]
"""
        files = {"Cargo.toml": manifest, "Cargo.toml.orig": manifest,
                 "Cargo.lock": f'[[package]]\nname = "{name}"\nversion = "{version}"\n',
                 "src/lib.rs": "", "README.md": "fixture", "LICENSE": "fixture"}
        path = self.sealed / release.archive_key(name)
        with tarfile.open(path, "w:gz") as archive:
            for key, text in files.items():
                (crate / key).write_text(text)
                archive.add(crate / key, arcname=f"{name}-{version}/{key}")
        return path.read_bytes()

    def test_preflight_sealed_put_retry_confirm_and_settle(self):
        self.assertEqual(list(release.settle(self.inventory, ",".join(SELECTED)).values()), ["open", "open"])
        release.preflight(self.sealed)
        self.assertIn("not written yet", self.log.getvalue())
        self.assertFalse(self.server.puts)
        self.server.replies = [429, 200, 503]  # The last reply is ambiguous, but the bytes arrived.
        with patch.object(release.time, "sleep") as sleep:
            release.publish_crates(self.sealed)
        sleep.assert_called_once_with(3)
        self.assertEqual(self.server.puts, [(n, self.data[n]) for n in (NAMES[1], NAMES[1], NAMES[2])])
        markers = [line.split()[0] for line in self.log.getvalue().splitlines() if COMMON["correlation"] in line]
        self.assertEqual(markers, "BEGIN START SEND SEND END START SEND END FINISH".split())
        self.assertNotIn(TOKEN, self.log.getvalue())
        self.assertEqual(list(release.settle(self.inventory, "").values()), ["open", "applied", "applied"])
        release.preflight(self.sealed)
        self.assertIn("already written", self.log.getvalue())
        release.publish_crates(self.sealed)
        self.assertEqual(len(self.server.puts), 3)
        self.assertIn("already-present-identical", self.log.getvalue())

    def test_owner_index_api_and_download_disagreements_hold(self):
        name = NAMES[1]
        self.server.crates[name] = self.data[name]
        for attr, bad in [("owner", "different"), ("hide_index", True), ("api_checksum", "0" * 64),
                          ("download", b"changed")]:
            with self.subTest(attr=attr), patch.object(self.server, attr, bad):
                with self.assertRaises(ValueError):
                    release.preflight(self.sealed)
                self.assertEqual(release.settle(self.inventory, SELECTED[0])[SELECTED[0]], "held")
        self.server.crates[name] = b"different archive"
        with self.assertRaisesRegex(ValueError, "checksum"):
            release.publish_crates(self.sealed)
        self.assertFalse(self.server.puts)

    def test_refusal_stops_later_children_and_redacts_secrets(self):
        self.server.replies = [403]
        with self.assertRaises(release.Refused):
            release.publish_crates(self.sealed)
        log = self.log.getvalue()
        self.assertIn("refused", log)
        self.assertIn("crates stopped", log)
        self.assertNotIn(TOKEN, log)
        self.assertEqual(len(self.server.puts), 1)
        with patch.dict(os.environ, GH_TOKEN="test-gh-token"):
            self.assertEqual(release.redact(f"{TOKEN}\ntest-gh-token"), "*** ***")
        with patch.dict(os.environ, CRATES_IO_TOKEN=TOKEN + "\n"), self.assertRaises(ValueError):
            release.publish_crates(self.sealed)

    def test_expiry_is_checked_immediately_before_the_put(self):
        with patch.object(release, "check_expiry", side_effect=[None, None, ValueError("expired")]):
            with self.assertRaisesRegex(ValueError, "expired"):
                release.publish_crates(self.sealed)
        self.assertFalse(self.server.puts)

    def test_changed_unselected_file_blocks_every_upload(self):
        (self.sealed / release.archive_key(release.VENDOR)).write_bytes(b"bad")
        with self.assertRaisesRegex(ValueError, "sealed length"):
            release.publish_crates(self.sealed)
        self.assertFalse(self.server.puts)

    def test_only_a_served_vendor_can_be_omitted(self):
        self.inventory.unlink()
        (self.sealed / release.archive_key(release.VENDOR)).unlink()
        digest = release.make_inventory(self.sealed, VERSION, self.head, release.REPOSITORY, [])
        inputs = json.loads(os.environ["DISPATCH_INPUTS"])
        inputs["inventory_sha256"] = digest
        os.environ["DISPATCH_INPUTS"] = json.dumps(inputs)
        with self.assertRaisesRegex(ValueError, "missing sealed or published"):
            release.preflight(self.sealed)
        self.server.crates[release.VENDOR] = self.data[release.VENDOR]
        release.preflight(self.sealed)
        self.server.download = b"changed"
        with self.assertRaisesRegex(ValueError, "index checksum"):
            release.preflight(self.sealed)
        self.assertFalse(self.server.puts)
