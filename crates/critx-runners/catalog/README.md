# Installed verification suites

Run `critx-runners capabilities` to see which suites the installed runner provides. In a catalog workspace, [`critx-workflow verify --incremental --plan-only`](../../../README.md#run-an-incremental-campaign) shows which checks the change selects and why the selection may widen.

- portable: `cert-cli`, `cert-combined`, `cert-library`, `cert-mcp`, `foundation`, `mapping-library`, `mapping-render`, `regen-default`, `regen-minimal`, `regen-node`, `regen-python`, `review-base`, `review-render`, `review-store`, `review-studio`, `workflow-cli`, `workflow-combined`, `workflow-default-build`, `workflow-durable`, `workflow-library`, `workflow-mcp`, `workflow-node`, `workflow-runner`, `workflow-shared`.
- fixture: `clippy-fixture`, `json-keys`, `json-syntax`, `native-sample`.
- linux-native: `critx-engine-files-ledger`, `critx-state-files-receiver-state`.
- infrastructure-smoke: `infrastructure-smoke`.
- extended: `regen-requirements-cli`, `regen-requirements`.

`regen-requirements` tests `regen-formats` and `regen-render` with default features disabled. It selects ReqIF, reStructuredText with needs, textual SysML v2, SysML v2 JSON, CSV, frontmatter, HTML conversion, XML and XHTML, and runs the renderer's HTML conversion tests. `regen-requirements-cli` runs the CLI tests on the full `regen-cli` build with every feature enabled, including the preview formats.

`regen-default` and `regen-minimal` revision 2 select the workspace from ReGen 2.1.1 onward. Revision 1 also selected the retired `regen-assets` package. Examine those earlier packages with the original runner; they cannot fill revision 2 cells.

Revision 2 of `workflow-runner` exercises the `engine` feature of `critx-runners`. The `workflow-shared` suite now selects only state and context. The Linux suite `critx-engine-files-ledger` selects `critx-runners` with `files-ledger`. Use the original runner to examine revision 1 packages of these three suites.

The catalog does not cover database-backed campaigns, integration-host campaigns, or every optional component and feature.

`sample` records a run on a synthetic document with one duplicate name. To regenerate it on x86-64 Linux, copy `sample/subject.json` to a new standalone directory and follow the [run and package commands](../README.md#local-verification). Compare the input and diagnostics; the new attempt has its own ID and execution environment. `failed-test` is a synthetic receipt.

Each `suites/` entry declares its packages, features, stages, targets and limitations. Linux GNU and Windows MSVC suites support both x86-64 and ARM64 where they support those operating systems. The file-ledger and receiver-state suites remain Linux-only, and `native-sample` runs on Linux and ARM64 macOS. `presets/verify.toml` selects package verification matrices: `host` means the current target, `suite-targets` means every target declared by that suite.
