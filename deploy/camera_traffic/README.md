# Camera WAN meter

This optional OpenWrt deployment uses an existing managed iKuai environment. Nothing listens on the router. The forwarder reads only the fixed clients-online endpoint and sends only matched camera counters to the existing private HTTP service. Keep administrator credentials on the collector. LAN transport exposes meter identifiers and counts to network observers. Use a trusted isolated LAN or private tunnel.

- Run the offline tests with `python3 -I -B deploy/camera_traffic/test_forward.py`. Install the reviewed `forward.py` as `/usr/libexec/mijia-camera-traffic`, mode 0700. Use the supplied `openwrt.init` as `/etc/init.d/mijia-camera-traffic`. The collector expects Python 3 with SSL.
- Provision `/etc/mijia-camera-traffic.json`, mode 0600. The existing private `/etc/ikuai-cnip.env` provides IKUAI_URL and IKUAI_TOKEN. Validate the router's TLS certificate fingerprint via a trusted management path. Renew the pin after a verified certificate change.
- Supply the same dedicated signing key as the MCP traffic key. Do not use the router token or the MCP bearer as the signing key. Use actual deployment values in the private JSON only.

```json
{
  "source": "/etc/ikuai-cnip.env",
  "fingerprint": "<SHA256 of the authenticated DER certificate, hex>",
  "sink": "http://<private IPv4>:3790/internal/camera-traffic",
  "key": "<dedicated 64-character hex key>",
  "cameras": [{"did":"<decimal ID>","ip":"<bound private IPv4>","mac":"<MAC>"}]
}
```

Provision one to three exact bindings. Check the service accepts every slot with `python3 -I -B /usr/libexec/mijia-camera-traffic /etc/mijia-camera-traffic.json --once`. Then enable and start the unit. A successful HTTP 204 acknowledges the sample only. HMAC-SHA256 covers the exact JSON bytes, including sampleMs and the counters. A ten-second freshness limit and monotonic sample ordering reject delayed / duplicate traffic.

Rollback by removing the optional receiver settings and mount, replacing only the MCP service and verifying the original session and return behavior. Stop and disable the collector. Preserve the state volume and the pre-existing source file.

## Remote relay accounting

When an existing remote video worker uses a separate WAN session, configure a second authenticated meter on its Linux host. Omit the extra input for a LAN-only video worker. Verify each local port has a single matching loopback HTTP stream. The supplied collector is specific to servers listening on ports 17621–17623. It reads local TCP acknowledgement counters without opening streams or inspecting media.

The optional private JSON at `/etc/mijia-relay-meter.json` contains a separate random hex `key`, `sink` set to `http://<private IPv4>:3790/internal/camera-relay`, and `cameras` entries with decimal string `did` and numeric `port`. Install it as root mode 0600. Use `mijia-relay-meter.service` with LoadCredential and DynamicUser. Install the reviewed `relay.py` at `/usr/local/libexec/mijia-relay-meter`. The worker needs Python 3 and /usr/bin/ss but no camera account or elevated network privileges.

Set `MIJIA_CAMERA_RELAY_KEY` on the HTTP receiver to a private read-only file with the corresponding key. Signatures are independent of the WAN meter. Check the mapping, permissions and signatures in isolation. Before enabling the service, run the script once with the private path and `--once`. Never run a second collector against the same channel after starting it. Confirm both upload and relay rates appear on each camera and the return hold clears with no phone viewers.

The estimator compares separate cumulative byte deltas over approximately 24 seconds, allowing limited transport overhead. The allowance is capped at 14 KiB/s for standard relays and 16 KiB/s for the lower bitrate zoom relay. A residual of at least 7 KiB/s blocks dispatch. Normally a second distinct sample or a residual of 32 KiB/s confirms a hold. From a quiet baseline, a large step (at least 48 KiB/s over the last independent increment) can represent a single upload. Its contribution to overlapping windows does not by itself confirm a viewer. New bytes beyond the opening eight seconds, ambiguous measurements or a sustained tail promote the hold. An isolated step needs at least twelve seconds of a quiet tail and the whole long window must clear before releasing the veto. Release does not reset the previous idle clock. The usual pre-dispatch history check protects a matching brief visit through the last active increment. A traffic pattern alone cannot prove who opened a stream. Missing or stale relay samples cannot discount any WAN bytes. Missing WAN data blocks ordinary returns. This heuristic may delay a return on unrelated uploads or miss a low-bitrate video. The long window always vetoes movement while active. Only after it clears can a verified quiet tail count toward the 90 seconds. See [camera timing](../camera.md#optional-wi-fi-hold). WAN silence does not prove LAN vacancy.

To remove this meter, remove the optional key and mount from the receiver and disable the relay service. If the remote relay still runs, the single WAN meter will count its traffic. Restore both settings together to revert to the original unmetered behavior.

## Local Wi-Fi viewing

Enable this optional input only on cameras with working cumulative station counters. It requires the WAN input. Use a trusted isolated LAN. The supported access point uses its normal HTTP login over that LAN. The collector does not force out an existing administrator. Stop the unit before doing interactive maintenance on a single-session router, then start it again. A lost meter blocks the configured idle returns until reliable data resumes.

1. Run the offline tests with `python3 -I -B deploy/camera_traffic/test_nas_bytes.py` and `python3 -I -B deploy/camera_traffic/test_wifi.py`. Install `wifi.py` and `nas_bytes.py` together under `/usr/local/libexec/mijia-wifi-meter/`, root-owned and read-only to the service. Install `mijia-wifi-meter.service` on the Linux NAS that terminates the camera TCP streams. It needs Python 3.10+, /usr/bin/ss, systemd credentials and access to the host network namespace. No listener or packet capture is used.
2. Provision root-owned `/etc/mijia-wifi-meter.json` mode 0600. It contains `router` (private IPv4 of an SR7410), `password` (local administration), `key` (a new random 32-byte key as hex) and `cameras` (one to three exact WAN-style DID, IPv4 and MAC bindings). Store no browser profile. Restrict egress to the access point and IPv4 loopback.
3. Mount only the corresponding Wi-Fi signing key into the receiver, mode 0400. Set `MIJIA_CAMERA_WIFI_KEY` to that absolute path and `MIJIA_CAMERA_WIFI_DIDS` to the comma-separated camera IDs. Keep all other meter keys distinct. The receiver accepts only a subset of its bound cameras. The collector submits to loopback port 3790 at `/internal/camera-wifi`. Here the signed fields `totalUp` and `upload` mean AP station upload bytes and NAS received TCP bytes, both cumulative.
4. Before enabling the service, verify that the three-second feed advances for each station. With all background relays and recording transfers active, check idle and phone playback separately. The NAS counter is aligned to the delayed AP table. The estimator subtracts NAS traffic and **raw** WAN egress, including the remote worker once. It compares several overlapping windows, with a faster hold on large bursts. The signal can lag a real open or close by several samples. A slow stream may be missed and an unrelated transfer can postpone return.
5. Stop and disable the service and remove its receiver settings and key mount together to roll back. Preserve WAN and relay settings to retain their protection. Do not automate a camera or AP restart on a counter fault.

Once a Wi-Fi stream has been detected, the release threshold drops to half the entry threshold, bounded to 8–18 KiB/s. This suppresses brief dips during recording transfers. The entry threshold and missing-data veto remain unchanged.
