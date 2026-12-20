# Rule files, local history and room templates

Use a 0.9 or newer server with the existing verified hub session. Work in a private local folder. Graphs can contain device IDs, schedules, notes and literal speech. Never commit the working directory, history, bindings or terminal output. No HA session or cloud property API is used by these commands.

## Edit several rules together

```console
mijia rules pull morning evening --dir rules
mijia rules status --dir rules
mijia rules diff rules/morning.rule
mijia rules push rules/morning.rule rules/evening.rule --dry-run
mijia rules push rules/morning.rule rules/evening.rule
```

Edit the body after the header and keep existing card IDs. Update the note when changing behavior. Name and enable headers describe the rule. Text pushes change the cards and declared variables only. Keep both revision headers. Pull refuses to overwrite a different local body, including a local copy that predates an external edit. Pull into a separate folder to inspect that change.

| Status | Interpretation |
| --- | --- |
| `unchanged` | The saved revisions, visible text and tracked metadata agree. |
| `local` | The local body changed since the last pull or confirmed push. |
| `hub`, `hub-layout`, `metadata` | Content, positions, or visible metadata changed on the hub. |
| `both` | Local edits and a newer hub revision need review together. |
| `local-or-rendering`, `diverged` | The body differs with limited baseline evidence or changed rendering. Review the diff before writing. |

One file in `rules diff` compares the current hub to the working file or snapshot. Two files compare left to right offline. Use two `.rule` files for text or two versions of the same hub rule for card and position changes.

Push retains its existing behavior. Without `--dry-run`, it validates every input and preview first, archives the original graphs and then commits in order. Each accepted reply refreshes only its corresponding file. The hub offers no atomic multi-rule transaction. A failure stops the batch. Inspect the rule marked `inspect` and compare confirmed entries against history. Entries marked `notSent` have received no mutation. Never automatically replay the batch after a timeout or uncertain receipt.

## Compare and restore

```console
mijia rules history morning --dir rules
mijia rules diff PATH_FROM_HISTORY
mijia rules diff EARLIER_VERSION LATER_VERSION
mijia rules restore PATH_FROM_HISTORY
mijia rules restore PATH_FROM_HISTORY --execute --plan DIGEST_FROM_PREVIEW
```

Each record includes its source command, reason, capture time, hub binding and both revisions. The CLI archives graph versions under `.mijia-history` beside the files, or under the chosen `--dir` for migration and layout. The directory contains its own Git ignore file. On Unix it must be private to the user. On Windows choose a folder with private inherited permissions. Archive filenames include a content digest. Keep filenames unchanged. These records are unencrypted and local to that directory. They cover this CLI's push, migrate, layout and restore paths. External edits, raw tool calls and earlier versions of the service have no retroactive history.

Restore targets a single existing rule on the original hub. It preserves today's name, enable setting and variable values. It refuses to apply a version that no longer validates or changes the saved logic or explicit coordinates. Review the reported layout adjustments. The native editor retains measured sizes, recomputes the height of edited notes and places cards that lack positions. A successful restore reports an `undo` path. Re-read current state after changes. Saving a rule may interrupt in-progress timers.

## Rebind a replacement device

```console
mijia rules migrate OLD_DID NEW_DID morning evening --dir rules
mijia rules migrate OLD_DID NEW_DID morning evening --dir rules --execute --plan DIGEST_FROM_PREVIEW
```

Omit the rule IDs to discover all references, including disabled automations. This skips names ending in BAK or 备份 and lists their IDs in `skippedBackups`. To include one, supply its ID explicitly. Discovery stops when any rule was unreadable. Supply an explicit subset to restrict the migration. Every selected rule must reference the old device. Migration edits device bindings, keeps card IDs and wiring, and appends a note. For rich text that the editor cannot safely extend, migration records its change in a separate note. Device and variable validation runs on the service before the first write.

Matching uses the original address on the same model. On a new model the service, feature and value domain must match uniquely. Actions and events also need compatible argument definitions. A deleted device requires a matching model URN. Use `--map ports.json` to disambiguate repeated compatible endpoints. Property keys use `SIID/PIID`, event keys use `SIID/eEIID` and actions use `SIID/aAIID`.

```json
{"2/1":{"siid":5,"piid":1},"3/e1":{"siid":4,"eiid":2}}
```

For a standard light brightness property with integer percentage ranges, a static level is mapped proportionally and rounded to the nearest target step. For example, 51 on a 1–101 range becomes 125 on a 0–250 range with step 5. Review each conversion under `brightnessConversions`. Dynamic variable bindings, unrecognized units and unrelated range, enum or input type changes cannot be converted automatically. Unknown map entries stop the plan.

## Copy an automation to a different room

```console
mijia rules template morning morning.template.json
mijia rules copy morning.template.json study.bindings.json "Study morning"
mijia rules copy morning.template.json study.bindings.json "Study morning" --execute --plan DIGEST_FROM_PREVIEW
```

Export creates a new file without overwriting anything. Device IDs, node IDs, title, original note text and variable names are removed. Free text and location coordinates become typed slots. Operators, ordinary numeric constants, schedules, model fingerprints, capability hints and wiring remain visible. Review the file before sharing. Unsupported cards, opaque property extensions and ambiguous wires stop export.

Use the export result to fill the slots. Run `mijia rules suggest morning.template.json 书房` for candidates, then save its `bindings` object after filling in the unresolved slots. Supply only the keys this template requires, with no extra bindings. Devices accept exact IDs or unique names such as `书房/台灯`. Every source variable, including each global reference, becomes a new local variable initialized with the supplied value. Review that change when copying an automation that used shared state. An optional note can replace the generic reminder.

```json
{
  "devices": {"D1":"书房/台灯"},
  "variables": {"V1":0},
  "values": {"T1":"早上好"},
  "note":"书房晨间照明，启用前核对时间和灯光。"
}
```

The preview ID for a copy is temporary. A successful copy returns the actual graph ID after readback. Copies start disabled. Review the resulting rule before enabling it. Running a copy twice can create two rules.

## Simulate proposed edits before writing

For a migration or copy preview, `--export DIR` creates a new directory containing candidate graphs. Each graph must reproduce the service preview's content and layout revisions. These files include real device references and may contain private text. Keep them local and separate from portable templates.

```console
mijia rules migrate OLD_DID NEW_DID morning --export trial
mijia rules compare morning trial/candidate-morning.json events.json
mijia rules copy morning.template.json study.bindings.json "Study morning" --export trial-copy
```

Use a candidate path from `exported` with `rules simulate` or `rules compare`. For execution, omit `--export` and use the reviewed digest. The tool checks the same inputs again.

## Repair crowded regions

```console
mijia rules layout morning --dir rules
mijia rules layout morning --dir rules --execute --plan DIGEST_FROM_PREVIEW
```

The planner pins positioned notes and unaffected regions. It tries filling missing positions and moving cards involved in overlaps, obstructed edges or crossed components. It proposes a patch only when the measured geometry improves without worsening any tracked count. Wire paths are estimates. The CLI checks unchanged rule logic and confirms the saved layout revision by reading the graph back.

Restore, migrate, copy and layout default to a read-only preview. Inspect the proposed bindings, warnings and layout before using the returned `plan` value. Execution repeats the preview and requires the same verified hub and proposed edit. A digest identifies a reviewed plan. It is neither a lock nor a one-use reservation.
