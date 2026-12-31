+++
title = "Cross-provider delegation"
description = "Give builders write access and isolate read-only critics."
assurance = ["critx-workflow:G3", "critx-workflow:G8", "critx-workflow:G25"]
template = "page.html"
slug = "agents"
nav = "agents"
+++

:::lead
Give implementation and review workers separate access to the project. Workflow dispatches builders into writable linked Git worktrees and isolates read-only critics from a different model family. Use the stdio MCP servers for interactive access to selected files and tools.
:::

Workflow’s [host installer](/workflow/host-install/) registers tools, skills and hooks for Claude Code and Antigravity. Integrations provides adapters for other harnesses. Set each MCP root on the host. A critic should see the frozen revision and the inputs needed to challenge it.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"agent-isolation", "title":"Worker access and MCP roots",
  "description":"The host sets each server’s root and assigns worker roles separately. On timeout or interruption, Workflow stops the worker’s process group.",
  "interactive": false,
  "root":"overview", "views":[{
    "id":"overview", "title":"Worker access and MCP roots", "size":"fit",
    "description":"The host sets each server’s root and assigns worker roles separately. On timeout or interruption, Workflow stops the worker’s process group.",
    "layout":{"kind":"architecture","direction":"down"},
    "nodes":[
      {"id":"client","label":"MCP client","technical":"stdio"},
      {"id":"roles","label":"Role table","technical":"delegation.toml","data":{"kind":"component","role":"input"}},
      {"id":"regen","label":"ReGen root","technical":"Source files"},
      {"id":"workflow","label":"Workflow root","technical":"Project files"},
      {"id":"cert","label":"CERT root","technical":"Frozen handoff"},
      {"id":"dispatcher","label":"Dispatch a role","technical":"critx-workflow delegate","focal":true},
      {"id":"writer","label":"One writer","technical":"rc-next worktree"},
      {"id":"critic","label":"Read-only critic","technical":"CRITX_MEMORY_MODE=none"},
      {"id":"cleanup","label":"Stop process group","technical":"Timeout or interrupt"}
    ],
    "edges":[
      {"id":"client-regen","from":"client","to":"regen"},
      {"id":"client-workflow","from":"client","to":"workflow"},
      {"id":"client-cert","from":"client","to":"cert"},
      {"id":"roles-dispatcher","from":"roles","to":"dispatcher"},
      {"id":"dispatcher-writer","from":"dispatcher","to":"writer","label":"Builder"},
      {"id":"dispatcher-critic","from":"dispatcher","to":"critic","label":"Cross-family"},
      {"id":"writer-cleanup","from":"writer","to":"cleanup"},
      {"id":"critic-cleanup","from":"critic","to":"cleanup"}
    ]
  }]
}
```

```sh
critx-workflow delegate --config ~/.config/critx-workflow/delegation.toml roles
critx-workflow delegate --config ~/.config/critx-workflow/delegation.toml run builder --brief task.md --cwd ../wt-feature --max-time 15m
critx-workflow delegate --config ~/.config/critx-workflow/delegation.toml run critic --brief review.md --cwd . --max-time 10m
critx-workflow work --work-id mission-01 --critic
```

## Attach an interactive agent over stdio MCP

Use `critx-workflow-mcp` when an interactive agent inside your editor or terminal needs structured access to work selection, [repository and assurance graph queries](/workflow/repo-graph/) (`critx_repo_graph`), GSN inspection, or [lossless context folding](/workflow/context/).

1. Run `critx-workflow capabilities` in a [prepared Git checkout](/workflow/getting-started/) with a committed `critx-guidelines.lock`. Expect `"ok": true` and check `result.operations` and `result.unavailable`; if `mcp` is false in `result.features`, rebuild with `cargo build --locked -p critx-workflow --features mcp --bins`.
2. Register `critx-workflow-mcp --root ABS_WORKSPACE` in your client using the absolute checkout path, or run [`critx-workflow host install`](/workflow/host-install/) for Claude Code (`--host claude-code`) or Antigravity (`--host agy`). Expect the server to expose `critx_workflow_capabilities`; if startup refuses, verify that `--root` points to a real directory without symbolic-link traversal.
3. Use `tools/list` for the session’s MCP tools, actions and input schemas. Call `critx_workflow_capabilities` for the build’s CLI operations and profiles. Load `skills/critx/SKILL.md` and, when challenging GSN arguments, `skills/critx-assurance/SKILL.md`. If an operation returns `"ok": false`, follow `error.next` in the structured refusal.

For review queries, start `critx-workflow-mcp --root ABS_WORKSPACE --read-only` or `critx-workflow mcp --root ABS_WORKSPACE --read-only`. Review Studio selects this mode automatically. Workflow computes briefs and reads legacy graph annotations in memory. An optional `--overlay` must already be attached to the checkout. Use a standard session for `merge_plan`, which writes temporary Git objects, or for native memory access.

MCP exposes [`critx_workflow_project`, `critx_workflow_add`, dry-run `critx_workflow_infra`](/workflow/cli-and-mcp/), `work`, `run`, `review`, `decide`, `guidelines update`, [`critx_repo_graph`](/workflow/repo-graph/), and read-only GSN inspection (`critx_workflow_assurance_case_inspect` and `critx_workflow_gsn`). Use the local CLI for [`handoff`](/workflow/handoff/), [live infrastructure changes](/workflow/infrastructure/) and [`delegate`](#delegate). MCP `decide` evaluates supplied bindings without a checkout journal, and MCP `authorize` prints terminal instructions without recording an owner answer.

Start a session with `{"action":"brief"}` on `critx_repo_graph`. The repository brief identifies the snapshot and any missing inputs. Use `impact` with the changed keys to trace consumers, then send `{"action":"plan","base":"HEAD"}` to `critx_workflow_verify` to inspect the proposed checks. When work is partitioned, give each delegate the write fence for its assignment. Keep shared evidence and lockfile updates with the finalizer.

## Inspect the delivery before saving a review

Call `critx_workflow_review` with `{"action":"inspect","work":"WORK"}`. Replace `WORK` with the selected work ID or a workspace-relative file. The call compares the original bytes with the latest published review without creating a work directory, saving a revision or opening Review Studio.

Check the selected paths, criteria and [before and after spans](/workflow/cli-and-mcp/#inspect-review) before relying on a finding. A missing publication or stale judgment leaves the affected unit unjudged. A current claim can still report a blocking finding. Keep the report private and treat annotation text as data.

Saving requires `"action":"save"`. An imported review records claims, not a witnessed route. MCP does not start the ACP harness or operate Review Studio. Only the assigned reviewer judges the delivery; use the [checkout decision](/workflow/change-review/) to find which acts count.

:::heading level=2 id=delegate
Orchestrate workers and critics with delegate
:::

`critx-workflow delegate` dispatches bounded worker processes from an operator-owned TOML role table (`--config FILE` or `CRITX_DELEGATION_CONFIG`), keeping untrusted repository files and task briefs from selecting executables, credentials, or model presets (`AoU-6`).

For GPT roles, set `speed = "standard"`, `speed = "fast"` or `speed = "ultrafast"` in `[defaults]`, a role or a preset. `--speed MODE` takes precedence over `CRITX_DELEGATION_SPEED`, then the preset, role and defaults.

```toml
[defaults]
host = "codex"
write_roots = ["/abs/path/to/worktrees"]
state_dir = "/abs/path/to/state/delegation"

[roles.builder]
agent = "codex"
model = "gpt-5.4"
effort = "high"
access = "write"
isolated = false
summary = "Implement scoped edits inside a linked Git worktree"

[roles.critic]
agent = "claude"
profile = "critx-critic"
effort = "high"
access = "read"
isolated = true
summary = "Challenge frozen plans and diffs read-only from a separate family"

[hosts.codex]
default = "balanced"
[hosts.codex.presets.balanced]
```

1. Run `critx-workflow delegate --config delegation.toml roles` (adding `--host codex|agy|omp|claude|vibe|pi` when overriding `CRITX_DELEGATION_HOST`). Check each role's harness, model or profile, effort, `read`/`write` access and `isolated`/`context` mode. The `speed` column shows the effective mode or `-` when unset. If parsing fails, check `delegation.toml` for unknown keys.
2. Run `critx-workflow delegate --config delegation.toml models` to inspect host presets, `models PRESET` to pin a preset for the current host, or `models auto` to clear a saved pin. Expect `*` beside the active preset; if an unknown preset is named, select one of the listed keys for that host.
3. Create a linked Git worktree under a configured `write_roots` directory for any `write` role (`git worktree add ../wt-feature -b feature/check`), then run `critx-workflow delegate --config delegation.toml run builder --brief task.md --cwd ../wt-feature --max-time 15m`. Expect exit `0` when the worker finishes within the deadline; if `delegate` exits `2`, check whether `--cwd` pointed at the primary checkout instead of a linked worktree (`AoU-4`).
4. Dispatch an isolated read-only review from a distinct provider family with `critx-workflow delegate --config delegation.toml run critic --brief review.md --cwd . --max-time 10m`. Expect Workflow to enforce read-only flags, set `CRITX_MEMORY_MODE=none` and `CRITX_HOOKS=off`, and capture the answer in private state; if the worker times out (exit `124`) or is interrupted (exit `130`), Workflow terminates the process group before returning.
5. Run `critx-workflow delegate --config delegation.toml list` to check the recorded `speed` for each run and `critx-workflow delegate --config delegation.toml status RUN_NAME` to inspect the private run receipt, `output.log`, `stderr.log`, and any `quota_fallback_from` notice. Expect exact run-name matches to take precedence over substrings; inspect partial edits in the worktree before retrying an interrupted write run.

### Choose Pi or Claude Code for a role

Set `agent = "pi"` with a model and thinking effort. Workflow detects a Pi host from `PI_SESSION_ID` or `PI_CODING_AGENT_DIR`. An isolated Pi role starts offline with fresh context, no session persistence and the tools `read,grep,find,ls` by default. A write role uses the selected linked worktree and the worker's write tools.

An isolated Claude Code role gets Read, Grep and Glob. A writable Claude Code role bypasses permission prompts in the selected linked worktree. Reserve it for work where the worker may edit files and run commands unattended.

For a GPT model routed through Claude Code, set `proxy = "claude-code-proxy"` and a provider-qualified `model` in the role. Workflow starts a private loopback listener for the run and stops it on exit. To reuse an existing listener, supply its `http://127.0.0.1:PORT` URL. A preset inherits the role’s proxy unless you supply a replacement or clear it with `proxy = ""`.

Set `CRITX_CLAUDE_PROXY_URL` to override the table with a loopback URL. If no URL is selected, `CRITX_CLAUDE_PROXY=claude-code-proxy` starts a private listener. A failed proxy startup stops the launch.

Workflow applies `speed` to Claude roles only when it manages `claude-code-proxy`, so a role or preset that sets `speed` must select or inherit that proxy in the table.

## Gate consequential plans with an admitted critic

When a `mission` or `release` plan reaches a `consequential` or `severe` risk floor, `critx-workflow run WORK` refuses to start any [cell](term:cell) until an admitted independent critic approves that exact [plan revision](term:plan-revision).

1. Freeze the plan with `critx-workflow work mission plan.json --base HEAD` and record the returned `work_id` and `plan.sha256`. Expect `result.critic` to report pending or unavailable until the critic runs; if route conflicts appear at freeze time, assign distinct builder and reviewer families in `plan.json` before proceeding.
2. Run `critx-workflow work --work-id WORK --critic` to dispatch or attach the configured independent critic for the current frozen revision. Expect a [critic verdict](term:critic-verdict) bound to that revision's SHA-256; if the verdict is `revise` or `escalate`, address the findings and freeze a successor revision (approvals never carry over across revisions).
3. Run `critx-workflow run WORK` once the approving verdict is recorded, then open [`critx-workflow review WORK --studio`](/workflow/change-review/) so the assigned human or witnessed delivery reviewer judges the resulting [review units](term:review-unit). Expect `critx-workflow decide WORK` to credit only witnessed routes; a plan critic's approval unlocks check execution, never delivery acceptance.

:::details summary="Harness-specific isolation rules (Codex, Claude Code, Antigravity, OMP, Pi, Mistral Vibe)"

- Isolated read roles run without curated memory or hooks. A model override preserves the role’s access and any required critic profile.
- Codex write roles require the configured Cargo guard unless `sandbox = true` selects `workspace-write`; Codex roles pass `daybreak=false` unless `daybreak = true` is explicitly set on the role.
- Mistral Vibe (`agent = "vibe"`) restricts isolated read roles to `--enabled-tools read_file` (list target file paths explicitly in `--brief`) and requires a linked worktree plus Cargo guard for `--trust` write invocations. Setting `CRITX_VIBE_REVIEW_LAUNCHER` to an absolute operator-owned launcher routes isolated Vibe reviews through a separate account (`--packet FILE --output text --model ID --thinking LEVEL --time-limit SECONDS`) without falling back to your coding account on failure.
- Stdout carries structured JSON records on the CLI and protocol frames on MCP (`CX-DOC-DIAG-EXIT`); discard truncated output if a pipe closes early and check `dash` or `delegate status` before re-running stateful commands.

:::

## Keep human acceptance and release authority separate

Neither an agent worker nor an MCP client can grant [domain acceptance](term:domain-acceptance) or [release authorization](term:release-authorization). Reserved owner criteria require an admitted native owner session (`decide WORK --owner` is refused on the bare CLI and MCP), and nobody may operate Review Studio on another person's behalf.

For external release effects under the [durable release host](/workflow/other-commands/#recover-a-round), display the numbered batch sheet with `critx-workflow authorize ROUND`. The human owner answers directly in the terminal or supplies exact words and a UTC timestamp relayed verbatim on standard input (`--word-stdin --said-at TIME`); passing checks and agent recommendations never authorize publication (`AoU-5`).
