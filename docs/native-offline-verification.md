# Native offline verification

On 2026-12-19 we verified the fork on Windows x64 (Rust 1.99.1, Node 26.12.1) and Ubuntu 26.10 x64 (Rust 1.100.1, Node 26.14.0). We tested the extracted release builds of `0.2.0-dev.1` with the locked MCP SDK 1.29.0. All hub peers, drafts and rule files were synthetic.

## Maintenance verification on 2026-12-19

The [native rehearsal for 8f07a6c](https://github.com/lazyalex616/mijia-geek-mcp/actions/runs/50467231004) used the Rust changes in `a9e51a2`. All seven jobs passed. Windows x64, Linux x64 and ARM64, and macOS Intel and Apple silicon each passed 143 Rust tests and four compatibility cases against the extracted binary. Each package passed archive, executable and license checksums. We also verified the downloaded ZIP against its GitHub artifact digest. Both macOS jobs passed the real launchd check. Windows x64 passed the same Rust suite locally. The subsequent legacy changes in `476ee5f` passed 325 Node tests on both Windows x64 and Ubuntu x64. A clean local installation of the private npm tarball passed the stdio and HTTP smoke tests. No package was published.

- A disposable Windows task launched a binary from a path with spaces through `conhost --headless`. The task used a limited interactive principal, a logon trigger and a one-minute watchdog. Neither host nor child had a visible main window. The child's PID owned the loopback listener. Authenticated CLI status was disconnected. Uninstallation removed the task, configuration, listener and process. Startup was invoked by Task Scheduler in the existing session. We did not sign out of the user's desktop.
- On Ubuntu, the extracted x64 CI package passed both checksum checks and the actual systemd user installer. We checked the generated unit, its private mode, enablement, active state, executable, user ID, authenticated status and removal of the unit, process, enablement link and port binding.
- On macOS, the [launchd test](../tests/install/launchd.sh) checked the packaged binary, a path with spaces, plist mode and syntax, RunAtLoad, running job, secret redaction, authenticated CLI status and removal on a disposable runner. Both Linux architectures passed the isolated container replacement check on native runners.
- The updated file client checked all rules on the approved pilot through reads only. Keep deployment details and gateway data outside the repository. Production uses the earlier native build until a separate cutover.

For a repeat of the Windows workload, the median across 36 six-call sequences was 35.11 ms in Rust and 7.72 ms in TypeScript. The corresponding peak working sets were 16.86 and 112.09 MiB. Timing varies with local storage and host activity. These samples do not isolate individual code changes.

## Earlier follow-up on 2026-12-19

The following measurements predate the maintenance run above and are retained for comparison.

- Rust passed 127 tests on Windows x64 and 127 on Ubuntu x64. This includes rejecting incorrect endpoint bindings, keeping unbound physical connections read-only, and preserving another hub’s unresolved entry when clearing the journal.
- The opt-in physical connector was deployed to one approved host. The new service retained its HTTP endpoint and access controls. Live login, responsive status, inventory, global variable reads and every saved graph with both revisions were verified. No hardware mutation, rule save or variable change was performed.
- Docker Engine 29.7.2 ran two generations of each isolated, non-root Linux image with no network, no Node runtime, a read-only root and a private volume. The health check, unauthenticated rejection, draft restoration, duplicate suppression, pending bytes, permissions and SIGTERM exit passed. The native amd64 executable in that run matched the deployed image. The AArch64 ELF was cross-compiled and tested under an in-image QEMU interpreter on amd64. The test-only image uses [a separate Dockerfile](../tests/container/Dockerfile.arm64-rehearsal).
- The legacy SDK accepted the four protocol and transport combinations on Windows amd64, Linux amd64 and emulated Linux ARM64.

### Persistence cost

We buffered JSON serialization before the existing flush and file synchronization. A checked transition from nonempty to empty removes just the pending document under the existing cross-process lock. Unix also synchronizes the parent directory. A failed clear keeps the write on hold for reconciliation. The design still persists intent before sending any mutation, checkpoints intermediate ownership and retains durable draft receipts.

| Platform | Previous Rust | Updated Rust | Updated TypeScript | Updated Rust peak RSS |
| --- | ---: | ---: | ---: | ---: |
| Windows x64 | 62.54 ms | 44.91 ms | 8.30 ms | 16.71 MiB |
| Ubuntu x64 | 40.05 ms | 31.77 ms | 8.38 ms | 22.90 MiB |

The same six-call workload was run with three processes and 12 measured sequences per process. Rust median times improved about 28% and 21% respectively. State updates still account for 78% and 76% of Rust request time including warm-up. These figures include validation, lock, read, serialization and scheduling time. They do not isolate disk sync latency. The test uses synthetic peers and does not predict production gateway latency.

## Initial results

| Check | Result | Scope |
| --- | --- | --- |
| Rust workspace | 120 passed on each OS, 0 failed | The harness lists one ignored helper, `competing_owner`. Its parent test launches that helper explicitly in child processes and checks the exit status. |
| TypeScript and Node | 309 passed on each OS, 0 failed, 0 skipped | The draft tests use temporary state. The test process had no configured gateway or remote MCP endpoint. |
| Legacy MCP client | 4 of 4 combinations passed before expansion and again with 32 tools | stdio and Streamable HTTP on loopback, each with protocol versions `2025-03-26` and `2025-06-18`. |
| Static validation | Passed | Locked workspace metadata, rustfmt, all-target check and Clippy, both TypeScript configurations, ESLint, catalog comparison, script syntax, ShellCheck, actionlint and strict OpenSpec validation. |

## Evidence for the checklist

| OpenSpec tasks | Executed cases and observations |
| --- | --- |
| 2.3, 3.2, 3.3 | [Legacy client](../tests/fixtures/mcp/legacy-client.mjs) verified the server name, build version, negotiated protocol, schemas, disconnected calls, inline validation, draft creation, duplicate append and discard. [Transport cases](../crates/mijia-mcp/tests/compat.rs) exercised fake login, status, saved-rule reads and disconnect through both transports. Two HTTP clients shared the fake login. One idle session expired while a stream survived. [HTTP cases](../crates/mijia-mcp/tests/http.rs) checked hosts, bearer access, 413 responses and health checks. |
| 2.5, 3.1 | [Revision tests](../crates/mijia-rules/tests/revision.rs) matched canonical bytes and both revisions. [RPC](../crates/mijia-gateway/src/rpc.rs) and [session](../crates/mijia-gateway/src/session.rs) tests exercised reordered replies, same-ID pushes, late replies, queue limits, cancellation, deadlines and failed connection replacement using synthetic peers. |
| 4.6, 5.7 | [Inventory](../crates/mijia-service/tests/inventory.rs), [queries](../crates/mijia-service/tests/query.rs) and the MCP cases checked focus, missing IDs, incomplete scans, device detail, variables, log counts, read allowlist, output schemas, revisions, byte limits and write receipts. The six frozen exchanges are compared after negotiation, where rmcp serializes the result for the peer's protocol. |
| 5.3–5.6 | [Coordinator tests](../crates/mijia-state/tests/commit.rs) and [planning tests](../crates/mijia-service/tests/plan.rs) covered competing edits, independent reads, stale bases, no-op suppression, disabled placeholders, partial batches, rejection, missing receipts and restart recovery. The ten-second device-detail budget is checked using a virtual clock. |
| 6.1 | [In-memory file cases](../crates/mijia-geek-mcp/src/files/tests.rs) and [CLI process tests](../crates/mijia-geek-mcp/tests/rules_cli.rs) verified file identity, CRLF, embedded headers, status, read-only checking, dry runs, two consecutive pushes, rejected versions, incomplete receipts and concurrent local edits. The child program spoke HTTP only to a local mock. |

## Replacement, storage and protocol review

The TypeScript reference produced the same fixed frames as the checked-in corpus. The Rust adapter negotiated both orderings over in-memory WebSockets, decoded the incoming RPC, distinguished rejection from timeout and rejected malformed frames. The review covered the existing profile, including its protocol and group identifiers. It did not cover a live TLS upgrade, actual firmware or hardware identity. These require separate approval before switching away from the offline connector.

Windows and Linux tests verified private state, concurrent owners, interrupted replacement, byte preservation, recovery after a child process exited and retained draft IDs. A Windows directory with a private inherited ACL preserved its single-account access across replacement and restart. Unix tests rejected nonprivate files and symlinks. The Windows test does not guarantee privacy of a caller-selected shared parent.

[Rollback rehearsal](../tests/rehearsal/rollback.mjs) used an integrity-checked copy of the published npm release 0.2.0. It stopped each temporary process before starting the next on the same loopback endpoint. The old service wrote a draft, the new one extended it and created another, and the old service read and extended the drafts again. A native restart preserved the pending operation byte for byte. The rehearsal refused to start the older writer with a nonempty journal. This guard belongs to the rehearsal. A live operator must explicitly check outstanding operations before rollback.

Windows and Git Bash installer tests used fake scheduling commands. Ubuntu verified the generated unit and ran its command in a transient user service, checked disconnected status, stopped the service and verified port release. Actual login startup, macOS and the complete package and container matrix remain separate checks.

## Comparable offline workload

[Workload driver](../tests/rehearsal/workload.py) ran three separate processes per implementation on each OS. Each process performed one warm-up and 12 measured sequences. A sequence creates a 13-card rule, reads it, adds six cards plus a local variable and a note, reads it again, scans 40 rules with 795 cards, then deletes the test rule. Both implementations used the same synthetic inputs and stdio. The TypeScript baseline is this branch's compiled code. Rust used the real file journal and a simulated hub. No model inference or gateway network delays are included.

| Platform | Implementation | Ready, ms | Six calls, ms | Peak working set, MiB | Response bytes | Display text bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Windows x64 | TypeScript | 189.6 | 6.74 | 111.0 | 4608 | 1918 |
| Windows x64 | Rust | 21.6 | 62.54 | 16.9 | 4319 | 1764 |
| Ubuntu x64 | TypeScript | 172.3 | 8.63 | 125.1 | 4608 | 1918 |
| Ubuntu x64 | Rust | 7.9 | 40.05 | 22.6 | 4319 | 1764 |

Ready time includes initialization and tool discovery. Ready and peak memory are medians of three processes. The six-call latency is the median of 36 measured sequences. Both clients sent 1239 bytes per sequence. Rust used less memory and started faster. The write-heavy sequence took longer because the Rust path persists recovery intent and checkpoints. Timed state updates accounted for 85% of measured Rust request time on Windows and 78% on Ubuntu, including warm-up. TypeScript keeps those pending writes in memory. This comparison measures the two implementations with their respective recovery policies.

Filtering before rendering reduced a Windows variable scan from 7.09 ms in the initial run to 0.25 ms in the final runs. A confirmed final write outside a draft can clear the original reservation directly. This reduced the number of persistent updates per sequence from 13 to 10. If that clear fails, the next request only reconciles the existing reservation. Draft receipts and intermediate checkpoints remain durable.

## Reproduction and limits

Use a fresh temporary directory for each approved run. Set `OH_MY_SAGE_STATE_DIR` and temporary-file variables inside it, remove inherited gateway, session, token and proxy settings, and use cached dependencies with Cargo and npm offline. The local run restricted Node connections to loopback. Run the following from the worktree in an isolated environment with the installed build tools available.

```powershell
cargo test --locked --workspace --no-fail-fast
npm run test:unit
cargo build --locked --offline --release -p mijia-geek-mcp --bin mijia-geek-mcp --example offline_workload
node tests/fixtures/hub/verify-wire.mjs
node tests/fixtures/mcp/legacy-client.mjs target/release/mijia-geek-mcp.exe 0.2.0-dev.1
node tests/rehearsal/rollback.mjs target/release/mijia-geek-mcp.exe <extracted-npm-package>
node node_modules/typescript/bin/tsc -p tsconfig.mcp.json --outDir <temporary-build-directory>
python tests/rehearsal/workload.py <temporary-build-directory> target/release/examples/offline_workload.exe
```

The adapter clears its own HTTP POST buffer, without making guarantees about third-party buffers. Keep the hardware gate and final runtime retirement independent of these results.
