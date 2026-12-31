# Workflow desktop launchers (Unix)

These Unix launchers open Review Studio for a work ID or source file and open the read-only workspace dashboard using an explicitly pinned `critx-workflow` binary. The default Workflow build supports both launchers.

## Configure and launch

Create an owner-only (`0700`) private directory `$PRIVATE`, run setup once, and invoke `review`, `dashboard`, or `doctor`:

```sh
python3 tools/scripts/setup-workflow-desktop.py --workflow /absolute/bin/critx-workflow --output "$PRIVATE/desktop"
python3 tools/workflow-desktop/desktop.py --config "$PRIVATE/desktop/desktop.json" doctor
python3 tools/workflow-desktop/desktop.py --config "$PRIVATE/desktop/desktop.json" review --root "$PROJECT" chapter
python3 tools/workflow-desktop/desktop.py --config "$PRIVATE/desktop/desktop.json" dashboard --root "$PROJECT"
```

- `doctor` verifies the pinned executable bytes against `desktop.json` without claiming provider readiness or authority.
- `review` scrubs Claude, Anthropic, `herdr`, Bedrock bearer-token, and OMP/Pi profile environment variables (preserving `CLAUDE_CONFIG_DIR`) and sets `CRITX_MEMORY_MODE=none` and `OMP_MEMORY_BACKEND=off` before launching Review Studio.
- `dashboard` opens `critx-workflow dash` read-only (`--run ID` focuses a specific round).

During setup, pass `--launcher PATH` to install a desktop shortcut and `--herdr PATH` to register an optional `herdr` pane host (then pass `--herdr` before `review` or `dashboard` to open a sibling pane; stdio commands such as `doctor` and `release-mcp` refuse pane redirection). Configure agent presets inside Review Studio and browser extensions in their host integration.

## Assurance cases and durable releases

To open a [Dialectical GSN case](../../crates/critx-review/README.md#edit-an-assurance-case) (`critx.assurance-case/2`), pass `assurance-case.json` instead of `chapter` to `review`; select a `critx-workflow` build with `--features mutate` for argument editing and **Challenge** previews.

On Linux or macOS with an enrolled `durable-release` executable, pass `--release EXE --release-state DIR --database-url-file FILE` together during setup to forward operator release commands (`desktop.py --config ... release --help` lists subcommands; `release-mcp` requires a native binary built with `mcp`). Setup starts no background services and records no decision.
