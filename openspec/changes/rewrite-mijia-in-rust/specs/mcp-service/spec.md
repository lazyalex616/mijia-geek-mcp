# MCP service

## Purpose

Existing AI clients can discover, invoke and combine the same Mijia tools from a local process or a shared server.

## ADDED Requirements

### Requirement: Stable tool surface
Both transports SHALL expose the same 32 unique tools with the reviewed fork's parameter names, types, defaults, annotations, Chinese descriptions and object output schemas. The five existing-rule editors SHALL require `baseHash` even for clients that previously omitted it. Every array schema SHALL describe its items.

#### Scenario: A client chooses its own entry name
- **WHEN** a client initializes the server under any local configuration key
- **THEN** the server reports `mijia-geek` and the actual build version in `serverInfo`
- **AND** the local key does not change the tool names or how clients call them

#### Scenario: A client discovers tools before logging in
- **WHEN** an unconnected client initializes and requests `tools/list`
- **THEN** it sees exactly the following groups and can call `mijia_status` without a gateway login

| Group | Required names |
| --- | --- |
| Connection | `mijia_auth`, `mijia_disconnect`, `mijia_status` |
| Devices | `mijia_get_devices`, `mijia_get_device`, `mijia_find_device_usage` |
| Rules | `mijia_get_graphs`, `mijia_get_graph`, `mijia_create_graph`, `mijia_patch_graph`, `mijia_put_graph_text`, `mijia_update_graph`, `mijia_delete_graph`, `mijia_toggle_graph` |
| Inspection | `mijia_query_rules`, `mijia_get_log`, `mijia_validate_graph`, `mijia_validate_graph_capabilities`, `mijia_check_layout` |
| Drafts | `mijia_graph_draft_begin`, `mijia_graph_draft_append`, `mijia_graph_draft_edit`, `mijia_graph_draft_status`, `mijia_graph_draft_commit`, `mijia_graph_draft_discard` |
| Variables | `mijia_get_variables`, `mijia_get_variable_value`, `mijia_get_variable_config`, `mijia_create_variable`, `mijia_set_variable`, `mijia_delete_variable` |
| Read-only diagnostics | `mijia_call_api` |

#### Scenario: Legacy clients inspect the breaking change
- **WHEN** a client requests schemas for `mijia_patch_graph`, `mijia_put_graph_text`, `mijia_update_graph`, `mijia_toggle_graph` or `mijia_delete_graph`
- **THEN** each schema lists `baseHash` as a required 16-character lowercase hexadecimal string and exposes `baseLayoutHash`
- **AND** creation, draft building, standalone variable tools and read-only requests do not require a rule revision

### Requirement: Machine-readable responses
The service SHALL return schema-conformant `structuredContent` on success alongside human-readable `content`. Display format SHALL NOT change the structured object. Failed operations SHALL return `isError` with actionable text. A completed validation with findings SHALL return `valid: false` and issue counts as a successful tool result.

#### Scenario: Programmatic client chains calls
- **WHEN** a client reads the rule list as Markdown and as JSON and passes a returned ID to the detail tool
- **THEN** the list objects agree and the client can read details without parsing display text

#### Scenario: Invalid graph versus invalid request
- **WHEN** a client supplies a graph with an invalid connection
- **THEN** validation returns a structured issue with a string node ID and `valid: false`
- **AND** selecting both an ID and an inline graph instead returns an input error

### Requirement: Bounded output and unambiguous receipts
The service SHALL cap display text at 40,000 UTF-8 bytes including any truncation notice and respect smaller requested limits. It SHALL reject a read whose serialized structured result exceeds 1,000,000 bytes and preserve success for an already completed write of that size.

#### Scenario: Large read
- **WHEN** a read exceeds the structured limit
- **THEN** the response carries a narrowing hint and no partial structured data

#### Scenario: Large write result
- **WHEN** an accepted change produces an oversized diff
- **THEN** the result contains `truncated: true`, available identifiers and revisions, and directs the client to check state without resubmitting

### Requirement: Local and shared transports
Stdio SHALL be the default, reserve stdout for MCP messages and use stderr for diagnostics. `--http` or `MCP_TRANSPORT=http` SHALL provide stateful Streamable HTTP at `/mcp`, default `127.0.0.1:3790`. HTTP sessions SHALL share one gateway connection and draft repository, with separate protocol state and a default idle timeout of 30 minutes.

#### Scenario: HTTP clients have independent sessions
- **WHEN** a session closes or expires while another has an active request or event stream
- **THEN** the active client retains its connection and drafts, and the expired session ID receives HTTP 404 on reuse

#### Scenario: Health check
- **WHEN** a monitor requests `GET /healthz` with no login
- **THEN** the response contains only `ok` and `connected`, without probing the hub; `HEAD` also succeeds without a body

### Requirement: HTTP request policy
The service SHALL require a nonempty `MCP_AUTH_TOKEN` off loopback, enforce `MCP_ALLOWED_HOSTS` on MCP requests, authenticate bearer credentials when configured, and honor `MCP_HTTP_HOST`, `MCP_HTTP_PORT` and `MCP_SESSION_TTL_MINUTES`. The maximum POST body SHALL be 8 MiB.

#### Scenario: Private server configuration
- **WHEN** the server is configured to listen on all interfaces without a token
- **THEN** startup fails before binding a socket

#### Scenario: Invalid client requests
- **WHEN** the host is disallowed, configured authorization is missing, the method is unsupported or the POST body is oversized
- **THEN** the respective response is 403, 401, 405 or 413, with no tool execution
- **AND** an oversized POST receives a JSON-RPC error and a connection-close indication for both declared and streamed bodies
