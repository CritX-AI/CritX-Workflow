# River gauge service handbook

Field teams use this handbook when they return the valley's river gauges to daily service after winter. Keep the paper log until the monthly transfer has been checked. The duty coordinator owns the handoff between field visits and the analysis desk.

## Before the visit

Read the last inspection entry and note the staff gauge reading at the time the logger was removed. Take the site map from the cabinet beside the sample fridge. The west path crosses private land and the access agreement changes each season.

- Call the land steward before entering the meadow.
- Pack two calibrated thermometers and a clean sample bottle.
- Record the serial number printed on the replacement logger.

## Readiness

Use this register at the morning briefing. The coordinator reads each state aloud and the field lead records the name of the person taking the task.

| Check | State | Owner |
| --- | --- | --- |
| Access agreement | Pending | Field lead |
| Reference gauge | Verified | Analyst |
| Sample transport | Reserved | Courier |

A verified reference gauge can still be out of service after a flood. Check its mounting plate against the photograph from the autumn visit before using it as the reference point.

## At the river

Read the staff in still water from the marked stone on the east bank. Wait for wind ripples to clear before reading a second time. If the readings disagree, enter both in the log rather than choosing the more plausible value.

1. Photograph the scale with the site card in the frame.
2. Lower the probe until the vent mark is level with the bracket.
3. Allow the temperature reading to settle before logging depth.

## Check the export

Copy the day file into the incoming folder without renaming it. Inspect the first and last records before processing. An empty interval should remain visible in the export rather than being filled with an estimated value.

```text
site,observed_at,depth_cm
meadow,06:30,18.2
meadow,07:00,18.4
```

The analysis desk compares the logger clock with the time noted on the site card. Document any adjustment separately so the original observation remains available.

## Handoff and retention

Give the signed site card to the duty coordinator. The receipt names the sample bottle, the logger serial number and the storage shelf. Send the daily export only after the coordinator acknowledges the receipt.

- Place the paper sheet in the blue binder.
- Store the field photographs with the unmodified export.
- Share the handoff notes with the evening team.

Keep the original day file for the full retention period. If a corrected export is needed, record the reason beside the replacement and leave the original in place.
