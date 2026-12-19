# Design: native Mijia automation service

## Context

The baseline is the MCP-only checkout rooted at `e598e5c` plus the local maintenance changes and accepted write policy. The published `oh-my-sage-mcp@0.2.0` is a separate compatibility reference. Record the reviewed source revision or a digest of the relevant files with each synthetic fixture set. Never treat an unreleased edit as evidence of what a deployed server does.

The hub stores and runs automations. The AI host interprets requests and loads the Skill. This program translates, validates and saves rules. In particular, a client may send a one-line edit while the hub receives an entire graph. The hub can return nodes and configuration in different calls. Its observed interface has no atomic compare-and-save operation.

Start with [the proposal](proposal.md) and the five observable contracts: [MCP](specs/mcp-service/spec.md), [gateway](specs/gateway-session/spec.md), [rules](specs/rule-model/spec.md), [writes](specs/automation-writes/spec.md) and [distribution](specs/native-distribution/spec.md).

## Goals / Non-Goals

**Goals:** ship one native program per target, run the rule engine offline with supplied facts, keep client configuration stable where the executable path permits it, and make each real mutation attributable to one validated plan. Preserve the short AI interaction: one focused read and one change call, with optional preview.

**Non-goals:** running home automations on the PC, adding a second daemon, executing household rule expressions locally, introducing a database service, designing a new high-level language, or changing public names as a side effect of the port. The packaging transition and any future setup wizard are independent decisions.

## Decisions

### 1. One Cargo workspace, six crates, one process

Use Rust 2024 with resolver 3, a root `Cargo.toml` and a committed `Cargo.lock` when implementation begins. One executable starts one Tokio runtime in server mode. Keep domain computation synchronous. Cargo enforces the boundaries below; a directory-only layout cannot prevent a tool handler from importing the hub client. Separate services would introduce extra authentication, failure modes and deployment work for a single shared connection.

```text
Runtime flow

  AI host with Skill                 local .rule files
      | stdio or /mcp                      | rules subcommands
      v                                    v
  MCP server adapter <--- Streamable HTTP client in CLI mode
      |
      v
  application services -------> pure rules and device types
      |         |          |
      |         |          +--> draft and recovery storage
      |         +-------------> public MIOT definitions by model URN
      +-----------------------> one authenticated hub connection

Compile-time dependencies (A -> B means A imports B)

  mijia-geek-mcp -> mijia-mcp, mijia-service, mijia-gateway, mijia-state
  mijia-mcp      -> mijia-service, mijia-rules
  mijia-gateway  -> mijia-service, mijia-rules
  mijia-state    -> mijia-service, mijia-rules
  mijia-service  -> mijia-rules
  mijia-rules    -> no other workspace crate
```

| Workspace member | Main files under `src/` | Owns | Reference in this checkout |
| --- | --- | --- | --- |
| `crates/mijia-rules` | `model.rs`, `nodes/`, `text/`, `notes.rs`, `validation/`, `layout/`, `revision.rs`, `diff.rs` | Lossless graph data, parsing, rendering, static checks, layout, comparison | `src/core/types/`, `src/core/tools/{base,ruleText,ruleNote,layout,graphHash}.ts` |
| `crates/mijia-service` | `ports.rs`, `inventory.rs`, `query.rs`, `plan.rs`, `commit.rs`, `drafts.rs`, `errors.rs` | Use cases, cache policy, read snapshots, mutation ordering and reconciliation | `src/core/tools/{graph,graphEdit,graphText,variable,capabilityValidation,gatewayCache}.ts` and draft commit handling |
| `crates/mijia-gateway` | `protocol/`, `transport.rs`, `session.rs`, `rpc.rs`, `miot.rs` | Hub protocol and the separate public model-definition client | `src/core/gateway/`, `src/core/tools/{device,misc}.ts` |
| `crates/mijia-state` | `paths.rs`, `drafts.rs`, `atomic.rs`, `pending.rs` | Private, restart-safe files and process locks | `src/mcp/tools/graphDraft.ts` |
| `crates/mijia-mcp` | `catalog.rs`, `tools/`, `result.rs`, `stdio.rs`, `http.rs`, `client.rs` | Protocol schemas, tool registration, result limits, session management and remote client | `src/mcp/{server,http,utils}.ts`, `src/mcp/tools/` |
| `crates/mijia-geek-mcp` | `main.rs`, `config.rs`, `bootstrap.rs`, `files.rs` | Composition, CLI dispatch, process signals and local file handling | `src/mcp/{cli,config,index}.ts`, `scripts/{rules,rule-file}.mjs`, `scripts/check-rule-text.mts` |

Each library has a `lib.rs` with a small explicit public surface. Only the executable selects concrete adapters. No dynamic plugin loader, global client or generic service locator. CI checks workspace edges with `cargo metadata`. The pure rules crate has no transport, file, clock, async runtime or MCP dependency.

### 2. One input model with a lossless boundary

Use newtypes for `GraphId`, `NodeId`, `Did`, `Scope`, `VariableId`, `ContentRevision` and `LayoutRevision`. IDs stay strings, including numeric-looking IDs. Use `Vec` for nodes and ordered links. Preserve the incoming representation with `serde` and `serde_json` using ordered maps and lossless number handling. Decode known fields into typed views and keep extension fields at each level. Preserve missing, explicit null, empty array and empty object separately. An edit uses `Keep`, `Set(value)` or `Remove` so deserialization cannot turn omission into deletion.

Keep the native representation authoritative for untouched fields. Re-encoding every node from a closed Rust enum would drop future firmware data. Known card kinds use a static registry grouped by devices, time, flow, logic, notes and variables. Each entry describes fixed or dynamic ports, supported shorthand and local checks. Unknown cards can round-trip unmodified; refuse an edit that would require guessing their behavior. A check requiring facts that are absent returns a diagnostic. The registry does not claim to simulate a hub.

Text processing: tokenize with line/column spans, parse declarations and notes, expand macros, resolve names and ports against the complete graph, apply differences, then validate. Keep forward references across `add` and `replace`. Treat expressions as data. Verify shorthand by decoding it against the same context; use `+{...}` or `raw` for just the affected node if identity changes. Restore `cfg.pos` by ID and `cfg.simplified` by ID and kind when omitted. Formats and examples come from `.agents/skills/mijia-automation/references/rule-text-format.md`.

**Revision compatibility is a release gate.** `src/core/tools/graphHash.ts` is the reference. For content remove only `cfg.pos`, recursively order object keys as JavaScript does and retain array order. For layout sort pairs by ID, using the existing string encoding of `[x,y,width,height]` or the empty marker. Both use the first 16 lowercase hexadecimal characters of SHA-256 over the existing UTF-8 serialization. Cover UTF-16 key order, numeric-looking keys, non-ASCII strings, missing dimensions, negative zero, fractions and exponent formatting. Check ECMAScript number rendering with `ryu-js` against fixtures. Ordinary sorted Rust JSON alone is insufficient. Reject edits requiring lossy conversion of unrepresentable values. The two public hashes do not cover all metadata: capture the name, enabled flag, transform and relevant variables separately for conflict checks.

### 3. Make the gateway replaceable and keep connections owned

The service defines narrow interfaces for connection management, hub reads and writes, model specifications, draft persistence, recovery records, time and IDs. Inject the implementations at startup. Tool handlers receive an application service. Only `mijia-gateway` maps typed operations to wire methods. The diagnostic method list is a closed enum with an explicit mapping, separate from mutation operations.

One session supervisor owns the active connection and a monotonically increasing connection generation. A login request is serialized with disconnect. When already connected, an ordinary queued login rechecks state before consuming its code. Authenticate a candidate independently, then replace the active connection only on success. In-flight calls carry their original generation; stale replies cannot complete newer calls. Stop admitting mutations during replacement, drain or reconcile the current one and never continue it on a different hub. Close cancels outstanding requests and wakes waiters. No automatic passcode retry, credential logging or auth-state persistence.

One task owns the socket, framing state and pending request map. Use a bounded channel, unique request IDs, per-request deadlines, cancellation and a single outbound writer; resolve independent responses by ID. Keep frame parsing, authenticated encryption, compression and JSON-RPC separate. Preserve the existing protocol and both observed message orderings through synthetic interoperability fixtures. Treat authentication incompatibility as a blocker. Never fall back to plaintext or a different login scheme.

Public MIOT reads use a separate HTTP client. Only the model URN leaves the LAN for a lookup. Coalesce requests for the same URN; evict failed work. Retain the observed cache policy initially: device list 30 seconds with a bounded forced refresh on a miss; rule scans keyed by ID and `lastUpdateTime` for at most five minutes, up to 12 concurrent reads. Skip the cache for a mutation base or deletion safety check. An unreadable rule is distinct from an empty rule. Version and invalidate cache entries by connection generation and successful writes.

### 4. One planner and one commit coordinator

The current `patchGraphV2`, whole-text replacement, legacy JSON update and draft submission accept different inputs. Translate each to an `EditIntent`. Keep metadata-only updates, toggles and deletes as explicit operations. Provide a `RuleSnapshot` containing raw graph, resolved metadata, revisions and required device and variable facts. The planner produces a `ChangePlan` with the candidate, ordered operations, affected scopes, validations, warnings, expected result and conditions for compensation. It cannot send an RPC. The preview serializes this exact plan. A later real call rebuilds it against fresh facts; no long-lived preview session or extra model call is required.

```text
request -> pin connection -> read current graph and inventory
        -> compare supplied revisions -> build candidate -> validate and lay out once
        -> preview / no change / validation error: return without writes
        -> recheck affected facts -> reserve operation -> apply -> confirm outcome
        -> invalidate affected caches -> return receipt
```

The TypeScript maintenance pass queues rule and variable mutations together per endpoint within one manager. It retains unresolved operations in memory and preserves draft reservations on disk. For Rust, use one bounded FIFO mutation queue per physical hub in the service and durable pending records. A global variable delete and a graph referencing that variable can race with per-rule locks alone. Serialize their read/check/write windows together. Keep ordinary reads and previews concurrent, coalesce capability reads, and use a bounded CPU pool for large layouts. Only introduce finer-grained resource locks if measurements justify their extra deadlock and ordering complexity.

Patch, file replacement, legacy JSON update, rename, toggle and delete require `baseHash`, including previews. Reject missing or invalid revisions at the schema boundary and check again in the service. Explicit moves (including JSON and merge) and full layout require `baseLayoutHash` as well. Validate both against the complete saved rule, even for a focused read. Creation, draft building, read-only checks and standalone variables have no prior graph revision. The client must never silently refresh a stale base. Re-read relevant facts before side effects after planning, and after variable creation before the final save. Compare content, placement, configuration and variable ownership. On external changes, reject stale intent; preserve fresh coordinates for unrelated logical edits. Neither public hash detects earlier metadata-only changes. The gateway cannot make this comparison atomic with a save. Independent writers remain a documented limitation.

Example: change a volume cap from 60 to 50. Resolve the source node by ID, preserve its time filter, note, position and neighboring edges, validate the new range, then produce a one-node diff. Send the complete candidate once. A second editor using the old revision receives a conflict. A response lost after submission starts read-only reconciliation, never a second save.

For a new rule requiring local variables, reserve a 13-digit ID and `R<id>` scope. Validate references against planned variables before creating a disabled shell. Confirm scope and ownership, create only absent declarations and finally install the requested graph. For deletion, confirm rule removal before scope cleanup. A cleanup error is partial success. Never delete an existing scope as compensation. Both implementations must confirm ambiguous outcomes using reads of the original hub. Match the saved graph including layout, name and enablement, and verify relevant variables. A matching read confirms the desired state without establishing exclusive ownership. Keep an unresolved draft bound to its original ID; a confirmation attempt cannot allocate a replacement or overwrite a completed rule.

| Outcome | Evidence | Caller and recovery behavior |
| --- | --- | --- |
| No change / preview | Empty intent or preview flag | Return revisions and diff; no mutation or recovery entry |
| Confirmed | Positive acknowledgment or a matching authoritative read | Return identifiers, revisions and warnings, even if the display body is too large |
| Rejected | Preflight failure or an explicit hub rejection with known state | Report the failed step; reverse only confirmed, exclusively owned changes when safe |
| Partial | A confirmed step succeeded and another definitively failed | Identify what remains and the specific cleanup still needed |
| Unknown | Reply lost and read-only reconciliation inconclusive | Keep a pending record, report IDs and uncertainty, block overlapping mutations and never automatically retry |

Transport errors, invalid tool inputs, invalid rule data and uncertain mutations are distinct typed errors. Map them to existing `isError` versus `valid: false` semantics. For partial or unknown results retain an explicit textual status and identifiers for old clients, with optional structured recovery details only where clients accept them. A known success never becomes an error because formatting or draft persistence failed.

### 5. Small private state, no local copy of the household

Keep `graph-drafts.json` compatible with the existing object keyed by draft ID. Use `OH_MY_SAGE_STATE_DIR` first, then the existing Windows or XDG defaults and `oh-my-sage` subdirectory. Preserve millisecond timestamps, `building`, `committing`, `committed`, fixed IDs, TTL and batch limits. Only the draft store reads and writes these records. Expiry cannot release an active commit for reuse. Discard during submission never deletes a saved rule.

Use an adjacent stable lock file for short cross-process read/modify/replace operations. Reload after acquiring it; write a private temporary file in the same directory, flush and atomically replace, then invalidate in-memory snapshots. Do not lock the file being replaced. Keep a distinct per-draft owner lock during a commit, with nonblocking acquisition. Do blocking filesystem work outside the async reactor. Reject unreadable state without overwriting it. Validate Windows replacement and Unix permissions separately. This assumes a local filesystem with working locks and atomic rename; network shares require separate evidence.

Keep minimal pending operation records in a private subdirectory, keyed by operation and hub identity. Store affected IDs, stage, expected digests and confirmed ownership only, never login material or a dump of the home. Persist intent before mutation. On restart reconcile only after explicit authentication to the same hub. If hub identity is ambiguous, hold the operation for review. Remove a pending record after confirmation and durable receipt. Avoid a second database and migrations for the current bounded draft workload; reconsider SQLite only if contention or history requirements materially change.

### 6. Protocol adapters, native tools and dependencies

Use `rmcp` for stdio and stateful Streamable HTTP with Tokio. Keep a separate server instance per HTTP session sharing application state. Implement host, authorization, body-size and idle-session policy around the transport using Tower/Axum where required. Never use an HTTP session ID as a gateway identity. Preserve `/mcp`, `GET` and `HEAD /healthz`, the configured limits and inline schema shapes. Check support for clients negotiating `2025-03-26` and `2025-06-18`. Own DTOs and JSON Schema fallbacks where generated schemas differ. Test output with the previous SDK's validators, including arrays with `items`, defaults, result limits and Chinese field descriptions.

The CLI has distinct dispatch paths: default stdio, `--http`, `--version`, `--help`, `rules {pull,status,push,call,check}`. File commands use the configured MCP HTTP endpoint and reuse its gateway session; they never create a second hub login. Pull and push retain `.rule` headers, sending `# base:` as `baseHash` and optional `# layout:` as `baseLayoutHash`. Require complete matching receipts before updating headers or replacing files. `rules check` replaces `scripts/check-rule-text.mts` and has only read access. Keep command-line errors and logs on stderr. Do not load the Skill or call an LLM on the server.

| Area | Candidate | Evidence and decision gate |
| --- | --- | --- |
| Runtime and MCP | Tokio, `rmcp`, Tower/Axum, `schemars` | `cargo info rmcp --verbose` reported 3.16.0, Rust 1.88 minimum, `server`, `transport-io`, `transport-streamable-http-server` and client features. Confirm schema and session behavior against fixtures. |
| Hub | `tokio-tungstenite`, `k256`, `sha2`, `aes-gcm`, `flate2`, `zeroize` | Match the current secp256k1 EC-JPAKE, AES-128-GCM and raw DEFLATE wire contracts. A generic J-PAKE or Thread library is not evidence of compatibility. Use maintained primitives and require review of the protocol adapter before hardware use. |
| Data and networking | `serde`, `serde_json`, `ryu-js`, `reqwest` with rustls | Check exact JS serialization and platform trust roots on all supported systems. |
| Operations | `clap`, `thiserror`, `tracing`, Rust file locks and atomic file replacement | Use explicit error categories and redacted, opt-in diagnostics. Prefer standard-library facilities when the chosen compiler supports them. |

These are design candidates, not an installed or compiled dependency set. The local toolchain reports Rust/Cargo 1.99.1 on Windows x64. Use that stable baseline initially, verify each target, review licenses/features and lock the tested graph. Avoid a permanent Node sidecar or embedded JS runtime; both would preserve the deployment dependency the rewrite removes.

## Risks / Trade-offs

- **Wire compatibility:** package availability cannot establish interoperability. Use synthetic known-answer and fake-peer cases, review both handshake orderings and never use a live wrong-code test as a shortcut.
- **Cross-language drift:** equal-looking JSON can hash differently. Compare canonical bytes as well as parsed results. Block migration on unclassified mismatches.
- **Write latency:** one writer may queue unrelated saves. Bound queues and measure waiting separately from hub I/O. Retain separate read concurrency. Report timings only from comparable runs.
- **External writers and unknown results:** local serialization cannot protect the last gap between hub read and write, or guarantee exactly-once execution. Prefer reconciliation and an explicit unknown result over guessing.
- **Packaging:** a binary does not provide JS object identity. Keep existing JS consumers on the published package until they opt into MCP transport. Native distribution stands alone. A future npm launcher needs an independent release decision and compatibility tests.
- **Evidence:** `ref/` is a vendor reference. Preserve it unmodified outside production builds. Reproduce only independently implemented behavior with synthetic data. Treat firmware differences as explicit compatibility cases.

## Migration Plan

1. Freeze the reviewed contract, list intentional differences and add a synthetic fixture corpus. Prove the high-risk protocol and schema boundaries before investing in a broad port.
2. Build the workspace and one read-only vertical slice: initialization, status and a fake hub returning rule detail over both transports. Port pure transformations and state handling behind the same interfaces.
3. Complete read parity, then enable simulated writes one family at a time. Compare plans, receipts and call sequences against reviewed expectations. Never shadow real writes. The old implementation remains deployable until the migration gate passes.
4. Produce native artifacts for Windows x64, Linux x64/arm64 and macOS x64/arm64. Gate each advertised target on native verification. Provide non-root Linux containers with a writable, persistent private state directory. Preserve quiet local startup and opt-in installation using the current service identities. Clients using the old command can select a native alias; hardcoded `node .../cli.js` paths require explicit migration.
5. After separate approval, stop the previous writer, confirm state ownership, start the accepted build at the same endpoint, obtain a fresh hub login when required, and verify read-only status. Never restart an active service as part of planning. On rollback stop the new writer first, reconcile pending operations, restore the prior launch configuration and run the known release. Never replay an automation or overwrite hub data as rollback.
6. Retire the superseded TypeScript runtime and build dependencies only on `refactor/remove-web` after the parity and acceptance gates. Preserve reviewed fixtures, the project Skill, MIT attribution and reference evidence. The `mijia-geek-mcp` binary targets GitHub Releases on `lazyalex616/mijia-geek-mcp` only after separate approval. Both implementations report the MCP server name `mijia-geek`; the owner renamed it from `oh-my-sage`, and the executable and repository keep `mijia-geek-mcp`. Never mutate the upstream repository, its issue tracker or the old npm distribution. A new npm package would require another decision.
