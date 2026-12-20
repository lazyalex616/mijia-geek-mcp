# Local climate automation

The NAS can map a Geek Edition card, a local event or a combination of measured properties to a named VRF preset. A preset can address several bound indoor units. This bridge does not add native indoor-unit cards to Xiaomi's editor. A missing Geek session suspends card triggers. A missing MIPS session suspends MIPS conditions and events. An AC-only condition uses just the native VRF route.

## Start with a read-only policy

Mount a private regular file (0400 or 0600 on Unix, 64 KiB maximum) and set `MIJIA_AUTOMATION_FILE` to its absolute path in the server. Omit the setting to disable the worker. The worker reads the file at startup and on each poll. Keep the policy outside Git. Never put credentials inside this file. Back up the previous private file and Compose settings before deployment. The standard authenticated NAS server must already have the correct `MIJIA_TRUSTED_HUB_DID` and native VRF binding.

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

An empty rule list in preview mode periodically checks readiness. `mijia automation status --json` shows preset readiness. This checks the target, fault status and grants. The full mode-conflict and readback checks run when a rule actually triggers. Use up to 24 named presets with up to 20 unique device/property steps each. Switch incompatible units off first and set the mode, temperature and fan before powering on. Only whole temperatures from 16 to 32 °C, power booleans, mode 0–3 (cool, heat, fan, dry) and fan 0–3 (auto, low, medium, high) are writable.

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

A timestamp observed on startup, after reconnect, on a disabled graph or outside the window cannot trigger execution. Each new eligible timestamp is consumed once. Only the most recent value of each variable is sampled. The NAS checks the graph enable flag, timestamp, exact session and trusted hub again before dispatch. A disabled, missing or uninitialized trigger stays inactive. In execution mode optional feedback writes 1 for a confirmed plan or -1 for a plan that could not be confirmed. A newer request supersedes earlier feedback. Failed feedback is never retried.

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

## Parameterized requests

For one-room control use a rule whose preset binds one unit and all allowed fields.
The preset is an allowlist. The graph supplies only explicitly mapped numeric
properties. Omitting an input does not reuse a preset default. Each variable
must be unique in the graph and distinct from the feedback variables.

```json
{
  "id":"requestStudy",
  "preset":"studyCool",
  "trigger":{
    "graph":"<verified graph ID>",
    "variable":"requestAt",
    "feedback":"result",
    "feedback_request":"resultAt",
    "parameters":{"power":"acPower","mode":"acMode","temperature":"acTemp","fan":"acFan"},
    "max_age_seconds":60
  },
  "cooldown_seconds":60
}
```

Use graph-local number variables. Before each request, clear the request timestamp
to zero and reset each input to -1 (ignored). Set the desired inputs and write
`now()` to requestAt last. Wait for a matching resultAt before preparing another
request. A new timestamp is both the request identifier and freshness check. Keep
the gateway and NAS clocks synchronized. The worker checks that the marker and
the selected values remain unchanged before dispatch. Variable assignment is not
an atomic multi-field transaction. Never edit a submitted request in place.

Power accepts 0 or 1. A stop must be the sole selected property. Modes are 0–3
and fan speeds 0–3 in the order above. Whole setpoints from 16 to 32 °C are
allowed. Execution orders mode, temperature, fan and then power. A temperature-only
request never adds a power command. Identical settings may be confirmed without
sending an actual write. Dynamic requests are subject to the same address,
permission, system mode, conflict and readback checks as fixed presets.

In execution mode, result 1 indicates confirmation and -1 indicates refusal or
uncertainty. The optional resultAt field is written last. A missing or stale
receipt is not proof of either outcome. Read `mijia automation explain requestStudy`
and the live state. Never resend an uncertain request. Preview never writes feedback.

## Comfort and thermometer bindings

Optional policy fields for an explicitly paired thermometer and one thermostat zone:

```json
{
  "thermometers":[{"device":"Study AC","sensor":{"did":"<verified thermometer DID>","siid":3,"piid":1001}}],
  "comfort":[{
    "device":"Study AC",
    "deviceKey":"<32-character local device key>",
    "sensor":{"did":"<verified thermometer DID>","siid":3,"piid":1001},
    "mode":0,"target":26,"hysteresis":1.0,
    "min_on_seconds":600,"min_off_seconds":600,"enabled":false
  }]
}
```

Replace all addresses with verified temperature properties in Celsius. Always
verify the real instrument and its model, units and physical placement. Explicit
bindings override ambiguous room labels. Merely declaring a thermometer enables
no writes. Both enabled=true and policy mode execute are needed for autonomous
comfort control. No fan or louver command is added. For cooling, a room reaching
target plus hysteresis can start cooling and target minus hysteresis can stop
it. Heating (mode 1) reverses the comparison. A running unit in another mode is
left untouched. Each transition must meet the minimum observed on or off time
(300–86400 s). Hysteresis is 0.5–5 °C. Missing sensor samples, startup or a
polling gap restart observation. Only an explicitly bound MIPS property fresh
from the local gateway can drive these decisions. A gateway reading does not
prove that the thermometer has produced a new physical sample.

## Operation, verification and recovery

1. Run `mijia automation lint FILE` for static private policy validation. Read
   `mijia automation lint` after installation for the active inventory. No private
   credentials belong in the policy or in simulation input. Preview first and
   check `mijia automation status --json`. Recent status covers 32 transitions.
   Execution requires at least one rule or enabled comfort zone. Up to 24
   ordinary rules and 16 thermostat zones share a 32-condition budget. Poll
   every 3–60 s. Pulse age must be at least the poll period and at most 300 s.
   Rule cooldown and manual hold are 60–86400 s.
2. Mount the policy's containing directory read-only into the service. Only
   after approval, atomically replace the private file on the host with a
   validated copy. Keep a private rollback copy. Changed files prime fresh
   baselines and old markers do not run. Invalid policy stops new dispatches.
   A companion file with suffix `.paused` suspends all new actions. Do not
   rely on this interrupting an operation already in progress.
3. The latest fresh request targeting an indoor unit takes priority. A direct
   graph stop wins a timestamp tie, otherwise equal-priority requests are
   rejected. Independent rooms are evaluated before serial execution and
   rechecked before dispatch. An ambiguous or incomplete plan quarantines
   the units involved. Other rooms can continue. Late, busy, superseded and
   stale inputs are dropped. The worker does not replay them.
4. Manual priority is local to each addressed unit. A missing sample does not
   mean a user changed a setting. A confirmed automation readback updates the
   comparison baseline. An explicit graph stop is allowed during a manual
   hold or cooldown. Inactive marker-only policies can reuse an observation
   for up to a minute while idle. Dispatch always requires fresh data.
5. Per-rule and per-unit commands preview by default. Examples are
   `mijia automation pause rule requestStudy` and
   `mijia automation resume device "Study AC"`. Add `--execute` only to commit
   an authorized change. A pause takes effect on subsequent evaluations.
   Inspect any `blocked` status with `mijia automation explain`. Only after
   reviewing actual settings, request `mijia automation acknowledge device "Study AC"`
   with explicit execution. This rechecks the device and clears isolation. It
   never repeats the original mutation.
6. Keep the private state volume. The bounded automation journal belongs to
   the verified hub. It persists 256 transitions, consumed cooldowns, detected
   manual holds, per-target pauses and pending review. The service records
   affected units before a dispatch. Following interruption, inspect those
   targets before acknowledging. A policy change, restart or resume never
   resumes an old request.

## Isolated simulation

`mijia automation simulate FILE` evaluates one frame or up to 1000 increasing
frames against a copy of the loaded policy. It does not dispatch a control,
write feedback or create a new live connection. It simulates arbitration and
cooldown decisions, not physical air conditioning or gateway permissions.
A single frame establishes a baseline. Include at least two for a pulse.

```json
{
  "frames":[
    {"at":1000,"ac":[{"name":"Study AC","power":false,"mode":0,"fan":1,"temperature":25,"fault":0,"roomTemperature":28}]},
    {"at":16000,"ac":[{"name":"Study AC","power":false,"mode":0,"fan":1,"temperature":25,"fault":0,"roomTemperature":28}],
     "sensors":[{"did":"<verified thermometer DID>","siid":3,"piid":1001,"value":28}],
     "markers":{"requestStudy":15000},
     "parameters":{"requestStudy":{"power":-1,"temperature":26,"mode":-1,"fan":-1}}}
  ]
}
```
