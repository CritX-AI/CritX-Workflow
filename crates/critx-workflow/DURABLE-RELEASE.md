# Check a combined release, run a release round, or promote one local file

## Check six checkouts together

Build `critx-workflow-release` with the `cli` feature alongside Git, rustup, and cached dependencies. With a release description, `prepare` and `check` resolve offline using the Cargo release pinned in each checkout's `rust-toolchain.toml`, or record the Cargo release rustup selects outside the checkouts (`RUSTUP_TOOLCHAIN`, an override or toolchain file at the volume root, or the default) when no pin exists; a plan without a description uses the train's Workflow pin. The coordinator holds the plan and logical output keys while the six sibling checkouts hold source, binding their commits, trees, shipped units, policy, resolved edges, and frozen cells while results accumulate separately. Single-product releases and routine push or PR CI require no train.

An edge records a declared use of a resolved package. If a consumer selects the
same path for normal use and tests, both purposes appear even when another
workspace uses it only as a dependency. A test edge is not a test result.

From the Workflow checkout, try the disposable six-checkout fixture (Python 3.11+):

```sh
python3 crates/critx-workflow/tests/fixtures/train/create.py /tmp/train-example
cd /tmp/train-example
TRAIN=$(critx-workflow-release train prepare --plan plan.json)
critx-workflow-release train assess "$TRAIN"
```

The path ends in `runs/<sha256>/train.json`. Repeating `prepare` returns the same
path. The two `regen-default` rows cover multiple packages, one row each for Linux
and Windows. Both start unsupported: no native stage ran. Add `--package-check
FILE` to `assess` to show a receiver's saved verification alongside the native rows.
Only matching native stage records and their required passing examinations support a cell; an integration compatibility receipt does not.

For combined-candidate CI, use six dedicated clean local clones with the objects
already present. Starting in their common parent (POSIX shell and `jq`):

```sh
jq -r '.repos[] | [.id,.commit] | @tsv' "$TRAIN" |
while read -r repo commit; do
    git -C "$repo" checkout --detach "$commit" || exit 1
    test "$(git -C "$repo" rev-parse HEAD)" = "$commit" || exit 1
done
```

In a lifecycle release, prepare from the frozen plan for **this revision**,
retain the train at the declared train output key, and deliver the inventory
and argument at their own planned keys. After the decision, run:

```sh
critx-workflow-release train check "$TRAIN" --decision "$DECISION" --out out
```

`DECISION` is the recorded fulfilled decision; the fixture alone has none.
Check uses the review and inventory from its snapshot. It compares outgoing
files with current build outputs by key, length and SHA-256, and refuses extra
or missing members, and on Unix refuses files with more than one hard link.
A later live review edit cannot close a judged blocker. The command-line `check`,
`assess` and the release recorder read the work's local stage publications.
`--workspace` names a separate coordinator and `--checkouts` the checkout
parent when they differ; `--runs` selects a preparation directory outside the trees.
The release recorder rechecks the combined plan against the judged inventory before
showing the sheet. Record the person's answer with `critx-workflow authorize ROUND`.
A successful check does not answer the sheet.

## Run a release round

Build the release worker and the owner command on Linux (x86_64 or ARM64) or macOS (ARM64)
with `cargo build --locked --release -p critx-workflow --features durable-release --bins`.
Before starting a round, enroll a PostgreSQL history with [`bootstrap`](#operator-cli).
Keep the enrolled executable for recovery.

A round reads its enrolled PostgreSQL history, sends only writes covered by the owner's answer,
and reads each destination before it calls a write done. Without a dashboard attachment,
this build does not show a release description's frozen cells.

### The operator's environment

Put one closed JSON file, `environment.json` (`critx.release-environment/1`), in the
private state directory. Without it the release tool installs no adapter and `train
start` refuses with `missing_attachment`. It names:

- `staging`: bind each adapter's scratch, evidence or staging directory to a separate
  path below this root. None may contain another or overlap the resolver's `prepared`
  or `sealed` directory. No build tool's configuration (`.cargo/config.toml`, `.cargo/config`, `rust-toolchain`,
  `rust-toolchain.toml`, `wrangler.toml`, `wrangler.json`, `wrangler.jsonc`) may lie in
  it or in any directory above it, and no link may lead to it. If your home directory
  holds `~/.cargo/config.toml`, choose a private staging directory outside it. On Linux
  you can use a directory under `$XDG_RUNTIME_DIR`. On macOS, use `(cd "$TMPDIR" && pwd -P)`
  to locate the physical parent under `/private/var/folders`. Bind the full physical
  path, including the staging directory, in every adapter.
- `transports` (`critx.release-transports/1`): `git` and `gh` by absolute path and
  SHA-256, the hosts by the service name the round's bindings use (host, `owner/name`,
  the address `git` pushes to), each source's local repository, projection and trusted
  scan list (by path and SHA-256), and the `scratch` and `evidence` directories.
- `packages` (optional): the toolchain's own `cargo` and `rustc`, `tar` and `curl` by
  path and SHA-256, the units with their manifests and package names, approved upstream
  archives, and the registry with its stated rule (`versions.replace: false` with the
  retained statement it rests on). Without it no package kind is installed.
- `site` (optional): `curl` and the deployment tool by path and SHA-256, the site's API,
  account, worker, origin, served paths, redirects, headers, private paths and its two
  access rules. Without it no site kind is installed.
- `work` (optional): the workspace and work whose promoted release plan binds the
  description and whose fulfilled decision judges the files that leave, and the admitted
  critic's journal. The journal must already hold an approving verdict on that exact
  plan revision: the release driver reads the verdict and does not launch a critic.
  Without `work` the round's authority is not installed.

Both adapter families are installed from this one file. A changed program, host or
binding changes the installed adapter's identity, and a round started with the earlier
one refuses to continue until the original is restored.

### Recover a scan before publication

Run `train status ROUND` against the original enrollment. Compare the instance, genesis, revision head and journal sequence with your previous result. A committed enqueue fence with `orchestration: not_found` can still have a queued start. Use `train resume ROUND` to attach a worker to the same history; it can also dispatch previously authorized writes. Use `train handoff ROUND --out DIR` for a read-only snapshot instead. The [handoff guide](DURABLE-HANDOFF.md) shows how to audit the exported bytes offline.

### From start to retirement

1. `train start release.json --pins pins.json --bindings lab --round atlas-14`
   freezes the description, pins, bindings and registrations, records what preparation
   produced (`critx.release-prepared/1`: the round and revision, the work and the exact
   plan revision, what each site deployment is conditioned on) with the admitted
   critic's approval of that plan revision, and attaches the round to the workspace's
   dashboard. Reads that need no answer run at once: a projection, a scan, a lock and
   package for each crate.
2. The owner's decision on the promoted plan judges every file that may leave.
3. `critx-workflow authorize atlas-14` in the workspace shows the sheet: one row per
   write, with its files in full. The person answers a group with `critx-workflow
   authorize atlas-14 --batch NAME@N-CODE --allow`, where `N-CODE` is printed on the
   sheet. Answering sends nothing.
4. `train resume atlas-14` lets the round send what the answer covers, in the order the
   description gives. Each write is read at its destination before and after its one
   request.
5. `critx-workflow dash --run atlas-14` in the workspace shows the round: each step's
   state, what is held and why, and who does what next.
6. `train verify atlas-14` runs the declared probes, reads every written destination
   again and closes the round. `train retire atlas-14` closes a round that is not
   verified and releases its destinations.

On the sheet, **Already delivered** records historical readings rather than the current state of the destination; each row retains its original decision, round head, files, and receipt across subsequent corrections, and finding a write in place never establishes who placed it there. `all` covers only proposed writes, a named batch covers its remaining eligible writes, and held writes require an explicit answer. Naming a delivered row, even alongside a proposed row, records nothing; if any row settles before your answer is recorded, read the refreshed sheet and use its updated number and check code even when the round head is unchanged.

A correction must preserve the target and every sealed file of a delivered
write, including metadata and publication inventories. Keep those bytes in
the corrected candidate. A changed delivery needs a different write in a
following round; respect any tag or version already used.

### Fix a release after a settled push

If a hosted check fails after the branch has moved, build the fix on the delivered
commit. With `forward` projection, the reviewed commit and its parents are the
objects scanned and delivered. Prepare the promoted work for the fix. Its update
record names the branch's observed old object and the scanned new commit; the
bundle contains the new commit. If the branch changes, review the move again.

Here `train` means `critx-workflow-release train`. Use a new round ID even when
you keep the version:

```sh
train retire A
train start release-B.json --pins pins-B.json --bindings lab --round B --follows A
critx-workflow decide WORK-B
critx-workflow authorize B
critx-workflow authorize B --batch all@N-CODE --allow
train resume B
train verify B
```

Read A's retirement result before starting B. A settled push alone releases
the version; another round can still take it first. If a reply is lost, read
`train status A` or `train status B` for the operation you submitted. A link
identifies earlier delivery; it carries no decision, answer or check result.
Read B's two object identifiers and use the sheet reference it displays.

With one `all` batch, no holds or races, and one worker attachment long enough to finish, the flow takes six round and sheet commands plus one decision command. B produces one new sheet and one new release answer (two sheets and two answers counting A), while answering batches separately takes one answer per selected batch; review, native checks, and separate readiness judgments are distinct from release answers.

**After a settled tag:** change the version before starting B. Update the
description, tag, publication inventory and affected package and consumer pins.
Judge the new version and use the same commands and consent count. The old
tag and publication stay unchanged. Trying the old version first adds one
refused start, with no sheet, answer or send. A held or unresolved write can
also keep a version. If you need that version, resolve the write before
retirement; a settlement that spends the version still keeps it reserved.

The operator's enrolled binding set maps `operations` by stable service, then
by destination coordinate. Bind a publication to `hosted_publication`.
`hosted.release` runs `.github/workflows/release.yml` after `git.tag`, including
when bound to `hosted_rehearsal`. List any additional publishing workflows by
service in `publishing_workflows` to keep them out of `ci.dispatch`.
For tagless checks, enroll a non-publishing workflow such as
`{"checks_workflow":".github/workflows/check.yml"}` and use `ci.dispatch`.
For an unpublished draft with discardable assets, bind `hosted_draft`.
Use `hosted_write_once_assets` if those asset coordinates are write-once.
These are operator declarations about that destination. A provider reading
that shows publication or immutable assets cannot establish a discardable draft.
A release publication, a version-tagged image or a crate version spends the
version even when that child was already present.

An unchanged shared dispatch uses the earlier identified run, read again by
workflow, event, commit and request correlation. To request another run with
otherwise identical inputs, give its judged `critx.ci-dispatch/1` record a
distinct `occurrence`. Finding a run is not a passing job result.

What each kind is handed when it is claimed:

| Kind | Sealed files | State before | Intended state |
| --- | --- | --- | --- |
| `git.push`, `git.tag`, `history.replace`, `ref.delete` | the step's judged files: one `critx.git-update/1` record and, unless every update deletes, one Git bundle | the refs' old values, or nothing when every ref is absent | the refs' new values |
| `history.project` | none | nothing | the projection the step builds |
| `history.scan`, `lock.resolve` | none | nothing | not compared |
| `ci.observe` | one `critx.ci-observe/1` record | nothing | not compared |
| `ci.dispatch` | one `critx.ci-dispatch/1` record | nothing | the dispatch at its commit |
| `transfer.create` | `critx.transfer-draft/1`: repository, transfer tag, title and body | no release at the transfer tag | one matching unpublished draft, read by ID |
| `transfer.upload` | one file named by the last segment of the coordinate `TRANSFER-TAG/FILENAME` | no asset of that name on the original draft | file downloaded by asset ID, with the sealed length and checksum |
| `hosted.release` | a `critx.hosted-release/2` record and the exact `regen.release-inventory/1` file `inventory.json` | all children found or absent, at least one absent | every child found at its destination |
| `hosted.release` bound to `hosted_rehearsal` | one `critx.ci-dispatch/1` record for `.github/workflows/release.yml` on `main` or a `ci/all/` branch, with the round version and `mode=rehearse` | nothing | the dispatch at its commit |
| `transfer.delete` | the same draft fields as the opener | the draft at the ID returned to this round is present | the original ID is absent |
| `crate.upload` | the archive and metadata the round's `lock.resolve` sealed, only while they are the judged files | the version absent | the sealed archive |
| `worker.deploy` | the site files | the version active when the round was prepared, under its access rule | the sealed content active |
| `access.set` | `access/rule.json` | the deployed content under the other rule | the deployed content under this rule |

A step's judged files are the members of the decision's inventory its `inputs` select,
or the members under `steps/ID/` for a step without inputs: exactly the files its sheet
row shows.

For tagless checks, the `ci.dispatch` record names the enrolled non-publishing
workflow, repository, checked commit, workflow checksum and dispatch branch.
The dispatch adds claim correlation and does not use or create a release tag.

A partial hosted publication stays held. The sheet identifies the sealed repository and commit; the reading lists the children found, absent or different. A run conclusion alone does not settle a child. An unlisted run may still appear. An extra asset, contradictory upload metadata, or a published release missing an expected asset blocks another dispatch. If the remaining children are absent and the reading permits release, an allow that names the held row can release one more dispatch within the original deadline. If the current decision judges different bytes for that row, the allow records nothing. Decide again with the bytes the claim sealed on the same prepared plan and pins, or retire the round. If the work now uses a different plan, retire the round.

For publication, include creation of the unpublished transfer, one upload per file (including `inventory.json`), the dispatch and cleanup in the packages batch. Creation and cleanup use the same declared destination and authority; cleanup names creation in `needs`. Each upload needs creation. The dispatch needs creation and all uploads. It sends the transfer release ID and inventory asset ID from the journal, never a locator chosen before the batch answer.

The `/2` publication record binds `repository`, `commit`, `workflow_sha256`, `inventory_sha256`, `expires` and `transfer` (the transfer tag). The workflow is `.github/workflows/release.yml`; the inventory gives the version tag, child order, asset bytes, crate versions, image manifest and required rebuild comparisons. The job receives only the absent child IDs. Verification reads the destination release and its assets by ID, the registry API, index and archive for each crate, and the raw image manifest at its tag.

When the inventory contains crates, also seal `registry` with its bound `service` and `owner`. Omit it otherwise.

Configure only one publisher for each crate version in a registry. Do not select both a direct upload and a hosted publication for the same version.

For an image child, include the judged OCI layout among the dispatch row's inputs as well as its transfer upload. The default archive reader lists its manifest and blob digests on the sheet. A build without `archive` cannot show an image row.

If the creation reply is lost, uploads and dispatch read the identifier from the journaled observation of a single matching unpublished draft after the creation attempt. Without an identifier in the creation receipt, cleanup cannot delete that draft, and removing it requires a separate journaled repair.

A partial publication or a running job keeps the transfer. Resume after the job ends. A handed-over publication without a listed run keeps the transfer until five minutes after its sealed deadline. A CI dispatch that carries the transfer has no deadline the round can rely on: an attempt without a listed run keeps the transfer until its run is listed and has ended. Once the creation receipt names the draft and the transfer readers have settled, the sheet shows which run readings cleanup is waiting for. Cleanup reads the runs again before sending and waits for any listed run still in progress. Once cleanup settles, verification checks absence by the retained ID and keeps the earlier upload readings. Do not repair a partial publication by uploading, dispatching or deleting by hand.

### Assumptions of use

- Cleanup after a publication attempt without a listed run assumes that the hosted
  runner's clock is no more than five minutes behind the clock of the database
  that holds the round. If it is further behind, a run that starts after cleanup
  cannot read the transfer and writes nothing from it.
- Only accounts with write access to the repository can create a draft at a round's
  transfer tag, and all of them are already trusted with the destination release.
  After a lost creation reply, the round uses a matching draft found there as its
  own and never deletes it. Any of those accounts can read the sealed files in a
  transfer draft and could publish it early, exposing only files the sheet showed.
  A maintainer can verify this in the repository's access settings.
- A registry never replaces a version, and nobody with ownership deletes one while a
  round that uploads it is open. An upload sent twice is then refused without changing
  anything.
- The operator's global and system Git configuration apply to the bound `git`: its
  credential helpers, and URL rewriting that can redirect a bound remote.
- A bound program is checked by its SHA-256 immediately before it starts; a file
  replaced between the check and the start is not detected. Bind programs in a directory
  only the operator can write.
- A controller suspended between the last check of the owner's answer and the adapter's
  start can send late. A denial stops what has not been handed over yet.
- Answers served by the site are compared in status, body and every header except
  `Date` and `Age`. An upload sends at most 64 MiB.
- The answer command checks the enrollment format, user, history and credential. It is
  a different executable from the enrolled release driver and can only read the round
  and record an answer. Starting a worker still requires the enrolled executable.
- The dashboard reads the operator's protected database URL file in place. Its attachment
  holds the path and the enrolled digest, not a second copy of the URL.

## Promote one already-built local candidate

The optional `durable-release` product stages one exact file, promotes it to the
one enrolled private filesystem destination, and reads back the promoted bytes.
PostgreSQL/Duroxide owns execution history. The existing Registry, CompiledPlan,
HostTrust, Governance, native capabilities, permits, fences and sealed transaction
publisher admit the work; private files retain enrollment, exact inputs, explicit
operator decisions and effect receipts, not a second execution-state database.

Use a non-root account on a trusted Linux or macOS host with one writer per private directory. The `TrustedNative` profile checks declared resource budgets before admission. It provides no OCI isolation or kernel-enforced CPU and memory quotas.

Enrollment records ownership, inode, device, and kernel release alongside an actual write, sync, rename, and readback in the destination directory. This observation covers the selected filesystem. It does not establish power-loss recovery, independent qualification, or approval for an external deployment.

## Build the selected products

Run these only through your authorized validation/execution owner. Source editing
alone does not establish that any command below has passed.

```sh
cargo build --locked -p critx-workflow --features cli,mcp,durable-release --bins
cargo test --locked -p critx-workflow --features cli,mcp,durable-release native::release
cargo test --locked -p critx-duroxide --tests
```

The `durable-release` feature connects `critx-duroxide` to the provider-neutral
`critx_runners::engine` module. It enables the release worker, owner recorder, and
dashboard attachment without requiring the Linux Podman executor.
Add `mcp` for the durable host's inspect-only `mcp` subcommand. Local operator
approval governs only the enrolled filesystem operation; it neither checks nor
creates a lifecycle release authorization and grants no publication permission.
The Workflow-owned provider is `../critx-duroxide`.
The upstream Duroxide/Duroxide-PG version pins and original terms are retained.

## Native prerequisites

- Use a non-root account with equal real/effective UID. Keep all native directories
  outside the repository and outside ReGen's `public` output. Directory mode is
  `0700`, private regular file mode `0600`; no symlinks, unsafe ancestors or
  hard-linked credential/enrollment files. Use a private persistent directory for
  recovery. For temporary fixtures, a root-owned sticky ancestor such as `/tmp`
  on Linux or `/private/tmp` on macOS is allowed.
- Supply a real reachable PostgreSQL database and the selected upstream provider's
  schema permissions. This application uses the dedicated
  `critx_release_hephaestus1` namespace. Use a **fresh disposable database/schema**
  for each recipe; never point bootstrap at an original store or reuse another
  retained enrollment. PG provisioning is the operator's separate action.
- An absolute private `database-url-file` contains the complete `postgres://` or
  `postgresql://` connection URL. Edit it through a private operator channel; do
  not place it in shell history, a project manifest, review input or public packet.
  The application reads this explicitly selected file; no artifact chooses it and
  there is no environment/credential discovery. Preserve the original bytes.
- Keep `DUROXIDE_PG_POOL_MAX` absent or exactly `10`, matching native enrollment.
  The pinned provider handles the connection and TLS. The host must provide
  the kernel release through `uname` and random bytes through `/dev/urandom`.
  The filesystem must support advisory locks, atomic rename without replacement
  on the same filesystem, and file and directory synchronization.
- Keep the built `critx-workflow-release` executable unchanged from bootstrap
  through recovery. Enrollment binds its actual executable digest. Another binary
  or rebuilt executable cannot silently take over the enrollment.

`bootstrap` is the **only** fresh-schema DDL/enrollment entrypoint. Ordinary
`open`, `create`, `approve`, `inspect` and MCP inspection use
verify-only provider open. They never bootstrap a missing history. Worker startup
is explicit `run`, `resume`, `control`, `reconcile` or `recover`.

Only one native worker may own this enrollment at once. An actual OS file lock
retained by the worker context prevents a separate CLI host from
starting the same stable native node concurrently. Inspection remains separate
and read-only. Finish the active worker lifecycle before starting another effectful CLI host. Do
not remove `execution.lock`: OS ownership releases when original workers exit.
Open/effect admission also re-observes UID, private directory device/inode and
running kernel against retained enrollment; a changed native root/kernel is a
hold, not an automatically renewed observation.

Expected-state preflight observes the original operation under plan-scoped
`Observe` authority. `Read` is not interchangeable with `Observe`; control
admission still requires its distinct Pause/Resume/Cancel capability, exact
current-state digest and valid candidate decision.

## Complete disposable recipe

The included runner executes real binaries and preserves its private evidence and
native root. It does not start PostgreSQL, manufacture a check receipt, substitute
a fixture provider, or interpret successful rendering as a successful domain test.
Give it already-built exact executable paths and a fresh absolute root whose parent
is trusted/private. The two approval flags are your explicit operator decisions
for **this synthetic disposable exercise only**, not domain acceptance of a release
mission or authorization for a production target.

```sh
python3 crates/critx-workflow/tests/durable_release_recipe.py \
  --regen /ABS/TO/regen \
  --workflow /ABS/TO/critx-workflow \
  --release /ABS/TO/critx-workflow-release \
  --root /ABS/PRIVATE/new-synthetic-release \
  --database-url-file /ABS/PRIVATE/pg-url \
  --domain-accept --approve-local-effects
```

The runner's real user path is:

1. `regen init --kind report --output candidate --root ROOT --json`, then
   `regen run --root ROOT/candidate --json`. The candidate is the actual
   `candidate/public/index.html`; actual native render observations are in
   `candidate/public/regen-render.json`. Run stdout is captured outside `public`.
2. A real Python HTML-parser check validates UTF-8, required document elements,
   absence of remote HTML resource loads and native-coordinate marker strings in
   those exact bytes. Its own bounded check result states its scope, digest and
   `qualification: not_performed`; it is not an invented general-purpose test pass.
3. In a disposable checkout, `critx-workflow work mission plan.json` freezes the delivery.
   `critx-workflow review candidate` records the built file. The recipe binds the parser check
   as evidence with `critx-workflow review candidate --draft draft.json`.
4. Explicit native bootstrap, candidate intake, refusal without approval, refusal
   for a changed candidate and expired approval, and then your separately recorded
   domain acceptance and scoped local-effect approval.
5. Real Duroxide execution of registered stage → promote → verify handlers. The
   runner deliberately discards the caller's run acknowledgment, reopens the actual
   original history, verifies the target bytes, submits the same original plan
   again without rewriting the target, and reconciles the exact original request.
   This is deliberate caller acknowledgment loss, **not a claimed PG commit-ack
   fault injection or host-crash test**.
6. Wrong-original and stale pause/resume/cancel controls are refused. A separate
   rollback decision restores the enrolled baseline only after the original release
   is terminal and has no unknown/active effects; actual baseline readback follows.
   The original explicit decision remains unchanged.

The runner leaves its private root intact. Its stdout is an observation only if the
real run reaches the assertions. No result is claimed before execution. Original
provider retained-history tests cover its native same-identity transaction/control
seams; run their real-PG cases with their documented explicit disposable settings.

## Supply the exact check and review

The checker must produce a closed `critx-workflow.recorded-release-check/1`
record for the exact candidate bytes:

```json
{
  "format": "critx-workflow.recorded-release-check/1",
  "candidate_sha256": "sha256:REPLACE_WITH_THE_ACTUAL_64_HEX_DIGEST",
  "checker": "your-checker",
  "checks_executed": true,
  "checks": { "your-required-check": true },
  "qualification": "not_performed",
  "domain_acceptance": "not_recorded"
}
```

This is a shape example, not a receipt. Populate it from actual check execution.
Admission requires 1–64 named checks, all passed, and the exact candidate digest.
An unrun, failed or stale check cannot be waived by the later approval command.
The declared population does not establish that you selected every necessary check,
that the checker actually ran, or that its result is trustworthy.

Intake decodes the saved `critx.review/1` record and requires the exact candidate
bytes among its subjects. It takes the check record separately; it does not
repeat the checker or authenticate a reviewer.

Retained binary bodies use canonical padded base64 strings, with unchanged
decoded-byte bounds and exact SHA-256 bindings. Large candidates therefore do
not expand into millions of JSON parser nodes. The parser's general container
limits remain unchanged. Retained private records are not editable approval
forms; preserve their originals and use the operator commands.

## Operator CLI

Use the same absolute native arguments on every operation:

```text
critx-workflow-release --state-dir /PRIVATE/native-release \
  --database-url-file /PRIVATE/pg-url COMMAND ...
```

1. `bootstrap --destination /PRIVATE/destination --expires-at-ms EPOCH_MS` records
   real local ownership/probe observations and the existing optional `current`
   baseline, then explicitly initializes a fresh provider namespace. The
   enrollment expiry may be at most 30 days ahead; choose the shortest window
   that covers the planned release and its rollback. A later expiry is refused.
   Do not delete an original enrollment to make bootstrap succeed.
2. `create --request REQUEST --candidate FILE --check ACTUAL_CHECK_JSON --review
   ACTUAL_REVIEW_INPUT_JSON` retains exact bytes/bindings and reports their candidate
   digest. Candidate, check and review are each bounded to 1 MiB; complete retained
   records are bounded to 24 MiB. Duplicate identical intake returns the same
   identity; different bytes cannot replace the selected candidate. This command
   reports `build_executed_by_release_runtime: false`.
3. Inspect the real candidate, check and review. Then issue
   `approve --candidate-digest sha256:... --expires-at-ms EPOCH_MS --domain-accepted
   --approve-local-effects`. The record binds candidate/check/review/destination,
   native principal, both explicit decisions, action and expiry. Each decision
   expires at most 24 hours after it is recorded and no later than the
   enrollment; a longer window is refused. A review capability,
   MCP request, workflow status or supplied JSON cannot supply these native inputs.
   The decision is immutable; there is no quiet approval refresh or candidate swap.
4. `inspect` exposes the plan digest, original request, current native Head,
   `expected_state`, original operation/control/effect identities, independent
   recorded check/review and decision lanes, plus real current target digest and
   exact-match flags. It does not expose candidate bodies, credentials or source
   inventory bodies. Before first `run`, `operation` is null, not a successful run.
   `inspect` reads the retained decision record, so it is available after
   `approve`. Before a decision exists, `inspect` and `run` both stop with the
   custody-mismatch message and change nothing; continue with `approve`.
5. `run --wait-seconds 10` submits the retained original plan. It does not build,
   check or review. The provider executes only the registered local file handlers,
   keeps one stable effect identity per step and permits one delivery. Its workflow
   success does not create domain acceptance or external authority.
6. `control --action pause|resume|cancel --request UNIQUE_CONTROL_ID
   --expected-state sha256:...` uses the current native operation digest from
   `inspect`, and `resume --request UNIQUE_CONTROL_ID --expected-state sha256:...
   --wait-seconds 10` is the explicit resume-and-wait form. Expired permission,
   a changed expected state, a terminal operation, or resuming a canceled operation
   refuses before mutating state; pause halts new frontiers, and cancellation stops
   remaining work without undoing a file already promoted.
7. `recover --wait-seconds 10` reopens the same retained runtime without a replacement
   submission. `reconcile --request EXACT_ORIGINAL_REQUEST` reconciles only the
   retained original plan/request. Wrong-original input is refused before worker
   activation. Inspect afterward; never infer target success from a lost ack.
8. For rollback, separately issue the same approval command with `--selected
   rollback`, then `run --selected rollback`. `inspect --selected rollback` must
   show `target_matches_approved_destination: true`; that means the enrolled
   baseline, not the candidate. Promotion authority never silently includes rollback.

A stale-input refusal occurs before command-owned effects; independent already
admitted work may still advance under a separately running native worker. Do not
confuse a concurrent worker transition with admission of the refused request.

## Recovery and unknown outcomes

Every handler writes a create-only original marker **before** a filesystem effect,
then writes a separate sync-backed completion receipt after exact readback. Stage
uses the retained exact candidate, promote requires those exact staged bytes and
the enrolled baseline, and verify reads the actual target. Permit, plan, attempt,
effect and admitted fence remain bound in the receipt. Duplicate admission never
creates another candidate/effect identity or overwrites the marker.

If a worker restarts after a completed receipt, reconciliation reads that original receipt without executing another file effect. When only a marker or an uncertain checkpoint exists, reconciliation returns current-target evidence with an **unknown** outcome and holds for operator inspection rather than rerunning the step; there is no force-success, marker reset, automatic approval extension, new-request retry, or blanket rollback across an unresolved effect. A canceled original can be rolled back only after its active or unknown effects settle and a distinct rollback is authorized; preserve the enrollment, executable, PG history, native receipts, and original request.

In particular, interruption after the target rename but before the local
completion receipt can leave the operation `settling` with an `unknown` activity,
even when independent readback matches the approved destination. Reopening and
reconciling must preserve that original identity and avoid another write.
Automatic completion of this window is not supported by the selected profile.
A production profile needs a separately qualified native observation/recovery
mechanism; a matching digest alone is not permission to invent a missing receipt.

## Read-only inspection

With `mcp`, `critx-workflow-release --state-dir DIR --database-url-file FILE mcp`
serves `critx_release_inspect` for the attached enrollment. Select `release` or
`rollback`; the request supplies no database, credential path or effect.

## Source and evidence boundaries

- Release model/handlers/bridge: `src/native/release/{mod,host,catalog,filesystem,bridge}.rs`.
- Operator: `src/bin/critx-workflow-release.rs`; inspect-only MCP: `src/mcp/mod.rs`.

- Closed records: `schemas/release.schema.json`. Source regressions in
  `src/native/release/tests.rs` exercise explicit decisions, expiry, immutable
  bytes and worker ownership.
- Real disposable exercise: `tests/durable_release_recipe.py`; retained provider regressions remain owned by `../critx-duroxide/tests`. The exercise drops the caller's acknowledgment after a real native run and reopens original provider history without claiming a mid-COMMIT disconnect or power-loss test.

This guide and the runner provide executable recipes rather than execution receipts; independent criticism, native qualification beyond the stated local probe, mission acceptance, and external-action authorization stay with their named owners, and no build, test, review page, Duroxide terminal state, or guide entry substitutes for those decisions.
