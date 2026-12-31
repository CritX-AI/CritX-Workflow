# Run the x64 release campaign

Use the CachyOS desktop to compare the same working-tree snapshot on native Linux, an offline Debian container and a standard Windows 11 account in WinBoat. The controller records per-stage receipts, checks nextest populations with CERT and seals the resulting files for offline examination. Run from the Workflow checkout.

## Inspect the plan on any host

```sh
lab=tools/test-environments/orchestrate-x64-campaign.py
python3 -I -B "$lab" --mode release --dry-run
```

Python 3.11 or newer reads [the campaign settings](x64-cachyos-winboat.toml) and the installed suite definitions in this tree. The plan shows the native triples, gates and stage names without opening a connection or creating state. Add `--mac-host HOST --mac-user USER` to include an Apple silicon runner.

## Prepare the desktop and guests

Keep the six Git roots together under one parent. Use the spelling `ReGen`, `critx-cert`, `critx-foundation`, `critx-guidelines`, `critx-integrations` and `critx-workflow`. The controller records each HEAD and packages the current bytes of tracked files, including uncommitted edits. Untracked files and private state directories stay out. Use `--commits FILE` to compare all six HEADs with an existing JSON map of directory names to full commit IDs. The input archive digest identifies the bytes actually tested.

Use the [native setup guide](README.md) for the ordinary Linux account, active systemd user manager, SSH keys, known hosts and WinBoat storage. The Windows account needs a native x64 Python on its SSH PATH as `python`, MSVC and the Windows SDK. The controller checks workstation type, build, architecture and account privileges. Keep the port forward on `127.0.0.1:2222`. Supply `--identity PATH` for an explicit private key. The optional Mac needs `python3` on its SSH PATH.

Each environment needs matching `critx-runners`, native Rust toolchains and components, nextest, offline Cargo dependencies, Python and Node. Prepare the rootless `localhost/critx-test:debian13-amd64` image with these tools and an accessible offline cache. The image runs with a read-only root and no network.

For rehearsal and release, install the following tools on the Linux controller.

- Put `critx-workflow`, `critx-runners` and `critx-cert` on PATH. The CERT build needs the test, assurance case and ADD readers. Supply cargo-deny with a local advisory database and the locked dependencies for all workspaces. The campaign installs sibling overlays in the unpacked copies and runs cargo-deny offline.
- Provide the pinned nightly with Miri, cargo-fuzz and the Clang runtime, Kani, Lean and Lake. Cache both Lean projects and their toolchains, including Lean 4.33.0 for ReGen.
- Install the Rust WebAssembly target, wasm-bindgen, VSCodium (`codium`), unzip, sha256sum and cmp. Install Chromium and Firefox under `/usr/bin` and set `PLAYWRIGHT_MODULE` to the absolute path of Playwright Core 1.62.1’s `index.mjs`.

## Run the campaign

```bash
lab=tools/test-environments/orchestrate-x64-campaign.py
options=(--root .. --windows-user runner --winboat-container winboat --winboat-storage "$HOME/.winboat")
python3 -I -B "$lab" --mode preflight "${options[@]}"
python3 -I -B "$lab" --mode rehearsal "${options[@]}"
python3 -I -B "$lab" --mode release "${options[@]}"
```

Select the actual container name, storage and account in the options. Each run repeats preflight. The controller checks the Linux doctor, a guarded user-service invocation and completion, the local image ID, sibling commits and remote admission. Preflight stops there. Rehearsal selects four portable suites, both extended suites and ten seconds per fuzz target. Release selects all 24 portable and both extended suites on each host and 3,600 seconds per fuzz target in bounded sessions.

When the Linux gates are selected, the controller checks their tools and Playwright package before dispatch. A missing tool, empty test selection or failed command leaves the run incomplete. A successful rehearsal provides no release credit.

## Resume or narrow a pre-release run

Use `--resume-from DIR` to continue from a run under `--state`. Supply its directory name or path, or use `--resume-from latest` to select the newest run with `campaign.json` and `inputs.tgz`. The controller writes a new run and leaves the earlier files intact.

The controller compares SHA-256 digests of tracked files with the archived inputs. It combines `critx-workflow repo-graph impact` with Cargo dependencies across the four Rust workspaces and maps embedded files to the packages that read them. It tracks inputs used only by the controller, individual suites or Linux gates separately. If a changed workspace file has no known owner, a graph query fails or a workspace setting such as `critx-guidelines.lock` changes, the controller selects all packages in that workspace and their dependents.

Catalog edits rerun the suites that use the changed definitions, the suites that build or test `critx-runners` or `critx-workflow`, and the `fuzz` gate. If the runner on PATH has a different catalog digest, the stage builds a runner from the snapshot.

Edits confined to `crates/critx-runners/tests/` rerun the suites for `critx-runners` and its Cargo dependents, along with Workflow’s Clippy, `add-bundle` and `fuzz` checks. Cargo builds these integration tests separately from the runner binary, so receipts for unrelated suites remain eligible for reuse.

Changes to the runner’s source, build script, manifest, compiled catalog helpers, dependencies or embedded `nextest.toml` affect every suite. The controller sets `repo_graph_impact.runner_binary_affected` and `force_runner_bootstrap` to `true` in `campaign.json`. Each subsequent resume in the chain builds the runner from the snapshot on any stage with pending suites.

The controller reuses receipts only from the same campaign mode. It rechecks complete attempts left by an interruption and runs CERT on each discovery and JUnit pair. On `linux-x64`, suite and gate recovery also requires a matching guard digest and paired admission and completion receipts showing that each command settled. The controller reruns affected, failed, incomplete or missing checks. A remote stage with all selected suites verified needs no input transfer.

Use `--stages` and `--suites` with comma-separated names from the mode’s dry run. Supplying `--suites` skips the repository-wide Linux gates. Each runner attempt has its own output directory.

Add `--keep-build-cache` to retain Cargo build files in `<state>/build-cache/<stage>` locally or `build-cache-<stage>` in the remote lab. On Linux and macOS hosts and VMs, the worker uses a temporary `--scratch` directory to keep the runner’s `TMPDIR` outside `$HOME`. Its Cargo configuration points to `<cache>/build-dir` by absolute path, so the worker can remove scratch on exit. Windows workers use the cache for scratch, and containers use its `/cache` mount.

To recheck two suites on Linux and in the container, use the desktop options above.

```bash
python3 -I -B "$lab" --mode release "${options[@]}" --resume-from latest \
  --stages linux-x64,container-x64 --suites foundation,regen-default --keep-build-cache
```

Each of these four options sets `incremental` to `true` in `campaign.json` and `summary.json`. Check `selected_stages` and `selected_suites` in the summary, then compare `reused_suites` with `executed_suites` for each completed stage. The summary also identifies the source run, impact analysis and reused gates.

For release evidence, run the full release command without these options. Check for `"incremental": false` and `"status": "release_passed"` before importing the bundle.

## Match the checks to release activities

Use the release column of `critx-guidelines/verification.json` for the selected revision. The table groups the campaign gates by the 16 activities they support. A gate can provide evidence for several activities. Independent review remains outside the automated run.

| Release activity | Campaign gates and evidence |
| --- | --- |
| Requirement trace | `trace` runs each available `ci/check_trace.py` against a temporary Git index of the captured files. |
| Documentation | `chromium` and `firefox` exercise the generated Workflow manual headlessly. The captures cover the browser checks in `ci/manual-browser.mjs`. |
| Rust formatting | `rustfmt` checks each Rust workspace. |
| Rust lints | `clippy` compares Workflow’s lint sites and runs Clippy across the other Rust workspaces. |
| Dependency policy | `cargo-deny` checks cached advisories, bans, licenses and sources for each locked graph. |
| Linux nextest | `linux-nextest` uses the Linux suite runs. CERT compares the bound discovery population with the corresponding JUnit report. |
| Native portable suites | `native-portable` runs the portable catalog on each selected native target. |
| Native extended suites | `native-extended` runs both extended ReGen suites on each selected native target. |
| Kani | `kani-wire` runs each stem from Foundation’s `crates/critx-wire/proofs/results/jobs.tsv` in a separate guarded scope with the row’s `wall_limit` and `memory_mib`. `kani-protocol` selects the protocol crate and `kani-regen-route` selects `route::formal` in `regen-formats`. |
| Lean build | `lean-build` builds Foundation’s model and runs its audit. ReGen’s Lean checker replays its model during agreement checking. |
| Lean and Rust agreement | `lean-rust-agreement` feeds the retained `cases.tsv` from Foundation’s conformance program to its Rust executable. ReGen’s checker uses the release CLI built from the same snapshot. |
| Miri | `miri` runs library tests for the two Foundation packages in the allowlist. |
| Fuzzing | `fuzz` records time, executions and corpus digests per Workflow target. |
| Independent delivery review | No automated gate establishes reviewer independence. The ADD test uses synthetic review data. |
| GSN completeness | `gsn-completeness` runs `ci/cert_gate.py case` for each captured root assurance case. CERT examines the case and bound originals. |
| ADD handoff | `add-bundle` runs the candidate delivery CLI test with `CRITX_CERT_BIN`. The test seals its fixture and runs `critx-cert verify add-bundle.json --reader critx.add-bundle/2 --input inventory.json`. This checks interoperability. A release candidate needs its own bound handoff. |

### Inspect the packaged extensions

ReGen’s `extensions/regen-inspector` produces the VSIX, both browser archives and the Firefox source archive. The controller records their digests in `inspector-packages.json`. The `vscodium` gate runs the Rust and pairing tests against the inspector and unpacked VSIX, then checks the installed extension ID using isolated VSCodium directories. The Chromium check tests archive integrity. The Firefox check rebuilds from the source archive with a fresh target directory, verifies `SHA256SUMS` and compares the rebuilt ZIP byte for byte. The headless manual checks exercise the site separately from the extension packages.

The controller runs Integrations’ `ci/compat` with each of the seven host plugin paths and `--validate` to check the Workflow runner catalog mappings, then renders `themes/argent` with ReGen and verifies the dark and light VSCodium theme outputs in `argent-theme-packages.json`.

### Reconcile native tests

For each suite with discovery, the controller selects the final attempt’s `discover/report` and `test/report`. It checks each file’s length and SHA-256 against its own run receipt during collection and again before CERT examines `discovery.json` and `junit.xml`. The raw local discovery file can include machine paths and stays outside the evidence bundle.

When at least one required test passes and only Rust `#[ignore]` tests remain unknown, `summary.json` records their count by suite in the stage’s `ignored_tests` field.

## Import the receipts

Use the printed run directory under `~/.local/state/critx/x64-campaign` or the selected `--state`. The top-level `summary.json` records progress. A failed run leaves the last completed stage and private logs. Inspect the failed command and guard receipts before repeating the run. Windows stores active jobs under `%LOCALAPPDATA%\CritX\lab`. A failed transfer can leave a private job directory there.

For a completed release, import `bundle/` intact under a fresh release evidence prefix. Bind its `inventory.json` to the outer inventory using its byte length and the `inventory_sha256` in the run summary. Retain all members at their inventory-relative keys. The inner summary identifies the input archive and each returned `evidence.tgz`. Keep the original archives in private custody for replay. Check the recorded commits and input digest against the candidate before reusing results. The inventory binds evidence and grants no release authority.

## Inspect a local incremental campaign

Use `critx-workflow verify --incremental --plan-only` to inspect cell hashes and stage selection. A target triple may select both a container and a native host. Add `--stages linux-x64` to select the host alone. Workflow keeps the campaign, attempt originals and sealed inventory under `.critx/verify/`. A failed, missing or all-ignored population earns no reuse. A required ignored case stays unknown even when the remaining required cases pass.

Use the existing campaign controller for enrolled remote transports, runner bootstrap and the full repository gate groups. A local plan reports those outstanding obligations. The release evidence still needs the entire fresh unfiltered selection.
