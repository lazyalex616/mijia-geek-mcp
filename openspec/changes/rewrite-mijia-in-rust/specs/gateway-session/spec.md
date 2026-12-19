# Gateway session

## Purpose

Clients share one authenticated Mijia hub within a server process and can tell missing data apart from negative results.

## ADDED Requirements

### Requirement: Explicit hub selection and single-use login
The server SHALL accept a configured HTTP(S) base address or bare IPv4 address with optional port, give an explicit `gateway_url` precedence, and have no built-in hub address. Only an explicit login SHALL attempt authentication. The six-digit code, session material and access token SHALL NOT be persisted in drafts, diagnostics, fixtures or logs.

#### Scenario: No configured hub
- **WHEN** the process starts without a gateway address
- **THEN** local schema discovery and offline structure checks work and login without an address reports the missing parameter without a network attempt

#### Scenario: A login is rejected
- **WHEN** the hub rejects an authentication attempt
- **THEN** the client receives instructions to obtain a new code and the service never retries the old one

### Requirement: Shared connection lifecycle
The service SHALL serialize login and disconnect operations, preserve the previous connection until replacement succeeds, and avoid consuming a second passcode when a queued ordinary login is no longer needed. A single operation SHALL remain bound to its original hub. Protocol sessions ending SHALL NOT disconnect a shared gateway.

#### Scenario: Replacement fails
- **WHEN** one client requests `reconnect=true` and the candidate cannot authenticate
- **THEN** the candidate closes, the caller gets an error with the actual connection state, and a previously healthy connection remains available to other clients

#### Scenario: Replacement during an operation
- **WHEN** a tool prepared a change against hub A and the active connection changes to hub B
- **THEN** no part of that change or its cleanup is sent to B and B never serves cached inventory from A

#### Scenario: Explicit disconnect
- **WHEN** a client requests disconnect
- **THEN** all clients see the disconnected state, pending calls resolve or fail promptly, and no code is reused

### Requirement: Interoperability and request lifetime
The service SHALL interoperate with the authenticated Mijia WebSocket protocol, correlate concurrent replies to their requests, bound pending work, and release it on timeout, cancellation or disconnect. A missing response to a write SHALL NOT trigger an automatic retry. Connection establishment SHALL have a finite timeout, defaulting to ten seconds for the WebSocket handshake.

#### Scenario: Concurrent independent reads
- **WHEN** two reads return in reverse order and a third expires
- **THEN** each caller gets only its own response or timeout, and a late result cannot complete another call

#### Scenario: Status versus verification
- **WHEN** the client calls `mijia_status` without verification
- **THEN** the tool reports local connection state without network traffic
- **AND** explicit `verify=true` on a connected hub checks responsiveness with a bounded read and reports latency or failure independently of login state

### Requirement: Authoritative device capability reads
Device queries SHALL distinguish absent, offline and temporarily unavailable capability records, preserve complete model URNs and support summary, full and service-filtered results. Public model definitions SHALL be requested by model URN only. Concurrent requests for the same definition SHALL share work and a failed lookup SHALL remain retryable.

#### Scenario: Mixed device list
- **WHEN** a request includes an offline lamp, an unknown ID and a device whose model lookup fails
- **THEN** the lamp remains present, the unknown ID returns `found: false`, and the failed lookup reports `specError` without removing successful results

#### Scenario: Capability data is unavailable
- **WHEN** a change depends on a device whose actual definition cannot be confirmed
- **THEN** the affected write fails before changing the hub, with a diagnostic identifying the affected model or device

### Requirement: Complete and fresh inventories
The service SHALL isolate inventory caches per connection, refresh a missing device once within a cache window, invalidate saved changes, and expose incomplete scans. Rule list failures SHALL NOT become empty lists. A reference check before deletion SHALL bypass cached rules.

#### Scenario: One rule cannot be read
- **WHEN** a search reads a rule with a missing node list or receives a timeout
- **THEN** successful results remain available and `unreadableGraphs` identifies the unresolved rule
- **AND** a variable delete with an incomplete scan fails without sending a deletion

### Requirement: Restricted diagnostics
The diagnostic tool SHALL limit methods to `getApiList`, `getBackupConfig`, `getBackupList`, `getBackupProgress`, `getDevList`, `getGraph`, `getGraphList`, `getLog`, `getVarConfig`, `getVarList`, `getVarScopeList` and `getVarValue`. Requests SHALL retain the existing timeout and text-size constraints.

#### Scenario: Unlisted method
- **WHEN** the diagnostic caller requests a method outside the list
- **THEN** the service returns a tool error without forwarding the method to the hub
