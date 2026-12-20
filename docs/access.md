# Agent grants and local profiles

HTTP grants are opt-in. Existing `MCP_AUTH_TOKEN` retains owner access and independent endpoint restrictions. Stdio is a local owner interface. Do not give a delegated client the owner environment or direct access to the private state, CLI credentials or stdio process.

## Issue and revoke

Set `MIJIA_ACCESS_DIR` on the server to a dedicated existing absolute directory private to its service user. Use mode 0700 on Unix or a private ACL on Windows. Persist the directory across upgrades. Keep the owner's original bearer configured. Restart the HTTP service once for the setting to take effect. Subsequent grant changes do not require restarting the gateway or application.

Run the following on that same host as the service user with the same directory setting. Use a separate private output directory. The generated credential is never printed. The server stores a SHA-256 digest per grant. The CLI will refuse an occupied output path unless rotating the exact prior credential.

```sh
mijia access issue lighting lighting.json --out /private/agents/lighting.key
mijia access issue lighting lighting.json --out /private/agents/lighting.key --execute
mijia access list
mijia access audit --limit 50
mijia access rotate lighting --out /private/agents/lighting.key --if-expiring 7 --execute
mijia access revoke lighting --execute
```

Preview is the default. Use unique lowercase letters, digits, underscores and hyphens for client names. The 32-grant limit includes expired clients. A scheduled launch of the conditional rotation command renews the matching file only inside the given number of days. The threshold must be smaller than the lifetime. Arrange for the client to read the new file on reconnect. A manually copied static credential will stop working. Revoke removes the server grant, leaving the old file inert. The next HTTP request rechecks expiry, identity and permissions. A write already dispatched cannot be cancelled this way. Never replay it.

Example lighting.json with all three filters applied together. Bind rooms by their exact current name, devices by exact DID and properties by service/property number. Include explicit device IDs when future devices moved to that room must not inherit access. Treat a change of hub as a new deployment with a new access directory and new grants.

```json
{"permissions":["read","preview","control"],"expiresInDays":90,"rooms":["Study"],"devices":["fixture1"],"properties":["2/1","2/2"]}
```

A restricted client may use basic status, filtered device headers, `get_properties` for one authorized device with explicit properties, and history scoped to a single property when property filters are present. Device control requires exact IDs and only supports property writes in this mode. A complete batch is checked before dispatch. The final authorization check uses the resolved device and numeric address after the current roster is loaded. Room names and aliases are not accepted as device targets. Restricted grants cannot use arbitrary RPC, actions, scenes by name, graph or variable tools, VRF, camera operations, automation management, event feeds or status sections that disclose home-wide information.

An unrestricted editor might use `{"permissions":["read","preview","rules"],"expiresInDays":30}`. Omitted filters are unrestricted. Never use empty arrays to mean deny. Grant permissions conservatively.

| Permission | Effect |
| --- | --- |
| read | Required. Ordinary reads. With no scope, includes private history, logs, graph contents, variable data, and the exact backup request getVarScopeList with empty params. |
| preview | Explicit graph dry runs and non-executing control requests. |
| rules | Home-wide graph, draft and variable changes, including changes that can trigger devices. |
| control | Service-authorized local device commands and previews. Without scope, also includes VRF and configured Geek bridge controls. |
| camera | Dedicated camera tools. Generic camera properties remain in the control family. |
| manage | Home-wide preferences and automation management. |

Lifetime is 1 to 365 days. Only read, preview and control can be restricted. No named grant has permission to login, disconnect or issue arbitrary RPC. Existing profile endpoints impose additional limits. In particular the 8-tool lite route cannot write with any grant. Tool discovery shows the endpoint catalog and the server enforces permissions on each call.

Audit records include timestamp, client label, tool, outcome and a short fingerprint of the first target where available. No authorization header, inputs, values or raw response text are recorded. A started entry without a matching result needs independent reconciliation. An ok result means the service accepted the request, not that physical movement was observed. Two rotating logs of approximately 4 MiB each are retained. Last observed usage is derived from retained records. If the audit cannot be written, delegated mutations are refused. Owner access remains available for recovery.

## Optional local read API

`MIJIA_LOCAL_API=1` with authentication enables three GET routes on the existing HTTP listener. Use the same allowed Host and Bearer header. Leave it off unless needed. These routes reject browser Origin headers and never accept device control or arbitrary RPC.

- `/api/v1/status` returns version and connection health.
- `/api/v1/devices` lists pseudonymous device keys, categories and online state.
- `/api/v1/events` accepts an optional `?cursor=...` for the local signal page. Inspect gap before continuing. This route requires unscoped read access and omits arguments, names and raw device IDs.

## One profile per household

The existing short-name CLI profile remains compatible. A private `~/.config/mijia/homes/house-a.json` selects one exact service and one credential source.

```json
{"endpoint":"http://127.0.0.1:3790/mcp","token_file":"/private/agents/lighting.key"}
```

Use an absolute token path. Unix files must be owner-only. Alternatively use the existing `opencode_server` field with the matching lite endpoint. Run `mijia access homes` to inspect configuration presence without showing credentials. Select a named profile for this process using `MIJIA_HOME=house-a`. Explicit URL/token settings cannot be mixed with named profiles. Invalid selections never fall back to another household. Use separate work and backup directories per home. Never reuse a credential across installations.
