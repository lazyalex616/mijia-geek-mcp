# Optional Apple Home bridge

This separate Python process uses [HAP-python 6.0.1](https://pypi.org/project/HAP-python/6.0.1/) and the installed native CLI. It does not require Home Assistant. Pairing, mDNS and accessory compatibility still need an Apple controller and real LAN validation. The Rust service never starts this process automatically. It needs no external device account. The Apple controller and Siri can have their own connectivity requirements.

Use Python 3.11 or newer in a private virtual environment. Install `python -m pip install -r requirements.txt`. Run `python -IB test_bridge.py` from this directory. This exercises a real unpaired HAP listener on loopback port 0 with advertising disabled, plus simulated device, scene, thermostat and failure responses. No pairing PIN goes to the terminal.

## Configure

Choose an isolated local account and private persistent state directory, mode 0700 on Unix. Keep the JSON file owner-only (0600) with no symlinks. Select a dedicated credential through a [CLI profile](../../docs/access.md) or a protected service environment. Do not put credentials in arguments or this JSON. Use a read-only client by default. If a reviewed write grant requires a reason, set `MIJIA_CHANGE_REASON=manual` in the bridge process for manually operated controls. Replace all examples with verified service values. Read the stable hub identity using verified MCP status and VRF unit fingerprints using `mijia ac --json`.

```json
{
  "cli": "/usr/local/bin/mijia",
  "state": "/private/apple",
  "address": "192.168.1.10",
  "port": 51828,
  "hubKey": "0000000000000000000000000000000000000000000000000000000000000000",
  "bindings": [
    {"aid": 2, "kind":"temperature", "name":"Desk", "did":"fixture1", "model":"example.sensor", "port":"2/1"},
    {"aid": 3, "kind":"light", "name":"Reading lamp", "did":"fixture2", "model":"example.light", "port":"2/1"},
    {"aid": 4, "kind":"vrf", "name":"Study air", "unit":"Study", "deviceKey":"00000000000000000000000000000000"}
  ]
}
```

- Supports temperature, humidity, contact, occupancy, motion, switch, light power, brightness, white color temperature, outlet power, VRF thermostat and momentary scene switches. Explicit channels are pinned by hub, model, DID and numeric property. Use distinct AIDs from 2 through 65535 except 7. Retired IDs remain reserved. Unknown mappings, category drift and stale or cached readings fail closed.
- Provide explicit `active` and `inactive` values for binary sensors. Contact active means open. Check actual enum semantics first. The outlet in-use indicator follows the relay state and does not measure current.
- A writable actuator needs `"write":true` and explicit server permission. To create a momentary switch, add a scene binding such as `{"aid":5,"name":"Lights out","kind":"scene","write":true,"targets":[{"aid":3,"value":false}]}` after separately authorizing output 3. Only explicitly writable relay channels are eligible. A scene runs once as a preflighted local batch. A missing or partial receipt stops subsequent writes. Reconcile each channel and the pending.json marker privately before clearing it.
- VRF needs an unrestricted service policy with the relevant rights. It checks the pinned native unit, current value and receipt. Integer targets span 16–32 °C. Heat and cool modes are supported. Fan-only and dry report unavailable. The displayed state is the selected mode of the powered unit, not compressor activity. When off, an instruction to start in a different mode is refused. Change mode separately on the original control before trying again.

## Map existing local device cards

Save one `mijia card DID --json` result per private file on a trusted account. The mapping step runs offline. It cannot request a login, open the bridge, enable controls or change the input files. Use a copy of your existing configuration as the base. For a new bridge, start with the settings above and an empty bindings array. Review the selected hubKey first. A card may omit hub identity. Only combine cards from that one household.

```sh
python -IB map_cards.py /private/apple-base.json /private/lamp.json /private/bath.json
python -IB map_cards.py /private/apple-base.json /private/lamp.json /private/bath.json --out /private/proposed.json
python -IB bridge.py /private/proposed.json
```

The first invocation prints counts only. The second writes only to an unused absolute file in a private directory when there are new channels. The third starts the isolated HAP rehearsal. Existing binding entries and their write grants remain untouched. New channels always start read-only even if the service account can control a device. Enable an individual control only after checking the proposed physical channel, current authorization and name. Keep the previous configuration and pairing directory for rollback.

Each new AID is derived from hub, DID, model, port and role. The mapper skips existing channels, avoids reserved IDs from an available private channels.json and rejects conflicting identities. Keep the existing configuration and state together across upgrades. Reusing a retired AID for a different device is refused at startup. Legacy cards without a DID require an explicit wrapper like `{"did":"fixture","card":{...}}` containing the unchanged local card object. Names alone cannot bind devices. A changed optional light channel requires separate enrollment with a new AID.

The mapper uses readable properties of online models. It skips indicator LEDs and ambiguous ports. Binary sensor mappings require explicit known active and inactive labels. Never infer a contact or occupancy direction from the numeric order. VRF units, momentary scenes and ambiguous binary sensors still need manual bindings.

| Additional kind | Device evidence | Control limits |
| --- | --- | --- |
| bathLight, bathBlower, bathVentilation | topwit.bhf_light.rz01 with light/on or the exact ptc-bath-heater field | Individual on/off after a grant. Fans report power only. |
| bathHeating | Same bath appliance, ptc-bath-heater/heating | Shows the heating setting. An explicit grant allows **off only**. No verified hardware shutoff timer is available. |
| speakerMute, petQuiet | xiaomi.wifispeaker.oh2p speaker/mute or xiaomi.pet_waterer.70m2 no-disturb/no-disturb | Individual boolean control after a grant. |
| fan, heater | Corresponding device category and service with a readable boolean on property | Always read-only. No inferred target temperature or speed. |
| illuminance | Light, motion or presence sensor with an illumination property measured in lux | Read-only. Zero is displayed at the HAP minimum of 0.0001 lux. |

New model-specific switches cannot be used as indirect scene targets. The service must independently authorize the selected property. The bridge checks the exact preview, receipt and a new reading for each model-specific write. An unsupported class, wrong service, or changed model is unavailable. Actual pairing, Siri behavior and physical actuation require separate validation.

## Optional light controls

Read the verified device card with `mijia card DEVICE --json` and compare it to fresh local properties before adding the light. Use the actual power, brightness and white color temperature ports from **one** light service. Set the exact whole-number minimum, maximum and step of each optional channel. This synthetic example grants brightness only. The parent `write` switch controls power alone. Each optional channel defaults to read-only and still requires its own server-side permission.

```json
{
  "aid": 8, "kind": "light", "name": "Desk lamp",
  "did": "fixture8", "model": "example.light", "port": "2/1",
  "brightness": {"port": "2/2", "min": 1, "max": 100, "step": 1, "write": true},
  "colorTemperature": {"port": "2/3", "min": 2700, "max": 6500, "step": 100}
}
```

Omit optional fields the light or the local client cannot read. Keep a new AID for changed bindings. Changing only the write grants preserves the original identity. The bridge checks the model, service, property, native reading, unit and range each time. The supported brightness scale is 1–100 percent. White temperature supports integer lamp ranges within 2000–7142 K. Unknown units, a changed range or an unsupported device step make the channel unavailable. RGB and hue changes are unavailable.

Apple Home expresses white temperature in mired. The example spans 154–370 mired. Multiply the reciprocal by one million to convert to kelvin, then round to the nearest lamp step. A 300 mired request becomes 3300 K on this lamp. After verification the controller sees 303 mired. When the current device value already corresponds to the requested mired value the bridge skips the write.

The lamp must already be on to change brightness or temperature. Each control previews one exact property, sends it once, checks the native receipt and independently reads the device again. A lost response or changed value leaves the pending marker in place. Never retry a pending command automatically.

The momentary scene switch accepts only explicitly authorized power channels. Arbitrary Geek Edition triggers, named presets and rule variables are unavailable through this bridge. The existing Geek preset response omits the device, port and rule revision needed to pin the target across requests. Scoped clients also block that route. Do not switch to a wider credential to work around this.

## Validate, then pair

Run `python -IB bridge.py /private/config.json` for isolated startup validation with no LAN advertisement or CLI calls. To start explicitly run `python -IB bridge.py /private/config.json --serve` on the selected private IPv4 interface. On the first start, pair from the Apple Home app using the code in the private pairing.txt file. Do not share this file or the apple.state key store. Keep both files and channels.json together. Stop the process before changing configuration. The bridge polls local properties and marks missing or old data unavailable. The default scan interval is 30 seconds. Start with a single read-only sensor and verify its value against the real device before adding controls.
