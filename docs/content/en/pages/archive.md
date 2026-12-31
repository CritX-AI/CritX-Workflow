+++
title = "Archive and authenticate a delivery"
description = "Verify a signed archive before extracting its original files."
assurance = ["critx-workflow:G30", "critx-workflow:G32"]
template = "page.html"
slug = "archive"
nav = "archive"
+++

:::lead
Standard tarballs extract files onto disk before you discover a truncated stream, a path-traversal entry, or a silently substituted artifact. Workflow's `archive` commands pack only the exact files bound in a Foundation `critx.inventory/1` (or `critx-cert-input/1`) manifest into a content-addressed `.tar.zst` bundle and verify the entire compressed stream before creating the restore directory.
:::

Use `archive` when transporting frozen [handoffs](/workflow/handoff/), GSN assurance cases, or [`infra setup` bundles](/workflow/infrastructure/) across air-gapped networks or artifact stores for offline CERT examination; use a [verification package](/workflow/package/) when the recipient needs to re-execute `critx-runners` suites.

## Create and stream-verify a delivery archive

1. Run `critx-workflow archive examples/archive-input.json "$delivery/case.tar.zst"` from the Workflow checkout root using a fresh output directory outside the workspace (`POSIX` or `PowerShell`, requires default `archive` feature). Expect exit `0`, `"population": "complete"`, two logical entries in `manifest.files`, and one deduplicated payload in `unique_blobs`; if `--policy FILE` was supplied to exclude restricted payloads, inspect each exclusion rule and rationale recorded in the archive manifest.

```sh
delivery=$(mktemp -d)
critx-workflow archive examples/archive-input.json "$delivery/case.tar.zst" > "$delivery/created.json"
critx-workflow --root "$delivery" archive-verify case.tar.zst
```

```powershell
$delivery = New-Item -ItemType Directory (Join-Path $env:TEMP ([guid]::NewGuid()))
$created = critx-workflow archive examples/archive-input.json "$delivery/case.tar.zst"
if ($LASTEXITCODE -ne 0) { throw ($created -join "`n") }
critx-workflow --root "$delivery" archive-verify case.tar.zst
```

2. Inspect the `archive-verify` JSON result. Expect exit `0` after full stream decompression and SHA-256 verification without touching the original checkout; if `archive-verify` exits `2` on a digest mismatch, truncation, or trailing frame, discard the archive and obtain a clean copy before extracting.

## Restore verified files into a fresh directory

1. Run `critx-workflow --root "$delivery" archive-restore case.tar.zst "$restore/files"` targeting a non-existing directory under an existing parent outside the archive folder. Expect exit `0`: `archive-restore` validates the full stream first, materializes regular files without symbolic links, and re-verifies every extracted file digest (`files/examples/archive-source.txt`); if the destination already exists, pick a new path rather than merging trees.

```sh
restore=$(mktemp -d)
critx-workflow --root "$delivery" archive-restore case.tar.zst "$restore/files"
```

```powershell
$restore = New-Item -ItemType Directory (Join-Path $env:TEMP ([guid]::NewGuid()))
critx-workflow --root "$delivery" archive-restore case.tar.zst "$restore/files"
```

## Authenticate sender identity with detached signatures

Archive checksums prove retained byte integrity, whereas sender origin requires cryptographic verification against trust roots and signer pins distributed over an independent channel (`AoU-6`). On Linux hosts with OpenSSL 3.5+ and the default `artifact-signing` feature, `critx-workflow artifact-sign` and `critx-workflow artifact-verify` bind and authenticate detached CMS or OpenPGP bundles against explicit trust roots and expected signer certificate SHA-256 pins; consult the [artifact-signing guide](/workflow/guides/ARTIFACT-SIGNING.md) for key-custody options.
