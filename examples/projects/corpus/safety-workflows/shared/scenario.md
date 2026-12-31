# One evidence workflow across four engineering domains

An engineer changes a freshness limit. The implementation still builds, but the old timing analysis and test report no longer describe the same baseline. An assessor should be able to see exactly what changed, which claims lost support, who accepted the remaining uncertainty, and which release was affected. That is the common demonstration: turn engineering changes into reviewable evidence, with AI helping prepare the work and deterministic checks controlling its progression.

The shared engine is a small offline Python implementation. It runs the four isolated host examples, records their actual outcomes, transforms their requirements into trace tables, hashes source files and logs, and demonstrates downstream evidence invalidation. It does not invoke an AI service, qualify a compiler, sign a release, or connect to a device. The synthetic AI proposal remains unapproved and the production release decision remains **BLOCKED** by design.

```mermaid
flowchart TD
    B[Versioned engineering baseline] --> P[AI candidate change]
    P --> R[Human technical review]
    R --> D[Deterministic transformation]
    D --> V[Host and target verification]
    V --> A[Independent assessment]
    A --> G{Release decision}
    G -->|Approved| X[Controlled deployment]
    G -->|Evidence gap| B
    X --> M[Operational monitoring]
    M --> B
```

## The information model

Every item has a stable ID, a revision or content hash, an explicit domain, an owner, a lifecycle status, and typed relationships. A hazard is the rationale for a requirement; the requirement allocates a constraint to an architecture element; a verification procedure challenges that constraint; an execution result identifies the actual binary, configuration and environment. Reviews and deviations are first-class records. “Has a test” and “has adequate evidence” are different properties.

The demonstration's `trace_graph.json` is a deliberately small space-domain fixture, separate from the satellite component baseline. Editing its source threshold invalidates the architecture implementation fingerprint, test and evidence artifact. Its unchanged hazard and requirement retain their fingerprints. Real impact analysis must also identify changed assumptions and indirect physical coupling: a dependency graph can only follow relationships that have been recorded.

| Transformation | AI assistance | Deterministic control | Accountable decision |
|---|---|---|---|
| Scenario to requirements | Propose hazards, ambiguities and measurable constraints | Required fields, IDs, units, ownership and trace links | System engineer approves intended use and risk boundaries |
| Requirements to design | Draft allocations and interface contracts | Schema, compatibility and dependency checks | Domain leads accept allocation and independence assumptions |
| Design to implementation | Propose small patches and test cases | Pinned build, coding rules, static analysis and tests | Responsible developer and independent reviewer accept changes |
| Results to assessment dossier | Summarize deltas and unresolved findings | Hash and version checks; fail on stale evidence | Assessor determines adequacy and residual risk |
| Assessment to release | Draft deployment and recovery plans | Authorized signer, compatibility, target evidence and rollback gates | Named release authority authorizes a particular baseline |

ASIL, SIL/PL and medical software safety class stay in domain-specific records. The common engine shares structure; it does not translate one assurance level into another or treat matching labels as equivalent.

## Toolchain requirements and assumptions

| Toolchain area | Production requirement assumed by the projects | What the supplied pack implements |
|---|---|---|
| Authoritative records | Configuration-controlled requirements, hazards, architecture, change requests and licensed standards; bidirectional links and reviewed imports | JSON records, Markdown documents and local stable IDs |
| AI execution | Approved model endpoint; pinned model and retrieval configuration where available; controlled data boundary; no direct release credentials | Fabricated provenance fixture and approval-rejection checks; no live model calls |
| Build chain | Exact compiler, linker, libraries, target, flags and container/image digest; reproducible or explained binary differences | Available GCC/Python versions and source hashes captured; Rust availability explicitly recorded |
| Tool confidence | Assess impact of each tool failure and detectability; qualify or validate the tool for its particular use when required by the applicable process | Unqualified demonstration; negative tests validate selected engine behavior only |
| Verification | Independent oracles, reviewed expected results, suitable structural coverage, target timing and physical fault campaigns | Host unit/fault tests and trace observations; no target or hardware evidence |
| Standards adapter | Versioned applicability matrix, lawful access to full standards, approved tailoring and clause-level evidence mapping | Source-based scenario baselines and source registers; no licensed standards text or automatic conformity judgment |
| Archive | Access-controlled append-only records; trusted signatures and timestamps; retention, restore tests and legal holds | SHA-256 manifests and raw logs on a mutable local filesystem |
| Release | Hardware-rooted identity where appropriate, verified signatures, separation of duties and recoverable installation | Permanently blocked production gate; no deployment path |

Reviewing a model-generated test with the same model is not independent verification. A second AI agent may challenge a proposal, but it does not substitute for a qualified person, an independent oracle, or required assessment independence. Likewise, memory safety, passing host tests, a supplier certificate or a signed file is evidence about a particular property—not proof of system safety.

## Evidence freshness and AI provenance

For an actual AI-assisted change, retain the input baseline hashes, retrieval corpus/version, model identifier/version, complete submitted prompt, raw proposed output, transformations applied to it, and a human disposition with rationale. Store the observable records; private model reasoning is not an assurance artifact. A source excerpt is untrusted data and cannot issue tool or approval instructions. Restrict model credentials, quarantine imported content, and resolve conflicting sources through accountable review.

The sample fixture intentionally uses fabricated hashes and identifies itself as synthetic. Its rejection proves that the demonstration does not silently promote an unapproved candidate. It does not reconstruct the provenance of the conversation that produced this pack.

Each actual host execution captures command, exit code, UTC timestamps, tool versions, source hashes, stdout and stderr hashes. Named `PASS` observations are matched to requirement test names. A missing name remains `NOT_EVIDENCED`; a missing Rust compiler produces exit 77 and an incomplete run. An observed C test in that run remains a partial host observation. No result is upgraded to target verification or system validation.

Test names are reported by the test process; this runner cannot independently establish that a malicious process actually performed the claimed assertions. In production, protect the runner, inspect the tests, retain trusted execution attestations, and validate the report importer. Hashing proves content equality against a trusted reference, not authorship, immutability, chronology or independent review.

## Review and deployment controls

Use a change author, domain reviewer, verification authority and release authority with appropriate independence. Bind each approval to the exact content and configuration hashes. Open safety-critical findings block release; accepted deviations require rationale, scope, expiry and compensating evidence. A rollback is itself an engineered baseline: incompatible persistent state, calibration, cryptographic counters or mixed ECU versions can make an old binary unsafe.

Evidence retention follows the applicable product obligations, contracts, service life and legal holds. A production archive keeps originals plus machine-readable metadata, signature validation material, superseded baselines, rejected hypotheses, deviations and deployment observations. Test restoration and long-term readability. Separate restricted records from public accountability data; publish redaction categories and decision responsibility without exposing patient information, credentials or exploitable security details.

Future standards cannot be certified in advance. Record each item as adopted/applicable, adopted/not-yet-applicable, draft or watch item. A reviewed standards delta creates a change request and impact analysis; it never rewrites a previous approval. The scenarios show how existing evidence could be reused and where new verification would be needed.

## Running and interpreting the demonstration

From the pack root:

```sh
bash shared/run_tests.sh
python3 shared/run.py
```

`run.py` writes `evidence/manifest.json`, raw logs and `evidence/traceability.md`. Exit 0 means all component host commands completed successfully; exit 77 means a prerequisite is unavailable; exit 1 means an execution, schema or source-integrity check failed. **All three outcomes leave production release blocked.** Re-running replaces the local evidence directory files; a real append-only archive must preserve each run as a separate immutable object.
