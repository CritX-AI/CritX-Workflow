# critx-duroxide

`critx-duroxide` 0.2.0 runs replay-deterministic engineering missions and durable release rounds against immutable execution histories on Linux and macOS. Enable `durable-sqlite` for embedded workstation histories with no database server, or use `OpenProvider` with an enrolled PostgreSQL schema for multi-peer plan execution and release rounds.

| Feature / mode | Backend | Scope |
| --- | --- | --- |
| `durable-sqlite` | Embedded bundled SQLite (`rusqlite` `0.41.0` via `critx-state/durable-sqlite`) | Single-workstation missions (`critx.duroxide.mission/1`), child workflows (`verify-campaign/1`, `delegated-work/1`, `context-compact/1`), native SQLite ledger publishing, and workstation release rounds. |
| default (`OpenProvider`) | PostgreSQL (`duroxide-pg` `0.1.35`, `sqlx` `0.8.6` native-TLS) | Shared-schema native plan execution (`critx.duroxide.{plan,frontier,step,wake}/1`) and enrolled PostgreSQL release rounds (enabled by `critx-workflow`'s `durable-release` feature on Unix). |
| `local-exec` | `critx-runners/local-exec` bridge | Connects the Linux `x86_64` native OCI process host to PostgreSQL observations. |

## Run a workstation mission

From the [Workflow CLI](../../docs/content/en/pages/other-commands.md#resume-engineering-work-on-a-workstation), run `critx-workflow mission --sqlite PATH` with `bootstrap` once for a new history and `submit` for a plan; keep the adjacent `.history` file beside the database and pass the original request ID to `status` and `reconcile` after an interruption.

In Rust, construct `SqliteSelection::new` with an absolute path (or `sqlite:///absolute/path.db`), a lowercase `critx_...` namespace, deployment binding digest, retained history digest, ledger ID, and mission ID under an owner-only (`0700`) directory. `SqliteProvider` holds an exclusive lock on `<path>.lock` (mode `0600`; a second writer gets `Error::Busy`) and enforces WAL, `synchronous = FULL`, foreign keys, `BEGIN IMMEDIATE`, and a busy timeout of at least 5 seconds. Call `SqliteProvider::bootstrap` once; reopen with `SqliteProvider::open`, which verifies the genesis binding and tables and fails closed rather than silently creating a replacement history.

Wrap the provider in `Arc` for `EngineeringMissionHost::new`, which runs `critx.duroxide.mission/1` and registers three replay-deterministic child workflows backed by trusted `EngineeringActivities`:

| Workflow | Host responsibility | Recorded durable state |
| --- | --- | --- |
| `critx.duroxide.verify-campaign/1` | Execute one attempt per stage in dependency order and retain logs externally. | Stage and artifact digests, keeping test failures and refusals distinct. |
| `critx.duroxide.delegated-work/1` | Resolve a linked Git worktree and an absolute command on Linux with `procfs`. | Attempt fence, process identity, and exit observation (grants no verification credit). |
| `critx.duroxide.context-compact/1` | Resolve the verified capture manifest, supply raw chunks, and retain derived bodies. | Projection receipt plus one to three linked `critx.context.summary-dag/1` tiers (grants no review or release authority). |

`submit(request_id, &intent)` is idempotent for identical canonical bytes (changed bytes under the same ID return `Error::Conflict`), capped at 64 steps, 256 attempts, and 256 KiB of canonical data with upfront reservation against the 64 MiB receipt ceiling. Replay consumes recorded timestamps, GUIDs, and receipt digests; raw logs and transcripts remain external.

Start `worker(activities, concurrency)` (1–64 workers) and await `run(grace_ms)` to handle `SIGTERM`, `SIGINT`, or `shutdown_token().cancel()`, draining or abandoning leases and checkpointing WAL. `ChildGroupGuard` signals delegated process groups with `SIGTERM` before escalating to `SIGKILL`; a cancellation request alone never releases a worktree holding an unresolved writer.

### Observe, reconcile, and publish on SQLite

`status`, `wait`, and `watch` (starting at `MissionCursor(0)`, up to 128 changes per page) read only committed state. Use `checkpoint` and `branch` to continue remaining steps in a fresh host-supplied linked worktree, `steer` to redirect at the next step boundary, and `cancel` to cancel child workflows first.

When `wait` returns `HeldUnknown`, call `reconcile` with the original `SubmissionHandle`: it commits the initial start only if reservation, queue, and history confirm no claim occurred; claimed effects require explicit fence evidence via `reconcile_attempt` or `reconcile_delegate` (which verifies process-group termination). For governance waits, call `wake` with the recorded key and revision; undated waits occupy no timer or worker, and expired deadlines refuse.

For native ledger transactions on SQLite, `SqliteProvider::publisher` supplies a `TransactionInput` and `SqlitePublisher` under the ledger lock so head, immutable objects, request receipt, and outbox entry commit atomically.

## Inspect and resume durable release rounds

The `critx-workflow` crate's `durable-release` feature enables `critx-duroxide` on Unix for both SQLite (`EngineeringActivities::train`, `SqliteProvider::admit_round`, `wake_round`, `retain_round_object`, `round_object`) and enrolled PostgreSQL (`OpenProvider::admit_round`, `observe_round`, `capture_round`, `capture_at`, `wake_round`) release histories. Exported handoffs keep verbatim LF-delimited `journal.jsonl` and `objects/<sha256>` bytes while hosts derive `status.json` and `inventory.json`.

Before resuming a round, run `critx-workflow-release train status ROUND` to read the journal and enqueue fence without starting a worker ([DURABLE-HANDOFF.md](../../docs/public/guides/DURABLE-HANDOFF.md)). A fenced `not_found` may reflect either a queued start or an interrupted enqueue; `wake_round` never issues a duplicate start for that fence, and a completed orchestration alone establishes neither probe verification nor retirement closure.

## Shared PostgreSQL provider and upstream contract

Native PostgreSQL admissions bind histories to `critx.duroxide.plan/1`, `critx.duroxide.frontier/1`, `critx.duroxide.step/1`, and `critx.duroxide.wake/1`, exposing read-only `OpenProvider::capture_plan`, `capture_operation`, `observe_operation`, and `reopen_admission` (never minting an execution permit).

- **Upstream pins:** `duroxide` `0.1.30` (default features disabled), `duroxide-pg` `0.1.35` (`PostgresProvider::new_with_config`, `MigrationPolicy::{ApplyAll, VerifyOnly}`), `sqlx` `0.8.6` (`postgres` + `runtime-tokio-native-tls`, shared with `critx-state/pg-store`), and bundled `rusqlite` `0.41.0` for workstation mode.
- The registry package `critx-vendor-duroxide-pg` `0.1.35-critx.1` enables `sqlx-postgres/chrono` directly to avoid a SQLite link conflict with `rusqlite`. Its [provenance](../../vendor/duroxide-pg-0.1.35/CRITX-PROVENANCE.json) identifies the upstream archive. The Rust sources, migrations and provider identity retain upstream version `0.1.35`.

<details>
<summary>PostgreSQL bootstrap, frontier admission, evidence budgets, and recovery semantics</summary>

### Bootstrap and verify-only open

Construct `NativeSelection::new` from operator configuration (PostgreSQL URL, lowercase `critx_...` schema, deployment/TLS binding digest, retained history enrollment digest, ledger, mission, and `pool_max` in `1..=256`; `Debug` redacts the URL). Open and bootstrap verify `DUROXIDE_PG_POOL_MAX` against enrollment without mutating process environment. `OpenProvider::bootstrap` requires mission/store/provider-scoped `Manage` authority (`bootstrap_authority`) on an absent schema; interrupted bootstrap holds for operator reconciliation. `OpenProvider::open` is strictly verify-only and fails closed on missing history, changed bindings, or mismatched migrations. Separate bootstrap DDL and runtime DML database roles, and never run two `DurableExecutor` replicas with the same node ID.

### Frontier admission and evidence reservation

Scheduling uses exclusively `CompiledPlan::ready_in` (from `critx_runners::engine`), honoring per-operation limits, capability concurrency, and the 64-active global ledger ceiling. One PostgreSQL transaction locks the ledger, loads the complete bounded history (`4,096` request/object rows, 8 MiB per object, 64 MiB aggregate), validates the delta via `critx-state`'s sealed `PreparedTransaction`, reserves prospective `EvidenceRequirements` ([evidence-budget.md](evidence-budget.md)), and commits objects, receipts, CAS head, and outbox atomically. Only a confirmed `COMMIT` of a new start mints a non-cloneable `StepPermit` (`StepPermit::read_identity()` yields read-only `Arc<PermitIdentity>`). `ActivityOutcome::Run` binds validated `critx.run/1` bytes; `ActivityOutcome::Effect` binds closed `critx-effect-observation/2` attestations and raw bodies. Process exit `0` or Duroxide completion never substitutes for protocol validation or domain acceptance.

### Recovery and expiry retirement

Outbox enqueue happens outside PostgreSQL; a `Sending` or `Unknown` fence blocks blind retries (`NotFound` is never proof of failed enqueue). Never resubmit an uncertain identity to another provider or SQLite. Pause, resume, and cancel latch durable native controls before transport; expired leases receive a replacement fence and `Unknown` state before qualified reconciliation. Empty frontiers park on `critx.duroxide.wake/1`, and expired grants or deadlines retire still-reserved unstarted activities as `Skipped` under `critx-execution-expiry/1` within the 4,096-turn orchestration bound.

</details>

## Verification and Kani bounds

Deterministic unit tests exercise selection, URL redaction, history identity, delimiter-safe IDs, closed messages, and the outbox invariant that `Sending`/`Unknown` never authorizes a second start. The [recorded Kani proof run](proofs/production.json) pins the outbox and observation-ordinal harnesses (excluding SQLite workstation missions).

To validate a live PostgreSQL deployment against a throwaway schema, set `CRITX_DUROXIDE_TEST_PG_URL` (or `CRITX_DUROXIDE_TEST_PG_URL_FILE`) and `CRITX_DUROXIDE_TEST_PG_SCHEMA` and run the ignored `tests/retained_provider.rs` suite starting with `plan_capture_returns_all_and_only_matching_attempts_at_one_revision` (which seeds synthetic fixture store `fixture-ledger` and mission `fixture-mission`). Never point integration tests at a live production schema; qualify bootstrap/verify-only role separation, concurrent two-peer A/B/C execution, duplicate-request idempotence, crash recovery across commit/enqueue/ack boundaries, revocation/expiry retirement, malformed-result rejection, and database-loss fail-closed behavior independently on the target environment.
