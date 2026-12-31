# 0.2.0

Local verification runs installed suites, records a stage receipt and packages its selected inputs and reports for comparison.

The JSON checks and Linux scope verification run without Python. Use `check` to examine earlier Python scanner records and `run` to produce a new native attempt.

- portable: `cert-cli`, `cert-combined`, `cert-library`, `cert-mcp`, `foundation`, `mapping-library`, `mapping-render`, `regen-default`, `regen-minimal`, `regen-node`, `regen-python`, `review-base`, `review-render`, `review-store`, `review-studio`, `workflow-cli`, `workflow-combined`, `workflow-durable`, `workflow-library`, `workflow-mcp`, `workflow-node`, `workflow-runner`, `workflow-shared`.
- fixture: `clippy-fixture`, `json-keys`, `json-syntax`.
- linux-native: `critx-engine-files-ledger`, `critx-state-files-receiver-state`.
- infrastructure-smoke: `infrastructure-smoke`.
- extended: `regen-requirements-cli` (CLI tests on the full build with every feature enabled, including the preview formats), `regen-requirements` (preview format tests and doctests for the formats library and renderer).

The catalog does not cover database-backed campaigns, integration-host campaigns, or every optional component and feature.
