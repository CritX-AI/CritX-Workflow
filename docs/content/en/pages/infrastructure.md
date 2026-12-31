+++
title = "Provision runners and verification infrastructure"
description = "Convert a deployment plan and verify the runner startup order."
assurance = ["critx-workflow:G11", "critx-workflow:G25", "assurance:Infra"]
template = "page.html"
slug = "infrastructure"
nav = "infrastructure"
+++

:::lead
Define a runner cell once and check how it translates to a developer workstation or a CI cluster. Workflow uses ReGen to transform the topology and check startup waves before a local provisioner starts services.
:::

Install `regen` for `infra setup`. Use a fresh directory for each output. The default dry run stages a [bound inventory](term:inventory) of manifests, transformation traces and rollout records. You can verify it offline without a container runtime.

```sh
critx-workflow infra init --output ../verify-src --format compose --cell verify-cell --with-postgres --with-validators
critx-workflow infra setup --input ../verify-src/compose.yaml --from compose --to compose,k8s,quadlet,terraform,ansible --output ../verify-bundle
critx-workflow infra verify --bundle ../verify-bundle
```

Inspect `all_targets_deployable` and `review_only_targets` in the setup and verification output to see which staged targets support direct execution. Workflow matches the service names in each target trace against the startup waves and binds every candidate by name, format, byte length, and SHA-256 digest; for NixOS, the canonical JSON is the primary artifact while the separate `.nix` module remains unevaluated.

Check `blocked_fields` for conversion omissions and driver boundaries before invoking a provisioner. Only Compose starts selected services in successive waves, and a combined Quadlet bundle stays review-only rather than forming a single installable user unit; Workflow omits execution commands for review-only targets and refuses `--apply` whenever a bundle contains them, so stage deployable targets separately. Replace the starter image references with approved, available digests and review service commands, credentials, and mounts on the enrolled host before live use.

## Separate deterministic transformation from host orchestration

A dry run lets you inspect service order, mounts and port assignments. To deploy, repeat setup with the selected inputs, a fresh output directory and `--apply`. For teardown, select the live bundle so the provisioner stops dependents first. [Agent delegation](/workflow/agents/) uses a separate role table.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"workflow-orchestration", "title":"Runner provisioning and offline checks",
  "description":"Workflow stages the manifests and rollout waves before any host changes. Only a CLI invocation with --apply starts or stops services.",
  "interactive": false,
  "root":"pipeline", "views":[{
    "id":"pipeline", "title":"Runner provisioning and offline checks", "size":"fit",
    "description":"Workflow stages the manifests and rollout waves before any host changes. Only a CLI invocation with --apply starts or stops services.",
    "layout":{"kind":"architecture","direction":"down"},
    "nodes":[
      {"id":"source","label":"Runner topology","technical":"infra init","data":{"kind":"component","role":"input"}},
      {"id":"regen","label":"ReGen transform","technical":"Manifests and waves"},
      {"id":"infra","label":"Stage the bundle","technical":"critx-workflow infra setup","focal":true},
      {"id":"inventory","label":"Staged files","technical":"inventory.json","data":{"kind":"component","role":"store"}},
      {"id":"apply","label":"Start services","technical":"setup --apply"},
      {"id":"verify","label":"Verify rollout","technical":"infra verify"},
      {"id":"cert","label":"Audit file digests","technical":"critx-cert audit"},
      {"id":"runners","label":"Runner cell","technical":"critx-runners"},
      {"id":"stop","label":"Stop dependents first","technical":"teardown --apply"}
    ],
    "edges":[
      {"id":"source-regen","from":"source","to":"regen"},
      {"id":"regen-infra","from":"regen","to":"infra"},
      {"id":"infra-inventory","from":"infra","to":"inventory"},
      {"id":"infra-apply","from":"infra","to":"apply","label":"Deployable"},
      {"id":"inventory-verify","from":"inventory","to":"verify"},
      {"id":"inventory-cert","from":"inventory","to":"cert"},
      {"id":"apply-runners","from":"apply","to":"runners"},
      {"id":"runners-stop","from":"runners","to":"stop"}
    ]
  }]
}
```

## Scaffold a hardened runner cell

Use `infra init` to generate a deterministic starter stack with digest-pinned container images, read-only root filesystems, dropped Linux capabilities (`ALL`), `no-new-privileges`, non-root user `65532:65532`, healthchecks, and an initial `critx.infra-plan/1` record.

1. Run `critx-workflow infra init --output ../verify-src --format compose --cell verify-cell --with-postgres --with-validators` from your workspace root. Expect exit `0` and a JSON response on stdout with `"ok": true`, `"command": "infra-init"`, and `"entries": 2`; if the command exits `2` with `output_exists`, choose a fresh `--output` directory outside `.critx`.
2. Run `critx-workflow infra verify --bundle ../verify-src` to confirm the scaffolded manifest matches its `critx.inventory/1` digest. Expect exit `0` and `"bundle_kind": "critx.infra-plan/1"`; if verification exits `1` with `binding_mismatch`, regenerate the scaffold into a clean directory rather than editing `inventory.json` by hand.

Choose any of the deployment formats in the table below. For `pod`, request only the runner: one standalone Pod cannot express separate database or validator services. The PostgreSQL host port binds to `127.0.0.1` where requested.

## Transform across targets and verify rollout waves offline

Use `infra setup` to project one source manifest across workstation and cluster formats through `regen`, verify startup-wave dependencies and port or mount collisions, and stage an offline-auditable bundle without mutating the host.

1. Ensure `regen` is installed on an absolute `PATH` directory, registered in `critx-host.json`, or passed explicitly via `--regen /abs/path/to/regen` (relative paths are refused). Check `regen --version` before staging; if `regen` is missing, build it from the pinned ReGen checkout or pass its absolute path.
2. Run `critx-workflow infra setup --input ../verify-src/compose.yaml --from compose --to compose,k8s,quadlet,terraform,ansible --cell verify-cell --output ../verify-bundle`. Expect exit `0`, `"applied": false`, and two ordered startup waves (`verify-cell-postgres` and `verify-cell-validators` in wave `0`, followed by `verify-cell-runner` in wave `1`); if exit `1` reports `rollout_conflicts_detected`, fix the reported port collision, exclusive mount overlap, or dependency cycle in the source manifest and rerun into a new `--output` path.
3. Run `critx-workflow infra verify --bundle ../verify-bundle` to verify every transformed manifest, byte-span trace, `rollout.json`, and `setup.json` against `inventory.json`. Expect exit `0` and `"bundle_kind": "critx.infra-setup/1"`; if exit `1` reports `unlisted_bundle_file` or `binding_mismatch`, discard the tampered directory and restage from the verified source.
4. Run the `result.audit_command` printed by `infra setup` (`critx-cert audit '.../verify-bundle/inventory.json'`) when `critx-cert` is installed. Expect exit `0` from CERT's byte-integrity audit; if an entry fails, inspect which target file changed after staging.

Add `--diagram-depth summary`, `steps`, `structure`, or `full` to `infra setup` when your `regen` binary includes the `diagram` feature and you want multi-depth transformation and rollout diagrams staged under `diagrams/` inside the same inventory-bound bundle.

## Apply wave-ordered provisioning and tear down cleanly

By default, `infra setup` stops after staging (`applied: false`), honoring `AoU-2` and `AoU-5`. Passing `--apply` instructs Workflow to resolve the local provisioner from absolute `PATH` entries, scrub sensitive environment variables, and start services wave by wave.

1. Run `critx-workflow infra setup --input ../verify-src/compose.yaml --from compose --to compose --cell verify-cell --output ../verify-live --apply` on a host with `podman`. Expect exit `0`, `"applied": true`, and a state record under `$XDG_STATE_HOME/critx-workflow/infra/verify-cell/state.json`; if exit `2` reports `driver_unavailable`, install the named driver or omit `--apply` and transfer the staged bundle to the target runner machine.
2. Run `critx-workflow infra status --bundle ../verify-live --cell verify-cell --json` to inspect both the bundle bindings and the persisted cell state. Expect exit `0` with `"status": "applied"` in `result.cells`; if `result.cells` is empty, check that `XDG_STATE_HOME` matches the environment used during `--apply`.
3. Run `critx-workflow infra teardown --bundle ../verify-live` without `--apply` first to preview the reverse-wave stop sequence (`wave 1` runner before `wave 0` database and validators). Expect exit `0` and `"applied": false`; verify the planned teardown command matches the target cell.
4. Run `critx-workflow infra teardown --bundle ../verify-live --apply` to stop and remove the cell's services. Expect exit `0` and `"status": "torn_down"`; if a container or unit fails to stop (`exit 1` with `effects: "partial"`), inspect the container runtime directly before removing state directories.

:::details summary="Supported deployment formats and local --apply drivers"

| Format (`--from` / `--to`) | Canonical artifact | Local `--apply` driver | Role in the CritX toolchain |
| --- | --- | --- | --- |
| `compose` | `compose.yaml` | `podman compose` or `podman-compose` | Developer laptop and single-host verification cell |
| `quadlet` | `runner.container` | User unit staging + `systemctl --user daemon-reload` (Linux) | Rootless workstation daemon managed by systemd |
| `k8s` / `pod` | `k8s.yaml` / `pod.yaml` | `kubectl apply -f` or `podman kube play` | Ephemeral CI namespace or local Podman pod rehearsal |
| `nixos` | `nixos.json` + `configuration.nix` | Staged offline for review | Declarative Linux runner appliance |
| `ansible` | `playbook.yaml` | `ansible-playbook -i localhost, -c local` | Enrolled bare-metal lab runner configuration |
| `terraform` | `main.tf` | `tofu` or `terraform` | Cloud or lab runner infrastructure state |
| `puppet` / `chef` / `salt` | `init.pp` / `default.rb` / `init.sls` | Staged offline for target CM agents | Fleet configuration-management handoff |
| `json` / `yaml` / `toml` | `workload-spec.*` | Canonical data representation (`regen convert`) | Version-controlled neutral topology source |

:::

:::details summary="Manage a standalone loopback PostgreSQL service for durable release rehearsals"

When rehearsing durable release rounds on Unix without a full verification cell, `critx-workflow host service` manages a single loopback-only (`127.0.0.1:55432`) PostgreSQL 17 container under Podman with `C.UTF-8` builtin collation and owner-only (`0600`) credential files. Without `--apply`, every action prints its reconciled steps and changes nothing.

1. Run `critx-workflow host service install postgres` to preview volume, secret, and container creation; append `--apply` to create and wait for readiness. Expect exit `0`; if `podman` is missing or port `55432` is occupied, install Podman or pass `--port N`.
2. Run `critx-workflow host service database release-rehearsal --apply` to create an isolated role, database, and connection URL file for `critx-workflow-release`. Expect exit `0` and the relative URL file path; pass that file to `--database-url-file` during durable release rehearsals.
3. Run `critx-workflow host service status postgres` to inspect container health and databases, or `critx-workflow host service uninstall postgres --apply` to remove the container while preserving the volume (use `purge --apply` only when discarding data permanently).

:::

## Scope and boundaries

`critx-workflow infra` stages deterministic configurations, checks static rollout invariants, and invokes local provisioners when `--apply` is given; it does not enroll remote runners across a network, bypass `AoU-2` runner ownership, or grant [release authorization](term:release-authorization). Once a runner cell is running, verify its installed suites with `critx-runners capabilities`, [orchestrate agent builders and critics](/workflow/agents/), or [package check attempts](/workflow/package/) for cross-host reproduction.
