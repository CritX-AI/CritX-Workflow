+++
title = "F Prime Health: a missing reply"
description = "Follow a ping from dispatch to a warning or fatal event, then check whether the recorded test reached its assertion."
assurance = ["critx-workflow:G7", "critx-workflow:G22", "critx-workflow:G25"]
template = "page.html"
slug = "examples/fprime-health"
nav = "integrations"
parent_title = "Open-source integrations"
parent_url = "/workflow/integrations/"
flagship = "fprime-health"
domain = "NASA flight software framework"
figure = "Run enters Svc.Health from the scheduler. PingSend reaches the monitored task, and PingReturn carries its asynchronous reply."
+++

NASA’s F Prime framework connects flight software components through ports. Its [Health component](../records/fprime-health/excerpt/Svc/Health/docs/sdd.md.txt) sends pings and checks replies. A scheduler call dispatches queued replies before checking enabled entries. `WdogStroke` services the watchdog at the end of the handler when connected, outside the ping loop.

```regen-diagram
{
  "format": "regen.diagram/1",
  "id": "health-ports",
  "interactive": true,
  "title": "F Prime Health ports",
  "description": "To diagnose a missing reply, locate the outgoing key and the asynchronous port that brings it back.",
  "root": "ports",
  "views": [
    {
      "id": "ports",
      "title": "Ping and watchdog ports",
      "description": "Run dispatches queued replies before checking each enabled entry.",
      "size": "fit",
      "layout": {
        "kind": "architecture",
        "direction": "right"
      },
      "nodes": [
        {"id": "scheduler", "label": "Scheduler", "description": "Each Run call dispatches queued replies before checking enabled entries."},
        {"id": "health", "label": "Health", "focal": true, "description": "Health stores a key for each outstanding ping and compares the cycle count with the fatal threshold first."},
        {"id": "client", "label": "Monitored task", "description": "The task returns the ping key asynchronously. A matching key clears the outstanding count."},
        {"id": "watchdog", "label": "Watchdog", "description": "If connected, the watchdog receives a stroke when Run reaches the end of the handler."}
      ],
      "edges": [
        {"id": "scheduler-health", "from": "scheduler", "to": "health", "label": "Run"},
        {"id": "health-client", "from": "health", "to": "client", "label": "PingSend"},
        {"id": "client-health", "from": "client", "to": "health", "label": "PingReturn"},
        {"id": "health-watchdog", "from": "health", "to": "watchdog", "label": "WdogStroke"}
      ]
    }
  ]
}
```

:::heading level=2 id=timeout
Count scheduler calls, not seconds
:::

Try three outstanding calls and follow the key from `PingSend` back through `PingReturn`. A matching key clears the count. A warning leaves the ping outstanding.

The design describes a countdown. The [implementation references](../records/fprime-health/figure-data.json.txt) describe an increasing count, tested against the fatal threshold before the warning threshold. If the thresholds coincide, the fatal branch skips the warning.

The [seven extracted references](../records/fprime-health/records/requirements.json.txt) retain the design IDs, source lines and verification method. Send the design with the Sphinx-Needs file: the latter carries editorial titles and references, not the full obligations. The conversion below measures that index, not the extraction or the component.

```regen-diagram
{
  "format": "regen.diagram/1",
  "id": "health-ping",
  "interactive": true,
  "title": "F Prime Health ping",
  "description": "When a component stops answering, count scheduler calls rather than seconds to find the warning and fatal thresholds.",
  "root": "lifecycle",
  "views": [
    {
      "id": "lifecycle",
      "title": "One enabled ping entry",
      "description": "Follow one ping until a matching reply or a fatal event. Warning is not a terminal event.",
      "size": "fit",
      "layout": {
        "kind": "state_machine",
        "direction": "right"
      },
      "nodes": [
        {"id": "start", "label": "Ready", "data": {"kind": "start"}},
        {"id": "sent", "label": "Ping in flight", "description": "Run saves the key, sends the ping and advances the count.", "data": {"kind": "state", "band": "phase"}},
        {"id": "warn", "label": "Warning sent", "description": "The warning updates telemetry and leaves the ping outstanding.", "data": {"kind": "state", "band": "wait"}},
        {"id": "reply", "label": "Count reset", "description": "Dispatching a matching PingReturn clears both the count and the saved key.", "data": {"kind": "state", "band": "success"}},
        {"id": "late", "label": "Late event", "description": "Equality with the fatal threshold takes priority over a warning on the same cycle.", "data": {"kind": "state", "band": "failure"}}
      ],
      "edges": [
        {"id": "start-sent", "from": "start", "to": "sent", "label": "Run"},
        {"id": "sent-reply", "from": "sent", "to": "reply", "label": "Key matches"},
        {"id": "sent-warn", "from": "sent", "to": "warn", "label": "Warning count"},
        {"id": "sent-late", "from": "sent", "to": "late", "label": "Fatal first"},
        {"id": "warn-reply", "from": "warn", "to": "reply", "label": "Key matches"},
        {"id": "warn-late", "from": "warn", "to": "late", "label": "Fatal count"}
      ],
      "notes": [
        "The implementation checks the fatal count first. Equal thresholds therefore skip the warning.",
        "This view ends at the event, not at a claim about what the application does next. It omits disabled entries and wrong keys."
      ]
    }
  ]
}
```

:::project-chain id=fprime-health
:::

:::heading level=2 id=trace
Follow a marker to the assertion in GoogleTest
:::

The design says `HTH-002`; [HealthTester.cpp, line 175](https://github.com/nasa/fprime/blob/f22ce8f2f2943e641d454e9daa7f129e6c878d32/Svc/Health/test/ut/HealthTester.cpp#L175) says `ISF-HTH-002`. The [seven correspondences](../records/fprime-health/mapping.json.txt) are explicit. Follow the [wrapper call](#warning-trace-5) before interpreting the [XML result](#warning-trace-6).

| Design | Tester marker | Recorded case |
| --- | --- | --- |
| HTH-001 | ISF-HTH-001 | NominalTlm |
| HTH-002 | ISF-HTH-002 | WarningTlm |
| HTH-003 | ISF-HTH-003 | FaultTlm |
| HTH-004 | ISF-HTH-004 | DisableAllMonitoring |
| HTH-005 | ISF-HTH-005 | DisableOneMonitoring |
| HTH-006 | ISF-HTH-006 | UpdatePingTimeout |
| HTH-007 | ISF-HTH-007 | WatchdogCheck |

:::project-note kind=measurement
**GoogleTest record.** All eleven [cases](../records/fprime-health/records/native/health.xml.txt) passed. Seven have [markers](../records/fprime-health/records/markers.json.txt); the other four have no requirement link. [Read the trace](../records/fprime-health/records/trace.tsv.txt).
:::

:::project-note kind=judgment
**The warning assertion remains untested by this case.** `WarningTlm` returns at line 181, before the cycle-count and warning assertions. Compare `FaultTlm`, which checks rising counts at lines 216 to 221. The marker links a case to a requirement; the recorded pass alone cannot establish that the component met it.
:::

:::heading level=2 id=map-report
Find the original XML element offline
:::

From a copy of `examples/projects/corpus/fprime-health`, save this mapping as `warning.toml`. Use ReGen with XML support. The mapping keeps the wrapper’s file and line as reported text. It makes no claim to have resolved the C++ source locally.

```toml
source = "junit"
dialect = "junit"
junit_line_base = "none"
rows = "$[*]"

[fields]
case = "name:string"
class = "classname:string"
file = "file:string"
line = "line:string"
suite = "suite:string"
```

```sh
regen map --mapping warning.toml --input records/native/health.xml
```

Find `WarningTlm` in `rows[1].case.name`. Compare `rows[1].bytes` with the [recorded mapping](../records/fprime-health/records/findings.json.txt): bytes 491 through 673 of the XML, counting from zero. The end offset, 674, is exclusive. Check the report digest against `xml_sha256` in the [run record](../records/fprime-health/records/native/run.json.txt) before reusing those offsets. Mapping a case name without an explicit outcome supplies no pass on its own.

:::heading level=2 id=critic
Challenge a passing test in isolation
:::

Use a trusted [delegation table](/workflow/agents/#delegate) with a read-only `critic` role from a different model family. In a copy of `fprime-health`, put the following question in `warning.md`. Supply the pinned upstream tester source locally at `Svc/Health/test/ut/HealthTester.cpp` for the review. The corpus contains a reference to it.

> Compare HTH-002 in excerpt/Svc/Health/docs/sdd.md with WarningTlm in Svc/Health/test/ut/HealthTester.cpp and records/native/health.xml. Which statement observes the warning? Identify any earlier return and the smallest assertion that would fail if no warning arrived.

```sh
critx-workflow delegate --config ~/.config/critx-workflow/delegation.toml roles
critx-workflow delegate --config ~/.config/critx-workflow/delegation.toml run critic --brief warning.md --cwd . --max-time 10m
```

Check the private receipt against the selected role. Trace the finding to the early return and require the corrected test to observe the warning at the expected cycle. A worker’s response alone cannot establish that the revised test ran.

Design SHA-256 `8ec248236ee14bf01a372396c3a0d3f22ae5096e1bc67012cb5f1ed7db7659bc`. [Source pins](../records/fprime-health/provenance.json.txt), [F Prime notice](../records/fprime-health/excerpt/NOTICE.txt.txt) and [Apache-2.0 license](../records/fprime-health/excerpt/LICENSE.txt.txt). NASA and JPL have no affiliation with this example.
