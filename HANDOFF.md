# Native Mijia MCP handoff

The working branch is `refactor/remove-web` on `lazyalex616/mijia-geek-mcp`. The owner approved retirement of the TypeScript runtime and replacement of the designated NAS service. Normal fixes, isolated tests, builds, pushes to this branch and read-only five-platform CI are preapproved under [AGENTS.md](AGENTS.md). No upstream changes, releases, tags or default-branch changes are implied. Real automations and device state require a separate request.

- Current build **0.5.2** retains all VRF and CLI operations, adds [optional camera viewing signals](deploy/camera_traffic/README.md) and a TV stream warm-up. Preserve both the traffic key mount and the paired reader during replacement. WAN counters cannot establish local viewing.
- **0.5.1** adds local-only VRF commands, reversible per-model camera, doorbell and special-device controls, offline CLI discovery and structured errors. Preserve the paired VRF roster and its existing HA client. The native mDNS matcher is experimental and offline only.
- **0.5.0** includes the 0.4.1 query and history work, [native CLI, profiles and retention](deploy/README.md#cli-and-mcp-profiles) and [optional paired local controls](deploy/home_assistant/README.md). Keep the existing session and credential mounts. Never retry ambiguous writes. Verify full and lite catalogs separately. The account and certificate remain with the official integration. Local history is opt-in and snapshots are session-only.
- The existing deployment includes optional [account-assisted hub login](deploy/README.md#自动登录) and [3 Pro calibration](deploy/camera.md). Manual camera operations include position, single taps and favorite positions. Scheduled calibration requires both an explicit binding and a fresh local graph marker. The optional multi-camera return worker reads motor positions, zoom and recent visits before requesting a native preset. Test each bound device independently. Enable only observational vision with guarded returns. The optional camera alignment task watches a separate global home marker. Its reference file contains private image patches and must remain outside source control. The default deployment has no camera access. Preserve the private credential mount when upgrading an enabled installation. The live deployment uses one native image, one private state volume and the existing endpoint. Inspect `mijia_status` before any login. Reuse a connected gateway. Credentials are private and the login lives only in memory.
- [OpenSpec implementation checklist](openspec/changes/rewrite-mijia-in-rust/tasks.md), [verification](docs/native-offline-verification.md), [tool definitions](tests/fixtures/mcp/catalog.json), [deployment and recovery](deploy/README.md). Archive the change only on request.
- The original OpenCode handoff predates native acceptance. [4cfe6af](https://github.com/lazyalex616/mijia-geek-mcp/tree/4cfe6af) preserves the last reference implementation and its old SDK tests. The upstream npm release remains independent. The active tree has no Node build dependencies.

## Device directory

Use `mijia_get_rooms` and `mijia_get_devices` for discovery. `mijia_device_preferences` stores local aliases, category overrides, favorites and group definitions in `device-preferences.json` under the private state directory. Never commit it. The active hub identity selects the private namespace. A backup or migration must retain this file with drafts and the pending journal. `mijia_health_check` skips backup rules by default and keeps incomplete reads distinct from failed validation. See the [directory examples](deploy/README.md#设备检索与偏好).

The [design notes](docs/local-property-reads.md) describe the local path and its authentication boundary. Do not treat an advertised route or a cache entry as a fresh device measurement. Check the actual source on every result.

## Maintenance notes

The command and gateway adapter share URL parsing. The adapter pins the independent deployment identity before enabling writes. Public model requests carry a model URN only. A missing definition, absent device, missing online state, unknown property format and model mismatch are distinct results. Do not infer a device ID from a name.

Saved nodes may retain special characters. Edits preserve original IDs. A graph with ambiguous port strings requires inspection. Avoid replacing or reformatting all cards to fix one. A change to card coordinates requires the layout revision even for one user.

Pending operations belong to one hub and one operation ID. Read back the affected resources before deciding the outcome. A removed graph with an already empty scope can settle through reads. A nonempty scope is reported and retained. A dormant draft lock is eligible for cleanup only when the matching record is absent, the file is empty, and the store and file locks establish exclusive ownership. The stable document and writer locks are intentional.

For rollback use a verified prior Rust image, preserve the volume, settle pending writes on the original hub and keep one writer. Never roll back by mutating live rules or variables.

Camera update 0.5.3 adds two independently signed, opt-in traffic meters and releases the primary control session between samples when the remote meter is enabled. The server never receives the router administration token. Preserve both private mounts and the existing local reader. See [camera deployment](deploy/camera.md) for limits, diagnostics and rollback.
