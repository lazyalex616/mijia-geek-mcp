# Simulating a Geek Edition rule

Replay one graph against a synthetic clock and a set of events. Run the same scenario against an edit to see how many device commands would change and at what times. No device command is sent. No rule, draft or variable is written.

A graph argument can be a JSON file containing a native `nodes` array, a graph object or a `{"graph": ...}` response. To select an entry from a local backup, quote `"rules.json#rule-id"`. Passing a rule ID by itself reads that graph from the configured service. File-only runs work offline without signing in. Commands read UTF-8 JSON.

## Try a delayed light

Save this graph as `after.json`.

```json
{
  "nodes": [
    {
      "id": "motion", "type": "deviceInput",
      "props": {"did": "motion", "siid": 2, "eiid": 1},
      "outputs": {"output": ["wait.input"]}
    },
    {
      "id": "wait", "type": "delay",
      "props": {"timeout": 300000},
      "outputs": {"output": ["off.trigger"]}
    },
    {
      "id": "off", "type": "deviceOutput",
      "props": {"did": "lamp", "siid": 2, "piid": 1, "value": false}
    }
  ]
}
```

Copy it to `before.json` and change `timeout` in that copy to `120000`. Save the following as `motion.json`.

```json
{
  "start": "23:59:00",
  "weekday": 1,
  "untilMs": 600000,
  "events": [
    {"at": 0, "did": "motion", "siid": 2, "eiid": 1},
    {"at": 180000, "did": "motion", "siid": 2, "eiid": 1}
  ]
}
```

```sh
mijia rules simulate after.json motion.json --json
mijia rules compare before.json after.json motion.json --json
```

The first motion occurs at 23:59. The second occurs three minutes later, after midnight.

| Timeout | Off intents, relative ms | Local times |
| --- | --- | --- |
| 2 minutes | 120000, 300000 | 00:01 and 00:04 |
| 5 minutes | 480000 | 00:07 |

With five minutes, the second motion re-arms the pending delay. Expect `changed: true`, two `removed` intents and one `added` intent. To model a light that confirms its new state, supply a property report at the appropriate time. A command alone cannot establish a physical result.

## Scenario fields

All times are synthetic. No system clock, live value or external calendar participates. Use real card, device and variable IDs from the graph when adapting the example. Treat output as private if a graph contains private device names, IDs or action parameters.

| Field | Meaning |
| --- | --- |
| `date` | Optional `YYYY-MM-DD`, years 1971–2199. Defaults to Monday 2024-01-01 or the requested weekday in that week. |
| `weekday` | Optional weekday 0 Sunday through 6 Saturday. Must agree with an explicit date. |
| `start` | Local `HH:MM[:SS]`, default midnight. Time functions use UTC+8. |
| `untilMs` | Inclusive end, in elapsed milliseconds. Default 86399999. Maximum 31 days. |
| `calendar` | Date keys containing `holiday` booleans and local `sunrise` or `sunset` times as needed. Include adjacent dates for overnight filters or solar offsets. |
| `onLoad` | Default true. Set false to skip `onLoad` pulses and initial `preload` triggers. Initial levels are still calculated. A graph with `cfg.enable: false` stays disabled. |
| `initial` | Optional property array, scoped variable map and register map. Register keys are card IDs. Variables use the native `scope/id`, including the leading `R` on a rule-local scope. |
| `events` | Optional array in nondecreasing `at` order, from 0 through `untilMs`. Use one event kind per entry. |

Example of the other available inputs, to adapt to graphs that contain these IDs.

```json
{
  "date": "2024-01-01",
  "start": "07:00",
  "untilMs": 3600000,
  "onLoad": false,
  "calendar": {
    "2024-01-01": {"holiday": true, "sunrise": "06:52", "sunset": "17:03"}
  },
  "initial": {
    "properties": [{"did": "lamp", "siid": 2, "piid": 1, "value": true}],
    "variables": {"global/night": 1, "Rdemo/label": "hall"},
    "registers": {"occupied": true}
  },
  "events": [
    {"at": 0, "did": "sensor", "siid": 3, "piid": 1, "value": 27.5},
    {"at": 1000, "scope": "global", "id": "night", "value": 0},
    {"at": 2000, "did": "button", "siid": 2, "eiid": 1, "arguments": [{"piid": 1, "value": 2}]},
    {"at": 3000, "node": "motion"}
  ]
}
```

- A `piid` report updates one property. A `null` value invalidates the sample. A repeated identical value does not produce another change.
- A `scope`, `id` and `value` update a variable. Use native numbers or strings.
- An `eiid` delivers a discrete event, including repeated button presses. Supply `arguments` by property ID.
- A connectivity event such as `{"at":1000,"did":"lamp","online":false}` invalidates cached samples and blocks device reports and commands. Use `online: true` to reconnect and supply fresh reports. Use `"did":"*"` to model loss of all device communication. The simulation clock and rule timers continue to run. Reconnecting the whole network leaves individual outages in effect.
- A `node` injects one output pulse into `deviceInput`, `varChange`, `alarmClock` or `onLoad`. It bypasses source filtering and leaves stored state untouched. Prefer device and variable events to test trigger behavior or compare renamed nodes.

For several rules use `mijia rules rehearse motion.json entry.json light.json --json`. Up to 64 graphs share the same clock, synthetic properties and global variables. Disabled rules are skipped. For direct source injection or initial registers, prefix IDs with their graph position, for example `g0_motion`. Prefer device events and native variable addresses for cross-rule tests. Output rows recover the original rule and card IDs.

## Interpreting the result

`actions` is the ordered list of device intents. Each includes elapsed `at`, local `time`, source `node`, `did` and `siid`, plus `piid` and `value` for a property or `aiid` and `ins` for an action. `timeline` shows signal deliveries, branch ports, state transitions, timer deadlines, variable writes and intent indices. `pendingAfterWindow` counts outstanding scheduled jobs past the cutoff. Extend the window to see a pending delay fire.

`complete: false` means at least one card or input could not be evaluated reliably. Check the node IDs and codes in `warnings`. Missing state does not choose the `unmet` branch. Supply a missing property, variable, calendar entry or event argument and run again. Unsupported card variants and random functions remain indeterminate.

A comparison contains both runs in `before` and `after`. `intentsChanged` compares the observed intents, including order, time, multiplicity and action arguments, ignoring card ID changes. `added` and `removed` preserve duplicates. `orderOnly` marks a pure ordering difference. `variableChanges` compares the final scoped variables. `changed` includes these differences and the enabled state. `equivalent` is null if either run is incomplete or an active timer extends beyond the window. Inspect `timers` for due times. A true result describes only the supplied scenario. It cannot establish that untested branches, schedules or assignments are equivalent.

## Model and limits

| Cards | Modeled behavior |
| --- | --- |
| `deviceInput`, `deviceGet`, `deviceOutput` | Property predicates, event filters, explicit read branches and command intents. Property and variable levels emit on transition to true. `between` includes both bounds. |
| `deviceInputSetVar`, `deviceGetSetVar`, `varSetNumber`, `varSetString`, `varGet`, `varChange` | Assign and read values, handle event arguments, evaluate typed operands, arithmetic and clock functions. Writes are readable immediately. Variable notifications coalesce at the end of a synchronous signal chain. |
| `timeRange`, `alarmClock`, `onLoad` | Ranges include the opening and exclude the closing time. An overnight range belongs to the opening weekday. Use `filter.day` or `filter.inHoliday`. Alarms support periodic times and solar offsets in minutes. |
| `condition`, `logicAnd`, `logicOr`, `logicNot`, `signalOr`, `register` | Sample settled levels at the trigger. Merge events separately from Boolean state. Registers start false unless initialized. |
| `delay`, `statusLast`, `loop`, `eventSequence` | Re-arm delays, reset a hold when the level drops, fire loops after each interval until stopped, accept the second event within the timeout. Durations are milliseconds. |
| `counter`, `onlyNTimes`, `modeSwitch`, `nop` | Threshold and first-N behavior with `zero` reset, rotating numbered outputs including empty slots, and inert notes. |

At time zero initialization precedes queued events. At the same millisecond the simulator updates range boundaries together, then fires alarms, supplied events in list order and finally timers. Synchronous signals use a FIFO queue. This gives repeatable results. Real gateway scheduling, radio delivery, device acknowledgements, independent rules and firmware-specific behavior may differ.

The engine rejects ambiguous wiring, state cycles, invalid scenarios and oversized runs. Limits include 2048 cards, 16384 wires, 4096 input events, 100000 scheduled events, 10000 synchronous steps per chain and 2048 intents or 2 MiB of intent data. A separate work budget bounds repeated graph evaluation. Only the first 4096 timeline records are retained. `timelineTruncated` marks a shortened log independently of action comparison.

## Checking interactions across rules

`mijia automation conflicts` inspects enabled rules using stable rule IDs. It ranks inverted bounds, possible feedback loops, conflicting constant writes, unreachable event cards, matching revisions, shared targets and matching alarms. Each candidate has a reason. A rank orders evidence for review and does not estimate probability.

The check traces trigger paths across variable and device writes. A sampled property alone does not create a trigger. It lists mutually exclusive instantaneous writes separately when weekly time windows or comparisons on the same property or variable prove the exclusion. A timer may fire long after a guard was checked, so exclusion stops at the timer. Unknown predicates and alternative input paths retain candidates. Review `incomplete` before interpreting an empty list. Feedback steps show dependency edges within a cycle group and may include multiple paths. No suggested fix runs automatically.

`mijia automation conflicts --evidence` also requests the last hour of local traces for up to 16 related rules, up to 200 events per rule. Only success receipts tied to the candidate writer IDs affect the ranking. A receipt adds 3 points, or 20 points total when different rules have receipts within 30 seconds. The result lists missing or incomplete logs. Timing alone cannot prove causality, past graph revisions or the final device state. The default check does not fetch these traces.

For executable examples see [the simulator integration tests](../crates/mijia-rules/tests/simulation.rs).

## 1.0 regression checks and historical playback

Start with the two light graphs above.

```sh
mijia rules cases after.json --seed motion.json > trials.json
mijia rules test after.json --cases trials.json --before before.json
mijia rules compare before.json after.json motion.json
```

Use a shell that writes UTF-8. Generated cases include a baseline, morning and
overnight probes, repeated and simultaneous sources, connectivity loss and
recovery, selected manual overrides, input thresholds, re-entry around timers
and time boundaries when present. Only the baseline keeps seed assertions.
The case budget is 64 cases and 4 MiB. Poorly specified inputs stay unknown.
`coverage.covered` counts emitted signal ports and explicit decision outputs
across the suite. State-only links are tracked as card visits.

Generated probes are exploratory. A successful check requires explicit
expectations for every case and no unresolved inputs or pending timers.
Supply a suite manually or edit the generated JSON. Example for the five-minute
version with exactly one off command and no early shutoff:

```json
{
  "cases": [{
    "case": "re-entry after three minutes",
    "scenario": {
      "untilMs": 600000,
      "events": [
        {"at":0,"did":"motion","siid":2,"eiid":1},
        {"at":180000,"did":"motion","siid":2,"eiid":1}
      ],
      "expect": [
        {"action":{"did":"lamp","value":false},"count":0,"toMs":479999},
        {"action":{"did":"lamp","value":false,"at":480000},"count":1},
        {"branch":["wait","output"]}
      ]
    }
  }]
}
```

`expect` supports partial action matching with an exact count and optional
inclusive `fromMs` and `toMs`, exact final values such as
`{"variable":"global/night","value":1}`, and signal branches such as
`{"branch":["gate","met"]}`. Check the JSON `passed` value, not only process
exit status. Disabled rules are skipped. For a disabled candidate use
`--assume-enabled` on test, replay or shadow. That override changes only the
candidate in memory.

### Replaying and observing

```sh
mijia journal export --days 7 --out week.json
mijia rules replay after.json week.json --before before.json
mijia rules shadow before.json after.json --minutes 30 --samples 6 --interval 60
```

A recording has `from` and `to` in Unix milliseconds. `readings` contain did,
siid, piid, value and observedAt or readAt. `events` can contain did, siid,
eiid and at. Only measurements relevant to the compared graphs participate.
The clock uses UTC+08, preserving millisecond offsets. Text and external cache
values are excluded. A first unseeded measurement establishes a baseline.
A second changed report can trigger an edge. Replays suppress startup and
preload pulses unless `onLoad` is explicitly enabled in the optional
`--seed` file. The seed can supply `initial`, `calendar`, `onLoad` and `expect`.
Private logs may lack event parameters and historical variable values. Supply
only known inputs. Additional gaps, empty data, retention limits and truncation
prevent a conclusive comparison. Input is limited to 31 days, 4096 events and
a 32 MiB file. Narrow the export for busy periods.

Shadow runs freeze both graphs and compare rolling windows using the existing
verified hub's history and native event feed. Defaults are one 60-minute window,
a 60-second interval and one sample. Set `--samples` up to 1440, `--interval`
between 10 and 3600 seconds and `--minutes` up to 10080. Windows may overlap.
The observer reads at most 32 distinct properties and 128 event bindings.
It does not send a device command. A signal ring cannot guarantee complete
coverage. Review the final comparison and the per-window counts at exit.

### Reading replay and shadow comparisons

`rules replay` returns an `intentSummary`. For `rules shadow`, inspect
`last.intentSummary` and `windows[].intentTotals`. Each window is independent.
Overlapping windows can include the same inputs, so never sum their counts.

- `targets` groups simulated commands by device, service and property or
  action ID. `totals` aggregates those groups. Single-graph replay includes
  only `after`. With two graphs, compare `before`, `after` and `timing`.
- `on` and `off` count boolean true and false writes. Check the property
  meaning first. A mute flag is also boolean. Numeric 0 and 1 don't count.
  Consecutive identical payloads within each target count as `repeated`,
  including the subset `repeatedWithin30s`. A different payload increments
  `valueTransitions`. These counts cannot establish physical state changes,
  actual execution, an unwanted shutdown or its cause.
- Equal-length streams are paired by ordinal within a target. A changed
  payload counts as `changedValues`. Matching payloads can be earlier or
  later. `earlierOff` and `laterOff` count the corresponding false writes.
  For example, a false write moving from 60000 to 45000 ms yields
  `deltaMs = -15000`. Each target includes up to eight examples. Different
  lengths contribute only net additions or removals and `unpairedTargets`.
- Review `suggestions` and `uncoveredBranches` before drawing conclusions.
  Missing records, clipping, outstanding timers and uncertain live event
  retention prevent an equivalence verdict. Even a complete replay describes
  only the supplied inputs. Check the rule's other branches with additional
  `rules cases` and `rules test` scenarios.

### Guarding a private batch

`mijia rules guard BATCH.json SUITE.json` verifies the private undo plan and
hub, compares archived original rules with read-back revisions and repeats
the preview before recommending a recovery. Supply a JSON object containing
`rules` keyed by each verified rule ID. Each value is a suite with its own
`cases` array. At most 64 rules and 128 cases are accepted. Only a confirmed
regression with passing baselines for every included rule can produce a
recovery plan. Unknown results, disabled or unverified members, manual edits
and partial batches block the recommendation. Guard does not accept
`--execute`. Review the returned argument array before any separate undo.
Undo does not reverse device actions, restore variable values or replay writes.

### Investigation and reviewed findings

- `rules investigate ID --minutes 60 --limit 16 --offset 0 --hops 4` prioritizes
  the selected rules then their neighbors. Use nextOffset to page through
  additional related rules. Up to 64 rules and 16 hops are supported. Each
  rule contributes up to 100 log events per query. Timing does not prove cause.
- `rules map home.svg --room Bedroom --hops 1` matches the current room roster.
  Use `--focus RULE_OR_DID` for a rule, device ID or global variable. Room
  filtering needs the current service. Focus also works on a local backup.
  Add `--nas` to an online map to draw known graph-to-policy, preset and
  VRF unit associations. They show configured links, without live commands
  or parameter values. When filtered, only policies linked to those graphs
  are shown.
- `rules render GRAPH FILE --trace TRACE` requires matching rule IDs and
  logic revisions for highlights. `unmatchedTraceRows` counts discarded rows.
  The revision of a recorded trace is the graph at query time. Historical
  logs alone cannot prove which graph was installed when an event occurred.
- `rules audit [--backup home.json] [--ignore FILE] [--evidence]` preserves
  reviewed findings under `ignored`. The file format is
  `{"ignore":[{"reviewId":"<full reviewId>","reason":"intentional override"}]}`.
  Changes to the enabled graph set invalidate earlier reviews. A backup
  audit never fetches live evidence. No ignore file affects the gateway.
