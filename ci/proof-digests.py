#!/usr/bin/env python3
"""Check recorded proof inputs and account for the Kani harnesses in shipped crates."""
from collections import Counter
import hashlib
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
recorded = Counter()
for path in sorted((ROOT / "crates").glob("*/proofs/*.json")):
    base = path.parent.parent
    record = json.loads(path.read_bytes())
    inputs = {base / row["source"] for row in record["harnesses"]}
    inputs.update(base / name for name in record.get("bound_sources", []))
    for row in record["harnesses"]:
        recorded[base / row["source"], row["harness"].split("::")[-1]] += 1
    if path.name == "results.json":
        proof = path.parent / "kani"
        inputs.update(proof / name for name in ("lib.rs", "Cargo.toml", "Cargo.lock"))
        inputs.update(proof.glob("rust-toolchain.toml"))
        inputs.update((proof / p).resolve() for p in re.findall(
            r'#\[path = "([^"]+)"\]', (proof / "lib.rs").read_text()))
    actual = {p.relative_to(base).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest() for p in inputs}
    if actual != record["inputs"]:
        raise SystemExit(f"{path.relative_to(ROOT)}: proof inputs changed; rerun the affected harnesses")
    print(f"{path.relative_to(ROOT)}: {len(actual)} proof inputs match")

shipped = Counter()
for source in (ROOT / "crates").glob("*/src/**/*.rs"):
    for harness in source.read_text().split("#[kani::proof]")[1:]:
        name = re.match(r"\s*(?:#\[[^\]]+\]\s*)*fn\s+(\w+)", harness)
        if not name:
            raise SystemExit(f"{source}: could not identify proof function")
        shipped[source, name[1]] += 1
if shipped != recorded:
    raise SystemExit(f"Unrecorded harnesses: {list((shipped - recorded).elements())}; "
                     f"unmatched rows: {list((recorded - shipped).elements())}")
print(f"{shipped.total()} shipped harnesses match their record rows")
