# Optional Geek Edition fallback

This is an **explicit** fallback for a pinned central gateway with an active
Geek Edition session. It does not need an MIPS certificate, a working MIPS
connection or an HA adapter. An expired Geek session can still require online
authentication. Never start a second MQTT client or send a disconnected MIPS
write down this route. A Geek rule cannot guarantee that a manufacturer's
firmware has no internet dependency.

## Provisioning

1. Keep the existing trusted hub ID. Use one separate rule per binding.
   Check the target's exact DID, service, property or event and model in the
   verified inventory. The local versioned model cache must contain its
   specification. A cache miss disables that binding. No network lookup is
   attempted by the bridge.
2. Use these templates with each model's actual coordinates. Add a descriptive
   note. Create only the referenced rule-local variables as numbers with zero
   initial values. Never use global variables or other rules to write these
   slots. Leave preload off and do not connect any additional cards. Verify
   capabilities, structure and page layout, then pin the saved rule's ID and
   logic hash. Treat editing the rule as a new enrollment.
3. Create an absolute private policy file on the server and set
   `MIJIA_BRIDGE_FILE` to its mounted path. On Unix use mode 0400 or 0600.
   Keep the directory private and the container mount read-only. The service
   reads the policy for each operation. Bindings require distinct names, ports
   and graph IDs. The policy grants permission only for that exact Geek card
   path. It grants no raw RPC, VRF, action or MIPS permission.

The pure temperature rule and a read-only light use three cards.
Replace `DID` and `SIID/PIID` with the verified device and property address.

```text
readTrigger vchange $R.readReq > 0 -> readValue
readValue getvar DID SIID/PIID $R.readVal -> readDone
readDone vset $R.readAck = "{{$R.readReq}}"
```

A writable light requires the same three cards and exactly six more, below.
This example uses a boolean `light/on` property. Grant `writable` explicitly
in the private policy only after verifying the physical target.

```text
onTrigger vchange $R.onReq > 0 -> onSet
onSet set DID SIID/PIID = true -> onDone
onDone vset $R.onAck = "{{$R.onReq}}"
offTrigger vchange $R.offReq > 0 -> offSet
offSet set DID SIID/PIID = false -> offDone
offDone vset $R.offAck = "{{$R.offReq}}"
```

Use a separate event rule for a wireless button. Choose a single distinguishable
event that does not need arguments. The variable records the last event time,
so multiple button presses between queries can collapse into one observation.

```text
eventTrigger in DID SIID.eEIID -> eventDone
eventDone vset $R.eventAt = "now()"
```

Example policy with synthetic addresses, graph IDs and hashes:

```json
{
  "hub_did": "42",
  "bindings": [
    {"name":"desk","kind":"light","graph":"demo1","hash":"1111111111111111","did":"exampleLamp","siid":2,"piid":1,"writable":true},
    {"name":"room","kind":"temperature","graph":"demo2","hash":"2222222222222222","did":"exampleSensor","siid":3,"piid":1001},
    {"name":"button","kind":"event","graph":"demo3","hash":"3333333333333333","did":"exampleRemote","siid":3,"eiid":1012}
  ]
}
```

## Use and verification

```sh
mijia bridge status
mijia bridge status button
mijia bridge refresh room --dry-run
mijia bridge refresh room --execute
mijia bridge set desk on --dry-run
```

Status performs only reads. It shows the last sample and explicitly labels
values older than 30 seconds or future timestamps as stale. A successful
fresh query uses the NAS request time as a conservative timestamp. Events
use the rule's local clock. A preview validates the contract without
changing a variable. A refresh writes a dedicated read request variable,
so it requires an explicit execute flag and the control endpoint. The
read-only MCP profile cannot initiate refreshes or switch lights.

An authorized light write first refreshes through the same rule. If the
state already matches, the result is `unchanged` and neither light command
variable is written. Otherwise only the selected on or off request is
pulsed. An acknowledgement must match the NAS timestamp and the active
session. The operation then separately requests a new property reading
and checks the hardware's reported state. A receipt alone is insufficient.
The service checks the graph's enabled state and revisions under the shared
writer lock, but edits from other clients are outside that lock. Do not edit
bridge rules during a request.

Each request must produce a **false-to-true** transition of the local
`> 0` card. Successive positive values alone may not trigger the card.
Before a new explicitly requested operation, a previously acknowledged
request is deasserted with zero. The bridge checks both the request and
acknowledgement, waits 150 ms and checks again. The request must stay at
zero and the previous acknowledgement must remain unchanged. Only then
can the bridge set a new timestamp, strictly newer than the old receipt.
An interrupted cycle with a zero request and a nonzero acknowledgement
is a reset state. No cached value is reported as fresh in that state.
Recovery never replays the previous pulse.

A `mismatch` or `uncertain` result requires inspection. No command is
automatically retried, reversed, or sent over another route. A pending
positive request with an unmatched acknowledgement blocks another pulse.
Inspect the matching graph, variables and actual device. After confirming
that a failed read has settled, an operator may explicitly clear the
**read request only**. The reset uses the same enrolled identity, graph
revision and exact wiring checks as the request. First preview the reset.

```sh
mijia bridge reset room --dry-run
mijia bridge reset room --execute
mijia bridge status room
```

Reset sets only `readReq` to zero. It preserves `readAck` and all command
slots. It cannot serve as a sample or an acknowledgement. A later refresh
is a separate explicit request. A control request missing its receipt
cannot be cleared this way. Never edit acknowledgement values to simulate
success. If needed, disable the affected rule, preserve its state for
review and re-enroll separately.
For rollback remove the optional policy setting and mount, then restore
the prior image. Keep previously active rules and the credential mounts
unchanged. Review any new bridge rule before retiring it.
## Additional port templates in 0.9

Use `mijia bridge template KIND DEVICE SIID IID` with a verified local model. The result contains a rule body, required variables and a deliberately incomplete policy entry. No graph is created, device command sent or permission granted. An event uses EIId. Other kinds use PIId.

- light, switch and mute accept `--writable` for their corresponding boolean properties. Verify each wall channel separately. A socket does not inherit a switch permission.
- brightness, color_temperature and volume accept `--levels HIGH LOW`, for example `mijia bridge template brightness Desk 2 2 --levels 60 15`. Both literals must match the model range and step. Volume is bounded to 40. The two existing request and acknowledgement pairs select only these two constants. The private policy keeps the ordered pair in levels. Clients use `mijia bridge set NAME 15` to preview the lower level. A boolean command does not authorize an arbitrary number.
- temperature, humidity, battery, contact, motion and occupancy are read-only. An event template records a timestamp. Check enum meanings on the actual model. Do not infer occupancy from a stale contact, or treat missing events as proof of inactivity.

Confirm the graph ID, hash and all ports before provisioning. Inspect with `bridge status`. Review any drift before making changes. Never send a second control because the first route timed out.
