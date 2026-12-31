# Portable brain imaging with a bounded Rust acquisition path

## The scene

A synthetic hospital rolls a **64 mT permanent-magnet brain MRI scanner** to a stable adult patient who cannot comfortably travel to radiology. A trained operator acquires images for clinician interpretation in a controlled MR safety area. The intended purpose excludes emergency diagnosis in patients in immediate danger, autonomous diagnosis, monitoring of vital parameters and home use. These boundaries must appear in the intended-use statement and clinical evaluation; simply labelling software “non-diagnostic” cannot remove the diagnostic purpose of the scanner.

During an endurance scan, reconstructed slices briefly look plausible but carry stale acquisition metadata after a middleware restart. A developer proposes rewriting the transport in Rust. Memory safety would help, but neither Rust nor POSIX guarantees that the patient, acquisition epoch, image or timing is correct. This project demonstrates the missing integration contract: **reject stale or misidentified frames, latch an acquisition abort and suppress the incomplete image**.

**Buildable slice:** a dependency-free Rust metadata-quality gate and a C POSIX clock adapter. Neither controls RF or gradients, reconstructs an image, proves diagnostic quality, nor drives clinical equipment. All numbers below are synthetic engineering allocations, not patient exposure limits.

```mermaid
flowchart TD
    A[Operator starts identified scan] --> B[Hardware sequencer and interlocks]
    B --> C[Rust acquisition quality gate]
    C -->|Complete valid frame set| D[Reconstruction and clinician display]
    C -->|Invalid epoch or stale frame| E[Abort and suppress incomplete image]
    E --> F[Operator checks cause and starts new scan]
```

## Software boundary and derived architecture

The product software boundary includes sequence-package selection and validation, acquisition supervision, bounded frame transport, reconstruction, image-quality status, patient/study binding, display, DICOM export, signed updates and service diagnostics. The clinical workflow, MR-safe patient screening and controlled access are system controls. Hardware, FPGA firmware, OS, middleware and third-party libraries remain explicit integration dependencies, with their own evidence and anomalies; placing them outside application source does not place them outside the safety argument.

| Software assumption or obligation | Hardware and system requirement derived from it | Required verification beyond this example |
|---|---|---|
| Applications can stall, crash or be compromised | Independently powered watchdog and hardwired RF/gradient inhibit; exposure limits enforced without application cooperation | Inject stalled CPU, corrupt commands and interlock faults; measure physical inhibit latency under single faults |
| A supervisory POSIX task is too slow for pulse timing | Dedicated bounded hardware sequencer; accept only validated sequence packages within independently enforced envelopes | FPGA timing analysis, sequence-boundary checking, RF power and gradient tests with calibrated instruments |
| Safe Rust cannot control DMA aliasing | IOMMU/MPU isolation and exclusive bounded DMA-buffer ownership, cache-coherency protocol and read-only metadata handoff | Driver/FFI review, address-fault injection, DMA corruption and cache-coherency tests on target |
| A frame belongs to exactly one acquisition | Hardware-origin acquisition epoch and sequence counter bound to an immutable study identifier before acquisition; reset handshake | Restart producer/consumer separately; replay prior scan and patient metadata; power-loss recovery |
| Image integrity survives low battery and brownout | Energy reserve or safe acquisition termination, atomic storage commit and separate incomplete-image marker | Power-cut campaign at each persistence boundary; verify no partial image is presented as complete |
| Clinical and service traffic cannot perturb acquisition | Partitioned memory/CPU budgets, bounded IPC and network separation; no service writes during acquisition | Adversarial network load, storage exhaustion, resource-exhaustion and interference analysis |

A low static magnetic field still requires projectile, implant, RF heating, acoustic, gradient and electrical-safety assessment. Portability adds tipping, moving, battery, cleaning, connector and changing electromagnetic-environment hazards. Hardware interlocks do not eliminate the risk of a plausible but incorrect image.

```mermaid
flowchart TD
    H[Independent exposure controller] -->|Inhibit| P[RF and gradient hardware]
    P --> F[FPGA sequencer and DMA]
    F --> R[Rust RT acquisition process]
    R --> Q[Bounded metadata and frame IPC]
    Q --> N[Non RT reconstruction and UI]
    O[Hard RT POSIX OS and BSP] --> R
    O --> Q
    H -->|Read only status| R
    N -->|Validated request at idle| R
```

## Rust and POSIX integration contract

The example gate uses `no_std`, forbids `unsafe`, allocates no heap memory, performs no I/O and has bounded execution without recursion or unbounded loops. Each `check()` validates scan identity, acquisition epoch, exact sequence, strictly advancing capture time, a 2,000 microsecond age bound, fixed frame shape, a synthetic saturation limit, transport status and interlock status. Any rejection latches the gate. A new `QualityGate` is allowed only by a separately reviewed acquisition-start transaction, never as automatic recovery of the current scan. Acceptance of one frame is not acceptance of a complete volume or proof of clinical image quality. The reconstruction/display contract must suppress every partial or corrupt product of the failed scan, and publish only after a separately verified atomic complete-volume commit. That commit protocol is pending target integration. A real driver must provide integrity-protected metadata; a Boolean CRC flag is an input assumption, not implemented cryptography.

The **C clock adapter is separately tested**, not linked into this safe Rust crate. Production integration requires a tiny audited Rust `unsafe extern C` wrapper in a separate crate, with checked return values, exact ABI types, pointer lifetime and aliasing rules. No C++ exception or Rust unwind may cross that boundary. Freeze the RTOS SDK, target, compiler, linker, C library and optimization settings, and justify their fitness for the selected platform. Rust support by the OS vendor and a qualification package for the exact target/configuration are procurement gates; POSIX source compatibility is not an RTOS qualification claim.

The production task preallocates and locks memory, uses a justified fixed-priority scheduling policy, bounded priority-inheritance locks if unavoidable, fixed-capacity queues, and no blocking disk/network logging on the acquisition path. There is no async executor, dynamic allocation or panic recovery in the RT partition. Queue-full, syscall error and missed deadline produce an abort and a nonblocking event; a crash is caught by the independent controller. The middleware must demonstrate bounded enqueue/dequeue, backpressure and restart semantics, and have an assessed SOUP/component record and vulnerability process.

| Assumed timing allocation | Budget | Evidence needed |
|---|---:|---|
| Acquisition supervision period | 1,000 microseconds | Hardware-timestamped release trace and scheduling configuration |
| Gate plus transport execution | 100 microseconds | Target WCET bounds including cache/bus effects and compiler configuration |
| Release jitter | 50 microseconds | Interrupt and multicore interference analysis plus stress measurements |
| Remaining period margin | 850 microseconds | Response-time analysis with all higher-priority work and blocking |
| Maximum accepted capture age | 2,000 microseconds | Traceable clocks, drift bound and end-to-end fault injection |

The arithmetic is an initial allocation, not a schedulability proof. Measure with a common hardware clock or justify a clock-conversion error budget. Host tests cannot demonstrate WCET, physical shutdown time, image quality or clinical performance.

## AI assisted engineering transformation

1. **Normalize the boundary.** The assistant converts intended use, hazards, OS manuals, driver contracts and clinical workflow into typed requirements and assumptions with source locations. It marks an absent bound as unknown instead of inventing a vendor guarantee.
2. **Find contradictions.** A requirement for a 2 ms age limit conflicts with a middleware queue allowing unbounded buffering. The engine creates an integration issue, allocation change and test obligation together. A safety engineer approves the revised limit and queue policy.
3. **Implement a small change.** AI proposes the pure gate and negative tests. A separate reviewer checks interpretation and arithmetic. A deterministic build, dependency inventory, static analysis, FFI audit and target verification gate the change. Generated tests are not independent assurance merely because a different prompt produced them.
4. **Propagate evidence.** The engine relates the patient-mismatch hazard to the identity requirement, application check, transport contract, hardware epoch source, restart tests and residual risk. A changed IPC schema invalidates all dependent verification records.
5. **Prepare the dossier.** Generate draft risk-control traceability, architecture, SOUP assessment, verification index and release notes from the approved graph; retain model version, prompt/context hashes, proposals, reviewer decisions and rejected alternatives. Clinical and regulatory owners sign their own conclusions.

## Standards and EU assessment baseline

The regulatory snapshot is **6 November 2026**. Sources are listed with exact links in `sources.json`. Public catalogues establish scope/version; clause-level conformance requires controlled licensed texts and a device-specific applicability matrix. “Future ready” means versioned obligations and impact analysis, not certification to unpublished standards.

| Baseline | Application to this scenario |
|---|---|
| EU MDR 2017/745, current consolidation effective 19 July 2026 | Assume Class IIa under Annex VIII Rule 10 for this restricted intended use; formally justify classification. A change to immediate-danger diagnosis can change classification. Build technical documentation, risk management, clinical evaluation, post-market surveillance and the applicable notified-body route. |
| IEC 62304:2006+A1:2015 | Plan software lifecycle and conservatively assume Class C for the safety-related software until a documented classification analysis establishes otherwise. This standard does not itself cover final device validation/release. |
| ISO 14971:2019 | Maintain risk acceptability criteria, controls, residual-risk evaluation and production/post-production feedback across the device lifecycle. |
| IEC 60601-1 edition 3.2; IEC 60601-2-33:2022, including current interpretation sheets | General electrical safety/essential performance and MRI-specific requirements; add applicable EMC, alarms and other collateral standards through the applicability assessment. |
| IEC 62366-1:2015+A1:2020 | Evaluate scan selection, patient identity, aborted-image status, alarms and service-mode confusion with representative users. |
| IEC 81001-5-1:2021 | Secure development and maintenance, vulnerability response, component governance and security evidence coordinated with safety. |
| EU harmonised EN standards | Verify exact EN editions, amendments, restrictions and covered MDR requirements against the current Official Journal list. An IEC catalogue entry alone does not confer presumption of conformity. |
| EU AI Act | This baseline deploys no AI inference: AI assists engineering. If AI reconstruction/triage is introduced, assess intended purpose and Article 6 product/safety-component conditions. Current amended Article 113 puts relevant product high-risk requirements at 2 August 2028; verify the applicable legal text at each release. |
| Cyber Resilience Act | MDR-covered products are excluded by CRA Article 2(2)(a); separately marketed general-purpose middleware/OS may have a different scope. Exclusion does not remove MDR cybersecurity duties. |

IEC currently lists IEC 62304 edition 2 under development and IEC 60601-1 edition 4 under development. Track their progress as change inputs, with no present compliance claim. Privacy obligations require data minimization, access controls and retention/legal-basis decisions for patient data; the demonstration uses no patient data.

## Verification and deployment decision

The delivered Rust tests address exact age boundaries, future timestamps, identity/epoch mismatch, replay, time regression, sequence wrap, malformed metadata, saturation, transport/interlock faults, latched failure and integer extremes. C tests cover conversion units, malformed timespecs, overflow without output corruption and a host monotonic-clock smoke test. The host run passed all four C checks and nine Rust tests. The release build succeeded. The integrated RTOS path still needs restart measurements on a hardware-in-the-loop bench, a check that the display suppresses partial volumes and clinical validation.

```mermaid
flowchart TD
    A[Change candidate and linked risks] --> B[Host tests and static review]
    B --> C[RTOS target and fault injection]
    C --> D[Phantom image and clinical validation]
    D --> E[Independent release assessment]
    E --> F[Signed idle only update]
    F --> G[Self test and supervised acceptance scan]
    G -->|Failed acceptance| H[Inhibit scanning and restore approved bundle]
```

Target acceptance must additionally cover scheduler overload, middleware restart, DMA corruption, watchdog independence, clock/reset behavior, firmware/software compatibility, EMC and power interruption; phantoms assess spatial fidelity, geometric distortion, SNR and artifacts against justified acceptance criteria. Clinical validation establishes that the images support the intended use, including foreseeable inadequate images and user response. Security validation includes malformed image/import inputs, unauthorized service actions, signing-key handling and rollback of both software and acquisition configuration.

Updates occur only while idle and patient exposure is inhibited. Stage the signed application/OS/FPGA/calibration compatibility bundle, verify identities, perform self-tests and a phantom acceptance scan, then enable clinical use through the approved procedure. An unsuccessful update preserves or restores an approved compatible bundle; data migrations need separately tested recovery. Archive the exact binary, toolchain manifest, risk/clinical evidence, test data, reviewer decisions and deployment record under the retention policy. Post-market complaint and vulnerability signals reopen affected requirements and risk controls.
