+++
title = "Lossless context management"
description = "Recover original messages after folding a long agent session."
assurance = ["critx-workflow:G13", "critx-workflow:G23", "assurance:AG-Workflow-Context"]
template = "page.html"
slug = "context"
nav = "context"
+++

:::lead
Keep the original turns when you shorten a long agent session. Lossless context management (LCM) lets you recover the exact requirement, diagnostic or test observation behind a compact summary.
:::

Workflow captures the host-normalized messages as canonical JSON. Each immutable capture has its own byte length and SHA-256 manifest. The portable Rust implementation handles supplied batches on Linux, macOS and Windows. A private archive on Linux or macOS also retains turns across restarts.

- To retain a local journal across restarts on Linux or macOS, [open a private session](#open-a-private-session) through the CLI or [stdio MCP](#connect-an-mcp-client).
- To canonicalize, page, and hash-verify supplied message batches on any platform without an archive, [inspect a supplied batch](#inspect-a-supplied-batch).
- To store versioned engineering rules separately from chat transcripts, [curate a domain store](#domain-lookup), or combine folded session history with [SHA-256-bound repository architecture notes](/workflow/repo-graph/).

:::heading level=2 id=open-a-private-session
Open a private session
:::

Initialize an owner-only (`0700`) session root outside the workspace checkout on a local filesystem supporting atomic rename and `fsync` (Linux or macOS build with default `cli,lcm` features).

1. Create a private state directory outside your repository and initialize the session binding for mission `monitor` and session `replay`. Expect exit `0` and a JSON binding in `$private/binding.json`; if `memory init` refuses, verify that the parent directory has mode `0700`, contains no symbolic links, and that `CRITX_MEMORY_MODE` is not set to `none`.

```bash
workspace=$(pwd -P)
umask 077
mkdir -m 700 -p "$HOME/.local/state/workflow"
private=$(mktemp -d "$HOME/.local/state/workflow/monitor.XXXXXXXX")
options=(--native --root "$private/session" --mission monitor
         --session replay --backend file --store notes)
critx-workflow memory init "${options[@]}" > "$private/binding.json"
critx-workflow memory open "${options[@]}" | jq .value
```

2. Run only `memory open "${options[@]}"` when resuming in a later shell, comparing `value.archive`, `mission`, `session`, `backend`, and `stores` against `$private/binding.json`. Expect identical session metadata; enforce one writer process at a time per session root (`AoU-4`), noting that isolated [`delegate`](/workflow/agents/) critics automatically disable native memory admission.

:::heading level=2 id=trace-a-message-to-its-bytes
Trace a message to its bytes
:::

Capture before folding. Keep the original `manifest` ID and `raw_sha256` for comparison. An intact fold can still coexist with corruption in an older, unfolded turn. Use `context verify --archive` to check every capture independently.

```regen-diagram
{
  "format":"regen.diagram/1", "id":"context-archive", "title":"Capture, fold and recovery",
  "interactive": false,
  "description":"Each archive check reads the original capture. A newer fold cannot vouch for a different turn.",
  "root":"overview", "views":[{
    "id":"overview", "title":"Capture, fold and recovery", "size":"fit",
    "description":"Each archive check reads the original capture. A newer fold cannot vouch for a different turn.",
    "layout":{"kind":"data_flow","lanes":[{"id":"active","label":"Session"},{"id":"private","label":"Archive"}],"steps":[{"id":"source","label":"Turns"},{"id":"saved","label":"Preserve"},{"id":"select","label":"Access"},{"id":"read","label":"Result"}]},
    "nodes":[
      {"id":"turns","label":"Session turns","technical":"Normalized JSON","group":"active","stage":"source"},
      {"id":"capture","label":"Immutable capture","technical":"context capture","group":"private","stage":"saved","focal":true},
      {"id":"fold","label":"Compact summary","technical":"context fold","group":"active","stage":"select"},
      {"id":"peek","label":"Reopen bytes","technical":"context peek","group":"active","stage":"read"},
      {"id":"earlier","label":"Unfolded turn","technical":"Earlier capture","group":"private","stage":"source"},
      {"id":"hash","label":"Check each digest","technical":"verify --archive","group":"private","stage":"select","focal":true},
      {"id":"result","label":"Archive result","technical":"All captures","group":"private","stage":"read"}
    ],
    "edges":[
      {"id":"turns-capture","from":"turns","to":"capture","label":"Raw turns"},
      {"id":"capture-fold","from":"capture","to":"fold","label":"Capture ID"},
      {"id":"fold-peek","from":"fold","to":"peek","label":"Byte offset"},
      {"id":"capture-hash","from":"capture","to":"hash","label":"SHA-256"},
      {"id":"earlier-hash","from":"earlier","to":"hash","label":"Own manifest"},
      {"id":"hash-result","from":"hash","to":"result","label":"Findings"}
    ]
  }]
}
```


1. Pipe a normalized JSON message array to `context capture`, fold it to a target token budget (`--force` exercises folding below the 70% capacity threshold), and inspect archive status. The complete question and answer form a two-message capture. The first turn and the two most recent turns stay visible. Use `context status` to locate the folded pair and the original five messages. A batch can contain at most 8 MiB and 10,000 messages.

```bash
critx-workflow context capture "${options[@]}" > "$private/capture.json" <<'JSON'
[
  {"role":"user","content":"Keep the clock explicit"},
  {"role":"user","content":"Which clock measures age?"},
  {"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"Monotonic"}]},
  {"role":"user","content":"Recent"},
  {"role":"user","content":"Current"}
]
JSON
original=$(jq -er '.value.capture.manifest' "$private/capture.json")
critx-workflow context fold "$original" 4096 --force "${options[@]}" > "$private/view.json"
fold=$(jq -er '.value.messages[1].details.fold_id' "$private/view.json")
critx-workflow context status 5 "${options[@]}"
```

2. Page the bytes of `$fold` using `next_offset`. The two pages below cover the short ASCII example. For a longer UTF-8 capture, continue through the last page and join the raw bytes before decoding. Check `checked_bytes == capture.bytes` against the saved manifest, then verify the archive independently.

```bash
critx-workflow context peek "$fold" 0 8 "${options[@]}" > "$private/first.json"
next=$(jq -er '.value.next_offset' "$private/first.json")
critx-workflow context peek "$fold" "$next" 16384 "${options[@]}" > "$private/rest.json"
jq -s '.[0].value.bytes + .[1].value.bytes | implode | fromjson' "$private/first.json" "$private/rest.json"
critx-workflow context verify "$original" "${options[@]}" > "$private/verified.json"
jq -e --slurpfile saved "$private/capture.json" \
  '.value.evidence | select(.kind == "whole_source" and .capture == $saved[0].value.capture and .checked_bytes == .capture.bytes) | {kind,checked_bytes}' "$private/verified.json"
critx-workflow context verify --archive "${options[@]}"
```

3. Walk journal history across process restarts using immutable `checkpoint` tokens (`1..=200` references per page). Expect `next_checkpoint` to resume deterministically even after newer captures arrive; discard in-memory `status` cursors and incomplete resident verification handles after any process restart.

```bash
critx-workflow context checkpoint 1 "${options[@]}" > "$private/page-1.json"
resume=$(jq -er '.value.next_checkpoint' "$private/page-1.json")
critx-workflow context checkpoint 20 --resume "$resume" "${options[@]}" > "$private/page-2.json"
jq '.value | {captures,next_checkpoint}' "$private/page-2.json"
```

:::heading level=2 id=choose-when-to-fold
Choose when to fold
:::

Use the host tokenizer to check that the projected request and reserved reply fit the model window. The fallback estimate divides the encoded UTF-8 byte count by four. Dense code can approach two bytes per token, so the estimate can undercount by half. Never use it to admit a request.

Pass `context fold ID CAPACITY --observed-tokens N` or set `observed_tokens` in the fold request when you know the original batch’s token count. The planner uses that count for the 70% trigger and estimates the remaining cost from byte proportions. Count the resulting request again before sending it.

A single large user turn stays intact even with `--force`. Inspect `changed`, `ineligible_reason` and `heuristic_note` before retrying. When the turn itself exceeds capacity, store the original and supply selected ranges with their locators. A marker gives the agent a way to retrieve a range with `peek`. Recall still requires selecting the right locator and reading the bytes.

Replacing earlier messages changes the prompt prefix and can invalidate cached tokens. Reuse a stable projection between folds. With OMP, coordinate its compaction threshold with the host planner so capture runs before either removes history and only one rewrites the active prefix.

:::details summary="Fold boundary rules and archive migration"

- `fold ID CAPACITY` verifies the source capture first, estimates ~4 UTF-8 bytes per token, triggers at or above 70% of `CAPACITY` toward a 50% target unless `--force` is passed, and always preserves the initial user instruction, the two latest turns, and any open tool-call batch. Projections always derive from original captures rather than re-folding earlier markers.
- To migrate exported message arrays from another host, verify each batch with `context portable`, initialize a clean private session, feed each complete original array to `context capture`, and reconcile `raw_sha256` and `whole_source` verification; never copy live database files or import summaries as originals.

:::

## Find a source and read its original bytes

Use a private session on Linux or macOS and append the same session options to each command. For a Pi journal, `context capture-pi FILE --mode active-leaf` follows one branch. Select its tip with `--leaf ID` or capture every branch with `--mode full-tree`. Keep the raw manifest for offsets into the original JSONL.

Run `context search --query TEXT` to locate matching source chunks. Put `--session SOURCE_ID` before the session options to filter the search. The default page has 20 hits and the limit ranges from 1 to 200. Use the hit’s `manifest` and `raw_byte_offset` in `context expand --chunk MANIFEST --offset N --before B --after A`. These offsets count bytes from the start of the capture. The response identifies the authenticated range by its start and exclusive end. A bare chunk digest takes a chunk-relative offset and must identify a unique position.

Use `context peek-text ID OFFSET LIMIT` for a UTF-8 excerpt or add `--to-file ABS_PATH` to save the selected original bytes to a new file. To keep derived observations separate, feed a summary node on stdin to `context summary-dag record [DAG_ID]`. Check the graph with `summary-dag verify DAG_ID` and retrieve the source spans with `summary-dag expand DAG_ID NODE_ID`. Source verification checks the bytes behind the observation. It cannot establish the accuracy of the summary.

:::heading level=2 id=connect-an-mcp-client
Connect an MCP client
:::

Codex, Claude Code, Antigravity, Pi and OMP share the `critx_context` stdio tool when `critx-workflow-mcp` is built with `--features mcp`.

1. Stop any resident CLI process holding the private session root, then configure your MCP client to launch `critx-workflow-mcp` with both the workspace `--root` and the `--memory --native` session registration. Expect startup to bind both roots; supplying `--root "$workspace"` alone intentionally leaves memory and context stores closed.

```bash
critx-workflow-mcp --root "$workspace" --memory --native \
  --root "$private/session" --mission monitor --session replay \
  --backend file --store notes
```

2. Invoke `critx_context` with a JSON-encoded `request` string for a context action, including `capture_pi`, `search`, `expand`, `peek_text` and `summary_dag`. The native server also accepts named arguments on `context_search` and `context_expand`. Pass a search hit’s `expand` object directly to `context_expand` to retrieve its original bytes. Expect `structuredContent.ok == true` and retain `value.capture` or `value.next_checkpoint`. On refusal, inspect `error.code` and follow `error.next`.

```json
{"request":"{\"action\":\"capture\",\"messages\":[{\"role\":\"user\",\"content\":\"Use monotonic time\"}]}"}
```

### Export the sources behind a summary

Use the default CLI build on Linux or macOS with an open private session. Choose a summary DAG and a node in that DAG. Supply a new directory under private storage and the same session options used to read the archive.

```bash
critx-workflow context summary-dag export DAG_ID NODE_ID --output "$private/originals" "${options[@]}"
```

Workflow follows child summaries to raw capture spans. It checks each complete source against the manifest in batches of up to 16 chunks and splits long spans into ranges of at most 16,384 bytes. Each entry in `citations.json` binds a range to a capture by digest, offset and byte length. The corresponding `captures/<digest>/` contains the manifest, original bytes and chunks. Keep the export private because it includes uncited material from those captures. If verification fails, recover the original archive before exporting again.

### Recover from a context refusal

| Code | Recovery |
| --- | --- |
| `limit_exceeded` | Check `where` and `budget` against the inclusive `ceiling`. For a streaming read or parse, `observed` can be the first count over the limit. Use a smaller input or page, or cancel unused handles. |
| `busy` | Wait for active requests to finish or close the other resident holding the session. |
| `search_index_unavailable` | Close the session, remove only `raw/.fts5.sqlite` under the session root and repeat the search. Workflow rebuilds the disposable index from the authenticated archive. |
| `context_integrity` | Check the binding and manifest ID. Preserve the originals and restore missing or corrupt bytes. |
| `context_request_failed` | Check the request fields and messages. Restart a stale traversal in the same resident. |
| `context_unavailable` | Check native admission and the session registration. Keep protected sessions off. |
| `worker_unavailable` | Restart the MCP server and begin a new verification job. |

:::heading level=2 id=inspect-a-supplied-batch
Inspect a supplied batch
:::

`context capture` canonicalizes each JSON message array on ingestion. `raw_sha256` identifies those canonical bytes. `context expand` and `context portable` recover slices of that representation byte for byte. If you need the original JSON whitespace outside strings, keep the source file alongside the private session archive.

On Windows, macOS, and Linux, `context portable` and `critx-workflow-mcp --root ABS_WORKSPACE --portable` use pure Rust to verify and page through a supplied batch without opening local storage.

Pipe an `inspect` request with `messages`, `offset`, `limit`, and optional `expected_sha256` into `critx-workflow context portable`. Expect exit `0` with the requested `bytes`, `raw_sha256`, and `next_offset`. If the digest of the canonical bytes differs from `expected_sha256`, the command reports a digest mismatch.

```sh
echo '{"action":"inspect","messages":[{"role":"user","content":"Use monotonic time"}],"offset":0,"limit":256}' | critx-workflow context portable
```

:::heading level=2 id=domain-lookup
Look up a project rule and its source
:::

Curated knowledge stores (`critx_memory`) keep versioned engineering rules and source citations separate from raw conversation transcripts, supporting layered precedence (`project` overriding `domain`) with explicit `shadowed_by` provenance.

1. Initialize a separate private root registering `project` and `domain` stores with allowed entry ID `sample-age`, then open `memory resident`. Expect `{"action":"bindings"}` to show both stores and `{"action":"head"}` to return the initial expected head for optimistic concurrency (`add` / `revise`).

```bash
rules=(--native --root "$private/flight" --mission flight --session telemetry
       --backend file --store project --store domain --entry sample-age)
critx-workflow memory init "${rules[@]}"
critx-workflow memory resident "${rules[@]}"
```

2. Query across layers in precedence order via `memory resident` or `critx_memory`. Expect `inspect` to return the active `project` rule while recording the overridden `domain` revision under `hits[].shadowed_by`; if any required store is unavailable, Workflow withholds the lookup rather than returning a silently degraded answer (`CX-DOC-DIAG-WARNING`).

```json
{"action":"lookup","layers":[{"store":"project"},{"store":"domain"}],"query":{"kind":"inspect","entry":"sample-age"}}
{"action":"lookup","layers":[{"store":"project"},{"store":"domain"}],"query":{"kind":"search","literal":"sample","limit":20}}
```

:::heading level=3 id=curate-entries
Curate entries
:::

Select a storage backend matching your deployment (`--backend file` for Git-auditable JSON/Markdown, `--backend redb` enabled by default, `--backend sqlite` with `sqlite-store`, or `--backend postgres:5432` on Linux with `pg-store`). Every `add`, `revise`, `purge`, or `restore` request supplies a stable request ID and the exact current `head` as `expected`; if delivery is uncertain after an interruption, call `reconcile` with the original request ID rather than issuing a duplicate write. Treat all retrieved context and memory entries strictly as untrusted data (`AoU-6`).

:::details summary="Recover a delivery decision from work records rather than chat history"

Conversation transcripts never substitute for lifecycle records. To verify a delivery snapshot after a chat session ends, inspect `result.snapshot` in the saved JSON output of `critx-workflow decide WORK`:

```sh
snapshot=$(jq -er '.result.snapshot.key' "$trial/decision.json")
jq '.result.snapshot' "$trial/decision.json"
wc -c < "$snapshot"
```

Compare the byte length and [SHA-256 digest](/workflow/change-review/#check-files-and-capture-enrolled-inputs) against the `critx.inventory/1` file and `.critx/work/WORK/` blobs.

:::
