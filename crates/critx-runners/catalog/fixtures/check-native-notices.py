"""Compare the checkout notices with the vendored crates in the replay archive."""
from collections import defaultdict
from pathlib import Path, PurePosixPath
import tarfile
import tomllib

fixtures = Path(__file__).resolve().parent
manifests = {}
licenses = defaultdict(list)
with tarfile.open(fixtures / "native-sample.tar.xz", "r|xz") as archive:
    for member in archive:
        path = PurePosixPath(member.name)
        if path.parent.parent != PurePosixPath("native-sample/source/vendor") or not member.isfile():
            continue
        crate = path.parent.name
        if path.name == "Cargo.toml":
            manifests[crate] = tomllib.load(archive.extractfile(member))["package"]
        elif member.size and path.name.lower().startswith(("license", "copying")):
            licenses[crate].append(path.name)

rows = []
for crate, pkg in manifests.items():
    if not licenses[crate]:
        raise SystemExit(f"{crate}: include the license text in the replay package")
    rows.append(f"| {pkg['name']} | {pkg['version']} | {pkg['license']} | {', '.join(sorted(licenses[crate]))} |")
for notice in (fixtures.parents[1] / "NOTICE.md", fixtures.parents[3] / "NOTICE.md"):
    section = notice.read_text().split("## Native replay sample\n", 1)[1].split("\n## ", 1)[0]
    listed = [line for line in section.splitlines() if line.startswith("|")][2:]
    if not rows or sorted(listed) != sorted(rows):
        raise SystemExit(f"{notice}: update the native replay sample table to match the archive:\n" + "\n".join(sorted(rows)))
print(f"Both notices match {len(rows)} vendored crates in native-sample.tar.xz")
