# Rule files, local history and room templates

Use a 1.0 server for reviewed text operations and a 0.9 or newer server for legacy commands with the existing verified hub session. Work in a private local folder. Graphs can contain device IDs, schedules, notes and literal speech. Never commit the working directory, history, bindings or terminal output. No HA session or cloud property API is used by these commands.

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

## Review an exact text proposal with 1.0

```console
mijia rules push rules/morning.rule rules/evening.rule --dry-run --export trial
mijia rules compare morning trial/candidate-morning.json events.json
mijia rules compare evening trial/candidate-evening.json events.json
mijia rules push rules/morning.rule rules/evening.rule --plan DIGEST_FROM_EXPORT
mijia rules batch PATH_FROM_PUSH
mijia rules undo PATH_FROM_PUSH
mijia rules undo PATH_FROM_PUSH --execute --plan DIGEST_FROM_UNDO
```

Export uses the server's normal preview with includeCandidate=true. Each file must match both preview revisions. The plan binds the original files in order, including their headers, and the server's candidate fingerprints for the verified hub. The server checks expectedCandidate again inside the writer queue before any side effects. A changed device alias, new variable or layout can invalidate the plan. Export into a new private directory. Simulate every file with representative inputs before applying. A preview does not validate the requested outcomes, reserve the hub or perform a device action.

Text pushes and migrations write a private batch manifest beside the snapshots before dispatch. Preserve it and its .sent and .verified files. Each write is followed by a separate full graph read. Use the batch path to compare original, expected and current revisions. A changed graph or an unresolved request blocks grouped undo. A failed request may have been applied. Inspect the affected graph, then preview individual restores as needed. Never replay a batch to clear that warning. Grouped undo checks every candidate before submitting in reverse order. It skips untouched rules and already-original versions. It preserves variable definitions, current values and the effects of past device actions. If the hub changes during undo, stop at the first error and inspect the batch again.

## Daily archive and external changes

```console
mijia rules drift PRIVATE/day-20807/backup.json
mijia rules prune PRIVATE --keep-days 90 --max-mib 1024
mijia rules prune PRIVATE --keep-days 90 --max-mib 1024 --execute --plan REVIEWED_DIGEST
```

Drift compares a verified backup with a new temporary export from the same hub, including rule changes, variable definitions, card references and type mismatches. It cannot identify the editor. The backup excludes live values and backup rules. Use the actual day path from rules archive. Pruning checks hub identity, each index and every version file against its graph. Older days are selected first. The newest daily set is protected even if it exceeds the size budget. Unrecognized files inside daily directories block cleanup. Pruning does not remove ordinary working files or CLI batch history. An executed prune permanently removes the selected daily files, so inspect the exact list and maintain a separate recovery copy.

## Named snapshots and selective recovery in 1.1

Use one existing private directory per verified hub (0700 on Unix). Schedule the first command once a day with the existing account and service environment. It computes the Shanghai calendar day and rechecks every file on subsequent runs that day. A missing or damaged member stops the command. A new snapshot never replaces a prior name.

```console
mijia rules archive PRIVATE
mijia rules snapshot PRIVATE evening
mijia rules snapshot PRIVATE study --room Study
mijia rules snapshot PRIVATE lights --rule morning --rule evening
mijia rules snapshots PRIVATE
mijia rules verify PRIVATE
mijia rules changes PRIVATE/snap-evening PRIVATE/snap-study --room Study
mijia rules changes PRIVATE/snap-evening --device lampDID
mijia rules recover PRIVATE/snap-evening --rule morning
mijia rules recover PRIVATE/snap-evening --rule morning --execute --plan DIGEST
```

Names may contain letters, numbers, hyphens and underscores. Use the returned directory path for daily and named snapshots. Select one room, one exact device ID or repeated rule IDs. A room or device selects **whole rules**, including cross-room actions and their other device references. Inspect the affected devices before applying. The selection uses the saved roster. A room move can block room-based recovery. Named captures read a full stable export before retaining the selection, its referenced definitions and selected local scopes. All captures exclude BAK and 备份 rules, credentials and current variable values.

Two paths compare offline. One path compares against a fresh export. A limited snapshot only establishes what was captured. A missing entry outside the selection is not evidence of deletion. Recovery only updates existing non-backup graphs on the same hub. It never creates or removes rules, rolls back a variable definition or value, or changes today's enable flag or name. A missing dependency, differing referenced definition or changed device model blocks the selected operation. Preview again after any change. A plan covers the source, selection and live revisions and metadata. Each changed graph is archived before sending the first update. Each accepted update is read back. Changes are sequential. Saving a graph can restart its timers.

```console
mijia rules repair PRIVATE
mijia rules repair PRIVATE --execute --plan DIGEST
mijia rules reconcile BATCH
mijia rules reconcile BATCH --execute --plan DIGEST
mijia rules undo BATCH
```

Verification and repair run offline. Verification returns a nonzero exit code for an empty, damaged or mixed-hub archive. New indexes and backups carry independent SHA-256 checksums for accidental corruption. A valid backup can regenerate the index and versions. A valid index plus every verified graph version can regenerate the backup. Repair checks a staged copy and moves the original to a private `.quarantine-*` directory. Retain it until separately reviewed. If both copies are damaged, they disagree, or unrelated files are present, the originals stay untouched. Older 1.0 daily archives can be checked against their graph versions, but lack independent variable checksums and saved rooms. A checksum cannot establish authorship. Keep a separate trusted copy. Pruning only applies to daily directories.

Use reconcile only after the original writer has stopped. It checks current hub state and adds local evidence for exact original or expected revisions after repeated reads. It leaves unresolved variable side effects, metadata drift and intervening edits blocked. Readback cannot prove who caused a change. This command never resends a request, clears a server recovery journal or undoes a physical device action. Group undo requires its own reviewed plan.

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

Matching requires the same device class. A switch and an outlet cannot be interchanged even if both expose switch/on. Matching uses the original address on the same model when the channel is unique. On a new model the service, feature and value domain must match uniquely. The old and new channels must have a one-to-one mapping. If repeated channels exist on either device, identify each channel explicitly even for identical models. Actions and events also need compatible argument definitions. A deleted device requires a matching model URN. Use `--map ports.json` to disambiguate repeated compatible endpoints. Property keys use `SIID/PIID`, event keys use `SIID/eEIID` and actions use `SIID/aAIID`.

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

If the model has several channels with the same capability, supply a channels object in the bindings keyed by template card ID. For example, `"channels":{"n3":{"siid":3,"piid":1}}` binds the third template card to an explicitly selected property. Match the physical circuit first. Do not collapse multiple original ports into one. Legacy 0.9 templates without device class metadata require the same model fingerprint. Re-export on 1.0 to migrate across models.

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
