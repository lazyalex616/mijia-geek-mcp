# Agent grants and local profiles

HTTP grants are opt-in. Existing `MCP_AUTH_TOKEN` retains owner access and independent endpoint restrictions. Stdio is a local owner interface. Do not give a delegated client the owner environment or direct access to the private state, CLI credentials or stdio process.

## Select a policy

Run `mijia access template` offline to list starter policies. Pick a template, review it locally and edit the explicit filters before issuing. No template grants deletion or unrestricted administration.

| Template | Permissions | Lifetime | Notes |
| --- | --- | --- | --- |
| reader | read | 30 days | Home-wide read access, including history. |
| reviewer | read, preview | 14 days | Inspect proposed changes. |
| editor | read, preview, rules | 7 days | Requires a change reason. |
| controller | read, preview, control | 14 days | Replace the placeholder device and property with verified addresses. |
| events | read, events | 30 days | Replace the placeholder device. Add a property list to restrict notifications to those properties. |

For example, `mijia access template editor > editor.json` writes only the starter policy. Protect edited files as household data. The editor policy allows modifications to existing rules, including actions that can control equipment.

## Issue and revoke

Set `MIJIA_ACCESS_DIR` on the server to a dedicated existing absolute directory private to its service user. Use mode 0700 on Unix or a private ACL on Windows. Persist the directory across upgrades. Keep the owner's original bearer configured. Restart the HTTP service once for the setting to take effect. Subsequent grant changes do not require restarting the gateway or application.

Run the following on that same host as the service user with the same directory setting. Use a separate private output directory. The generated credential is never printed. The server stores a SHA-256 digest per grant. The CLI will refuse an occupied output path unless rotating the exact prior credential.

```sh
mijia access issue lighting lighting.json --out /private/agents/lighting.key
mijia access issue lighting lighting.json --out /private/agents/lighting.key --execute
mijia access list
mijia access list --expiring 7
mijia access audit --client lighting --limit 50
mijia access rotate lighting --out /private/agents/lighting.key --if-expiring 7 --execute
mijia access revoke lighting --execute
```

Preview is the default. Use unique lowercase letters, digits, underscores and hyphens for client names. The 32-grant limit includes expired clients. A scheduled launch of the conditional rotation command renews the matching file only inside the given number of days. The threshold must be smaller than the lifetime. Arrange for the client to read the new file on reconnect. A manually copied static credential will stop working. Revoke removes the server grant, leaving the old file inert. The next HTTP request rechecks expiry, identity and permissions. A write already dispatched cannot be cancelled this way. Never replay it.

`list --expiring 0` shows expired grants. The filter accepts 0–365 days and includes those already expired. The unfiltered list also reports remaining seconds, active status and the most recent observed use within the retained logs. Audit filtering by client happens before the 1–1000 result limit. The owner label is `owner`. Local issue, rotate and revoke records are indexed by the affected client.

To update permissions, run `mijia access rotate lighting --out /private/agents/lighting.key --policy reviewed.json` and inspect the preview. Add `--execute` to activate a new key with that exact replacement policy. Omitting `--policy` preserves the existing policy. Rotation invalidates the old credential and its HTTP sessions. The next CLI process reads the private token file again. For automatic renewal, schedule the conditional rotate command with the existing matching file. Keep the lifetime longer than the threshold.

Example lighting.json with all three filters applied together. Bind rooms by their exact current name, devices by exact DID and properties by service/property number. Include explicit device IDs when future devices moved to that room must not inherit access. Treat a change of hub as a new deployment with a new access directory and new grants.

```json
{"permissions":["read","preview","control"],"expiresInDays":90,"rooms":["Study"],"devices":["fixture1"],"properties":["2/1","2/2"]}
```

A restricted client may use basic status, filtered device headers, `get_properties` for one authorized device with explicit properties, and history scoped to a single property when property filters are present. Device control requires exact IDs and only supports property writes in this mode. A complete batch is checked before dispatch. The final authorization check uses the resolved device and numeric address after the current roster is loaded. Room names and aliases are not accepted as device targets. Restricted grants cannot use arbitrary RPC, actions, scenes by name, graph or variable tools, VRF, camera operations, automation management, unfiltered event feeds or status sections that disclose home-wide information.

An unrestricted editor might use `{"permissions":["read","preview","rules"],"expiresInDays":30}`. Omitted filters are unrestricted. Never use empty arrays to mean deny. Grant permissions conservatively.

| Permission | Effect |
| --- | --- |
| read | Required. Ordinary reads. With no scope, includes private history, logs, graph contents, variable data, and the exact backup request getVarScopeList with empty params. |
| preview | Explicit graph dry runs and non-executing control requests. |
| rules | Create and edit graphs, drafts and variables, including changes that can trigger devices. |
| delete | Requires rules. Permits an actual graph deletion with its current base hash. |
| events | Subscribe to filtered native property and signal notifications on the optional local SSE route. |
| control | Service-authorized local device commands and previews. Without scope, also includes VRF and configured Geek bridge controls. |
| camera | Dedicated camera tools. Generic camera properties remain in the control family. |
| manage | Home-wide preferences and automation management. |

Lifetime is 1 to 365 days. Only read, preview, control and events can be restricted. No named grant has permission to login, disconnect or issue arbitrary RPC. Existing profile endpoints impose additional limits. In particular the 8-tool lite route cannot write with any grant. Tool discovery shows the endpoint catalog and the server enforces permissions on each call.

Policies from 1.0 remain readable. A named `rules` grant still permits edits and deletion previews. Deleting a graph now requires both `rules` and `delete`. Rotate the key with a reviewed replacement policy to grant this permission. This restriction applies to whole-graph deletion. Editing individual cards and variables remains part of rule editing. A write-capable policy can set `"requireReason":true`. When omitted it defaults to false. The CLI reads `MIJIA_CHANGE_REASON` and clients may send `params._meta["mijia/reason"]` with a tool call. Supported reason codes are `maintenance`, `fix`, `feature`, `rollback`, `cleanup`, `manual` and `test`. These are self-reported categories. Free-form text is rejected. Reason codes never replace permission checks.

Audit records include timestamp, client label, tool, outcome and a short fingerprint of the first target where available. No authorization header, inputs, values or raw response text are recorded. A mutation gets an operationId and an optional reason. Match started and terminal rows by operationId. A started entry without a matching result needs independent reconciliation. An ok result means the service accepted the request, not that physical movement was observed. Two rotating logs of approximately 4 MiB each are retained. Last observed usage is derived from retained records. If the audit cannot be written, delegated mutations are refused. Owner access remains available for recovery.

## Optional local read API

`MIJIA_LOCAL_API=1` with authentication enables four GET routes on the existing HTTP listener. Use the same allowed Host and Bearer header. Leave it off unless needed. These routes reject browser Origin headers and never accept device control or arbitrary RPC.

- `/api/v1/status` returns version and connection health.
- `/api/v1/devices` lists pseudonymous device and room keys, categories and online state. Treat the keys as private identifiers.
- `/api/v1/events` accepts an optional `?cursor=...` for the local signal page. Inspect gap before continuing. This route requires unscoped read access and omits arguments, names and raw device IDs.
- `/api/v1/events/stream` serves Server-Sent Events. A named client needs the explicit events permission. The owner can also subscribe. Existing read grants do not automatically gain streaming access.

### Local continuous events

Use GET with the existing Authorization header and a streaming client. Never place the credential in the URL. Optional `device` and `room` parameters use lowercase 16-character keys from the devices route. The optional `property` parameter accepts a numeric pair such as `2/1`. Each filter may appear once and all must match. Device, room and property restrictions in the grant apply independently of the query. A property restriction excludes button signals even when an event number matches a permitted property number.

The native reader polls its existing local ring buffers every two seconds. New connections start at the current time. A room filter requires the live trusted directory. Temporary loss of a required source ends the stream. Reconnect with backoff and the last fully consumed SSE `id` in the `Last-Event-ID` header, or pass `cursor` in the query. Keep the client name and filter unchanged. The server checks the grant before and after reading each page. After a rotation, reload the credential file before reconnecting.

Every `changes` frame contains a JSON object with `gap` and `items`. A property notification includes only device key, siid, piid and Unix milliseconds in at. A discrete event has eiid in place of piid. Values, arguments, device names, room names and raw IDs are omitted. Read an authorized property separately if a current value is needed. An empty page may update the checkpoint. The service retains the latest 4096 opaque checkpoints in memory and admits up to 16 concurrent subscribers. A forgotten checkpoint or server restart starts a fresh window and flags a gap. Native ring overflow or a transport restart also flags a gap. Refresh the current state after a gap. Avoid inferring actions or replaying commands from incomplete observations.

An optional [local webhook adapter](../deploy/events/README.md) forwards strictly validated metadata to one private receiver. It is disabled unless started separately.

## One profile per household

The existing short-name CLI profile remains compatible. A private `~/.config/mijia/homes/house-a.json` selects one exact service and one credential source.

```json
{"endpoint":"http://127.0.0.1:3790/mcp","token_file":"/private/agents/lighting.key"}
```

Use an absolute token path. Unix files must be owner-only. Alternatively use the existing `opencode_server` field with the matching lite endpoint. Run `mijia access homes` to inspect configuration presence without showing credentials. Select a named profile for this process using `MIJIA_HOME=house-a`. Explicit URL/token settings cannot be mixed with named profiles. Invalid selections never fall back to another household. Use separate work and backup directories per home. Never reuse a credential across installations.
