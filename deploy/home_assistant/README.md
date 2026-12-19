# Local hub property reader

This optional adapter runs inside Home Assistant with Xiaomi Home v0.5.0. The Rust server remains a single NAS process. The adapter obtains readings from the official integration's **local** central-hub session. It does not call the generic cloud-first read API, perform device actions, create rules, or export the account's credentials or private key. The official integration still handles its own login and certificate renewal.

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
