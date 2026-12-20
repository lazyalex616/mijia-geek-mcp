# Local climate automation

The NAS can map a Geek Edition card, a local event or a combination of measured properties to a named VRF preset. A preset can address several bound indoor units. This bridge does not add native indoor-unit cards to Xiaomi's editor. A missing Geek session suspends card triggers. A missing MIPS session suspends MIPS conditions and events. An AC-only condition uses just the native VRF route.

## Start with a read-only policy

Mount a private regular file (0400 or 0600 on Unix, 64 KiB maximum) and set `MIJIA_AUTOMATION_FILE` to its absolute path in the server. Omit the setting to disable the worker. The server reads the file at startup. Keep the policy outside Git. Never put credentials inside this file. Back up the previous private file and Compose settings before deployment. The standard authenticated NAS server must already have the correct `MIJIA_TRUSTED_HUB_DID` and native VRF binding.

Only replace placeholders with verified private values. Copy the **full** device name and, for execution, the matching `deviceKey` from `mijia ac --json`. The key is a hub-specific reference to a single child. Each target retains its own local grants. In preview mode keys can be omitted. The following example is inert.

```json
{
  "hub_did": "<trusted physical hub DID>",
  "mode": "preview",
  "poll_seconds": 15,
  "manual_seconds": 900,
  "presets": [
    {
      "id": "studyCool",
      "steps": [
        {"device":"Study AC", "property":"mode", "value":0},
        {"device":"Study AC", "property":"temperature", "value":26},
        {"device":"Study AC", "property":"fan", "value":1},
        {"device":"Study AC", "property":"power", "value":true}
      ]
    }
  ],
  "rules": []
}
```

An empty rule list in preview mode performs a one-time local readiness check after a complete read. `mijia automation status --json` shows preset readiness. This checks the target, fault status and grants. The full mode-conflict and readback checks run when a rule actually triggers. Use up to 24 named presets with up to 20 unique device/property steps each. Switch incompatible units off first and set the mode, temperature and fan before powering on. Only whole temperatures from 16 to 32 °C, power booleans, mode 0–3 (cool, heat, fan, dry) and fan 0–3 (auto, low, medium, high) are writable.

## Connect a Geek Edition card

In an explicitly approved rule, create a graph-local numeric variable such as `acRequestedAt` with initial value zero. In the editor use the desired condition cards and a variable assignment card to write the current Unix timestamp in **milliseconds**. Use the rule's exact ID. No global variable, arbitrary operation name or device supplied by the graph is accepted. Add a separate numeric `acResult` variable only if feedback is wanted. Do not connect feedback to another request card. Check that the graph is enabled and the observed variable actually changes to a fresh timestamp.

Add a rule to the private `rules` array.

```json
{
  "id":"studyButton",
  "preset":"studyCool",
  "trigger":{
    "graph":"<verified graph ID>",
    "variable":"acRequestedAt",
    "max_age_seconds":60,
    "feedback":"acResult"
  },
  "cooldown_seconds":600
}
```

A timestamp observed on startup, after reconnect, on a disabled graph or outside the window cannot trigger execution. Each new eligible timestamp is consumed once. Only the most recent value is sampled. The NAS checks the graph enable flag, timestamp, exact session and trusted hub again before dispatch. A disabled, missing or uninitialized trigger stays inactive. In execution mode optional feedback writes 1 for a confirmed plan or -1 for a plan that could not be confirmed. A newer request supersedes earlier feedback. Failed feedback is never retried.

## Use native signals and measurements

A local event may replace the entire `trigger` field. Verify the device, service and event number with `mijia events --json` on actual hardware. Only the event address participates. An event with different button semantics encoded solely in its arguments is unsuitable.

```json
{
  "id":"localButton",
  "preset":"studyCool",
  "signal":{"did":"<verified button DID>","siid":2,"eiid":1,"max_age_seconds":60}
}
```

The first page, a cursor gap, a changed session, discontinuous IDs and an overflowing page cannot trigger an action. Several matching events during one poll become a single pulse. The timestamp is the local receipt time.

A sensor rule can run independently or qualify a card or event. Replace the example property coordinates with addresses verified for that device. The `subtract_room` example compares an external thermometer to the indoor unit's measured temperature, in matching units.

```json
{
  "id":"temperatureDifference",
  "preset":"studyCool",
  "conditions":[
    {"sensor":{"did":"<verified thermometer DID>","siid":2,"piid":1},"op":"gt","value":28},
    {"sensor":{"did":"<verified thermometer DID>","siid":2,"piid":1},"subtract_room":"Study AC","op":"ge","value":2},
    {"device":"Study AC","property":"power","op":"eq","value":false}
  ],
  "duration_seconds":300,
  "cooldown_seconds":900
}
```

All conditions must pass. Numeric comparisons support `eq`, `lt`, `le`, `gt` and `ge`. Booleans support `eq`. AC conditions also accept `roomTemperature` and `fault`. Without a pulse, the NAS must observe a false-to-true transition, then sustained successful samples. With a pulse, the conditions must already satisfy the duration when the pulse arrives. A missing, stale or failed sample resets the observation period. Values come from fresh local requests. Battery devices may still report their last measurement through the gateway.

## Enable, verify and roll back

1. Run in preview first. Check `mijia automation status --json` for the rule status and the most recent 32 transitions. Preview makes no device or variable writes. Names, bindings and policy changes belong in the private deployment.
2. Only with explicit authorization for the selected devices and graph, add the exact `deviceKey` to **each** step, set `mode` to `execute` and reload the installation. Execution requires at least one rule. The maximum is 24 rules and 32 total conditions. Poll every 3–60 seconds. Pulse age must be at least the poll period and at most 300 seconds. Rule cooldown and manual hold are each 60–86400 seconds.
3. An explicit CLI control request suppresses automation for the manual hold. Observed setting changes also suppress rules targeting that unit, including newly observed automatic changes. Missed, busy, suppressed and expired pulses are discarded. The first eligible execution takes priority in policy order per observation cycle. Each step checks its observed starting value. A compound plan can partially apply.
4. For a temporary pause, make an empty companion file whose name is the policy path with `.paused` appended. Mount the containing private directory to make the flag visible to the container. Check for `paused:true` in status after a polling interval. A pause prevents new dispatches on subsequent cycles. An operation already in progress is allowed to finish. Removing the flag starts fresh baselines and skips old pulses.
5. Treat `blocked:true` as a request for inspection. Read the live units, optional feedback and recent status. Never replay an unknown write. Restore preview or remove the policy binding and restart the service using the previous settings. The history of rule evaluations, holds and cooldowns is process-local. A restart begins with new baselines and does not resume a pending action.
