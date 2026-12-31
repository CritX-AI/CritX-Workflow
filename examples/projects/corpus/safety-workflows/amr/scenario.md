# Factory tote AMR from first requirement to retirement

## Scenario in one minute

A factory wants a small AMR to move sealed component totes between two assembly
cells. A prototype completes routes reliably, but a wet-floor cleaning change
and a missed brake inspection undermine its stopping assumptions. The demo
follows the product from first requirements through that field discovery to a
controlled withdrawal. AI assists every engineering phase; accountable people
approve risk decisions and releases.

**Synthetic operating domain:** indoor, level qualified floors, adult trained
workers, 150 kg maximum payload, 1.0 m/s maximum forward speed, designated
lanes, no ramps, public access or passenger carrying. Controlled intersections
use a separately validated 0.3 m/s profile. Loading stations prevent reaching
into a moving interface. Unverified floor conditions stop operation; localization
loss requires a stop and supervised recovery. Environmental assumptions are
requirements on the site, not convenient exclusions from the hazard analysis.

**Buildable slice:** a Python reference model of permission to move, manual
restart, maintenance/release lockouts and retirement. A conventional deterministic
planner can be used; the AI engineering assistant is not deployed on the robot.
The source, tests, event ledger and evidence links are inspectable.

## Physical and software responsibility

```mermaid
flowchart TD
  F["Fleet scheduler"] --> A["Autonomy computer"]
  A -->|"bounded motion request"| M["Motor controller"]
  S["Safety scanner and speed sensing"] --> C["Independent safety controller"]
  C -->|"safe enable and stop"| M
  C --> B["Spring applied brake"]
  L["Bumper and emergency stop"] --> C
```

The fleet scheduler and navigation stack never override the independent safety
channel. Safety sensors cover the swept volume and foreseeable approaches;
side intrusion and stationary crushing need separate safeguards. A safety
controller monitors actual speed, diagnostic status and stopping functions.
Loss of power applies the brake. Stability, load restraint, electrical/battery
hazards, charging and mechanical pinch points remain system responsibilities.

For this design study, protective stopping and speed monitoring provisionally
target PL d with a category 3 architecture. The risk assessment must justify
the required performance level; the selected components and integration must
demonstrate it. Manufacturer reliability data, diagnostic coverage, common
cause analysis, wiring separation, brake diagnostics and validation are
required. Purchasing certified components does not certify the assembled AMR.

The illustrative clearance model assumes 150 ms total sensing-to-braking
latency, at least 1.0 m/s² deceleration, person approach of 1.6 m/s, and 0.30 m
uncertainty allowance. At 1.0 m/s, the robot travels 0.15 m during reaction and
0.50 m while braking. A person travels 1.84 m during those 1.15 seconds.
Total modeled clearance is **2.79 m**. At 0.3 m/s it is **1.11 m**.
These are declared design assumptions, not quoted normative distances.
Applicable protective-field rules, mounting geometry, detectability, braking
curves and approach cases must replace this simplified model before deployment.

```mermaid
flowchart LR
  R["Reaction 0.15 m"] --> T["Robot braking 0.50 m"]
  T --> P["Person approach 1.84 m"]
  P --> U["Allowance 0.30 m"]
  U --> D["Required 2.79 m"]
```

The hardware requirements follow directly: safe speed feedback independent
of the navigation estimate; scanner range and field coverage exceeding the
validated envelope; bounded safety-controller response; monitored energy
removal; braking capacity at maximum load, worn tires and supply extremes;
and a reset device located where the operator can verify the danger zone.
150 ms is an end-to-end budget: example allocation is scanner/data age 100 ms,
logic 20 ms, output/brake onset 30 ms. Each maximum needs target measurement;
the host deadline input does not measure execution time.

## Lifecycle with explicit owners and deliverables

| Phase | Assisted engineering action | Accountable decision and retained evidence |
|---|---|---|
| Requirements | Convert stakeholder narratives into bounded operating conditions, misuse cases and acceptance criteria; flag contradictory speed/aisle assumptions | Product and site owners sign intended use, ODD, interface boundaries and exclusion controls |
| Risk and operating design | Draft hazard and threat analyses including crushing, braking loss, unsafe restart, update abuse and battery fire | Safety lead approves risk estimates, controls and residual-risk communication |
| Architecture and procurement | Compare scanner, controller, brake and compute options; import supplier assumptions into integration contracts | Architect accepts timing, independence, environmental and diagnostic obligations; procurement captures exact revisions |
| Software design | Allocate route planning to non-safety compute and stopping authority to safety control; generate interface/state diagrams | Reviewer approves invariants, trusted input boundaries and abnormal transitions |
| Implementation | Suggest small patches, contracts and tests; retain rejected suggestions and reasons | Author and independent reviewer approve bounded code; safety runtime follows its target coding standard |
| Verification and validation | Generate boundary/fault cases and compare outputs with an independently reviewed oracle; organize requirements-based test evidence | Verification lead approves target timing, brake tests, site trials and usability evidence |
| Audit and assessment | Transform controlled source records into indexed risk, traceability, supplier and test dossiers | Assessor samples original evidence, challenges omissions and records findings; closure requires an owner |
| Release | Check signed software/configuration compatibility, evidence completeness, open findings and support obligations | Release authority signs exact baseline and site restrictions; critical unresolved hazards block release |
| Deployment | Validate site map, floor, scanner fields, load and reset procedure; trial empty, loaded and occupied routes | Site integrator signs acceptance and operator training before service enable |
| Maintenance | Track inspection deadlines, field events, vulnerabilities, floor changes and fleet configuration drift | Service owner suspends affected units; corrections trigger impact analysis and proportionate revalidation |
| Decommission | Revoke identity and fleet access, disable motion, erase operational data under retention rules and isolate battery energy | Asset owner records disposal chain, safe physical state and retained technical-file availability |

## Demonstration incident and safe update

During synthetic field review, repeated protective stops follow a cleaning
contract change. AI correlates floor-condition reports, inspection history
and stopping traces, then proposes both sensor noise and degraded friction
as hypotheses. A controlled loaded brake trial discriminates them: stopping
distance exceeds the approved envelope on the new surface. The result does
not justify filtering out stops.

Affected routes are suspended. The team restores the qualified floor process,
checks brakes and tires, and adds an explicit floor-qualification and
maintenance permission input. A revised low-speed route is an alternative
only after its stopping and intrusion cases are validated. Both choices
require site acceptance. The demonstration module exposes the lockout;
it does not detect friction or authenticate maintenance records itself.

```mermaid
stateDiagram-v2
  [*] --> Locked
  Locked --> Permitted: Safe inputs and manual reset at standstill
  Permitted --> Locked: Hazard or invalid input or overdue maintenance
  Permitted --> Retired: Authorized decommission
  Locked --> Retired: Authorized decommission
  Retired --> [*]
```

The release pipeline must bind application, safety configuration, scanner
field set, map revision and hardware serial range. Updates occur while
stationary with motion physically inhibited. A power-loss test exercises
every installation boundary. A/B rollback is allowed only to an assessed,
compatible baseline; reverting the floor lockout onto an unqualified site
is prohibited. The authorization flags in the host model stand for verified
records; they are not signatures or a secure updater.

## Verification that demonstrates limits

The 15 executable tests cover boot lockout, manual reset at standstill,
clearance boundary equality, a one-millimetre violation, all 1001 allowed
integer speeds, stale scanner boundary, missed deadline, measured speed
above the requested speed, malformed input, payload/speed violations,
environment interlocks, release/configuration/maintenance rejection and
irreversible retirement within an instance. A sixteenth check regenerates
the illustrative public metrics. Two additional tests reject unsupported
correction events and report missing exposure as unknown. Requirement IDs map
to named tests.

Target evidence remains open: loaded braking distributions across floor,
wear, temperature and voltage; worst-case safety response and scheduling;
scanner blind-zone/reflectivity tests; single fault and diagnostic tests;
electrical/EMC/environmental tests; physical stop/reset behavior; security
of boot, updates, service interfaces and credentials; worker interaction
and foreseeable misuse; and conformity assessment. Persistent retirement
must survive reboot and replacement attempts. Motion authority requires
a reviewed target implementation, not this Python model.

## Public accountability without exposing people or defenses

The included `public_events.json` is an explicitly synthetic monthly ledger.
`metrics.py` derives the public figures and fails if the committed summary
differs. It keeps denominators visible so success rates cannot conceal
missing checks. Actual host-test results are stored separately.

| Illustrative October 2026 indicator | Value | Meaning and limitation |
|---|---:|---|
| Requirements with evidence links | 12 / 12 | A link is not accepted verification |
| Requirements with passing verification | 10 / 12 | Two unresolved items stay visible |
| Independently reviewed changes | 5 / 6 | Unreviewed change cannot be released |
| Release attempts authorized | 2 / 3 | Blocked release remains in denominator |
| Due maintenance completed | 9 / 10 | Overdue robot is inhibited |
| Retirements with credential revocation | 1 / 1 | Physical and data closure also required |
| Protective stops | 23 / 1000 operating hours | Context and exposure matter; not a safety failure count |
| Injuries | 0 / 1000 operating hours | Zero is not proof of safety |
| Open critical findings | 2 / 3 identified | Findings must not disappear when a release fails |

The demonstration does not implement event supersession: it rejects correction
events explicitly. Append-only correction handling and independently anchored
digests are requirements on the production transparency service.

A monthly public report includes metric definitions, observation window,
missing-data count, exclusions, version digest, accountable organizational
role, independent assessment status, corrective-action due dates and prior
corrections. Publish aggregate incident descriptions and closure evidence,
not worker identities, raw video, live routes, credentials or exploit recipes.
Sensitive vulnerability details follow coordinated disclosure; withheld
items still have a public count, reason category and review date. An auditor
can inspect the controlled source record. Public insight is a verifiable
projection of the evidence, not a substitute for access-controlled scrutiny.

## Standards and regulation baseline

Snapshot: **6 November 2026**. [ISO 3691-4:2023](https://www.iso.org/standard/83545.html)
is the published AMR/driverless-truck baseline; its
[successor DIS](https://www.iso.org/standard/88615.html) is under development.
Use [ISO 13849-1:2023](https://www.iso.org/standard/73481.html) for the selected
safety-control methodology, together with required validation and applicable
machine standards. Catalog confirmation is not a licensed clause review or
proof that an edition is currently harmonised for the product.

The [European Commission machinery page](https://single-market-economy.ec.europa.eu/sectors/mechanical-engineering/machinery_en)
identifies the current Machinery Directive transition to Regulation
(EU) 2023/1230 on **20 January 2027**. Product placing-on-market date,
substantial modifications and assessment route must be recorded. The
connected commercial AMR is assumed within CRA product scope; assess exact
configuration and exclusions. [CRA reporting](https://digital-strategy.ec.europa.eu/en/factpages/cyber-resilience-act-implementation)
started **11 September 2026**, with full application **11 December 2027**;
support and vulnerability handling are lifecycle requirements.

Engineering AI does not automatically make this robot an AI product.
Adding learned perception or a learned safety function requires a new
classification and safety argument. The
[2026 AI Act amendment](https://eur-lex.europa.eu/eli/reg/2026/1744/oj/eng)
changes sectoral treatment, including machinery. Check Article 2(2), current
Annex I and machinery assessment obligations rather than applying a blanket
high-risk AI date to every AMR. The source register separates published,
adopted-but-later-applicable and draft material. Future changes trigger
impact review; this demonstration makes no certification or future-compliance
claim.
