+++
title = "Generate offline manuals"
description = "Render Workflow and CERT offline and check links and source files."
assurance = ["critx-workflow:G24", "critx-workflow:G31"]
template = "page.html"
slug = "manuals"
nav = "manuals"
+++

:::lead
Documentation that fetches remote stylesheets, skips broken `#fragment` links, or drifts from its source Markdown undermines offline safety reviews. The standalone `critx-regen` publisher compiles both the Workflow (`/workflow`) and [CritX CERT](https://critx.ai/cert/) (`/cert`) manuals through ReGen's deterministic site engine, sealing every HTML page, SVG diagram, interactive project workbench, and raw Markdown download into `regen-manifest.json` (`critx-documentation-inventory/2`).
:::

## Render and verify the Workflow manual offline

1. Build and run `critx-regen` with `--features render` from the Workflow checkout root, choosing a fresh output directory outside all source trees (`POSIX` or `PowerShell`). Expect exit `0` and `generated N pages into ...`; if `critx-regen` refuses with `output already exists`, pick a new destination directory so prior files never mix with the new inventory.

```sh
cargo run --locked --release -p critx-regen --features render -- --source docs --output ../workflow-manual --offline
```

2. Run `critx-regen verify` against the installed directory and original `docs` tree. Expect exit `0` and a `critx.manual-reading-check/2` JSON summary confirming every installed file SHA-256, authored Markdown download, local HTML/SVG/CSS/srcset reference, and WHATWG fragment target; if any link, fragment, or source digest mismatches, `verify` exits `1` naming the exact document and reference ordinal.

```sh
cargo run --locked --release -p critx-regen --features render -- verify --root ../workflow-manual --source docs
```

3. Open `../workflow-manual/index.html` directly from disk in a browser. Below the chapter navigation, expand **Page source and route**. Download the Markdown from **Source file** and compare its SHA-256 digest with **Source SHA-256**. **Planned route** gives the HTML file’s path relative to the manual root. Generated artifact pages show only the route.

The footer contains the 2027 copyright notice and links to **License (SUL-1.0)** and **Notices**.

Append `--case-book book.json` during generation when embedding a projected `regen.diagram/1` book on the [product-case page](/workflow/product-case/).

## Render the companion CERT manual and cross-verify suite links

`critx-regen --suite-shell` uses the templates, stylesheets, scripts, and glossary embedded in the publisher. Any copies of these templates or shell assets in the source must match the embedded files byte for byte. To work with edited templates or assets, use `--shared-source` and `--glossary` instead.

1. From the `critx-cert` checkout, supply the Workflow project corpus for the records linked from the CERT examples. The publisher reads the requirement conversions beside the corpus. Expect exit `0` and assessment-focused project cards. If a link under `examples/records/` fails, check that `--atlas-root` points to the matching corpus.

```sh
critx-regen --suite-shell --source docs --artifact-root . --atlas-root ../critx-workflow/examples/projects/corpus --offline --output ../cert-manual
critx-regen verify --root ../cert-manual --source docs
```

2. Verify cross-manual `https://critx.ai/workflow/...` and `https://critx.ai/cert/...` links and fragments offline across both installed trees simultaneously by supplying `--peer-root` and `--peer-source`:

```sh
critx-regen verify --root ../workflow-manual --source docs --peer-root ../cert-manual --peer-source ../critx-cert/docs
```

:::details summary="Authoring directives and live loopback preview (--dev)"

- Edit prose in `docs/content/en/pages/`, navigation groups in `docs/identity.toml`, and terms in `glossary.json`. The publisher indexes the rendered articles in `assets/regen-search-data.js`. Press `/` to search headings, prose, tables and code in the local manual.
- To keep [C++ ABI](nobr) on one line, write `[C++ ABI](nobr)` or `[C++ ABI](nobr:)`. The renderer preserves inline code inside the phrase and keeps individual names such as C++ and UTF-8 together automatically.
- Use `:::native-projects engineering=true` and `:::native-projects integrations=true` for project cards, `flagship = "<id>"` and `:::project-chain id=<id>` on worked project pages, and `:::details summary="..."` for progressive disclosure (`CX-DOC-8020`).
- Put a `regen.diagram/1` book in a `regen-diagram` fence. ReGen renders a single graph with only node and edge labels as a static inline SVG. Set `"interactive": false` for a single-view conceptual diagram and put any explanation in the book or view description for the caption.
- GSN arguments, multi-view books, and interactive workbenches retain the inspector and text navigation (`CX-DOC-SHOW`). The publisher rejects `"interactive": false` for GSN arguments and multi-view books. Omit the field or set it to `true`.
- Preview edits live on loopback with `cargo run --locked --release -p critx-regen --features dev -- --dev --session workflow-manual --source docs --output ../workflow-preview --offline`; invalid saves retain the last verified generation until fixed, and pressing Enter stops the listener cleanly.

:::
