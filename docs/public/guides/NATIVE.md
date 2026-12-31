# Native Workflow facade

`critx-workflow` 0.2.0 owns generic native execution, byte custody, and recovery; Foundation supplies `critx-protocol` and `critx-wire`, and this workspace pairs `critx_runners::engine::CompiledPlan`, the file ledger, and `LocalRunner` to execute and recover checks.

Every command describes only its bounded observation: a passing process, a `CheckResult`, a CERT obligation assessment, and human domain acceptance stay in separate lanes that neither views nor control receipts collapse, and no command establishes a claim or authorizes an external or physical effect.

## Building and default purity

Build from the Workflow checkout with the locked dependencies.

```sh
cargo build --locked -p critx-workflow --features native
cargo test --locked -p critx-workflow --all-features
```

The seven default features are `cli`, `lcm`, `redb-store`, `review`, `archive`, `artifact-signing` and `host`. They leave native execution inactive. No command automatically discovers a runtime, opens native state, enrolls a provider or fetches credentials.

Generic native execution requires `native` on Linux x86_64. Native memory uses separate admission and Linux custody without requiring `native`. Building a portable CLI or MCP binary on another target gives no evidence of native execution there. Use `critx-cert` for recipient examinations.

Native setup, worker, and service methods are synchronous entrypoints for a blocking host or CLI thread; never call them inside an entered Tokio runtime.

## Operator bootstrap and byte custody

Use a non-root real/effective UID with a canonical absolute private root. Its
parents must be owned by root/the current UID, not writable by another account
(except a root-owned sticky directory such as `/tmp`); the root itself is 0700.
Native input files holding installation, root allocations, credentials or
reconciliation evidence must be same-UID, private regular files, not symlinks or
hardlinks. This is cooperating-account OS custody, **not** protection against a
hostile process with that same UID, root, a compromised OCI runtime, or rollback
of the entire custody/anchor backup.

`native::Installation`, `CapturedArtifact`, `QualificationRecord`,
`LocalInstallation`, `InstalledMappingHelpers`, and `RemoteInstallation` are the public setup schemas, all
closed serde objects. Their source is `src/native/installation.rs`.
`NativeProvider::install(root, &installation)` is the explicit native enrollment
API; `NativeProvider::load(root)` verifies that enrollment before authenticating
this account through `HostTrust` and restoring `Governance`. Merely decoding a
setup record, reading a report, or choosing a policy/executor label does none of
this. Do not invoke install on an evidence-selected path.

The top-level installation fields are:

| Field | Meaning |
| --- | --- |
| `format` | `critx-workflow-installation/2` |
| `mission`, `executor`, `profile`, `ledger`, `provider` | Explicit original native identities, not URLs or authority assertions |
| `policy`, `registry` | Exact `ArtifactBinding`s for `PolicyDefinition` and `RegistryManifest` |
| `artifacts` | Complete immutable metadata closure, `{binding, base64}` rows; canonical standard Base64, exact raw binding |
| `definitions` | Exact enrolled CheckDefinition population; evidence cannot register a different definition under a familiar check ID |
| `qualifications` | Operator-captured native qualifications, checked by `Registry::admit` against the complete registry/policy/evidence population |
| `local` | Concrete installed native invocation registrations, not callbacks selected by the input |
| `remote` | Null for local; otherwise one explicit socket, private credential-file path and exact CheckService binding |
| `plan_ttl_ms` | Positive, at most 600000; also capped by qualification expiry |

Use the installed profile `critx-check.local-sandbox/1` or
`critx-check.trusted-native/1` as appropriate to the engine's actual qualification.
Both concrete local classes use the existing bounded OCI host; the latter label
is not permission to run an unconfined shell. The policy issuer/principal for this
local native enrollment is `local-uid-<actual UID>`. External/physical permitted
effects and definitions are refused.

Construct this closure from the owning engine/protocol APIs, not copied test
fixtures. `CheckRecordKind::schema_bytes`/`schema_binding` supply maintained
record schemas. `LocalRegistration::manifest_bytes()` supplies the inert exact
`critx-local-registration/2` invocation manifest that must appear in the descriptor's resources. That
manifest deliberately excludes the descriptor/manifest self-reference: compute
the manifest first, bind it into the descriptor, then bind that descriptor into
the final local qualification and definition. There is no public JSON-to-
`LocalRegistration` factory. `native manifest --registration FILE` remains an
**inert inspection** operation returning
`critx-workflow-local-installation-inspection/2` with `qualification=not_verified`
and `executable_registration=not_created`; it is not the engine invocation
manifest or native enrollment. The source qualifier constructs the latter through
`LocalRegistration::manifest_bytes()`. `native capture --id ID --format FORMAT
--file FILE` emits one Base64 capture row with the actual file digest/length,
including binary bodies. Capture rows are data, never enrollment or discovery.

Each local installation has mandatory `mapping_helpers` metadata:
`{directory, uidmap: {path, binding}, gidmap: {path, binding}}`. It binds the exact
private helper directory and canonical file paths, byte lengths and hashes; both
files also belong to `runtime_dependencies`. The manifest and qualification
evidence bind the same complete helper metadata. Decoding this closed DTO neither
creates the directory nor enrolls execution. These `/2` owning formats reject
prior records rather than defaulting helpers or migrating history. Preserve old
records and their original executable; never rewrite an existing enrollment to
make it pass the new format.

The installation closure is bounded to 254 rows, 8 MiB per artifact and 64 MiB
aggregate; setup JSON is bounded to 128 MiB. The two remaining closure slots
allow a downstream planner's input/configuration artifacts. A metadata-only
installation without local registration cannot produce a ready local plan.

```sh
critx-workflow native install --root /absolute/private/provider \
  --installation /absolute/private/installation.json
```

Install never overwrites an enrollment. It retains installation, governance,
enrollment nonce and executable digest; the original ledger and continuity
anchor live in disjoint `ledger/` and `anchor/` directories. A partial or uncertain
install is not silently reset. Retain it for explicit operator inspection.
A rebuilt/replaced executable does not inherit the old enrollment: preserve the
exact installed binary for original-ledger reads/recovery. Moving roots changes
the native ledger-instance identity and is not a repair procedure.

## Actual qualification and local resources

Qualification records are checked by `Registry::admit`,
`LocalRegistration::validate`, and `LocalRunner::prepare`/`execute`, not treated
as qualified merely because serialized booleans say so. Native execution pins
and rechecks:

* actual runtime/tool/config/dependency bytes and installed executable paths;
* both exact mapping-helper files and the current-owner 0700 private directory,
  containing only `newuidmap` and `newgidmap` links to those canonical files;
* immutable local `sha256:` OCI image ID; fixed OCI runtime and runtime dependency
  closure; explicit CONTAINERS_CONF, CONTAINERS_STORAGE_CONF and
  CONTAINERS_REGISTRIES_CONF; allowlisted native runtime args/environment;
* exact observed runtime-version stdout and requested/observed tool environment;
* current qualification class/profile/evidence/expiry/limits;
* cgroup-v2 CPU/memory/PID control, read-only root/mounts, no network/devices/sockets,
  bounded timeout and whole-descendant stop behavior.

Operator qualification must actually exercise those claims on the selected host
and image. The source-owned disposable consumer below performs those probes
explicitly, never during CERT prepare. It does not download/import an image,
install a runtime, discover credentials, substitute a host process or claim
foreign-platform/release qualification from unit tests. Fresh install also
semantically admits `critx-native-oci-qualification/2`: the current exact limits,
runtime/tool/config/dependency/helper bytes, private helper scope and image must match its retained actual
cgroup, quota, isolation, OOM and stop observations. It rehashes installed files
and requires an observation no older than five minutes; serialized booleans alone
are insufficient. Existing enrollment reopening does not extend the original
one-hour qualification. This remains explicit cooperating-owner native attestation,
not proof against an owner who can replace both evidence and executable.
Missing native resources or observations are blockers, not successful substitutes.

Allocate one **fresh, single-use** root triple per planned activity. The explicit
private `--roots FILE` maps activity IDs to `{work, output, scratch}` canonical
absolute paths. Work/output/scratch must be disjoint and on separate
filesystems. Output and scratch must each be a freshly allocated private tmpfs
whose whole-filesystem capacity is at most the check's respective byte bound.
The facade never mounts filesystems, clears an old workspace or silently replaces
quotas with polling. The operator must provide these native resources.

For a plan selecting one check, the activity ID is `activity-0`; for subsequent
checks it is `activity-1`, etc. Example allocation file shape (the paths must
already meet the native filesystem/mount checks):

```json
{"activity-0":{"work":"/absolute/private/work-a","output":"/absolute/private/output-a","scratch":"/absolute/private/scratch-a"}}
```

The installed native profile's `maximum_parallel` is pinned into the plan (1–64,
within the registry/policy/capability qualifications). The host asks
`CompiledPlan::ready` for that bounded frontier and publishes each original
`begin_files` admission before executing its Ready permit. Independent ready
checks run concurrently; prerequisites become eligible only after native
settlement. A profile with limit 1 intentionally runs serially. Thread/runtime
execution does not replace the native ready set, global/capability admission,
provider history or fences. A sibling setup/worker failure still settles every
other completed branch; the failed original permit remains unresolved.

Static preparation checks the aggregate final evidence budget across **all** selected checks rather than a single runner; leave headroom for output, log, environment, observation, and receipt bodies alongside input and configuration. Native admission retains the complete selected immutable source closure before publishing its acknowledgment, and original-ledger reads and recovery never substitute current installation bytes for a missing original body.

## Disposable native OCI consumer and exact setup

The parent builds, from the respective maintained workspace roots:

```sh
# Workflow shared engine (use the ABI of the explicitly installed local image):
cargo build --locked --release -p critx-runners --features local-exec --example native_oci_tool
# Workflow:
cargo build --locked --release -p critx-workflow --features native \
  --example native_engine
```

Workflow output is `target/release/examples/native_engine` at the **repository
root**, not under `critx-crates`. The captured `native-dependency-inventory`
is the exact repository-root `Cargo.lock` compiled into this executable;
`native-notice` is this package's actual notice. The engine fixture is not an
application correctness oracle: its finite population exercises delay, explicit
failure, actual descendants, logs, malformed/undeclared outputs, a complete 2 MiB
declared output and one bounded private non-idempotent append. The latter is used
only to prove that an uncertain owned effect stays held, never to authorize any
external or physical effect.

The parent supplies a same-UID, single-link, 0600 JSON file with exactly these
keys (every path is absolute, canonical and selected explicitly):

| Key | Required value |
| --- | --- |
| `root` | Fresh absent private qualification root, or the explicitly prepared root described below |
| `installation` | Exact future direct-child path `ROOT/installation.json`; absent before running |
| `executable` | Actual Workflow `target/release/examples/native_engine` binary |
| `tool` | Actual locally built shared-engine `native_oci_tool` ELF matching the installed image ABI |
| `podman`, `oci`, `conmon`, `strace`, `unshare` | Exact installed regular executables, no symlink selectors, root/current-UID owned, not group/other writable |
| `uidmap`, `gidmap` | Mandatory canonical absolute installed helper files, for example `/usr/bin/newuidmap` and `/usr/bin/newgidmap` where those are actual nonsymlink files; root/current-UID owned, single-link, not group/other writable |
| `dependencies` | Explicit array of every other successfully opened nonsecret installed runtime/OCI/helper/library/config file; canonical resolved files with the same custody, including dynamic loader/cache/NSS/subid/config files actually used; the two selected mapping helpers are captured and added automatically |
| `image` | One existing immutable `sha256:` image ID, installed already in the selected private VFS store |
| `storage_root` | Existing same-UID 0700 private **VFS** image store; no ambient default store, pull, download, save/load or import is performed |
| `subuid_start`, `subuid_count`, `subgid_start`, `subgid_count` | Exact already allocated nonoverlapping subordinate ranges; starts above 65535, counts at least 65536; the setup does not edit subid allocation |

There are no case-selection, qualification-boolean, registration, limit-widening,
retry or alternate-scheduler keys. Limits and all **31** cases are source-frozen.
The runtime must support the exact existing rootless keep-id OCI mechanism,
delegated cgroup-v2 CPU/memory/PID/swap controls and the explicit private VFS image.
Missing helper/library/config paths are reported as an exact unbound dependency
from the retained actual `strace -D -f -yy` execution/file trace. The source does
not automatically bless that file or read credential stores. Supply the reviewed
complete closure on a fresh run; never reset a failed/uncertain root.

After the nonroot identity check, the Rust qualifier captures the exact selected
`uidmap`/`gidmap` `HostFile`s and asks engine `MappingHelpers::create` to exclusively
create `ROOT/mapping-helpers`. That current-owner 0700 directory contains **only
two pinned links**, `newuidmap` and `newgidmap`, to the selected canonical files.
Nothing copies, installs, chmods or executes those files during privileged setup;
Python only validates and forwards their selectors, and never creates helper
lookup while privileged. Review the exact source before any runtime execution.

Bootstrap commands, shared `OciInvocation` and enrolled `LocalRegistration` use
the **same exact scope**, revalidated before every runtime command, including
original-object inspection, stop/removal and recovery. Host Podman/helper lookup
gets only that private directory as `PATH`: no inherited `PATH`, suffix, arbitrary
caller value or broad system directory such as `/usr/bin` is admitted. Runtime
environment metadata still refuses caller `PATH`; container variables remain
exactly `LC_ALL=C`, `TZ=UTC`, `TMPDIR=/scratch`. Extra, missing or rebound links,
changed hashes, unsafe ownership/ancestry or colon/newline search paths fail
closed. The intentional helper links do not relax artifact/payload symlink rules.

The helpers' ordinary installed permissions and the host's ability to invoke
them after UID drop are a **separate prerequisite**, not privilege granted by
this lookup scope or mount authority. No helper permission, file capability,
subid allocation or host policy is repaired here. In particular tracing may
prevent an ordinary helper privilege mechanism from working: retain that exact
failure, rather than disabling tracing or widening authority. Initial root/owner
compromise remains excluded; third-party-controlled ancestry is refused.

From the Workflow repository root, the parent invokes:

```sh
python3 crates/critx-workflow/examples/native_engine/qualify.py \
  --config /absolute/owner/native-config.json \
  --installation /absolute/private/native-engine/installation.json
```

The default setup uses only a new user and mount namespace, with private recursive
propagation. It identity-maps the explicitly allocated subordinate ranges plus
the current UID/GID (not `--map-auto` rebasing), preserves only namespace-local
setup capabilities through `--keep-caps`, and never selects a PID namespace.
Each of 128 single-use allocations has independent output/scratch tmpfs mounts,
`nosuid,nodev,noexec`, exactly 8388608 bytes each and 0700/current UID ownership.
Work, output and scratch have three pairwise distinct device IDs. No mount is
made in the original host mount namespace; ordinary namespace exit removes
these private mounts. Files/evidence and an uncertain original container ID are
retained; no failed history is automatically cleared or recreated.

**The namespace setup is an actual prerequisite probe, not a claim of support.**
In particular, an unmapped initial-host UID0 can make root-owned system files and
ancestors appear as overflow UID, which the existing native custody profile rejects.
Nested keep-id mappings, ptrace of privileged mapping helpers or cgroup delegation
may also be unavailable. Those checks remain unchanged; there is no overflow-UID,
root-workload, host-process or privileged/global-mount fallback.

Where the owner already has supported resources preserving normal UID custody,
the explicit alternative performs **no mount or unshare operation**:

```sh
python3 crates/critx-workflow/examples/native_engine/qualify.py \
  --prepared-roots --config /absolute/owner/native-config.json \
  --installation /absolute/private/native-engine/installation.json
```

Before that command, `ROOT` contains only `allocations/`; that directory contains
`0` through `127`, each containing exactly empty `work`, `output`, `scratch`
directories. Every directory is a real same-UID 0700 directory. Each triple has
different `st_dev` values. Each output and scratch is the root of its **own empty
tmpfs**, whole capacity exactly 8388608 bytes; work must be disjoint. The engine's
`OwnedRoots::claim` checks filesystem type, bounds and identity again before use.
Provisioning these roots is a missing prerequisite if the allowed local namespace
route cannot provide them. The separately authorized mount-only mode below is
explicit, never an automatic retry or `sudo` fallback.

### Explicitly authorized root mount-only preparation

When the owner has separately authorized **private mount-only setup**, an already
authorized root launcher can use this mode instead of creating a user namespace.
It preserves the initial user namespace and normal root-owned system-file custody,
then runs the same prepared-root verifier and original optional consumer handoff
as the explicitly named nonroot owner. Authorization for this mode is not authority
for cgroup policy, global mounts, subid edits, trust installation or services.

First review the exact helper bytes and closed configuration. Supply a trusted
canonical Python interpreter/stdlib and a clean loader environment **before**
starting Python; `-I -S` is mandatory and checked before non-bootstrap imports.
Do not launch a privileged interpreter with owner-selected Python paths, startup
hooks, `LD_PRELOAD` or `LD_LIBRARY_PATH`. This helper trusts the reviewed source,
interpreter, kernel/proc filesystem and named owner's account; it is not a sandbox
against a compromised same-user process or a hostile owner changing those bytes.
The setup never imports code or executes a program selected by the configuration.

From that authorized root launcher (not from an automatic escalation path):

```sh
/absolute/trusted/python3 -I -S \
  /absolute/workflow/crates/critx-workflow/examples/native_engine/qualify.py \
  --root-mount-setup --owner-uid 1000 --owner-gid 1000 \
  --config /absolute/owner/native-config.json \
  --installation /absolute/private/native-engine/installation.json \
  -- /absolute/workflow/target/release/examples/protected_dash \
     /absolute/owner/protected-dash.json
```

Replace `1000`/`1000` with the **explicit nonzero numeric UID/GID of the intended
owner**; neither is inferred from environment variables or privilege-launcher
state. Omit `-- COMMAND …` for qualification alone. Do not combine this mode with
`--prepared-roots`, a user-namespace launcher or internal namespace options.
Direct qualifier/consumer entrypoints must be custody-safe single-link regular
files without set-ID bits or file capabilities. Their no-follow-opened inode and
all parent directories are checked: only root/the owner may control ancestry,
with writable sticky ancestors permitted only when root-owned. Later pathname
execution relies on the stated root/owner trust, not another account's rename
authority. The ordinary selected rootless mapping helpers are not subject to
that direct-entrypoint restriction.
Root mode closes inherited descriptors 3 and above before reading configuration.
The trusted launcher must still supply only intended standard streams; identity
drop and an empty child environment do not revoke open-descriptor authority.


The source-enforced preparation boundary is:

1. Require real/effective/saved UID 0, Linux x86_64, full initial UID/GID maps and
   the same user namespace as proc PID 1; system `/` must still be observed UID 0.
   Verify the configuration is <=1 MiB, exact-key/duplicate-free JSON, a named-owner
   UID/GID, single-link 0600 regular file under an owner-held 0700 parent. Read it
   through a pinned no-follow descriptor before setup; subordinate ranges are
   checked against the **destination** owner, not root.
2. Require a completely absent root under an existing owner-held 0700 parent.
   Pin directory ancestry with no-follow directory descriptors: only root/the
   owner may own ancestors, with no group/other write except root-owned sticky
   ancestors. Configured paths remain absolute and nonsymlink. Descriptor-relative
   exclusive creation rejects existing files, dangling symlinks and old histories;
   the same-user-compromise exclusion bounds remaining owner-driven rename races.
3. `unshare(CLONE_NEWNS)` selects **only a new mount namespace**. Verify its identity
   changed while user/PID identities did not, then make `/` recursively private
   **before any tmpfs mount or root creation**. Create only `allocations/` and its
   128 fresh `work/output/scratch` triples under the selected private root. Mount
   exactly **256 separate 8388608-byte tmpfs filesystems**, one output and scratch
   per triple, `nosuid,nodev,noexec`, UID/GID owner, mode 0700. Mount targets use
   pinned descriptors; all setup descriptors close before runtime invocation.
4. Clear keepcaps and ambient capabilities, drop supplementary groups, set
   **all real/effective/saved UID/GID** to that owner and clear all permitted,
   effective and inheritable capabilities. Verify actual `/proc/self/status`:
   all four UID/GID columns including fs IDs match, Groups is empty, CapInh/
   CapPrm/CapEff/CapAmb are zero, and `PR_GET_KEEPCAPS` is zero. Recheck unchanged
   user/PID and private mount identities and unchanged system-root ownership.
   No selected executable or consumer runs before this verified drop.
5. Reuse `inside(..., prepared=True)` as nonroot; the root must initially contain
   only the exact allocation population. Existing empty-root/device/capacity and
   native custody checks remain in force. `namespace.json` retains original/private
   mount/user/PID identities, actual dropped status (including CapBnd and
   NoNewPrivs), keepcaps and system-root UID/GID. The helper does **not** set
   `no_new_privs` or zero the capability bounding set: doing so can disable the
   already installed rootless `newuidmap`/`newgidmap` helpers. No elevated setup
   permitted/effective/inheritable/ambient capability reaches the qualifier.

The host still must permit this private mount namespace, proc identity observations,
tmpfs mounts and the final nonroot identity/capability transition. This mode supplies
neither an image nor delegated cgroups: the existing local VFS image, runtime/tool/
dependency closure, allocated subids, rootless OCI helpers, tracing and actual
cgroup-v2 CPU/memory/swap/PID delegation remain prerequisites. Their failure does
not authorize host-policy repair. A mode invocation is not a qualification result.

Failure never resets/unmounts/recycles a root or recursively deletes history.
Retain the exact source evidence, original owned runtime IDs, traces and root on
uncertain termination. Mounts disappear only after **all** references/processes
holding that private namespace exit; Python returning is not proof of descendant
termination. Before deliberate namespace teardown, preserve required original
tmpfs-resident evidence in private persistent storage. Disposal must inspect and
stop/remove only the exact owned original OCI objects; no global cleanup.


### Qualification artifacts and consumer handoff

The successful artifact shape is:

* `namespace.json`: actual namespace identity, UID/GID, per-allocation device IDs
  and whole-filesystem capacities; no PID namespace or global-mount claim. The
  root mount-only mode additionally records its verified drop and unchanged
  initial-user/PID namespaces and system-root ownership;
* `command-N.stdout`, `command-N.stderr`, `trace-N.log`: bounded original runtime
  command captures and opened/executed dependency observations;
* `runtime-qualification.json`: exact actual runtime/tool/image/dependency/config
  closure, limits, OCI spec/inspect, in-container cgroup/ENOSPC/isolation data,
  observed active CPU throttling/PID exhaustion/memory OOM and timeout stop;
* `engine-runtime-closure.json`: final settled bootstrap/disposal command traces,
  opened closure and the native-run evidence location, with closure bytes
  rechecked after the full population;
* `engine/`: real original enrollment, private governance, files ledger and anchor;
* `engine-evidence/ATTEMPT/{SHA256,inventory.json}`: raw retained original bodies
  and exact receipt/body closure, not rewritten fixtures;
* `engine-evidence/ATTEMPT-fault/`: real child ticket, checkpoint events, original
  stdout/stderr, actual sealed result/path inventory where reached, and observed
  SIGKILL/original OCI inspect-stop-remove proof; no receipt is fabricated;
* `cases.json`: all 31 source-frozen cases, the exact retained engine requirement,
  explicit clause-to-case coverage and actual expected/matched outcomes;
* `installation.json`: written **last, only after all cases pass within the
  original five-minute install freshness**, containing real registry/policy/
  qualification/definition/local installation, `native-engine-runtime-closure`
  and `native-engine-case-observations`; `remote` is null.

The case population uses native `CompiledPlan::ready`, original `begin_files`
permits, `LocalRunner` and native settlement: A/B serialize at limit 1, measurably
overlap at 2, and A/B/D overlap at N=3 before C; matching and changed submissions/
controls; live pause with admitted atomic settlement and explicit resume; actual
cancel/descendant stop without successor dispatch; same-history reopen/recovery;
natural Execute expiry while original work settles but C cannot begin; separate
pre-start revocation/expiry with surviving Read; expired original lease/fence
rejection before runtime spawn; sibling failure, log overflow, malformed result,
undeclared output and original timeout. The remaining population races matching/
changed submissions and controls at the real native boundary; kills the real
source-owned child before/after admission, effect, result and projection; removes
then restores the original provider anchor; observes active Execute revocation;
isolates one operation's cancel from another; races pause/resume/cancel; retains
the complete large output; and holds the actual uncertain private append.

Native writers intentionally fail promptly on lock contention. A concurrent
matching call may receive `Conflict`; the harness then explicitly reconciles the
**same original request**, verifies the original receipt, and rejects changed
intent. It never silently submits a new request or starts replacement work.
Crash recovery retains the original attempt, request, operation and effect IDs,
waits for the actual original lease expiry, and advances the fence. The source
reconciler uses retained actual checkpoint/process/OCI observations only for the
registered **pure** definition's bounded second delivery. After-result recovery
instead stages the actual sealed original bytes and native completion timestamp;
it proves that the already observed result does not execute again. The distinct
non-idempotent definition has `Never` retry and remains Unknown/Required without
success or a second append. A missing anchor cannot initialize a replacement
runtime history; only explicit installation initializes a store.

The internal `--qualification-worker PRIVATE_TICKET` mode is source-owned crash
plumbing: its private inert plan/roots cannot create a registration, credential,
qualification, grant or fabricated native observation. It must reopen the
qualifier's actual enrolled binary and already authorized original plan.
No synthetic test counts as native qualification, and partial runs do not write
a usable Installation. Fresh enrollment checks current qualifier/runtime/tool/
dependency bytes, all three source hashes and the exact concrete observations;
serialized profile booleans alone are never sufficient.

For the protected dashboard, configure `engine_installation` to that exact future
path before launch, dependency ID `native-dependency-inventory` and notice IDs
`[\"native-notice\"]`. Keep the namespace alive by appending an explicit consumer:

```sh
python3 crates/critx-workflow/examples/native_engine/qualify.py \
  --config /absolute/owner/native-config.json \
  --installation /absolute/private/native-engine/installation.json \
  -- /absolute/workflow/target/release/examples/protected_dash \
     /absolute/owner/protected-dash.json
```

For separately authorized root mount-only preparation, use the explicit
`--root-mount-setup --owner-uid … --owner-gid …` command above with the same
consumer suffix, trusted isolated Python and clean privileged launcher. For
owner-prepared triples use `--prepared-roots`; neither route should nest the
default user-namespace setup.

The app explicitly decodes Installation and installs it under its **own running
binary**, then uses `NativeEngineBinding`; it cannot reuse the qualifier's
executable-bound enrollment. Start within five minutes of the runtime observation.
No browser cookie, artifact digest, successful probe or rendered report grants
EngineBinding effect authority. The optional command inherits the same mount/user
namespace and original PID namespace; operator socket peer-PID checks remain real.
An operator-readiness shell is possible only when explicitly selected by the owner;
the harness itself never invokes a shell or acknowledges operator choices.

## Bounded static preparation and explicit execution

An embedding planner reads `NativeProvider::planning_inputs()` and constructs
exact CheckPlan bytes with the complete owned artifact closure. It passes those
bytes to `prepare_with_artifacts`, which rechecks enrollment, registry, policy,
runtime, definitions and bounded local evidence requirements. `PreparedPlan`,
`OwnedArtifact`, `SubmitRequest`, `Submission`, `JobRequest` and `JobOutcome`
belong to `critx_runners::engine::provider`; they contain no CERT configuration.
Static preparation does not dispatch a check or grant effect authority.

After reviewing exact plan bytes, the operator may explicitly enroll the
desired **local-computation** scopes:

```sh
critx-workflow native authorize --root /absolute/private/provider \
  --plan /absolute/operator/plan.json \
  --until-ms "$UNTIL_MS" --permissions admit,execute,pause,resume,cancel
```

`UNTIL_MS` must not exceed the plan's actual authority expiry. The
`local-operator` lookup label is not a bearer token. `authorize_plan` checks
the installed provider/registry/policy/runtime/ledger; actual admission and
control recheck current capabilities. Revocation cannot be bypassed through
a cached governance snapshot. No scope authorizes external/physical effects
or domain acceptance.

The embedding consumer calls `submit(SubmitRequest)` with the exact prepared
plan and selected delivery. Submit-only reserves the original job without
fabricating a terminal receipt. An explicitly selected worker supplies real
fresh native resource allocations:

```sh
critx-workflow native work --root /absolute/private/provider \
  --attempt examination-01 --roots /absolute/private/roots.json
```

The worker uses `CompiledPlan::ready` and native files-ledger permits, not a
second scheduler. Unknown activities are never redispatched. Failure retains
the original attempt, plan, ledger and uncertainty.

CERT owns `critx-cert --native-root ... <purpose>`, `extract-plan` and
`native-handoff --installation FILE --output NEW_DIRECTORY`. Its handoff
creates supplied input/configuration files from a real successful installation;
fresh work/output/scratch allocations remain runner-owned. Build CERT with
`cli,native`, and install its provider using **that exact CERT executable**.
A Workflow/qualifier enrollment cannot be adopted by CERT. See CERT's
integration guidance for plan/run/result commands and their bounded fixture
meaning. Historical four-purpose joins and 31-case evidence retain their
original source/executable identities; they do not qualify this cutover.

## Original jobs, distinct controls, and same-ID recovery

```sh
critx-workflow native project --root /absolute/private/provider --attempt examination-01
```

`project_job` yields exact native Head, state CAS digest, provider, original
ledger and OperationRecord. `apply_intent` takes `NativeJobIntent {attempt,
request, action, expected_state_sha256}` and returns the actual retained native
ControlReceipt. CERT `job control` maps to this same API; request ID, expected
state digest and explicit `local-operator` binding are required. Pause/Resume/
Cancel have distinct current capabilities; Resume additionally needs Execute.
A request acknowledgment, applied or reconciled control, and observed process stop remain distinct fields; controls are CAS-checked, exact-repeat receipts replay from the original ledger, and changing a reused request's action or state conflicts.

A repeated explicit submission first performs the owning store's authenticated
`find_operation`. Matching original plan/request/operation/preferences returns
`already_known` and its original observation; it does not dispatch again.
Changed bytes under the original attempt conflict. Unreadable/missing history
is an error, not an absent operation or permission to reserve elsewhere.
Use explicit `native work` for eligible original reserved work, and recovery/
reconciliation for original uncertain permits.

For loss of contact/crash, retain the original attempt, operation ID, provider,
ledger, admitted fence, request and raw plan/config/receipt digests. `job`
with a result request reads the original body/closure, not a reconstructed
terminal result. Status and result reads do not need a current Execute grant or
current execution qualification. Native terminal state without its retained
receipt is not reported as an invented successful result.

```sh
critx-workflow native recover --root /absolute/private/provider \
  --attempt examination-01 --request recover-original-01
```

Recovery only fences expired original permits into the native unresolved state;
it never automatically resubmits. For terminal original ledger state with a
complete retained observation population it explicitly publishes the checked
terminal receipt if settlement had stopped before receipt publication. For
unstarted canceled/skipped activities, the receipt explicitly records **no
process dispatch and no CheckResult**, never a successful check or observed
stop.

When actual original native completion evidence is recovered, the operator may
supply a private evidence file `{observation: ArtifactBinding, artifacts:
CapturedArtifact[]}` and invoke `native reconcile --root ROOT --attempt ID
--activity ACTIVITY --fence ORIGINAL_CURRENT_FENCE --request ORIGINAL_RECOVERY_ID
--evidence FILE [--completed-at-ms ACTUAL_TIME]`. The store verifies original
fence/delivery/plan/check/result/environment/observer/time bindings and retains
exact evidence before settlement. This is a privileged native recovery API,
not an evidence-provided permission or a check-selected callback. Without real
original evidence, preserve Unknown/Required rather than repeat an effect.

Grant IDs are `grant-<first 32 raw plan SHA256 hex>-<permission>`.
`native revoke --root ROOT --grant ID` is explicit, private native governance;
a report/config cannot revoke or grant anything.

## Real bounded check-service transport

The concrete transport is a same-account private Unix service, not an HTTP mock
or a supplied-endpoint client. This is an explicit `CheckService` profile:
protocol `critx-check-rpc/1`, transport `unix-private`, installed authenticated
service ID, exact schema/registry/provider/profiles, request/response byte bounds,
finite timeout and supported controls. The client plan must include the exact
service descriptor input. A different descriptor/registry/provider is rejected.

Install a local host as above with the service descriptor included in its
artifact closure. Separately install the client with the same qualified
registry/policy/definitions/provider and `remote:{socket,credential_file,service}`,
`local:[]`. The socket and credential locations are operator-native inputs, never
serialized evidence-selected endpoints or credentials. The credential file is a
private 64-byte ASCII-hex random secret with **no newline**; create/distribute it
through the operator's existing native secret-custody procedure, not CERT input.
The service socket parent is private 0700, socket is same-UID 0600. This is
same-account authentication; it is not an internet/TLS/foreign-host claim.

```sh
critx-workflow native serve --root /absolute/private/service-provider \
  --socket /absolute/private/service-socket/check-01.sock \
  --credential-file /absolute/private/check-service-secret \
  --service /absolute/operator/service-binding.json \
  --roots /absolute/private/service-roots.json
```

`--service` is the exact descriptor's ArtifactBinding, not a descriptor-provided
endpoint. Listener launch never deletes/replaces an existing socket: use a fresh
explicit socket path while retaining the original provider root/ledger. Real
submission is served by `NativeProvider::admit_local`; wait executes the same
qualified LocalRunner; submit-only leaves work for explicit service-side
`native work`. Each request reauthenticates the current private native account
and separately checks current native Read/action scopes. Service operator must
explicitly authorize the **client's exact plan bytes** in the service-provider
root before that plan can run. Transport authentication alone grants no effect.

Use `remote:podman-checks` in the client CERT executor selector. Plan does not
connect to the socket or read the credential. Run/job operations use a bounded
four-byte big-endian length plus closed JSON RPC, fixed installed credential,
service descriptor equality, absolute request deadline, at most eight live
connections, exact retained control/terminal receipts and no retries. A lost
acknowledgment or nonterminal status never triggers automatic resubmission or an
invented terminal receipt; reconnect to the original provider and ledger to
inspect the original job, keeping any unresolved outcome unresolved.
Payload/retention overflow is a failed bounded admission/response, not truncated
passing evidence. One root allocation generation can be consumed only once;
provide fresh explicit service allocations for subsequent original activities.

## Native ReGen engine bridge

On Linux x86_64, select `--features engine-bridge` to compile
`native::engine_bridge::NativeEngineBinding`. It implements the maintained
`regen_host::engine::EngineBinding` trait over this **same** native provider,
files ledger, original operation and control APIs. Generic ReGen receives no
CritX source/assets, endpoint, credential, scheduler or effect permission.

Construct it with `NativeEngineBinding::new(provider, binding,
exact_descriptor_bytes)`. `binding` is the existing frozen six-field
`regen_host::engine::Binding`; the four projection/intent/receipt/subscription
schema bindings must hash the exact `regen_core::COMMON_SCHEMA_BYTES`. The
descriptor/implementation bindings are exact package/source declarations, not
runtime enrollment. The closed native `NativeDescriptor` has these fields:

* `format: "critx-workflow.engine-binding/1"`;
* `implementation`: the same binding as `EngineBinding.implementation`, whose
  digest equals the actual enrolled executable's SHA-256;
* `package`: `regen_state::wire::BytesIdentity` for that actual executable;
* `dependency_inventory`, `notices`: exact native `ArtifactBinding` references
  already captured in the installed immutable closure; use actual dependency
  and notice inventories for distribution qualification;
* `license`: this package's exact declared license;
* `control_payload`, `control_receipt`: the exact bindings returned by
  `control_intent_profile()` and `control_receipt_profile()`. Their source bytes
  are exported as `CONTROL_INTENT_SCHEMA` and `CONTROL_RECEIPT_SCHEMA`;
* `capabilities: ["pause","resume","cancel"]`;
* `maximum_intent_bytes`: positive, at most 65536; this native raw-byte ceiling
  is enforced before intent dispatch, in addition to generic `Bounds`.

Only an explicitly loaded local native provider can attach; a remote client
cannot relabel itself the local execution authority. Embed the native binding
in `regen_host::engine::Bridge::new(binding, Bounds::default(), cancellation)`.
The bridge's bounded `snapshot`, `submit`, `reconcile` and `next` methods
preserve the frozen wire shapes. Obtain native `read_authority(attempt)` and
`action_authority(attempt, ControlAction)` separately from the constructed native
binding **before** handing it to the generic bridge. These handles are not
serializable. ReGen session/read/write access cannot substitute for them.

The projection carries original plan, compiled mapping, registry/input refs,
operation/activity/effect/fence state, counts and complete exact payload/lane
bodies. Runtime evidence is native state; the lanes for PCX assessment, domain
acceptance and external authority describe what this execution ledger
does or does not record. They do not infer an assessment, acceptance or grant.
The original native head/revision remains in the native payload. Projection
epoch/revision is a **separate** read-observation identity: cached same-revision
bytes stay identical; a refreshed observation receives a new revision. Linux
boot identity and `CLOCK_BOOTTIME` bound the five-second lease; a detected clock
discontinuity resets the projection epoch/cache rather than reusing a stale
action observation. A new process has a new issuer epoch. No prior-digest field
or alternate common schema is invented.
The issuer retains at most 64 distinct job views; exceeding that native cache
population is an explicit limit error. Reconstructing the binding preserves the
same native provider/history and starts a new read epoch, never a new operation.

For control, encode the exported `NativeJobIntent` as JSON and bind those exact
bytes in `Intent.payload` using `control_intent_profile()`. The frozen
`EngineIntent` must select the same request/target/action and exact current
projection epoch/revision/digest; actor/session correlation remains untrusted
data. Supply the exact raw intent and payload separately to generic
`Bridge::submit`. Native admission durably retains raw-intent digest/bytes and
original provider/ledger/plan/operation **before** the existing store's
expected-state CAS/control. The supplied distinct native action capabilities
are checked again under native admission; Resume also requires Execute.

The generic receipt's `requested` body is the original exact intent; applied/
reconciled documents carry the original native `ControlReceipt` bytes under the
native receipt schema, with its actual requested/applied/reconciled/observed-stop
fields. Lost response recovery calls
`Bridge::reconcile(request_id, raw_intent_sha256, original_attempt, read,
cancellation)`. It checks the retained exact envelope and original binding
before native receipt lookup. Missing/unresolved results remain errors; no
retry, automatic resubmit, action replay on resync or terminal fabrication is
performed. A changed actor/payload/raw byte binding under the same request ID
conflicts even when its parsed action looks similar.

This feature uses ReGen 2.1.1 (`regen-host`, `regen-core` and `regen-state`).

## Integration and evidence

Public native exports, with the qualified native feature/target:
`critx_workflow::native::{NativeProvider,Installation,CapturedArtifact,
QualificationRecord,LocalInstallation,RemoteInstallation,WorkspaceRoots,
NativeJobProjection,NativeJobIntent,transport}`; `engine-bridge` additionally
exports `native::engine_bridge::{NativeEngineBinding,NativeDescriptor,
ActionAuthority,CONTROL_INTENT_SCHEMA,CONTROL_RECEIPT_SCHEMA,
control_intent_profile,control_receipt_profile}`. `critx_runners::engine` additionally
exposes `CompiledPlan::mapping_bytes()` as a pure exact compiler projection.
`critx-state::execution::ExecutionStore::find_operation` distinguishes
authenticated actual absence from missing/corrupt provider history.
The three ReGen libraries used by this bridge are Apache-2.0.

Unexecuted behavior regression sources cover real disposable files/anchor/CAS, original-ID
submit-only reads without terminal fabrication, exact control receipt replay,
changed-request conflicts, revocation/read separation, framing truncation,
credential rejection and preallocation length bounds. Test registration fixtures
are isolated in the test binary and are **not** installed by the production
CLI/API. They are not OCI/service/platform qualification evidence. Parent
integration must build both feature modes, exercise a genuinely qualified native
host/ledger and actual Unix service, inspect resulting exact receipts, and
retain registry/foreign-platform qualification as explicit release blockers.
