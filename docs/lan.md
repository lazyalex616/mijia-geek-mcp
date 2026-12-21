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

## 1.0 LAN capability inspection

`mijia lan inspect Desk --json` repeats the pinned discovery and TCP identity
checks from `lan check`, then requests power, brightness and color temperature
on the same connection. Unsupported fields return null. Reported support for
a setter is distinct from the local grant. The only supported write remains
the separately authorized power command. No mass probe, scanning or remote
fallback is attempted. Test each firmware separately.

## Optional local camera status

Set `MIJIA_STREAM_FILE` to an absolute private file with the same permission
requirements as the LAN registry. Example with a loopback go2rtc process:

```json
{"host":"127.0.0.1","port":1984,"streams":[{"alias":"Entry","stream":"entry_camera"}]}
```

Use `mijia camera streams` to check declared aliases or `mijia camera streams Entry`
for one alias. Only an exact local IPv4 address is accepted. A private LAN IPv4
address is allowed for an unauthenticated endpoint. Optional `basic` credentials
(username and password) are supported only on 127.0.0.1, inside the protected
file. Never add credentials to a URL, history, repository or CLI argument.

The client requests only the existing HTTP GET /api/streams metadata listing,
ignores unregistered streams and never follows redirects. The output contains
labels and counts. It omits URLs, remote addresses and transport headers.
`missing` indicates no matching stream. `idle_or_unverified` can be normal for an
on-demand camera. `upstream_reported` means the server reported a producer with
media metadata or bytes. It does not establish fresh or decodable video. No
stream is opened and no camera movement, viewer simulation or setting occurs.

### Optional first-frame and delivery check

`mijia camera probe Entry --json` checks the exact alias in the private file
and previews the request locally. It makes no HTTP request. Only for an
explicitly authorized active check use
`mijia camera probe Entry --execute --json`. Pulling frames can wake a
battery camera and start its configured upstream. Verify that upstream
route before use. A local go2rtc endpoint alone cannot establish whether
its producers use a vendor relay.

The active check verifies registration on the local instance and requests
up to three JPEG snapshots of the bound stream. It uses a 500 ms pause
between successful samples. Each request has a five-second timeout and
the entire check has a 16-second deadline. Each JPEG is limited to 4 MiB,
4096 pixels per side and 10 million pixels in total. It is decoded to luma
in memory. The CLI writes no frames to disk and does not return any pixels,
fingerprints, stream keys, URLs or credentials. Redirects, proxy settings,
automatic retries and arbitrary source arguments are disabled.

- `firstFrameMs` measures the first snapshot request through successful
  decode, excluding the metadata check. `deliveryIntervalsMs` includes
  deliberate pauses between samples. `slow` indicates an individual
  request and decode took more than three seconds.
- `sameLumaPairs` counts adjacent samples with identical grayscale pixels.
  `unchanged` can mean a motionless scene. These snapshots cannot establish
  a frozen stream, continuous frame rate or the age of the source image.
- `complete: false` means the requested sample did not finish. A missing
  alias, unavailable JPEG source or decoder error does not prove camera
  failure. No control, pan, tilt, recording or reconfiguration is attempted.
