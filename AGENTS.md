# AGENTS.md - mijia-geek-mcp

## Project Overview

The Rust workspace is the only runtime on this branch. It provides a native MCP server for Xiaomi Mijia automation graphs, variables and device information. Preserve the upstream MIT attribution, private workspace packages and the historical release. Keep `ref/` outside builds and tests. The only eligible distribution repository is the personal fork.

| Package | Responsibility |
|---|---|
| `mijia-rules` | Pure graph records, syntax, revisions, layout and validation |
| `mijia-service` | Coordinated reads and writes, recovery, inventory, drafts and common gateway URL parsing |
| `mijia-gateway` | WebSocket connection, authentication, RPC and public model definitions |
| `mijia-state` | Atomic files, access checks, locks and durable journal |
| `mijia-mcp` | MCP tools, schemas, stdio, Streamable HTTP and client |
| `mijia-geek-mcp` | CLI, server composition, shutdown and local files |

## Scope and checks

Work on `refactor/remove-web` in the personal fork only. Follow `openspec/changes/rewrite-mijia-in-rust/` and `HANDOFF.md`. Keep the upstream repository and published npm package unchanged. Rust 1.99.1 is the initial stable compiler baseline. Use resolver 3, edition 2024 and the workspace lockfile. All workspace crates are private.

The binary selects the gateway, private state, MCP and service adapters. Each adapter may depend on `mijia-service` and `mijia-rules`, never on another adapter. The service depends only on the rules crate within the workspace. Rules contain pure code without networking, files, clocks or an async runtime. Place transport-independent test contracts under `tests/fixtures/` and keep private exports outside the repository.

The owner has approved routine fixes, static checks, isolated executable tests and temporary services, native packaging, commits and pushes to this fork's `refactor/remove-web` branch, and read-only five-platform CI including macOS and retries. Reuse that approval within this scope. Use synthetic peers and disposable state for testing. Keep private deployments, credentials, real hardware writes, publication, tags and default-branch changes outside routine CI. The owner authorized retiring the former runtime on this branch.

Run `cargo metadata --locked --no-deps --format-version 1`, `cargo fmt --all -- --check`, `cargo check --workspace --locked --all-targets`, `cargo clippy --workspace --locked --all-targets -- -D warnings` and `cargo test --workspace --locked`. Keep `baseHash` mandatory on every existing-rule change. Require the layout revision for moves. Resolve missing write responses by reading the original hub, never by replaying mutations or removing unconfirmed resources.

The development binary is `mijia-geek-mcp`; `--http` selects the shared transport. `rules pull`, `rules status`, `rules push`, `rules check` and `rules call` are client operations against `OH_MY_SAGE_URL`, never static validation commands. Keep the `.rule` ID and `# base:` header, and forward `# layout:` when present. Follow the [migration guide](deploy/README.md#native-file-commands-and-installation-inspection).

## Compatibility

- `mijia-geek-mcp` is the executable, `mijia-geek` is the server handshake and recommended client key. Keep existing `OH_MY_SAGE_*` variables, state path, service labels and volume. Old users can replace their command with the binary or keep the shared endpoint.
- Review all 47 schemas in `tests/fixtures/mcp/catalog.json` when changing tools. This catalog is embedded by the server. Keep the README tool list and `.agents/skills/mijia-automation/` synchronized. Check packaged binaries with `python -I tests/fixtures/mcp/package.py <executable> <version>`. Python is used only for acceptance tests.
- Device preferences belong only to a verified hub. Keep them in the private volume, never inside automations. Default health checks omit backups before loading their cards. Capability definitions and online flags are not live attribute samples.
- Read `structuredContent` and distinguish tool failure from `valid=false`. Preserve unknown fields and original node IDs. Use raw text when shorthand cannot preserve wiring or metadata. New IDs must contain only ASCII letters and digits. Reject ambiguous links.
- Keep logic and layout hashes independent. After any external edit read fresh metadata and revisions. Never automatically replay a mutation, guess a missing device, rebind an existing card, or delete an unconfirmed resource.
- Login is disabled by default. Background login requires an explicit opt-in and a fixed verified hub. Never expose account credentials or one-time inputs through MCP. Preserve authentication and Host checks. Use placeholders in examples. Never commit real credentials, device IDs, private endpoints, rules or snapshots. Runtime logs and regression tests must not contain login codes.
- Ordinary CI checks Linux. A dedicated `[native-check] ` commit or manual workflow requests the full native rehearsal. Keep macOS out of routine pushes. Never push version tags or publish packages as part of validation.
- Read [HANDOFF.md](HANDOFF.md) and the [deployment guide](deploy/README.md) before changing an installation. Keep real device writes and live service changes separate from automated tests.

## Observation boundary

Device reads must use the pinned, authorized local gateway session. For explicitly bound VRF units, use only the local miIO client of the verified parent. Never use the generic HA climate service, synthesize proxy IDs, or substitute a cloud fallback. Never substitute the generic cloud-first client. Native MIPS uses its own approved certificate and exact pinned gateway. Independent VRF access requires a protected parent token and explicit inventory. Do not start a second client with the live identity. Keep private materials out of logs, command arguments, test fixtures, and Git. The optional HA adapter defaults to reads, routes and events. Only a provisioned, authenticated local transport may dispatch a validated operation on its exact per-hub allowlist. Never retry uncertain writes. No credentials or service addresses belong in tool arguments. Use only synthetic fixtures in CI. Keep both pairing files, automation data, state history and real entity names out of Git. Do not start a new hub session to test an adapter. `allowHa` defaults to false. Label optional entity cache values and keep them out of rule condition evaluation. Never infer historical causes from current state.
