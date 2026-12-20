# Local hub property reader

This optional adapter runs inside Home Assistant with Xiaomi Home v0.5.0. The Rust server remains a single NAS process. The adapter obtains readings from the official integration's **local** central-hub session. It only uses the pinned local MIPS instance. Default pairing is read-only. Optional 0.5.0 controls require an independent request key and explicit grants. No account credentials or private key leave the official integration. The official integration still handles its own login and certificate renewal.

## Preconditions

- Confirm the central hub's private address and DID independently. Set `GATEWAY_URL` and `MIJIA_TRUSTED_HUB_DID` in the Rust deployment. Do not reuse an authorization code as a pairing key.
- The HA host needs the official integration, a working local gateway route, and matching mDNS information. Device and address bindings are checked against the active group. This integration uses version-dependent runtime fields. Check it again after upgrades.
- Use a private LAN. Only the actual NAS source address is allowed. The HA HTTP view accepts paired, time-bounded authenticated packets at `/api/mijia_geek_reader/v1`. It does not use a general HA bearer. Keep clocks synchronized and do not expose this route through a public proxy.
- Back up HA configuration and the NAS Compose files. Ensure the component directory and pairing paths are unused. Keep the previous image and the persistent state volume.

## Pairing

Generate two independent 32-byte random keys with an operating system secret generator. Encode them in hex and provision them in the two private files using an authenticated management channel. Never place real keys in repository files, shell arguments, chat or logs.

| File | Required JSON fields |
|---|---|
| HA configuration directory, `.mijia_geek_reader.json`, mode 0600 | `client_ip` (NAS source IPv4), `hub_ip` (gateway IPv4), `hub_did` (decimal string), `request_key`, `reply_key` |
| Private NAS configuration, `local-reader.json`, mode 0400, readable by service UID | `host` (HA private IPv4), `port` (HA port number), `hub_did` (same string), `request_key` and `reply_key` (same pair) |

The independent request and reply keys are scoped to this feature. Responses bind to the request nonce. Rotate both keys together if the pairing is replaced. Keep backup files private.

## Installation and verification

1. Install `custom_components/mijia_geek_reader` under the HA configuration directory. Add the top-level YAML entry `mijia_geek_reader:` and validate HA configuration. Activate the component during an approved HA restart. Existing Xiaomi Home files must remain unchanged.
2. Mount the NAS file read-only and set `MIJIA_LOCAL_READER_FILE` to its absolute path inside the container. Preserve existing credential mounts and network mode. Never run the old and new writers concurrently.
3. Verify `mijia_status` first, then `mijia_get_data_sources`. The latter distinguishes an unavailable provider, an offline hub, advertised read/push eligibility, active event registrations and optional entity mappings. Check one known readable property with `refresh=true`. Check the returned source and per-item errors.
4. Test `allowHa=true` separately if needed. Only enabled official entities with a unique DID, siid and piid mapping are considered. HA state updates can have a mixed upstream origin. The event observer only accepts subscriptions currently routed through the bound local group. It never overwrites an existing handler.
5. For rollback, restore the previous NAS Compose files and image first. Verify existing MCP operations. Remove only this component's YAML entry, validate, and restart HA in an approved window before removing its files. Do not remove any Xiaomi Home account or certificate. Preserve the unrelated private state.

### Docker Compose example

Merge these two entries into the existing service override. Keep the private file next to the Compose files, outside any checkout. The host address paired in HA must be the actual source address seen by HA.

```yaml
services:
  oh-my-sage-mcp:
    environment:
      MIJIA_LOCAL_READER_FILE: /run/secrets/mijia-local-reader.json
    volumes:
      - ./local-reader.json:/run/secrets/mijia-local-reader.json:ro
```

The original camera and automatic hub login configuration does not change. Use `docker compose config --images` for a non-secret summary. Do not print the complete rendered environment.

## Limits

The queue is in memory and bounded. History represents observed local samples, not a backfill from the HA recorder. Unreadable devices, missing routes, old state, timeouts and registration conflicts remain explicit. No battery usage, power, alert or movement is inferred solely from lack of an event. For the six tool contracts see [the deployment guide](../README.md#状态读取和诊断).

## Optional controls in 0.5.0

Back up the component and both private files first. Add the same two fields to each existing pairing file. Generate a fresh independent 32-byte random `control_key` in hex in a private process and populate `controls` with exact addresses from the verified device inventory. Use a list of 1 to 1024 unique objects such as `{"did":"example","siid":2,"piid":1}` for a property or `{"did":"example","siid":3,"aiid":3}` for an action. No wildcards. Do not grant microphone, camera privacy, reset or account-management functions. Both files must remain private and smaller than 128 KiB. Keep all original bindings and keys.

Activate the HA update before the NAS replacement. Controls wait 61 seconds after component startup to expire old packets. Read APIs stay available. Verify `mijia sources`, `mijia capabilities` and dry runs first. A supported address is a candidate until verified with authorized hardware. Heating may only be turned off. Plug operations require a single target. The local action channel does not guarantee downstream media content is offline. Missing acknowledgement stops the remaining batch. Read back state before deciding how to recover.

To disable controls, restore the previous NAS pairing and image. The new component remains compatible with old read-only clients. Restore its local pairing and component backup during an authorized maintenance window.

## Local VRF

0.5.1 can reuse a loaded Xiaomi Miot community integration (checked against 1.1.4) for `090615.gateway.ktvrf` with `090615.aircondition.ktf` indoor units. The service never calls the HA climate platform, an account client, a cloud property API or a generic gateway power switch. It requires an authenticated Geek Edition gateway session with a unique matching VRF parent and separately pinned local bindings. Configuration and device availability of the installed integration can still depend on its own authorization.

Add `vrf` to the HA pairing file only. Use the existing parent, LAN address, exact child identifiers, names and rooms from a verified inventory. Do not infer or construct identifiers from names. This synthetic example only demonstrates the shape.

```json
{"vrf":{"parent":"123","host":"192.0.2.7","units":[{"did":"proxy.123.1","name":"Study AC","roomName":"Study"}]}}
```

Both control lists must contain the same explicit child addresses for allowed writes. Power is 2/1 (bool), mode 2/2 (0 cool, 1 heat, 2 fan, 3 dry), target temperature 2/4 (16–32 °C, whole degrees) and fan speed 3/2 (0 auto, 1 low, 2 medium, 3 high). Fault 2/3 and room temperature 4/2 are read-only. Use `mijia ac` to inspect units, then `mijia ac "Study AC" temperature 26 --dry-run`. No change is issued without explicit execution. Receipt verification and a separate local read are required. A timeout after dispatch is ambiguous. The adapter sends once and never retries a write.

New camera, doorbell and auxiliary settings also require explicit property grants in both private files. Do not include any device keys or account tokens. Preserve prior bindings, back up both sides and check the configuration before activating the HA update. Keep automatic camera positioning independent of these settings.

## Optional renewal

When native transports are in use, HA can serve only as an occasional certificate issuer. Retain the existing private reader configuration for rollback. The optional `renewal` object in HA's private configuration contains `request_key` and `reply_key` (fresh independent 32-byte keys in hex), `csr_sha256` (digest of the approved NAS CSR string in UTF-8, including the trailing line break), and `expires_at` (current certificate expiry in Unix seconds). Provision only to the authorized companion. The NAS uses an independent `issuer.json` without control keys, grant lists or HA account credentials.

`renew_status` checks the pinned request and eligibility without contacting the issuer. `renew` requires the separate authenticated channel, the exact CSR, the expected peer and a bound Xiaomi Home integration. Calls are made only in the final three days. The NAS checks locally on startup and every six hours, verifies each new certificate and swaps identity after publication. If HA or its official authorization is unavailable, a still valid certificate remains usable. Check `mijia sources` and repair before expiry. After expiry the central connection stops until a valid renewal. The independent VRF transport retains its own authorization.
