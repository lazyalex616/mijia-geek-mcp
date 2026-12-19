# Native distribution

## Purpose

Operators can run the Mijia service and synchronize local rule files without installing a language runtime or converting existing automations.

## ADDED Requirements

### Requirement: Native execution
For each supported target the release SHALL provide one native executable for stdio, HTTP and the rule-file client. The native path SHALL require no Node.js, npm, JavaScript service, external database or model key. `--help` and `--version` SHALL exit without network access. A container SHALL use the same service behavior and expose the same health contract.

#### Scenario: Clean machine
- **WHEN** a user with no Node.js installation selects a matching native build and launches it with no arguments
- **THEN** the client can initialize over stdio, discover the catalog and read disconnected status without a hub login

#### Scenario: Private container
- **WHEN** the service runs as a non-root container with the documented address, authorization settings and a writable persistent state directory
- **THEN** clients can use `/mcp` on the configured port and a replacement container using the same named volume retains nonexpired drafts and pending operations without saving a login code

### Requirement: File workflow compatibility
The native command SHALL support `rules pull`, `rules status`, `rules push`, `rules push --dry-run`, `rules call` and a read-only round-trip check. It SHALL retain `OH_MY_SAGE_URL`, `OH_MY_SAGE_TOKEN`, custom directories, UTF-8 `.rule` files and ID, name, enable and base headers. The client SHALL round-trip the optional layout header, require a base and use structured results when available. Only leading comments supply metadata.

#### Scenario: A second push after editing
- **WHEN** a user pulls a rule, edits its text and successfully pushes it twice
- **THEN** the file retains its ID, name, enabled state and embedded note text, and each subsequent push uses the last confirmed hash
- **AND** both `id` on reads and `graphId` on write receipts are understood

#### Scenario: A file predates layout headers
- **WHEN** a client edits rule logic using a valid `# base:` header without `# layout:`
- **THEN** the update retains the current positions and rewrites both revisions from a complete receipt
- **AND** a stored layout revision is never discarded or replaced by a guessed value

#### Scenario: Unreliable file input or receipt
- **WHEN** a header is ambiguous, the rule ID is missing or `undefined`, the body has no nodes or the base is stale
- **THEN** the client reports the issue without clearing the rule or overwriting the file
- **AND** a truncated or mismatched receipt never causes the client to replace the file or retry a write implicitly

#### Scenario: Preview
- **WHEN** `rules push --dry-run` reports a proposed diff
- **THEN** it surfaces validation issues and warnings while preserving the local file, its base and the gateway's state

### Requirement: Migration preserves existing installations
Existing published packages and their in-process APIs SHALL remain installable independently of native delivery. Migration SHALL be opt-in with instructions for existing stdio, local-service and HTTP users. The installer SHALL preserve unrelated client configuration, avoid silent registration of a second service and never print a configured access token.

#### Scenario: Old client configuration
- **WHEN** an operator has an existing service and reviews a native upgrade
- **THEN** the operator sees the target executable, service name, endpoint, state path and need for a fresh login before switching; inspecting the upgrade does not stop the active process

#### Scenario: JavaScript library consumer
- **WHEN** a client imports the published JavaScript server factory
- **THEN** the previous package remains usable and the migration guide identifies the explicit change to stdio or HTTP required for the native release

### Requirement: Fork-only native release
The native line SHALL use the `mijia-geek-mcp` executable and distribution name. Its release destination SHALL be `lazyalex616/mijia-geek-mcp` on GitHub and require explicit approval. It SHALL preserve upstream attribution, license, repository, issue state and public npm package. The superseded TypeScript runtime SHALL be removed exclusively on the fork branch after the migration gates pass.

#### Scenario: An approved native artifact is ready
- **WHEN** the operator approves a verified native build for publication
- **THEN** only the personal fork is a release target and no workflow publishes, deprecates, deletes or replaces `oh-my-sage-mcp`

### Requirement: Rollback and artifact identity
Artifacts SHALL identify their OS, architecture, build version and integrity digest. A migration SHALL retain a path back to a known published build with its original configuration and compatible drafts. A rollback SHALL NOT reapply, delete or restore live automations on the hub.

#### Scenario: Release rehearsal or rollback
- **WHEN** a manual or fork build runs
- **THEN** it can validate packages without publishing to any registry or creating a release
- **AND** if the operator rolls back a deployment, the current writer is stopped before the previous writer starts, with any unresolved operations held for reconciliation
