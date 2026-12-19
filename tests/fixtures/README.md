# Native compatibility corpus

All identifiers and records here are synthetic. These are source-level contracts for offline clients and fake hubs, never input for a live installation. No fixtures contain actual login material, household captures, native app bundles or private drafts.

## Reference snapshot

The npm metadata for `oh-my-sage-mcp@0.2.0` identifies `6c3515998fef8e2be4dd83e33aa20fecc7a44a67` as `gitHead`. This is the upstream source reference. The reviewed fork removed the web runtime at `e598e5c1f07c203fb4bda7084b6977e5c0ebff9f`. Its local maintenance edits are identified below independently of Git staging. These are not claims about a running installation or a byte comparison of the published tarball.

Each digest is SHA-256 of the concatenation, in ascending relative path order, of UTF-8 slash-separated path, NUL, and the 32 raw SHA-256 bytes of that file in UTF-8 without BOM with CRLF normalized to LF.

Run `node tests/fixtures/verify-sources.mjs` to compare all four groups with the working copy. A mismatch prints a proposed row for review and fails the check. The command never updates the snapshot.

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

`mcp/generate.mjs` statically walks the TypeScript syntax tree and converts only declarative schema nodes with the lockfile's Zod 3 converter and the MCP SDK 1.29.0 options. It does not import server code. `node tests/fixtures/mcp/generate.mjs` compares the snapshot. `--write` creates the missing JSON fixture exclusively. `mcp/calls.json` contains paired synthetic requests and results. Schema checks do not establish client interoperability. The generator is transition-only; the JSON is the durable reference.

`mcp/legacy-client.mjs` is an executable acceptance case for the manual native rehearsal. It uses the locked reference SDK as an external client of the staged executable, negotiates `2025-03-26` and `2025-06-18` over stdio and loopback HTTP, compares all 32 tool definitions and disconnected calls, and checks validation, temporary draft operations, health and teardown. It creates an isolated state directory and proposes no gateway login. This is an executable test. All four initial two-tool exchanges passed before discovery expanded. [Offline verification](../../docs/native-offline-verification.md) records the subsequent 32-tool run. The client and its npm dependencies stay outside native artifacts.

## Rule reference

`rules/cards.json` is an interchange corpus of cards, including intentionally disconnected examples. It is not a deployable automation. The reference is `src/core/tools/ruleText.ts` (port maps, aliases, day filters, raw fallback), `ruleNote.ts` and `tests/core/ruleText.test.ts`. The extra nodes require lossless fallback. `rules/revisions.json` contains canonical strings and SHA-256 prefixes calculated independently using ECMAScript property ordering and number formatting. `rules/demo.rule` corresponds to the `demo` graph in the fake-hub corpus; positions belong to the hub, outside the text body.

## Hub reference

The offline adapter comparison uses `node tests/fixtures/hub/verify-wire.mjs` with the locked TypeScript reference and Node libraries. Its deterministic inputs live only in the test context. The Rust transport checks the corresponding frames in `wire.json` with an in-memory peer. The `pending.json` file is a single synthetic deletion awaiting read-back. It is used only in private rehearsal directories and disposable volumes.

`hub/scenarios.json` lists significant RPC events and the exact allowed mutation sequence for each scenario. Extra read-only checks may occur. Resolve `body` against the named graph or variable; `.nodes` denotes a split detail response `{id,nodes}` and `.cfg` a list entry. `rename` overrides only the title. An `applied` flag describes the simulated peer and is hidden from the caller. Use a synthetic millisecond clock starting at 1. No network endpoint or authenticator is needed.

The restored JSON uses the legacy file shape. For native coordinator cases a verified synthetic identity belongs to the original reservation. Import without identity preserves the reservation but cannot authorize recovery on an arbitrary connected hub. `mijia-state` cases simulate the reservation and the restart with the same fake identity and separately exercise replacement, rejected steps, uncertain ownership and receipt-storage failures.
