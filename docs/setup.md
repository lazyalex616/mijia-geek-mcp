# Set up a local agent

Use the native executable for your platform from the [project releases](https://github.com/lazyalex616/mijia-geek-mcp/releases). Check its corresponding `.tar.gz.sha256` before extracting it. The examples use the short name `mijia`. The original name `mijia-geek-mcp` also works.

## Try it before signing in

```sh
mijia demo
mijia doctor --local
mijia setup
```

The demo compares two motion-triggered timers across midnight using the offline simulator. No hub is required. The local doctor checks the executable, platform, CLI profile presence, relevant environment flags and installed Skill version without making a network request. It reports presence of credentials without printing values. Use `mijia status`, `mijia version` and `mijia doctor` separately to verify a configured service.

Bare `setup` runs an interactive guide on a terminal. It previews client settings and can insert a Codex or OpenCode entry after confirmation. Other clients get import instructions. Use `--json` for noninteractive structured output. An explicit command previews unless given `--execute`. The exception is the private login prompt, which takes `--prompt`.

## Choose one connection

### Existing shared service on a NAS

Use the existing private service address. A bare `/mcp` in a client template is narrowed to `/mcp/lite`. Explicit `/mcp/lite`, `/mcp/control`, `/mcp/automation` and `/mcp/camera` paths are preserved. Use a private IP or loopback address without credentials, query parameters or a fragment. Prefer a trusted TLS or loopback connection. Plain HTTP on a LAN exposes the bearer to anyone able to read the traffic.

```sh
mijia setup --agent codex --endpoint http://127.0.0.1:3790/mcp
mijia agent install codex --endpoint http://127.0.0.1:3790/mcp --execute
mijia agent remove codex --execute
```

The final command is the undo example. Use the actual endpoint. Configure `OH_MY_SAGE_TOKEN` privately in the client's runtime. The shared CLI uses `OH_MY_SAGE_URL` pointing to the full `/mcp` endpoint and `OH_MY_SAGE_TOKEN`. Installing an agent entry does not configure this CLI environment. A pre-existing short-name CLI profile can also use its original exact matching OpenCode endpoint and bearer. It cannot resolve a new template's environment reference on its own.

### Direct stdio

```sh
mijia discover --interface 192.168.1.10
mijia agent template opencode --gateway 192.168.1.20
mijia agent install opencode --gateway 192.168.1.20 --bind --execute
```

Replace the first address with this computer's LAN IPv4 address, and the second with the verified hub IP. Discovery listens for the central gateway's DNS-SD profile on the selected interface for four seconds. It reports private IPv4 candidates and compares the advertised device ID against `MIJIA_TRUSTED_HUB_DID` when set. Broadcast data is unauthenticated. It never installs a binding or attempts login.

Verify both IP and identity in the trusted home inventory before setting `MIJIA_TRUSTED_HUB_DID` privately. Using `--bind` with `--execute` writes that identifier to the chosen client configuration. A template uses a placeholder. Without `--bind` the generated entry leaves trust unset. Without `--gateway` it also disables live gateway access. Each stdio entry starts a separate process with `--stdio` and automatic login disabled. Use the shared endpoint to reuse an existing logged-in service.

## Sign in only when needed

```sh
mijia login
mijia login --prompt
```

These commands target the shared HTTP service. The first checks for a responsive session. The second reuses an existing session and only requests a code on a private terminal when disconnected. Verify the target first. The six-digit code stays out of arguments and is submitted once. If the outcome is uncertain, check `mijia status` before another attempt. In a stdio client, check `mijia_status` and use its private `mijia_auth` flow if needed. Never send a login code through a chat or a tool command line.

## Client support

`mijia agent list` gives the client IDs. `mijia agent template NAME --json` returns instructions and a `template` field. For Codex the field contains TOML text. For other clients it contains JSON or form fields. The tests check template structure and rollback using isolated files. They do not certify individual desktop versions or accounts.

| ID | Target | Entry and limits |
| --- | --- | --- |
| `codex` | [Codex](https://developers.openai.com/codex/mcp/) | TOML in `~/.codex/config.toml`. Remote tokens use `bearer_token_env_var`. |
| `opencode` | [OpenCode](https://opencode.ai/docs/mcp-servers/) | Targets the `mcp.servers` layout of OpenCode 2 in `~/.config/opencode/opencode.jsonc`. Verify your client layout. Remote authentication references the environment. |
| `workbuddy` | [WorkBuddy](https://www.codebuddy.cn/docs/workbuddy/From-Beginner-to-Expert-Guide/Function-Description/Connector) | Open custom connectors and configure MCP. |
| `qwenwork` | [千问办公](https://docs.qwenwork.cn/features/connectors) | Add a connector in extensions and open a new task. |
| `doubao` | [豆包工作](https://www.doubao.com/work/docs/zh-cn/articles/705018132598-plugins) | Manual connector form only. Copy individual fields. |
| `claude` | [Claude Code](https://code.claude.com/docs/en/mcp) | Review the project's `.mcp.json` before import. |
| `cursor` | Cursor | Generic MCP JSON. Check the installed client's settings. |
| `trae` | TRAE | Generic MCP JSON. Check the installed client's settings. |
| `qoder` | [Qoder](https://docs.qoder.com/cli/mcp-reference) | Review the `mcpServers` object in CLI settings. |
| `kimi` | [Kimi Code](https://moonshotai.github.io/kimi-cli/en/customization/mcp) | Use the client's MCP configuration or management command. |

For clients without a known default, manually import the template. An explicit `--config /absolute/path/client.json` also supports reversible insertion in a compatible local stdio JSON file, except for form-only Doubao. Remote headers outside Codex and OpenCode require private entry in the client UI. Never commit a real header or a household configuration.

The installer accepts standard JSON even when the extension is `.jsonc`. Comments, incompatible syntax and conflicting entries require manual merging. Pass the same `--config` path for removal. A hidden sibling receipt records hashes and byte offsets. Removal requires the file to match that receipt exactly. Unrelated credentials are never copied to the receipt. Restart the client yourself when ready.

## Skill and binary updates

```sh
mijia skill install
mijia skill install --execute
mijia skill install --from /absolute/path/to/checkout --dir /absolute/path/to/skills --execute
mijia skill rollback --dir /absolute/path/to/skills --execute
```

The default Skill root is `~/.agents/skills`. The source may be a trusted checkout, the actual `mijia-automation` directory, or a matching `--archive`. Existing unmanaged, linked or modified Skill trees are protected. A second install updates a managed copy. Rollback restores the prior copy, or removes a first installation with no predecessor.

```sh
mijia upgrade VERSION
mijia upgrade VERSION --archive /absolute/path/to/PACKAGE.tar.gz
mijia upgrade VERSION --execute
mijia rollback --execute
```

Substitute a newer numeric release for `VERSION`. Use the original archive name with its adjacent `.sha256` file. A local preview validates the archive without executing it. For an online install omit `--archive`. An online preview only names the proposed asset. Execution downloads the versioned GitHub release and corresponding SHA-256 file over HTTPS. Setting `MIJIA_STRICT_LOCAL=1` requires a local source. SHA-256 verifies contents against the supplied checksums. It does not independently authenticate the publisher. Use trusted packages only.

The updater verifies the internal file list and checksums and runs the staged candidate with `--version`. It replaces the currently invoked executable and keeps one verified rollback slot. Use a dedicated writable binaries directory. Stop separate managed deployments through their usual update workflow. This command does not replace a NAS container or interrupt an active MCP session.

## Local reports

- `mijia room environment [ROOM]` separates sensor readings, presence and VRF inlet temperature. Stale readings are unavailable. Add `--days 7`, `30` or `90` for daily environment sensor history grouped by current room assignment.
- `mijia stats DEVICE [PROPERTY]` summarizes retained samples within a maximum 365-day window. Use `--minutes` or `--days` to narrow the window. Windows of up to two days use hourly buckets, up to 90 days use daily buckets, longer windows use monthly buckets. Inspect truncation, retention, gaps, invalid samples and battery replacement indications before using an estimate.
- `mijia health report --json` adds battery coverage and offline rule counts for [optional notifications](../deploy/notify/README.md).
- `mijia diagnose --expired-cert` shows current evidence and a separate simulated certificate outage. It does not change the clock or certificate, request renewal, switch transports or issue control commands.

## Signed releases starting at 1.1.0

Keep each .tar.gz archive beside its .tar.gz.sha256 file and the binary .tar.gz.sha256.sig. The Ed25519 signature covers the exact checksum file bytes, including its filename. Verify using a trusted 1.1 client with `mijia verify --archive FILE`. Native upgrade and versioned Skill installation perform the same signature and digest checks. For a first installation verify the signature with an independently trusted Ed25519 public key. The release public key in hexadecimal is `87224677c0b7540634396f27bce3f0f9f20db3fee8495d1635ed80732b8442a7`. A locally authored Skill directory uses --from and is a separate source-trust decision. Older 1.0 clients checked hashes only. When upgrading from 1.0 verify the downloaded package separately before running the older installer. Keep the old executable, configuration, snapshots and container for rollback.
