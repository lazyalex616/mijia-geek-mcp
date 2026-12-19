# 部署

For the native `mijia-geek-mcp` executable, see [the unreleased native build](#native-development-build-unreleased). The installation instructions below describe the legacy TypeScript service.

mijia-geek（原名 oh-my-sage）的 MCP Server 有三种部署方式，工具和功能完全相同，区别只在于进程跑在哪里。

本分支的 TypeScript 和 Rust 服务在握手时都报告 `serverInfo.name` 为 `mijia-geek`。已发布的 npm 包 `oh-my-sage-mcp@0.2.0` 仍报告 `oh-my-sage`，随包安装脚本打印的配置也沿用旧名。客户端条目名可以单独设置，本文示例统一使用 `"mijia-geek"` 或 `add-mcp -n mijia-geek`。已有的 `oh-my-sage` 条目可以继续用。OpenCode 的 Code Mode 命名空间跟随客户端条目名。

仓库和原生程序仍叫 `mijia-geek-mcp`。为兼容已有安装，npm 包和命令、默认计划任务和 systemd 服务，以及 Docker Compose 的服务、容器和镜像都沿用 `oh-my-sage-mcp`。launchd 标签仍为 `com.oh-my-sage.<name>`。状态目录 `oh-my-sage` 和环境变量 `OH_MY_SAGE_URL`、`OH_MY_SAGE_TOKEN`、`OH_MY_SAGE_STATE_DIR` 也保持不变。

| 方式 | 进程位置 | 特点 |
|------|----------|------|
| **stdio（默认）** | 由 AI Agent 按需启动 | 最简单，零额外进程；客户端重启后需重新输入登录码 |
| **本机常驻** | 本机后台服务，仅监听 `127.0.0.1` | 登录一次网关，多个客户端共享，重开客户端无需再输登录码 |
| **私有服务器** | NAS / 家庭服务器上的 Docker | 同上，多台电脑共用一个网关登录；需设置访问 token |

后两种走 Streamable HTTP（`/mcp`）：进程常驻，请求不经过 stdio 路径，因此并发工具调用较多时也不会刷 `MaxListenersExceededWarning`（该告警来自 MCP SDK stdio 客户端为每个并发请求在流上挂 `drain` 监听器，属于日志噪音，不影响工具执行结果）。无论用哪种方式，客户端都不需要额外处理这个告警。

改完部署方式后，客户端配置见下文 [客户端配置](#客户端配置)。下文命令和配置里的 `<网关 IP>`、`<服务器 IP>`、`<访问密码>` 都是占位符，换成你自己的值，尖括号不要保留。

---

## 方式一：stdio

由客户端按需拉起进程，无需部署脚本。客户端配置见下文 [客户端配置](#客户端配置)，一条命令添加的方法见 [主 README](../README.md#安装两条命令)。

`npx -y oh-my-sage-mcp` 不带版本号时用哪个版本由 npx 决定，可能沿用本机已缓存或已全局安装的版本，不保证是最新版。要升级，把参数写成 `oh-my-sage-mcp@latest` 后重启客户端；想固定版本，写成 `oh-my-sage-mcp@<版本号>`，可用版本见 [npm](https://www.npmjs.com/package/oh-my-sage-mcp?activeTab=versions)。

---

## 方式二：本机常驻

注册为当前用户登录时自动启动的后台服务，只监听回环地址，默认端口 `3790`。安装脚本随 npm 包一起发布，先全局安装：

```bash
npm install -g oh-my-sage-mcp
```

下面命令里的 `$(npm root -g)/oh-my-sage-mcp` 是全局安装目录。服务直接运行这个目录里的代码，升级时重新 `npm install -g oh-my-sage-mcp`，再运行一次安装脚本让服务重启。

从仓库源码安装（开发用）：在仓库根目录执行 `npm run build:mcp`，再把命令里的路径换成仓库里的 `deploy/`。

### macOS / Linux

```bash
bash "$(npm root -g)/oh-my-sage-mcp/deploy/install-local.sh" -g "http://<网关 IP>"
```

| 参数 | 说明 |
|------|------|
| `-g, --gateway` | 网关地址，默认取环境变量 `GATEWAY_URL`；都没有时首次调用 `mijia_auth` 需传 `gateway_url` |
| `-p, --port` | 监听端口，默认 `3790` |
| `-t, --token` | Bearer token，默认取运行脚本的 shell 里的 `MCP_AUTH_TOKEN`（推荐用环境变量传，密码不会出现在命令行参数里）。服务只监听回环地址，可以不设；但只要 shell 里有 `MCP_AUTH_TOKEN`，即使不传 `-t` 也会启用鉴权 |
| `-n, --name` | 服务名，默认 `oh-my-sage-mcp` |
| `--native <路径>` | 改为安装未发布的原生程序（`mijia-geek-mcp` 的绝对路径），见 [原生构建](#native-file-commands-and-installation-inspection) |
| `--inspect` | 只打印将使用的程序、服务名、地址和状态目录，不写文件、不注册或停止任何服务 |
| `-u, --uninstall` | 卸载服务 |

- macOS 注册为 launchd LaunchAgent（`com.oh-my-sage.<name>`），日志在 `~/Library/Logs/<name>.log`
- Linux 注册为 systemd `--user` 服务（`Restart=on-failure`）；希望未登录时也运行，执行 `loginctl enable-linger $USER`
- 新装前检查端口是否已被监听（Linux 用 `ss`，macOS 用 `lsof`，都没有时跳过并提示）；启动后除了 `/healthz`，还确认 systemd / launchd 里的服务确实在运行
- 新装失败时脚本会删掉本次创建的 unit 或 plist；对已有服务重新安装失败时保留原服务，方便查看日志
- 0.1.0–0.1.6 版装的服务指向 `dist/mcp/mcp/index.js`，脚本照样认作自己管理的服务，可以直接重新安装（改为指向 `cli.js`）或卸载

### Windows

```powershell
powershell -ExecutionPolicy Bypass -File "$(npm root -g)/oh-my-sage-mcp/deploy/install-local.ps1" -GatewayUrl "http://<网关 IP>"
```

在 PowerShell 里运行。`-ExecutionPolicy Bypass` 只对这一次运行生效，用来绕过 Windows 默认禁止运行脚本的设置，不会改系统配置。装了 PowerShell 7 的也可以把 `powershell` 换成 `pwsh`。

| 参数 | 说明 |
|------|------|
| `-GatewayUrl` | 网关地址，默认取 `$env:GATEWAY_URL` |
| `-Port` | 监听端口，默认 `3790` |
| `-Token` | Bearer token，默认取 `$env:MCP_AUTH_TOKEN`（推荐用环境变量传，密码不会出现在命令行参数里）。服务只监听回环地址，可以不设；但只要当前 PowerShell 里有 `MCP_AUTH_TOKEN`，即使不传 `-Token` 也会启用鉴权 |
| `-TaskName` | 计划任务名，默认 `oh-my-sage-mcp` |
| `-NativePath <路径>` | 改为安装未发布的原生程序 `mijia-geek-mcp.exe`，见 [原生构建](#native-file-commands-and-installation-inspection) |
| `-Inspect` | 只打印将使用的程序、任务名、地址、配置文件和状态目录，不写文件、不注册或停止任何任务 |
| `-Uninstall` | 卸载任务 |

注册为当前用户登录时启动的计划任务，无窗口运行，无需管理员权限。进程退出后一分钟内自动拉起。需要 **Node.js 20.6+**（配置通过 `node --env-file` 读取 `%LOCALAPPDATA%\oh-my-sage\<TaskName>.env`）。新装前检查端口是否已被监听；新装失败时脚本会删掉本次创建的计划任务和配置文件，对已有任务重新安装失败时保留原任务。0.1.0–0.1.6 版注册的任务指向 `dist\mcp\mcp\index.js`，脚本照样认作自己管理的任务，可以直接重新安装（改为指向 `cli.js`）或卸载。

两个脚本装完都会请求 `GET /healthz` 验证，并打印客户端配置。设置了访问密码时，通用示例中的 `<access-token>` 需要自行替换；OpenCode 2 示例从客户端环境变量 `OH_MY_SAGE_TOKEN` 读取密码。

---

## 方式三：私有服务器（Docker）

The following checkout installs the upstream TypeScript service. For the fork's unreleased targets use the [native development notes](#native-development-build-unreleased) below.

```bash
git clone https://github.com/allocnode/oh-my-sage.git
cd oh-my-sage/deploy
cp .env.example .env   # 填入 GATEWAY_URL、MCP_AUTH_TOKEN、MCP_ALLOWED_HOSTS
docker compose up -d --build
curl -s http://<服务器 IP>:3790/healthz   # {"ok":true,...} 即启动成功
```

镜像在服务器本地从源码构建。升级：在仓库目录 `git pull`，再到 `deploy` 目录重新 `docker compose up -d --build`。

`deploy/.env` 需要设置：

| 变量 | 说明 |
|------|------|
| `GATEWAY_URL` | 米家网关局域网地址，写成 `http://<网关 IP>`；只写 IP（可带端口）时自动补 `http://`，其他格式错误时服务直接退出并提示 |
| `MCP_AUTH_TOKEN` | 客户端携带的 Bearer token，`openssl rand -hex 32` 生成；**未设置会拒绝启动** |
| `MCP_ALLOWED_HOSTS` | 客户端访问服务器时用的主机名或 IP，逗号分隔。可附端口，校验只比较主机名或 IP。未列出的远程主机会收到 403。 |
| `MCP_PORT` | 宿主机映射端口，默认 `3790` |

镜像为多阶段构建，运行阶段只装 MCP 实际引用的依赖。`deploy/mcp-runtime-package.mjs` 扫描编译产物生成这份最小依赖清单。

网络要求：容器需能访问局域网内的米家网关（WebSocket），并能访问公网 `miot-spec.org`（校验设备能力时拉取 MIOT Spec）。普通端口映射即可，无需 `network_mode: host`。

---

## 客户端配置

### stdio（`mcpServers` 通用格式）

多数客户端（Claude Desktop、Cursor、Cline 等）使用 `mcpServers`：

```json
{
  "mcpServers": {
    "mijia-geek": {
      "command": "npx",
      "args": ["-y", "oh-my-sage-mcp"],
      "env": { "GATEWAY_URL": "http://<网关 IP>" }
    }
  }
}
```

部分客户端把 server 放在自己的键下，字段名也略有不同。以 OpenCode 2 为例，同样一个 stdio server 写成：

```json
{
  "mcp": {
    "servers": {
      "mijia-geek": {
        "type": "local",
        "command": ["npx", "-y", "oh-my-sage-mcp"],
        "environment": { "GATEWAY_URL": "http://<网关 IP>" },
        "codemode": true
      }
    }
  }
}
```

区别只在配置文件位置、外层键名和数组/字符串写法，启动命令与 `GATEWAY_URL` 的取值不变。其他客户端按各自文档对应填写。

已经 `npm install -g oh-my-sage-mcp` 全局安装的，可以把启动命令换成 `oh-my-sage-mcp`，启动更快，也不依赖网络。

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

若客户端的 HTTP 配置字段名不同（如 `serverUrl`、`transport` 等），按该客户端文档对应填写；需要鉴权时把 token 放进 `headers`，服务端没有设置 token 时去掉 `headers`（本机常驻只有安装时传了 `-t` / `-Token` 或 shell 里有 `MCP_AUTH_TOKEN` 才会设置）。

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

[OpenCode 2 的 Code Mode](https://opencode.ai/docs/mcp-servers/#permissions) 由客户端提供。上例显式指定 `codemode: true`，避免客户端插件把工具切回直接调用。客户端需要允许 `execute`。更新服务后，刷新客户端的 MCP 工具列表。

在 OpenCode 的 `execute` 中，先用 `search({ namespace: "mijia-geek", query: "mijia_get_graphs" })` 查看签名，再按返回的路径调用。命名空间就是配置里的条目名，沿用旧条目名 `oh-my-sage` 时把它换回去。名称中有连字符时需要用方括号。比如只把启用的规则名返回到对话：

```js
const { graphs } = await tools["mijia-geek"].mijia_get_graphs({});
return graphs.filter(rule => rule.enable).map(rule => rule.name);
```

这里直接得到结构化对象，无需解析 Markdown。其他客户端按各自的工具调用方式使用同一组 `mijia_*` 工具。

---

## 手动启动 HTTP 模式

不借助安装脚本也可以直接前台运行：

```bash
oh-my-sage-mcp --http            # 或 MCP_TRANSPORT=http oh-my-sage-mcp
```

| 变量 | 默认值 | 说明 |
|------|--------|------|
| `MCP_TRANSPORT` | `stdio` | 设为 `http` 等同于传 `--http` |
| `MCP_HTTP_HOST` | `127.0.0.1` | 监听地址；非回环地址必须配 `MCP_AUTH_TOKEN`，否则拒绝启动 |
| `MCP_HTTP_PORT` | `3790` | 监听端口 |
| `MCP_AUTH_TOKEN` | 无 | Bearer token |
| `MCP_ALLOWED_HOSTS` | 回环地址及非通配的监听地址 | 指定后仅允许列出的主机名或 IP 和回环地址，逗号分隔。可附端口，端口不参与匹配。 |
| `MCP_SESSION_TTL_MINUTES` | `30` | 空闲会话回收时间；没有进行中请求且超过该时长才会回收 |

监听 `0.0.0.0` 但未设置 `MCP_ALLOWED_HOSTS` 时，只接受 Host 为回环地址的请求，启动日志会给出提示。

规则草稿（`mijia_graph_draft_*`）保存在当前用户的状态目录 `graph-drafts.json` 里，stdio 与 HTTP 模式相同：Windows 为 `%LOCALAPPDATA%\oh-my-sage`，其他系统为 `$XDG_STATE_HOME/oh-my-sage`，未设置时为 `~/.local/state/oh-my-sage`；设置 `OH_MY_SAGE_STATE_DIR` 可改到别处。目录只允许本用户访问。旧版本放在系统临时目录的 `oh-my-sage-graph-drafts.json` 不再读取（草稿 30 分钟就过期），可以删掉。

The fork's Compose example mounts the named volume `mijia-state` at `/var/lib/mijia-geek-mcp`. Keep the Compose project name and volume when replacing a container. Removing the volume discards drafts. The inactivity limit still applies. The volume does not preserve gateway login. Existing container-local drafts need an explicit migration before replacing the old container. Run a single writer; the TypeScript process keeps uncertain writes in memory and cannot coordinate independent processes.

---

## 排障

**`GET /healthz`**

```bash
curl -s http://127.0.0.1:3790/healthz
# {"ok":true,"connected":false}
```

无需认证，`connected` 反映网关连接的实时状态。

**403 Host 不在允许列表中**

客户端用的主机名/IP 没进 `MCP_ALLOWED_HOSTS`。校验比较的是 Host 头里的主机名（不含端口），与端口映射无关。

**401 未授权**

缺少或错误的 `Authorization: Bearer <token>`；token 与服务端 `MCP_AUTH_TOKEN` 不一致。

**服务未启动**

安装脚本健康检查失败时会报错退出；如果是新装，脚本已经删掉本次创建的计划任务 / 服务文件和配置文件，可以直接用 `oh-my-sage-mcp --http`（原生构建为 `mijia-geek-mcp --http`）在前台运行一次看报错。对已有服务重新安装失败时原服务保留，查看日志：macOS：`~/Library/Logs/oh-my-sage-mcp.log`；Linux：`journalctl --user -u oh-my-sage-mcp`；Windows：在「任务计划程序」里查看任务「oh-my-sage-mcp」的上次运行结果；Docker：`docker compose logs oh-my-sage-mcp`。

**端口被占用**

换 `-p` / `-Port` / `MCP_PORT`，或先停掉占用 `3790` 的进程。安装脚本新装时如果端口已被监听，会直接拒绝，不做任何改动。

**登录码相关**

登录码是一次性的，认证一次（无论成败）即作废。HTTP 模式下网关只登录一次，已有会话登录过后，新客户端直接调用工具即可，无需再次 `mijia_auth`。

## Native development build (unreleased)

`mijia-geek-mcp` starts stdio by default. `mijia-geek-mcp --http` selects Streamable HTTP at `/mcp`; `MCP_TRANSPORT=http` selects the same transport. `--help` and `--version` need no gateway address or credentials. The development build lists all 32 tools on both transports. It starts disconnected. Local drafts and inline structure checks work offline. The physical gateway connector is off by default. Turning it on still requires a separate, explicit login. [Offline verification](../docs/native-offline-verification.md) records the scope of the simulated tests. The npm commands in the legacy instructions install the upstream implementation.

For isolated checks, leave `GATEWAY_URL` unset. The default HTTP bind address is `127.0.0.1:3790`. Use `MCP_HTTP_HOST` and `MCP_HTTP_PORT` to override it. A non-loopback listener requires a private `MCP_AUTH_TOKEN`; configure `MCP_ALLOWED_HOSTS` as comma-separated hostnames. A valid port is accepted and ignored during matching. Supply tokens via the environment; never place one on the command line. `MCP_SESSION_TTL_MINUTES` defaults to 30. `GET /healthz` returns only `ok` and `connected`; `HEAD` sends no body. Neither probes the gateway. The compatibility client uses in-memory transports and synthetic responses. A successful static build does not establish protocol or device compatibility.

Do not replace an existing installation with this build. Hardware access, switching services and publishing native artifacts are separate acceptance steps. Only the personal fork `lazyalex616/mijia-geek-mcp` is a release destination. The old npm package is independent of this migration.

### Write recovery (development contract)

Use one writer per hub. The native writer lock only coordinates processes using the same local directory. On Windows choose a directory private to the service account. Files inherit its ACL. On Unix the native store rejects state files or directories accessible to group or other users. An independent app can still save a change after the final read. A logic hash excludes the name, enablement and positions. Include the layout revision on explicit moves and re-read metadata before making a decision.

After a lost receipt keep the returned rule, variable, draft and operation IDs. Leave the state directory and any `pending/pending-writes.json` intact. The service removes the document when its final entry is settled, and retains the adjacent lock file. After explicit login to the original hub, the recovery code can compare the recorded digest and relevant variables using reads only. A confirmed final state releases the affected resources. A confirmed intermediate stage, an unknown owner, a different hub or a conflicting read requires review. Never clear the record by hand, submit a new draft, retry a deletion or delete a variable just because a response timed out. A confirmed deletion with a cleanup failure leaves only its scope to inspect.

An overlapping request that confirms a previous operation reports that confirmation and stops before applying the new request. For an interrupted draft use only the original reservation. A legacy reservation without a verified hub identity stays on hold. If the hub accepted a save but local receipt persistence failed, the success response retains the rule ID and warns about the local state. Keep that ID for review. A variable observed only by read-back has no confirmed owner. Only an explicit rejection permits compensation of acknowledged, unchanged, unreferenced creations.

### Physical gateway opt-in

The Rust executable uses the offline connector unless `MIJIA_LIVE_GATEWAY=1`. Startup and discovery never initiate a login. With a configured `GATEWAY_URL`, the adapter rejects a different normalized endpoint before sending a login code. Use a fresh code only in the interactive `mijia_auth` call. A restart needs a new login. Reuse an established session.

- Without both a configured endpoint and a trusted hub identifier, an authenticated physical connection is read-only.
- For a supported single-hub installation, configure `MIJIA_TRUSTED_HUB_DID` privately using the independently verified device ID of the intended physical hub. Keep this value out of the repository. The adapter checks the authenticated inventory for exactly one `xiaomi.gateway.hub1`, online and matching the configured numeric ID. Conflicting identity, ambiguous records or a failed inventory check reject the replacement connection. This is a deployment binding, not hardware attestation.
- Test connectivity with `mijia_status` and `verify=true` before reading the inventory and rules. A successful login does not constitute permission to modify any automation.
- The native state store keeps the write intent durable before dispatch. When the last operation is settled under the stable lock, removal of the empty journal is equivalent to an empty object. An unreadable or nonempty journal must prevent a rollback until reviewed.

The TypeScript fallback tracks unresolved operations in memory for a manager, and reserves interrupted draft IDs on disk. Preserve the original IDs across process restarts and verify their actual state before editing.

### Native file commands and installation inspection

The native `rules` client connects to the MCP HTTP endpoint named by `OH_MY_SAGE_URL` and optionally uses the `OH_MY_SAGE_TOKEN` environment variable. It can reach another compatible server independently of the local development server. A real `push` or `call` may affect that server. The client disables automatic HTTP replay and session re-initialization. Keep rule files private.

| Command | Purpose |
| --- | --- |
| `mijia-geek-mcp rules pull demo --dir rules` | Export an authorized rule to `rules/demo.rule`. If the local body differs, pull stops and keeps the file. Pull into a separate directory to compare the two copies. |
| `mijia-geek-mcp rules status --dir rules` | Compare saved content and layout revisions with the hub. Local edits are independent of this comparison. |
| `mijia-geek-mcp rules push rules/demo.rule --dry-run` | Preview with the original base and keep local bytes unchanged. Omitting `--dry-run` submits once. |
| `mijia-geek-mcp rules check demo` | Read the graph and verify an offline text round trip. |
| `mijia-geek-mcp rules call mijia_status` | Request a tool over the configured HTTP service. This client rejects `mijia_auth` and `mijia_disconnect` to preserve the shared session. |

Before a future approved service installation, inspect the selected program with `deploy/install-local.ps1 -NativePath '<path to mijia-geek-mcp.exe>' -Inspect` on Windows or `bash deploy/install-local.sh --native '/absolute/path/to/mijia-geek-mcp' --inspect` on Linux or macOS. Inspection prints the service name, target, state path and endpoint without installing or stopping anything. The printed state path is the service's own default: `%LOCALAPPDATA%\oh-my-sage` for the Windows task, `$HOME/.local/state/oh-my-sage` for the systemd user unit and the launchd agent. The installers do not pass `OH_MY_SAGE_STATE_DIR` or `XDG_STATE_HOME` from the installing shell to the service, so a value set only in that shell does not apply. An existing task or service cannot be taken over by a native install. A native install also refuses while any other managed service exists, whatever its name: Windows tasks with either managed description, `com.oh-my-sage.*` launch agents, or user units that run `/dist/mcp/mcp/` or carry the `mijia-geek-mcp native` marker. A legacy install likewise refuses while a native service exists. A native uninstall uses the same executable path and service name. The legacy `npx -y oh-my-sage-mcp` and `node .../cli.js` paths remain separate. A later stdio migration replaces the configured command with the native binary and removes the Node arguments. HTTP clients can retain their endpoint after an approved switch. JavaScript imports remain on the old package until converted to MCP clients.

The native installers start the binary as `mijia-geek-mcp --env-file PATH --http` on Windows; the systemd unit and launchd agent pass the same settings as service environment instead. The `--env-file` form accepts exactly these arguments in this order. The file must be a UTF-8 regular file smaller than 64 KiB, with one literal `KEY=VALUE` per line (LF or CRLF; no quotes, `export` or variable expansion). Only these keys are allowed, each at most once:

| Key | Requirement |
| --- | --- |
| `MCP_HTTP_HOST` | Required; must be `127.0.0.1` |
| `MCP_HTTP_PORT` | Required |
| `GATEWAY_URL` | Optional |
| `MCP_AUTH_TOKEN` | Optional |
| `MIJIA_LIVE_GATEWAY` | Optional. Only `1` enables explicit login. |
| `MIJIA_TRUSTED_HUB_DID` | Optional. Requires an independently verified physical device ID for hub writes. |

Blank lines and lines starting with `#` are ignored; anything else, including another key, rejects the file. In this mode the server reads its HTTP and gateway settings only from the file, never from the process environment.

For example, after acceptance a stdio configuration can replace `"command": "npx", "args": ["-y", "oh-my-sage-mcp"]` or `"command": "node", "args": ["<path>/cli.js"]` with `"command": "<path>/mijia-geek-mcp", "args": []` (add `.exe` on Windows). An existing HTTP configuration such as `"url": "http://127.0.0.1:3790/mcp"` stays unchanged when the accepted service takes over that port. A JS application importing `createServer()` must keep its npm dependency or explicitly connect an MCP client to the native server; for example, use the SDK's `StdioClientTransport` with the executable as its command. This migration does not provide an in-process JS factory.

The Compose default is `legacy`. Without `MCP_LOCAL_IMAGE` the image tag follows the target: unset keeps the existing `oh-my-sage-mcp:local`, and `MCP_BUILD_TARGET=native` builds `oh-my-sage-mcp:native`, so a native build no longer overwrites the legacy tag. `MCP_LOCAL_IMAGE` (for example `mijia-geek-mcp:development`) overrides either. The `container_name` stays `oh-my-sage-mcp` because live deployments refer to it, so changing targets in a live Compose project would replace its service. A side-by-side rehearsal needs a separate Compose file or project (`docker compose -p <name> -f <file>`) with its own container name, host port and volume. The persistent volume path and non-root UID 1000 are shared between targets. [Verification](../docs/native-offline-verification.md) covers native Linux amd64 and ARM64 container replacement, all five binary targets and temporary scheduler installations. Windows ran the headless task in an existing session. A fresh desktop login was not exercised.

### Release tags

The fork's `main` branch retains the previous tag-triggered publication workflow. The migration branch's committed `release.yml` only builds and tests. On this fork, a dedicated commit with the prefix `[native-check] ` on `refactor/remove-web` requests the five-platform rehearsal while the workflow is absent from the default branch's dispatch list. Ordinary pushes do not start its runners. Do not push or mirror `v*` tags.
