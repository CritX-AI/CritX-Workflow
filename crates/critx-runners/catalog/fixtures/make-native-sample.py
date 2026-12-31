"""Build and archive the native replay sample with fresh sender evidence and vendored sources.

The first-party sample is redistributed under SUL-1.0; the locked registry crates
retain the licenses and notices in source/vendor/ listed in the runner's NOTICE.md.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib


def archive(package, destination):
    """Write deterministic headers and single-stream XZ (liblzma preset 6)."""
    paths = sorted(package.rglob("*"), key=lambda path: path.as_posix())
    with tarfile.open(destination, "x:xz", format=tarfile.PAX_FORMAT, preset=6) as output:
        for path in (package, *paths):
            name = Path("native-sample") / path.relative_to(package)
            entry = output.gettarinfo(path, arcname=name.as_posix())
            entry.uid = entry.gid = entry.mtime = 0
            entry.uname = entry.gname = ""
            if entry.isdir():
                entry.mode = 0o755
                output.addfile(entry)
            elif entry.isfile():
                entry.mode = 0o644
                with path.open("rb") as stream:
                    output.addfile(entry, stream)
            else:
                raise SystemExit(f"Not a regular package member: {path}")


def build(root, fixture, runner):
    inputs = fixture / "native-inputs"
    tracked = subprocess.check_output(["git", "ls-files", "-z", "--", "."], cwd=inputs)
    for encoded in tracked.split(b"\0")[:-1]:
        name = Path(os.fsdecode(encoded))
        if ".dd-12" in name.parts:
            continue
        source = inputs / name
        if source.resolve() != source or not source.is_file():
            raise SystemExit(f"Not a regular tracked input: {source}")
        target = root / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    sample = root / "sample"
    config = sample / ".dd-12" / "config.toml"
    config.parent.mkdir()
    config.write_text('[patch.crates-io]\nsample-errno={path=' + json.dumps(str(root / 'sample-errno')) + '}\n')
    pin = tomllib.loads((fixture.parents[3] / "rust-toolchain.toml").read_text(encoding="utf-8"))
    subprocess.run(["cargo", "+" + pin["toolchain"]["channel"], "--config", config,
                    "vendor", "--locked", "--offline", "vendor"],
                   cwd=sample, check=True, stdout=subprocess.DEVNULL)
    run = root / "run"
    sender = subprocess.run([runner, "run", "native-sample", "--workspace", root, "--cargo-config", config, "--out", run], capture_output=True)
    detail = json.loads(sender.stdout or sender.stderr)
    rows = detail.get("detail", {}).get("attempted_stages", [])
    if [(s["stage"], s["outcome"]) for s in rows] != [(s, "completed") for s in ("build", "discover", "test")]:
        raise SystemExit(detail)
    package = root / "native-sample"
    subprocess.run([runner, "package", run / rows[-1]["run"], package], check=True)
    return package


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("destination", type=Path, help="New .tar.xz archive")
parser.add_argument("--runner", default="critx-runners")
parser.add_argument("--from-package", type=Path, help="Archive an existing package without rerunning its stages")
args = parser.parse_args()
if args.from_package:
    if not args.from_package.is_dir():
        parser.error("--from-package needs an existing package directory")
    archive(args.from_package, args.destination)
else:
    base = Path(os.environ.get("TMPDIR") or tempfile.gettempdir()).resolve(strict=True)
    for parent in (base, *base.parents):
        if any((parent / ".cargo" / name).exists() for name in ("config", "config.toml")):
            parser.error(f"select a TMPDIR without an ancestor Cargo config (current: {base})")
    with tempfile.TemporaryDirectory(dir=base) as tmp:
        archive(build(Path(tmp), Path(__file__).resolve().parent, args.runner), args.destination)
