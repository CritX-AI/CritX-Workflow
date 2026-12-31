# critx-runners

`critx-runners` 0.2.0 executes compiled verification suites, checks retained stage receipts offline, replays verification packages, supervises bounded `pi` invocations through `PiRunner`, and owns the merged `critx_runners::engine` plan-admission and local-execution layer.

In the 0.2.0 eight-crate workspace, the former standalone `critx-engine` crate was merged into `critx-runners` behind optional Cargo features:

| Feature | Platform | Provided capability |
| --- | --- | --- |
| default (empty) | Linux, macOS, Windows | Compiled suite catalog, `critx-runners` CLI (`check`, `run`, `verify`, `package`, `capabilities`), stage containment, and `PiRunner`. |
| `engine` | Linux, macOS, Windows | `critx_runners::engine` plan compilation, capability qualification, evidence-budget checks, and deterministic frontier selection (`petgraph` + `critx-state/execution-ledger`). |
| `files-ledger` | Linux | Private file-backed execution ledger admission, continuity anchoring, and recovery (`critx-state/files-execution-ledger`). |
| `local-exec` | Linux `x86_64` | Bounded native Podman OCI process host layered over `files-ledger` ([local-execution.md](local-execution.md)). |

## Local verification

1. Examine a retained receipt offline without executing anything from the fixture:
   `critx-runners check crates/critx-runners/catalog/fixtures/failed-test/a1-test.json` exits `1` because `fixture::checks::addition` failed (exit `2` indicates a missing or unreadable cited report).
2. Dispatch an installed suite against a prepared local checkout with cached offline dependencies and matching toolchain:
   `critx-runners run foundation --workspace PATH --out NEW_DIRECTORY` (pass `--cargo-config FILE` for sibling overlays and `--scratch DIR` to place build scratch on a chosen volume). Run `critx-runners capabilities` to list installed selections, and inspect stage rows rather than process exit alone.
3. Verify a packaged run:
   `critx-runners verify crates/critx-runners/catalog/fixtures/sample` reproduces the duplicate JSON member on `x86_64` Linux (exit `1` on the `no-duplicate-members` criterion; exit `2` on other targets where that cell is blocked). Use `--out NEW_DIRECTORY` to retain fresh attempts and `--expected-inventory-sha256 HEX` to pin the sender's inventory digest.
4. Package an attempt and its bound closure:
   run `critx-runners run json-keys --workspace PATH --out ATTEMPT` (with `PATH/subject.json`), then `critx-runners package ATTEMPT/a1-json-keys.json NEW_PACKAGE`. Replay pipes the verified original into the installed native scanner; packages never supply commands.

## Compile a plan before execution

Enable `--features engine` to validate capabilities, evidence budgets, and activity dependencies through `critx_runners::engine` before any provider dispatches work ([engine.md](engine.md)). Enable `files-ledger` on Linux for file-backed admission and recovery, and `local-exec` on Linux `x86_64` for enrolled Podman execution ([local-execution.md](local-execution.md)).

## Bounded Pi execution (`PiRunner`)

`critx_runners::PiRunner` runs one `pi` prompt in a private, bounded process group across four modes (`PiMode::{ReadOnly, Json, Rpc, Session}`):

- **Explicit trusted paths and isolation:** `executable`, `cwd`, and any optional `extension` must be absolute host-supplied paths. `PiRunner` creates a private `0700` temporary root (`agent/` and `sessions/`), passes `--offline --no-skills --no-extensions --no-prompt-templates`, strips `GIT_*` variables, and delivers prompts exclusively over stdin.
- **Read-only mode:** `PiMode::ReadOnly` adds `-p --no-session --no-mcp --no-context-files --no-approve --tools read,grep,find,ls`, exports `CRITX_MEMORY_MODE=none` and `CRITX_HOOKS=off`, clears `NECRO_PI_CONTEXT_MODE`, and refuses any extension.
- **Resource bounds:** prompts are capped at 1 MiB, per-stream output (`stdout` and `stderr`) defaults to and caps at 8 MiB, `timeout` defaults to 15 minutes (ceiling 24 hours), and `grace` defaults to 2 seconds (ceiling 30 seconds). Exceeding any limit refuses with `Error::Limit` or terminates the process group.

## Stage containment and interfaces

Library callers use `check_at(record, root, limits)`, `run(id, &RunOptions)`, `run_selected(&RunOptions)`, `run_with(...)`, `verify(root, evidence, &VerifyOptions)`, `Manifest::from_run`, `write_package`, and `stage::launch(Invocation)`. Every stage retains `aN-stage-selection.json` and its input inventory before spawn, followed by a single `aN-stage.json` record and its receipt if launched. Suites and tools are compiled from `catalog/`, never loaded from a package.

Exit codes carry fixed semantics across all commands: `0` satisfies selected obligations, `1` reports a recorded failure, policy failure, or exact mismatch, and `2` reports refusal, missing support, or uncertain evidence (even alongside another failed cell). Only known pre-spawn interruptions admit retry (at most twice); timeouts, assertion failures, and lost status never retry automatically.

<details>
<summary>Platform containment, scanner bounds, and Windows helper verification</summary>

- **Linux:** dispatches inside a dedicated process group with a deadline, recording an inherited bounded cgroup or requesting a bounded systemd user scope via the embedded `scope-exec` helper when available. Process groups alone do not sandbox hostile descendants; choose scratch storage permitting execution.
- **macOS:** enforces the process group and deadline with no memory ceiling and skips power availability checks before dispatch.
- **Windows:** enforces a Job Object memory ceiling and deadline, gives child members up to 2 seconds to exit after the root process finishes, isolates the PDB server endpoint, and sets `VSCMD_SKIP_SENDTELEMETRY=1`. The runner may terminate qualified MSVC helpers (`mspdbsrv.exe` or `vctip.exe` from the setup-selected MSVC host bin directory or a Program Files host bin directory containing a sibling `link.exe`, plus `getmac.exe` or `conhost.exe` from system directories alongside a qualified `vctip.exe`) only after verifying non-redirected start paths and holding process handles through termination. Unqualified lingering members mark the stage incomplete (`containment` reports the failed check). Windows requires Rust `1.100.1`, native MSVC tools, the Windows SDK for the host architecture (`x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`), suite tools such as `cargo-nextest`, and installed Python 3 for Python suites; NTFS junctions share the registry cache without administrator rights or Developer Mode.
- **Native JSON scanners:** `json-keys` counts repeated object keys (reporting invalid syntax as one `invalid-json` finding); `json-syntax` emits SARIF syntax diagnostics while permitting duplicate keys. Both run the embedded native scanner (`tools/json-scan.rs`, digest bound in `configuration.scanner_binary_sha256`, no Python required) over UTF-8, UTF-16, or UTF-32 `subject.json` files up to 64 MiB, nesting depth 990, and 4,300 decimal integer digits.
- **Record limits:** `--max-files`, `--max-file-bytes`, and `--max-total-bytes` override Wire defaults (65,536 files, 256 MiB per file, 4 GiB aggregate); JSON uses Wire's bounded unique-key decoder.

</details>

## Selecting checks and examining stage records

`run_selected(&RunOptions)` dispatches frozen cells under `Basis::Plan` (requiring `dispatch_basis` whenever the protocol mandates an approving critic verdict) or affected portable host suites under `Basis::Workspace` / `Basis::Context`. For example, modifying `critx-cert/src/lib.rs` selects both CERT and Workflow suites, whereas modifying `critx-workflow/crates/critx-review/src/lib.rs` selects Workflow suites alone. Local staging excludes `.git`, `target`, generated test outputs, `.dd-12`, and device-local overlays.

For native Rust test stages, examination reconciles `(binary ID, test name)` pairs in JUnit against the `nextest-population` projection of the discovery run from the same attempt. A test stage earns credit only when it cites exactly one passing discovery run whose test binaries all report status `listed`; unlisted binaries leave discovery and testing unknown (exit `2`), while empty or inconsistent populations fail discovery (exit `1`). Hosts implementing `StageSink::stage` receive `checked: &Report` directly; `deciding_row`, `unknown_beside_failure`, `reason`, `examination_reason`, and `refusal` keep process failures, policy failures, and examination refusals distinct.

<details>
<summary>Cargo configuration bracketing and retained superseded definitions</summary>

### Cargo configuration

Before and after every Cargo stage, the runner enumerates `.cargo/config` and `.cargo/config.toml` from the stage working directory up to the filesystem root plus Cargo home, binding non-source files under role `cargo-configuration` (`cargo-configuration/POSITION-DIGEST.json`, recording position, length, and SHA-256 without copying file bytes). Any file appearing, disappearing, changing, failing to parse, or using `include` records a stage omission (exit `2`). Path patches targeting symlinks are refused rather than followed. Package replay refuses if Cargo would read a configuration absent from the package.

### Retained records

Alongside current catalog definitions, `check` recognizes superseded definitions archived under `catalog/superseded/`:

- `superseded/json-keys-python.toml` and `superseded/json-syntax-python.toml`: earlier Python scanners.
- `superseded/test-stage-completion.toml`: native test stage prior to the discovery-member policy (checked with no member credit).
- `superseded/*-without-configuration-listing.toml`: the seven Cargo tools prior to declaring the `cargo-configuration` role.

Any unrecognized earlier definition refuses with `unrecognised_definition`; examine it with the runner release that installed it.

</details>

## Package evidence

By default, `verify` runs only installed data-only checks. For a trusted code package, pass `--allow-package-code` to build, discover, and test verified sources, patched siblings, and vendored dependencies offline; build scripts, proc macros, and tests execute with your account's normal file and network access rather than inside a sandbox.

On `x86_64` Linux with Rust `1.100.1`, `cargo-nextest`, and `critx-runners` built from this checkout, verify the native demonstration package from `crates/critx-runners` using a scratch output directory with no ancestor `.cargo/config`:

```sh
tar -xf catalog/fixtures/native-sample.tar.xz
critx-runners verify native-sample --preset native --allow-package-code --out "$(mktemp -d)/native-sample"
```

Regenerate `native-sample.tar.xz` on `x86_64` Linux with `python3 catalog/fixtures/make-native-sample.py native-sample.tar.xz` (or `--from-package native-sample` to preserve run IDs and timestamps).

Before binding text reports, the runner rewrites attempt and home directory prefixes to `{attempt}` and `{home}` across native, UNC, verbatim, file-URL, JSON, and XML spellings, refusing reports that still leak the attempt name or the home path's last two components (`output ROLE: not portable`). Tool stderr stays local and unbound. `verify --plan PLAN` checks that runs cite one exact frozen plan and cannot be combined with `--preset`.

## Installed suites

See [catalog/README.md](catalog/README.md) for per-suite scope, revision changes, and target matrices.

- `portable`: `cert-cli`, `cert-combined`, `cert-library`, `cert-mcp`, `foundation`, `mapping-library`, `mapping-render`, `regen-default`, `regen-minimal`, `regen-node`, `regen-python`, `review-base`, `review-render`, `review-store`, `review-studio`, `workflow-cli`, `workflow-combined`, `workflow-default-build`, `workflow-durable`, `workflow-library`, `workflow-mcp`, `workflow-node`, `workflow-runner`, `workflow-shared`.
- `fixture`: `clippy-fixture`, `json-keys`, `json-syntax`, `native-sample`.
- `linux-native`: `critx-engine-files-ledger` (exercises `critx-runners --features files-ledger`), `critx-state-files-receiver-state`.
- `infrastructure-smoke`: `infrastructure-smoke`.
- `extended`: `regen-requirements-cli`, `regen-requirements`.

Database-backed campaigns, external integration-host campaigns, and unenumerated optional components stay outside this catalog.
