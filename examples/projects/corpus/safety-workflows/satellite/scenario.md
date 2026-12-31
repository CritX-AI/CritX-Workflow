# Eclipse Replay Sentinel

## The incident in one minute

Four months after a synthetic communications satellite enters geostationary service, its first operational eclipse campaign exposes short bursts of pointing error. Radio telemetry looks healthy: packets arrive on time, CRC checks pass, and the primary star tracker reports plausible attitude. Gyros and an independently powered secondary tracker disagree. Payload availability drops; operators must decide whether to reset equipment, change control software, or restrict operations without sacrificing power-positive pointing or command access.

The demonstration starts with **an unknown anomaly**, preserves competing explanations, and ends with a reviewable software mitigation package. Its buildable unit rejects replayed sensor samples, qualifies recovery and requests bounded fallback. A second unit models safe deployment gates. Every number and event below is synthetic; the code does not steer a satellite.

| Quick view | Demonstration choice |
|---|---|
| Operational boundary | Existing bus, attitude controller, sun-safe mode and authenticated telecommand remain separate |
| Working root-cause hypothesis | Eclipse-event interleaving reuses a DMA descriptor; transport wraps the last sensor sample in fresh packets |
| Safety concern | Plausible stale attitude biases control while ordinary CRC and bus liveness checks stay green |
| Mitigation | Check acquisition freshness and progression; select qualified secondary; bounded inertial hold; request independent safe mode |
| Reviewable deliverable | C11 monitor and deployment gate model, seven host test groups, traceable requirements, raw synthetic fixture and target qualification plan |

```mermaid
flowchart TD
    A[Primary tracker] --> D[Acquisition qualification]
    B[Secondary tracker] --> D
    C[Gyro propagation] --> E[Existing attitude controller]
    D --> E
    E --> F[Existing actuator limits]
    D --> G[Independent safe mode request]
    G --> F
```

The new software is only the qualification block and request interface. Diversity does not automatically establish independence: shared timebase, power, software, optics, radiation environment and bus drivers remain explicit common-cause analysis items.

## An investigation that resists its first explanation

AI assistance indexes immutable telemetry, command history, build provenance and timing diagrams, then proposes competing hypotheses with observations that could disprove each one. Ground reception time is never substituted for sensor acquisition time. The anomaly board approves diagnostic experiments and commands; the assistant cannot issue telecommands.

| Hypothesis | Discriminating observation | Synthetic evidence | Disposition |
|---|---|---|---|
| Real attitude motion or disturbance | Compare independent tracker and gyro integration | Both change +3 mdeg per cycle while primary remains at 2 mdeg | Real motion exists; primary under-reports it |
| Packet corruption or downlink replay | Compare CRC, transport counters and acquisition counters | CRC passes; transport advances 8103–8106; acquisition remains 4102 | Ordinary packet checks cannot explain or prevent it |
| Tracker optics become unqualified | Examine acquisition quality and occultation geometry | Quality bit remains valid; separate sensor sees stars | Not demonstrated; quality semantics must be inspected |
| Radiation-induced state upset | Correlate EDAC/reset logs and repeatability | No logged EDAC/reset; synthetic replay is synchronized to eclipse entry | Radiation is not excluded by missing logs; replay supports the freshness guard, not a causal conclusion |
| Driver race at eclipse transition | Replay event scheduling with stale DMA ownership | Toy DMA model reproduces stale-descriptor reuse for request → poll → completion; actual driver is not included | Plausible software cause; target bus/driver reproduction remains required |

`telemetry.csv` is a ten-row fabricated specimen for the transformation engine, including contrary sensor evidence. The C replay test reproduces the stale-data effect. `dma_model.py` additionally compares unsafe and guarded ownership in normal and interrupted request/completion/poll schedules. It establishes causality only inside that explicit toy model, not in actual flight software. A full demonstration campaign would preserve raw packet bytes, decoder version, clock correlation uncertainty, missing-data flags and calibration revision. No measured probability is inferred from ten fabricated rows.

```mermaid
flowchart TD
    A[Freeze raw telemetry] --> B[Independent hypotheses]
    B --> C[Discriminating replay experiments]
    C --> D{Evidence sufficient?}
    D -->|No| B
    D -->|For mitigation| E[Bounded software change]
    E --> F[Target qualification pending]
```

The assistant drafts a timeline and finds the correlation; deterministic scripts produce the table and comparisons; an attitude specialist interprets physics. An independent reviewer can reject the favored cause while still accept a freshness defense justified by the observed failure mode. Root-cause closure and mitigation acceptance are separate decisions.

## Software boundary and derived constraints

The monitor consumes two decoded frames containing acquisition sequence, acquisition time, CRC result, sensor qualification and presence. It returns only PRIMARY, SECONDARY, HOLD_REQUEST or SAFE_REQUEST. All angular mathematics, residual screening, actuator authority and inertial propagation remain outside it. A CRC proves accidental transmission integrity within its assumed model; it does not prove freshness, authenticity, correctness or independence.

Demonstrator allocations: a 50 ms invocation period, maximum accepted sample age 100 ms, three consecutive new primary samples before recovery, and 500 ms maximum continuous HOLD. These are provisional engineering inputs, not standard-prescribed values. The real attitude-error budget must prove that these allocations are safe at maximum disturbance torque, minimum inertia, worst gyro bias and allowed actuator authority. If that proof fails, the limits and perhaps the architecture change.

| Interface or architecture assumption | Derived requirement and verification |
|---|---|
| Sensor sequence represents acquisition, not packetization | Capture at the source; test valid-CRC replay, reordered samples and producer reboot |
| Comparable acquisition and flight-computer time | Bound synchronization error; test future timestamps, rollover, drift and reset; reject unknown epochs |
| Secondary tracker remains useful in this environment | Analyze shared optical exclusions, power rails, buses and common code; inject correlated failures |
| Inertial HOLD is physically safe for allocated time | Prove propagation error envelope and target response latency with closed-loop simulation and HIL |
| Safe mode is independently available | Verify request routing, watchdog path, loss of both trackers, power-positive attitude and command link |
| Recovery cannot chatter | Require consecutive qualified new samples; test intermittent faults and recovery discontinuity |

Modulo arithmetic accepts only forward sequence changes smaller than half the counter range. The same bounded-interval assumption is imposed on elapsed-time arithmetic. Invalid samples cannot update accepted sequence history. SAFE is latched until controlled reinitialization. A device epoch reset requires a separately validated handshake; blindly accepting counter zero would defeat replay protection.

## Coding and integration discipline

The project uses C11 with fixed-width unsigned counters, explicit state, static memory, bounded execution, no recursion, no dynamic allocation, no hidden I/O, and strict compiler diagnostics. These are example project coding rules, not a claim of complete MISRA conformance. Every deviation requires rationale, hazard impact, owner, review and expiry. No generated code enters the baseline without the same review as handwritten code.

The AI prepares the small patch, requirement links, interface-contract changes and impact report. A deterministic dependency walk identifies the scheduler, decoder, safe-mode interface, telemetry dictionary, boot configuration and operations procedures as affected. Code reviewers inspect unsigned arithmetic and counter-epoch assumptions. Compiler warnings are gates, not substitutes for static analysis or semantic review.

The proposed qualification baseline is ECSS-E-ST-40C Rev.1 (2025) for software lifecycle, ECSS-Q-ST-80C Rev.2 (2025) for software product assurance, ECSS-Q-ST-30C Rev.1 (2017) for dependability, and ECSS-M-ST-40C Rev.1 (2009) for configuration/information management [SAT-S1–SAT-S4]. Their applicability and tailoring require agreement with the mission customer. A deployed mission's contracted baseline is not silently replaced by a newer revision. Criticality and independence requirements come from the actual hazard assessment; none is assigned merely because the software is on a satellite.

## Verification from host to spacecraft

| Level | Included or required evidence | Acceptance basis |
|---|---|---|
| Executed host tests | Replay rejection, recovery hysteresis, age 100/101 ms, future time, flags, reordering, half-range sequence, counter wrap, HOLD 499/500 ms, latched SAFE | Seven named groups pass using `run.sh`; assertions enabled |
| Review and analysis | Requirement review, coding-rule scan, static analysis, data/control-flow analysis, justified structural coverage target and uncovered-code disposition | Independently accepted; not supplied by this host build |
| Target integration | Exact CPU/compiler/flags/RTOS, endianness/alignment, ISR/DMA interleavings, watchdog interaction, timebase resets, stack bounds and WCET under contention | Target-specific evidence within allocated timing and memory limits |
| Closed-loop simulation | Eclipse, maneuver, gyroscope bias, secondary exclusion, sensor disagreements and simultaneous faults | Pointing/power/control stability envelopes preserved |
| Hardware in loop | Replay from actual bus adapter, thermal operating corners, reset/power interruption and redundant-side transfer | Representative equipment and calibrated instrumentation |
| Operations rehearsal | Partial uplink, replayed commands, corrupted image, wrong hardware ID, stale approval, lost contact, bad boot and failed rollback | No activation without valid prerequisites; independently recoverable old bank |

Host tests do not establish WCET, MC/DC, fault coverage, radiation tolerance or flight suitability. Evidence status remains **host demonstrated; target gates open**. AI-generated tests are challenged by separately derived fault cases; test generator and implementation must not share an unquestioned oracle.

## Deployment is part of the safety argument

```mermaid
stateDiagram-v2
    [*] --> Staged
    Staged --> Verified: Authenticity and compatibility
    Staged --> Rejected: Invalid image
    Verified --> Armed: Evidence acceptance and safe window
    Armed --> Trial: Dual authorization and fallback ready
    Trial --> Committed: Three healthy windows
    Trial --> Rollback: Health or version mismatch
```

The C state machine abstracts these guards as Boolean inputs. Production guards must verify signed manifests, hardware/software compatibility, monotonic version policy and bound approval identities against the exact image digest. They cannot trust callers to assert success. The old boot bank stays independently recoverable; authorized recovery to its known-good version is a specific signed policy exception, not a general downgrade bypass.

Upload into an inactive bank with segment integrity checks; verify the full digest onboard; read back identity and configuration; arm only during a reviewed power/thermal/communications window outside maneuvers. Rehearse before flight on the same bootloader and redundant hardware. Activation, boot confirmation and rollback state must survive resets atomically. Loss of ground link must not prevent autonomous recovery. Never patch both redundant computers simultaneously before one is proven recoverable.

A mission-specific trial observes clock health, task deadlines, sensor qualification, safe-mode counters, attitude residuals and power margin. Three windows in this model are placeholders; actual durations and limits require mission analysis. The independent flight authority signs acceptance, operations executes the authorized plan, and product assurance archives the result. The assistant has no approval identity and no uplink capability.

## Audit package and scrutiny

The transformation engine binds anomaly ID, raw-data hashes, decoder/calibration versions, hypotheses and rejected alternatives, hazard delta, requirement/architecture links, patch and binary digests, compiler environment, test inputs/results, coverage gaps, coding deviations, assessor findings, review identities and deployment/rollback telemetry into a versioned package. A reviewer can traverse SAT-R01 → `accept_frame` → replay test → result → unresolved target gate. Standard editions and tailoring decisions are also versioned.

Store evidence in access-controlled append-only retention with externally anchored signatures, trusted time and periodic recovery tests. Hashes alone provide neither authorship nor immutability. Preserve unsuccessful runs and superseded assessments, including why the AI's first hypothesis was rejected. Sensitive telemetry and command material remain restricted; publish a redacted status showing completed checks, open limitations and accountable roles. No approval or certification is fabricated for this example.
