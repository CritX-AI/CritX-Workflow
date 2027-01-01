# Build the Workflow manual

Generate and verify an offline copy of the CritX Workflow 0.2.0 manual using `critx-regen` (built on ReGen 2.2.0). Always write generated output to a fresh directory outside the source checkout.

## Render and verify offline

Once the [locked source dependencies](../README.md#resolve-the-locked-dependencies) are cached, build the manual from the repository root (POSIX shell or PowerShell):

```sh
cargo --config ci/cargo-siblings.toml run --locked --release -p critx-regen --features render -- --source docs --output ../workflow-manual --offline
```

Open `../workflow-manual/index.html` in a browser. To embed the interactive [product case](content/en/pages/product-case.md), add `--case-book FILE` pointing to the `book` member of `critx-workflow assurance-case-project assurance-case.json` (not the outer wrapper); the builder binds that exact input at `inputs/case-book.json` while keeping the authored Markdown download intact.

Verify the generated tree against `regen-manifest.json`, authored Markdown downloads, and any optional edition inventory:

```sh
cargo --config ci/cargo-siblings.toml run --locked --release -p critx-regen --features render -- verify --root ../workflow-manual --source docs
```

To verify cross-manual links between Workflow and CritX CERT offline, supply both roots and sources:

```sh
cargo --config ci/cargo-siblings.toml run --locked --release -p critx-regen --features render -- verify --root ../workflow-manual --source docs --peer-root ../cert-manual --peer-source ../critx-cert/docs
```

`verify` prints one JSON summary reporting file and original counts per manual, `verified_local` relative references, and `verified_suite` cross-manual links without making network requests. It checks HTML/SVG fragments and literal CSS resources, reporting external links and context-dependent stylesheet fragments separately. Any mismatch stops verification; rebuild from intended sources into a fresh directory.

Verifier bounds require regular files and directories without symbolic links: up to 4,096 files, 4,096 subdirectories, 64 path components, 8 MiB per file, 512 MiB total, a 64 MiB reference index (128 bytes plus UTF-8 byte length per stored identifier or reference), and 65,536 bytes per nonembedded URL under ReGen's bounded HTML profile.

## Check identity tokens and live preview

Verify rendered colors and monospace rules against the identity tokens using Python 3 (`py -3` on Windows):

```sh
python3 check_identity_colours.py --root ../workflow-manual
python3 check_monospace.py --root ../workflow-manual
```

Edit pages under `content/en/pages/` and regenerate. Below the chapter navigation, expand **Page source and route** to check the Markdown download, its SHA-256 digest and the installed HTML path. Generated artifact pages show only the path. The footer contains the 2027 copyright notice and links to **License (SUL-1.0)** and **Notices**.

Files under `public/guides/` mirror the operator guides in `crates/critx-workflow/` for offline reading — update both copies together so `critx-regen verify` matches every download against both originals.

For live editing with automatic rebuilds on save, run the loopback preview server against a separate output directory and press Enter in the terminal to stop it:

```sh
cargo --config ci/cargo-siblings.toml run --locked --release -p critx-regen --features dev -- --dev --session workflow-manual --source docs --output ../workflow-preview --offline
```

## README figures

The [Workflow lifecycle](assets/workflow-loop.diagram.json) and [workspace dependencies](assets/repo-graph-bubbles.diagram.json) diagrams are native `regen.diagram/1` models. Bubble weights measure Rust source bytes under each crate's `src/**/*.rs`, and edges reflect direct workspace dependencies in [Workflow's manifest](../crates/critx-workflow/Cargo.toml), including optional and Unix-only crates.

Export both appearances with ReGen 2.2.0 using `regen diagram --input MODEL --config CONFIG --to svg --output NEW_DIR` with `regen.diagram-config/1` set to theme `critx-ai-2026`, transparent background, and `light` or `dark` mode; keep README SVGs with LF line endings and no trailing whitespace.

The GSN studio screenshots capture the [Alarm limits fixture](../crates/critx-review/tests/assistance.browser.mjs) in Chromium at `1280 × 820` with Workflow's `mutate` feature, displaying the initial draft before any review act.

## Recorded review

`public/review-example/` stores the static Isolette review recording so building the manual requires neither a running studio nor an agent harness. From the checkout root on POSIX, check the recording against a `review,mutate` build with `python3 -IB examples/review-studio/record.py --check /path/to/critx-workflow` (omit `--check` to regenerate it in a temporary project via the scripted stdio assistant). `selection.png` and `judgement.png` come from `crates/critx-regen/tests/review-example.browser.mjs`.
