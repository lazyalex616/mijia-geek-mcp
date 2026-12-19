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
