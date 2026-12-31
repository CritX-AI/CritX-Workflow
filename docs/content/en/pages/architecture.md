+++
title = "Workflow architecture and dependencies"
description = "Trace a check across Workflow crates and their dependencies."
assurance = ["critx-workflow:G1", "critx-workflow:G11", "critx-workflow:G12", "critx-workflow:G13", "critx-workflow:G14", "critx-workflow:G30"]
template = "page.html"
slug = "architecture"
nav = "architecture"
+++

:::lead
Workflow divides planning, execution, review, and evidence handling among eight bounded Rust crates built on Foundation, ReGen, and CERT. Follow the digests in `critx.inventory/1` to identify the inputs each component examined.
:::

## How a frozen plan reaches a delivery decision

At freeze time, `critx-workflow` binds the repository policy, required checks and [review routes](/workflow/agents/) to the plan. It dispatches `critx-runners` stages locally or on [provisioned cells](/workflow/infrastructure/). Workflow evaluates each criterion against CERT’s examination of the supplied records and the witnessed judgments for the delivery.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"workflow-records", "title":"From a frozen plan to a decision",
  "description":"CERT compares reported outcomes with selected checks. Independent review credit applies only to the delivered units covered by a witnessed review route.",
  "interactive": false,
  "root":"delivery", "views":[{
    "id":"delivery", "title":"From a frozen plan to a decision", "size":"fit",
    "description":"CERT compares reported outcomes with selected checks. Independent review credit applies only to the delivered units covered by a witnessed review route.",
    "layout":{"kind":"architecture","direction":"down"},
    "nodes":[
      {"id":"plan","label":"Freeze scope and policy","technical":"critx.plan/1","data":{"kind":"component","role":"input"}},
      {"id":"run","label":"Run selected checks","technical":"critx-runners"},
      {"id":"units","label":"Derive review units","technical":"critx-protocol"},
      {"id":"receipt","label":"Retain stage receipts","technical":"critx.run/1","data":{"kind":"component","role":"store"}},
      {"id":"review","label":"Save judgments","technical":"critx.review/1","data":{"kind":"component","role":"store"}},
      {"id":"examine","label":"Examine reports","technical":"critx-cert"},
      {"id":"witness","label":"Check review route","technical":"critx-protocol"},
      {"id":"decide","label":"Evaluate criteria","technical":"critx.decision/1","focal":true},
      {"id":"inspect","label":"Inspect history","technical":"critx-dash"}
    ],
    "edges":[
      {"id":"plan-run","from":"plan","to":"run","label":"Cells"},
      {"id":"plan-units","from":"plan","to":"units","label":"Subjects"},
      {"id":"run-receipt","from":"run","to":"receipt"},
      {"id":"units-review","from":"units","to":"review"},
      {"id":"receipt-examine","from":"receipt","to":"examine"},
      {"id":"review-witness","from":"review","to":"witness"},
      {"id":"examine-decide","from":"examine","to":"decide"},
      {"id":"witness-decide","from":"witness","to":"decide"},
      {"id":"decide-inspect","from":"decide","to":"inspect"}
    ]
  }]
}
```

## Record, inventory, and state boundaries

- **Shared lifecycle records.** Both the CLI (`critx-workflow`) and stdio server (`critx-workflow-mcp`) emit identical [lifecycle records](/workflow/reference/): `regen.requirement-set/1` for imported specs, [`critx.repo-graph/2`](/workflow/repo-graph/) for repository and GSN blast-radius graphs, `critx.infra-setup/1` for staged runner topologies, `critx.run/1` for stage attempts, `critx.review/1` for passage annotations, and `critx.decision/1` for criterion evaluations.
- **Per-view inventories.** Baseline, per-attempt, and final delivery snapshots maintain distinct `critx.inventory/1` manifests under one [work ID](term:work-id) so later edits cannot overwrite the bytes a check or reviewer examined ([Hand over evidence](/workflow/handoff/)).
- **Decoupled runtime stores.** Local check execution and [lossless context folding](/workflow/context/) require zero background daemons; `critx-context` verifies canonical message manifests in pure Rust, `critx-state` manages file, redb, SQLite, or PostgreSQL knowledge/ledger backends, and `critx-duroxide` resumes [durable release rounds](/workflow/other-commands/#recover-a-round) across worker restarts.

## Locate the owning workspace crate

| Responsibility | Workspace crate | Upstream and downstream boundary |
| --- | --- | --- |
| Lifecycle orchestration, `infra` provisioning, `delegate` workers, GSN CLI, MCP, and release train | `critx-workflow` | Composes policy locks, ReGen CLI transformations, local journals, and CERT checks ([Follow the records](/workflow/reference/)). |
| Requirement set adaptation, database stream bindings, and manual generation/verification | `critx-regen` | Wraps ReGen format/diagram libraries and publishes offline Workflow and CERT manuals ([Generate offline manuals](/workflow/manuals/)). |
| Catalog stages, [verification packages](/workflow/package/), and execution admission | `critx-runners` | Runs installed checks and verifies packages. The optional `critx_runners::engine` module checks capabilities, budgets evidence, and selects eligible steps. [Enrolled local execution](/workflow/change-review/#check-files-and-capture-enrolled-inputs) uses the Linux file ledger and Podman on Linux x86_64. |
| Review Studio UI, ACP agent proposals, and GSN visual editing | `critx-review` | Pairs with Foundation's `critx-protocol` review units ([Review the delivery](/workflow/change-review/)). |
| Loopback history and release-round inspection dashboard | `critx-dash` | Reads frozen plans, cells, and durable attachments read-only ([Examine runs](/workflow/evidence/)). |
| Transactional knowledge stores and execution ledgers | `critx-state` | Supports file, redb, SQLite, and Linux PostgreSQL backends outside delivered inventories. |
| Pure-Rust canonical message folding, byte paging, and SHA-256 manifest verification | `critx-context` | Powers `context portable` everywhere and retained archives on Linux and macOS ([Context management](/workflow/context/)). |
| Durable PostgreSQL release-round replay bridge | `critx-duroxide` | Reconciles external release effects before retry on Linux and macOS ([Release recovery](/workflow/other-commands/)). |

## Inspect locked CritX dependencies

`Cargo.lock` pins [Foundation](https://github.com/CritX-AI/CritX-Foundation) (`critx-wire` and `critx-protocol` `0.4.0`), [ReGen](https://github.com/CritX-AI/ReGen) (`2.2.0` libraries; `critx-workflow infra` also invokes the external `regen` `2.2` CLI for deployment transformations), and [CritX CERT](https://critx.ai/cert/) (`0.3.0`).

With the [sibling checkouts](/workflow/getting-started/#build-requirements) in place, run these commands from the Workflow root in a POSIX shell or PowerShell. Compare the CLI dependencies with the pure Rust `critx-context` core. Its minimal build should list no database backends. See [Build features by platform](/workflow/crates/) for feature selection.

```sh
cargo --config ci/cargo-siblings.toml tree --locked -p critx-workflow --depth 1 -e normal
cargo --config ci/cargo-siblings.toml tree --locked -p critx-context --no-default-features --depth 1 -e normal
```
