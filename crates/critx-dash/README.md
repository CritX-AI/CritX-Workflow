# critx-dash

`critx-dash` 0.2.0 serves the read-only loopback dashboard for inspecting frozen plans, execution attempts, delivery decisions, and durable release rounds without acquiring a write permit or mutating workspace state.

Run `critx-workflow dash` in a workspace to open the local viewer (`critx-workflow dash --run ID` selects one round directly). For the private journal of an [incremental campaign](../../README.md#run-an-incremental-campaign), run `critx-workflow verify status RUN`. The [Workflow requirements record](../../docs/requirements.md) defines the `DD` and `AC` identifiers cited in source and test doc comments.

## Embedding and HTTP contract

Call `records(object_root, listed_refs, limits)` against a host-selected state root to project `RecordSnapshot::capture` metadata (identifiers, format, revision, byte length, and SHA-256) without exposing raw record bodies. Construct `Viewer::new(capture, page_size)` with the observed model head and optional round list (`None` indicates an unknown round listing rather than an empty set).

`Dashboard::bind(Arc<dyn Observe>)` binds an ephemeral IPv4 loopback address (`127.0.0.1:0`) and returns a `Dashboard` whose `url()` the host can print or open (append `?run=ID` to focus a round); await `dashboard.serve()` to serve requests until the task stops or is dropped. `ROUTES` enumerates every served endpoint directly:

- `GET /` and its two static assets
- `GET /api/current`
- `GET /api/runs/{id}`
- `GET /api/history/{round-snapshot}/{cell}`
- `GET /api/records/{publication}/{key}`

Only read-only `GET` requests (plus Axum's automatic `HEAD` handling on `GET` routes) are served; mutating HTTP methods are refused so browser requests cannot write, retry, answer, or dismiss state. Publications are bounded to 8 MiB, 16 retained versions, and 1–256 rows per page: `?cursor=` pages coherently within one capture (an expired cursor returns page 1 of a fresh capture with a `notice`), and a failed refresh keeps the prior snapshot visible as stale alongside its `captured_at` timestamp and journal `sequence`. Frozen plan cells (`RecordView::frozen`) explicitly label what was frozen rather than what ran, and displayed entries are observations rather than CERT examination verdicts.

## Inspecting durable release rounds

`release::view(&RoundCapture)` projects a release-round journal into a `ReleaseView` covering per-member dependencies and states, round status (`open`, `verified` with probe timestamp, or `retired` noting late-arrival effects), pending owner batches and blockers, hosted publication attempts, deviations, corrections, and an action-ordered summary. Held writes report uncertainty, last destination reading and timestamp, any failed probe beside the last good reading, duplicate-send consequences, attempts used out of three, and remaining actions. `release::missing(round)` distinguishes an absent round from an empty one.

The projection omits provider free text, rendering fixed journal categories alongside operator-declared binding statements and private-evidence references, and revalidates all identifiers (content digests or 1–128-character ASCII `[A-Za-z0-9._-/]` tokens) in both HTML and API output. `release::attach_checks` binds execution-ledger checks as a separate capture with its own sequence and timestamp without merging counts across captures.

Enable `--features durable` to read enrolled histories via `critx-duroxide`:

- `durable::capture(provider, RoundScope, governance, observe, now_ms)`: projects a frozen plan's operation attempts at one ledger sequence under `Observe` authority.
- `durable::release(provider, round, access)`: captures and projects one release round through `OpenProvider::capture_round` without starting a worker or writing state.
- `durable::attach(round, checks)`: attaches subsequent execution-ledger checks to the projected release round.

## Examples and browser verification

- `current_state_dash`: opens an existing object root and JSON list of record references (`--example-round` adds illustrative round data).
- `release_rounds`: replays synthetic release journals (`--frozen-only` serves a frozen plan without a round observer).
- `tests/release-browser.mjs`: verifies the rendered release-round UI in a browser.
