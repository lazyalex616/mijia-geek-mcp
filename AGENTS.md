# AGENTS.md - mijia-geek-mcp

## Project Overview

This Model Context Protocol (MCP) server connects AI assistants to a Xiaomi Mijia gateway over WebSocket with ECJPAKE authentication. Clients call tools to inspect devices and manage automation rules and variables.

- `crates/` contains the native runtime. Start in `crates/mijia-geek-mcp/src/`. Cross-language compatibility cases live in `tests/fixtures/`.
- `src/core/` contains the legacy gateway client, rule operations, validators and types.
- `src/mcp/` defines the CLI, transports and tool schemas.
- `tests/core/`, `tests/mcp/` and `tests/cli/` cover the core, transports, tools and file workflow.

## Native migration

Work on `refactor/remove-web` in the personal fork only. Follow `openspec/changes/rewrite-mijia-in-rust/` and `HANDOFF.md`. Keep the upstream repository and published npm package unchanged. Rust 1.99.1 is the initial stable compiler baseline. Use resolver 3, edition 2024 and the workspace lockfile. All workspace crates are private.

The binary selects the gateway, private state, MCP and service adapters. Each adapter may depend on `mijia-service` and `mijia-rules`, never on another adapter. The service depends only on the rules crate within the workspace. Rules contain pure code without networking, files, clocks or an async runtime. Place transport-independent test contracts under `tests/fixtures/` and keep private exports outside the repository.

The owner has approved routine fixes, static checks, isolated executable tests and temporary services, native packaging, commits and pushes to this fork's `refactor/remove-web` branch, and read-only five-platform CI including macOS and retries. Reuse that approval within this scope. Use synthetic peers and disposable state for testing. Keep private deployments, credentials, real hardware writes, publication, tags and default-branch changes outside routine CI. Native migration acceptance remains a separate decision.

Run `cargo metadata --locked --no-deps --format-version 1`, `cargo fmt --all -- --check`, `cargo check --workspace --locked --all-targets`, `cargo clippy --workspace --locked --all-targets -- -D warnings` and `cargo test --workspace --locked`. Keep `baseHash` mandatory on every existing-rule change. Require the layout revision for moves. Resolve missing write responses by reading the original hub, never by replaying mutations or removing unconfirmed resources.

The development binary is `mijia-geek-mcp`; `--http` selects the shared transport. `rules pull`, `rules status`, `rules push`, `rules check` and `rules call` are client operations against `OH_MY_SAGE_URL`, never static validation commands. Keep the `.rule` ID and `# base:` header, and forward `# layout:` when present. Follow the [migration guide](deploy/README.md#native-file-commands-and-installation-inspection).

## Legacy TypeScript Commands

```bash
# MCP development
npm run build            # Runs build:mcp and writes to dist/mcp
npm link                 # Link oh-my-sage-mcp globally to test a local build (users install from npm)
npm run build:npm        # Assemble the oh-my-sage-mcp package in dist/npm ("private": true unless --publishable is passed to the builder; publication is a separate owner decision)

# Quality checks
npm run lint             # ESLint for source, scripts and tests
npx tsc --noEmit         # Check sources and tests with the MCP compiler options
npx tsc --noEmit -p tsconfig.mcp.json   # MCP build type check

# Testing
npm run test:unit        # node:test via tsx, runs .test.ts and .test.mjs files
npx tsx --test <file>    # Run a single test file
```

**Note**: No Jest/Vitest. Unit tests use the built-in `node:test` runner through `tsx` and never touch a real gateway. There is no plain `npm test` script; use `test:unit`.

## MCP Development

**Building**: `npm run build:mcp` outputs to `dist/mcp/`. `dist/mcp/mcp/cli.js` is the command-line entry (package `bin`, Docker `CMD`, `deploy/install-local.*`); `dist/mcp/mcp/index.js` only exports `createServer` and friends and starts nothing when imported (run directly it still forwards to `cli.js` so services installed by older versions keep working)

**Global command**: users get `oh-my-sage-mcp` from npm (`npx -y oh-my-sage-mcp` or `npm install -g`); `npm link` is only for testing a local build

**Local testing**: `oh-my-sage-mcp` (stdio mode, default)

**HTTP mode**: `oh-my-sage-mcp --http` (or `MCP_TRANSPORT=http`) serves Streamable HTTP at `/mcp` plus `GET /healthz`. One long-lived process shares a single gateway login and draft store across all client sessions, so the one-time passcode survives client restarts. Env: `MCP_HTTP_HOST` (default `127.0.0.1`), `MCP_HTTP_PORT` (default `3790`), `MCP_AUTH_TOKEN` (required when not bound to loopback), `MCP_ALLOWED_HOSTS`, `MCP_SESSION_TTL_MINUTES`. Implementation in `src/mcp/http.ts`.

**Deployment modes** (user picks one at install; details in `deploy/README.md`):
- stdio: client spawns the process (default; heavy concurrency spams `MaxListenersExceededWarning` because of the MCP SDK stdio client's per-request `drain` listeners — log noise only, tools still succeed)
- Local PC service: `deploy/install-local.ps1` (Windows Scheduled Task) or `deploy/install-local.sh` (launchd / systemd --user), loopback only
- Private server: `Dockerfile` + `deploy/docker-compose.yml` + `deploy/.env.example`

**Docs layout**: `README.md` covers what the tools do, two installation commands (`npx add-mcp ...` for the MCP config and `npx skills add ...` for the Skill), the persistent service, upgrades and removal. Keep parameter tables, Docker steps, client configuration examples, environment variables and troubleshooting in `deploy/README.md`. `add-mcp` writes stdio `env` and HTTP `headers` for Claude Code, Cursor and OpenCode, preserving JSONC comments; it needs an interactive terminal unless `-a <agent> -y` is given.

**User-specific values in docs**: never write a concrete gateway IP, server IP, token, API key or passcode into anything a user copies (config blocks, commands, prompts to paste into an AI Agent, `.env.example`). Use placeholders such as `http://<网关 IP>`, `<服务器 IP>`, `<访问密码>`, `<登录码>`; a concrete value may appear only in prose as "例如 …". `.env.example` files leave required values empty so a forgotten field fails loudly instead of pointing at someone else's network.

Keep `package.json` private. The TypeScript package builder, smoke action and Node CI remain for legacy compatibility only. The server version comes from the package or workspace manifest. The fork's `release.yml` is a read-only native build rehearsal with opt-in macOS checks. It must never publish to npm or create releases. Native publication is a separate decision targeting the personal fork exclusively. The fork default branch still has the previous tag-triggered release workflow. Never push or mirror `v*` tags to the fork. Use workflow dispatch or a dedicated `[native-check] ` commit to opt into macOS checks.

**Naming**: the MCP server reports `serverInfo.name` `mijia-geek` (formerly `oh-my-sage`), and client examples use `mijia-geek` as the entry key and `add-mcp -n`. The repository, Rust workspace and native executable keep the name `mijia-geek-mcp`. For compatibility the npm package and bin `oh-my-sage-mcp`, the `OH_MY_SAGE_URL` / `OH_MY_SAGE_TOKEN` / `OH_MY_SAGE_STATE_DIR` variables, the `oh-my-sage` state directory, the installers' default task/unit names and `com.oh-my-sage.*` launchd labels, and the Compose service/container/image names stay unchanged.

**Configuration** (stdio; users run the published npm package through `npx`):
```json
{
  "mcpServers": {
    "mijia-geek": {
      "command": "npx",
      "args": ["-y", "oh-my-sage-mcp"],
      "env": { "GATEWAY_URL": "http://<网关 IP>" }
    }
  }
}
```

Client config shapes differ. `mcpServers` (`command` string + `env`) is the primary form shown in the docs; HTTP clients take `{"url": "http://127.0.0.1:3790/mcp", "headers": {"Authorization": "Bearer <token>"}}`. Some clients nest under their own key instead — for example OpenCode 2 uses `"mcp": { "servers": { "<name>": { ... } } }` with `"type": "local"`/`"command": [...]`/`"environment"`, and `"type": "remote"` with `"oauth": false` for HTTP (the installers print this shape).

**Client-agnostic docs**: this project targets any MCP host, not one client. Never make a single client the default voice or assume its config schema; a concrete client is fine only as a short labelled example alongside the generic form.

**Tool count**: 32 tools registered in `src/mcp/tools/` (auth 3, device 3, graph 13 + graph draft 6, variable 6, misc 1). Keep the README tool table in sync when adding or removing one.

**Output size**: tools return compact output by default. `mijia_get_graph` and `mijia_get_device` default to `detail="summary"`; pass `detail="full"` or `node_ids` for full objects. Prefer the compact rule text format (`.agents/skills/mijia-automation/references/rule-text-format.md`, shipped with the Skill; `docs/rule-text-format.md` is only a pointer; parser in `src/core/tools/ruleText.ts`): `mijia_get_graph format="text"` or `focus` to read, `mijia_patch_graph` with `add`/`replace`/`note`/`variables` to edit in one call, `mijia_put_graph_text` for whole-file sync (`scripts/rules.mjs`). Any change to the text format must keep the JSON -> text -> JSON round trip lossless; `nodesToText` falls back to a per-node `+{diff}` or `raw` line rather than dropping data. `mijia_update_graph` (full replace) is kept for compatibility. Card layout lives in `src/core/tools/layout.ts` (`arrangeNodes`: layered layout for new rules, incremental placement that never moves existing cards, collision re-check; `layoutReport` for overlap/edge-through-card/crossing estimates). `graphHash` ignores `cfg.pos` by design; position changes are tracked separately by `layoutHash` / `positionChangedIds` (`src/core/tools/graphHash.ts`), so a position-only patch is saved and guarded by `baseLayoutHash`. Never make `graphHash` include coordinates. Gateway reads go through `src/core/tools/gatewayCache.ts`: device list cached 30 s (forced refresh when a did/name is missing), rule scans cached by `getGraphList` `lastUpdateTime`; call `invalidateGraph` after any write/delete, and use `scanGraphs({fresh:true})` for safety checks such as variable deletion. Independent gateway requests should be issued with `Promise.all`; the gateway handles concurrent requests. Both validators accept a saved rule `id`; `mijia_validate_graph_capabilities` reports problems via `valid=false`, not `isError`.

## Skill System

The MCP host loads the `mijia-automation` Skill for creating and editing automation rules. Keep `.agents/skills/mijia-automation/SKILL.md` and its linked references consistent with the registered tool names and input schemas.

## Code Conventions

### Imports
```typescript
// External libs first, then internal
import { z } from 'zod';
import { createGatewayManager } from '../core/index.js';
```

### TypeScript
- Strict mode enabled - handle nulls explicitly
- Prefer `interface` over `type` for objects
- Explicit return types on exported functions
- `any` acceptable for gateway API responses (pragmatic)

### Tool Definitions (`src/mcp/tools/`)
- Use `zod` schemas with `.describe()` for LLM
- Tools never throw: Core functions return `{ success: boolean, ... }`; MCP tools convert failures into an `isError` result
- Wrap gateway calls in try/catch, return `{ success: false, error: string }`

### Naming
- Files: camelCase for utilities
- Interfaces: PascalCase
- Constants: UPPER_SNAKE_CASE  
- Tool names: snake_case strings

## Environment

Set `GATEWAY_URL` in the MCP client or pass the gateway address to `mijia_auth`. The gateway has no default address. For Docker, copy `deploy/.env.example` to `deploy/.env` and follow `deploy/README.md`.

## Comments

Chinese comments are used throughout - match existing style.
Use section dividers: `// ==================== Section Name ====================`
