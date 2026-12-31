# Bounded local execution

## Scope and delivery boundary

The optional `critx-runners/local-exec` adapter runs a bounded OCI process. The
engine’s file ledger retains the observations for assessment and settlement.
In scope: native
registration, executable/config/input custody, cleared environments, owned roots,
process I/O, stop/reconciliation, domain evaluation and regression callers. Out of
scope: tool/image installation, mounting filesystems, live configuration changes,
physical/external effects, a scheduler, runtime services, domain acceptance and
publication authority.

## Supported profiles and actual prerequisites

The implementation targets **Linux x86_64**, with an explicitly enrolled, exact
Podman executable and its fixed OCI runtime/helper/library/config closure. Podman
itself is selected by its absolute enrolled path. The only host helper lookup is
the private, exact `MappingHelpers` scope described below; inherited PATH and
broad system-directory lookup are rejected. The adapter does not contact a
Podman service, pull an image or install a dependency. The image selector is an immutable local
`sha256:<64 lowercase hexadecimal>` image ID. The entrypoint is a copied,
digest-checked native ELF mounted read-only at `/critx/tool`; script entrypoints
and implicit host-shell/interpreter selection are not supported. An enrolled ELF
tool's own input interpretation is governed by its fixed native tool contract,
not inferred from ELF magic. The image/native qualification must bind its dynamic
libraries and other runtime dependencies. The reference owner must be non-root.

* `critx-check.local-sandbox/1` requires the engine's `LocalSandbox` qualification
  and the matching concrete `RuntimeQualification`.
* `critx-check.trusted-native/1` is a **distinct TrustedNative qualification**, not
  a sandbox assertion. This implementation still uses the same bounded OCI
  mechanism; it does not provide an unrestricted host-process escape hatch.
* Other profiles/targets, missing controls, stale qualifications, external and
  physical effect classes, unbounded ordinary output directories and unavailable
  runtime installations fail closed. There is no fallback profile.

**Deployment qualification is a real gate.** Source, synthetic fixtures and
bounded subprocess tests do not qualify an installed OCI host. A trusted host
must produce evidence covering the exact runtime/config closure, local image,
cgroup-v2 CPU/memory/swap/pids enforcement, rootless keep-id mount behavior,
read-only root/input mounts, network/device/socket exclusions, runtime timeout,
and descendant stop/inspect behavior. The host must prepare separate fresh owned
mode-0700 output and scratch **tmpfs filesystems**, each with whole-filesystem
capacity no larger than its admitted bound. The runner measures type/capacity and
rejects shared quotas; a periodic file-size scan is not a quota. A fresh owned
mode-0700 work directory must be path-disjoint from both. All three roots must
also have **pairwise distinct filesystem device IDs**, checked at claim and
again before execution; separate directory names on one device are insufficient.
The runner never mounts these filesystems. Do not mount a host socket, tool cache
or extra volume.

Create explicitly disables replacement, automatic restart, an injected init and
image healthchecks. Qualification must additionally exclude host lifecycle hooks,
watchers, implicit device/socket/extra mounts and unbound helper/config discovery.
Default behavior is not evidence that those mechanisms are disabled.

`RuntimeQualification` and the existing engine `Qualification` are non-serialized
native host attestations. Setting booleans is not a verifier, a benchmark or host
qualification evidence. Their capability/profile/class/evidence must agree, be
current, and cover every required mechanism; a host that cannot establish one of
those facts must not enroll the profile.

## Registration and exact-byte custody

`LocalRegistration` is a native Rust value, never deserialized from an operator
file, repository artifact, plan, environment variable or receipt. It fixes:

* the capability registration and installed tool/runtime `HostFile` paths plus raw
  binding/length, exact expected runtime `--version` stdout, and dependency files;
* a closed set of native global arguments (`--root`, `--runroot`, `--runtime`,
  `--storage-driver`, `--cgroup-manager`, `--tmpdir`), with a byte-bound fixed OCI
  runtime and container/storage/registry configuration files;
* a closed native control-plane environment; caller PATH, proxy, endpoint, shell
  and remote-service selectors are rejected. Mandatory `mapping_helpers` installs
  the sole private helper directory as host PATH after live custody validation;
* immutable image, literal argv template, typed parameter slots and artifact slots;
  artifact slots resolve only to `/input/<raw-sha256>`, not supplied host paths;
* flat bounded output filenames/IDs/formats and a raw tool report selected by the catalog;
* an independently enrolled observed environment, unknowns, qualification and
  limitations. The runner never manufactures observed components by copying a
  requested environment.

`manifest_bytes()` emits the deterministic inert `critx-local-registration/2`
invocation projection. Enroll its exact raw binding in `LocalRegistration.manifest`,
descriptor.resources and the check's resource closure **before** native
qualification/plan compilation. It binds argv, output mapping, image, native
config/paths/environment, complete mapping-helper metadata and qualification
identity. The `mapping_helpers` object contains `directory`, `uidmap: {path,
binding}` and `gidmap: {path, binding}`. Both exact helper HostFiles must also occur
in `runtime_dependencies`, with matching paths **and** bindings. Changing any of
these fields cannot reuse the same plan. Active `/1` registrations are not
accepted and have no compatibility alias or default; historical evidence is
unchanged. The manifest is data and is never an executable-registration factory.

`MappingHelpers` is a native, non-serializable value with public `directory`,
`uidmap` and `gidmap` fields, `Clone`, and privacy-safe `Debug`. After identity
drop, native setup calls `MappingHelpers::create(directory, uidmap, gidmap)` with
two explicitly selected canonical, exact-byte-bound executable HostFiles. It
exclusively creates a new current-owner mode-0700 directory under canonical
root/current-owner ancestry. Only root-owned sticky directories may be writable
by other users. The scope contains exactly `newuidmap` and `newgidmap`, symlinked
to the selected absolute canonical files. It never copies or installs a set-ID
executable, changes helper ownership/permissions, executes a helper or escalates
privilege. Failed creation retains owned partial evidence for explicit
reconciliation; it does not delete or adopt an existing directory.

`validate()` rechecks the private directory, ancestry, exact two-entry population,
symlink ownership/targets, helper executable permissions and actual file
digests/lengths. Missing, extra, rebound, regular-file or relative-target entries,
unsafe directories/files, and relative, compound (`:`), newline, NUL or oversized
lookup paths fail closed. Helper metadata alone cannot create a directory or
enroll execution. This narrowly scoped native-owned symlink admission leaves
payload/artifact symlink and hard-link rejection unchanged. Ordinary helper
root ownership and set-ID semantics are preserved by links to the original
files; root or enrolled-owner compromise remains outside the custody boundary.

`apply(&mut Command)` validates and sets PATH to only that directory, with no
suffix or inherited lookup. `LocalRegistration.mapping_helpers` and
`OciInvocation.mapping_helpers` are mandatory. Every runtime command, including
version/create/start/kill/inspect/remove and the abandoned-activity stop path,
rechecks the helpers before execution. Preparation and completion also check the
scope, so a changed helper/link population prevents a passing observation.
Foreign platforms return Unsupported rather than claiming this Linux x86_64
custody implementation.

Every installed native file is streamed through its exact digest/length before
and after execution. Files and ancestors require root/current-owner custody,
without group/other writable files or non-sticky writable ancestors; each retained
regular file has one hard link. This is a cooperating-owner boundary, not defense
against a malicious owner of that native account. Inputs/configuration/resources
are materialized from pinned `CheckArtifacts`, flushed, mounted read-only and
rehashed after execution. The tool is copied, flushed, checked as ELF and rehashed
before mounting. Missing or mutated custody prevents a passing observation.
`--version` is actually executed only after a durable permit; its stdout must
match the enrolled exact bytes. Tool version metadata and image dependency
closure remain explicitly **host-attested**; executable bytes and the runtime
version are observed by this runner. No version probe occurs in planning.

Owned-path observation is a cooperating-account boundary: hashes before/after do
not prevent a malicious account owner from changing a runtime path during exec.
Image identity does not bind the host kernel/drivers. These limitations and the
actual measured host kernel are retained in the observed environment.

Runtime clients clear the inherited environment and use only the native enrolled
scalars plus the validated private host helper PATH, with current directory set
to the original owned work root. Parent repository cwd/PATH/shell never select a
host program. The tool has fixed `/output` cwd, `--unsetenv-all` and only explicit
native-enrolled scalar variables. The host helper PATH is never passed to the
container payload, and a payload PATH assignment is rejected. Effective
runtime/image environment semantics remain an exact qualification obligation.

## Bounds and process lifecycle

The default protocol ceilings remain 600 seconds wall/CPU, 2 GiB memory, 64
processes, 4 GiB scratch, 512 MiB output, 32 MiB combined logs and 5 seconds stop
grace. This adapter accepts whole-second wall bounds, at least 4 KiB logs, at least
100 ms stop grace and a CPU budget large enough for Linux's 1 ms minimum bandwidth
quota. Unsupported
quanta are rejected, not rounded up into a broader budget.

The container is created with pull disabled, network none, no DNS/proxy/hosts
injection, read-only root, no automatic writable tmpfs/image volumes, no persistent
runtime log driver, dropped capabilities, no-new-privileges, private process/UTS/
cgroup namespaces, IPC none, rootless keep-id and a cleared container environment.
The only mounts are read-only inputs/ELF and the owned bounded output/scratch
roots. Only explicitly enrolled literal nonsecret scalar environment variables
are supplied; PATH, secret bindings and artifact/binding environment assignments
are rejected. Set needed locale/timezone/TMPDIR explicitly in that enrolled
nonsecret environment; ambient variables are not enumerated or dumped.

Memory equals memory+swap ceiling (no additional swap allowance); pids are bounded
at the cgroup. A 100 ms CPU bandwidth period and zero burst are explicitly set.
`cpu_quota()` conservatively reserves the number of quota periods in the wall plus
stop interval, including boundary slack, so the aggregate quota envelope stays
within the requested CPU-time budget. This is not RLIMIT_NPROC or a per-process
CPU claim. The installed runtime/kernel's enforcement still needs qualification.

Stdout/stderr use nonblocking bounded reads and a shared combined ceiling, with
finite per-poll quanta. Separate reserved control-plane log capacity prevents a
noisy workload from consuming the normal stop/inspect budget. Overflow sets
truncation, requests stop and cannot yield a passing result. The client uses a
fresh process group; safe rustix signaling stops that group. Runtime kill and
inspect target the **original retained container ID** to stop/check the container
population; exiting or killing the Podman client alone never proves descendants
stopped. Exceptional paths also request bounded stop through the same ID.

Host runtime helpers/control-plane storage and memory are trusted deployment
infrastructure, not charged as workload scratch/RSS. Source does not claim hard
real-time safety guarantees from an OS timeout or stop acknowledgment. Scheduling
latency, OCI implementation behavior and the container's virtual /dev support
belong in the qualification. Physical devices/effects are not supported.

## Admission, controls and recovery

Use the existing engine sequence, with no second scheduler:

1. Compile the exact plan, registry, policy and full byte closure. Calculate the
   complete `local_evidence_requirements` and provide explicit backend
   `EvidenceLimits` and agreed `EvidenceRequirements` to `LocalRunner::prepare`.
   Preparation is inert: it checks the native registration, immutable plan and
   complete backend fit without reducing declared output/log quotas.
2. Call `CompiledPlan::reserve_files` and resolve uncertain publication using its
   original request/binding. Reserve is not permission to spawn.
3. Call `CompiledPlan::begin_files`. Only `StepAdmission::Ready` supplies an owned,
   non-cloneable `StepPermit` to `LocalRunner::execute`. `Known` and `Unresolved`
   supply no new permit and must never invoke another start.
4. Await `LocalRunner::execute` in a qualified native activity on a Tokio runtime
   with time enabled, never orchestration replay. Pass `Arc<CompiledPlan>` and
   `LocalSources = Arc<[LocalSource]>`; each source owns its exact binding and
   moved `Vec<u8>` body. Preparation, file observations, evidence persistence,
   source/executable hashing and domain evaluation use bounded blocking-pool
   phases without copying payloads onto another executor. Claim roots with
   `OwnedRoots::claim_async` after Ready, not during planning.
5. Supply a compiled native `NativeExecutionObserver`, not serialized data. It
   authenticates the permit against the **actual provider**, current scoped Read,
   fence/worker/lease/deadline and retained plan, and returns an authenticated
   operation observation. `FileExecutionObserver::new` owns `Arc<ExecutionStore>`,
   `Arc<Governance>` and `Arc<Capability>`; the supplied governance/read references
   must be those same native enrollments. Its blocking-pool read uses
   `StepPermit::read_identity()` and `ExecutionStore::observe_permit`; readonly
   identity cannot convert back into an effect permit. A writer handle may point
   at the same protected file store; there is no duplicate ledger. The opt-in
   `critx-duroxide/local-exec` implementation uses `OpenProvider::observe_step`
   against its enrolled PG provider, never a shadow file store.
6. Each async observation has a bounded timeout. Native wall/monotonic time is
   refreshed after the await and immediately before spawn. Preparation verifies
   exact native custody and a durable single-use work marker precedes every
   process. Version/create/start each occur at most once; no admitted effect retry.
   Live polls preserve continuation authority: pause permits this original atomic
   step to settle but blocks successors, and natural expiry does not renew it.
   Revocation, cancel, stale fence/lease/read or original deadline cause bounded
   stop/reconciliation. The original monotonic cap cannot be recreated or renewed.
   Stop/inspect precede evidence fsync/hashing; async cleanup can only target the
   original ID within its existing deadline and never claims an observed stop.
7. Return native observation, bounded raw bodies, domain assessment and original
   borrowed permit. Success or failure never returns the consumed owned permit,
   so another fresh work root cannot re-execute the same delivery. Stage bodies
   under current Observe, then settle on the actual provider, retaining exact
   request/head across uncertain CAS publication. `stage_files`/`settle_files`
   are explicitly blocking native conveniences, not Tokio-worker calls. Final
   receipt publication remains the shared engine/state responsibility.

`retained_observation()` returns the retained artifact for the current native
`ProcessCapture`, separate from the selected reader’s assessment of the tool report.

`completed_at_ms()` is a native completion observation after stop/domain evaluation,
or None for Unknown; it is not recomputed by observer projection. Generic
Duroxide/native activities retain that timestamp with the full observation/body
closure. If the lease requires fencing, the host uses shared `recover_pending`
and `Reconciliation::Observed` with the current fence and original admitted
observation. A late successful publication needs its original in-deadline
completion proof; refreshing Observe never supplies a new execution deadline.

The file adapter's owned `Arc<Governance>` is a **pinned native policy snapshot**,
not a watcher/reloader. Shared HostTrust revocation remains live, and file-ledger
cancel is observed. Out-of-process policy-generation changes require a native
observer that refreshes/rechecks authoritative policy, or an operator control that
cancels active deliveries before policy cutover. Do not qualify a static snapshot
as universal revocation detection. Observer freshness/authority errors fail closed.
Native configuration/qualification cannot verify arbitrary host code. Tokio timing,
bounded cancellation-safe provider reads and bounded protected local filesystem
I/O are deployment qualification prerequisites; absent them do not enroll/run a
profile. A timeout abandons only a readonly observation, never authorizes another
effect. Blocking-pool reads may finish after their await is cancelled; they cannot
reserve, begin, settle, spawn or mint a permit.

A successful kill request is not observed stop. The runner requires runtime
inspection of a non-running zero-PID container plus acknowledged kill and the
runtime's encoded 137 termination result. This does not independently prove the
tool's signal or causal ordering; the runtime exposes an exit representation,
not a signal measurement. Client exit/signal are retained in separate process
evidence and never substituted for the tool's exit. A process that exits
successfully after cancel is not reported as an observed stop. Failed/missing
stop inspection leaves `Unknown` / reconciliation-required; failed cleanup never
authorizes restart.
The original container ID is retained in create evidence; the deterministic work
marker retains its name even if creation acknowledgment is uncertain. Container
metadata removal is bounded and attempted only within the original execution
window. Unremoved metadata, crashed workers and missing acknowledgments require
same-ID native reconciliation. There is **no exactly-once claim**.

`LocalFailure.may_have_started` means preserve/reconcile that original identity;
never mint another request/attempt or reinterpret failure as not-started. Even a
pre-effect failure consumes the delivery handle. An intentional repeat needs a
new plan attempt and current authority after reconciling the prior effect.

## Result and evidence contract

The native host retains the original process result, report, environment observation, logs and output bodies. The host supplies `ReportReader`. Its identity must match the frozen selection; missing or truncated capture cannot yield a successful assessment. An unsuccessful report does not change the recorded process exit status. The Workflow caller constructs the run with its original selection and receipt, validates it against the attempt views and settles it. `LocalRun::settle_files` compares the run to the captured state and output bindings. A cancelled or uncertain run is not proof that the original effect stopped.

## Regression checks, bounded observations and qualification

Run the focused native process regressions from the workspace root:

```sh
cargo test --locked -p critx-runners --features local-exec --test local_runner
cargo test --locked -p critx-runners --features local-exec --lib local::
```

The first uses the public engine/state consumer API and isolated synthetic
qualification/result fixtures: native manifest bindings, unsupported profiles,
real filesystem quota rejection, CPU envelopes, stop-evidence distinction,
reserve/start/replay, stale authority/fences, natural expiry, revocation,
pause/resume/cancel, original deadline and exit-zero/domain-result separation. The
second also exercises bounded regular-file custody/output inventories, real
helper-directory/link/hash/permission mutations, caller/payload PATH rejection,
and exact-link preservation of native file identity/set-ID bits. Ownership
branch tests use finite metadata classes rather than privileged `chown`.
Bounded subprocess tests start only the same test binary on an explicit
current-thread time-enabled runtime to exercise real pipes, cancellation, wall
timeout, process-group reaping and no-spawn stale control. Neither command requires
Podman, mounts, credentials, a service, helper execution or an external endpoint.
These are not sandbox qualification.
The optional dependency additions are rustix 1.1.5
(`std,process,fs`) and Tokio 1.54.1 (`rt,time`, no default features); no new default
runtime dependency is required.

These tests and bounded smokes do **not** qualify a complete OCI invocation.
The full OCI smoke test remains **unqualified**: distinct fresh owned
bounded output/scratch tmpfs devices and the exact runtime/OCI/helper/config
closure have not been prepared and qualified. No fixture booleans can close that
gap.

Actual local-tool qualification requires a reviewed native bootstrap with exact
installed runtime/OCI/helper/config/executable bytes, a pre-existing immutable
image, all current host evidence, three pairwise distinct root devices, current
Admit/Execute/Observe/Read capabilities and plan-bound gates. The bootstrap must
compile the manifest/definition/plan, reserve/begin, execute, retain the full body
closure and settle/read the same exact attempt. It must exercise actual
output/log/CPU/memory/pids/scratch bounds and descendant kill/reconciliation before
enrolling a profile. `OciInvocation::create_command` is the shared native create
constructor used by both `LocalRunner` and the maintained Workflow `native_engine`
source qualifier. It requires the same live `MappingHelpers` scope; direct native
bootstrap/control/recovery commands must also call `apply` immediately before
execution. Qualification and the Workflow Installation record bind the directory
and both exact file bindings alongside the runtime dependency closure. Their
owning formats cut over together to `critx-native-oci-qualification/2`,
`critx-workflow-installation/2` and `critx-workflow-local-installation-inspection/2`,
without a global Hephaestus protocol version change. This source cutover does
not qualify an installed profile or grant execution authority.
Build `examples/native_oci_tool.rs` locally for the
exact pre-installed image ABI. Its finite workload cases include a complete 2 MiB
declared output and a bounded private append; the latter establishes actual
uncertainty/hold for the distinct non-idempotent definition, never external or
physical authority. The maintained Workflow facade owns `examples/native_engine.rs`,
its 31-case population, source-owned crash worker, local setup harness, exact
installation handoff and the [operator commands](../critx-workflow/NATIVE.md).

The qualifier observes exact cgroup controls, active CPU throttling/PID exhaustion/
memory OOM, read-only mounts/root, cleared environment, local image and opened
runtime/helper/config closure, ENOSPC at both exact filesystem bounds and
timeout/descendant stop. It then exercises the existing native registry,
policy, definition compiler, files ledger, ready frontier, LocalRunner, controls,
same-history recovery and stale-fence rejection. Real child SIGKILL checkpoints
cover admission/effect/result/projection boundaries, with original runtime IDs
inspected/stopped before bounded pure recomputation. After-result recovery retains
the actual sealed native observation, exact original artifacts and completion
timestamp instead of executing that accepted result again. A distinct uncertain
non-idempotent effect stays held. Other cases cover concurrent duplicate/changed
intent, conflicting controls, active revocation, provider outage/restored original
anchor, independent control isolation and complete output closure.
It never substitutes a scheduler, host-process runner, historical qualification
claim or fabricated receipt. The final Installation is written only after every
case passes within the original five-minute install freshness.
Source availability, static command inspection and synthetic ledger tests are
not observed host qualification.

The private user+mount-namespace setup is a prerequisite probe, not a promise
that the existing profile supports nested namespaces. It retains all current
non-root/custody checks. In particular, initial-host root-owned runtime files
and path ancestors can appear as overflow UID when host UID0 is unmapped; that
does not satisfy root/current-UID custody. There is no overflow-UID exception,
root execution, privileged/global mount automation or silently altered profile.
An explicit owner-prepared-root mode performs no mount/unshare operation:
`ROOT/allocations/0..127/{work,output,scratch}` must already be fresh, real, same-UID
0700 directories; each triple has three different `st_dev` values, and output/
scratch each occupy their own empty tmpfs with whole-filesystem capacity exactly
8388608 bytes. The maintainer must obtain any materially different setup authority
explicitly; unavailable native resources remain a held criterion, not promotion.
