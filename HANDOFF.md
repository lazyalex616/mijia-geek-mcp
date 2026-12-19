# Native Mijia MCP handoff

The working branch is `refactor/remove-web` on `lazyalex616/mijia-geek-mcp`. The owner approved retirement of the TypeScript runtime and replacement of the designated NAS service. Normal fixes, isolated tests, builds, pushes to this branch and read-only five-platform CI are preapproved under [AGENTS.md](AGENTS.md). No upstream changes, releases, tags or default-branch changes are implied. Real automations and device state require a separate request.

- Current service build **0.2.0-dev.2**, source [84b0e78](https://github.com/lazyalex616/mijia-geek-mcp/commit/84b0e78). The live deployment uses one native image, one private state volume and the existing endpoint. Inspect `mijia_status` before any login. Reuse a connected gateway. Credentials are private and the login lives only in memory.
- [OpenSpec implementation checklist](openspec/changes/rewrite-mijia-in-rust/tasks.md), [verification](docs/native-offline-verification.md), [tool definitions](tests/fixtures/mcp/catalog.json), [deployment and recovery](deploy/README.md). Archive the change only on request.
- The original OpenCode handoff predates native acceptance. [4cfe6af](https://github.com/lazyalex616/mijia-geek-mcp/tree/4cfe6af) preserves the last reference implementation and its old SDK tests. The upstream npm release remains independent. The active tree has no Node build dependencies.

## Maintenance notes

The command and gateway adapter share URL parsing. The adapter pins the independent deployment identity before enabling writes. Public model requests carry a model URN only. A missing definition, absent device, missing online state, unknown property format and model mismatch are distinct results. Do not infer a device ID from a name.

Saved nodes may retain special characters. Edits preserve original IDs. A graph with ambiguous port strings requires inspection. Avoid replacing or reformatting all cards to fix one. A change to card coordinates requires the layout revision even for one user.

Pending operations belong to one hub and one operation ID. Read back the affected resources before deciding the outcome. A removed graph with an already empty scope can settle through reads. A nonempty scope is reported and retained. A dormant draft lock is eligible for cleanup only when the matching record is absent, the file is empty, and the store and file locks establish exclusive ownership. The stable document and writer locks are intentional.

For rollback use a verified prior Rust image, preserve the volume, settle pending writes on the original hub and keep one writer. Never roll back by mutating live rules or variables.
