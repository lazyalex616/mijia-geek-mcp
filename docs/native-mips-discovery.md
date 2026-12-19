# 0.6.0 local gateway investigation

## What the offline prototype establishes

[`mijia_gateway::discovery`](../crates/mijia-gateway/src/discovery.rs) matches a snapshot of **already resolved** DNS-SD records. This library module does no socket I/O and adds no MCP tools. It has no effect on deployed routing.

[Xiaomi Home v0.5.0](https://github.com/XiaoMi/ha_xiaomi_home/blob/v0.5.0/custom_components/xiaomi_home/miot/miot_mdns.py#L71-L129) looks for the central gateway under `_miot-central._tcp.local.`. The matcher reads the base64 TXT `profile`, checks the physical gateway DID, home group, primary role and MQTT capability, and requires the enrolled private IPv4 address and service port. Only a unique, unexpired match may return the configured endpoint. Discovery cannot establish trust, enroll a replacement, assert a device is reachable or grant writes.

Reproduce with `cargo test --locked -p mijia-gateway --lib discovery::`. Synthetic scenarios cover profile offsets and byte order, wrong roles, malformed and duplicate TXT fields, expiry, multiple addresses and conflicting gateways. No live packets or credentials are needed.

## Requirements for an independent transport

1. Resolve on a chosen LAN interface. Assemble PTR, SRV, TXT and IPv4 address records for one service instance, merge repeated announcements and expire records at the earliest component expiry. Withdraw immediately on goodbye or interface loss. Submit complete snapshots to the matcher. Never choose a second address automatically.
2. Establish a separately authorized client identity. Xiaomi distinguishes the [virtual client DID and certificate from the physical gateway](https://github.com/XiaoMi/ha_xiaomi_home/blob/v0.5.0/custom_components/xiaomi_home/miot/miot_client.py#L322-L354). [Renewal](https://github.com/XiaoMi/ha_xiaomi_home/blob/v0.5.0/custom_components/xiaomi_home/miot/miot_client.py#L599-L628) may require Xiaomi services. A supported independent enrollment, authenticated peer verification, renewal, revocation and coexistence with HA remain open. Keep the existing HA session and its account material in place. Geek Edition login does not authorize MIPS.
3. Start with a synthetic broker and a read-only implementation of the [reader interface](../crates/mijia-service/src/telemetry.rs). On each authenticated connection rebuild the [local device roster](https://github.com/XiaoMi/ha_xiaomi_home/blob/v0.5.0/custom_components/xiaomi_home/miot/miot_mips.py#L1386-L1415). Evaluate online status, local property access and push capability separately. Discard stale replies and subscriptions after a generation change.
4. Before any cutover, compare matched property readings and notifications against the paired adapter, verify fail-closed behavior with an isolated peer when offline or expired, and confirm unrelated HA traffic continues. Keep the existing adapter as a rollback option. Require a separate, explicit control decision before replacing the writer.

## VRF routing is independent

A central hub advertisement establishes no path to a secondary gateway's indoor units. Prefer an exact child DID in the verified MIPS roster when supported. Otherwise evaluate a separately bound LAN path. Keep the parent gateway identity, child DID and service/property IDs together. Never address the parent's power switch as an indoor unit.

The community integration can [reuse a parent's local transport](https://github.com/al-one/hass-xiaomi-miot/blob/2d59c1ea1565458c96837a52d3cd10c04af677f3/custom_components/xiaomi_miot/core/device.py#L222-L244) and [read by child DID](https://github.com/al-one/hass-xiaomi-miot/blob/2d59c1ea1565458c96837a52d3cd10c04af677f3/custom_components/xiaomi_miot/core/device.py#L1089-L1100). Its [high-level writes can select cloud transport](https://github.com/al-one/hass-xiaomi-miot/blob/2d59c1ea1565458c96837a52d3cd10c04af677f3/custom_components/xiaomi_miot/core/device.py#L1376-L1401). Confirm the actual local transport, response identity and a fresh readback per child. A local badge alone cannot prove a successful local write. Treat [room temperature](https://github.com/al-one/hass-xiaomi-miot/blob/2d59c1ea1565458c96837a52d3cd10c04af677f3/custom_components/xiaomi_miot/core/device_customizes.py#L51-L60), target temperature and supported mode values as model-specific.
