<div align="center">

# mijia-geek-mcp

**用说话的方式，创建和修改米家自动化极客版规则**

[![MCP](https://img.shields.io/badge/MCP-47_tools-6366f1)](#mcp-工具列表)
[![Rust](https://img.shields.io/badge/Rust-1.99.1-orange)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

这是从 [allocnode/oh-my-sage](https://github.com/allocnode/oh-my-sage) 分出的独立 Rust 版本。保留原作者的 MIT 署名，版本和发布由此仓库单独维护。

本分支使用 Rust 实现全部 47 个工具。一个程序提供 stdio、共享 HTTP 服务和规则文件命令行客户端。原生构建无需 Node.js。上游 npm 包独立维护，详见[部署与迁移](deploy/README.md)。

![冰箱门提醒太吵了，最高音量从 60 降到 50，其他别动](docs/images/mcp-patch.webp)

mijia-geek直接连接局域网里的米家中枢网关。你说想要什么效果，它去读你家的设备和已有规则，给出方案，你确认后自动校验并写进网关，在米家 App 的极客版里立刻能看到。

可以在任何支持 MCP 的 **AI Agent** 里用（腾讯 WorkBuddy、TRAE、Qoder、通义灵码、Kimi Code、Claude Code、Cursor、OpenCode、Codex 等）。

## 它能做什么

| 你说 | 它会做什么 |
|------|-----------|
| *「客厅有人的时候自动开灯，晚上别太亮」* | 找到人体传感器和灯，读出它们支持的属性，给出两三个方案让你选，选完校验并创建规则 |
| *「冰箱门提醒太吵了，最高音量从 60 降到 50，其他别动」* | 在全部规则里定位那一个节点，只改这一行，其余节点原样保留 |
| *「哪些规则用到了玄关灯？」* | 扫描所有规则，列出引用这个设备的规则和节点 |
| *「回家开灯昨晚为什么没触发？」* | 读网关执行日志，告诉你流程停在了哪个节点 |
| *「离家规则的卡片乱成一团，整理一下」* | 检查重叠和穿过卡片的连线，按连接关系重新排版 |
| *「sleepMode 这个变量没用了，删掉」* | 先扫描全部规则，还有规则在用就拒绝，并告诉你是哪几条 |

---

## 快速开始

### 连接已有服务

在客户端添加 Streamable HTTP 端点 `http://<服务器 IP>:3790/mcp`，从私有配置提供 Bearer 令牌。先调用 `mijia_status` 并传 `verify=true`。已有会话可直接使用。已配置[自动登录](deploy/README.md#自动登录)时，服务启动和意外断线后会自行申请一次性登录码。手动模式通过 `mijia_auth` 登录。多个客户端共享同一进程，不要在任务结束时断开网关。

### 从源码构建

在本分支根目录准备 Rust 1.99.1 或更高版本、CMake 和本机 C/C++ 编译工具链。

```sh
cargo build --release --locked -p mijia-geek-mcp
```

运行 `target/release/mijia-geek-mcp`（Windows 加 `.exe`）。默认通过 stdio 提供离线工具。`--http` 启动共享服务。需要真实网关时，在米家 App 开启自动化极客版，按[网关设置](deploy/README.md#physical-gateway-opt-in)显式启用连接、核对网关身份。在国区账号下可选用自动登录。

- [部署指南](deploy/README.md)涵盖 Docker、本机常驻、升级、回退及客户端示例。
- 把仓库中的 [mijia-automation](.agents/skills/mijia-automation/SKILL.md) 整个目录交给支持 Skill 的客户端，保留 `references/`。
- [原生验收记录](docs/native-offline-verification.md)说明测试范围。前往[本仓库 Releases](https://github.com/lazyalex616/mijia-geek-mcp/releases)下载原生包，核对校验和后使用。

## 1.1.0 在 NAS 上持续观察改动

让 Agent「查明次卧灯反复开关的原因，先观察候选规则一周」。用 `mijia rules timeline 设备` 查同一端口的状态与回执，用 `mijia rules checkup` 做全屋体检。新版可在 NAS 后台观察新旧规则、记录差异和采集缺口，支持命名快照、按房间恢复、中断核对及损坏备份检查。候选规则只模拟，不操作设备。

- [本地工作流](docs/operations-11.md) · [持续观察](docs/simulation.md) · [备份与恢复](docs/rule-workflow.md) · [后台任务](deploy/maintenance/README.md)
- [多家庭与用电覆盖](docs/energy-homes.md) · [按客户端授权与事件推送](docs/access.md) · [蓝牙](deploy/ble/README.md) · [Apple 家庭](deploy/apple/README.md)
- [下载 1.1.0](https://github.com/lazyalex616/mijia-geek-mcp/releases/tag/v1.1.0)。下载对应的压缩包、同名 `.sha256` 和 `.sha256.sig` 文件。已有 1.1 客户端可用 `mijia verify --archive 文件` 检查签名。先升级服务，再升级客户端。保留原本的证书和私有目录。精简 MCP 仍是 8 个只读工具。

## 1.0.0 让改动先在家里的历史记录上跑一遍

比如说「把走廊无人关灯从两分钟改成五分钟，中间有人回来就重新计时」。Agent 可以拉取原规则，导出改后的卡片，模拟第三分钟有人回来的情况，用近期的本地记录对比前后结果。缺失的输入和未结束的定时器会单独列出。你确认后才提交，逐条回读，保留成组撤销所需的记录。

- [本地操作指南](docs/operations-10.md) 包含 0.9.x 后续功能、14 个模板、设备能力卡、外部场景检查、活动记录、用电统计和备用通道。用 `mijia recipes list`、`mijia commission` 开始。
- [编辑与恢复](docs/rule-workflow.md) 和 [模拟与回放](docs/simulation.md) 说明怎么核对实际改动和历史输入。精简 MCP 仍为 8 个只读入口。
- [按客户端授权](docs/access.md)、[蓝牙采集](deploy/ble/README.md) 和 [Apple 家庭桥](deploy/apple/README.md) 按需启用。常用读写优先走中枢或本地网关。中枢证书签发仍需有效授权。
- [下载 1.0.0](https://github.com/lazyalex616/mijia-geek-mcp/releases/tag/v1.0.0) 提供五个平台的原生程序、Skill 和 Linux amd64、arm64 离线容器包。按 [安装说明](docs/setup.md) 核对校验值，已有部署先升级服务端。

## 0.9.0 先模拟，再把改动交给中枢

让 Agent 把“走廊无人关灯从五分钟改成两分钟”变成一次可复核的修改。先用同一段传感器记录比较两个版本。如果你离开三分钟又折返，新版会在第二分钟关灯，旧版可能还在等。再决定用哪个版本。模拟命令不会控制设备。

- [安装与升级](docs/setup.md) 提供原生程序、Skill、十款客户端的配置指导和离线演示。先试 `mijia demo`。从 [Releases](https://github.com/lazyalex616/mijia-geek-mcp/releases/tag/v0.9.0) 下载对应平台的包并核对 SHA-256。Linux amd64 也可用 `docker load -i mijia-geek-mcp-0.9.0-docker-amd64.tar.gz` 导入镜像，按 [部署说明](deploy/README.md) 配置独立状态目录与鉴权。
- [极客版模拟](docs/simulation.md) 支持多条规则、跨天、重复触发、变量和断线演练。用 `rules render` 画图，`rules investigate` 按时间核对相关规则的实际记录。缺失输入会降低结论的可信度。
- [规则修改](docs/rule-workflow.md) 包含本地和网关双向差异、整批预检、迁移、模板、排版、私有版本与恢复。先更新服务再用新版客户端，请勿向未升级的服务尝试新预览参数。
- [本地运行](docs/operations-09.md) 包含房间分析、日历汇总、告警、独立通道诊断、备用控制和命令示例。上述 0.8.x 后续改进随 0.9.0 一并发布。精简 MCP 继续只提供 8 个入口。

## 0.8.4 设备引用查询与摄像机状态

- 反查自动化时，空白搜索词不会展开成全屋设备。找不到设备时会提示先查设备清单。已找到但没有被任何规则使用的设备仍返回零引用。已删除的设备可继续按原 ID 查残留引用。
- 只显示 Markdown 的客户端也能看到引用设备的规则是否启用。开启 `withReadings` 后，可查看数值、来源、缓存和过期标记，文本型读数请查结构化结果。
- 0.8.3 增加了 4 变焦版自动归位后的倍率同步。0.8.4 按摄像机实际采样时间计算位置数据的新鲜度。反复读取缓存或刷新网络流量都不会让旧位置重新有效。详见[摄像机控制](deploy/camera.md)。

## 0.8.2 首次 Rust 发布

包含 0.8.0 的全部功能、摄像机变焦的连续两次回读和极客版备用通道的重复触发修复。变量卡片依赖条件从假变为真。每次发新请求前复核复位状态，控制回执不明时停止，不重发。仅对核实过的挂起读请求使用 `mijia bridge reset NAME --execute`。

## 0.8.0 用自然语言维护极客版规则

可以先让 Agent 尝试“找出所有控制客厅灯的规则，说明每条规则在什么情况下开灯，先不修改”。确认目标以后，再指定需要调整的条件和必须保留的行为。检查预览中的卡片、连线、条件和备注，写入完成后以网关回读为准。遇到超时，先看最新状态，不能自动重发。

| 想做的事 | 入口 |
|---|---|
| 检查规则冲突、导出和对比 | `mijia automation conflicts`、`mijia backup NEW_FILE`、`mijia backup diff A B` |
| 本地运行诊断和控制权限 | `mijia routes`、`mijia metrics`、`mijia diagnose`、[联网审计](docs/native-08.md) |
| 通过已授权的极客版卡片读取和控制 | [备用通道](docs/geek-bridge.md)，仅显式调用，不会自动重放 |
| 按房间调节多联机、恒温和模拟 | [自动化策略](docs/automation.md)，支持热加载、按设备暂停和持久化反馈 |
| 跨设备场景和历史统计 | [0.8 CLI](docs/cli-08.md)，先预检再按顺序执行 |
| 可选硬件 | [Yeelight LAN](docs/lan.md) 和 [BLE 接收器](deploy/ble/README.md)，需设备支持及独立授权 |

精简只读接口仍为 8 个工具。控制和管理通过原有授权入口提供，不在精简接口增加写操作。默认不启用恒温控制，不会自动替你创建生活场景。

## 0.7.0 本地运行与多联机联动

本版本保留 47 个完整工具和 8 个精简只读工具。优先使用 CLI 和 Skill。极客版登录不可用时，原生 VRF 可独立核对已绑定内机。中枢设备只使用已验证清单与当前 MIPS 名单的交集，以及磁盘上的型号定义。主动暂停后不恢复设备控制。规则编辑和图内触发仍需要极客版连接。

```sh
mijia cert status
mijia offline Desk light/on
mijia health
mijia events
mijia watch --limit 3
mijia automation status
mijia ac Studio cool 26 low on --dry-run
mijia ac all power off --dry-run
mijia ac history Studio --days 7
```

[本地自动化](docs/automation.md)支持图内时间戳、瞬时事件、实测温差、人工优先和有序预设。新策略默认预览，不主动启用任何真实控制。组合操作逐项执行，先前成功的步骤可能已经生效。出现不确定回执时停止并只读核对。活动时间为有覆盖数据的估算，无法换算用电。详见[部署与续签](docs/native-07.md)及[可选通知](deploy/notify/README.md)。

## 0.6.1–0.6.3 兼容性

0.6.1 和 0.6.2 保护手机观看时的摄像机位置，减少流量抖动造成的误判。0.6.3 兼容[中枢代理重写内部 RPC 编号](https://github.com/XiaoMi/ha_xiaomi_home/issues/916#issuecomment-2745255842)。只有当前会话的消息编号、唯一回执行和完整属性地址都一致时，才会接受不同的内部编号，并标记 `rpcIdRewritten`。回执缺失时不自动重发。

## 0.6.0 中枢与多联机直连

服务可以在 NAS 上独立连接中枢和 VRF 二级网关。中枢使用固定身份的双向 TLS、MQTT 和本地订阅。空调通过局域网 miIO 单独核对父网关和每台内机。两条路径独立配置，失败时不转发到其他写入通道。

- 用 `mijia sources` 和 `mijia doctor` 核对 `hubTransport`、`vrfTransport`、连接、订阅与续期状态。
- 用 `mijia get 设备 属性 --fresh` 确认读数来源。直连中枢标记为 `native_mips`，`mijia ac` 的直连标记为 `native_miio`。旧适配器标记为 `ha_adapter`。
- 运行期可不加载 HA 读写适配器。可选的 HA 续签服务仅在证书到期前 3 天处理固定公钥对应的请求。极客版自动登录、首次获取型号规格和部分摄像机功能有各自的联网要求。
- [直连部署、授权和回退](docs/native-mips-discovery.md) 介绍命令与权限。请勿复用其他客户端的证书或 MQTT 身份。

## 0.5.2 摄像机归位保护与电视预热

在保留空调与 CLI 功能的基础上，可用[签名的外网上行流量样本](deploy/camera_traffic/README.md)为摄像机自动归位增加保护。上行安静不能证明局域网中无人观看。可选预热已有的电视转码流，避免重复建立会话，代价是持续占用部分资源。具体参数见[摄像机部署说明](deploy/camera.md)。

## 0.5.1 多联机与命令发现

`mijia ac` 通过原生 miIO 或 [HA 适配器](deploy/home_assistant/README.md#local-vrf) 已有的二级网关连接读取已绑定内机。每台显示电源、模式、设定温度、风速、室温与故障值。内机单独列出，极客版的原始设备清单和规则卡片保持原样。

```sh
mijia list --limit 8 --offset 0
mijia help ac --json
mijia schema mijia_climate
mijia devices --fields name,roomName,online
mijia ac
mijia ac 主卧
mijia ac 主卧 温度 26 --dry-run
mijia ac 主卧 模式 制冷 --dry-run
mijia ac 主卧 风速 自动 --dry-run
```

预览确认后按授权用 `--execute` 替换 `--dry-run`。一次只改一台的一个属性，回执不明确时先重新读取，禁止自动补发。配对和授权依旧独立于 CLI。摄像机、门铃、遥控器快捷模式和中枢指示灯通过现有 `capabilities` 和 `set` 操作。具体型号与限制见[摄像机说明](deploy/camera.md)。

精简 MCP 的 8 项只读工具保持不变。在 `/mcp/control` 或完整 `/mcp` 使用 `mijia_climate`。0.6.0 起可配置原生发现和独立连接。

## 0.5.0 本地控制与 0.4.1 查询改进

这两组功能随 0.5.0 一起交付。日常操作优先用 [Skill](.agents/skills/mijia-automation/SKILL.md) 和命令行。将原生可执行文件以 `mijia` 名称放入 PATH，或直接用 `mijia-geek-mcp`。命令复用 NAS 网关会话，具体配置见[部署说明](deploy/README.md#cli-and-mcp-profiles)。

```sh
mijia status
mijia version
mijia lights --on
mijia devices --room 主卧
mijia history 温湿度计 温度 --days 7
mijia capabilities 床头灯
mijia set 床头灯 light/brightness 35 --dry-run
mijia doctor --with-readings
```

`set`、`action`、`batch` 和 `scene` 默认预览。仅在授权明确且范围经过核对时添加 `--execute`。需要单独配置[本地中枢适配器](deploy/home_assistant/README.md)的控制权限，未配置时只读功能仍可用。精简 MCP 地址为 `/mcp/lite`，仅提供 8 项只读操作，完整 HTTP 客户端继续使用 `/mcp`。

## 0.4.0 本地属性、快照与轨迹

新工具只读，不执行卡片。配置[可选的本地会话适配器](deploy/home_assistant/README.md)之后，NAS 可以通过已经获授权的局域网中枢连接读取设备属性和接收变更。自动化规则、日志、变量和设备清单继续走极客版连接。普通查询默认只接受本地中枢读数和本地推送，不自动调用小米云属性 API。

| 想了解什么 | 调用示例 |
|---|---|
| 哪些设备有本地读取或推送资格 | `mijia_get_data_sources {}` |
| 主卧主灯的开关和亮度 | `mijia_get_properties {"device":"主卧/主灯","properties":["开关","亮度"]}` |
| 按设备电量排序的低电量列表 | `mijia_snapshot {"capability":"read:电量","properties":["电量"],"batteryBelow":20,"onlyIssues":true}` |
| 一条规则当前关联的属性和变量 | `mijia_snapshot {"id":"<规则 ID>"}` |
| 哪条分支没有满足条件 | `mijia_trace {"id":"<规则 ID>","minutes":60}` |
| 本次连接期间采集的温湿度趋势 | `mijia_get_history {"did":"<设备 ID>","minutes":60}` |
| 两次采集之间变化了什么 | `mijia_compare_snapshot {"before":"<快照 ID>","after":"<另一快照 ID>"}` |

名称需在当前网关内唯一。`complete=false` 时检查逐项错误、过期标记及数据来源。当前条件不能替代历史执行证据。没有读取权限、没有持久属性或只有事件的设备可能没有当前值。全屋快照默认每台设备优先查看至多 5 个关键属性，指定 `properties` 可改查其他属性。内存记录和快照随网关会话失效。可选 SQLite 归档保留同一已核实中枢的本地数字和布尔观测。完整参数和时效规则见[读取说明](deploy/README.md#状态读取和诊断)。

## 0.3.0 设备目录和健康检查

| 你想知道什么 | 对应调用 |
|---|---|
| 哪些房间有离线设备 | `mijia_get_rooms {}` |
| 主卧哪些灯能调亮度 | `mijia_get_devices {"room":"主卧","category":"照明","capability":"write:亮度"}` |
| 哪个服务提供色温 | `mijia_get_device {"dids":["主卧/主灯"],"capability":"色温"}` |
| 哪些规则引用夜间照明组 | `mijia_find_device_usage {"group":"夜间照明"}` |
| 哪些卡片涉及亮度 | `mijia_query_rules {"group":"夜间照明","property":"亮度"}` |
| 启用的规则是否受离线设备、过期规格或失效变量影响 | `mijia_health_check {"enabledOnly":true,"refresh":true}` |

设备能力描述支持的操作和取值范围。它不提供当前温度或亮度。`online` 缺失表示网关没有报告状态。缺少规格的设备可能无法参加能力筛选，注意 `unresolved`。同名设备使用 `房间/名称` 或设备 ID。详情见[设备检索与偏好](deploy/README.md#设备检索与偏好)。

规则文本可以写 `a set 主卧/主灯 亮度 = 30%`。服务端按真实设备规格解析服务、属性、动作、枚举和单位，导出仍保留数字地址。输入的设备与能力必须能唯一匹配。该语法描述自动化卡片，不会提供直接遥控功能。

## 写入前一定校验

写入网关之前固定做两项检查，任意一项不通过就不写入，并把原因交给 AI 修正：

- **结构校验**：节点之间的连线是否完整，端口是否接对
- **设备能力校验**：按设备真实的 MIOT Spec 核对属性是否存在、能不能写、取值是否在范围内，引用的变量是否存在

修改已有规则先用 `mijia_get_graph` 读取当前 `hash`，将它作为 `baseHash`。移动卡片或全量重排还要把 `layoutHash` 作为 `baseLayoutHash`，预览也要提供版本。旧卡片 ID 可原样编辑，新卡片只用英文字母和数字。

读写规则用一行一个节点的紧凑文本，设备直接写名称，修改只提交变化的几行，并带上读取时的 hash，规则在这期间被改过就拒绝写入：

```text
t   at 20:00:00 days=workday -> chk
chk get 客厅吸顶灯 2/1 = true -> off
off set 客厅吸顶灯 2/1 = false
```

定时和时间段省略 `days=` 表示「每天」。指定星期（如 `days=1,2,3`）表示「自定义」，七天全选也是「自定义」。法定工作日写 `days=workday`，法定节假日写 `days=holiday`。改写规则时如果日期设置被改掉，返回结果里会带上 `warnings` 提醒；卡片的坐标和简化显示状态会自动保留。完整语法见 [规则文本格式](.agents/skills/mijia-automation/references/rule-text-format.md)。

## MCP 工具列表

共 47 个工具。创建和修改规则的工具需要配合 `mijia-automation` Skill。

<details>
<summary><b>展开完整工具列表</b></summary>

<table>
  <thead>
    <tr><th>分类</th><th>工具</th><th>描述</th></tr>
  </thead>
  <tbody>
    <tr>
      <td rowspan="3">连接</td>
      <td><code>mijia_auth</code></td>
      <td>连接米家网关（需 6 位一次性登录码；已连接时无需再次认证。<code>reconnect=true</code> 更换网关或重新登录，新连接成功后才替换原连接）</td>
    </tr>
    <tr>
      <td><code>mijia_disconnect</code></td>
      <td>断开网关连接（所有客户端都会断开，且本进程停止自动登录。可手动重新登录）</td>
    </tr>
    <tr>
      <td><code>mijia_status</code></td>
      <td>检查连接状态（<code>verify=true</code> 实际询问网关一次，确认连接可用）</td>
    </tr>
    <tr>
      <td rowspan="9">设备</td>
      <td><code>mijia_get_devices</code></td>
      <td>按房间、名称、类别、在线状态、能力和分组组合筛选设备</td>
    </tr>
    <tr>
      <td><code>mijia_get_device</code></td>
      <td>设备详情 + MIOT Spec 能力（默认精简摘要，<code>detail=full</code> 取完整对象，<code>siids</code> 只看指定服务）</td>
    </tr>
    <tr>
      <td><code>mijia_find_device_usage</code></td>
      <td>一次扫描全部规则，找出引用指定设备的规则和节点，并列出残留引用</td>
    </tr>
    <tr>
      <td><code>mijia_get_rooms</code></td>
      <td>分房间统计在线、离线及未报告状态的设备，单列未分组成员</td>
    </tr>
    <tr>
      <td><code>mijia_device_preferences</code></td>
      <td>管理与中枢身份绑定的本地别名、自定义类别、收藏、静态和动态组</td>
    </tr>
    <tr>
      <td><code>mijia_health_check</code></td>
      <td>只读核对设备、规则卡片、变量和执行日志，默认跳过备份</td>
    </tr>
    <tr>
      <td><code>mijia_calibrate_camera</code></td>
      <td>可选的 3 Pro 云台校准。默认只预检，<code>execute=true</code> 会转动镜头。详见<a href="deploy/camera.md">摄像机直连设置</a>。</td>
    </tr>
    <tr>
      <td><code>mijia_camera_ptz</code></td>
      <td>三款相机可读电机坐标和 <code>op=activity</code> 静默归位状态。3 Pro 另支持点动和只读视觉复核。可配置<a href="deploy/camera.md#归位后的视觉复核">归位后的视觉复核</a>。</td>
    </tr>
    <tr>
      <td><code>mijia_camera_presets</code></td>
      <td>查询、切换、新增、修改和删除米家常看位。写入默认预览，修改及删除校验整表版本，保护自动归位编号。</td>
    </tr>
    <tr>
      <td rowspan="6">状态</td>
      <td><code>mijia_get_properties</code></td>
      <td>按设备、房间、分组或多设备清单读取属性，逐项返回来源和时效</td>
    </tr>
    <tr>
      <td><code>mijia_snapshot</code></td>
      <td>保存设备及变量状态，可只显示异常</td>
    </tr>
    <tr>
      <td><code>mijia_get_data_sources</code></td>
      <td>查看中枢读写隔离后的本地读取、推送及可用实体映射</td>
    </tr>
    <tr>
      <td><code>mijia_trace</code></td>
      <td>对照执行日志和当前条件，定位阻塞卡片和证据缺口</td>
    </tr>
    <tr>
      <td><code>mijia_get_history</code></td>
      <td>查询会话及可选归档观测记录、变化次数、覆盖时间与分属性统计</td>
    </tr>
    <tr>
      <td><code>mijia_compare_snapshot</code></td>
      <td>按设备、服务、属性和变量标识比较快照</td>
    </tr>
    <tr>
      <td rowspan="3">本地控制</td>
      <td><code>mijia_control_capabilities</code></td>
      <td>按设备、规格、路由和授权查看本地控制资格</td>
    </tr>
    <tr>
      <td><code>mijia_control</code></td>
      <td>预览或执行单项、批量、临时场景，逐项返回回执和属性读回</td>
    </tr>
    <tr>
      <td><code>mijia_climate</code></td>
      <td>按已验证的 VRF 二级网关列出内机、读取状态、预览和写入指定属性</td>
    </tr>
    <tr>
      <td rowspan="13">规则</td>
      <td><code>mijia_get_graphs</code></td>
      <td>获取规则列表</td>
    </tr>
    <tr>
      <td><code>mijia_get_graph</code></td>
      <td>获取规则详情（<code>format=text</code> 返回紧凑文本，<code>focus</code> 只看相关节点，<code>ifNoneMatch</code> 未变化时只回 hash；返回 <code>hash</code>）</td>
    </tr>
    <tr>
      <td><code>mijia_create_graph</code></td>
      <td>创建规则，可同时创建本规则变量</td>
    </tr>
    <tr>
      <td><code>mijia_patch_graph</code></td>
      <td>增量修改（修改首选）：一次调用完成文本新增/替换、合并、删除、备注操作和建变量，写入前双重校验，只返回改动明细；日期过滤等语义被改动时返回 <code>warnings</code></td>
    </tr>
    <tr>
      <td><code>mijia_put_graph_text</code></td>
      <td>用一份完整紧凑文本替换规则，供本地规则文件同步脚本使用</td>
    </tr>
    <tr>
      <td><code>mijia_query_rules</code></td>
      <td>在服务端按变量、设备、节点类型跨规则查询，只返回命中的节点</td>
    </tr>
    <tr>
      <td><code>mijia_get_log</code></td>
      <td>读取执行日志并在服务端按规则、节点、时间过滤，可只返回各节点执行次数</td>
    </tr>
    <tr>
      <td><code>mijia_update_graph</code></td>
      <td>整图替换（兼容保留）</td>
    </tr>
    <tr>
      <td><code>mijia_delete_graph</code></td>
      <td>删除规则，并清理对应的本规则变量</td>
    </tr>
    <tr>
      <td><code>mijia_toggle_graph</code></td>
      <td>启用/禁用规则</td>
    </tr>
    <tr>
      <td><code>mijia_validate_graph</code></td>
      <td>校验结构完整性（可传已保存规则的 <code>id</code>）</td>
    </tr>
    <tr>
      <td><code>mijia_check_layout</code></td>
      <td>只读检查卡片布局：重叠、可能重叠、穿卡连线和交叉估计；可预览挪动或重排的效果</td>
    </tr>
    <tr>
      <td><code>mijia_validate_graph_capabilities</code></td>
      <td>按真实 MIOT Spec 校验设备能力和变量引用（可传 <code>id</code>，结果看 <code>valid</code> 字段）</td>
    </tr>
    <tr>
      <td rowspan="6">草稿</td>
      <td><code>mijia_graph_draft_begin</code></td>
      <td>开始草稿（超过 10 个节点时分块上传，30 分钟后过期）</td>
    </tr>
    <tr>
      <td><code>mijia_graph_draft_append</code></td>
      <td>追加一批节点（每批最多 25 个）</td>
    </tr>
    <tr>
      <td><code>mijia_graph_draft_edit</code></td>
      <td>按节点 ID 替换、增加或删除草稿节点</td>
    </tr>
    <tr>
      <td><code>mijia_graph_draft_status</code></td>
      <td>查看草稿状态</td>
    </tr>
    <tr>
      <td><code>mijia_graph_draft_commit</code></td>
      <td>校验并提交草稿，创建规则</td>
    </tr>
    <tr>
      <td><code>mijia_graph_draft_discard</code></td>
      <td>丢弃草稿（不删除已创建的规则）</td>
    </tr>
    <tr>
      <td rowspan="6">变量</td>
      <td><code>mijia_get_variables</code></td>
      <td>获取变量列表</td>
    </tr>
    <tr>
      <td><code>mijia_get_variable_value</code></td>
      <td>获取单个变量的当前值</td>
    </tr>
    <tr>
      <td><code>mijia_get_variable_config</code></td>
      <td>获取单个变量的配置</td>
    </tr>
    <tr>
      <td><code>mijia_create_variable</code></td>
      <td>创建变量（id 只能是字母数字）</td>
    </tr>
    <tr>
      <td><code>mijia_set_variable</code></td>
      <td>设置变量值</td>
    </tr>
    <tr>
      <td><code>mijia_delete_variable</code></td>
      <td>删除变量（仍被规则引用时拒绝删除）</td>
    </tr>
    <tr>
      <td>维护</td>
      <td><code>mijia_call_api</code></td>
      <td>直接调用网关原始 API，仅限白名单内的只读方法，用于排障</td>
    </tr>
  </tbody>
</table>

</details>

## 安全说明

- **规则和变量通过局域网连接网关**。设备能力校验会从 `miot-spec.org` 读取公开型号定义。启用自动登录或摄像机直连时，服务还会访问小米云以登录账号、核对设备并申请对应授权。
- **常驻服务监听非本机地址时必须设置访问密码**（`MCP_AUTH_TOKEN`），否则拒绝启动。
- **排障用的 `mijia_call_api` 只开放只读方法**，不能绕过校验写网关。
- **删除前有检查**：变量还被规则使用时拒绝删除；删除规则时一起清理它自己的变量。

## 常见问题

**登录码提示错误，但我确定没输错？**
登录码只能用一次，不管成功还是失败，用过就作废了。取一个新的再试。

**AI Agent 里看不到 mijia-geek，或者显示连接失败？**
本机运行 `mijia-geek-mcp --version` 检查安装路径。共享服务分别检查 `/healthz`、`/mcp`、Host 白名单和令牌，再用 `mijia_status` 的 `verify=true` 核对真实网关。

**连不上网关？**
确认电脑（或服务器）和网关在同一个局域网，地址是 `http://` 加网关 IP，并且「自动化极客版」已开启。

**AI 说创建规则需要 Skill？**
将仓库的 `.agents/skills/mijia-automation` 目录安装到客户端的技能目录并刷新客户端。

---

## 参与贡献

Rust 变更请执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --locked --all-targets -- -D warnings` 和 `cargo test --workspace --locked`。测试只使用模拟网关。

```
.agents/skills/mijia-automation/  规则 Skill
crates/       Rust 规则、服务、网关、状态、MCP 和命令行
tests/fixtures/  合成样本、工具接口和兼容性检查
deploy/       常驻服务脚本与 Docker，见 deploy/README.md
```

更多文档：[部署指南](deploy/README.md) · [规则文本格式](.agents/skills/mijia-automation/references/rule-text-format.md)

## License

[MIT](LICENSE)

## 致谢

[Model Context Protocol](https://modelcontextprotocol.io/)

### 摄像机预览与外网观看保护

可选的电视预览预热和独立的外网、远端分析流量计量见[部署说明](deploy/camera.md)。可选的 [Wi-Fi 采集器](deploy/camera_traffic/README.md#local-wi-fi-viewing) 会扣除 NAS 和外网流量。两路均确认安静后，按最近活动时间计算 90 秒，已核实的安静时段也计入等待。该功能只能估计是否有人观看，不能统计人数。
