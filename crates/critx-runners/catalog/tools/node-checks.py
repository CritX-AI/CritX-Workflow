"""Syntax-check the retained native JavaScript roots, then exercise their Node tests."""
from pathlib import Path
import subprocess
import sys

roots = ("extensions/regen-browser", "crates/regen-dev/browser", "crates/regen-dev/tests/dash_browser", "crates/regen-state/browser", "crates/regen-state/examples/browser", "crates/regen-state/tests", "examples/logo-studio", "crates/regen-render/src/exploration", "crates/regen-render/src/diagram", "examples/diagram-studio")
if any(not Path(root).is_dir() for root in roots):
    raise SystemExit("missing JavaScript source root")
files = sorted({Path("crates/regen-dev/src/client.js"), Path("crates/regen-dev/tests/client.test.cjs")} |
               {p for root in roots for p in Path(root).rglob("*") if p.suffix in (".mjs", ".js", ".cjs") and not {"target", "node_modules", "dist", ".regen-dev", ".regen-stage", ".regen-previous"}.intersection(p.parts)})
tests = [p for p in files if ".test." in p.name and p.as_posix() != "extensions/regen-browser/test/browser.native.test.mjs"]
if not tests:
    raise SystemExit("missing portable JavaScript tests")
for p in files:
    subprocess.run([sys.argv[1], "--check", p], check=True)
subprocess.run([sys.argv[1], "--test", *tests], check=True)
