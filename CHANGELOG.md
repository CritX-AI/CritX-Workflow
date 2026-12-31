# Changelog

## Workflow packages 0.2.0

On Linux and macOS, `durable-sqlite` enables workstation missions and release rounds with embedded SQLite. The `durable-release` feature supports SQLite and PostgreSQL release histories, owner answers and dashboard inspection. The `engine` feature of `critx-runners` now provides plan admission and step selection through `critx_runners::engine`. Local Podman execution still requires Linux x86_64.

Workflow 0.2.0 uses ReGen 2.2.0, CritX CERT 0.3.0 and CritX Foundation 0.4.0. [Resolve the locked dependencies](README.md#resolve-the-locked-dependencies) with `ci/cargo-siblings.toml`, then build with `cargo --config ci/cargo-siblings.toml build --locked --offline -p critx-workflow -p critx-runners`. The ReGen default and minimal runner suites now use revision 2, which excludes the retired `regen-assets` package.

## Hephaestus suite 0.1.0

This suite includes the Workflow packages at 0.2.0 and `critx-review` at 0.1.0.

Select a work profile for a quick check, a change with requirements, a reviewed plan, or a release. `work` records the inputs, `run` selects the matching checks while keeping every attempt (including failures and skipped checks), and packaging lets another party repeat a check; CritX CERT examines the supplied evidence.

Review a delivery or a single document in the studio by selecting a passage, annotating it, and saving a revision without modifying the original; applying an edit remains a separate action. `decide` reports which criteria hold current support, which passages still need review, and which judgments carry independent run evidence.

Use `critx-workflow review --package` to review a package or `critx-workflow review --suite` to review a suite. The studio supports Antigravity (`agy`) through the Agent Client Protocol (ACP).

For a combined release, `critx-workflow-release train prepare`, `assess`, and `check` compare the selected commits, planned checks, supplied evidence, and outgoing files; a passing check never authorizes a release. Routine CI and single-product releases require no train.

Train preparation invokes Cargo from the volume root with the selected Cargo home, so Cargo configuration between the volume root and temporary files does not apply while configuration at the volume root itself still does. On Windows, it matches Cargo's ordinary drive and network paths to the selected source packages; when grafts or a shallow checkout block planning, the refusal names the Git file with an ordinary Windows path.

`guidelines update --from ../critx-guidelines` synchronizes a checkout's policy lock and, for Cargo projects, its workspace and member lint settings, distinguishing a policy revision from a wording change in the guide.

The offline manual follows four engineering projects based on public sources: Isolette, cFS monitor, F Prime Health, and S-CORE delivery. Open any conversion step to inspect which requirement values it preserves or drops, follow an element across files, copy a deep link, or use Back to return to the step. The recorded Isolette review lets you try passage selection and judgment without a running studio or assistant. The manual opens in dark mode with Light and Use device setting available under Reading options.

### Limits of this release

- A matching name in `reviewer.json` identifies a local studio session without authenticating the person. Judgments and waivers can coexist on one item; an unstated act earns no credit and blocks no stated judgment from counting. With a review journal, `decide` surfaces a person's claim on a still-unjudged item and names the studio or dispatch action for the planned route; without a review session, closing decisions appear as unchecked rather than counted. MCP attaches no journal, so use the CLI for the checkout's decision. Independent examination requires the host's bindings for the examined review, requirements, and dispatch admission/receipt pairs without authenticating the actor.
- `critx-workflow authorize ROUND` displays a release round's sheet and, with `--batch NAME@N-CODE --allow` or `--deny`, records the owner's answer for that group in a build with the durable release round on Linux x86_64. The MCP authorize tool prints the command and records nothing; answering transmits nothing until the resumed round sends what the answer covers.
- The privacy command requires owner-only file modes for its restricted mapping and refuses on Windows before writing either output.
- The runner enforces a memory ceiling through a Windows job object or a bounded Linux cgroup or systemd scope; on macOS, and on Linux without either mechanism, it enforces the deadline with no memory ceiling. On macOS, the runner skips power availability checks before dispatch.
- Platform results describe only the commit, system, features, and suites named in the release record; a local run establishes no fleet transfer, cleanup, or durable recovery, and a nextest termination alone does not establish which members ran.
- Package verification runs installed checks. `--allow-package-code` lets Cargo stages build and test packaged sources with the recipient's file and network access, keeping only dependency resolution offline; without a preset or plan, skipping a packaged code cell for lack of this flag exits with code 2.
