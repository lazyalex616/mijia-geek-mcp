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

先启用米家中枢网关的自动化极客版。客户端先调用 `mijia_status` 并指定 `verify=true`，已连接时复用。手动模式下，在 MCP 客户端中使用新的登录码调用 `mijia_auth`。登录码不能放进配置、文件、命令行或日志。重启服务会丢失内存中的登录，单个客户端退出不会影响其他 HTTP 客户端。

### Physical gateway opt-in

The Rust executable uses the offline connector unless `MIJIA_LIVE_GATEWAY=1`. Startup login requires an explicit [automatic login configuration](#自动登录). Tool discovery alone does not request a code. With a configured `GATEWAY_URL`, the adapter rejects a different normalized endpoint before sending a login code. Manual login accepts a fresh code only through `mijia_auth`. Reuse an established session.

- Without both a configured endpoint and a trusted hub identifier, an authenticated physical connection is read-only.
- For a supported single-hub installation, configure `MIJIA_TRUSTED_HUB_DID` privately using the independently verified device ID of the intended physical hub. Keep this value out of the repository. The adapter checks the authenticated inventory for exactly one `xiaomi.gateway.hub1`, online and matching the configured numeric ID. Conflicting identity, ambiguous records or a failed inventory check reject the replacement connection. This is a deployment binding, not hardware attestation.
- Test connectivity with `mijia_status` and `verify=true` before reading the inventory and rules. A successful login does not constitute permission to modify any automation.
- The native state store keeps the write intent durable before dispatch. When the last operation is settled under the stable lock, removal of the empty journal is equivalent to an empty object. An unreadable or nonempty journal must prevent a rollback until reviewed.

CLI、MCP 和 WebSocket 适配器共用网关地址解析器。可用 HTTP(S) URL 或裸 IPv4 地址，允许可选端口。主机名和 IPv6 需写完整 URL。拒绝带凭据、查询串、片段、空端口、零端口或畸形主机的输入。网关地址与客户端访问的 `/mcp` 地址是两个不同配置项。

## 自动登录

0.3.2 支持使用已有国区米家账号的授权，在服务启动和意外断线时自动向绑定的中枢申请新登录码。需要能够访问小米云和同一局域网的中枢。未启用时保持原来的手动流程。此功能独立于摄像机，启用它无需接入摄像机。

1. 设置 `MIJIA_LIVE_GATEWAY=1`、固定的私网 IPv4 `GATEWAY_URL` 和独立确认过的 `MIJIA_TRUSTED_HUB_DID`。要求中枢型号为 `xiaomi.gateway.hub1`，云端清单中的设备编号和局域网地址必须匹配。连接后还会再次核实网关身份。
2. 设置 `MIJIA_AUTO_LOGIN=1` 和 `MIJIA_ACCOUNT_FILE`，后者为进程内可见的私有 JSON 文件绝对路径。文件需含字符串字段 `account` 和 `pass_token`。已启用[摄像机直连](camera.md)时可复用同一只读挂载，两个路径变量都指向该文件。Unix 使用仅服务账号可以读取的普通文件，推荐权限 `0400`。保管好账号凭据，不要把令牌放入命令行、版本控制或对话。
3. 重启服务后用 `mijia_status` 的 `verify=true` 检查，连接成功即可直接使用。HTTP 在监听成功后启动登录，stdio 在协议初始化完成后启动。不要在多个独立服务上同时为同一中枢开启自动登录。

Docker Compose 可在私有覆盖文件中设置以下字段。使用单独的账号文件时，示例如下。

```yaml
services:
  oh-my-sage-mcp:
    environment:
      MIJIA_AUTO_LOGIN: "1"
      MIJIA_ACCOUNT_FILE: /run/secrets/mijia-account.json
    volumes:
      - /private/path/mijia-account.json:/run/secrets/mijia-account.json:ro
```

`mijia_status` 中的 `autoLogin` 字段只在自动模式下显示。正常运行时为 `active`，等待重连时为 `pending`，主动断开时为 `paused`，拒绝或耗尽重试次数时为 `stopped`。以 `connected` 和 `responsive` 确认当前会话能否使用。

服务每 15 秒检查内存中的连接状态。已有会话不刷新登录码。每次新建连接只消费一个新码，不返回、不持久化，也不重放上一次的设备或规则操作。仅在临时网络故障或超时后退避重试，一次连续离线最多尝试三次，间隔依次为一分钟和五分钟。明确拒绝或身份不匹配时停止自动尝试。手动 `mijia_disconnect` 会停用本进程的自动登录，之后仍可手动登录。

若账号会话过期、云端不可达或网关信息变化，请先核对账号、固定地址和中枢身份。必要时手动登录。更新挂载的凭据后重启以重新启用自动登录。小米账号和中枢的授权由各自的服务控制，自动登录不能替代失效账号的重新授权。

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

## 设备检索与偏好

### 设备与房间

- `mijia_get_rooms` 只读取网关设备清单。未报告房间的设备归入“未分组”。同名房间按名称汇总。在线、离线、未报告三项之和等于房间总数。
- `mijia_get_devices` 支持 `room`、`category`、`query`、`online`、`capability`、`group`、`refresh` 和 `includeCapabilities`。多个条件取交集。`query` 对设备 ID、名称、别名、房间和型号做子串匹配。`room` 选定房间。`online=false` 不包含状态未上报的设备。`refresh=true` 绕过 30 秒清单缓存。
- `category` 可传“照明”“环境”“安防”“空气调节”“清洁”“影音”“遮阳”“基础设施”“其他”等大类、中文子类或英文短名。`categorySource` 说明来自个人配置、标准类别、产品型号、能力推断还是尚未识别。仅对有依据的类型细分。设备分类不会赋予写权限。
- `capability` 可以写属性名，或在前面加 `read:`、`write:`、`notify:`、`action:`、`event:` 以限定能力。`includeCapabilities=true` 附加标签。能力筛选和详情可能读取公开型号定义，只有型号 URN 用于规格请求。返回结果中的 `unresolved` 表示无法完成匹配的设备。`missingDids` 指静态组或收藏中已失效的成员。
- `mijia_get_device` 的 `dids` 数组接受 ID、唯一名称、别名及 `房间/名称`。`capability` 按名称或编号缩小结果，`siids` 限制服务。已知设备但缺规格、找不到设备、离线分别看 `specError`、`notFound` 和 `online`。
- `mijia_find_device_usage` 与 `mijia_query_rules` 可传 `group` 展开成员。后者的 `property` 支持跨设备中文属性、英文名称、`服务名/属性名` 或原有 `siid/piid`。读查询返回全部命中，规则写入拒绝歧义。

### 收藏、别名和分组

`mijia_device_preferences` 的写操作只修改私有状态目录的 `device-preferences.json`。设置按已绑定中枢隔离，以 DID 固定设备身份。换网关或遇到同名设备不会自动迁移。使用 Compose 时保留 `mijia-state` 卷。没有可信中枢身份时只读空配置，无法写入偏好。

| 操作 | 参数示例 |
|---|---|
| 列出当前中枢的设置 | `{"action":"list"}` |
| 给设备增加别名并收藏 | `{"action":"set_device","did":"<设备 ID>","aliases":["床头灯"],"favorite":true}` |
| 设置个人类别 | `{"action":"set_device","did":"<设备 ID>","category":"夜灯"}` |
| 取消这三项 | `{"action":"set_device","did":"<设备 ID>","category":"","aliases":[],"favorite":false}` |
| 静态组 | `{"action":"set_group","name":"床边","dids":["<设备 ID>"]}` |
| 动态组 | `{"action":"set_group","name":"夜间照明","filter":{"room":"主卧","category":"照明","capability":"write:亮度"}}` |
| 删除用户组 | `{"action":"delete_group","name":"床边"}` |

设备字段按需指定，别名数组整体替换。同名组用 `set_group` 替换定义。静态成员和动态筛选只能选一种，动态筛选支持 `room`、`query`、`category`、`online`、`capability`。不允许递归引用分组。内置“收藏”和 `favorites` 只接受设备级收藏操作。用 `mijia_get_devices` 传 `group` 展开。新增成员必须在当前中枢清单中。设备丢失后允许移除旧设置。

### 健康检查

`mijia_health_check` 默认忽略名称以 BAK（不区分大小写）或“备份”结尾的规则。`includeBackups=true` 显式纳入。`enabledOnly=true` 只分析启用规则，设备清单仍完整。`refresh=true` 刷新设备与规则内容。`minutes` 取 1 到 10080，省略时不请求日志。可见日志未出现活动只是一条排查线索。

先看 `complete` 表示数据是否读全，再看 `summary`、`devices`、`graphs` 和 `warnings`。问题设备关联受影响的规则和卡片，并标明触发、读取或写入角色。规则结构错误、失效引用、变量表读取失败和近期无记录分开报告。检查不写入网关，也不修复或重绑设备。

## 可选的 3 Pro 云台与常看位

0.3.5 支持三台相机独立静默归位及常看位管理。0.3.1 新增 `mijia_calibrate_camera`。0.3.4 支持按归位后的视觉偏移触发校准。0.3.3 增加 `mijia_camera_ptz`、`mijia_camera_presets` 和规则触发的定时校准。详见[摄像机直连设置](camera.md)。未启用的安装无需修改，已有的 MIoT 常看位置规则继续照常运行。

## 状态读取和诊断

0.4.0 新增六个只读工具。NAS 二进制仍可独立提供原有工具。读取设备值需另行[配置本地读取适配器](home_assistant/README.md)。未配置时设备目录、变量、规则及已记录日志仍可使用。属性结果会标明读取器不可用。

### 查询范围

- `mijia_get_properties` 和 `mijia_snapshot` 接受 `room`、`category`、`group`、`query`、`online`、`capability`，筛选规则与设备目录一致。`capability` 过滤设备，`properties` 选择属性。单台设备的 `mijia_get_properties` 请求默认展开可读属性。大范围查询和普通快照默认优先读取主要状态。可指定 `device` 或 `devices`，两者互斥。未指定范围会查询全部设备，建议先选择房间或少量感兴趣的属性。
- `devices` 最多 256 项，每项是 `{"device":"主卧/灯","properties":["开关","亮度"]}`。内层 `properties` 优先于外层默认值，每组最多 128 项。服务最多展开 512 台设备和 2048 个属性。按设备、服务、属性三元组去重，结果仍保留输入顺序。同名、无权限、离线、超时均可逐项返回。
- `mijia_snapshot` 支持 `id` 限定规则当前引用的设备、属性和变量。只读取引用值，不执行规则。未指定规则时可传 `variableScope` 选择 `global` 或一个规则作用域。`onlyIssues=true` 只过滤向调用者展示的设备，快照仍保留比较所需记录。
- `mijia_get_devices`、`mijia_get_device`、`mijia_health_check` 可显式加 `withReadings=true` 附加状态或诊断。原有查询默认不触发设备读数。健康检查的 `enabledOnly` 等参数限定规则扫描，附加的读数诊断针对设备清单。

默认全屋快照按设备优先选择开关、灯光、温湿度、存在状态、门窗、电池、故障、实际功率等字段，最多每台 5 项。`scope=key_state` 和 `omittedProperties` 说明选择范围。明确指定 `properties`、`devices` 或规则 `id` 时按请求内容选取。`allProperties=true` 可展开所有声明可读的属性，建议按房间或设备拆分，避免耗尽批量处理预算。`timeout` 表示等待请求超时，`budget_exhausted` 表示批次或总时限不足，不能据此推断设备离线。

### 来源、时效和失败

`mijia_get_data_sources` 列出本地路由、推送资格、订阅数及映射数量。它不逐项验证可读性。中枢路由没有返回值时保留具体错误。`hub` 表示本地请求，`hub_event` 表示本地属性推送。`readAt` 和 `observedAt` 以 Unix 毫秒表示。推送时间是接收时间，不能保证是设备的测量时间。没有来源时间时，`ageMs` 只能衡量距上次读取的时间。

默认复用最近 30 秒的读数。`maxAgeSeconds=0` 不复用缓存。`refresh=true` 还会刷新网关清单。`staleSeconds` 默认 300 秒。`allowHa=true` 只在中枢不能给出读数时允许使用同一设备的 HA 实体缓存。`ha_cache` 来源可能混合，更新时间取实体最后更新；它不用于推断规则条件。仅当实体文本与设备声明的枚举描述唯一对应时才转换回底层编码，此时 `mappedFromLabel=true`，仍保留缓存来源与过期标记。新工具不会主动请求小米云属性值。原有的账号授权、证书续期、型号规格及摄像机功能仍有各自的联网要求。

诊断阈值为 `batteryBelow`（默认 20%）、`staleMinutes`（默认 60 分钟）和 `unchangedMinutes`（默认 1440 分钟）。关注 `complete`、`errors`、`diagnostics.issues` 和 `diagnostics.lowBattery`。连续观察不足时不能确定传感器卡住。事件和超时统计覆盖当前进程实际观察到的时间段。

对于 `xiaomi.pet_waterer.70m2` 饮水机声明的 `2/1` 故障属性，只有规格明确声明无故障码为 0 时才把来自中枢的 `false` 映射到 0。`true` 保留布尔值并标明 `faultActive=true`、`faultCodeKnown=false`。这类信号不能作为数字故障码推断规则条件。结合设备指示灯或米家详情核实原因。

### 历史、差异和轨迹

`OH_MY_SAGE_HISTORY_DAYS` 默认 0，设置为 1 至 365 启用本地 SQLite。`OH_MY_SAGE_HISTORY_MAX_ROWS` 默认 200000，支持 1000 至 1000000。数据库位于私有状态目录的 `history.sqlite3`，随卷备份并按网关身份隔离。仅归档中枢数值和布尔值，变化立即记录，相同值在实际收到新观测且间隔达到五分钟时可保留。不轮询补点、不保存文本和 HA 缓存。停用后旧库仍留在私有卷内。归档裁剪、写入失败和缺口以响应中的诊断为准。快照不落盘。`history.branchEvidence` 仅汇总日志中实际出现的分支。

`mijia_get_history` 接受 `did`（支持唯一别名）、可选 `siid`、`piid`、`minutes` 和 `limit`。当前会话最多保留 16384 个观测点和 12 份快照。历史默认回看 24 小时，可选 1 至 525600 分钟，明细默认 100 条，最多 500 条。没有接入 HA Recorder，也不回填从未采集的数据。只在相同来源、单位和有效相邻样本之间估算状态时长，间隔超过 5 分钟时保留缺口。用量统计只针对设备提供的量值，不能从亮度推算实际电费。

`mijia_compare_snapshot` 按 `before` 与 `after` 两个快照 ID 比较。默认仅展示确认变化项，不能比较的字段另列。`onlyChanges=false` 还列出未变字段。不同网关会话不能混用快照 ID。

`mijia_trace` 接收 `id`，默认查看最近 60 分钟、最多 100 条日志。`history.events` 按已记录的输入、连线和回执展示。`current.conditions`、`blockingCards`、`unknownCards` 和 `comparisons` 只解释当前状态。规则版本在读取中变更会中止拼接。不能仅凭当前条件还原完整历史、判断设备执行失败或触发补偿动作。

## Command discovery

`mijia list --limit 10 --offset 0` returns a compact page. Use `mijia help ac --json`, `mijia ac --help --json` or `mijia schema mijia_climate` offline before choosing a command. `mijia devices --fields name,roomName,online` limits each returned row. Keep stderr distinct from stdout, inspect the process exit status and preserve partial results. JSON error codes, messages and hints contain no rejected user input. Discovery and previews never imply permission to execute.

## Native LAN operation (0.6.0)

Use the [provisioning and recovery guide](../docs/native-mips-discovery.md). Set `MIJIA_MIPS_IDENTITY_DIR` to a private mounted directory, `MIJIA_VRF_FILE` to the separate protected VRF configuration, and opt into renewal with `MIJIA_MIPS_AUTO_RENEW=1` only with an authorized issuer. Keep the original Geek Edition authorization and hub pin. Omit `MIJIA_LOCAL_READER_FILE` for an entirely native device data path. See `mijia sources` for the actual transports.

## CLI and MCP profiles

Place the executable on PATH as `mijia` or use its full name. Client commands use `OH_MY_SAGE_URL` (the full `/mcp` URL) and `OH_MY_SAGE_TOKEN` from a private process environment. Do not pass credentials on the command line. `mijia version` compares the remote catalog with the client build. A deliberately limited endpoint will report missing tools. Use `--json` for structured results or `--verbose` for expanded formatting.

The short alias also supports an opt-in local profile when both environment variables are absent. Set `~/.config/mijia/profile.json` to `{"endpoint":"https://host.invalid/mcp","opencode_server":"mijia-geek"}`. The existing `~/.config/opencode/opencode.jsonc` must be valid JSON with a matching `mcp.servers` entry at exactly that URL plus `/lite` and a Bearer Authorization header. The CLI reads it in process without writing another token store. Use the environment method for commented configurations or other clients.

| HTTP path | Tools |
|---|---|
| `/mcp/lite` | Status, devices, properties, snapshot, health, rule list, rule read and rule query |
| `/mcp/control` | Lite plus local capabilities, control and VRF climate |
| `/mcp/automation` | Lite plus rule and variable management and diagnostics |
| `/mcp/camera` | Lite plus three camera tools |
| `/mcp` | Full catalog, CLI and compatibility |

Each endpoint enforces its tool list on calls and keeps separate protocol sessions. The underlying hub session is shared. Profiles share the HTTP bearer, so they are not separate user accounts. Restrict access to the full endpoint independently if serving untrusted clients. Device control additionally requires explicit pairing and server-side grants. Check the status of each item before continuing a scene. Never replay a lost response. Keep local scene files private.
