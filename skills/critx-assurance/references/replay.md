# Which counter reached the monitor?

A satellite team wants to change the adapter between a tracker and a monitor. Can the controller count a new packet toward recovery of the primary tracker? Use this illustrative review to separate an observation about the monitor from a claim about the pair.

## Write the claim before editing

`G1`: After the monitor accepts acquisition 4102, packets 8103 through 8106 carrying 4102 each leave the primary recovery streak at zero. Assume continuous operation, no counter wrap or reset, and a valid secondary stream. Keep the primary frames otherwise eligible. Check recovery separately with three new acquisitions.

The first draft argues from two facts: packet checksums pass and the monitor rejects a repeated input sequence. Try granting both facts. If the adapter passes the packet number as the input sequence, the monitor sees no repeat.

## Target the objection

- **Undercut the strategy.** The facts can hold while `G1` fails. Replace the inference: establish that the adapter preserves acquisition identity and that the monitor rejects repeats of that identity. Test their composition.
- **Undermine the evidence.** A trace labeled “monitor input” may come from the packet decoder before the adapter. Locate the probe in the tested revision. Compare a separately decoded source sample with the actual frame at the monitor call.
- **Rebut `G1`.** A nonzero streak after 8103 would contradict `G1`. Keep that trace with the failed revision. A possible error is a test idea, not an observed failure.

## Specify the check that could change the decision

Start with a qualified primary and 4102 already accepted. Drive the adapter with the four repeats at ages within the limit. Record packet ID, source acquisition, delivered sequence, age, recovery streak and selected channel on every step. Expect sequence 4102, streak zero and the secondary channel on every repeat. Then supply 4103, 4104 and 4105. Expect streaks one, two and three, with the primary selected only on the third.

Deliberately substitute the transport counter in a disposable variant. If the check still passes, find out why before relying on it. An expired sample could mask the defect. Rejecting everything would fail the fresh controls.

## Hand back the finding

> F1, `G1` strategy, open. The component test constructs monitor inputs directly. It cannot detect a substituted sequence. Add the adapter premise and run the paired replay. Keep the field mapping and recovery claims open until the trace identifies the delivered values and decisions.

For a real finding, name the exact case, target, original test and revision. Bind the new trace only after execution. If the adapter changes again, revisit the mapping, replay and dependent recovery claims. A host replay alone cannot establish clock accuracy or pointing stability in flight.

## Keep the objection testable

An old measurement can arrive in a new packet. That fact will still hold after a correct fix. Keep it as context. Challenge the inference you actually rely on: **the component test would also pass with an adapter that supplies packet IDs**. To answer that objection, show that the interface check fails with that adapter and passes when it sees acquisition IDs. If the check never invokes the adapter, the objection stands.

From a workspace with `draft.json` containing the strategy `S1`, use fresh output names:

```sh
critx-workflow gsn challenge draft.json --target S1 --id CG1 --statement "The component test still passes when the adapter forwards packet numbers and the first repeat advances the streak." --output replay.json
critx-workflow gsn inventory replay.json --output inventory.json
critx-cert analyze replay.json --input inventory.json --reader critx.assurance-case/2 --gsn S1 --format text
```

Read the whole examination. A nonpassing result can reflect open goals even when every supplied file matches. Retain the expected inputs independently of this local inventory.
