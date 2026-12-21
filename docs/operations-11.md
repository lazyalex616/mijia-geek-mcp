# Local operations in 1.1

The agent and CLI use the existing verified hub. The full/lite MCP catalogs remain at 47/8. Upgrade the service before using the new commands. See [rule recovery](rule-workflow.md), [long observation](simulation.md), [energy and homes](energy-homes.md), [grants](access.md) and [maintenance](../deploy/maintenance/README.md). Preserve the state volume, signed hub identity, renewal provider, fallback policy, VRF and camera mounts. Release verification uses an Ed25519 signature on each checksum. Keep the archive, .sha256 and .sha256.sig together.

## Identify a repeated operation

```sh
mijia status
mijia version
mijia rules checkup --days 1 --out check.json
mijia rules timeline "Bedroom/Lamp" --days 1
mijia card "Bedroom/Lamp" --live
mijia ac review --days 1
```

A timeline associates an observed transition with an enabled output card only if the current graph addresses the same property and value and its receipt is between ten seconds before and two seconds after that observation. The hub may deliver late reports, a physical switch may intervene, and graph versions can change. Treat unmatched reports as unattributed, including those near manual activity. A recent room presence reading is only a hint. Review the original graph, nearby actions and other sensors before changing a rule. The compact output bounds the number of transitions. Use journal export to inspect the source rows.

Checkup joins graph and variable validation, overlapping targets and loops, duplicate logic, disconnected signal ports, repeated action receipts, power cycling and the enabled rules that lacked log evidence. Review known intentional conflicts with the same --ignore file used by rules audit. Gaps, retention and truncation are part of the result. A single query can return up to 60000 sample rows and 40000 event rows. For longer periods, use the incremental observation task.

## Scene files and groups

```sh
mijia scene inventory exports.json
mijia scene import exports.json local.json --home 1 --id 2
mijia scene run local.json --dry-run
mijia group add study fixture
mijia group add study fixture --execute --plan REVIEWED_DIGEST
```

Inventory accepts an array, a scenes object, or a single entry. A cache record can contain a raw_data object. Supply a scene_id (or id) and home_id. Verify the selected export home corresponds to your current hub. There is no account lookup or automatic cross-household mapping. An export with only names and IDs remains unresolved. Supported action lists use actions or action_list, with numeric device properties, actions or bounded delays as in [1.0](operations-10.md). MIoT method envelopes accept set_properties with one property in params, or action with an action object in params. Unsupported conditions, multi-property simultaneous calls and opaque vendor steps block the entire conversion. The selected plan must pass local preflight before a new file is written. No device command is dispatched. Groups support add/remove for existing static groups. The write rechecks the hub and complete previous membership under the preferences lock.

## Fallback coverage

`mijia bridge enroll SENSOR LABEL RECEIPT` proposes a separate hub rule with a Chinese note and an acknowledged chain of reads of the same device. An explicit --execute --plan DIGEST creates the approved rule only. Keep the .intent file. After success inspect the returned binding and pins before adding it to the private deployment policy. Never retry an uncertain operation or overwrite another binding. No actuation rights are granted. The combined chain may fail if a device does not publish every referenced property locally. Probe with an approved bridge refresh only after checking availability. An unconfirmed request is not a reason to resend it. A fresh active read and static graph validation are separate checks.

## VRF coordination

The optional fields below belong to individual private comfort entries. Missing options keep prior behavior. They do not activate a disabled controller. Test a separate preview configuration first. Never expose binding data in public files.

```json
{
  "night":{"start_minute":1320,"end_minute":420,"target":27,"fan":1},
  "occupancy":{"did":"sensor","siid":2,"piid":1},
  "adaptive":true,
  "coordinate":true
}
```

Night follows UTC+08. Target and fan settings are applied on eligible starts, preserving the manual hold and the minimum cycle. The optional occupancy input must be an independently verified Boolean or a 1-present, 0-absent signal. Unavailable or unrecognized occupancy prevents automatic starts without forcing a shutoff. Adaptive hysteresis widens the band by at most 1°C in response to an observed change over three to ten minutes. Coordination defers competing starts and blocks opposing active modes or incomplete information. Review all controller entries together. The thermal response estimate uses measured, sufficiently long segments. It is not electrical efficiency.

Optional [Bluetooth reception](../deploy/ble/README.md), [Apple Home](../deploy/apple/README.md), [camera diagnostics](lan.md) and [local event forwarding](../deploy/events/README.md) have separate trust and installation requirements. No new account login, pairing or device permission is implied.
