# Native evidence agreement

`critx_runners::engine::{EvidenceLimits, EvidenceRequirements}` is provider-neutral and
available without `local-exec`. It describes maximum object bytes, complete
closure bytes and complete closure object population. It does not grant execution
or observation authority.

The PostgreSQL provider admits at most 8 MiB per immutable object, 64 MiB for the
complete retained history (including the current ledger copy), 4096 request rows,
4096 immutable object rows, and 1024 evidence objects excluding ledger snapshots.
An individual native observation also obeys its frozen, usually smaller agreement.
`OpenProvider::evidence_limits()` returns the selected native provider limits.
Capacity rejection is `critx_duroxide::Error::Capacity`, including capacity failures
reported by the shared state publisher or provider-neutral engine.

## Before an effect

A source-owned `NativeActivity` must implement
`evidence_requirements(&CompiledCheck) -> Result<EvidenceRequirements>`. The bound
covers every raw artifact plus the primary typed observation returned by one
run, stop or reconciliation callback. Submission verifies the registered native
implementation and, when declared, the separately registered reconciliation
implementation. The immutable agreement stores the componentwise union of their
bounds in the native outbox's `budget` column, bound to its exact plan and attempt
in the same transaction as admission. Artifact bodies are never classified as
native budget configuration. Serialized workflow parameters cannot create a
registration, choose a different backend or enlarge this bound. Agreement bytes
count toward retained-history capacity. Namespaces without this
column require a new explicitly enrolled namespace; opening never migrates them.

Submission and every native publication run the same prospective capacity check
inside the existing PostgreSQL transaction and ledger lock. It includes:

- every remaining reserved request's immutable snapshot and request receipt;
- the prospective growth of the separately stored current ledger copy;
- every allowed delivery's initial observation, eight repeated Unknown
  observations and final settlement, using the exact declared closure population;
- the full bounded terminal domain receipt;
- the engine's two-body, never-invoked admission hold.

Snapshot ceilings measure immutable fields and account conservatively for every
protocol-bounded mutable field, all controls and cancellation targets. The ceiling
is stable while the same operation population progresses. Adding a new operation
reaccounts the snapshots still owed to all existing operations. This prevents a
later admission or control from spending another admitted effect's settlement
capacity. Capacity checks roll back their transaction; they do not delete earlier
receipts, snapshots, logs or outputs. Request replay remains in the shared
transaction validator and cannot issue a new effect permit.

The reservation tracks bytes and populations independently. An Unknown
observation consumes one reserved closure; exhausting repeated-Unknown capacity
still leaves a final settlement closure. Retry and graph limits are not rewritten
to fit the backend. A conservative complete-history bound that does not fit is
rejected before admission/invocation.

## Local capture

`local::local_evidence_requirements(limits, input_bytes, largest_input,
input_files, outputs)` computes the complete local capture bound, including the
result record, environment, immutable initial/final observations, six process
triples, all bounded logs and framing. The enrolled result and output ceilings are
included without reducing output or log quotas.

`LocalRunner::prepare` requires explicit retention limits and an admitted evidence
agreement as its final two arguments. A PostgreSQL native run receives that
agreement as the final `NativeActivity::run` argument. The real local runner
recomputes its complete budget from the actual checked source closure and enrolled
outputs in blocking preparation, before the first process. It rejects any bound
that exceeds either the selected backend or the admitted agreement. Retained and
final-observer bodies are checked against that same agreement; file staging uses
the selected retention limits rather than assuming 512 MiB for every backend.

## Typed settlement and qualification

`ActivityOutcome::Run` carries a validated `critx.run/1` matching the admitted
stage. `Effect` carries a typed effect observation and its raw sources. There is no opaque success or opaque non-success settlement path. Effect
settlement checks the actual invoked source-owned Handler/Reconciler mechanism,
original effect identity, fence, deadline, issuer and current Observe authority.
Only the engine's own never-invoked path can produce an EngineAdmissionHold.
Result reads export the typed observation and its retained raw sources.

These are logical retention bounds and trusted native source attestations.
They do not reserve physical disk, prove service availability, establish physical
exactly-once behavior, qualify a full OCI host or grant domain acceptance or
external-action authority. An acknowledgment loss remains unresolved and retains
the original identity for reconciliation.
