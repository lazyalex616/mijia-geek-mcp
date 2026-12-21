# Local energy estimates and household inventory

## Estimate from rated power

Use `mijia energy` or `mijia energy analyze JOURNAL` for actual power or cumulative energy measurements. A separately selected appliance with a known rated wattage can also have a rough runtime estimate. This estimate does not enter the meter totals or cost calculations.

```sh
mijia journal export --days 7 --out week.json
mijia energy estimate week.json ratings.json
```

The second command reads only local files. Keep both files private. Copy the exact `hubKey` from the journal. Use each relay's device ID and numeric service and property IDs from the device card. Supply the appliance's actual rated input watts from its label. The following values are synthetic.

```json
{
  "hubKey": "0000000000000000000000000000000000000000000000000000000000000000",
  "devices": [
    {"did":"fixture-light","siid":2,"piid":1,"ratedWatts":18},
    {"did":"fixture-fan","siid":3,"piid":1,"ratedWatts":40}
  ]
}
```

Use 1–128 unique channels. Each rating must be positive and at most 100000 W. The command checks the journal's declared origin and hub, then considers only boolean `on` observations at the exact channel. It ignores brightness, action records, switch commands and meter readings. The files are operator-supplied evidence, so verify their source before use. Re-export older journals that do not have a hub key.

The earlier of two adjacent readings establishes the assumed switch state until the later reading, up to a ten-minute separation. Longer intervals, uncertain values, conflicting simultaneous samples and intervals spanning a relevant gap are excluded. If the journal records a gap without its timestamp, the estimate is unavailable. A gap limited to log or button signals does not invalidate relay samples. The algorithm never extends an observation beyond the final sample or before the first one.

Read `estimatedKwh`, `estimatedOnMs`, `coveredMs`, `coveragePercent`, `unobservedMs` and `skippedIntervals` for each channel. Null indicates no bounded observation interval. A measured off interval contributes zero estimated energy. The result assumes a constant load while on. Dimming, standby draw, variable-speed appliances and intermittent compressor operation can make that assumption inaccurate. Never add the estimate to metered energy or use it for billing.

## Compare one named household

Configure [one private profile per home](access.md). Select it for the current process with `MIJIA_HOME`. Explicit URL or bearer overrides conflict with named profiles. The profile needs permission to list all devices and room totals for the selected household. Use a private folder for each home.

```sh
MIJIA_HOME=house-a mijia homes snapshot /private/house-a/before.json
MIJIA_HOME=house-a mijia homes diff /private/house-a/before.json
MIJIA_HOME=house-a mijia homes diff /private/house-a/before.json --out /private/house-a/after.json
```

In PowerShell 7 select the same profile with `$env:MIJIA_HOME = 'house-a'` before the command. Use `mijia access homes` to inspect the existing profile labels without showing credentials.

Each invocation checks the connected hub identity before and after reading, forces a fresh inventory, and compares aggregate room counts against the room API. A missing profile, mismatched home label, other hub, duplicate device, incomplete roster or inconsistent room view stops the operation. No gateway writes, rules, credentials or property values are involved.

Snapshots keep the home label, hub key, capture time, room totals and device headers. The local checksum catches accidental edits. Keep the original private file because anyone able to edit it can also replace the checksum. The comparison reports devices added, removed or changed by ID, including room moves, names, model, category and online state. A removed row means it was absent from this inventory. The optional output writes a new private snapshot only when the destination is unused. The baseline remains available for later comparisons.
