# Optional BLE receiver

This standalone diagnostic has no HA runtime or Xiaomi cloud dependency.
It never starts from the Rust server. Import its JSON only as a diagnostic.
A file can be modified or replayed. It is not an authenticated automation trigger.

* Run `python -IB deploy/ble/receiver.py --self-test` and
  `python -IB deploy/ble/test_receiver.py` without radio hardware or additional packages.
  The test scanner and parser are synthetic. An offline pass says nothing about
  firmware, key acceptance, signal coverage or packet availability.
* For pre-decoded authorized input, pass a single UTF-8 JSON array to
  `python -IB deploy/ble/receiver.py --policy ABSOLUTE_FILE --stdin`. Each row has only
  device, property, value, observedAt (Unix milliseconds, no older than 300 seconds).
  Stdin is not a hardware measurement by this process. Never include keys in the array.
* Optional radio operation uses Python 3.12+, [xiaomi-ble](https://pypi.org/project/xiaomi-ble/)
  and [Bleak](https://bleak.readthedocs.io/en/stable/api/scanner.html) in a dedicated environment.
  The Xiaomi library uses a stand-alone Bluetooth data type from home-assistant-bluetooth.
  It does not access a Home Assistant instance, configuration or account. Windows also
  needs pywin32 for file owner and ACL checks in either private mode.
* Only with a locally authorized receiver, run
  `python -IB deploy/ble/receiver.py --policy ABSOLUTE_FILE --keys ABSOLUTE_KEY_FILE --listen 30`.
  Scanning is passive, limited to 1–180 seconds, requires an existing Linux BlueZ
  controller with passive monitoring or Windows WinRT. There is no active fallback.
  No pair, connect, firmware or account operation is provided. No payloads,
  hardware addresses, pairing keys or exception strings are included in JSON.
  This hardware path needs separate on-site validation with the installed library versions.

## Private allowlist

Both files must be ordinary, owner-only files in a controlled private directory
with absolute paths. Unix mode 0400/0600, Windows ACL restricted to current owner,
SYSTEM and local administrators. No links. Keep them outside Git. Only radio mode
reads the second file, which must map every allowlisted device alias to its own
already authorized 16-byte bindkey represented in hex. Use local aliases free of
credentials and address fragments. Never repurpose HA account files.

Example policy for a synthetic address:

```json
{"sensors":[{"device":"study","address":"02:00:00:00:00:01","model":"MJWSD05MMC"}]}
```

Current candidate model names follow the [Xiaomi BLE model table](https://github.com/Bluetooth-Devices/xiaomi-ble/blob/main/src/xiaomi_ble/devices.py).
MJWSD05MMC reports temperature in Celsius and humidity in percent. MCCGQ02HL
contact true means open. RTCGQ02LM motion true means a motion event. Lack of a
motion event cannot establish absence. Battery is optional. The receiver only
accepts the model configured for each address and requires library-verified
packets. Unverified broadcasts are ignored. Test a single sensor first.

The output identifies version 1, source local_ble, mode, hardware, complete,
generatedAt and items. Only the latest value per device and field is retained.
Exit status 0 means all expected fields appeared for the configured sensors,
2 means incomplete observation, 1 means an error. Neither completion nor
a verified broadcast proves that an imported document remains trustworthy.
