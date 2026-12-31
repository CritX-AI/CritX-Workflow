+++
title = "Distribute and repeat checks"
description = "Repeat a check on another machine with a portable runner package."
assurance = ["critx-workflow:G5", "critx-workflow:G29", "assurance:Recipes"]
template = "page.html"
slug = "package"
nav = "package"
+++

:::lead
When a cross-platform check passes on a developer workstation or fails on a remote lab target, copying source archives by hand loses the exact catalog tool definition, Cargo overlay, and baseline report needed to tell an environment mismatch from a real regression. A [verification package](term:verification-package) bundles the sender's selection, inputs, adapter definitions, and redacted stage outputs under `source-inventory.json` so a matching `critx-runners` host can repeat the check offline and compare both outcomes side by side.
:::

Within the CritX orchestration flow, [`critx-workflow infra`](/workflow/infrastructure/) provisions deterministic runner environments across workstations and CI clusters, while `critx-runners package` and `critx-runners verify` move individual check attempts across target architectures (`x86_64` and `aarch64` on Linux, macOS, and Windows). For read-only examination without re-running tools, stage an [inventory handoff](/workflow/handoff/) for CERT or run `critx-runners check` on a saved stage receipt.

```sh
critx-runners run json-keys --workspace "$trial/input" --out "$trial/attempt"
critx-runners package "$trial/attempt/a1-json-keys.json" "$trial/parcel"
critx-runners verify "$trial/parcel" --out "$trial/recheck"
```

## Choose a recipe or a runner package

For an existing runner attempt, use the package procedure below to preserve its adapter, target and execution context. For a project-wide assessment, [stage a verification recipe](/workflow/verification-routes/#stage) with the original reports from the selected build.

```sh
critx-workflow --root service project recipe --output delivery --record-output cargo-nextest=.test-chain-nextest/ci/junit.xml
```

The recipe uses `critx.inventory/1` to identify the supplied source and report bytes. Review those originals for disclosure before transfer. A recipe-aware CERT can examine the reports offline with `verify` and run independently selected tools with `repeat`. Compare outcomes on the same host or target configuration and keep discrepancies visible.

## Export and scrub a verification package

1. Run `critx-runners capabilities` on both sender and recipient hosts to verify that `detail.host` and `detail.suites` cover the planned cell (`json-keys` in this walkthrough, which checks `subject.json` for duplicate JSON keys). To build the runner from a [sibling checkout](/workflow/getting-started/#build-requirements), run `cargo --config ci/cargo-siblings.toml build --locked -p critx-runners` from the Workflow root.
2. Stage `subject.json` inside a disposable input directory (`POSIX` or `PowerShell`). Expect an isolated workspace containing your target JSON file.

```sh
trial=$(mktemp -d)
mkdir "$trial/input"
cp examples/archive-input.json "$trial/input/subject.json"
```

```powershell
$trial = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory "$trial/input" -Force | Out-Null
Copy-Item -LiteralPath examples/archive-input.json -Destination "$trial/input/subject.json"
```

3. Run `critx-runners run json-keys --workspace "$trial/input" --out "$trial/attempt"`, then export the package into a fresh directory with `critx-runners package "$trial/attempt/a1-json-keys.json" "$trial/parcel"`. Expect exit `0` and a sealed `$trial/parcel` directory; if `package` refuses, check whether an unredacted home path or forbidden checkout `.cargo` config remained in the stage inputs.
4. Inspect `$trial/parcel/a1-json-keys/diagnostics` before sharing externally to confirm `{attempt}` and `{home}` replaced local path prefixes and no application data inside the subject payload is confidential (`CX-DOC-DIAG-LOG`).

:::details summary="Path-encoding scrubbing rules enforced during packaging"

`critx-runners package` normalizes and checks path component boundaries across literal, canonical, Windows drive, UNC, verbatim (`\\?\`), `file://` URL, JSON-escaped, percent-encoded, and XML spellings without stripping filesystem roots. Packaging refuses if the unique attempt directory name or the last two components of the user home directory survive in a report; usernames echoed outside path prefixes or Windows 8.3 short aliases still require human inspection before public sharing.

:::

## Reproduce and compare the check on a recipient host

1. Run `critx-runners verify "$trial/parcel" --out "$trial/recheck"` (adding `--expected-inventory-sha256 HEX` when pinning the sender's `source-inventory.json` digest from a separate channel, and `--allow-package-code` only when you explicitly authorize executing subject code such as Cargo tests under `AoU-6`). Expect exit `0` when both inventory verification and the reproduced policy check pass; if the target architecture differs from the recorded cell, `verify` exits `2` (`blocked`) rather than faking compatibility.
2. Compare `detail.cells[].reproduction` against the fresh policy verdict: reproducing a sender's failure byte-for-byte confirms diagnostic parity while still exiting `1` because the check policy failed.
3. Try reproducing the committed Linux x86_64 duplicate-key fixture (`critx-runners verify crates/critx-runners/catalog/fixtures/sample --out ../sample-recheck`, which exits `1` on Linux x86_64 after reproducing the duplicate key and `2` on non-Linux hosts) or inspect a failed test receipt without executing any fixture code via `critx-runners check crates/critx-runners/catalog/fixtures/failed-test/a1-test.json` (expect exit `1`).
