# Opt-in Yeelight LAN pilot

This standalone CLI is for one explicitly enrolled Yeelight Wi-Fi light at a
time. No background discovery or multicast is enabled. The server, HA, the
Geek account, the central gateway certificate and a cloud token are not used.
The operator must already have a verified local device identity and LAN control
enabled on a compatible lamp.

Follow the [vendor protocol](https://www.yeelight.com/download/Yeelight_Inter-Operation_Spec.pdf)
for device IDs, model names and commands. The vendor documents multicast
discovery. This client only addresses the selected private IPv4 address by
unicast UDP on port 1982. Some firmware may not answer unicast or may lack a
LAN switch entirely. In those cases it fails closed. It does not issue a scan,
fall back to a different protocol, or claim all models are supported.

## Enrollment

Set `MIJIA_LAN_FILE` to the absolute path of a protected local JSON file.
On Unix use directory mode 0700 and file mode 0600 or 0400. On Windows keep
it in a user-private profile directory. The following fields are illustrative
and the placeholders must be replaced from a verified device record.

```json
{
  "lights": [
    {
      "name": "Desk",
      "host": "<reserved private IPv4 address>",
      "id": "<0x followed by exactly 16 hex digits>",
      "model": "<exact Yeelight LAN model>",
      "control": false
    }
  ]
}
```

Use a DHCP reservation and a trusted network. The UDP identity and TCP
readbacks are consistency checks on a plaintext LAN protocol. They cannot
authenticate a hostile peer. No address, port, device ID, custom operation,
key or URL is accepted from the command line. Use exact unique names.
Changing an address, device or model requires reviewing the private binding.

## Use

1. `mijia lan list --json` reads local labels, models and grants only.
2. `mijia lan check Desk --json` verifies the sender, advertised location,
   device ID, exact model, supported commands and a fresh TCP power read.
3. If local writes have been separately authorized, change only the matching
   private entry to `"control": true`. Preview with
   `mijia lan set Desk on --dry-run`.
4. Only for an explicitly requested change use `mijia lan set Desk on --execute`
   or `off`. A matching state is skipped. A successful change requires an exact
   result acknowledgement and independent power read. Unconfirmed writes
   return an incomplete result and nonzero exit status. An observation after
   acknowledgement loss cannot establish who changed the state. Never replay
   an uncertain write or use another transport to repeat it.

This route remains opt-in. The synthetic UDP/TCP tests cover identity mismatches,
no-op suppression, authorization withdrawal, normal acknowledgements, mismatch
and a lost acknowledgement. Test one real model read-only before enabling it
for any household action.
