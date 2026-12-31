"""Materialize a small Cargo workspace for exercising the regen-default selection.

This exercises dispatch, not ReGen. The selected crates all build, then the
single failing assertion stops the suite before any CLI or diagram smoke stage.
"""
import json
from pathlib import Path
import sys
import tomllib

catalog = Path(__file__).resolve().parents[1]
packages = tomllib.loads((catalog / "suites/regen-default.toml").read_text())["packages"]
root = Path(sys.argv[1])
root.mkdir()
(root / "Cargo.toml").write_text('[workspace]\nresolver="3"\nmembers=' + json.dumps(packages) + '\n')
lock = 'version = 4\n'
for index, package in enumerate(packages):
    crate = root / package
    (crate / "src").mkdir(parents=True)
    (crate / "Cargo.toml").write_text(f'[package]\nname="{package}"\nversion="0.1.0"\nedition="2024"\n')
    (crate / "src/lib.rs").write_text('#[test]\nfn addition() { assert_eq!(19+23, 41); }\n' if index == 0 else '')
for package in sorted(packages):
    lock += f'\n[[package]]\nname = "{package}"\nversion = "0.1.0"\n'
(root / "Cargo.lock").write_text(lock)
