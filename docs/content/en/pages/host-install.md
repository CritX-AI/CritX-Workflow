+++
title = "Optimize your harness and install Workflow"
description = "Preview and verify project skills, hooks, and MCP registrations."
assurance = ["critx-workflow:G25", "critx-workflow:G30"]
template = "page.html"
slug = "host-install"
nav = "host-install"
+++

:::lead
Use Workflow’s `host` feature to install project skills, hooks, and MCP servers for Claude Code (`--host claude-code`) or Antigravity (`--host agy`). Preview the proposed paths and permissions before applying the templates.
:::

:::note
[CritX Integrations](https://github.com/CritX-AI/CritX-Integrations) provides optional integrations for Antigravity, Claude Code, OMP, Codex, and Mistral Vibe, plus `herdr` workspace status panes. You can add three-server MCP catalogs, opt-in lossless context templates, cross-family delegation tables, and host hooks or plugins. The Workflow CLI and `critx-workflow-mcp` run standalone.
:::

For interactive tools, [connect an MCP client](/workflow/context/#connect-an-mcp-client). For review proposals, select an Agent Client Protocol (ACP) harness in [Review Studio](/workflow/change-review/#revise-an-assurance-argument). If you use OMP extensions, [coordinate context capture with compaction](/workflow/context/#choose-when-to-fold). Configure builders and critics separately in the [delegation role table](/workflow/agents/#delegate).

`critx-workflow host` writes `critx-host.json` and records each file and JSON addition in `critx-host-install/1` for `host check` and `host uninstall`. A per-user integrity digest under `$XDG_STATE_HOME/critx-workflow` prevents a modified workspace file from escalating `host run` commands.

## Select the examination files

Workflow reads the project named by `--root`. To examine frozen originals through `critx-cert-mcp`, set `CRITX_EXAMINATION_ROOT` to an existing absolute directory outside the project. Neither directory may contain the other. The installer passes that path to CERT on both hosts. With the variable unset, the plan reports that CERT file access is unavailable and omits its server.

## Preview the reconciled installation plan

Run `host plan` first to inspect every file creation, JSON addition, tool binary digest, and deviation without writing to your project.

1. Set `project` to your target checkout's canonical path and `tools` to the directory holding your compiled CritX binaries (`critx-workflow`, `critx-workflow-mcp`, `critx-regen`, `critx-cert`, `regen`), then run `host plan --list` from the Workflow checkout. Expect exit `0` and a complete dry-run listing including `critx`, `critx-assurance`, and `critx-status`; if `critx-workflow-mcp` is omitted, rebuild with `--features mcp` and rerun the preview.

```sh
project=$(cd ../my-project && pwd -P)
tools=$(dirname "$(command -v critx-workflow)")
critx-workflow host plan --host claude-code --root "$project" --tools "$tools" --source-root workflow=. --list
```

```powershell
$project = (Resolve-Path -LiteralPath ../my-project -ErrorAction Stop).Path
$tools = Split-Path (Get-Command critx-workflow).Source
critx-workflow host plan --host claude-code --root "$project" --tools "$tools" --source-root workflow=. --list
```

2. Append `--source-root guidelines=PATH`, `--source-root regen=PATH`, and `--source-root cert=PATH` for the full CritX skill suite. For Antigravity, use `--host agy` to populate `.agents/skills/` and `.agents/plugins/critx/` without changing `~/.gemini`. Workflow checks the sources against Git `HEAD` or `source-inventory.json`. If a tree has uncommitted skill edits or unlisted files, restore the clean checkout before installing.

## Install, verify, and manage the host registration

Apply the previewed plan and verify that every registered suite MCP server starts cleanly and reports its tools.

1. Run `critx-workflow host install --host claude-code --root "$project" --tools "$tools" --source-root workflow=.` (adding `--permissions ask` or `--permissions full` on Claude Code when opting into command allow/ask rules, and `--apply` when running host CLI registration commands). Expect exit `0` and a saved `host-install.json` record; if a target file already differs from the template, `install` preserves the existing file and reports a deviation unless `--fix` is passed to back it up and replace it.
2. Run `critx-workflow host check --root "$project"` to compare every installed file and binary SHA-256 against the record and probe suite-owned MCP registrations over stdio. Expect exit `0`; exit `1` reports drift or disabled servers (repairable via `host check --root "$project" --fix`), while exit `2` indicates an unreadable workspace or malformed installation record.
3. Run `critx-workflow host status --root "$project" --json` whenever you need a single machine-readable snapshot of installed tools, features, services, and active work items, or use `host disable hooks|permissions|mcp --root "$project"` and `host uninstall --root "$project"` to toggle or cleanly remove recorded entries and restore any `--fix` backups.

:::details summary="Permissions levels, Unix process pane, and manual stdio registration"

- `--permissions none` (default) installs session-start and post-tool hooks without altering host permission tables; `ask` adds confirmation rules for `git push`, `gh release`, and `cargo publish` (`AoU-5`); `full` adds allow rules for read-only CritX checks and MCP inspection tools.
- On Unix, `critx-workflow host processes` lists active `critx-*` user units, loopback preview listeners, and [loopback PostgreSQL service containers](/workflow/infrastructure/) (`--watch` drives an interactive terminal pane).
- For MCP clients outside `claude-code` and `agy`, start `critx-workflow-mcp --root ABS_WORKSPACE` directly over stdio as described in [Cross-provider delegation](/workflow/agents/). See the [host reference guide](/workflow/guides/HOSTS.md) for template schemas.

:::
