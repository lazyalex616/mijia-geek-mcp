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

The estimator compares separate cumulative byte deltas over approximately 24 seconds, allowing limited transport overhead. It treats a residual of at least 7 KiB/s as possible extra viewing. Missing or stale relay samples cannot discount any WAN bytes. Missing WAN data blocks ordinary returns. This heuristic may delay a return on unrelated uploads or miss a low-bitrate video. The 90-second timer starts again after the signal clears. WAN silence does not prove LAN vacancy.

To remove this meter, remove the optional key and mount from the receiver and disable the relay service. If the remote relay still runs, the single WAN meter will count its traffic. Restore both settings together to revert to the original unmetered behavior.
