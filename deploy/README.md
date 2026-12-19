# 部署 mijia-geek-mcp

本分支从 `0.2.0-dev.2` 起只构建 Rust 服务。可执行文件名为 `mijia-geek-mcp`，Windows 加 `.exe`。MCP 握手名和推荐配置键为 `mijia-geek`。同一台网关只运行一个写入服务。已经有 NAS 服务时，在客户端配置 HTTP 地址即可。

| 使用方式 | 启动与登录 | 适用场景 |
|---|---|---|
| stdio | 客户端启动并管理进程。进程结束后需重新登录 | 单个客户端 |
| 本机常驻 | 计划任务、launchd 或 systemd 用户服务启动，仅监听回环地址 | 多个本机客户端共用登录 |
| 私有服务器 | Docker 或受管进程提供共享的 Streamable HTTP 端点 | 多台机器共用 NAS 上的登录与草稿 |

## Native development build (unreleased)

准备 Rust 1.99.1 或更高版本、CMake 和平台 C/C++ 工具链。运行 `cargo build --locked --release -p mijia-geek-mcp`，使用 `target/release/` 下的程序。已有验收包时先核对压缩包的 `.sha256`，再核对内部 `SHA256SUMS`。包内含程序和 MIT 许可证，运行时无需脚本语言、数据库或模型 API 密钥。

不传参数时使用 stdio。`--http` 或 `MCP_TRANSPORT=http` 开启 HTTP。默认不访问真实网关。`--version` 和 `--help` 可独立运行。

## 网关连接

先启用米家中枢网关的自动化极客版。客户端先调用 `mijia_status` 并指定 `verify=true`，已连接时复用。未连接时仅在 MCP 客户端中使用一次新的登录码调用 `mijia_auth`。登录码不能放进配置、文件、命令行或日志。重启服务会丢失内存中的登录，单个客户端退出不会影响其他 HTTP 客户端。

### Physical gateway opt-in

The Rust executable uses the offline connector unless `MIJIA_LIVE_GATEWAY=1`. Startup and discovery never initiate a login. With a configured `GATEWAY_URL`, the adapter rejects a different normalized endpoint before sending a login code. Use a fresh code only in the interactive `mijia_auth` call. A restart needs a new login. Reuse an established session.

- Without both a configured endpoint and a trusted hub identifier, an authenticated physical connection is read-only.
- For a supported single-hub installation, configure `MIJIA_TRUSTED_HUB_DID` privately using the independently verified device ID of the intended physical hub. Keep this value out of the repository. The adapter checks the authenticated inventory for exactly one `xiaomi.gateway.hub1`, online and matching the configured numeric ID. Conflicting identity, ambiguous records or a failed inventory check reject the replacement connection. This is a deployment binding, not hardware attestation.
- Test connectivity with `mijia_status` and `verify=true` before reading the inventory and rules. A successful login does not constitute permission to modify any automation.
- The native state store keeps the write intent durable before dispatch. When the last operation is settled under the stable lock, removal of the empty journal is equivalent to an empty object. An unreadable or nonempty journal must prevent a rollback until reviewed.

CLI、MCP 和 WebSocket 适配器共用网关地址解析器。可用 HTTP(S) URL 或裸 IPv4 地址，允许可选端口。主机名和 IPv6 需写完整 URL。拒绝带凭据、查询串、片段、空端口、零端口或畸形主机的输入。网关地址与客户端访问的 `/mcp` 地址是两个不同配置项。

## 客户端配置

### stdio

```json
{
  "mcpServers": {
    "mijia-geek": {
      "command": "<程序绝对路径>",
      "args": [],
      "env": {
        "MIJIA_LIVE_GATEWAY": "1",
        "GATEWAY_URL": "http://<网关 IP>"
      }
    }
  }
}
```

该示例登录后只读。需要写入时按上节核对并配置受信任的中枢 ID。离线使用时移除 `env`。

### HTTP（Streamable HTTP 客户端）

本机常驻用 `http://127.0.0.1:3790/mcp`，私有服务器用 `http://<服务器 IP>:3790/mcp`：

```json
{
  "mcpServers": {
    "mijia-geek": {
      "url": "http://<服务器 IP>:3790/mcp",
      "headers": { "Authorization": "Bearer <访问密码>" }
    }
  }
}
```

若客户端的 HTTP 配置字段名不同（如 `serverUrl`、`transport` 等），按该客户端文档对应填写；需要鉴权时把 token 放进 `headers`，服务端没有设置 token 时去掉 `headers`。

OpenCode 2 的写法：

```json
{
  "mcp": {
    "servers": {
      "mijia-geek": {
        "type": "remote",
        "url": "http://<服务器 IP>:3790/mcp",
        "oauth": false,
        "headers": { "Authorization": "Bearer {env:OH_MY_SAGE_TOKEN}" },
        "codemode": true
      }
    }
  }
}
```

部署在私有服务器时，地址里用的主机名或 IP 必须列入 `MCP_ALLOWED_HOSTS`。上例中 `OH_MY_SAGE_TOKEN` 是客户端读取的环境变量，值为服务端设置的访问密码；本机常驻未设密码时删掉 `headers`。

### 结构化结果与 Code Mode

`mijia-geek` 通过标准 MCP `tools/list` 声明每个工具的输入和返回字段。成功时从 `structuredContent` 读取对象，`content` 仍提供文本。`response_format` 只切换文本格式。文本预览被截断时，对象仍可用；读取结果的对象超过 1,000,000 字节时，工具返回 `isError` 和缩小查询范围的提示。写入结果过大时返回 `truncated: true` 的简短回执，先核对状态，避免重复提交。

## HTTP 服务参数

| 环境变量 | 用途 |
|---|---|
| `MCP_HTTP_HOST` | 默认 `127.0.0.1`。容器内部使用 `0.0.0.0` |
| `MCP_HTTP_PORT` | 默认 `3790`。Compose 使用 `MCP_PORT` 选择宿主机映射端口 |
| `MCP_AUTH_TOKEN` | 非回环监听必填。使用环境变量保存随机访问令牌，避免首尾空白 |
| `MCP_ALLOWED_HOSTS` | 客户端所用主机名或 IP，用英文逗号分隔，端口不参与白名单匹配 |
| `MCP_SESSION_TTL_MINUTES` | 默认 30 分钟，只回收空闲客户端会话 |
| `OH_MY_SAGE_STATE_DIR` | 私有状态目录。默认 Windows 用户本机应用数据下的 `oh-my-sage`，Unix 使用 `XDG_STATE_HOME/oh-my-sage` 或 `~/.local/state/oh-my-sage` |

`GET /healthz` 返回 `ok` 和 `connected`，`HEAD` 没有响应正文。该端点不实际探测网关。`/mcp` 返回 401 时检查令牌，403 时检查 Host。仅在受信任网络提供服务。跨不受信任网络时使用安全隧道或配置 TLS。

## 本机常驻

使用绝对路径，先执行检查。安装时从当前 shell 读取 `MCP_AUTH_TOKEN` 和 `GATEWAY_URL`。检查不会注册、修改或停止服务。

```powershell
.\deploy\install-local.ps1 -NativePath '<程序绝对路径>\mijia-geek-mcp.exe' -Inspect
```

```sh
bash deploy/install-local.sh --native '/absolute/path/to/mijia-geek-mcp' --inspect
```

去掉 `-Inspect` 或 `--inspect` 进行离线安装。Windows 可用 `-TaskName`、`-Port`、`-GatewayUrl`，macOS 和 Linux 对应 `--name`、`--port`、`--gateway`。默认服务名为 `oh-my-sage-mcp`。Windows 注册当前用户的静默登录任务及一分钟看门狗。macOS 使用 `com.oh-my-sage.<名称>` LaunchAgent。Linux 使用 `systemd --user`。卸载时使用相同路径和名称并传 `-Uninstall` 或 `--uninstall`。脚本遇到其他服务、同名配置或程序路径不匹配时停止。

需要连接真实网关时，在服务的私有配置中显式加入 `MIJIA_LIVE_GATEWAY=1` 和已核对的绑定信息，再由对应服务管理器重启。Windows 使用 `%LOCALAPPDATA%\oh-my-sage\<名称>.env`，macOS 在 `~/Library/LaunchAgents/com.oh-my-sage.<名称>.plist` 的 `EnvironmentVariables` 设置，Linux 在 `~/.config/systemd/user/<名称>.service` 中设置 `Environment=` 并执行 `systemctl --user daemon-reload`。临时 shell 变量不会自动传入已安装的服务。

Windows 使用 `--env-file PATH --http`。配置文件须为小于 64 KiB 的 UTF-8 普通文件。每行写一个字面量 `KEY=VALUE`，允许空行与开头为 `#` 的注释。`MCP_HTTP_HOST=127.0.0.1` 和 `MCP_HTTP_PORT` 必填，其余只接受 `MCP_AUTH_TOKEN`、`GATEWAY_URL`、`MIJIA_LIVE_GATEWAY` 和 `MIJIA_TRUSTED_HUB_DID`，同一键不能重复。

## Docker 与升级

首次安装时复制 `deploy/.env.example` 到 `deploy/.env`，填写 `MCP_AUTH_TOKEN` 和 `MCP_ALLOWED_HOSTS`。真实网关按前文配置。进入 `deploy` 目录运行 `docker compose up -d --build`。默认镜像 `mijia-geek-mcp:native`，可用 `MCP_LOCAL_IMAGE` 指定独立版本标签。容器名仍为 `oh-my-sage-mcp`，进程使用 UID/GID 1000，挂载 `mijia-state` 到 `/var/lib/mijia-geek-mcp`。

升级前确认 Compose 项目名、端口、令牌、白名单和实际挂载卷，保存旧镜像引用。先在隔离网络和新卷验收，再替换单个服务。保持状态目录私有，禁止并行启动两个写入端或删除状态卷。回退之前先核对原网关的未完成写入，保留当前卷并停止新进程，用之前验收通过的镜像恢复。恢复后检查 `/healthz` 和 `mijia_status`。

原来使用 `npx` 或 `node .../cli.js` 的 stdio 客户端可改用上述程序路径并清空旧参数。旧版后台服务用原安装器先卸载。HTTP 客户端在地址和令牌不变时可直接复用。上游 `oh-my-sage-mcp` 和其 JS 库接口独立保留。依赖 `createServer()` 的应用应改用 MCP 客户端连接新服务。

### Write recovery (development contract)

Use one writer per hub. The native writer lock only coordinates processes using the same local directory. On Windows choose a directory private to the service account. Files inherit its ACL. On Unix the native store rejects state files or directories accessible to group or other users. An independent app can still save a change after the final read. A logic hash excludes the name, enablement and positions. Include the layout revision on explicit moves and re-read metadata before making a decision.

After a lost receipt keep the returned rule, variable, draft and operation IDs. Leave the state directory and any `pending/pending-writes.json` intact. The service removes the document when its final entry is settled, and retains the adjacent lock file. After explicit login to the original hub, the recovery code can compare the recorded digest and relevant variables using reads only. A confirmed final state releases the affected resources. A confirmed intermediate stage, an unknown owner, a different hub or a conflicting read requires review. Never clear the record by hand, submit a new draft, retry a deletion or delete a variable just because a response timed out. A confirmed deletion with a cleanup failure leaves only its scope to inspect.

An overlapping request that confirms a previous operation reports that confirmation and stops before applying the new request. For an interrupted draft use only the original reservation. A legacy reservation without a verified hub identity stays on hold. If the hub accepted a save but local receipt persistence failed, the success response retains the rule ID and warns about the local state. Keep that ID for review. A variable observed only by read-back has no confirmed owner. Only an explicit rejection permits compensation of acknowledged, unchanged, unreferenced creations.

对已删除规则，若后续清理被中断，服务会回读同一网关。只有规则确实不存在、局部变量作用域也为空或已不存在时才解除对应记录，当前请求不会继续执行。仍有变量时会指出作用域和数量。遇到部分创建或结果不明时，用 `mijia_get_graph` 查看卡片、连线和启用状态，用 `mijia_get_variables` 核对变量。不要直接重发、删除占位规则或清空日志。

### Native file commands and installation inspection

The native `rules` client connects to the MCP HTTP endpoint named by `OH_MY_SAGE_URL` and optionally uses the `OH_MY_SAGE_TOKEN` environment variable. It can reach another compatible server independently of the local development server. A real `push` or `call` may affect that server. The client disables automatic HTTP replay and session re-initialization. Keep rule files private.

| Command | Purpose |
| --- | --- |
| `mijia-geek-mcp rules pull demo --dir rules` | Export an authorized rule to `rules/demo.rule`. If the local body differs, pull stops and keeps the file. Pull into a separate directory to compare the two copies. |
| `mijia-geek-mcp rules status --dir rules` | Compare saved content and layout revisions with the hub. Local edits are independent of this comparison. |
| `mijia-geek-mcp rules push rules/demo.rule --dry-run` | Preview with the original base and keep local bytes unchanged. Omitting `--dry-run` submits once. |
| `mijia-geek-mcp rules check demo` | Read the graph and verify an offline text round trip. |
| `mijia-geek-mcp rules call mijia_status` | Request a tool over the configured HTTP service. This client rejects `mijia_auth` and `mijia_disconnect` to preserve the shared session. |

### Release tags

The fork's `main` branch retains the previous tag-triggered publication workflow. The migration branch's committed `release.yml` only builds and tests. On this fork, a dedicated commit with the prefix `[native-check] ` on `refactor/remove-web` requests the five-platform rehearsal while the workflow is absent from the default branch's dispatch list. Ordinary pushes do not start its runners. Do not push or mirror `v*` tags.
