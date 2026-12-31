# critx-state

`critx-state` 0.2.0 provides typed native governance, curated knowledge stores, lifecycle record retention, and provider-neutral execution ledgers across file, `redb`, `SQLite`, and `PostgreSQL` backends, plus the bundled `durable-sqlite` SQLite dependency shared with `critx-duroxide`.

Default features are empty so file-backed stores, solo human ownership, curated knowledge, and pure progress readers build with zero database or policy-engine dependencies. The [Workflow requirements record](../../docs/requirements.md) defines the `DD` and `AC` identifiers cited in source and test doc comments.

## Features and backends

| Feature | Backend / capability | Notes |
| --- | --- | --- |
| default (empty) | File store (Unix and local Windows NTFS), `records`, `governance`, `knowledge`, `lifecycle`, `progress`, `review`. | Zero DB or Casbin dependencies. |
| `redb-store` | Embedded `redb` `4.4.0` transactional store. | Single dedicated local database and writer transaction. |
| `sqlite-store` | Embedded bundled SQLite (`rusqlite` `0.41.0`) knowledge catalog. | Immediate transactions; requires a C compiler. |
| `durable-sqlite` | Shared bundled `rusqlite` `0.41.0` (`fallible_uint`) + Unix `rustix/fs` for `critx-duroxide`. | Requires a C compiler; used by workstation missions and release rounds ([run a workstation mission](../critx-duroxide/README.md#run-a-workstation-mission)). |
| `pg-store` | Async PostgreSQL (`sqlx` `0.8.6`, `runtime-tokio-native-tls`) in `critx_state_v1.{catalog,blob,receipt}`. | Shares native-TLS backend with `duroxide-pg`; separate `bootstrap`, `create`, and verify-only `open`. |
| `multi-user` | Team roles, additional humans, and quorum selectors via pinned `casbin` `2.20.0` (`team-model.conf`). | Default-deny, deny-overrides; private enforcer cannot be disabled. |
| `execution-ledger` | Provider-neutral `PreparedTransaction`, `TransactionInput`, `TransactionPublisher`, `TransactionOutcome`, `StepPermit`, and release reducers. | No OS adapter or DB dependency. |
| `files-execution-ledger` | Linux private-root file execution ledger (`execution-ledger` + `rustix`). | Separate from `critx-duroxide` PostgreSQL ledgers. |
| `files-receiver-state` | Linux native file receiver intake (`rustix`). | Pure progress readers remain in default features. |

## Lifecycle records, typed bytes, and host trust

Use `FileStore::retain_record` to store validated lifecycle originals and `RecordSnapshot::capture` to inspect immutable references without opening a writer (`ValidatedRecord::read` validates baseline, attempt, and delivery views per `critx-protocol`).

`critx_state::records` encodes canonical JSON through `critx-wire` and enforces unique-key decoding with strict bounds (8 MiB per record, 1 MiB per content item, 4,096 entities, JSON depth 32, selector depth 8, and 32 clauses per selector). `validate_state_payload` and `validate_state_record` verify pinned offline schemas (`StateRecordKind::ALL`), `critx-native/2` envelopes, and versioned `critx-native-dispatch/1` journals (refusing unversioned prerelease journals).

`HostTrust` is an in-process host attestation seam, not a credential verifier: non-deserializable handles (`AuthenticatedPrincipal`, `Capability`, `AuthenticatedVote`, `GateEvidence`, `HostAuthority`, `SemanticReviewAdmission`, `PreparedCommit`, `CommitRequest`) cannot be fabricated from JSON. Every mission maintains a durable identified human owner (`expiry == u64::MAX`); agent delegates cannot hold human roles or vote, and ownership never implies `RequestExecution`, `Disclose`, domain acceptance, or external-operation authority. `HostTrust::attest_semantic_review` and `ReviewStore::prepare_decision` bind `critx.review/1` records without granting acceptance authority.

<details>
<summary>Transaction atomicity, Unix/Windows file stores, and backend custody</summary>

### Transactions and recovery

Each logical store has one authoritative backend; never double-commit across files and a database. The first commit binds the store permanently to its governing mission.

- `prepare_initialize`, `prepare_change`, `prepare_policy_rebind`, and `prepare_decision` emit sealed `PreparedCommit` values whose `request(governance, now)` rechecks live native authority inside the writer transaction against the expected head `(revision, digest)`.
- Reusing a request ID with identical expected head, digest, and authorization replays deterministically; changed bindings return `Error::RequestConflict`. On `Publication::Uncertain`, call `reconcile(request, binding)` with the original sealed request rather than creating a new write.
- Native file catalogs use `critx-state-head/2` and `critx-execution-head/2` with a content-addressed compressed binary radix `receipt-index/` (up to 256 branch reads, no lifetime commit cap) and exclusive `.native/writer-lock` (never stolen; remove manually only after confirming no writer is alive). Earlier `/1` catalogs fail closed with no automatic migration.

### Unix and local Windows NTFS file stores

On Windows NTFS, `open` and `open_objects` require a local drive root strictly below the canonical user profile or Workflow state directory (`XDG_STATE_HOME/critx-workflow` or `HOME/.local/state/critx-workflow`), refusing UNC paths, mapped network drives, reparse points/junctions, reserved names (`NUL.json`, trailing dots/spaces, `~N` short names), and case collisions. On Unix, immutable objects use exclusive create + sync + readback + ancestor directory sync; on Windows, writes stage under `.native/`, sync/close, and `persist_noclobber` (catalog replacement uses `std::fs::rename` with up to eight 10 ms retries on sharing violations; Windows directory entries are not fsynced). Windows support covers the lifecycle journal; agent-profile saves, native context/memory roots, Linux execution ledgers, and native release signing remain Unix/Linux features.

### Transactional knowledge backends

`KnowledgeStore::open` selects the file catalog; `KnowledgeStore::with_backend(assets, store, backend)` pairs `redb` or `SQLite` heads/receipts with `FileStore::open_objects` immutable assets; `PgStore::knowledge_view(assets, optional_pin)` captures a consistent PostgreSQL head or historical pin for reads and mutations. All three database backends retain entry JSON and Markdown files in the private root alongside database state; back up both together.

</details>

## Priority-ordered domain lookup

Use `critx_state::knowledge::lookup::{lookup, Layer, Query}` with 1–32 distinct stores ordered by precedence (such as mission, project, team, then domain) to resolve overrides and inspect `shadowed_by` provenance (`Query::Inspect` returns the winning body and all matching revisions; `Query::Search` scans titles and bodies for a 1–1,024 byte case-sensitive literal across up to 4,096 candidates, 1–200 hits per page, with `cursor` revalidation).

An empty store leaves lower layers visible. A required layer reporting `denied`, `unavailable`, `stale`, or `unindexed` sets `held: true` and withholds results; optional layers degrade cleanly while corrupt catalogs or assets always fail closed. File pins resolve within 4,096 parent links; transactional backends resolve committed blobs. See the [CLI and MCP walkthrough](../critx-workflow/README.md#look-up-a-domain-rule).

## Git-friendly knowledge lifecycle

A host-selected knowledge store root organizes versioned files cleanly while isolating local admission state:

- `store.json`: derived Git-friendly projection (never an import-authority file; repaired via `repair_manifest` when `manifest_is_current` detects drift).
- `entries/<entry-id>/<revision-digest>.json` and `content/<digest>.md`: immutable revisions and UTF-8 narrative bodies.
- `snapshots/<digest>.json`, `events/<digest>.json`, `events/purge-<digest>.json`, and `archive/<digest>.json`: immutable active inventories, persistent tombstones, receipts, and verified purge archives.
- `receipt-index/<prefix>/<digest>.json` and `.native/` (gitignored): authoritative head, replay index, writer lock, and staging files.

Changes use `add`, `revise`, `purge`, and `restore`. Purges verify archive readback before publishing persistent tombstones that filter older pins and survive restores; only explicit authorized `Restore` reintroduces a retired entry. `Attachment` constrains live or pinned access, entry allowlists, and read/write/disclosure ceilings (`constrain_to` forbids widening). Restricted originals remain external references supplied via `HeldExternal::supply` after archive-read authorization.

## Execution custody

`execution-ledger` supplies provider-neutral `PreparedTransaction`, `TransactionInput`, `TransactionPublisher`, `TransactionOutcome`, and non-cloneable `StepPermit` (`read_identity()` yields read-only `Arc<PermitIdentity>`) for both `files-execution-ledger` and `critx-duroxide`. Publishers hold the ledger lock over the complete bounded execution population, verify authority, fences, concurrency, and reserved settlement capacity, and mint a `StepPermit` only after confirmed commit of a new start.

`Settlement::Run` and `Reconciliation::Run` bind validated `critx.run/1` records (`ValidatedRecord`, with an optional completion timestamp on reconciliation). Non-success transitions (`NoEffect`, `Stopped`, `Unknown`, and `Settlement::Failed`) require closed `critx-effect-observation/2` attestations (`ArtifactBinding` and exact bytes), and expiry retirement binds `critx-execution-expiry/1` across unstarted reserved activities (`Skipped`). See [critx-runners/engine.md](../critx-runners/engine.md) for the shared engine admission contract.

## Local verification

Place the matching sibling checkouts beside Workflow at `../ReGen`, `../critx-foundation`, and `../critx-cert` and [resolve the locked dependencies](../../README.md#resolve-the-locked-dependencies); the repository's committed `Cargo.lock` resolves sibling crates as path dependencies via `ci/cargo-siblings.toml`. Run these commands from the Workflow repository root:

```sh
cargo --config ci/cargo-siblings.toml test --locked -p critx-state --no-default-features
cargo --config ci/cargo-siblings.toml run --locked -p critx-state --example knowledge_lifecycle --no-default-features
cargo --config ci/cargo-siblings.toml test --locked -p critx-state --no-default-features --features multi-user
cargo --config ci/cargo-siblings.toml test --locked -p critx-state --no-default-features --features redb-store
cargo --config ci/cargo-siblings.toml test --locked -p critx-state --no-default-features --features sqlite-store
cargo --config ci/cargo-siblings.toml test --locked -p critx-state --no-default-features --features durable-sqlite,execution-ledger
cargo --config ci/cargo-siblings.toml check --locked -p critx-state --all-features
```

Local tests do not qualify `redb`, `SQLite`, or `PostgreSQL` for remote TLS, failover, replication, migration, or power loss.
