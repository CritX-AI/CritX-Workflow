"""Match the Workflow requirements record to this checkout's Rust doc comments."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
RECORD = Path("docs/requirements.md")


def definitions(text):
    decisions, criteria, suites = {}, {}, {}
    decision = None
    for line in text.splitlines():
        if match := re.fullmatch(r"### (DD-\d+) — .+", line):
            decision = match[1]
            if decision in decisions:
                raise ValueError(f"duplicate decision {decision}")
            decisions[decision] = None
        elif line.startswith("### Shared criterion — "):
            decision = "shared"
        elif line.startswith("|") and not line.startswith(("| ID |", "| ---")):
            ident, _, acceptance, _ = (v.strip() for v in line.strip("|").split("|"))
            match = re.fullmatch(r"AC-(\d+)-([1-9]\d*)", ident)
            if not match or decision not in ("shared", f"DD-{match[1]}"):
                raise ValueError(f"requirement under wrong decision: {line}")
            if ident in criteria:
                raise ValueError(f"duplicate requirement {ident}")
            criteria[ident] = decision, acceptance
        elif line.startswith("Tagged modules: "):
            if decision not in decisions or decisions[decision] is not None:
                raise ValueError(f"unexpected module list: {line}")
            paths = line.removeprefix("Tagged modules: ").split(", ")
            if not all(re.fullmatch(r"`[\w-]+(?:::\w+)*`", p) for p in paths):
                raise ValueError(f"invalid module list: {line}")
            decisions[decision] = {p.strip("`") for p in paths}
        elif line.startswith("Tagged suite: "):
            match = re.fullmatch(r"Tagged suite: `([\w-]+::\w+)`", line)
            if not match or decision not in decisions or decision in suites:
                raise ValueError(f"unexpected test suite: {line}")
            suites[decision] = match[1]
    if not criteria:
        raise ValueError("no requirements")
    return decisions, criteria, suites


TAG = re.compile(r"\b(Implements|Verifies):")
# Keep delimiters inside literals and nested comments out of the item depth.
TOKEN = re.compile(r'''//[^\n]*|/\*|(?:br|cr|r)(?P<hash>\#*)"[\s\S]*?"(?P=hash)'''
                   r'''|"(?:\\[\s\S]|[^"\\])*"|'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|.)|[^'\\\n])'|\w+|[^\s]''')
BLOCK = re.compile(r"/\*|\*/")
DOC = re.compile(r'#\s*(!?)\s*\[\s*doc\s*=\s*(?:r(?P<h>#*)"(?P<raw>(?:(?!"(?P=h))[\s\S])*)"(?P=h)'
                 r'|"(?P<cooked>(?:\\[\s\S]|[^"\\])*)")\s*\]')
END_OF_LINE = re.compile(r"[^\S\n]*(?:\n|\Z)")


TEST_ATTR = re.compile(r"^#\[(?:test|tokio::test(?:\([^\n]*\))?)\]$", re.MULTILINE)
FN_DECL = re.compile(r"(?:async )?fn (\w+)\(")


def skip_block_comment(text, end):
    nested = 1
    for delimiter in BLOCK.finditer(text, end):
        nested += 1 if delimiter[0] == "/*" else -1
        if not nested:
            return delimiter.end()
    return len(text)


def match_decl(text, pos=0):
    while True:
        if text.startswith("///", pos):
            nl = text.find("\n", pos)
            if nl == -1:
                return None
            pos = nl + 1
        elif text.startswith("#[", pos):
            depth, scan = 0, pos + 1
            while token := TOKEN.search(text, scan):
                value = token[0]
                scan = skip_block_comment(text, token.end()) if value == "/*" else token.end()
                if value == "[":
                    depth += 1
                elif value == "]":
                    depth -= 1
                    if depth == 0:
                        break
            else:
                return None
            if not text.startswith("\n", scan):
                return None
            pos = scan + 1
        else:
            match = FN_DECL.match(text, pos)
            return match[1] if match else None


def tagged_comments(text, path, cases):
    """Locate literal tags, including in docs whose target we cannot identify."""
    if not TAG.search(text):
        return
    pos, line, depth = 0, 1, 0
    previous = ""
    attr_depth = doc_depth = None
    while token := TOKEN.search(text, pos):
        start, end = token.span()
        line += text.count("\n", pos, start)
        value = token[0]
        if value == "#" and depth == 0 and TEST_ATTR.match(text, start):
            if not (case := match_decl(text, start)):
                raise ValueError(f"{path}:{line}: unsupported test declaration")
            cases.add(case)
        comment = value.startswith(("//", "/*"))
        placement = None
        body = value
        body_start = start
        if value == "#" and (attr := DOC.match(text, start)):
            group = "raw" if attr["raw"] is not None else "cooked"
            body, body_start = attr[group], attr.start(group)
            end = attr.end()
            value = attr[0]
            placement = "inner" if attr[1] else "outer"
        elif value.startswith("//!") or value.startswith("///") and not value.startswith("////"):
            placement = "inner" if value.startswith("//!") else "outer"
        elif value == "/*":
            end = skip_block_comment(text, end)
            value = text[start:end]
            body = value[2:-2]
            if value.startswith("/*!") or value.startswith("/**") and not value.startswith("/***"):
                placement = "inner" if value.startswith("/*!") else "outer"
        if comment or placement or doc_depth is not None:
            body_line = line + text.count("\n", start, body_start)
            for offset, row in enumerate(body.split("\n")):
                tag = TAG.search(row)
                if not tag and doc_depth is not None and row in ("Implements", "Verifies"):
                    tag = TAG.match(text, start)  # A doc expression such as stringify!(Verifies: ...).
                if tag:
                    here = body_line + offset
                    if (not placement or depth or start and text[start - 1] != "\n"
                            or not END_OF_LINE.match(text, end)):
                        raise ValueError(f"{path.as_posix()}:{here}: unsupported {tag[1]} placement")
                    yield here, line + value.count("\n"), placement, row
        if not comment:
            if value in ("(", "[", "{"):
                depth += 1
                if value == "[" and previous in ("#", "#!") and attr_depth is None:
                    attr_depth = depth
            elif value in (")", "]", "}"):
                if depth == attr_depth:
                    attr_depth = None
                if depth == doc_depth:
                    doc_depth = None
                depth -= 1
            elif value == "doc" and attr_depth is not None:
                doc_depth = depth
            elif value == "," and depth == doc_depth:
                doc_depth = None
            previous = "#!" if previous == "#" and value == "!" else value
        line += value.count("\n")
        pos = end


def collect(package, path, text):
    # Package sources and their conventional test targets are the only placements
    # for which this record knows the module or target name.
    local = Path(*path.parts[2:])
    text = text.replace("\r\n", "\n")
    lines = text.split("\n")
    cases = set()
    comments = list(tagged_comments(text, path, cases))
    suite = len(local.parts) == 2 and local.parts[0] == "tests"
    for line_number, end_line, placement, line in comments:
        tags = list(TAG.finditer(line))
        kind = tags[0][1]
        where = f"{path.as_posix()}:{line_number}"
        if any(tag[1] != kind for tag in tags):
            raise ValueError(f"{where}: mixed tag kinds")
        if package and kind == "Implements" and placement == "inner" and local.parts[:1] == ("src",):
            parts = list(local.with_suffix("").parts[1:])
            if parts[-1] in ("mod", "lib"):
                parts.pop()
            item = "::".join([package, *parts])
        elif package and kind == "Verifies" and placement == "inner" and suite:
            item = f"{package}::{local.stem}"
            if not cases:
                raise ValueError(f"{where}: no tests in tagged target")
        elif package and kind == "Verifies" and placement == "outer" and suite:
            # Consume only adjacent docs and attributes, never a different Rust item.
            case = match_decl("\n".join(lines[end_line:]))
            if not case or case not in cases:
                raise ValueError(f"{where}: expected a tagged test")
            item = f"{package}::{local.stem}::{case}"
        else:
            raise ValueError(f"{where}: unsupported {kind} placement")
        for i, tag in enumerate(tags):
            stop = tags[i + 1].start() if i + 1 < len(tags) else len(line)
            body = line[tag.end():stop].partition(".")[0].strip()
            match = re.fullmatch(r"([\w-]+(?:, *[\w-]+)*)( \([^()]+\))?", body)
            if not match:
                raise ValueError(f"{where}: invalid {kind} list: {body}")
            for ident in re.split(r", *", match[1]):
                target = item
                if kind == "Verifies" and placement == "inner" and not ident.startswith("DD-"):
                    if len(cases) != 1:
                        raise ValueError(f"{where}: tag the individual test in this multi-test target")
                    target += "::" + next(iter(cases))
                yield kind, ident, target + (match[2] or "")


def check(decisions, criteria, links, suites):
    modules = {key: set() for key in decisions}
    tests = {key: set() for key in criteria}
    verified_suites = {}
    for kind, ident, item in links:
        if kind == "Verifies" and ident in decisions:
            verified_suites.setdefault(ident, set()).add(item)
            continue
        dest = modules if kind == "Implements" else tests
        if ident not in dest:
            raise ValueError(f"{item}: undefined {kind} identifier {ident}")
        dest[ident].add(item)
    for key, found in modules.items():
        if not found or found != decisions[key]:
            raise ValueError(f"{key}: module tags {sorted(found)} != record {decisions[key]}")
        print(f"{key}: {', '.join(sorted(found))}")
    if verified_suites != {key: {suite} for key, suite in suites.items()}:
        raise ValueError(f"decision verification tags {verified_suites} != record {suites}")
    for key, suite in suites.items():
        print(f"{key} (test target): {suite}")
    for tag, (decision, acceptance) in criteria.items():
        absent = acceptance.startswith("Not traced in this repository: ")
        named = {path + limit for path, limit in
                 re.findall(r"`([\w-]+::\w+(?:::\w+)+)`( \([^()]+\))?", acceptance)}
        if named != tests[tag] or absent == bool(tests[tag]):
            raise ValueError(f"{tag}: verifying test tags {sorted(tests[tag])} do not match {acceptance}")
        print(f"{tag} ({decision}): {', '.join(sorted(named)) or 'not traced in this repository'}")


def binding(key, data):
    return {"key": key.as_posix(), "byte_len": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def examine(regen, cert, originals, criteria):
    aliases = {tag: {"id": tag.replace("AC-", "REQ-AC", 1)} for tag in criteria}
    files = originals | {Path("aliases.json"): json.dumps(aliases, sort_keys=True).encode()}
    scratch = Path(tempfile.gettempdir()).resolve()
    with tempfile.TemporaryDirectory(dir=ROOT.parent if scratch.is_relative_to(ROOT) else scratch) as tmp:
        root = Path(tmp).resolve()
        for key, data in files.items():
            (root / key).parent.mkdir(parents=True, exist_ok=True)
            (root / key).write_bytes(data)
        record = subprocess.check_output([regen, "requirement-set", "--root", str(root), "--input",
                                          RECORD.as_posix(), "--format", "markdown",
                                          "--mapping", "aliases.json", "--emit", "set"], cwd=root)
        ids = {entry["id"] for entry in aliases.values()}
        if {row["id"] for row in json.loads(record)["requirements"]} != ids:
            raise ValueError("imported IDs differ from the record")
        print(f"Imported {len(ids)} requirements: {', '.join(sorted(ids))}", flush=True)
        (root / "set.json").write_bytes(record)
        files[Path("set.json")] = record
        policy = {"format": "critx-cert-policy/1", "release": "Hephaestus", "criteria": [
            {"id": "source", "check": "binding_field_equals", "path": "set.json", "pointer": "/sources",
             "expected": [binding(RECORD, files[RECORD])]},
            {"id": "aliases", "check": "binding_field_equals", "path": "set.json", "pointer": "/mapping",
             "expected": binding(Path("aliases.json"), files[Path("aliases.json")])},
        ]}
        files[Path("policy.json")] = json.dumps(policy).encode()
        (root / "policy.json").write_bytes(files[Path("policy.json")])
        entries = [binding(key, files[key]) for key in sorted(files, key=Path.as_posix)]
        inventory = root / "inventory.json"
        inventory.write_text(json.dumps({"format": "critx.inventory/1", "entries": entries}), encoding="utf-8")
        subprocess.run([cert, "audit", str(inventory), "--format", "text"], check=True)
        subprocess.run([cert, "assess", "--input", str(inventory), "--policy", "policy.json",
                        "--format", "text"], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--regen", type=Path, help="requirement-set importer executable")
    parser.add_argument("--cert", type=Path, help="inventory examiner executable")
    args = parser.parse_args()
    if bool(args.regen) != bool(args.cert):
        parser.error("supply both --regen and --cert, or neither")
    originals = {RECORD: (ROOT / RECORD).read_bytes()}
    decisions, criteria, suites = definitions(originals[RECORD].decode())
    links = []
    packages = {manifest.parent.relative_to(ROOT): tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]["name"]
                for manifest in (ROOT / "crates").glob("*/Cargo.toml")}
    tracked = subprocess.check_output(["git", "ls-files", "-z", "--", "*.rs"], cwd=ROOT)
    for name in tracked.split(b"\0"):
        if not name:
            continue
        path = Path(os.fsdecode(name))
        if {"target", ".dd-12"}.intersection(path.parts[:-1]):
            continue
        data = (ROOT / path).read_bytes()
        tagged = list(collect(packages.get(Path(*path.parts[:2])), path, data.decode("utf-8-sig")))
        if tagged:
            links.extend(tagged)
            originals[path] = data
    check(decisions, criteria, links, suites)
    if args.regen:
        examine(args.regen.resolve(), args.cert.resolve(), originals, criteria)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
