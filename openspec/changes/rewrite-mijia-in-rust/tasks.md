# Tasks

Every path is relative to the repository root unless a crate is named. Follow the standing authorization in [AGENTS.md](../../../AGENTS.md) for local implementation, isolated tests, builds, commits, pushes and CI on the personal fork's `refactor/remove-web` branch. Use synthetic data, isolated state and fake peers for tests. Keep live hardware actions, release, cutover and archival separate.

## 1. Freeze compatibility before changing runtimes

- [x] 1.1 Record the accepted TypeScript revision and its differences from the published package in `tests/fixtures/README.md`. Verify every intentional change has a rationale and a scenario from these specs.
- [x] 1.2 Capture a synthetic MCP catalog and paired request/response examples in `tests/fixtures/mcp/` from `src/mcp/tools/` and `tests/mcp/`. Verify 32 distinct names, defaults, annotations, array items and result schemas against `specs/mcp-service/spec.md`.
- [x] 1.3 Create `tests/fixtures/rules/` from reviewed synthetic examples. Check all 26 reference kinds, unknown fields, empty ports, legacy notes, four date settings, ordering, coordinate changes, hashes and `.rule` headers against the TypeScript reference.
- [x] 1.4 Define fake-hub transcripts for reads, creation with variables, updates, deletes, lost responses and restored drafts in `tests/fixtures/hub/`. Verify the corpus contains no real addresses, codes, tokens, private device IDs or vendor bundles.

## 2. Establish boundaries and prove high-risk integrations

- [x] 2.1 Add `Cargo.toml`, `Cargo.lock`, toolchain policy, six workspace manifests and the entry points from `design.md`. Exclude `target/` from version control and image inputs. Confirm `cargo metadata --locked --no-deps --format-version 1` shows the intended six members and an acyclic dependency graph.
- [x] 2.2 Add the first domain IDs, error categories and injected read, connection, state and time interfaces in `mijia-rules` and `mijia-service`. Verify a fake implementation compiles without importing `mijia-gateway` or `mijia-mcp` and document allowed dependencies in `AGENTS.md`.
- [x] 2.3 Prove `rmcp` with one disconnected status call, one nested array schema and one schema-conformant error case in `crates/mijia-mcp/tests/compat.rs`. Require old client fixtures to accept both negotiated protocol versions and both transports before expanding the registry.
- [x] 2.4 Implement `mijia-gateway/src/protocol/` against synthetic, independently checked conformance vectors for the existing authentication, framing, authenticated encryption and compression. Verify accepted and rejected frames offline, check both exchange orderings, and obtain review of the adapter before permitting real hardware use.
- [x] 2.5 Implement `mijia-rules/src/revision.rs` early. Compare canonical bytes and both hashes with fixtures covering JS key order, rational values, negative zero, non-ASCII text, missing dimensions and reordered nodes. Stop if a current base hash changes unexpectedly.

## 3. Deliver a read-only service slice

- [x] 3.1 Implement `mijia-gateway/src/{transport,session,rpc}.rs` and fake-peer tests. Verify bounded pending calls, out-of-order replies, deadlines, cancel/close, one-time login, failed replacement, connection generations and disposal without a real network target.
- [x] 3.2 Implement `mijia-geek-mcp/src/{main,config,bootstrap}.rs` and `mijia-mcp/src/{stdio,http}.rs`. Verify CLI flags, gateway URL parsing, clean stdout, all existing environment names, 8 MiB POST handling, host/token checks and minimal `GET`/`HEAD /healthz` with isolated transport tests.
- [x] 3.3 Wire `mijia_status`, authentication, disconnect and a fake saved-rule read through both transports. Verify two HTTP clients share login, active streams survive idle sweeps, stale session IDs return 404 and ending a session leaves the other client connected.
- [x] 3.4 Implement `mijia-gateway/src/miot.rs` and `mijia-service/src/inventory.rs`. Add fixtures for missing versus offline devices, unavailable definitions, shared requests, forced refresh, cache eviction and malformed scans. Confirm no household identifiers are sent to the definition provider.
- [x] 3.5 Document native read-only invocation and explicit login boundaries in `deploy/README.md`. Review the examples against the exact validated flags and configuration names and mark unreleased commands accordingly.

## 4. Port the rule model independently of I/O

- [x] 4.1 Implement lossless native records, node registry and typed field updates in `mijia-rules/src/{model.rs,nodes/}`. Check all reference ports, extra fields, empty values and ordered outputs, including unsupported cards.
- [x] 4.2 Port tokenization, expressions, day filters, timers, macros and device resolution to `mijia-rules/src/text/`. Check forward and backward links in a combined add/replace and confirm malformed input has line-numbered diagnostics.
- [x] 4.3 Implement notes, deltas and raw fallback in `notes.rs` and `text/`. Require unchanged normalized JSON after export/import, including embedded header-like lines and unknown native fields. Document guaranteed and fallback forms in the project Skill's `references/rule-text-format.md`.
- [x] 4.4 Port structure, capability and variable checks to `validation/`. Compare ordered findings for valid logic chains, disconnected conditions, enum membership, unsupported ranges, action arguments, unknown variables, stale references and unavailable specifications with `tests/core/` and `docs/validator-compatibility-evidence.md`.
- [x] 4.5 Implement `layout/` and `diff.rs`. Check fixed cards, pinned full layouts, legacy dimensions, missing positions, isolated components, loops, note heights, new overlaps, ordering and advisory-only crossing estimates against `tests/core/layout.test.ts` and the compact text fixtures.
- [x] 4.6 Implement `mijia-service/src/query.rs` and read-side MCP tools. Check focused reads, IDs, graph metadata, incomplete scans, missing devices, log times and counts, variable scopes and the exact 12-method diagnostic list. Match all successful result schemas for summary and full reads.

## 5. Make all mutations explicit and recoverable

- [x] 5.1 Implement `mijia-state/src/{paths,atomic,drafts}.rs` and `mijia-service/src/drafts.rs`. Lock the store across reload and atomic replacement and hold a separate per-draft commit lock. Verify legacy file import, access restrictions, TTL, limits, duplicate retries, interrupted replacement, failed edits and two-process ownership using private local files without a database.
- [x] 5.2 Implement `mijia-service/src/plan.rs` for create, patch, replace, metadata, toggle, delete and variable intents. Check that every preview and invalid edit produces zero mutation calls and valid edits share their candidate with commit.
- [x] 5.3 Implement the per-hub write coordinator in `commit.rs`. Verify competing patch and file updates, a delete racing a variable reference, replacement during a queued edit, and release of the queue on rejection. Verify independent reads remain concurrent.
- [x] 5.4 Add create and draft commit with fixed IDs and disabled placeholders. Verify resume after interruption, rejected collisions, no duplicate rule after a lost receipt, and preservation of other variables when only part of a batch succeeds.
- [x] 5.5 Route patch, text replacement, legacy JSON update, toggle and delete through the same coordinator. Reject missing, invalid or stale `baseHash` for all five tools and previews; require `baseLayoutHash` for moves and full layout. Verify no-op suppression, fresh checks, unchanged metadata, one final save, cleanup only on confirmed rule deletion and accurate partial-success messages.
- [x] 5.6 Implement `mijia-state/src/pending.rs` and reconciliation. Inject failure before and after each side effect and verify the resulting receipt, blocked resources, restart behavior and absence of blind retries or deletion of unconfirmed resources. Document the recovery procedure and external-writer limits in `deploy/README.md`.
- [x] 5.7 Complete `mijia-mcp/src/{catalog.rs,tools/,result.rs}` and the project Skill guidance. Compare all 32 tool schemas and result shapes against section 1, including validation versus operation failure, Chinese descriptions, UTF-8 limits and truncated success receipts. Document any approved intentional differences.

## 6. Replace operational tooling and packaging

- [x] 6.1 Implement `mijia-mcp/src/client.rs` and `mijia-geek-mcp/src/files.rs`. Verify pull, status, push, dry-run, direct calls and read-only round-trip checking against a fake server. Include CRLF, embedded metadata, optional layout headers, multiple consecutive pushes, changed bases, conflicting IDs and incomplete receipts in CLI tests.
- [x] 6.2 Update `deploy/install-local.ps1` and `deploy/install-local.sh` for native paths without automatic takeover. Verify quiet Windows startup, macOS launchd and Linux user units in disposable environments, including paths with spaces, service identity, uninstall scope and examples that never print secrets.
- [x] 6.3 Add the native stages to `Dockerfile`, `deploy/docker-compose.yml`, `.dockerignore` and `deploy/.env.example`. Retain the `mijia-state` volume at `/var/lib/mijia-geek-mcp`. Verify non-root health checks, graceful shutdown, container replacement and recovery of drafts and pending operations on Linux x64 and arm64 images without Node.js or a real gateway.
- [x] 6.4 Add native build, package and compatibility jobs under `.github/workflows/` and `.github/actions/`. Verify Windows x64, Linux x64/arm64 and macOS x64/arm64 digests and disconnected smoke results; keep macOS independent of routine checks. Verify manual and fork workflows cannot publish.
- [x] 6.5 Update `README.md`, `deploy/README.md`, `AGENTS.md` and the repository Skill for native commands, mandatory revisions and `.rule` syntax. Document migration from `npx`, `node .../cli.js`, JS imports, stdio and shared HTTP clients. Verify distribution references point to the personal fork and `oh-my-sage-mcp` remains independent.

## 7. Integration and retirement gates

- [x] 7.1 Require `cargo fmt --all -- --check`, `cargo check --workspace --locked --all-targets` and `cargo clippy --workspace --all-targets --locked -- -D warnings` to pass in the approved build environment. Confirm there are no unexpected dependencies from the rules crate to infrastructure.
- [x] 7.2 Require operator or approved CI evidence for `cargo test --workspace --locked`, protocol fixtures, client compatibility, shutdown, crash recovery and packaged binaries. Check an offline workload matching `docs/mcp-efficiency-plan.md` for call counts, payload size, memory and latency; explain every significant regression using comparable measurements.
- [x] 7.3 Rehearse replacement and rollback in an isolated environment. Verify a single active writer, retained drafts, unchanged client endpoints and explicit handling of pending writes. Record the hardware compatibility sign-off as a separate operator gate without conducting live device tests in this workflow.
- [x] 7.4 After explicit acceptance, retire superseded runtime sources, npm-only build scripts, old CI jobs and redundant dependencies in the native line. Verify a clean build and packaged execution without Node, confirm coverage has moved to native tests, and retain compatibility fixtures, attribution and the previous published release.

## Workflow follow-up

- The owner approved routine isolated testing, the Linux test VM, branch commits and pushes, packaging and five-platform CI including macOS and retries. See [verification evidence](../../../docs/native-offline-verification.md) for actual service manager checks and their limits. Linux amd64 and native ARM64 containers passed replacement. The approved deployment passed read-only verification. Keep physical writes outside these tests and require explicit deployment opt-in, endpoint binding and verified device identity.

- The owner explicitly approved 7.4 and replacement of the designated service. The native implementation, Docker target, installers and CI use the Rust binary. Historical TypeScript paths above refer to the [pre-retirement snapshot](https://github.com/lazyalex616/mijia-geek-mcp/tree/4cfe6af). Preserve that history, the compatibility fixtures and the previous public package.

- Keep the change open until the implementation has been reviewed. Archive only on request after the acceptance evidence is available.
- Use `mijia-geek-mcp` for native assets. Only `lazyalex616/mijia-geek-mcp` is an eligible GitHub release destination. Publishing, deployment and service switches still need separate approvals. Leave the upstream project, its issues and the published npm package alone.
