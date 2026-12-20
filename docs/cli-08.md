# Native CLI 0.8

The primary workflow is an agent reading the user's actual automation, explaining a narrowly scoped edit, validating the proposed cards, then reading the saved revision. A control operation and a saved automation are different outcomes. Keep every private export and policy off Git. Use `mijia list --limit 100`, `mijia help COMMAND --json` and `mijia schema TOOL` for discovery.

## Review and evidence

* `mijia backup NEW_FILE` creates a no-overwrite UTF-8 snapshot of non-backup graphs and the available variable definitions. It omits live variable values and credentials. Graphs themselves can include household details. Store the file privately. This is a sequential export, not an atomic hub snapshot. Compare with `mijia backup diff A B`. Restoring requires a separate, revision-checked edit.
* `mijia automation conflicts` looks for common targets, opposite values, matching schedules, reversed ranges and possible feedback between enabled graphs. Read the actual conditions before treating a candidate as a defect. It reports local policy overlap separately. `mijia automation replay GRAPH_ID --minutes 30` only reads trace evidence.
* `mijia stats Desk light/on --days 7` uses the latest 500 samples in the window. Long gaps do not count as known on-time. Trends are observation estimates. `mijia ac stats Studio --days 7` shows per-day and segment data. `mijia metrics [DEVICE]` reports evidence from device calls, including call latency and failures. It cannot measure packet timing. Stored metrics are bounded and scoped to the hub.
* `mijia room status [ROOM]` uses current sensor reports and recent coverage to distinguish presence, recent activity, prolonged negative evidence and missing information. Physical room allocation may differ from device names. Never use this report alone to switch off an occupied room.
* `mijia completion powershell`, `mijia completion bash` and `mijia completion zsh` print top-level completions without changing your profile. `mijia benchmark 5` times five status probes in one connection. `mijia alias list` includes registered device aliases and native AC short names.

## Mixed plans

A local JSON file can hold up to 32 steps and 32 operations. All names are resolved during the initial preview. Verify human-readable names against the device roster. Device and VRF commands use their existing authorization and confirmation paths. A condition must be a fresh hub read, matched before the first write and again at its step. A missing or uncertain result stops remaining work without undo or retry.

```json
{"steps":[
  {"require":{"device":"Study lamp","property":"light/on","equals":true}},
  {"devices":[{"device":"Study lamp","property":"light/brightness","value":40}]},
  {"wait_ms":500},
  {"ac":[{"device":"Study AC","property":"temperature","value":26}]}
]}
```

Use `mijia scene run PLAN.json` to preview. Only the explicit `--execute` switch permits dispatch. Previously committed steps can remain in effect. Per-step delays are limited to 30 seconds and the total to 60 seconds. Applications should inspect every receipt. Keep the plan private.

For automation policy syntax see [automation](automation.md). For optional explicit LAN and Geek routes see [LAN](lan.md) and [bridge](geek-bridge.md). For process networking see [network audit](native-08.md). `mijia ble FILE` only accepts a bounded local diagnostic export and never uses that file to actuate a device.
