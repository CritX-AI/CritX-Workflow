# Producer progress and receiver evidence contracts

This contract implements the B01 protocol and files-only native receiver under
`mission-contract-r3.json`. It does not change the frozen producer channel,
existing wire/native versions, an installation, a producer pointer, or any
external join's qualification status.

## Provenance and vocabulary

`crates/critx-protocol/resources/native/progress/provenance.json` records exact
SHA-256 bindings for the six read-only K0 inputs, the selected producer schema
definitions, and three original-byte historical fixtures. Source paths are
relative to the `original` producer root; consumers need no checkout or runtime
ReGen dependency to parse these records.

`producer.schema.json` is an offline projection of exactly seventeen `$defs`
from frozen `common.schema.json`. Definition values, required fields, patterns,
limits and closed-object rules are preserved. Whitespace, the local `$id`, and
the local union root differ from the producer resource. The source-selection
checksum is over recursively key-sorted compact JSON plus its final LF, matching
`jq -cS`. Source provenance is checked during qualification, not by a permanent
source-copy test. The Rust structs are owned closed translations of the matching
`contracts.rs` types; they do not copy generated implementation code.

The two records copied as raw fixtures remain immutable observations:

- sequence 1, SHA-256 `965e0a0f02b34593c46a14393cfd253277db019154a144aa1c2ee0c47044adad`,
  is a draft predecessor without an offer;
- sequence 2, SHA-256 `bcb9003173b2bc5cafd17dc7100c329527f3ac5b00a23748db3f161a44d8f168`,
  has frozen interfaces and an in-progress attempt, **without a finalized offer**.

Synthetic finalized objects in the tests are explicitly test-owned. Neither
those objects nor passing protocol fixtures qualify a ReGen implementation or
establish a real owner-authored external-consumer receipt.

## Producer API

`critx_protocol::progress::producer` exports these closed `Serialize`,
`Deserialize`, `Clone`, `Debug`, `PartialEq`, `Eq` records:

- `BuildPointer`, `BuildProgress`, `FinalizedBuild`, `CoveredComponent`;
- `RepositoryBinding`, `InterfaceBinding`, `TargetBinding`, `Binding`;
- `QualificationCheck`, `Interfaces`, `BuildAttempt`, `ProgressAuthority`.

Literal schema/release/readiness and non-authority values are single-variant
enums. `InterfaceBindingKind`, `InterfacesState`,
`QualificationCheckDisposition`, and `BuildAttemptDisposition` preserve the
producer's exact snake-case vocabulary. Unknown fields reject at every object
level. Nullable producer fields are required fields; absence does not mean null.

The public entry points are:

```rust
progress::decode_pointer(raw: &[u8]) -> progress::Result<producer::BuildPointer>
progress::decode_progress(raw: &[u8]) -> progress::Result<producer::BuildProgress>
producer::decode_chain(pointer: &BuildPointer, records: &[&[u8]])
    -> progress::Result<Vec<BuildProgress>>
BuildPointer::verify_progress(&self, raw: &[u8]) -> progress::Result<BuildProgress>
BuildPointer::validate(&self) -> progress::Result<()>
BuildProgress::validate(&self) -> progress::Result<()>
FinalizedBuild::validate(&self) -> progress::Result<()>
```

The first two functions are also available inside `producer`.
`Sha256Hex` is reexported there. Producer SHA-256 strings are exactly 64 lowercase
hexadecimal characters without a prefix. Native `Digest` retains its
`sha256:` prefix. `Sha256Hex::to_artifact_digest` converts the same digest value;
it does not hash a serialization or normalize input.

`verify_progress` hashes the caller's **original record bytes**, verifies exact
pointer path/digest/stream/sequence equality, then decodes the record. The raw
input must be retained by the native owner if later evidence needs original-byte
identity. Typed equality deliberately ignores JSON object key order and
whitespace; byte identity does not.

### Structural and semantic limits

Each producer record or pointer is at most 131072 raw bytes, depth 32 and 16384
JSON nodes. There is no widening based on fixture size. Strings retain their
exact schema limits. JSON Schema string lengths count Unicode scalar values;
the parser permits up to four UTF-8 bytes per maximum-length scalar, while the
raw-record aggregate ceiling still applies. Producer sequence numbers range
from 1 through 9007199254740991. Sequence 1 alone has a null predecessor.

The duplicate-key bounded parser runs before the offline fixed schema and typed
conversion. Direct serde deserialization is not a substitute for these public
codecs: it cannot enforce raw-byte/node limits or relational constraints.
Constructed-record `validate` applies the same schema and bounded encoding
ceilings before its semantic checks.

`decode_chain` receives oldest-to-newest raw records, at most 256 records and
8388608 aggregate bytes, with checked byte arithmetic. Every adjacent link must
increment sequence in the same stream and identify the exact preceding raw
bytes. The final record must match the caller-supplied pointer. The first member
may be an already retained anchor rather than genesis; this helper does not
establish trust in that first anchor, authenticate the producer, prove current
head freshness, or authorize a rebaseline. The native receiver owns those
obligations.

A finalized offer requires literal `interfaces.state = frozen`, nonempty
`frozen_bindings`, and **exact ordered equality** with `interface_bindings`.
Bindings sort strictly by the UTF-8 wire strings `(kind, id, version)`; enum
declaration order is not the comparison order. Repeated identities reject even
when their full digests differ. Component bindings must equal a current entry
recursively, including repository/path/hash/byte count. No receive-side sorting,
subset substitution, union, case folding, alias, or coercion repairs an offer.

The current component population is sorted and unique by component ID.
Dependencies and feature identities are unique arrays; their original order is
preserved, not additionally constrained. Every dependency must be present in
that same current population. An iterative topological walk rejects cycles,
including self-cycles. Original source/build IDs, exact target,
toolchain digest and version, feature array, artifacts, qualification refs,
check evidence/population, compatibility and exclusions remain typed and intact.
A retained offer ID must identify the current finalized offer, never an older
unlisted offer. Draft or superseded records without an offer remain valid chain
members. Phase text and attempt disposition never manufacture an offer.

Derived typed equality covers the entire finalized offer, including all original
refs and limitations. The native gate selecting a scoped component closure
compares each complete selected component and its
transitive dependencies against its trusted native requirements; it must not
replace exact source identity with an ID-only match. Different targets or
features can be structurally valid producer data and still fail that native
consumer comparison. The protocol has no ambient consumer configuration and
does not dereference repository paths.

## Consumer records and non-authority

All consumer structs are closed and equality-comparable:

```text
ProducerAnchor { stream_id: String, sequence: u64, record_sha256: Digest }
PacketBinding { packet: String, revision: u64, gate_configuration: Digest }
Observation { boot_id: String, process_generation: String, monotonic_ns: u64 }
GateOutcome = Eligible | Waiting | Blocked           (snake_case wire)
GateCheck { id: String, passed: bool, detail: String }
OfferBinding = producer::FinalizedBuild
```

`GateReceipt` has exactly the shared contract's format/id/revision, packet,
optional producer/offer/observation, checks, outcome, continuity-gap flag and
optional prior-anchor fields, plus explicit non-grant fields:

```text
authority: NonAuthority::NotAuthorized                 -> "not_authorized"
implementation_acceptance: NotRecorded::NotRecorded    -> "not_recorded"
domain_acceptance: NotRecorded::NotRecorded            -> "not_recorded"
```

Its format is `GateReceipt::FORMAT = critx-progress-gate-receipt/1`. Every
nullable field is required on the wire. Offer binding retains the **entire**
closed finalized build and all original component/ref closure, rather than an
ID summary. An offer requires a producer anchor. Gate check IDs must be unique.
An eligible receipt requires an anchor, offer, observation, and nonempty all-passed
checks. Qualification and target availability are checked by the native gate
over its exact packet-required component/dependency closure, not unrelated
optional components retained in the whole offer for lineage. These conditions
describe evidence consistency, not proof that a native check ran. A receipt's outer byte
budget cannot widen the nested offer's independent producer ceilings.

`Observation` stores the native completion observation only. Protocol decoding
cannot verify the boot ID, process generation, CLOCK_BOOTTIME source, a five-second
window, producer authentication, artifact contents, or current receiver head.
A saved eligible receipt is historical evidence, never a fresh capability.
Native admission must reopen the current pointer, check its current full required
closure and refs immediately before each packet, and expire on restart, resume,
boot/process change, uncertain time, or continuity uncertainty. `eligible` does
not submit work, establish Claims, record acceptance, or authorize publication.

`ReceiverState` has exactly:

```text
format: String = critx-progress-state/1
store: String; mission: String; revision: u64; parent: Option<Digest>
owners: BTreeSet<String>
policy_generation: u64; policy_binding: Digest
anchor: Option<ProducerAnchor>
last_gate: Option<checks::ArtifactBinding>
continuity_gap_not_verified: bool
```

It implements existing `state::Record` without changing existing state formats.
Revision 1 alone has no parent; owners are a nonempty bounded unique set. An
accepted anchor requires the same snapshot to bind one last gate receipt in its
exact receipt format. A last failed/waiting receipt can exist without a first
accepted anchor. Prior immutable snapshots retain lineage; there is no lifetime
receipt vector. The native files-only transaction must atomically bind anchor
and receipt and hold on uncertain commit/readback. The protocol cannot enforce
native storage, policy, producer ownership or CAS itself.

The gap flag is retained evidence. Parsing it cannot close a gap. Explicit
owner-governed exact rebaseline must preserve prior native lineage and historical
gap evidence and require new verification; it does not mint a capability.

## Codecs and schema identity

Public bounded plain-payload codec pairs are:

- `encode_gate_receipt` / `decode_gate_receipt`;
- `encode_receiver_state` / `decode_receiver_state`;
- `encode_store_manifest` / `decode_store_manifest`.

Each takes a typed reference / raw byte slice and returns `progress::Result`.
Consumer payloads are bounded to 1 MiB, depth 32, 65536 nodes, 4096 entries per
container, 256 gate checks, and schema-bounded strings. Nested producer offers
also retain the producer budgets. Duplicate keys reject before deserialization;
duplicate owners reject before conversion to `BTreeSet`.

`ProgressError` variants are `Wire(WireError)`, `Decode(serde_json::Error)`,
`Invalid(&'static str)`, `Schema(String)` containing the instance path,
`Native(NativeValidationError)`, and `State(state::StateError)`. `state::Record`
implementations map validation failures to a state error without claiming
native authentication. `progress::Result<T, E = ProgressError>` retains an
explicit defaulted error parameter.

`ProgressRecordKind::{GateReceipt, ReceiverState, Store}` provides:

| Kind | Format/schema ID | Native kind |
| --- | --- | --- |
| GateReceipt | critx-progress-gate-receipt/1 | gate_receipt |
| ReceiverState | critx-progress-state/1 | progress_state |
| Store | critx-progress-store/1 | progress_store |

`format()` / `id()`, `native_kind()` / `kind()`, `schema_bytes()` / `bytes()`,
`schema_sha256()` / `sha256()`, `schema_binding()`,
`artifact_schema_binding()` and `validate_payload()` expose the fixed identities.
`schema_binding()` returns owned `critx_wire::SchemaBinding`, matching
`state::StoreManifest.schema`; the artifact binding accessor separately returns
`checks::ArtifactBinding`.

The source-owned native schemas are complete precomposed resources, with
the frozen producer definitions included and keys recursively sorted. They
are embedded directly: no runtime tree copying, schema composition or panic
path is needed to expose their bytes. `schema_bytes()` returns those exact
pinned resource bytes. No input can select definitions or cause network or
filesystem schema retrieval. Tests compile the complete schemas offline and
exercise shape/type parity; qualification checks their producer provenance.

`validate_progress_record(kind, raw_native_envelope, supported_capabilities)`
validates the existing `critx-native/2` header against the fixed kind, complete
schema digest and Hephaestus release, then checks its typed payload and native
record ID. Receipt IDs use `id`; receiver/store records use `store`. It returns
`StructurallyValidatedNative` with the exact original envelope-byte digest.
Plain-payload codecs accept no envelope alias; envelope validation is explicit.
Neither path authenticates the producer package named in content.

## Files-only native receiver

Enable `critx-state/files-receiver-state` explicitly. `StoreKind::Progress` uses
`ReceiverState` and the new progress manifest; existing eleven state-kind
identities remain unchanged. redb, SQLite and PG reject this store kind before
database access. No ReGen runtime dependency is introduced.

`Receiver::open` takes separately selected state and owner-private continuity
roots, a store ID and mission ID. Linux custody, `/proc` boot/process identity,
`CLOCK_BOOTTIME` and readable `/sys/power/suspend_stats/success` are required.
Unsupported platforms or unavailable native clock/resume identity fail closed;
no Windows or macOS receiver qualification is claimed.

Initialize with mission-scoped `Review` authority. Native `PacketRequirements`
bind packet revision, the complete selected component identities (including
source/build, target/features, original evidence and dependency edges), exact
ordered frozen interfaces, required check IDs, independently registered
qualification implementation and object/byte budgets. `Repositories` maps
explicit native repository IDs to confined open directory handles. Producer
content cannot select a root, policy, qualification executable or authority.

`inspect` walks the bounded raw-byte predecessor chain, verifies the current
transitive closure and every selected reference, then invokes the native
`QualificationVerifier` over exact evidence and population bytes. The callback
is a trusted host seam: merely naming it is not qualification. A missing offer
records `Waiting`; missing history, invalid bytes or failed qualification record
`Blocked`. Neither manufactures an offer from older records. File traversal
holds directory FDs, rejects symlinks/nonregular files and bounds reads.

`publish` rechecks authority, head/configuration, pointer and freshness. One
native snapshot binds both accepted producer anchor and immutable gate receipt.
The independent continuity pin is a protected rollback witness, **not** a second
producer anchor. Pending publication records exact prior/next head and request
binding; native request readback reconciles uncertainty without a new request.
An unchanged prior head also clears a rejected reused request ID. Losing or
rolling back only one custody root fails closed. A coordinated rollback of both
roots by a privileged host is outside this local witness's protection.

Only a certain new eligible publication yields a non-serializable
`NativeReadiness`. `consume` takes it by value, checks the same current head,
boot/process/resume generation and five-second BOOTTIME bound, and **reverifies**
the exact current offer, referenced bytes and native qualification. A persisted
receipt cannot be reopened as readiness. Consumed `StartEligibility` describes
packet admission only; executing effects still requires separate operation
authority. No execution, retry, acceptance or publication is automatic.

For a bounded history gap, obtain `resynchronization_scope` and owner authority
bound to the exact current native head, proposed producer anchor and reason.
`inspect_resynchronized` preserves the prior anchor and sticky
`continuity_gap_not_verified` flag. It publishes only waiting evidence even for
a qualified offer; a subsequent ordinary inspection is required for readiness.
It does not forgive a changed stream, rollback or same-sequence equivocation.
Clock/resume uncertainty, an expired observation, changed authority or uncertain
publication cannot yield readiness. A reboot, process restart or suspend/resume
changes native identity. Actual suspend and power-loss fault testing remain
separate qualification obligations.

## Limits, contradictions and qualification handoff

The frozen JSON Schema expresses shape, not ordered equality, sorted identity
relations, DAG completeness, currentness, byte dereference, authenticated
ownership or receiver durability. The protocol adds the pure relations without
pretending JSON Schema proves them. Schema `Text` and `observed_at` do not
promise prose meaning or trusted timestamp parsing; the receiver uses its native
clock, not the producer's timestamp string. Repository byte counts permit zero
and large bounded values; they are declarations until native byte verification.
`limits.json` contains unrelated DB/generic/state ceilings; offer-specific
131072/depth32/nodes16384/256/8MiB ceilings come from frozen `offer-rules.md` and
must not be replaced by those unrelated limits.

No producer schema contradiction requiring a producer rewrite was found in the
read sections. Important bounded distinctions remain explicit: superseded/draft
history is parseable without becoming an offer; valid frozen sequence 2 is not
eligible; structurally valid alternate target/features/source refs can fail
native exact consumer binding; a failed latest attempt may retain only the
current compatible offer; original qualification refs cannot be transplanted by
matching IDs. Full ReGen conformance and real joins remain outside these tests.

The deterministic protocol suite is `tests/progress_contracts.rs`: raw versus
typed identity, chain predecessors, ordered frozen/component arrays, unique
unordered dependencies/features, duplicate keys, missing/extra/null fields,
paths, byte/depth/node/Unicode bounds, DAG cycles, non-authority preconditions,
receiver lineage and native header/schema/release/capability bindings.

Native state regressions cover eligibility and independent arithmetic
qualification, request-conflict recovery, stale CAS/readiness, post-inspection
tampering, withdrawal/rollback/equivocation, exact component/configuration
binding, quota, owner rebaseline, symlink/FIFO refusal, uncertain publication,
independent rollback witness and clock/process/resume identity boundaries.

```sh
cargo test --offline -p critx-protocol --test progress_contracts
cargo test --offline -p critx-state --all-features
```

The local regressions do not establish a real ReGen join, domain acceptance,
crash or power-loss behavior, or a mission outcome.
