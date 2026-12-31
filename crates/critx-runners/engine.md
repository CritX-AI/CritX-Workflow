# Plan admission and execution ledgers

Enable the `engine` feature of `critx-runners` to compile plans, check evidence budgets, and select eligible steps through `critx_runners::engine`. Admission reads the supplied bindings without dispatching tools or connecting to a provider. `files-ledger` enables the private Linux file execution ledger in `critx-state`, and `local-exec` adds the bounded native OCI process host on top of `files-ledger` (see its [local execution guide](local-execution.md) for prerequisites, tests, and unqualified host cases). Separately, [`critx-duroxide`](../critx-duroxide/README.md) provides the optional native PostgreSQL/Duroxide executor whose `local-exec` feature bridges the same process host to PostgreSQL observations; neither provides an installed service or the CERT runtime caller.

## Admission sequence

1. A native host enrolls and authenticates a principal through `HostTrust`.
   Enrollment is an explicit host attestation seam, not an LDAP, SSO or hardware
   verifier. Obtain current governance capabilities; a JSON identity is not one.
2. Supply exact policy/registry/descriptors, tool/environment/parameter/result
   schemas, evidence and all referenced bodies through `critx_wire::ArtifactSet`.
3. `Registry::admit` requires native configuration authority and separately
   supplied non-serialized `Qualification` observations. These pin implementation,
   environment, profile, target, runtime, control support, concurrency, resource
   bounds and validity. Referenced reconcilers must also be registered and
   qualified for the same profiles. Artifact/configuration input cannot register
   executable code or assert that isolation was qualified.
4. `CompiledPlan::compile` checks immutable raw bindings, selected runtime/provider/
   ledger, semantic preferences, configuration, typed parameters, current policy,
   caller-pinned lifecycle prerequisites, the bound plan and the activity DAG. Build stages
   that require criticism bind their approving verdict before becoming eligible.
   Supply `RoundInputs` with the selected baseline and cited attempt originals;
   place the approving verdict in the baseline. Supply known sibling references
   (`other_verdicts`, `other_plans`, `other_decisions`) and their delivery-view
   bytes for the foundation's conflict checks. Pass installed registry material
   separately as the native `ArtifactSet`. Only the selected lifecycle closure
   belongs in `RoundInputs`: the journal retains those exact private bytes.
5. Before reservation and every new delivery, the selected native adapter rechecks
   current registry/policy qualifications, exact native authority and required
   human/AI gate evidence. Admission is scoped to the raw plan digest and
   provider/ledger. Requester/delegate names constrain execution but do not grant
   permission.
6. For files, `reserve_files` commits intent before delivery eligibility;
   `begin_files` returns `StepAdmission::Ready` with a non-cloneable,
   non-serialized `StepPermit` only after a new durable start. The PG adapter uses
   the shared sealed transaction seam below. Replay/`Known` and uncertain
   publication/`Unresolved` never contain a new permit. Reconcile the original
   request/binding instead of manufacturing another effect request. Reopen with
   `ExecutionStore::reopen_admission` or `OpenProvider::reopen_admission`, then
   `CompiledPlan::compile_admission` with current native qualifications. The durable
   provider reads the original dispatch and its inputs under plan-scoped Read.
   Dispatch expiry stops new effects, not collection or retirement of the original round.

`ready` returns a deterministic frontier for one operation; `ready_in` uses the
selected ledger snapshot and counts active work across **all** its operations.
Both check operation ceilings and capability ID/digest concurrency, including
candidates already selected in the returned frontier; `ready_in` also applies the
64-active global ledger ceiling. Running, paused, settling and unknown deliveries
occupy capacity and hold their dependents. Unrelated eligible branches may progress
within the remaining ceilings. These methods are neither schedulers nor execution
grants: native begin validates persisted eligibility again.

## Shared transaction and permit contract

`critx-state/execution-ledger` exposes `execution::transaction::{TransactionInput,
PreparedTransaction, TransactionPublisher, TransactionOutcome}` independently of
file storage. A provider loads exact head/snapshot, immutable bodies and the
**complete** bounded receipt/snapshot population under its own lock/transaction.
`PreparedTransaction` validates authority, immutable admission and actor bindings,
lifecycle, full observation/result custody, fences, concurrency and reserved
settlement capacity. The native publisher holds that transaction through
publication and rechecks current authority/time. Only a confirmed new durable
start releases the pending permit; replay and uncertain commit do not.

Snapshot `last_scope` retains the actual mission/store/provider permission and
plan binding for the last mutation; request replay compares it along with the
original intent. The retained requester actor must match the admitted principal
and issuer. These serialized observations cannot construct native authority.
Permits bind the provider/history ledger identity (or protected file roots), plan,
attempt/activity/effect, delivery fence, worker and original atomic deadline.
`StepPermit::read_identity()` returns an `Arc<PermitIdentity>` for bounded
read-only native observation. Cloning that identity cannot recreate the consumed
effect permit.

## File ledger and recovery

Use two separately selected, disjoint, owned mode-0700 roots: ledger data and a
protected continuity anchor. The anchor must not be inside the Git/export root.
The Linux adapter checks ancestors, file ownership/type/mode and hard-link count.
It is a cooperating native-writer design, not protection against a malicious
owner who controls both roots or a claim of cryptographic hardware anchoring.

The exact genesis head is durably pinned **before** initial ledger publication.
An interrupted initialization may leave a revision-1 pin with no ledger head;
only the identical owner/store/provider genesis can complete it. Reopening a
populated ledger with a missing anchor, a regressed head or conflicting lineage
fails closed. Initialization never adopts a repository-supplied baseline.

Each immutable snapshot binds the original request and a canonical intent digest.
Retries authenticate first, validate anchor lineage, then compare that request's
original snapshot. Same request with changed method, expected head, activity,
fence, outcome or evidence conflicts. A renewed credential may read an already
committed identical request; it cannot create another delivery. Expected-head CAS
and current native authorization remain separate checks.

The native writer locks are never stolen. After an abrupt exit, an
operator must establish that no writer is active before recovering that exact
owned lock. An uncertain publication is resolved with `reconcile_commit` using
the returned store request and binding. A still-running delivery is not declared
absent: only expired leases are fenced into unknown state. Native registered
reconcilers must establish no effect, completed-within-original-deadline, stopped
or still unknown. There is no exactly-once effect claim.

Eight still-unknown observations per delivery are retained with request identity
and observer custody. Exhausting this bounded population blocks further unknown
updates, not the capacity reserved for settlement/control. Intentional repetition
requires a new attempt and reconciled prior receipt; it is not transport retry.

## Observation, control and authority

`Settlement::Run` and `Reconciliation::Run` accept a `ValidatedRecord` from the original attempt views; the ledger checks its plan, catalog binding, frozen selection, cell, stage, role, and run ID against the original admission and retains stage outputs by exact length and digest. A completed run records execution rather than independent acceptance, and native stop and no-effect observations stay distinct so neither a canceled run nor a lost reply stands in for either one.

The terminal receipt binds a `critx.inventory/1` of the plan and the observed stage outcomes; it is not a decision. Control state, actors and fences remain in the native journal.

Natural grant expiry blocks new effects. `Governance::recheck_continuation` is
only for an already admitted atomic step within its original deadline; current
credential revocation or policy/entity-generation changes still invalidate it.
An expired execution grant does not renew itself to admit a successor. Observation
and reconciliation use their own current authorization.

After the operation deadline or original effect-grant expiry,
`critx_state::execution::retire_reserved` prepares exact
`critx-execution-expiry/1` evidence for **all** still-reserved activities. A current
Observe-authorized native transaction validates and publishes their Skipped state;
it does not execute them or stop already-admitted work. The PG frontier invokes
this retirement path. Active work still needs original-deadline settlement or
same-effect reconciliation; expiry is not evidence of absence or observed stop.

Pause latches scheduling even if an in-flight activity settles. Resume additionally
requires execution authority. Cancel latches the remaining target population;
requested/applied/reconciled/observed-stop remain separate. A target that completes
successfully after cancel cannot be reported as an observed stop. Terminal receipts
must match the retained requester, per-check observer, result, fence, deadline,
control and state populations. Publication of the receipt itself is idempotent.

Read authority can be ledger-wide or scoped to one plan. Scoped body reads allow
only pre-approved inputs and the retained operation's native-observed/receipt
inventories; knowing a digest or naming it only in a producer result does not
expand read scope. No read method grants submit/control authority.

Native Failed/Unknown/Stopped/NoEffect transitions require closed
`critx-effect-observation/2` source attestations, exact original
operation/activity/delivery/fence/deadline/observer bindings and retained raw
source bodies. A named engine admission hold records that its registered handler
was never invoked; it does not claim an observed stop. Opaque status strings or
cancel acknowledgments cannot resolve an unknown effect or admit a fresh retry.

`EvidenceLimits` and `EvidenceRequirements` are provider-neutral retention
contracts. The local runner requires explicit backend fit before a process; the
PG provider retains an immutable agreement and reserves future history/evidence
under its native transaction. Logical capacity is distinct from physical
availability, effect authority and domain success.


## Verification and limits

The engine suite exercises admission identity/expiry/revocation, exact registry
qualifications, unregistered reconcilers, cycles/dangling dependencies, foreign
subject missions, malformed frontier populations, durable CAS/retry, lease fencing,
pause/cancel transitions, bounded unknown observations, scoped readback, terminal
receipt custody, rollback detection and interrupted genesis recovery.

End-to-end file-ledger tests exercise initialization, reservation, start, same-request
replay without a new permit, settlement, dependent frontiers, native schema
validation, scoped result readback, and reopen in owned temporary roots using
synthetic tool qualifications and domain results (no third-party check, sandbox,
remote service, Duroxide instance, or physical environment runs). PostgreSQL/Duroxide
tests exercise two runtime/worker peers with bounded native async activities and
synthetic host qualification in one harness process; see the
[provider guide](../critx-duroxide/README.md) for covered concurrency and control
cases and unqualified deployment, cross-process crash, and fault cases.

Local unit and integration tests exercise native ledger mechanics only; they do not
establish universal durability, external authentication, OCI host qualification,
domain acceptance, or release readiness. Full OCI smoke qualification requires
distinct fresh bounded tmpfs devices and an exact runtime closure.
