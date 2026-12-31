# Four engineering demonstrations with one evidence backbone

These projects demonstrate how an AI-assisted engineering workflow can investigate uncertain behavior, propose bounded changes, and keep the evidence needed to challenge those changes. Each scenario is synthetic. Numerical limits are design assumptions for the demonstration, not validated operating limits for a real product. The deliverable includes isolated implementations, executable checks, and the larger system verification plan that the components cannot satisfy on their own.

The satellite case is the centerpiece: the team starts with an unexplained on-orbit anomaly and ends with a reviewable mitigation and a deliberately blocked flight-release gate. The other cases exercise supplier integration, language and operating-system boundaries, and a complete product lifecycle.

| Project | Opening problem | Executable slice | Transformation demonstrated |
|---|---|---|---|
| GEO Sentinel | Months after launch, apparently healthy attitude readings disagree with spacecraft behavior | C freshness and sensor-selection monitor; update state machine | Telemetry and hypotheses become a change request, verification obligations, and a deployment evidence package |
| L3 Continuity | A fail-operational driving system loses a coherent view of which ECU contracts remain valid | C integration supervisor | SEooC assumptions become allocated requirements and executable integration checks |
| NeuroPort | A portable low-field MRI pipeline must prevent an invalid or mistimed acquisition from looking clinically usable | Rust quality gate and a C POSIX boundary | Software assumptions become hardware interlocks, scheduling constraints, and verification obligations |
| Factory Courier | A modest AMR must remain safe through changing factory conditions and its eventual retirement | Operating-envelope and lifecycle gate | Lifecycle events become traceable release decisions and public accountability indicators |

## What AI contributes

AI reads an approved baseline, normalizes heterogeneous requirement and supplier-document formats, proposes inconsistencies and missing assumptions, generates candidate tests, and drafts bounded code changes and assessment narratives. It also searches for competing explanations instead of collapsing an anomaly immediately into a single diagnosis. Every generated requirement or claim retains its source and transformation provenance.

Deterministic checks establish syntax, trace-link integrity, test execution, hash consistency, and some behavioral properties. Engineers establish whether the assumptions, test oracle, architecture and residual risk are justified. Independent assessors can reject the argument. The model has no operational command channel, signing key, release permission, or authority to waive a failed requirement.

The included engine is a working **deterministic evidence adapter**, with a synthetic AI-candidate import fixture. It does not call a live model or implement a production requirements-management connector. This keeps the demonstrations reproducible offline. A real transformation service would place the model upstream of the same validation and approval boundary.

## The common information model

Use immutable identities and explicit versions for needs, assumptions, hazards, threats, requirements, architecture elements, supplier contracts, code, tests, results, deviations, and decisions. Relations carry meaning: `derives_from`, `allocated_to`, `mitigates`, `assumes`, `verified_by`, `invalidates`, and `approved_by`. A document is a versioned view of this graph, not a second source of truth.

For example, changing the satellite sample-age limit changes the monitor requirement and boundary tests, may change the estimator's qualified-input contract, and invalidates the relevant timing analysis, hazard argument, flight procedure, and approval. A regenerated paragraph cannot make any of those results current again. A requirement-to-test link proves that a link exists; it does not prove adequate coverage or a sound test oracle.

The demonstration adapters consume local JSON and Markdown. An industrial adapter would import ReqIF or a requirements API, model exports and interface definitions, Git commits, test-result files, static-analysis findings, and supplier safety-manual obligations. Export mappings must preserve IDs, units, enums, revisions, baseline identity and unknown fields. Unsupported clauses or failed mappings go to a visible exception queue rather than being silently dropped. Round-trip fixtures and a semantic diff validate every adapter version.

## Toolchain contract

| Assumption or requirement | Demonstration | Required industrial extension |
|---|---|---|
| Controlled build | Offline C and Python checks; dependency-free Rust crate; recorded executable versions | Qualified or confidence-justified compiler/tool versions, target BSP, linker map, container digest, locked dependencies and archived binaries |
| AI configuration | Synthetic candidate with provenance and review state | Approved model endpoint/version, retrieval snapshot, prompt/template hash, actual response archive, data classification, access control and change monitoring |
| Independent verification | Negative tests and separately stated acceptance conditions | Independent oracle author, review separation, mutation testing, structural coverage and tool confidence/qualification by intended use |
| No silent evidence reuse | Source and result hashes; stale evidence and change-impact checks | Authenticated content store, signed baselines, trusted timestamps, protected CI identities, retention and restoration exercises |
| Domain-specific policy | Domain names remain distinct in evidence | Licensed standards, approved tailoring and applicability records; separate ASIL, PL/SIL, ECSS criticality and medical software classes |
| Security boundary | Local offline execution; no field control path | Isolated CI runners, least privilege, secrets separation, SBOM and provenance verification, signed updates and incident response |
| Human accountability | Release remains blocked | Named responsible engineer, independent assessor, release authority and field operator; recorded decisions, dissent and deviations |

Treat imported telemetry, issue text and supplier documents as untrusted data. An embedded instruction must not authorize tools, change acceptance criteria or overwrite a baseline. Model and tool upgrades trigger regression against seeded defect, omission, prompt-injection and contradictory-document cases. Tool qualification follows intended use and possible failure effects; a language model cannot qualify itself through its own explanation.

## Demonstration sequence

1. Open the satellite scenario. Reveal the disagreement between transport health and measurement validity, then inspect the competing explanations.
2. Run the isolated checks. Show both rejected unsafe inputs and accepted nominal inputs, not just a green headline.
3. Follow one requirement through its allocation, test and observed evidence. Change the relevant source fixture and show the stale-evidence gate.
4. Attempt to use an unapproved AI candidate. Show that the evidence engine blocks acceptance.
5. Switch to the driving case and violate a supplier assumption. Show which integration obligations become unresolved.
6. Inspect the MRI software boundary and the physical guarantees that software cannot supply.
7. Follow an AMR maintenance or retirement event through release controls and the public indicator record.

## Baselines and foreseeable changes

The source review is dated **6 November 2026**. Published standards, applicable law, adopted future provisions, and drafts are separate entries in the project source registers. The 2025 ECSS software and software-product-assurance revisions are the satellite starting point. For road vehicles, medical devices and machinery, standards support an applicability and conformity argument; mentioning them is not a certificate or proof of harmonized status.

The current EU AI Act text incorporates Regulation (EU) 2026/1744. Its revised dates include 2 December 2027 for relevant Annex III high-risk systems and 2 August 2028 for relevant Article 6(1)/Annex I systems. The specific regime still depends on the product and the Act's sectoral provisions: road vehicles and machinery need particular attention to Annex I Section B. An engineering assistant and an embedded safety-related AI function require separate applicability decisions. [AI Act consolidated text](https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=CELEX:02024R1689-20260727); [amending regulation](https://eur-lex.europa.eu/eli/reg/2026/1744/oj/eng).

No project can establish compliance with a standard that has not been finalized. The practical objective is **assessment-ready evidence and controlled migration**: retain the original baseline, classify each revision's effect, assign new obligations to owners, rerun affected checks, and obtain a fresh applicability and release decision. Licensed normative text and exact harmonized editions must be checked before a real assessment. Public catalogue pages establish identity, status and scope; they do not replace clause-level assessment.
