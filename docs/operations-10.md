# 1.0 local operations

Upgrade the HTTP service first. Keep the private state, history, hub identity, VRF and access mounts together. Never share the access directory between homes. Check `mijia status`, `mijia version`, `mijia commission` and `mijia sources` before using the current CLI. A healthy local connection does not verify future certificate issuance. Keep a working renewal provider unless the replacement can issue for this hub and has passed renewal and recovery tests.

## Installation and recovery

Choose the native package and Skill from the same [release](https://github.com/lazyalex616/mijia-geek-mcp/releases/tag/v1.0.0). Verify each SHA-256 before installation. Follow [setup](setup.md) for paths and supported clients. Preview `mijia setup --bundle --agent codex --archive SKILL_PATH`. Review paths and endpoint before adding --execute. Use --verify-existing to check an already connected service. Keep managed profiles in place. The offline demo does not send a login code or discover a gateway.

For a private Linux container server select amd64 or arm64 and verify the matching archive. For example, `docker load -i mijia-geek-mcp-1.0.0-docker-amd64.tar.gz` supplies `mijia-geek-mcp:1.0.0-amd64`. Set the image in your private [deployment](../deploy/README.md), preserve authentication and data mounts, and retain the previous image and configuration. Test startup, authenticated reads and backup comparison before removing old recovery points.

## From a request to a verified rule

1. Identify the exact room and device. Read `mijia card DID`. Model permissions, server grants and current online state are independent. Review physical switch channels. Use `mijia recipes list` and `mijia recipes show night` for a binding skeleton. Fill each device slot with did, siid, piid and a numeric or Boolean value. Coordinates are [latitude, longitude]. Preserve private bindings locally.
2. `mijia recipes preview night bindings.json` checks a **disabled** proposal. Inspect its text, card semantics, events and wiring. Use the regular reviewed graph creation flow if appropriate. For existing rules use [exact candidate export](rule-workflow.md) and keep the original identifiers and both revisions.
3. Exercise the proposal with [cases, assertions and replay](simulation.md). Check missing branches, unresolved timers, repeated arrivals, stale state, manual overrides and actual delays. An empty interval cannot establish equivalence. Review changes before dispatch. Preserve the batch receipts and run guard or undo previews after deployment. Automatic retries after uncertainty can issue duplicate actions.
4. Use `mijia rules map house.svg --nas`, investigation and audit to find cross-rule dependencies. An intentional override can be recorded in the local review file. Refresh findings when rules change.

## Observations and metering

With local history enabled, set MIJIA_ACTIVITY_LOG=1 to collect a bounded, best-effort local timeline. Keep SQLite private. Signals and graph activity omit payloads, literal messages and action arguments. Missing events, startup gaps and rotation can limit conclusions. Ordinary numeric and Boolean history can still reveal occupancy.

```console
mijia journal report --days 1
mijia journal export --days 7 --out week.json
mijia energy --days 7 --hourly --tariff rates.json
```

Check gaps, retentionLimited and truncated before interpreting the time window. Use shorter windows or --did on the journal if needed. Receipts need not represent independent executions. Switch chatter and repeated receipts warrant investigation before intervention. Energy channels require explicit W, Wh or kWh units. Tariffs are a JSON array of 24 nonnegative hourly prices per kWh in UTC+8. Ten-minute gaps are the maximum for integration. Counter resets, implausible jumps and missing units are excluded. A device may expose both power and a cumulative meter. Report one appropriate channel and its observed duration. No wattage is inferred from brightness, HVAC mode or rated power.

## Optional integrations

- Inspect an exported scene with `mijia scene inspect input.json`. A list provides inventory only. A normalized scene can contain name, home_id, scene_id and up to 32 actions, e.g. `{"name":"Desk","actions":[{"did":"lamp","siid":2,"piid":1,"value":true},{"delay_ms":1000}]}`. Numeric actions use aiid and an optional in array. Unknown conditions or opaque actions block conversion. `mijia scene convert input.json local.json` preflights the entire plan against the connected home before saving. Check the destination home yourself. It never executes or fetches cloud scenes. `mijia group plan GROUP light/on true local.json` similarly prepares a local group.
- `mijia bridge plan DID` builds candidate [Geek bindings](geek-bridge.md). Combined reads are limited to eight ports on the same device per set. Each command still requires a dedicated verified binding. Use `mijia bridge doctor` before manual fallback. No automatic failover for ambiguous writes.
- [Client grants, homes, audit and optional GET routes](access.md) are opt-in. The owner credential retains existing access. Keep separate grants for secondary clients.
- [BLE reception](../deploy/ble/README.md), [Apple Home](../deploy/apple/README.md), [LAN lighting and stream checks](lan.md) each require their own local configuration. Running the main service does not pair a device or publish any accessory.
