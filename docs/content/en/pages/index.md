+++
title = "CritX Workflow"
description = "Follow a change from its verification plan to the evidence handoff."
assurance = ["critx-workflow:G1", "assurance:ADD", "assurance:ProjectModes"]
template = "page.html"
slug = ""
nav = "overview"
+++

:::lead
When a requirement changes, you need to know which checks still apply to the delivered code. CritX Workflow records the plan, source revision, test population and reviewer judgments together. It stages the original files so a recipient can check the same evidence offline.
:::

:::actions primary=true
- [Start a new project](/workflow/getting-started/#new-project)
- [Use an existing checkout](/workflow/getting-started/#existing-project)
- [Keep the checkout unchanged](/workflow/verification-routes/#quickstart)
:::

[Verification routes for C, C++, and Rust](/workflow/verification-routes/) show how to select tests, analysis, bounded model checking or proof for each claim. On the Guidelines `V1`–`V5` scale, `--target-strength V3` targets systematic boundary and configuration testing.

```sh
critx-workflow --root service project migrate --target-strength V3 --output adoption
critx-workflow --root service project recipe --from adoption --output review-inputs
```

Inspect the proposed checks and gaps in `service/adoption/migration-plan.json`. Use the recipe and inventory in `service/review-inputs` to identify the inputs for a recipient. Add reports when they are available.

## Agentic workflow enhancements

A new agent session can start from the current revision, recover earlier decisions and identify which checks a change affects.

- **[Repository graphs](/workflow/repo-graph/)** connect code and assurance claims to SHA-256 digests. Start with `repo-graph brief`, inspect architectural overlays, partition writes across disjoint worktrees and plan merges. Use `verify --incremental --plan-only` to see which checks to rerun.
- **[Lossless context management](/workflow/context/)** preserves immutable transcripts and tool results, including Pi JSONL trees. On Linux and macOS, `context search` uses FTS5 and `context expand` retrieves the original bytes. Hierarchical summary DAGs retain the source offsets across compactions.
- **[Cross-provider delegation](/workflow/agents/)** dispatches builders to isolated worktrees with write fences. Configure `delegate` for `agy`, `codex`, `vibe`, `claude`, `pi` or `omp` and assign an independent critic profile from another model family.
- **[Harness optimizations and host install](/workflow/host-install/)** reconcile MCP catalogs, plan-check hooks and skills at project or user scope. Preview changes with `host plan`, apply them with `host install` and detect drift with `host check`.
- **[Provision runners and infrastructure](/workflow/infrastructure/)** explains how ReGen deterministically projects a workload into manifests for local containers and remote runner cells. Verify the manifests and startup order before provisioning.

You can [draft and challenge a GSN argument](/workflow/assurance-driven-development/#draft-case) before creating a repository. For a mission in an existing checkout, freeze the plan, request a critic and run the selected checks before review and handoff.

```sh
critx-workflow work mission plan.json --base HEAD
critx-workflow work --work-id mission-01 --critic
critx-workflow run mission-01
critx-workflow review mission-01 --studio
critx-workflow handoff mission-01 --output ../handoff
```

## Coordinate the CritX verification lifecycle

The CritX toolchain separates policy, execution, and examination so an agent or runner cannot redefine its own acceptance rules.

| Lifecycle boundary | Owning component and verifiable handoff |
| --- | --- |
| Policy to planning | **Guidelines** fixes the mandatory risk floor, workspace lints, and required verification activities in `critx-guidelines.lock` at a trusted policy commit. |
| Requirements and topologies | **ReGen** converts requirements (Markdown, ReqIF, Sphinx-Needs, SysML v2) and deployment stacks (Compose, Quadlet, Kubernetes, NixOS, Terraform, Ansible, Puppet, Chef, Salt) deterministically while measuring any element loss. |
| Cross-tool byte identity | **Foundation** binds every input, report, and manifest to a portable logical key, byte length, and SHA-256 digest in `critx.inventory/1` (`critx-wire` and `critx-protocol`). |
| Orchestration and delegation | **Workflow** and **Integrations** provision [verification cells](/workflow/infrastructure/), dispatch [isolated worktree builders and cross-family critics](/workflow/agents/), execute pinned `critx-runners` suites, fold [conversation context](/workflow/context/) losslessly, and bind [Review Studio](/workflow/change-review/) judgments to delivered bytes. |
| Independent examination | **[CritX CERT](https://critx.ai/cert/)** audits the [staged handoff](/workflow/handoff/) offline against the recipient's own policy and pins without executing supplier code; human domain owners retain acceptance and release authority. |

## Run an end-to-end engineering change

1. Run `critx-workflow capabilities` in a [prepared Git checkout](/workflow/getting-started/) to verify enabled operations (`work`, `run`, `infra`, `review`, `handoff`); if an expected provider appears under `result.unavailable`, check the [platform feature matrix](/workflow/crates/) before starting.
2. [Select a work profile](/workflow/workflows/) proportionate to the change (`quick`, `change`, `mission`, or `release`), [challenge safety or security claims in GSN](/workflow/assurance-driven-development/) before coding, and [provision or verify the runner cell](/workflow/infrastructure/) when testing across environments.
3. Dispatch [isolated agent workers or an independent plan critic](/workflow/agents/), execute `critx-workflow run WORK`, and [reconcile expected test discovery against stage receipts](/workflow/evidence/); if a required stage is blocked or unexecuted, treat the obligation as unmet rather than passing.
4. Judge delivered [review units](term:review-unit) in [Review Studio](/workflow/change-review/), evaluate criteria with `critx-workflow decide WORK`, and run `critx-workflow handoff WORK --output ../handoff` (or [package repeatable checks](/workflow/package/)) for offline CERT examination.

Inspect [Workflow's crate architecture](/workflow/architecture/) or [Workflow's own GSN assurance case](/workflow/product-case/) to check how each boundary is verified.

:::heading level=2 id=example-projects
Engineering projects
:::

[Reconstruct four cyber-physical incidents](/workflow/examples/) in the browser: replay telemetry, inject channel delays, test restart latches, and trace requirements from ReqIF and SysML v2 to recorded host checks.

:::native-projects engineering=true
:::

## Open-source integrations

[Examine four upstream software interfaces](/workflow/integrations/) against pinned sources and formal harnesses. Trace where a component test ends and the surrounding scheduler, message bus or storage policy takes over.

:::native-projects integrations=true
:::

CritX Workflow is source available under the Sustainable Use License 1.0 (SUL-1.0).
