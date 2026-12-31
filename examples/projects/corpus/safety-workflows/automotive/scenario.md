# Project 2 L3 motorway chauffeur integration hardening

## The scenario in one minute

An L3 motorway chauffeur operates on a divided motorway below 60 km/h in a defined weather, visibility, lane-marking and road-curvature envelope. During a synthetic security update rehearsal, its primary trajectory freezes while Ethernet packets continue arriving with valid message authentication. An integrator sees green ECU unit tests and a red vehicle test: the motion controller follows an old trajectory for too long. The driver cannot be assumed to resume control within the fault-tolerant time interval.

The cause has two parts. Middleware refreshes the transport timestamp while recycling old perception data, and a new authentication implementation consumes the timing margin allocated to the fallback path. The engineering assistant connects the safety analysis, threat analysis, supplier assumptions, task budgets and update dependency graph. Engineers retain authority over the safety concept and release. The executable slice implements an end-to-end freshness and integration-contract supervisor; it is not a driving controller or a production security implementation.

**Demonstration outcome:** a semantic capture-time contract, bounded authentication, independent fallback resources and monotonic degradation prevent a recovered-looking stream from silently resuming L3. The example demonstrates eight host test groups, including 1,024 injected histories. Vehicle-level safety and regulatory approval remain open.

## Architecture and fault containment

```mermaid
flowchart TD
  A[ECU A primary perception and planning] -->|Authenticated trajectory with original capture time| C[ECU C vehicle motion and supervisor]
  B[ECU B independent fallback radar and lane estimate] -->|Bounded minimum risk trajectory| C
  D[ECU D connectivity and update gateway] -->|Separated management traffic| A
  D -->|Compatible signed image set| B
  C --> E[Redundant steering and braking paths]
  B -. Separate supply clock and network path .-> E
```

This is fail-operational for the explicitly analysed single loss of either planning channel or its communication path: the remaining channel and motion control sustain a minimum risk manoeuvre (MRM) until standstill. Losing the fallback alone triggers MRM on the healthy primary. It is not an assurance of indefinite operation or arbitrary multiple-fault tolerance. The independent fallback must cover the operational design domain (ODD) required during its manoeuvre; simply duplicating the primary neural network is insufficient.

Synthetic allocations: FTTI 100 ms; accepted source age at supervisor ingress at most 30 ms; polling detection at most 10 ms; arbitration at most 10 ms; actuator response at most 30 ms. The resulting 80 ms allocation leaves 20 ms margin. These are project assumptions, not standard-prescribed values. Clock uncertainty and network/HSM delay must fit the 30 ms age allocation. A software authenticator adding 21 ms above the original allocation would consume the margin and violate the 100 ms budget. The proposed fix targets a 3 ms authentication bound using an HSM queue reserved for safety traffic, with overload rejection and rate limiting. That bound remains an assumption until target hardware measurements establish it.

## The assisted investigation and hardening loop

| Observed synthetic evidence | Inference to test | Discriminating action |
|---|---|---|
| 10 ms packet arrivals; trajectory source age 90 ms | Transport freshness hides stale scene data | Replay original acquisition timestamps through middleware |
| Valid MAC and increasing transport counter | Authentication does not establish scene validity | Independently age the oldest observation used by the trajectory |
| Crypto queue grows during gateway update traffic | Safety and security contend for a shared resource | Flood management traffic on an isolated HIL rig and measure deadline tails |
| Fallback works unless primary CPU saturates | Nominal redundancy shares an interference channel | Inject CPU, memory-bus, power and clock failures separately |

The assistant generates a proposed cross-domain impact set, negative tests and documentation diffs from approved inputs. It cannot convert a supplier statement into verified integration evidence. A production adapter must reject missing assumption owners, unallocated timing budgets, version mismatches, unreviewed deviations and stale evidence hashes. The included C slice checks the packet contract; the shared engine demonstrates selected trace and freshness checks, rather than this complete supplier-closure process. Independent reviewers challenge generated tests with counterexamples and approve each safety/security tradeoff.

```mermaid
flowchart TD
  S[Supplier safety manual and threat analysis] --> X[Typed assumption contracts]
  H[Vehicle hazards and ODD] --> X
  X --> M[AI proposed impact and test changes]
  M --> V[Deterministic contract and trace checks]
  V --> T[Host SIL HIL and vehicle evidence]
  T --> R[Independent safety and cybersecurity review]
  R --> G{All applicable gates closed}
  G -->|Yes| P[Approved vehicle configuration]
  G -->|No| X
```

## SEooC obligations become integration work items

Safety Elements out of Context (SEooCs) are reusable under assumptions, not automatically safe in the vehicle. Every assumed requirement carries supplier/manual version, consumer allocation, verification method, evidence hash, owner, status and expiry trigger. The following are synthetic contracts, recorded in `integration_contracts.json`.

| Contract | Layer and allocation | Required closure evidence |
|---|---|---|
| MCU-SM-01 requires external watchdog and bounded ECC handling | Hardware power/clock separation; software service budget | Schematic review, FMEDA integration, injected stuck CPU/ECC faults |
| HSM-SM-02 requires reserved verification capacity and authenticated boot epoch | Hardware HSM; gateway admission control; middleware | Worst-load 3 ms verification bound, key lifecycle and replay/reset tests |
| RTOS-SM-03 requires time and memory separation | OS partitions and interrupt/DMA budgets | Scheduling analysis, WCET, MPU/IOMMU configuration, interference testing |
| BRAKE-SM-04 assumes powered command path through MRM | System dual supply, actuation and fallback ODD | Common-cause analysis, brownout tests and loaded-vehicle stopping trials |

An update to a manual, hardware stepping, compiler, OS scheduler, message schema or key provisioning invalidates affected evidence. The integration engine raises downstream tasks across all three layers instead of requesting a generic confirmation checkbox. An assumption that cannot be satisfied becomes a design change or a rejected reuse decision. ASIL allocation and any decomposition require the actual HARA and independence argument; the example assigns no certified ASIL.

## The buildable software boundary

`supervisor.c` consumes decoded packet metadata for primary and fallback streams. Inputs include an upstream authentication result, original capture time, sequence, expected boot epoch, schema and health. The receiver rejects age above 30 ms, repeated/backward/overlarge sequence advances, unapproved boot epochs, unhealthy paths and schema mismatch. Accepted sequences may wrap modulo 2^32; histories must remain within the documented counter horizon. A future timestamp is conservatively rejected. Both clocks must already be normalized into the common monotonic time domain.

The model assumes one new packet per supervisor step. Re-delivery of a sample is a fault in this demonstration interface; a production rate-adapter must explicitly represent “no new sample” and prove its own age semantics. The first frame requires independently approved epoch and authenticity. Rejected packets never update replay state. A compromised trusted producer could forge capture metadata; independent physical plausibility/ODD monitoring and threat mitigations remain necessary.

```mermaid
stateDiagram-v2
  [*] --> Primary: Motion inhibited initialization
  Primary --> FallbackMRM: Primary contract fails and fallback valid
  Primary --> PrimaryMRM: Fallback contract fails and primary valid
  Primary --> EmergencyRequest: Both contracts fail
  FallbackMRM --> EmergencyRequest: Fallback contract fails
  PrimaryMRM --> EmergencyRequest: Primary contract fails
  FallbackMRM --> FallbackMRM: Primary appears healthy again
  PrimaryMRM --> PrimaryMRM: Fallback appears healthy again
  EmergencyRequest --> EmergencyRequest: New frames arrive
```

MRM is latched: recovery does not re-enable L3. `EmergencyRequest` asks an independently justified vehicle-motion safety function for the appropriate emergency manoeuvre; it is not a claim that an immediate stop is safe. Rearming requires standstill, checks and a new authorized operating session outside this component. The software neither verifies cryptographic signatures nor commands actuators. Its fixed-state C11 implementation avoids heap allocation, recursion and floating point. GCC warnings and undefined-behaviour instrumentation run in `run.sh`; production still needs the selected MISRA profile, qualified/static analysis as required, reviewed deviations, target compiler evidence and structural coverage.

## Verification and coordinated release

| Stage | Evidence and acceptance criterion | State in this example |
|---|---|---|
| Host component | Named age, replay, epoch, schema, wrap and degraded-mode tests; no sanitizer failure | Executed |
| SIL | Closed-loop cut-in, poor markings and braking-in-curve cases; monitor does not produce an unsafe switch transient | Required |
| Network/ECU HIL | Drop/reorder/replay/flood, reset, bus-off, clock skew, common resource contention; total reaction within 100 ms | Required |
| Hardware integration | FMEA/FMEDA, dependent failure analysis, diagnostics and power retention satisfy allocated assumptions | Required |
| Vehicle validation | MRM remains controllable throughout ODD and reasonably foreseeable misuse; transition/HMI assessed | Required |
| Security assessment | Real cryptography, malformed input fuzzing, key compromise response, penetration and supply-chain review | Required |

Treat OTA as a vehicle configuration transaction. A signed manifest binds all ECU images, hardware variants, calibration, schemas, approved boot epochs and safety case baseline. Preflight checks require adequate power and an inhibited update state. Stage images, verify each ECU, activate only an approved compatible tuple, run post-boot checks, then restore operation. Interrupted staging, partial activation and rollback are fault-injection cases. A rollback is accepted only for a fully compatible, still-authorized tuple above the security rollback floor; otherwise hold the vehicle out of L3 and recover through the service process. Demonstrate this transaction in HIL before a controlled fleet campaign.

## Standards baseline and assessment boundary

As checked 6 November 2026, the proposed baseline combines ISO 26262:2018 for malfunctioning E/E safety, ISO 21448:2022 for functional insufficiencies and ISO/SAE 21434:2021 for cybersecurity. ISO/PAS 8800:2024 informs assurance of onboard AI; its public scope explicitly does not prescribe guidance for AI-based software tools. ISO 24089:2023 with Amendment 1:2024 addresses software update engineering. These are complementary bodies of evidence, not interchangeable certifications.

UN R155 and R156 address cybersecurity and software-update approval obligations; R157 is relevant only when the actual approved function is within ALKS scope. Select applicable amendment series and jurisdiction with the technical service. “L3” alone does not establish R157 applicability. The AI Act distinguishes the engineering assistant from the driving function: road-vehicle legislation is in Annex I Section B and Article 2(2) provides sectoral treatment, so do not blanket-apply the full general high-risk regime or its dates to a vehicle.

Track forthcoming revisions as deltas: the ISO page lists a draft successor to ISO 26262-8 and revision activity for ISO 21448 and ISO/SAE 21434. Preserve the approved baseline and assess each published change. Future compliance cannot be asserted before the requirements and vehicle evidence exist. `sources.json` provides primary-source links; full licensed standards and applicable regulatory texts are needed for a clause-level compliance matrix. This pack supplies an auditable demonstration structure, not a conformity certificate.
