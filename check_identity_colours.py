#!/usr/bin/env python3
"""Check the control colours, role tokens and text contrast of a standalone Workflow manual."""
import argparse
import hashlib
import html.parser
import json
import os
import re
import sys
from pathlib import Path

RECORD = Path(__file__).resolve().parent / 'crates/critx-regen/assets/documentation-ui/identity-tokens.json'
TREES = {"workflow": (".", "/workflow/", "hephaestus")}
APPEARANCES = ("dark", "light")
HEX = re.compile(r"#[0-9a-fA-F]{3,8}\b")
FUNCTIONAL = re.compile(r"\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(", re.I)
NAMED = {"black", "white", "red", "green", "blue", "orange", "gray", "grey", "silver", "teal", "purple",
         "yellow", "cyan", "magenta", "navy", "maroon", "olive", "lime", "aqua", "fuchsia"}
KEYWORDS = {"transparent", "currentcolor", "inherit", "initial", "unset", "revert", "none", "auto",
            "canvas", "canvastext", "linktext", "highlight", "highlighttext", "buttontext", "buttonface",
            "graytext", "field", "fieldtext", "visitedtext", "mark", "marktext", "accentcolor", "accentcolortext"}
COLOUR_PROPERTIES = re.compile(r"^(color|background|background-color|border(-(top|right|bottom|left|block|inline)"
                               r"(-(start|end))?)?(-color)?|outline(-color)?|text-decoration(-color)?|accent-color|"
                               r"caret-color|fill|stroke|stop-color|flood-color|lighting-color|column-rule(-color)?|text-emphasis-color|"
                               r"-webkit-text-fill-color|-webkit-text-stroke(-color)?|text-shadow|box-shadow)$")
# Controls and themed surfaces of the documentation shell, the example editions and the packet.
CONTROL = re.compile(
    r"(?:^|[\s>+~(,])(?:button|a|summary|input|select|textarea)(?=$|[\s.:#\[>+~),])"
    r"|\.btn\b|\.button\b|\.resource-link|\.atlas-action|\.doc-actions|:focus|aria-current|\.badge\b"
    r"|skip|\.doc-pager|\.primary\b|\.quiet\b|::selection|\.workflow-nav|\.doc-toc|\.doc-nav|\.doc-masthead"
    r"|\.release-(?:hero|lockup|name)|\.doc-note|\.alert\b|\.doc-project|\.doc-points|\.atlas-lens|\[data-lens-choice"
    # review packet controls and surfaces
    r"|\.governance|\.orange-note|\.artifact-note|\.status\b|\.kind-tag|\.criticality-tag|\.final-controls|\.decision-end"
    r"|#decision-|\.announcement|\.validation|\.incomplete-review|\.choice\b|\.unit-card|\.map-jump|\.ref-link|\.term-link"
    r"|\.source-chip|#chapter-nav|\.chapter-controls|\.header-actions|\.review-disclosure|\.progress|progress\b|\.integrity"
    r"|\.corporate-logo|\.identity\b|\.masthead|\.help-tip|\.search-|\.role-box|\.surface-network")
TONED = re.compile(r"data-tone|\.status|governance|\.rgs-(?:held|refused|failed|result|outcome)|outcome|\.error|\.warn|"
                   r"\.integrity|\.validation|\.announcement|\.criticality|incomplete|final-controls|\.rgs-|decision-end|"
                   r"#decision-preview|\.governance|\.status\b|data-assessment")
TONE_CONDITION = re.compile(r"data-tone")
# Neutral structural shadow (DESIGN.md: the overlay shadow is structural, not a palette value).
SHADOW_BLACK = re.compile(r"rgba?\(\s*0[\s,]+0[\s,]+0\s*(?:[/,]\s*[\d.%]+\s*)?\)")


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def norm(value):
    value = value.strip().lower()
    if re.fullmatch(r"#[0-9a-f]{3}", value):
        value = "#" + "".join(ch * 2 for ch in value[1:])
    return value


# ---------------------------------------------------------------- CSS parsing


def strip_comments(text):
    out, index, quote = [], 0, None
    while index < len(text):
        char = text[index]
        if quote:
            out.append(char)
            if char == "\\" and index + 1 < len(text):
                out.append(text[index + 1]); index += 2; continue
            if char == quote:
                quote = None
        elif char in "\"'":
            quote = char; out.append(char)
        elif text.startswith("/*", index):
            end = text.find("*/", index + 2)
            index = len(text) if end < 0 else end + 2
            continue
        else:
            out.append(char)
        index += 1
    return "".join(out)


def nest(parent, selector):
    """CSS nesting: `&` stands for the parent; a nested selector without it is a descendant."""
    parents = split_selectors(parent)
    whole = parents[0] if len(parents) == 1 else ":is(" + ", ".join(parents) + ")"
    out = []
    for single in split_selectors(selector):
        out.append(single.replace("&", whole) if "&" in single else f"{whole} {single}")
    return ", ".join(out)


def blocks(text, media=(), parent=None, counter=None):
    """Yield (media tuple, selector, declarations text, order) for every style rule, nested
    rules (CSS nesting, including @media inside a rule) expanded to full selectors."""
    counter = counter if counter is not None else [0]
    index, own = 0, []
    while index < len(text):
        brace = text.find("{", index)
        if brace < 0:
            own.append(text[index:])
            break
        prelude = text[index:brace]
        depth, cursor, quote = 1, brace + 1, None
        while cursor < len(text) and depth:
            char = text[cursor]
            if quote:
                if char == "\\":
                    cursor += 1
                elif char == quote:
                    quote = None
            elif char in "\"'":
                quote = char
            elif char == "{":
                depth += 1
            elif char == "}":
                depth -= 1
            cursor += 1
        body = text[brace + 1:cursor - 1]
        # Declarations or statement at-rules (@layer a, b; @import …; @charset …;) before the selector
        # end at their ";": only the text after the last one is the prelude of this block. A ";" inside
        # a string or url() does not end a statement.
        masked = re.sub(r"\"[^\"]*\"|'[^']*'|url\([^)]*\)", lambda m: "x" * len(m.group(0)), prelude)
        if ";" in masked:
            cut = masked.rindex(";") + 1
            head, prelude = prelude[:cut], prelude[cut:]
            if parent is not None and not head.lstrip().startswith("@"):
                own.append(head)
        prelude = prelude.strip()
        if prelude.startswith("@"):
            name = prelude.split(None, 1)[0].lower()
            if name in ("@media", "@supports", "@layer", "@container", "@scope"):
                yield from blocks(body, media + (prelude,), parent, counter)
            # @font-face, @keyframes, @property, @page: no control colours
        else:
            selector = nest(parent, prelude) if parent else prelude
            yield from blocks(body, media, selector, counter)
        index = cursor
    if parent is not None:
        declared = "".join(own).strip()
        if declared:
            counter[0] += 1
            yield media, parent, declared, counter[0]


def declarations(body):
    parts, current, depth, quote = [], [], 0, None
    for char in body:
        if quote:
            current.append(char)
            if char == quote:
                quote = None
            continue
        if char in "\"'":
            quote = char
        elif char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        if char == ";" and depth == 0:
            parts.append("".join(current)); current = []
        else:
            current.append(char)
    parts.append("".join(current))
    for part in parts:
        if ":" not in part:
            continue
        name, value = part.split(":", 1)
        name = name.strip().lower()
        if name:
            yield name, value.replace("!important", "").strip()


def split_selectors(selector):
    out, current, depth = [], [], 0
    for char in selector:
        if char in "([":
            depth += 1
        elif char in ")]":
            depth -= 1
        if char == "," and depth == 0:
            out.append("".join(current).strip()); current = []
        else:
            current.append(char)
    out.append("".join(current).strip())
    return [item for item in out if item]


EXCLUDED_MEDIA = re.compile(r"\bprint\b|forced-colors\s*:\s*active|prefers-contrast", re.I)


def media_applies(media, appearance):
    for query in media:
        if EXCLUDED_MEDIA.search(query):
            return False
        scheme = re.search(r"prefers-color-scheme\s*:\s*(dark|light)", query)
        if scheme and scheme.group(1) != appearance:
            return False
        if re.search(r"forced-colors\s*:\s*none", query):
            continue
    return True


def selector_applies(selector, theme, appearance):
    """Conditions the static check can decide: identity context, appearance and lens fallbacks.
    `theme` may carry a lens as THEME@LENS (an example page read through that lens)."""
    theme, _, lens = theme.partition("@")
    if ":target" in selector:  # the no-script lens fallback applies only under its own lens
        targets = set(re.findall(r"#lens-([a-z]+):target", selector))
        negated = set(re.findall(r":not\(:has\(#lens-([a-z]+):target\)\)", selector))
        if not lens or (targets - negated) - {lens} or lens in negated:
            return False
    for context in re.findall(r'data-context="([a-z]+)"', selector):
        if context != theme and f':not([data-context="{context}"])' not in selector:
            if not re.search(r":is\([^)]*" + re.escape(f'data-context="{theme}"'), selector):
                return False
    if 'data-theme="light"' in selector and ':not([data-theme="light"])' not in selector and appearance != "light":
        return False
    if 'data-theme="dark"' in selector and appearance != "dark":
        return False
    return True


def level(selector):
    subject = selector.strip()
    if re.match(r"^(?::root|html)(?=$|[.\[:])[^\s>+~]*$", subject):
        return 0
    if re.match(r"^(?::root|html)[^\s]*\s+body[^\s]*$", subject) or re.match(r"^(?:body|\.workflow-doc|\.cx-ui)[^\s]*$", subject):
        return 1
    return 2


def rank(selector, theme, appearance):
    theme = theme.partition("@")[0]
    score = 0
    if ":target" in selector:  # the lens fallback carries an id in :has(), so it outranks the context
        score += 4
    if f'data-context="{theme}"' in selector:
        score += 2
    if appearance == "light" and 'data-theme="light"' in selector:
        score += 1
    return score


class Sheets:
    """The custom properties and control rules of one page's stylesheets."""

    def __init__(self, texts):
        self.definitions = {}
        self.rules = []
        order = 0
        for origin, text in texts:
            for media, selector, body, _ in blocks(strip_comments(text)):
                order += 1
                for name, value in declarations(body):
                    for single in split_selectors(selector):
                        if name.startswith("--"):
                            self.definitions.setdefault(name, []).append((media, single, value, order))
                    if not name.startswith("--") and COLOUR_PROPERTIES.match(name):
                        self.rules.append((origin, media, selector, name, value, order))

    def candidates(self, name, theme, appearance, toned=False):
        found = [(media, selector, value, order) for media, selector, value, order in self.definitions.get(name, [])
                 if media_applies(media, appearance) and selector_applies(selector, theme, appearance)
                 and (toned or not TONE_CONDITION.search(selector))]
        kept = []
        for media, selector, value, order in found:
            mine = (level(selector), rank(selector, theme, appearance), order)
            # A closer inherited definition wins (body over :root); an identity or appearance
            # condition wins at the same or a closer level; the same selector later wins.
            shadowed = any(level(other) >= mine[0] and rank(other, theme, appearance) > mine[1]
                           for _, other, _, _ in found) or any(
                level(other) == 1 and mine[0] == 0 and rank(other, theme, appearance) >= mine[1]
                for _, other, _, _ in found) or any(
                level(other) == mine[0] and rank(other, theme, appearance) == mine[1] and other == selector and o > order
                for _, other, _, o in found)
            if not shadowed:
                kept.append(value)
        return kept

    def resolve(self, value, theme, appearance, seen=(), toned=False):
        """Terminal colour values (lowercase) a declaration value can take; var() fallbacks only
        when the property is undefined. Returns (set of terminal strings, list of names unresolved)."""
        terminals, missing = set(), []
        text = value
        while True:
            match = re.search(r"var\(\s*(--[\w-]+)\s*(?:,|\))", text)
            if not match:
                break
            start = match.start()
            depth, cursor = 0, start
            while cursor < len(text):
                if text[cursor] == "(":
                    depth += 1
                elif text[cursor] == ")":
                    depth -= 1
                    if depth == 0:
                        break
                cursor += 1
            inner = text[start + 4:cursor]
            name, _, fallback = inner.partition(",")
            name = name.strip()
            options = [] if name in seen else self.candidates(name, theme, appearance, toned)
            if options:
                for option in options:
                    sub, miss = self.resolve(option, theme, appearance, seen + (name,), toned)
                    terminals |= sub; missing += miss
            elif fallback.strip():
                sub, miss = self.resolve(fallback.strip(), theme, appearance, seen + (name,), toned)
                terminals |= sub; missing += miss
            else:
                missing.append(name)
            text = text[:start] + " " + text[cursor + 1:]
        for literal in HEX.findall(text):
            terminals.add(norm(literal))
        for match in FUNCTIONAL.finditer(text):
            depth, cursor = 0, match.end() - 1
            while cursor < len(text):
                depth += text[cursor] == "("
                depth -= text[cursor] == ")"
                if depth == 0:
                    break
                cursor += 1
            literal = text[match.start():cursor + 1]
            if not literal.lower().startswith("color-mix"):
                terminals.add(literal.lower())
        for word in re.findall(r"(?<![-\w#])([a-zA-Z]+)(?![-\w(])", text):
            if word.lower() in NAMED:
                terminals.add(word.lower())
        return terminals, missing


def luminance(value):
    value = norm(value)
    if not re.fullmatch(r"#[0-9a-f]{6}", value):
        return None
    channels = [int(value[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    linear = [c / 12.92 if c <= .04045 else ((c + .055) / 1.055) ** 2.4 for c in channels]
    return .2126 * linear[0] + .7152 * linear[1] + .0722 * linear[2]


def contrast(first, second):
    a, b = luminance(first), luminance(second)
    if a is None or b is None:
        return None
    high, low = max(a, b), min(a, b)
    return (high + .05) / (low + .05)


def expand_token(sheets, value, theme, appearance, section_ink=None):
    """Resolve one colour or mix percentage, including aliases and fallbacks."""
    for _ in range(12):
        text = value.strip()
        match = re.fullmatch(r"var\(\s*(--[\w-]+)\s*(?:,(.*))?\)", text, re.S)
        if not match:
            return text
        if match.group(1) == "--section-ink" and section_ink:
            return section_ink
        options = sheets.candidates(match.group(1), theme, appearance)
        if len(set(options)) == 1:
            value = options[0]
        elif not options and match.group(2):
            value = match.group(2)
        else:
            return None
    return None


def evaluate(sheets, value, theme, appearance, depth=0, section_ink=None):
    """Compute one definite sRGB colour, or None for an unresolved value."""
    if depth > 12:
        return None
    text = expand_token(sheets, value, theme, appearance, section_ink)
    if not text:
        return None
    if re.fullmatch(r"#[0-9a-fA-F]{3}|#[0-9a-fA-F]{6}", text):
        return norm(text)
    mix = re.fullmatch(r"color-mix\(\s*in\s+srgb\s*,(.*)\)", text, re.S)
    if mix:
        parts, depth_, current = [], 0, ""
        for char in mix.group(1):
            depth_ += char == "("
            depth_ -= char == ")"
            if char == "," and depth_ == 0:
                parts.append(current); current = ""
            else:
                current += char
        parts.append(current)
        if len(parts) != 2:
            return None
        colours, weights = [], []
        for part in parts:
            part = part.strip()
            weight = re.search(r"\s+(\d+(?:\.\d+)?%|var\(\s*--[\w-]+\s*(?:,\s*\d+(?:\.\d+)?%)?\s*\))$", part)
            fraction = None
            if weight:
                token = expand_token(sheets, weight.group(1), theme, appearance)
                if not token or not re.fullmatch(r"\d+(?:\.\d+)?%", token) or float(token[:-1]) > 100:
                    return None
                fraction = float(token[:-1]) / 100
                part = part[:weight.start()]
            colour = evaluate(sheets, part, theme, appearance, depth + 1, section_ink)
            if colour is None:
                return None
            colours.append(colour); weights.append(fraction)
        if weights[0] is None and weights[1] is None:
            weights = [.5, .5]
        elif weights[0] is None:
            weights[0] = 1 - weights[1]
        elif weights[1] is None:
            weights[1] = 1 - weights[0]
        channels = [round(int(colours[0][i:i + 2], 16) * weights[0] + int(colours[1][i:i + 2], 16) * weights[1])
                    for i in (1, 3, 5)]
        return "#" + "".join(f"{c:02x}" for c in channels)
    return None


def literal_colours(value):
    """Literal colours written in a declaration itself, outside var() fallbacks."""
    text = value
    # remove var(...) including fallbacks
    while "var(" in text:
        start = text.index("var(")
        depth, cursor = 0, start + 3
        while cursor < len(text):
            depth += text[cursor] == "("
            depth -= text[cursor] == ")"
            if depth == 0:
                break
            cursor += 1
        text = text[:start] + " " + text[cursor + 1:]
    text = re.sub(r"url\([^)]*\)", " ", text)
    found = [norm(item) for item in HEX.findall(text)]
    found += [m.group(0) for m in re.finditer(r"\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\([^)]*\)", text, re.I)]
    found += [w.lower() for w in re.findall(r"(?<![-\w#])([a-zA-Z]+)(?![-\w(])", text) if w.lower() in NAMED]
    return found


# ---------------------------------------------------------------- the record


def allowed_values(record, theme, appearance, toned=False, packet=False):
    values = {norm(v) for v in record["foundation"][appearance].values()}
    values |= {norm(v) for v in record["themes"][theme][appearance].values()}
    if toned:
        values |= {norm(v) for v in record["reserved"][appearance].values()}
        values |= {norm(v) for v in record["themes"][theme]["outcomes"][appearance].values()}
    if packet:
        values |= {norm(v) for v in record["themes"][theme]["dark"].values()}
    return values


def other_values(record, theme, appearance):
    other = {name for name in record["themes"] if name != theme}
    values = set()
    for name in other:
        for app in APPEARANCES:
            values |= {norm(v) for v in record["themes"][name][app].values()}
    return values - allowed_values(record, theme, appearance)


def generic_values(record, appearance):
    return {norm(v) for v in record["generic"][appearance].values()}


# ---------------------------------------------------------------- 1. reference


class PageParser(html.parser.HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.links, self.styles, self._in_style, self._buffer = [], [], False, []
        self.html_attrs = {}

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "html":
            self.html_attrs = attrs
        if tag == "link" and "stylesheet" in (attrs.get("rel") or "").split() and attrs.get("href"):
            self.links.append(attrs["href"])
        if tag == "style":
            self._in_style, self._buffer = True, []

    def handle_endtag(self, tag):
        if tag == "style" and self._in_style:
            self.styles.append("".join(self._buffer)); self._in_style = False

    def handle_data(self, data):
        if self._in_style:
            self._buffer.append(data)


def pages(root):
    return sorted(path.relative_to(root).as_posix() for path in root.rglob("*.html"))


def resolve_href(root, tree, page, href):
    path = href.split('#')[0].split('?')[0]
    if path.startswith('/workflow/'):
        return root / path.removeprefix('/workflow/')
    if ':' in path or path.startswith('/'):
        return None
    return (root / page).parent / path


SHELL_ROLES = ("action", "action-hover", "action-ink", "focus", "context-ink", "context-bright")


# Set by main from the parsed owner role block: the confirmed roles' token names per appearance, so
# the built trees are compared with the decision itself.
DECIDED = {}
# Packet roles named after another custom property of the packet stylesheet.
PACKET_PROPERTY = {"danger-action": "red", "danger-action-hover": "red-text"}


def role_value(record, theme, appearance, role):
    """The value a role names, for a theme and appearance (packet roles: dark); a confirmed role
    takes its token name from the owner's role block when it was supplied."""
    if role in record["roles"]["packet"] and role != "source":
        name, appearance = record["roles"]["packet"][role], "dark"
    else:
        name = DECIDED.get(appearance, {}).get(role) or record["roles"][appearance][role]
    value = (record["themes"][theme][appearance].get(name) or record["foundation"][appearance].get(name)
             or record["reserved"][appearance].get(name))
    return norm(value)


def provenance(record, appearance, role):
    status = record.get("roles_status", {})
    if role in status.get("confirmed", {}).get(appearance, []):
        return "confirmed by the owner"
    return "proposed"


def static_roles(record, sheets, evaluation, packet):
    """Resolve each role's custom property in a page's stylesheets and compare with the record."""
    theme = evaluation.partition("@")[0]
    rows = []
    roles = [(role, "dark") for role in record["roles"]["packet"] if role != "source"] if packet else \
        [(role, appearance) for appearance in APPEARANCES for role in SHELL_ROLES]
    for role, appearance in roles:
        terminals, missing = sheets.resolve(f"var(--{PACKET_PROPERTY.get(role, role)})", evaluation, appearance,
                                            toned=role.startswith("danger-"))
        expected = role_value(record, theme, appearance, role)
        rows.append({"role": role, "appearance": appearance, "theme": theme, "expected": expected,
                     "resolved": sorted(terminals), "status": "passed" if terminals == {expected} and not missing else "failed",
                     "provenance": "proposed" if packet else provenance(record, appearance, role)})
    return rows


def built_path(key, page):
    return f"critx.ai/workflow/{page}"


def exhibit_of(record, key, page):
    """The page exhibit (a declared theme, or the exemption) a built page falls under, if any."""
    path = built_path(key, page)
    for exhibit in record.get("exhibits", []):
        if exhibit["kind"] == "theme" and exhibit["path"] == path:
            return {"theme": exhibit["theme"], "reason": exhibit["reason"]}
        if exhibit["kind"] == "exempt" and path == exhibit["path"] + "index.html":
            return {"theme": None, "reason": exhibit["reason"]}
    return None


def lenses_of(record, key, attrs, page=None):
    """For a page read through lenses (html data-lens-default), each lens and its declared theme;
    {} when the page declares lenses outside the declared extent."""
    if "data-lens-default" not in attrs:
        return None
    for exhibit in record.get("exhibits", []):
        if exhibit["kind"] == "lenses" and (page is None or built_path(key, page).startswith(exhibit["path"])):
            return exhibit["lenses"]
    return {}


SCRIPT_SRC = re.compile(r"<script\b[^>]*\bsrc=\"([^\"]+)\"", re.I)
STYLE_ELEMENT = re.compile(r"<style\b.*?</style>", re.I | re.S)


def page_words(deploy, tree_dir, page, text):
    """Class and id names a page can carry: its markup and its scripts (inline or linked)."""
    words = set(re.findall(r"[A-Za-z_][\w-]*", STYLE_ELEMENT.sub(" ", text)))
    for src in SCRIPT_SRC.findall(text):
        path = resolve_href(deploy, tree_dir, page, src)
        if path and path.is_file():
            words |= set(re.findall(r"[A-Za-z_][\w-]*", path.read_text(encoding="utf-8", errors="replace")))
    return words


def required_names(single):
    """Classes and ids every element matched by a selector must carry (alternatives and negations dropped)."""
    text = single
    # a single-alternative :is()/:where() still requires its names
    required = set()
    for group in re.findall(r":(?:is|where)\(([^(),]*)\)", text):
        required |= set(re.findall(r"[.#]([A-Za-z_][\w-]*)", group))
    for _ in range(4):
        text = re.sub(r":(?:not|is|where|has|matches)\([^()]*\)", " ", text)
    return required | set(re.findall(r"[.#]([A-Za-z_][\w-]*)", text))


def check_static(record, deploy):
    failures, summary, cache, exempt, role_summary = [], {}, {}, [], {}
    for key, (tree_dir, _, product) in TREES.items():
        root = deploy / tree_dir
        rows = {"pages": 0, "pages_without_stylesheets": 0, "declarations": 0, "stylesheet_sets": 0, "exempt": 0}
        for page in pages(root):
            text = (root / page).read_text(encoding="utf-8", errors="replace")
            rows["pages"] += 1
            exhibit = exhibit_of(record, key, page)
            if exhibit and not exhibit.get("theme"):
                rows["exempt"] += 1
                exempt.append({"page": f"{tree_dir}/{page}", "reason": exhibit["reason"]})
                continue
            theme = exhibit["theme"] if exhibit else product
            parser = PageParser(); parser.feed(text)
            sheets = []
            for href in parser.links:
                path = resolve_href(deploy, tree_dir, page, href)
                if path and path.is_file():
                    sheets.append((Path(os.path.normpath(path.relative_to(deploy))).as_posix(), path.read_text(encoding="utf-8", errors="replace")))
                else:
                    failures.append({"part": "static", "reason": "linked stylesheet not in the tree",
                                     "page": f"{tree_dir}/{page}", "href": href})
            for index, style in enumerate(parser.styles):
                sheets.append((f"{tree_dir}/{page}#style{index}", style))
            if not sheets:
                rows["pages_without_stylesheets"] += 1
                continue
            context = parser.html_attrs.get("data-context")
            packet = 'name="review-format"' in text
            lenses = lenses_of(record, key, parser.html_attrs, page)
            if lenses == {}:
                failures.append({"part": "static", "reason": "page is read through lenses that the record does not declare",
                                 "page": f"{tree_dir}/{page}"})
                lenses = None
            evaluations = [f"{declared}@{lens}" for lens, declared in sorted(lenses.items())] if lenses else [theme]
            default_theme = lenses.get(parser.html_attrs.get("data-lens-default"), theme) if lenses else theme
            if lenses:
                rows["lens_pages"] = rows.get("lens_pages", 0) + 1
            if not packet and context != default_theme:
                failures.append({"part": "static", "reason": "page context is not its product's theme",
                                 "page": f"{tree_dir}/{page}", "context": context, "expected": default_theme})
            signature = (packet, tuple(sha256(t.encode()) for _, t in sheets))
            if signature not in cache:
                cache[signature] = (Sheets(sheets), {})
                rows["stylesheet_sets"] += 1
            sheet_set, results = cache[signature]
            if lenses and parser.html_attrs.get("data-lens-default") != next(
                    e["default"] for e in record["exhibits"] if e["kind"] == "lenses"):
                failures.append({"part": "static", "reason": "example page opens in another lens than the declared default",
                                 "page": f"{tree_dir}/{page}", "default": parser.html_attrs.get("data-lens-default")})
            for evaluation in evaluations:
                if ("roles", evaluation) not in results:
                    results[("roles", evaluation)] = static_roles(record, sheet_set, evaluation, packet)
                for row in results[("roles", evaluation)]:
                    entry = role_summary.setdefault((key, row["role"], row["appearance"], evaluation), dict(row, pages=0, tree=tree_dir))
                    entry["pages"] += 1
                    if row["status"] != "passed":
                        entry["status"] = "failed"
                    if row["status"] != "passed":
                        failures.append({"part": "static", "reason": "role resolves to another value than the record",
                                         "page": f"{tree_dir}/{page}", **row})
            words = page_words(deploy, tree_dir, page, text)
            for index, rule in enumerate(sheet_set.rules):
                controls = [single for single in split_selectors(rule[2]) if CONTROL.search(single)
                            and required_names(single) <= words]
                if not controls:
                    continue
                for evaluation in evaluations:
                    cached = (index, tuple(controls), evaluation)
                    if cached not in results:
                        results[cached] = rule_findings(record, sheet_set, rule, controls, evaluation, packet)
                    count, findings = results[cached]
                    rows["declarations"] += count
                    for finding in findings:
                        failures.append(dict(finding, page=f"{tree_dir}/{page}", theme=evaluation, exhibit=bool(exhibit)))
        summary[key] = rows
    # Collapse identical findings over pages for the report, keep counts.
    collapsed = {}
    for finding in failures:
        ident = json.dumps({k: v for k, v in finding.items() if k != "page"}, sort_keys=True)
        entry = collapsed.setdefault(ident, dict(finding, pages=0, first_page=finding.get("page")))
        entry["pages"] += 1
        entry.pop("page", None)
    return summary, list(collapsed.values()), exempt, list(role_summary.values())


def rule_findings(record, sheets, rule, controls, theme, packet):
    origin, media, selector, prop, value, _ = rule
    findings, count = [], 0
    toned = bool(TONED.search(selector))
    for appearance in (("dark",) if packet else APPEARANCES):
        if not media_applies(media, appearance):
            continue
        if not [single for single in controls if selector_applies(single, theme, appearance)]:
            continue
        count += 1
        literals = [item for item in literal_colours(value)
                    if not (prop in ("box-shadow", "text-shadow") and SHADOW_BLACK.fullmatch(item))]
        if literals:
            findings.append({"part": "static", "reason": "literal colour on a control or themed-surface selector",
                             "origin": origin, "selector": selector[:200], "property": prop, "value": value[:200],
                             "appearance": appearance})
        terminals, missing = sheets.resolve(value, theme, appearance, toned=toned)
        product = theme.partition("@")[0]
        allowed = allowed_values(record, product, appearance, toned=toned, packet=packet)
        others, generic = other_values(record, product, appearance), generic_values(record, appearance)
        bad = sorted(t for t in terminals if t not in allowed and not (prop in ("box-shadow", "text-shadow") and SHADOW_BLACK.fullmatch(t))
                     and t not in literals)
        if bad:
            kinds = sorted({"other product" if t in others else "corporate Mineral" if t in generic else "unrecorded"
                            for t in bad})
            findings.append({"part": "static", "reason": "colour resolves outside its product's record",
                             "origin": origin, "selector": selector[:200], "property": prop, "value": value[:200],
                             "appearance": appearance, "resolves_to": bad, "kinds": kinds})
        # Material and role colours used as text keep 4.5:1 on the rule's own background or, without
        # one, on every reading plane of the appearance.
        if prop in ("color", "-webkit-text-fill-color"):
            material = {norm(v) for v in record["themes"][product][appearance].values()}
            # Each navigation group mixes its own ink into its selection plane.
            section = value.strip() == "var(--section-ink)"
            texts = terminals if section else terminals & material
            for text in texts:
                own = set()
                for other in sheets.rules:
                    if other[2] == selector and other[1] == media and other[3] in ("background", "background-color"):
                        computed = evaluate(sheets, other[4], theme, appearance, section_ink=text if section else None)
                        if computed:
                            own.add(computed)
                planes = own or ({norm(record["foundation"]["dark"][n]) for n in ("void", "surface", "raised")} if packet else
                                 {norm(record["foundation"][appearance][n]) for n in ("void", "surface", "raised")})
                worst = min(contrast(text, plane) for plane in planes)
                if worst < 4.5:
                    findings.append({"part": "static", "reason": "text colour below 4.5:1 on its planes",
                                     "origin": origin, "selector": selector[:200], "property": prop, "value": value[:200],
                                     "appearance": appearance, "colour": text, "contrast": round(worst, 2)})
        if missing:
            findings.append({"part": "static", "reason": "custom property without a definition",
                             "origin": origin, "selector": selector[:200], "property": prop,
                             "appearance": appearance, "names": sorted(set(missing))})
    return count, findings


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    root = parser.parse_args().root.resolve(strict=True)
    summary, failures, exempt, roles = check_static(json.loads(RECORD.read_bytes()), root)
    if not roles or not summary['workflow']['declarations']:
        failures.append({'reason': 'no theme roles or control declarations checked'})
    print(json.dumps({'trees': summary, 'roles': roles, 'exempt': exempt, 'failures': failures}))
    sys.exit(bool(failures))
