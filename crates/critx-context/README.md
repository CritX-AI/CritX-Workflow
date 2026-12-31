# critx-context

`critx-context` 0.2.0 preserves original conversation messages, Pi v3 JSONL session trees, and large tool outputs when an agent session outgrows its context window. Every retrieved range authenticates its bytes against SHA-256-addressed chunks, and every fold or summary DAG cites exact raw source ranges.

Default features are empty so the archive engine, in-memory storage, canonicalization, and logical transfer compile with zero database or OS dependencies. Hosts supply logical scope, exclusive storage, provider access, and prompt assembly. The portable archive originated in the Integrations Rust LCM implementation at `cf5d4bb39ab2a019c851878ba4e46fad3a1262a4`.

## Features and platform support

| Feature | Platform | Capability |
| --- | --- | --- |
| default (empty) | Linux, macOS, Windows | `Archive<S: Storage>`, `MemoryStorage`, canonical capture, Pi JSONL parsing, observations, `project_latched`, `SummaryDag`, and logical transfer. |
| `unix-store` | Linux, macOS | `native::NativeStorage` with descriptor-relative no-follow opens, `0700`/`0600` custody checks, exclusive locking, atomic no-replace rename, and `fsync` (`UnsupportedPlatform` elsewhere). |
| `redb-catalog` | Linux, macOS | Enables `unix-store` and pins `redb` `4.4.0` for disposable, bounded metadata catalogs (`begin_catalog_rebuild`, `rebuild_catalog_step`, `catalog_hint`). |
| `sqlite-index` | Linux, macOS, Windows | Derived SQLite FTS5 search (`context_search`) using bundled `rusqlite` `0.41.0` (in-memory or private `.fts5.sqlite` sidecar; requires a C compiler). |

## Archive boundary and core operations

`Scope { installation, subject: Session(id) | Mission(id) }` carries logical identifiers only. `CanonicalCapture::from_messages` and `from_canonical_json` bind exact canonical unique-key JSON arrays (up to 8 MiB, 10,000 messages, depth 32, and 100,000 parser nodes) using `critx-wire` digests. `Storage::admit_creation` requires an empty unpublished private namespace before creation or import; native callers must use `stage` and `publish` rather than opening an empty visible directory.

- `Binding::writable`, `Archive::create`, `open`, `open_bound`: validated logical attachment that refuses nonempty unbound roots.
- `capture`: writes immutable 256 KiB SHA-256 chunks, a scope-bound manifest with raw-source digest, and an immutable journal entry before atomic head publication.
- `status(cursor, limit)` and `checkpoint(resume, limit)`: `status` pages up to 200 journal headers in memory without verifying payloads; `checkpoint` saves an immutable page link reusable across reopens and appends (local metadata outside logical transfers).
- `read_range` and `read_text`: authenticate the manifest and every touched chunk before returning up to 16 KiB (`read_text` rejects mid-codepoint offsets).
- `begin_source_verification` / `verify_source_step` and `begin_archive_verification` / `verify_archive_step`: incremental SHA-256 verification (1–16 chunks per step) that constructs `WholeSourceEvidence` or `WholeArchiveEvidence` only upon completion.
- `record_curation`, `curation`, `project`: store user exclusions as immutable receipts without altering raw chunks; projections require recorded or imported receipts in the archive.

Measured resource refusals return `Error::Budget(LimitDetails { resource, budget, observed, ceiling })`; callers may still match `Error::Limit`.

## Preserve producer output and Pi sessions

For producer output above 4 KiB, open an observation with `begin_observation` (`ObservationWriter::append` and `finish`) before assembling prompts. A writer accepts up to 64 MiB, publishes 256 KiB chunks as they fill, and returns an `ArtifactReceipt` only after manifest and head publication (aborting or encountering an append error refuses publication). Receipts bind byte count, SHA-256, a 2,048-byte UTF-8 preview (exit code, diagnostic lines, head/tail slices), and producer completeness (`Complete`, `Truncated`, or `HostVisibleOnly`).

Pass raw Pi session JSONL to `capture_pi_jsonl` (8 MiB input and canonical view limits, 10,000 entries, depth 32, 100,000 nodes). Version 3 entries preserve explicit parent-child trees; legacy versions 1 and 2 receive deterministic linear links:

- `PiCaptureMode::ActiveLeaf`: follows the selected branch (defaulting to the terminal entry), applying the latest compaction checkpoint and branch-local edits.
- `PiCaptureMode::FullTree`: retains every entry in file order, including abandoned branches, edits, metadata, and parent links.

Both modes archive the complete original JSONL alongside the canonical view in one head update. Every projected item cites its 1-indexed line, 0-indexed raw byte offset, line-ending-excluded length, and prefix digest so later appends preserve earlier identities. Zero-message journal entries mark raw byte sources readable via range reads or whole-source verification.

## Search, expand, and summarize with raw byte provenance

`peek_text` pages UTF-8 ranges with range evidence, and `context_expand` takes a manifest or chunk digest plus byte offset to return up to 16 KiB on character boundaries with its half-open manifest interval. On Unix, `extract_to_file` writes up to 64 MiB to a host-admitted private absolute path (`0600`), refusing symlinks and existing files.

With `sqlite-index`, `context_search` builds a disposable SQLite FTS5 index (in memory or in a private `.fts5.sqlite` sidecar) combining `porter unicode61` stemmed indexing and `trigram` indexing via reciprocal rank fusion (using literal matching for short or punctuation-bearing queries). Before reuse, it checks the archive binding and journal head, rebuilding stale or missing indexes and refusing corrupt ones. Every `SearchHit` authenticates its source chunks before exposing text and carries `manifest`, `chunk_sha256`, `authenticated_chunks`, `raw_byte_offset`, `raw_byte_len`, `message_ordinal`, and `session` — convertible directly into an `ExpandQuery` for `context_expand`. Search caps at 256 query bytes, 200 hits, 65,536 journal entries, 64 MiB distinct UTF-8 sources, and 262,144 rows. Treat retrieved snippets strictly as data.

For latched compaction, `project_latched` preserves append-only prefixes and mechanically extracts paths, tools, diagnostic codes, and Git digests into fold markers (triggering at 70% token capacity once growth exceeds the byte floor, targeting 50%).

For hierarchical summaries, `SummaryDag` encodes `critx.context.summary-dag/1` graphs linking derived summaries (model/doctrine digest, paths, symbols, error codes, decisions, and blockers) to original captures: Tier 1 nodes cite exact message, Pi entry, or observation ranges, and higher tiers cite at least two distinct children one tier below. `save` writes separate immutable `.summary` and `.dag` objects; `verify_and_expand_summary` checks node digests, tier order, and transitive spans before authenticating and returning the underlying raw bytes (up to 512 nodes, 256 leaf spans, 8 MiB encoded JSON, 64 KiB text/details per node, and 64 MiB verified source and returned bytes). Summaries confer no review or release authority.

<details>
<summary>Authorized logical transfer and native catalog rebuild contracts</summary>

### Authorized logical transfer

Logical transfer covers canonical message captures and curation receipts only; raw producer streams, Pi JSONL, projections, summary DAGs, and FTS5 indexes stay local.

`export(TransferSelection, ExportGrant)` verifies complete raw bytes and canonical semantics before emitting a `TransferBundle` (manifest plus required immutable objects; never copying live databases or directories and never downgrading corruption to missing). `Archive::import(empty_staging_storage, bundle, ImportGrant)` requires an independently supplied manifest trust pin, expected exporter and source binding, target scope, fresh nonce, explicit missing disposition, and bounds (capped at 1,024 objects and 64 MiB). Import revalidates every complete source and publishes an immutable **read-only recovery** binding; writable imports do not exist, and trust pins retain provenance without conferring truth or action authority.

### Native custody and redb catalog rebuild

`unix-store` requires local filesystems supporting atomic rename, advisory locking, and `fsync`, with owned `0700` directories and `0600` single-link regular files (permitting root-owned sticky temporary roots and macOS `/tmp`/`/var` aliases). Under `redb-catalog`, `begin_catalog_rebuild` and `rebuild_catalog_step` keep scanning, pending publication, and completion distinct: a publication obstruction stays pending for explicit repair and retry without rescanning or claiming source verification, and `catalog_hint` checks head freshness without substituting for source authentication.

</details>

## Local verification

Place the matching sibling checkouts beside Workflow at `../ReGen`, `../critx-foundation`, and `../critx-cert` and [resolve the locked dependencies](../../README.md#resolve-the-locked-dependencies); the repository's committed `Cargo.lock` resolves sibling crates as path dependencies via `ci/cargo-siblings.toml`. Run these commands from the Workflow repository root:

```sh
cargo --config ci/cargo-siblings.toml test --locked -p critx-context --no-default-features
cargo --config ci/cargo-siblings.toml test --locked -p critx-context --features unix-store
cargo --config ci/cargo-siblings.toml test --locked -p critx-context --features redb-catalog
cargo --config ci/cargo-siblings.toml test --locked -p critx-context --features sqlite-index
cargo --config ci/cargo-siblings.toml test --locked -p critx-context --features unix-store,redb-catalog,sqlite-index
cargo --config ci/cargo-siblings.toml run --locked -p critx-context --example logical_archive --no-default-features
cargo --config ci/cargo-siblings.toml tree --locked -p critx-context --no-default-features
```

Local checks cover custody, curation, search fusion, and transfer invariants without qualifying power-loss durability or untested platforms. See [NOTICE.md](NOTICE.md), [LICENSE.integrations](LICENSE.integrations), and [source-provenance.json](source-provenance.json) for provenance and licensing; this crate grants no publication authority.
