# Native local devices in 0.6.0

## Runtime paths

The shared NAS process can connect to two independent LAN endpoints. Both require the original verified Geek Edition session, its immutable gateway DID and the existing authenticated server. Camera positioning and the two traffic meters keep their separate paths. The four reader configurations are independent.

| Configuration | Data path |
|---|---|
| `MIJIA_MIPS_IDENTITY_DIR` | Direct central gateway over MQTT 5 with mutual TLS |
| `MIJIA_VRF_FILE` | Native miIO over UDP to the enrolled VRF parent |
| `MIJIA_LOCAL_READER_FILE` | Optional previous HA adapter for any transport without a native binding |
| `MIJIA_MIPS_AUTO_RENEW=1` | Optional protected exchange for the same public CSR during the renewal window |

Omit the old reader file and environment setting for an entirely native device data path. Configuring a native transport reserves that path even when it is unavailable. A timeout, invalid pin, denial or restart cannot redirect a write to HA or the cloud. The existing `allowHa` option can only supplement data on the old adapter. Feature eligibility, Zigbee or mesh reachability and confirmed readbacks remain distinct.

## Enrollment and trusted input

Use an authorized installation and one separate NAS client identity. The public [central gateway service](https://github.com/XiaoMi/ha_xiaomi_home/blob/v0.5.0/custom_components/xiaomi_home/miot/miot_mdns.py) is `_miot-central._tcp.local.`. DNS-SD selects an already trusted binding. It cannot enroll a new address or key. Confirm the group, physical DID, private IP, server certificate chain and expected subject independently before pinning the leaf. Use one private directory (0700) owned by the service UID, regular private files (0600 or 0400), and an absolute directory mount. Keep all inputs out of the repository.

1. Place the independently verified Xiaomi Home CA bundle in `ca.pem` inside the identity directory. The native loader checks the expected two-certificate bundle and chain.
2. Run `mijia-geek-mcp enroll init` once with a JSON object containing `uid` (a decimal string) on private stdin. This creates a fresh private Ed25519 key and random virtual DID on the NAS. Never reuse HA's client file or credentials.
3. Pipe `enroll csr` directly to the authorized issuer. Only the CSR, public identity and certificate are needed outside the private directory. Supply the result as `{"cert_pem":"…"}` on stdin to `enroll install`. The installer verifies the key, subject, issuer, expiration and signature and atomically publishes `identity.json`. `enroll status` prints non-secret metadata. The server reloads renewed identities automatically.
4. Add `hub.json` containing the physical `hub_did` (string), pinned `host` (private IPv4), `interface` (local private IPv4), `port`, `group_id` (16 hexadecimal characters), `server_cert_sha256` (64 hexadecimal characters, DER digest) and a `controls` array of exact addresses. Every grant is a `did` plus `siid` and exactly one `piid` or `aiid`. An empty list is read-only. Proxy children belong exclusively in the VRF file.
5. Configure a verified private `MIJIA_VRF_FILE` with `hub_did`, `parent` (string), `host`, a dedicated `token` for this parent only, `units` and `controls`. Each unit requires the exact provisioned `did`, human-readable `name` and `roomName`. Verify the model and parent association from the real inventory. Never construct a DID by guessing a suffix. The parent and children are checked before writes. Only power, mode, temperature and fan speed are writable. See [property map](../deploy/home_assistant/README.md#local-vrf).
6. Optional renewal requires `issuer.json` with `host`, `port`, `hub_did` and dedicated `request_key` and `reply_key`. The pair has no control grants. The [HA renewal view](../deploy/home_assistant/README.md#optional-renewal) accepts only the pinned CSR. Mount the directory writable for atomic certificate rotation. The VRF file can remain read-only. Do not mount a personal account store.

## Availability and verification

The mDNS monitor restricts browsing to the selected interface. It handles removal events, starts a fresh full resolver every minute, discards stale snapshots after a bounded grace period, and retires the client on mismatches. The MQTT client independently validates the certificate chain and exact server certificate. Each clean connection re-establishes the local device list and subscriptions. It never redelivers unconfirmed changes on reconnect. A replaced server certificate needs fresh verification and re-pinning.

Before switching the production service, run `mijia-geek-mcp native-check` with the configured identity, trusted DID and native files on the authorized LAN. This command reads devices only. Never run it alongside a server using the same virtual identity. Check `mijia sources`, `mijia get DEVICE PROPERTY --fresh`, `mijia ac` and `mijia doctor` after cutover. `native_mips`, `native_miio` and `ha_adapter` identify the active path. An archived point lacking a transport tag does not inherit the current route.

Public model definitions are cached under the private state root in `miot-models-v1`. A cold, missing or invalid entry can require the public model service. Automatic Geek Edition login, certificate issuance, some camera features and external media content may require internet access. Do not assume the entire home can cold-start with the internet disconnected.

To roll back, stop the new instance and restore the previous Compose files, read-only adapter file and prior image with the existing state volume. Never run two writers or duplicate the MQTT identity. Verify login and read a physical property after restoring.
