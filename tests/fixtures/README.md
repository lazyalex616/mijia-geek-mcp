# Native compatibility corpus

All identifiers and records here are synthetic. These are source-level contracts for offline clients and fake hubs, never input for a live installation. No fixtures contain actual login material, household captures, native app bundles or private drafts.

## Reference snapshot

The npm metadata for `oh-my-sage-mcp@0.2.0` identifies `6c3515998fef8e2be4dd83e33aa20fecc7a44a67` as `gitHead`. This is the upstream source reference. The reviewed fork removed the web runtime at `e598e5c1f07c203fb4bda7084b6977e5c0ebff9f`. Its local maintenance edits are identified below independently of Git staging. These are not claims about a running installation or a byte comparison of the published tarball.

The following historical rows describe [4cfe6af](https://github.com/lazyalex616/mijia-geek-mcp/tree/4cfe6af). Each digest covers sorted UTF-8 paths, NUL separators and raw SHA-256 digests of sources normalized to LF without a BOM. These paths no longer exist in the native tree.

| Sources | Files | SHA-256 |
| --- | ---: | --- |
| `src/**/*.ts` | 34 | `09dcf89ef486fc134856790a0d72f653624193290ea780a6cd9ce0902f7d5301` |
| `src/mcp/tools/*.ts` | 7 | `4ec9dcad047c3e5b7026023becfe4772a0bb25ede4d31f50e4eeb9e0c55bf193` |
| `src/core/tools/*.ts` | 15 | `251254cc64372bc20c4e9d38ee61c37daac85cfca2d6671b53983446c1fc0f6c` |
| `scripts/rule*.mjs` | 2 | `2da40c518579a96fe0cca2ac703f1a3d07b802551a3c13aeaf7b8e06ff7a45fe` |

## Intentional differences and acceptance scenarios

Scenarios are named exactly as in the [OpenSpec change](../../openspec/changes/rewrite-mijia-in-rust/design.md). The versioned source, the reviewed TypeScript reference and the intended native behavior have different scopes.

| Change from the upstream reference | Reason and scope | Acceptance scenario |
| --- | --- | --- |
| MCP-only fork; native executable replaces the Node runtime after acceptance | No bundled browser application or runtime dependency. Keep the original npm package and upstream attribution. | Clean machine; JavaScript library consumer; An approved native artifact is ready |
| Require the content revision on all five existing-rule editing tools, regardless of client age | Fail closed on missing or stale input. For requested placement changes also require the layout revision. Retain both hash algorithms. | Legacy clients inspect the breaking change; Client omits the revision; Change the layout through a different entry point |
| Check fresh rule details, list metadata and dependencies; order mutations together | Prevent one queued write from overwriting another or deleting a referenced variable. External edits can still race a hub save. | Two clients share a base; An independent writer changes metadata; Concurrent variable deletion and new reference |
| Plan variable declarations and validate before mutation; preserve confirmed ownership | Missing resources differ from incomplete reads. Avoid creating artifacts for invalid edits and avoid broad rollback. | Invalid action with a new variable; One rule cannot be read; Existing variable and a failed creation; Partial delete |
| Reconcile lost acknowledgments with reads, preserve draft ID, stop affected writes | A timeout does not prove failure. TypeScript retains pending checks per manager; native recovery must also survive process exit. | Saving succeeds but acknowledgment is lost; State cannot be established; One variable in a batch loses its receipt; Restart after draft commit began |
| Preserve ordering, unknown fields, notes, ports and date filters; reject invalid values and collisions | Round trips and metadata-only changes must not damage the saved canvas or silently change execution. | Future card or unusual note; Preset and custom selection; Membership comparison versus a write; Reorder nodes; Change metadata only |
| Preserve file IDs and both revisions; detect incomplete results | Prevent a failed second push and misplaced header-like note lines. Keep logic-only files readable. | A second push after editing; A file predates layout headers; Unreliable file input or receipt |
| Draft storage errors, duplicate batches and cross-process locks; persistent container volume | Keep one owner and preserve edits. The operating-system locks are a native requirement. | Concurrent draft owners; Two writers append different cards; Duplicate batch and invalid edit; Private container |
| Bounded responses, log counts, HTTP lifecycle and address parsing | Distinguish a truncated success from failure, preserve active sessions, and avoid implicit login. | Large write result; Diagnose the last hour of a rule; HTTP clients have independent sessions; Invalid client requests; No configured hub |
| Local installer examples and release workflow restrictions | Preserve user setup and avoid accidental publication on the fork. | Old client configuration; Release rehearsal or rollback |

Static review establishes the intended shapes. Offline transport, gateway, packaging and recovery checks require separate execution evidence. A change to a fixture is a contract change and needs review against its originating source and scenario.

## Schema reference

`mcp/catalog.json` is the runtime input and output contract. It began as a declaration-only snapshot from the prior SDK. The native patch schema accepts existing special-character IDs in `upsert`. The service enforces the stricter creation rule using the original graph. `mcp/calls.json` preserves example requests and exact replies.

`mcp/package.py` starts the packaged executable offline in isolated state. It compares all 44 schemas, checks negotiated versions `2025-03-26` and `2025-06-18` over stdio and HTTP, and exercises status, validation, duplicate draft edits, health checks and teardown. Rust integration tests also cover synthetic connected reads and writes. The 0.3.0 catalog adds room summaries, hub-scoped local preferences and a read-only health check. The wire client also checks that prior requests remain valid. The previous SDK's acceptance tests remain in the reference revision.

## Rule reference

`rules/cards.json` is an interchange corpus of cards, including intentionally disconnected examples. It is not a deployable automation. The implementation is under `crates/mijia-rules/src/text/` and `notes.rs`. The extra nodes require lossless fallback. `rules/revisions.json` contains canonical strings and SHA-256 prefixes calculated independently using ECMAScript property ordering and number formatting. `rules/demo.rule` corresponds to the `demo` graph in the fake-hub corpus; positions belong to the hub, outside the text body.

## Hub reference

The synthetic frames in `hub/wire.json` were independently verified before retirement. Rust tests exercise these fixed inputs offline. `hub/pending.json` contains a synthetic deletion awaiting read-back. Keep these fixtures out of production volumes.

`hub/scenarios.json` lists significant RPC events and the exact allowed mutation sequence for each scenario. Extra read-only checks may occur. Resolve `body` against the named graph or variable; `.nodes` denotes a split detail response `{id,nodes}` and `.cfg` a list entry. `rename` overrides only the title. An `applied` flag describes the simulated peer and is hidden from the caller. Use a synthetic millisecond clock starting at 1. No network endpoint or authenticator is needed.

The restored JSON uses the legacy file shape. For native coordinator cases a verified synthetic identity belongs to the original reservation. Import without identity preserves the reservation but cannot authorize recovery on an arbitrary connected hub. `mijia-state` cases simulate the reservation and the restart with the same fake identity and separately exercise replacement, rejected steps, uncertain ownership and receipt-storage failures.
