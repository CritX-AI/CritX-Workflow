#!/usr/bin/env python3
"""Check local code fonts, glyph coverage, highlighting and prose in the standalone manual."""
import argparse
import base64
import binascii
from collections import Counter, defaultdict
import hashlib
import html.parser
import json
import os
from pathlib import Path
import posixpath
import re
import sys
import unicodedata
from urllib.parse import unquote, urlsplit

RECORD = Path(__file__).resolve().parent / 'crates/critx-regen/assets/documentation-ui/identity-tokens.json'

TREES = {"workflow": (".", "https://critx.ai/workflow/")}
FAMILY = "Terminess Nerd Font Mono"
FONT_FILE = "terminess-nerd-font-mono-regular.woff2"
COVERAGE_FILE = "terminess-nerd-font-mono-regular.coverage.json"
FALLBACK_FILE = "terminess-nerd-font-mono-regular.fallback.json"
# The complete Terminess master in the ReGen documentation font sources, the
# recorded lossless WOFF2 conversion of the upstream TTF with SHA-256
# 1f0b30594e217a4771770dbdcae90ecbf1620b8b15429d01a23481865cce4de8. Only this file
# decides that a codepoint is absent from every Terminess build.
MASTER_SHA256 = "da0c3f304fa909ff063101893dfd8691113d920df3e2ec7814a8a214ea3d64ed"
PROVENANCE_FILE = "terminess-provenance.json"
LICENSE_FILE = "terminess-OFL.txt"
MONO_TAGS = ("code", "pre", "kbd", "samp", "tt")
# Text in these elements is code or not rendered; verbatim views keep exact content.
EXCLUDED_TAGS = set(MONO_TAGS) | {"script", "style", "template", "textarea", "noscript"}
VERBATIM_CLASSES = {"structured-explorer", "structured-json", "rgs-content"}
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"}
# Fence words regen_render::syntax::Language::from_info selects (first word, up to space or comma).
SUPPORTED_FENCES = {"json", "toml", "yaml", "yml", "sh", "bash", "shell", "console", "rust", "rs", "html", "tera",
                    "python", "py", "python3", "javascript", "js", "mjs", "cjs", "jsx", "typescript", "ts", "tsx", "mts",
                    "diff", "patch", "markdown", "md", "sql", "ini", "env", "dotenv", "properties"}
def first_family(value):
    """The first family of a font-family list, unquoted; None for an empty list."""
    value = value.strip()
    if not value:
        return None
    match = re.match(r'\s*(?:"([^"]*)"|\'([^\']*)\'|([^,]+))', value)
    return (match[1] or match[2] or match[3] or "").strip() if match else None


def strip_comments(text):
    return re.sub(r"/\*.*?\*/", "", text, flags=re.DOTALL)


def css_rules(text):
    """(selector, block) pairs, descending into @media/@supports/@layer blocks."""
    text = strip_comments(text)
    rules, position = [], 0
    while position < len(text):
        brace = text.find("{", position)
        if brace < 0:
            break
        prelude = text[position:brace].strip()
        depth, cursor = 1, brace + 1
        while cursor < len(text) and depth:
            depth += {"{": 1, "}": -1}.get(text[cursor], 0)
            cursor += 1
        body = text[brace + 1:cursor - 1]
        prelude = prelude.split(";")[-1].strip()
        if prelude.startswith(("@media", "@supports", "@layer", "@container")):
            rules.extend(css_rules(body))
        else:
            rules.append((prelude, body))
        position = cursor
    return rules


def declarations(body):
    found = []
    for part in re.split(r";(?![^(]*\))", body):
        if ":" in part:
            name, value = part.split(":", 1)
            found.append((name.strip().lower(), value.strip()))
    return found


def font_shorthand_family(value):
    """The family list of a `font` shorthand: what follows the size (and line height)."""
    match = re.search(r"(?:^|\s)(?:[\d.]+(?:px|r?em|%|pt|ch|ex|vw|vh)|xx?-small|x?-?small|medium|x?x?-?large|larger|smaller)"
                      r"(?:\s*/\s*[^\s]+)?\s+(.+)$", value.strip())
    return match[1] if match else None


class Sheets:
    """Custom properties and code-family declarations of a set of stylesheets."""

    def __init__(self):
        self.properties = defaultdict(list)
        self.declarations = []
        self.faces = []

    def add(self, text, origin):
        text = strip_comments(text)
        for match in re.finditer(r"@font-face\s*{([^}]*)}", text):
            values = dict(declarations(match[1]))
            urls = re.findall(r"url\(\s*(['\"]?)(.*?)\1\s*\)", values.get("src", ""))
            self.faces.append({"origin": origin, "family": first_family(values.get("font-family", "")),
                               "urls": [url for _, url in urls]})
        text = re.sub(r"@font-face\s*{[^}]*}", "", text)
        for selector, body in css_rules(text):
            for name, value in declarations(body):
                if name.startswith("--"):
                    self.properties[name].append(value)
                elif name in {"font-family", "font"} and any(code_selector(part) for part in split_selectors(selector)):
                    self.declarations.append({"origin": origin, "selector": selector, "property": name, "value": value})

    def resolve(self, value, depth=0):
        """The value with the custom properties it names resolved."""
        match = re.search(r"var\(\s*(--[\w-]+)\s*(?:,\s*((?:[^()]|\([^()]*\))*))?\)", value)
        if not match or depth > 8:
            return [value]
        # The last declaration in source order: linked sheets cascade in order and the
        # custom properties checked here are declared on the root or one shell element.
        choices = self.properties.get(match[1], [])[-1:] or ([match[2]] if match[2] is not None else [])
        if not choices:
            return [value.replace(match[0], "")]
        results = []
        for choice in dict.fromkeys(choices):
            results.extend(self.resolve(value[:match.start()] + choice + value[match.end():], depth + 1))
        return results


def split_selectors(selector):
    parts, depth, current = [], 0, ""
    for character in selector:
        if character == "(":
            depth += 1
        elif character == ")":
            depth -= 1
        if character == "," and depth == 0:
            parts.append(current)
            current = ""
        else:
            current += character
    parts.append(current)
    return [part.strip() for part in parts if part.strip()]


def code_selector(selector):
    """Whether the selector's subject (its last compound) can be a code-like element."""
    subject = re.split(r"\s*[>+~]\s*|\s+", selector.strip())[-1]
    subject = re.sub(r"::?[\w-]+(\([^)]*\))?$", "", subject)
    names = re.findall(r"(?:^|[(,\s])(code|pre|kbd|samp|tt)(?=$|[.#:\[\s,)])", subject)
    return bool(names)


class Page(html.parser.HTMLParser):
    """Monospace text, prose backticks, fences, stylesheets and inline styles of one page."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.stack = []
        self.mono = Counter()
        self.backticks = []
        self.styles, self.links = [], []
        self.fences = []
        self.rustdoc = False
        # A self-contained offline packet: its policy admits embedded (data:) fonts only, so
        # it embeds the subset; it is judged like every other page.
        self.packet = False
        self._style = False
        self._fence = None
        self.excluded = Counter()

    def handle_starttag(self, tag, attributes):
        values = {name: value or "" for name, value in attributes}
        if tag == "meta" and values.get("name") == "generator" and values.get("content") == "rustdoc":
            self.rustdoc = True
        if tag == "meta" and values.get("http-equiv", "").lower() == "content-security-policy":
            fonts = re.search(r"(?:^|;)\s*font-src\s+([^;]*)", values.get("content", ""))
            if fonts and fonts[1].split() == ["data:"]:
                self.packet = True
        if tag == "link" and "stylesheet" in values.get("rel", "").lower().split() and values.get("href"):
            self.links.append(values["href"])
        if "style" in values:
            self.styles.append(values["style"])
        if tag == "code":
            word = next((name[9:] for name in values.get("class", "").split() if name.startswith("language-")), None)
            if word is not None:
                self._fence = {"word": word, "syntax": values.get("data-syntax"), "spans": 0, "bytes": 0}
                self.fences.append(self._fence)
        if self._fence is not None and tag == "span" and values.get("class", "").startswith("tk-"):
            self._fence["spans"] += 1
        self._style = tag == "style"
        if tag in VOID:
            return
        classes = set(values.get("class", "").split())
        excluded = tag in EXCLUDED_TAGS or "data-verbatim" in values or bool(classes & VERBATIM_CLASSES)
        self.stack.append((tag, excluded, tag in MONO_TAGS))

    def handle_startendtag(self, tag, attributes):
        self.handle_starttag(tag, attributes)
        if tag not in VOID:
            self.handle_endtag(tag)

    def handle_endtag(self, tag):
        if tag == "style":
            self._style = False
        if tag == "code":
            self._fence = None
        for index in range(len(self.stack) - 1, -1, -1):
            if self.stack[index][0] == tag:
                del self.stack[index:]
                break

    def handle_data(self, data):
        if self._style:
            self.styles.append(data)
            return
        if self._fence is not None:
            self._fence["bytes"] += len(data.encode())
        if any(mono for _, _, mono in self.stack):
            self.mono.update(data)
        if "`" in data:
            if any(excluded for _, excluded, _ in self.stack):
                self.excluded[next(tag for tag, excluded, _ in reversed(self.stack) if excluded)] += data.count("`")
            else:
                self.backticks.append(data.strip()[:160])


def pages(root):
    return sorted(path.relative_to(root).as_posix() for path in root.rglob("*.html") if path.is_file())


def shared_fonts(output, failures):
    """The shared font directories, each checked; returns {digest: {coverage, url}}."""
    found = {}
    base = output / "fonts"
    if not base.is_dir():
        failures.append({"check": "shared_font", "reason": "no shared font tree", "path": "fonts"})
        return found
    for directory in sorted(path for path in base.iterdir() if path.is_dir()):
        digest = directory.name
        font = directory / FONT_FILE
        record = {"directory": f"fonts/{digest}/", "files": sorted(path.name for path in directory.iterdir())}
        if not font.is_file():
            failures.append({"check": "shared_font", "reason": "font file missing", "path": record["directory"]})
            continue
        data = font.read_bytes()
        record.update({"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)})
        if record["sha256"] != digest:
            failures.append({"check": "shared_font", "reason": "font bytes differ from their content address", "path": record["directory"]})
        for name in (LICENSE_FILE, PROVENANCE_FILE, COVERAGE_FILE, FALLBACK_FILE):
            if not (directory / name).is_file():
                failures.append({"check": "shared_font", "reason": f"{name} missing beside the font", "path": record["directory"]})
        license_text = (directory / LICENSE_FILE).read_text(encoding="utf-8", errors="replace") if (directory / LICENSE_FILE).is_file() else ""
        if "SIL OPEN FONT LICENSE Version 1.1" not in license_text:
            failures.append({"check": "shared_font", "reason": "OFL text missing", "path": record["directory"] + LICENSE_FILE})
        provenance = json.loads((directory / PROVENANCE_FILE).read_text(encoding="utf-8")) if (directory / PROVENANCE_FILE).is_file() else {}
        if provenance.get("sha256") != digest or provenance.get("modifiedVersion") is not True \
                or not str(provenance.get("reservedFontNameUse", "")).startswith("none"):
            failures.append({"check": "shared_font", "reason": "provenance does not record this subset as an OFL Modified Version without Reserved Font Names",
                             "path": record["directory"] + PROVENANCE_FILE})
        coverage = json.loads((directory / COVERAGE_FILE).read_text(encoding="utf-8")) if (directory / COVERAGE_FILE).is_file() else {}
        if coverage.get("sha256") != digest:
            failures.append({"check": "shared_font", "reason": "coverage sidecar is bound to another font", "path": record["directory"] + COVERAGE_FILE})
        ranges = [(int(first[2:], 16), int(last[2:], 16)) for first, last in coverage.get("covered_ranges", [])]
        record["sidecar_codepoints"] = sum(last - first + 1 for first, last in ranges)
        cmap = font_cmap(font)
        if cmap is not None:
            record["cmap_codepoints"] = len(cmap)
            listed = {point for first, last in ranges for point in range(first, last + 1)}
            if listed != cmap:
                failures.append({"check": "shared_font", "reason": "coverage sidecar differs from the font's character map", "path": record["directory"]})
            record["coverage_basis"] = "font character map (fontTools), equal to the sidecar"
        else:
            cmap = {point for first, last in ranges for point in range(first, last + 1)}
            record["coverage_basis"] = "coverage sidecar (fontTools unavailable)"
        record["covered"] = cmap
        record["fallback"] = fallback_list(directory / FALLBACK_FILE, digest, cmap, record["directory"], failures)
        record["url"] = f"fonts/{digest}/{FONT_FILE}"
        found[digest] = record
    if not found:
        failures.append({"check": "shared_font", "reason": "no shared font directory", "path": "fonts"})
    return found


def fallback_list(path, digest, covered, where, failures):
    """{codepoint: name} of the fallback sidecar, checked: bound to this subset and to the
    recorded master, each entry named and not drawn by the subset."""
    if not path.is_file():
        return {}
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
        entries = {int(entry["codepoint"][2:], 16): entry["name"] for entry in record["codepoints"]}
    except (ValueError, KeyError, TypeError) as error:
        failures.append({"check": "shared_font", "reason": "fallback sidecar is unreadable", "path": where + FALLBACK_FILE, "detail": str(error)})
        return {}
    if record.get("subset", {}).get("sha256") != digest:
        failures.append({"check": "shared_font", "reason": "fallback sidecar is bound to another font", "path": where + FALLBACK_FILE})
    if record.get("master", {}).get("sha256") != MASTER_SHA256:
        failures.append({"check": "shared_font", "reason": "fallback sidecar names another master than the recorded Terminess master",
                         "path": where + FALLBACK_FILE, "detail": record.get("master", {}).get("sha256")})
    for point, name in entries.items():
        if point in covered:
            failures.append({"check": "shared_font", "reason": "fallback sidecar names a codepoint the subset draws",
                             "path": where + FALLBACK_FILE, "detail": f"U+{point:04X}"})
        if name != unicodedata.name(chr(point), name):
            failures.append({"check": "shared_font", "reason": "fallback sidecar misnames a codepoint",
                             "path": where + FALLBACK_FILE, "detail": f"U+{point:04X} {name}"})
    return entries


def font_cmap(path):
    try:
        from fontTools.ttLib import TTFont
    except ImportError:
        return None
    return set(TTFont(path).getBestCmap())


def source_cmap(path, failures=None):
    """The complete master's character map, after verifying it is the recorded master; None
    when no master was supplied, it is another file, or fontTools is missing."""
    if not path:
        return None
    path = Path(path)
    digest = hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None
    if digest != MASTER_SHA256:
        if failures is not None:
            failures.append({"check": "coverage", "reason": "--source-font is not the recorded Terminess master; refused",
                             "path": str(path), "detail": f"sha256 {digest}, expected {MASTER_SHA256}"})
        return None
    return font_cmap(path)


def resolve_url(tree_key, name, url):
    """The (tree, path) a reference in tree file `name` names, or None outside the trees."""
    parts = urlsplit(url)
    if parts.scheme:
        for key, (_, origin) in TREES.items():
            if url.startswith(origin):
                return key, unquote(url[len(origin):].split("#")[0].split("?")[0])
        return None
    if url.startswith("/"):
        return None
    joined = posixpath.normpath(posixpath.join(posixpath.dirname(name), unquote(parts.path)))
    return (tree_key, joined) if not joined.startswith("..") else None


def master_font(source_font, failures):
    """The complete master: its path, SHA-256 status and character map (None when unverified)."""
    cmap = source_cmap(source_font, failures)
    return {"path": str(source_font) if source_font else None, "sha256_expected": MASTER_SHA256,
            "verified": cmap is not None, "cmap": cmap}


def static_checks(output, fonts, failures, master=None):
    master = master or {"path": None, "verified": False, "cmap": None}
    record = json.loads(RECORD.read_bytes())
    exemptions = {exhibit["path"] + "index.html": exhibit["reason"]
                  for exhibit in record.get("exhibits", []) if exhibit["kind"] == "exempt"}
    report = {"trees": {}, "exempt": []}
    supported_urls = {record["url"] for record in fonts.values()}
    all_covered = set().union(*(record["covered"] for record in fonts.values())) if fonts else set()
    uncovered, uncovered_where = Counter(), {}
    for key, (directory, origin) in TREES.items():
        root = output / directory
        tree = report["trees"][key] = {"directory": directory, "pages": 0, "stylesheets": 0, "faces": 0,
                                       "code_family_declarations": 0, "fences": Counter(), "fences_unhighlighted": [],
                                       "highlight_spans": 0, "backticks": 0, "backtick_examples": [], "excluded_backticks": Counter(),
                                       "mono_characters": 0, "pages_without_face": 0, "self_contained_packets": [], "exempt": 0}
        if not root.is_dir():
            failures.append({"check": "tree", "reason": "missing tree", "path": directory})
            continue
        sheets_cache = {}

        def sheet(name):
            if name not in sheets_cache:
                path = root / name
                sheets_cache[name] = path.read_text(encoding="utf-8", errors="replace") if path.is_file() else ""
            return sheets_cache[name]

        for name in sorted(path.relative_to(root).as_posix() for path in root.rglob("*.css")):
            tree["stylesheets"] += 1
            sheets = Sheets()
            sheets.add(sheet(name), name)
            urls = supported_urls
            # A recorded exhibit carries its own copy of the shared subset.
            page = Path(name).with_name("index.html")
            if sheets.faces and f"critx.ai/workflow/{page.as_posix()}" in exemptions:
                local = page.parent / "fonts" / FONT_FILE
                font = root / local
                if (not font.is_symlink() and font.is_file()
                        and font.stat().st_size in {face["bytes"] for face in fonts.values()}
                        and hashlib.sha256(font.read_bytes()).hexdigest() in fonts):
                    urls = supported_urls | {local.as_posix()}
            check_faces(key, name, sheets.faces, urls, failures, tree)
        page_sheets = {}
        for name in pages(root):
            tree["pages"] += 1
            reason = exemptions.get(f"critx.ai/workflow/{name}")
            if reason is not None:
                tree["exempt"] += 1
                report["exempt"].append({"page": f"{directory}/{name}", "reason": reason})
                continue
            page = Page()
            page.feed((root / name).read_text(encoding="utf-8", errors="replace"))
            page.close()
            sheets = Sheets()
            linked = []
            for href in page.links:
                target = resolve_url(key, name, href)
                if target and target[0] == key:
                    linked.append(target[1])
                    sheets.add(sheet(target[1]), target[1])
            for index, style in enumerate(page.styles):
                sheets.add(style, f"{name}#style{index}")
            if page.packet:
                # Judged like every page; its face must embed the shared subset itself.
                tree["self_contained_packets"].append({"path": f"{directory}/{name}", "monospace_characters": sum(page.mono.values())})
            check_faces(key, name, [face for face in sheets.faces if face["origin"].startswith(name + "#")], supported_urls, failures, tree,
                        embedded=fonts if page.packet else None)
            signature = tuple(linked) + tuple(page.styles)
            if signature not in page_sheets:
                page_sheets[signature] = check_declarations(key, name, sheets, page.rustdoc, failures, tree)
            if not page_sheets[signature]:
                tree["pages_without_face"] += 1
                if sum(page.mono.values()):
                    failures.append({"check": "static_css", "reason": "page with monospace text declares no Terminess face",
                                     "path": f"{directory}/{name}"})
            tree["mono_characters"] += sum(page.mono.values())
            for character, count in page.mono.items():
                if not drawn(character):
                    continue
                if ord(character) not in all_covered:
                    uncovered[character] += count
                    uncovered_where.setdefault(character, f"{directory}/{name}")
            for fence in page.fences:
                word = re.split(r"[\s,]", fence["word"], maxsplit=1)[0]
                if word in SUPPORTED_FENCES:
                    tree["fences"][word] += 1
                    tree["highlight_spans"] += fence["spans"]
                    if not fence["syntax"] or (fence["spans"] == 0 and fence["bytes"] > 0):
                        tree["fences_unhighlighted"].append(f"{directory}/{name}: {fence['word']}")
            tree["backticks"] += len(page.backticks)
            tree["excluded_backticks"].update(page.excluded)
            for text in page.backticks[:2]:
                if len(tree["backtick_examples"]) < 12:
                    tree["backtick_examples"].append({"path": f"{directory}/{name}", "text": text})
        if tree["fences_unhighlighted"]:
            failures.append({"check": "highlight", "reason": "fenced code of a supported language without highlighted spans",
                             "path": tree["fences_unhighlighted"][0], "count": len(tree["fences_unhighlighted"])})
        if tree["backticks"]:
            failures.append({"check": "backticks", "reason": "visible prose contains backticks", "path": tree["backtick_examples"][0]["path"],
                             "count": tree["backticks"]})
        tree["fences"] = dict(tree["fences"])
        tree["excluded_backticks"] = dict(tree["excluded_backticks"])
        tree["fences_unhighlighted"] = tree["fences_unhighlighted"][:20]
    if sum(sum(tree["fences"].values()) for tree in report["trees"].values()) == 0:
        failures.append({"check": "highlight", "reason": "no fenced code of a supported language found", "path": str(output)})
    report["coverage"] = coverage_report(uncovered, uncovered_where, master, fallback_of(fonts), failures, "static")
    for tree in report["trees"].values():
        tree["superseded_declarations"] = sorted(tree.get("superseded_declarations", ()))
    return report


def drawn(character):
    """Whether a character draws a glyph: controls, format characters, line and paragraph
    separators and variation selectors draw nothing and need no face."""
    return unicodedata.category(character) not in {"Cc", "Cf", "Zl", "Zp"} and not (
        0xFE00 <= ord(character) <= 0xFE0F or 0xE0100 <= ord(character) <= 0xE01EF)


def fallback_of(fonts):
    names = {}
    for record in fonts.values():
        names.update(record.get("fallback", {}))
    return names


def coverage_report(uncovered, where, master, fallback, failures, scope):
    """Every uncovered character either falls back by rule (named in the fallback sidecar and
    absent from the verified master) or fails."""
    available = master.get("cmap")
    rows = []
    for character, count in sorted(uncovered.items()):
        point = ord(character)
        in_master = None if available is None else point in available
        listed = point in fallback
        status = ("fallback" if listed and in_master is False else
                  "undecided" if in_master is None else "subset_lacks" if in_master else "unlisted")
        rows.append({"codepoint": f"U+{point:04X}", "character": character, "name": unicodedata.name(character, "(unnamed)"),
                     "count": count, "example": where.get(character), "in_master": in_master, "on_fallback_list": listed, "status": status})
    reasons = {"undecided": "monospace characters the subset does not draw; no verified master to decide whether any Terminess build draws them",
               "subset_lacks": "monospace characters the subset does not draw although the master does",
               "unlisted": "monospace characters no Terminess build draws that the fallback sidecar does not name"}
    for status, reason in reasons.items():
        found = [row for row in rows if row["status"] == status]
        if found:
            failures.append({"check": "coverage", "reason": f"{scope}: {reason}", "path": found[0]["example"], "count": len(found),
                             "codepoints": [f"{row['codepoint']} {row['name']}" for row in found]})
    return {"scope": scope, "uncovered": rows,
            "fallback": [f"{row['codepoint']} {row['name']}" for row in rows if row["status"] == "fallback"],
            "master": {key: value for key, value in master.items() if key != "cmap"},
            "note": "status fallback: named in the fallback sidecar and absent from the verified complete master, so it is drawn by the next face of the monospace stack"}


def data_uri_bytes(url):
    """The bytes of a base64 data: URI, or None."""
    match = re.fullmatch(r"data:[\w/+.-]*(?:;[\w=.-]+)*;base64,([A-Za-z0-9+/=\s]*)", url, flags=re.DOTALL)
    if not match:
        return None
    try:
        return base64.b64decode(re.sub(r"\s", "", match[1]), validate=True)
    except binascii.Error:
        return None


def check_faces(key, name, faces, supported_urls, failures, tree, embedded=None):
    """Terminess faces name the shared subset; a self-contained packet (`embedded`: the shared
    fonts) embeds the same bytes as a data: URI instead."""
    for face in faces:
        if (face["family"] or "").casefold() != FAMILY.casefold():
            continue
        tree["faces"] += 1
        for url in face["urls"]:
            if url.startswith("data:"):
                data = data_uri_bytes(url)
                digest = hashlib.sha256(data).hexdigest() if data is not None else None
                if embedded is None:
                    failures.append({"check": "font_urls", "reason": "Terminess embedded in a page that loads fonts from addresses, not from the shared path",
                                     "path": f"{TREES[key][0]}/{name}", "url": url[:64]})
                elif digest not in embedded:
                    failures.append({"check": "font_urls", "reason": "embedded Terminess bytes differ from the shared subset",
                                     "path": f"{TREES[key][0]}/{name}", "detail": f"sha256 {digest}"})
                else:
                    tree.setdefault("embedded_faces", []).append({"path": f"{TREES[key][0]}/{name}", "sha256": digest})
            elif (resolve_url(key, name, url) or (None, None))[1] not in supported_urls:
                failures.append({"check": "font_urls", "reason": "Terminess URL does not name the shared subset",
                                 "path": f"{TREES[key][0]}/{name}", "url": url})


def bare_tags(selector):
    """The tags of a selector list made only of bare code-like type selectors, else None."""
    parts = split_selectors(selector)
    return set(parts) if parts and all(part in MONO_TAGS for part in parts) else None


def check_declarations(key, name, sheets, rustdoc, failures, tree):
    """Every code-family declaration names Terminess first; returns whether the face is declared.

    A declaration on bare type selectors (a reset such as `code, kbd { font-family: monospace }`)
    that later rules naming the same bare tags with Terminess override in source order is
    superseded and reported, not judged."""
    def names_terminess(declaration):
        families = [value if declaration["property"] == "font-family" else font_shorthand_family(value)
                    for value in sheets.resolve(declaration["value"])]
        return all((first_family(value or "") or "").casefold() == FAMILY.casefold() for value in families)
    for index, declaration in enumerate(sheets.declarations):
        tree["code_family_declarations"] += 1
        tags = bare_tags(declaration["selector"])
        # A later rule whose list names the bare tag applies to every such element with at
        # least the reset's specificity, so it overrides the reset in source order.
        if tags and all(any(tag in split_selectors(later["selector"]) and names_terminess(later)
                            for later in sheets.declarations[index + 1:]) for tag in tags):
            tree.setdefault("superseded_declarations", set()).add(f"{declaration['origin']}: {declaration['selector']}")
            continue
        values = sheets.resolve(declaration["value"])
        for value in values:
            families = value if declaration["property"] == "font-family" else font_shorthand_family(value)
            if families is None and value.strip() in {"inherit", "unset", "initial", "revert"}:
                families = value
            family = first_family(families or "")
            if family in {"inherit"}:
                continue
            if (family or "").casefold() != FAMILY.casefold():
                failures.append({"check": "static_css", "reason": "a code-family declaration does not name Terminess first",
                                 "path": f"{TREES[key][0]}/{declaration['origin']}", "selector": declaration["selector"][:160],
                                 "value": value[:160]})
    if rustdoc:
        code = [first_family(value) for value in sheets.resolve("var(--font-family-code)")]
        last = sheets.properties.get("--font-family-code", [])
        if not last or (first_family(last[-1]) or "").casefold() != FAMILY.casefold():
            failures.append({"check": "static_css", "reason": "rustdoc --font-family-code does not name Terminess first",
                             "path": f"{TREES[key][0]}/{name}", "value": last[-1] if last else None, "resolutions": code[:4]})
    return any((face["family"] or "").casefold() == FAMILY.casefold() for face in sheets.faces)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--source-font", type=Path, help="full master for a declared fallback glyph")
    args = parser.parse_args()
    failures = []
    fonts = shared_fonts(args.root, failures)
    report = static_checks(args.root, fonts, failures, master_font(args.source_font, failures))
    print(json.dumps(dict(report, failures=failures)))
    sys.exit(bool(failures))
