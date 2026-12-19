# Proposal

## Why

The project now has one job: let MCP clients inspect and safely change Mijia automations. A native Rust service can run on a desktop or NAS without Node.js and give every editing path the same rules for validation, concurrent changes and recovery after an uncertain write.

## What Changes

- Replace the TypeScript runtime, gateway client, rule tools, MCP server and operational Node scripts with one Rust executable per platform. Keep the source of truth for automations on the hub. The service never executes household automations itself.
- Retain the 32 existing `mijia_*` tools, both transports, Chinese tool guidance, structured results, the compact text format, saved rule files and private drafts. Keep the client-loaded `mijia-automation` Skill.
- **BREAKING for unversioned edits:** require `baseHash` for every change to an existing rule, including preview, rename, toggle and delete. Require `baseLayoutHash` as well for explicit moves or full layout. Keep creation and read-only inspection independent of a previous revision.
- Check the intended change against fresh data, preserve metadata and reconcile lost replies with reads. Pause affected writes until resolved. Lock shared drafts across processes and persist them on a private Docker volume without a database.
- Use the maintained TypeScript implementation and synthetic fixtures as the migration reference. Replace a subsystem only after its behavior is accounted for. Keep a single writer during cutover.
- **BREAKING for in-process consumers:** a native executable cannot return a JavaScript `McpServer` from `createServer()`. Keep `oh-my-sage-mcp` intact. Document the transition to a subprocess or HTTP client. After parity and acceptance retire the old runtime on the fork branch only. Prepare `mijia-geek-mcp` for a separate GitHub release on the personal fork.

## Capabilities

### New Capabilities

This is the first OpenSpec inventory. These contracts cover existing behavior as well as the proposed native runtime and stronger write guarantees.

- `mcp-service`: tool discovery, call results, stdio and shared HTTP service behavior.
- `gateway-session`: hub login, connection ownership, device capabilities and reliable reads.
- `rule-model`: lossless rule editing, validation, search, layout and identity.
- `automation-writes`: previews, serialized writes, variables, durable drafts and recovery.
- `native-distribution`: standalone execution, file synchronization, installation and migration.

### Modified Capabilities

None. No main specifications existed when this change was opened.

## Impact

The proposed migration replaces the runtime under `src/core/` and `src/mcp/`, ports `scripts/rules.mjs` and the rule round-trip checker, and eventually changes the build, installers, Docker image, CI and release assets. It needs contract fixtures based on `tests/`, the Skill, and the current protocol behavior. Vendor files under `ref/` stay reference-only.

Local implementation is approved on `refactor/remove-web` in `lazyalex616/mijia-geek-mcp`. Leave `allocnode/oh-my-sage`, its issues and releases, the installed Skill and the old npm package untouched. Commits, pushes, publication, service changes, gateway access and device operation require separate authorization. A new rule language, an automation simulator, a setup wizard and a browser UI are outside the migration.
