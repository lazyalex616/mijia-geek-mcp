# Mijia MCP worktree

The working branch is `refactor/remove-web` in the `lazyalex616/mijia-geek-mcp` fork. Its checked-in base contains the MCP-only service. Keep the migration on the personal branch. Do not edit the main checkout, upstream repository, issue tracker, published npm package, installed Skill or running service. The operator approved the fork branch, Docker installation on the Linux test VM, the native service cutover and read-only hardware verification. Publication and changes to real automations or devices require their own approval.

## Start here

Codex took over this worktree on 2026-12-19 at base `e598e5c`. The original OpenCode session delivered its handoff and returned to idle. Keep the Rust, OpenSpec and test files together. The MCP handshake name and client configuration key are `mijia-geek`. The repository and native executable remain `mijia-geek-mcp`. Released npm software is unchanged. The approved pilot now runs the native service. Subsequent source commits do not automatically replace it.

The owner granted standing approval for routine project work on the fork branch, including isolated tests, builds, commit, push and five-platform CI with macOS. Follow [AGENTS.md](AGENTS.md) without asking again for those operations. Keep release, retirement, live service changes and real mutations separate.

- [Proposal](openspec/changes/rewrite-mijia-in-rust/proposal.md), [architecture](openspec/changes/rewrite-mijia-in-rust/design.md) and [implementation checklist](openspec/changes/rewrite-mijia-in-rust/tasks.md). The five capability deltas are linked from the architecture document.
- Use `OPENSPEC_TELEMETRY=0`. `openspec status --change rewrite-mijia-in-rust` describes planning completeness. `openspec instructions apply --change rewrite-mijia-in-rust --json` shows accepted tasks and the next gates. Leave unchecked tasks open where runtime evidence is missing. Keep the change open until acceptance.
- `src/mcp/` and `src/core/` are the TypeScript reference. `scripts/rules.mjs` and `scripts/rule-file.mjs` implement the local file workflow. [Synthetic contracts](tests/fixtures/README.md) identify the reviewed snapshot and differences from the published package. The six Rust workspace members are under `crates/`.

## Maintenance review

The follow-up fixes distinguish calls refused before dispatch from missing receipts. One native writer holds `writer.lock` across planning, submission and reconciliation for each state directory. A failed read between steps cannot initiate compensation. Extension references participate in the hold on affected variables. A new draft blocked by an older operation stays editable. Expired or discarded drafts cannot block confirmation of a final save. The internal `Coordinator::acknowledge_partial` method requires the reviewed record and fresh evidence on the same hub. It does not initiate cleanup, resume a draft, expose a new tool or provide a public operator command.

Both clients retain a differing local rule body on pull and reject login or disconnect via `rules call`. RPC dispatch ignores same-ID notifications and malformed responses. Queued duplicate logins no longer report the requested endpoint as active. The native installer configuration parser accepts comments and blank lines. The TypeScript runtime recognizes the Docker manifest for version reporting.

The 2026-12-19 static pass covered all six Rust packages and test targets, both TypeScript configurations, ESLint, the 32-tool catalog comparison, script syntax, ShellCheck, actionlint and strict OpenSpec validation. The authorized offline round exercised HTTP 413 shutdown, unsent and lost writes, cross-process exclusion, expired drafts, intermediate read failures and file conflicts. Connection changes still serialize with mutations. Device details during write preparation now use a single ten-second budget. The HTTP adapter wipes its owned POST buffer on drop. Do not assume that SDK or transport buffers have the same lifetime. Live sessions require independent binding of the configured hub for writes. A read-only pilot confirmed the configured identity on one supported hub. This is not a general firmware compatibility claim.

The local changes cover incomplete inventories, serialized mutations, metadata and layout preservation, text conversion, device checks, draft persistence errors, client output, file synchronization, installers and release gating. Late scans cannot repopulate a cache invalidated during a save. Both clients check file identity and the previous bytes before replacing a local copy. The legacy client treats every interrupted reservation as confirmation-only, including records that predate the flag. Keep `ref/` unmodified and outside the build.

Static checks on Windows x64 with Rust 1.99.1 passed: `cargo metadata --locked --no-deps --format-version 1`, `cargo fmt --all -- --check`, `cargo check --workspace --locked --all-targets`, and `cargo clippy --workspace --all-targets --locked -- -D warnings`. The six private packages have the intended dependency edges. `mijia-rules` depends directly on `serde`, `serde_json`, `sha2`, `ryu-js` and `thiserror`. The TLS build uses the CMake supplied with Visual Studio Build Tools on this host.

ESLint, both TypeScript configurations, in-memory emit, Node syntax, Bash syntax, ShellCheck, PowerShell parsing, actionlint, local links, reference digests and strict OpenSpec validation also passed. The declaration-only catalog comparison matches 32 names, 64 schemas, 87 array item definitions and 23 defaults. The six paired exchanges validate against the static schemas. Read methods agree across the TypeScript allowlist, service enum and RPC adapter. These checks do not execute the handlers. Never use live automations, real login codes or private draft files as regression fixtures.

## Accepted decisions

- The TypeScript code now uses `writeSafety.ts` and `variableWrite.ts` to reconcile missing receipts before any compensation. Unresolved checks are in memory per manager and normalized endpoint. Draft reservations survive restarts. The Rust implementation also persists operations under `pending/`. Keep the original IDs; never repeat an unconfirmed mutation or infer ownership from presence alone.
- Native recovery holds a single journal entry through each operation and ties a draft submission to its original draft ID, graph ID, hub identity and expected contents. A matching read-back after a timeout confirms state without granting ownership. After explicit rejection only acknowledged, unchanged, unreferenced creations are eligible for compensation. A subsequent request that settles an older write stops without applying the new intent. A confirmed save with a failed local receipt still returns the saved ID and a warning. Legacy reservations without a known originating hub require review.
- Require `baseHash` for patch, text replacement, legacy JSON update, toggle and delete, including previews. Explicit moves and full layout also require `baseLayoutHash`. Both hashes exclude metadata. Checks narrow the external-app race but the hub cannot perform an atomic conditional save.
- Use a local cross-process store lock and a per-draft owner lock in Rust. Compose keeps `mijia-state` at `/var/lib/mijia-geek-mcp` with the original draft TTL. The legacy runtime must still run as a single writer. Do not run both versions against one state directory.
- Retire TypeScript only on this branch after native parity and acceptance. Preserve MIT attribution and the released npm distribution. Native artifacts are named `mijia-geek-mcp`. The fork's release workflow is a check-only rehearsal. No upstream changes, including issue #63.

## Implementation and gates

OpenSpec reports **33/36** complete. [Offline verification](docs/native-offline-verification.md) records the Windows and Ubuntu x64 results. Both transports list 32 definitions. By default the executable injects `Offline`. Explicit [gateway setup](deploy/README.md#physical-gateway-opt-in) enables the connector and verifies a preconfigured hub ID. The `rules` client can reach a separately configured HTTP endpoint.

- **6.2** still needs real scheduler and login-start evidence on the outstanding platforms. The Ubuntu run used a disposable user unit. Windows and launchd control paths used command substitutes.
- **6.3** passed on Linux amd64 and under ARM64 emulation. **6.4** still needs native ARM64 and macOS packaging checks. The personal branch includes a read-only rehearsal. macOS is manual only. Never push release tags.
- **7.4** requires explicit acceptance. Retain TypeScript, the existing Docker default, the reference contracts and the upstream MIT attribution.
- **Separate hardware gate.** Synthetic transport review does not establish a stable physical hub identity. Keep live credentials and devices out of the test suite. Do not enable writes based on a URL, IP address, connection generation or protocol session ID.

The offline suite uses only synthetic peers. Record deployment-specific settings privately. Do not commit addresses, device IDs, tokens or login material.
