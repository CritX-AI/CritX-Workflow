# Install and manage agent hosts

Attach CritX Workflow skills, hooks, critic agents, and MCP servers to a project workspace for Claude Code (`--host claude-code`), Antigravity (`--host agy`), or both in one command. Host files are declarative templates that name crate commands and absolute tool paths; every check and boundary decision stays in `critx-workflow`. Other harness adapters, including the `herdr` plugin, live in [Integrations](https://github.com/CritX-AI/CritX-Integrations).

## Plan and install a project setup

All commands below require a `critx-workflow` build with the default `host` feature enabled. Only `host plan` and `host install` accept `--scope` (defaulting to `project`) and `--source-root`; `host check`, `host enable`, `host disable`, and `host uninstall` read the workspace installation record.

1. Preview what the installer will write, skip, or flag as a deviation before modifying the workspace:

   ```sh
   critx-workflow host plan \
     --host claude-code --host agy \
     --root /ABS/PROJECT \
     --tools /ABS/TOOLS \
     --source-root workflow=/ABS/critx-workflow \
     --list
   ```

   Add `--source-root cert=/ABS/critx-cert`, `--source-root regen=/ABS/regen`, or `--source-root guidelines=/ABS/critx-guidelines` to include skills from those repositories. Each MCP server entry is registered only when its executable is present in `--tools`; missing server executables are skipped, and building `critx-workflow-mcp` requires `--features mcp`. For Claude Code, pass `--permissions none` (default, hooks only), `--permissions ask` (adds confirmation rules for `git push`, `gh release`, and `cargo publish`), or `--permissions full` (adds the explicit command and MCP tool allowlist shown by `host plan --list`, including `critx-workflow host check *`, which also covers `--fix`). For `--host agy` alone, `--permissions` is noted and skipped because Antigravity stores tool permission presets in user settings (`~/.gemini/antigravity-cli/settings.json`), which `host install` never creates or modifies.

2. Apply the plan and write the installation record (`critx-host-install/1`):

   ```sh
   critx-workflow host install \
     --host claude-code --host agy \
     --root /ABS/PROJECT \
     --tools /ABS/TOOLS \
     --source-root workflow=/ABS/critx-workflow
   ```

   Targets that already match the planned bytes are verified and left untouched. Differing files or foreign MCP entries are preserved and reported as deviations; pass `--fix` to back them up and replace them (`host uninstall` restores those backups), and pass `--apply` to execute any printed host registration commands.

### Files written per host

Both hosts receive `critx` for work selection and `critx-assurance` for developing and challenging assurance arguments. Supply both complete directories under `skills/` in the Workflow source. Files must match Git `HEAD` or, for a source package, `source-inventory.json`. Restore that revision if files are missing, changed or unlisted. Omit a conflicting source if two supply the same skill. To update the skills, repeat `host install` with the new source revision.

| Host | Skills and critic agent | Hooks and settings | MCP registration |
| --- | --- | --- | --- |
| Shared | `critx-host.json` (`critx-host/1`) at project root | `<state>/host-install.json` (`critx-host-install/1`) | Per-user integrity digest under `$XDG_STATE_HOME/critx-workflow` (or `~/.local/state/critx-workflow`; `%USERPROFILE%\.local\state\critx-workflow` on Windows) |
| `claude-code` | `.claude/skills/critx/`, `.claude/skills/critx-assurance/`, `.claude/skills/critx-status/SKILL.md`, `.claude/agents/critx-critic.md` | Hooks and optional permission rules merged into `.claude/settings.local.json` | Servers (`critx-workflow`, `critx-cert`, `regen`) merged into `.mcp.json` |
| `agy` | `.agents/skills/critx/`, `.agents/skills/critx-assurance/`, `.agents/skills/critx-status/SKILL.md`, `.agents/agents/critx-critic/agent.md` | Plugin manifest `.agents/plugins/critx/plugin.json`; `SessionStart` and `PostToolUse` (`write_file\|edit_file`) hooks merged into `.agents/plugins/critx/hooks.json` | Short server keys (`workflow`, `cert`, `regen`) merged into `.agents/plugins/critx/mcp_config.json` so `mcp_critx_<server>_<tool>` names stay under 64 characters |

Workflow's per-user integrity digest binds each workspace's `critx-host.json` so a modified workspace file cannot escalate `host run` profiles; it lives in Workflow's own state directory rather than Antigravity's `~/.gemini` directory, and `host uninstall` removes it.

## Verify, inspect, toggle, and uninstall

1. Verify installed files, tool versions, `PATH` shadowing, and registered MCP servers against the record:

   ```sh
   critx-workflow host check --root /ABS/PROJECT
   ```

   `host check` starts each suite-owned MCP server as named in `critx-host.json` and lists its tools; foreign or owner-disabled registrations are reported without executing them. Pass `--fix` (and `--apply` if registration commands are needed) to reinstall using the recorded arguments.

2. Inspect tools, registered servers, component states, services, and recent work results:

   ```sh
   critx-workflow host status --root /ABS/PROJECT
   ```

   Add `--json` for machine-readable output, or `--wait` to keep the status output open until Enter is pressed.

3. Disable or re-enable a single component without removing the installation:

   ```sh
   critx-workflow host disable hooks --root /ABS/PROJECT
   critx-workflow host enable hooks --root /ABS/PROJECT
   ```

   Replace `hooks` with `permissions` or `mcp` to toggle those entries in place.

4. Remove recorded files, strip recorded JSON entries, restore `--fix` backups, and remove Workflow's per-user integrity digest for the workspace:

   ```sh
   critx-workflow host uninstall --root /ABS/PROJECT
   ```

   Add `--apply` to run any printed host deregistration commands.

## Silence hooks with `CRITX_HOOKS=off`

Installed hooks invoke `critx-workflow host hook session-start|post-tool [--host claude-code|agy] [--root DIR]`. Set `CRITX_HOOKS=off` in the environment to bypass hook execution cleanly with exit code 0 before standard input is read: with `--host agy` (which every installed Antigravity hook passes) it prints `{}` to satisfy Antigravity's JSON-object hook protocol, whereas with `--host claude-code` or without `--host` it prints empty output.

## Review Studio ACP preset for Antigravity

Open `critx-workflow review --package --studio` in a checkout, select a passage and choose **Ask agent**. To find the checkout first, run `critx-workflow --root ./suite review --suite`. The [package review commands](README.md) keep all crates in the same session.

Without an explicit default, Studio prefers the first enabled harness it can locate. Studio checks `agy`, `omp`, `claude`, `vibe`, `codex` and `pi` in that order. Claude, Vibe and Codex prefer their ACP bridges (`claude-agent-acp`, `vibe-acp` and `codex-acp`) and can use their CLIs for a single turn. If none is installed, Studio shows the first enabled choice. Install the selected executable on `PATH` or in your user bin directory before asking a question. An operator catalog in `review-agents.toml` replaces the built-ins.

The Antigravity preset runs `agy acp --include-default-customizations=false`. It selects `gemini-4-neon` at `xhigh` by default; `gemini-4-carbon` and `gemini-4-hydrogen` default to `high`. Studio confirms `plan` mode, model, and thought level before sending the selected text, relevant remarks, and request. It stops if the harness reports a different selection. Only assistant text enters the answer. A proposal leaves the original unchanged.

OMP and Pi offer `openai-codex/gpt-6.3-astra` and `openai-codex/gpt-6-luna`. OMP also offers `openai-codex/gpt-6-sol`. All three models default to `high`. Claude offers `claude-opus-5-5` and `claude-sonnet-5-5`.

Pi reads the supplied text in a single turn with tools, extensions and session persistence disabled. Use the configured models with MCP off in **Agent settings**. For live model discovery or access to the selected MCP servers, choose an ACP harness.

## Delegate a brief from your harness

Use `critx-workflow delegate` to run a task with the worker assigned to a role. The `cli` feature includes this command even without `host`. Supply a trusted TOML table from [Integrations](https://github.com/CritX-AI/CritX-Integrations) with `--config FILE` or `CRITX_DELEGATION_CONFIG`. Workflow never discovers a table in the current checkout.

```sh
export CRITX_DELEGATION_CONFIG=/ABS/delegation.toml
critx-workflow delegate roles
critx-workflow delegate --host omp models
critx-workflow delegate --host omp models deliberate
critx-workflow delegate run review --brief review.md --cwd ./subject
critx-workflow delegate list --limit 5
critx-workflow delegate status RUN
```

Use `--host` or `CRITX_DELEGATION_HOST` to identify the calling harness (`omp`, `codex`, `agy`, `claude`, `pi` or `vibe`). The host selects a preset. The resulting role selects the worker executable. `--host` takes precedence over `CRITX_DELEGATION_HOST`, then active harness markers (OMP, Codex, Antigravity, Pi, Claude Code), then `defaults.host`. A preset can change the worker, model, effort, proxy or speed of an existing role. A table without `hosts` has one implicit `default` preset.

`models NAME` saves a pin for this workspace, table and host; `models auto` clears it. `--preset NAME` overrides `CRITX_DELEGATION_PRESET`, the pin and the host default, in that order. Use `--preset auto` to bypass a pin once. `run` accepts `--model`, `--effort`, `--speed MODE`, `--max-time` (e.g. `10m`) and `--name`. A model override cannot replace an OMP profile.

For GPT roles, choose `standard`, `fast` or `ultrafast` with `--speed MODE`, `CRITX_DELEGATION_SPEED` or the TOML `speed` setting in the preset, role or `[defaults]`, in that order of precedence. Claude roles support `speed` only when Workflow manages `claude-code-proxy`. The `speed` column shows the effective mode in `delegate roles` and the recorded mode in `delegate list` (`-` when unset).

Set `CRITX_WORKSPACE` to use that workspace and its `rc-next/delegations` directory. Otherwise `--root` selects the workspace and runs go to `$XDG_STATE_HOME/critx/delegations` (by default `~/.local/state/critx/delegations`) outside Git. `defaults.runs` overrides either location; relative paths start at the workspace. Keep this directory private: each run stores the brief, worker output and `run.json`, including the selected routing and Git revisions.

Write roles require a linked worktree under `defaults.write_roots` (default `rc-next`). OMP, Antigravity, Mistral Vibe and default Codex writers require the Cargo guard. Set `CRITX_GUARD_SCRIPT` or `defaults.guard_script` if `guarded-validation.py` is not beside the trusted table. Default Codex writers run unsandboxed (`danger-full-access`) and receive the local commit rule. Set `sandbox = true` on a Codex write role to use `workspace-write` and leave edits for the caller to validate and commit. Read roles run isolated and reject `sandbox = false` (Codex passes `read-only` and Antigravity passes `--sandbox`).

For Mistral Vibe, set `agent = "vibe"` on the worker role. Workflow limits isolated reads to `--enabled-tools read_file`, so include file paths in the brief. For writes, Workflow passes `--trust` for that invocation only and requires a linked worktree and the Cargo guard.

To keep Vibe review separate from your coding account, set `CRITX_VIBE_REVIEW_LAUNCHER` to an absolute, operator-controlled packet launcher. For isolated Vibe reads it receives `--packet FILE --output text --model ID --thinking LEVEL --time-limit SECONDS`. Supply a self-contained, sanitized brief with the revision, diff, source context and criteria. The launcher selects its private account and reports the answer on stdout. If it fails, inspect the run; Workflow never retries through your coding account.

Codex roles pass `daybreak=false` by default; set `daybreak = true` on the role to enable Daybreak. `run.json` records the selected value; `stderr.log` keeps worker diagnostics separate from `output.log`. After a successful write run, the dispatcher attempts to remove its temporary Cargo target directory. `CRITX_GUIDELINES` overrides `defaults.guidelines`; use the guidelines checkout root or the rendered `public/agents/all.txt` file. Dispatch and worker exit status grant no lifecycle admission, acceptance or release authority.

## Unix process and service routes

On Unix only, `critx-workflow host processes` lists active suite processes, user units, service containers, and the primary URL of each served page (`--watch` drives the `herdr` pane). `critx-workflow host service` manages the loopback PostgreSQL container used by durable releases; see `critx-workflow host service --help`.

## Boundaries

A host check, hook receipt, or status summary describes only the installed files and supplied bytes; it establishes no domain acceptance and grants no permission to act. No `host` command modifies `PATH`, compiles tools, writes to `~/.gemini`, or authorizes native execution or releases. See the [agent interface guide](https://critx.ai/workflow/agents/) for workspace attachment and review boundaries.
