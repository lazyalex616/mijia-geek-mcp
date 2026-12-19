---
name: mijia-automation
description: 米家自动化极客版规则与变量管理指南。当用户想要创建智能场景、设备联动、定时任务、条件触发，或创建、读取、修改、删除自动化变量时使用此 Skill。
metadata:
  author: oh-my-sage
  version: "4.0"
---

# 米家自动化规则创建

Rust 版默认离线。开启真实网关接入后先用 `mijia_status` 检查连接，已连接时直接复用。启用了自动登录时先等待服务恢复并重新检查状态，不要主动刷新、索取或保存登录码。确认自动登录不可用时再使用手动认证。真实写入还要求部署端预先配置并核实中枢身份。草稿回执不表示网关已保存。

## 设计新自动化时的知识检索

不要一开始就堆节点。先把需求拆成：触发、状态、变换、条件、动作、退出、恢复，再读取 [知识索引](references/index.md) 中最相关的一至三个模式文件。

快速选择模式：

| 问题 | 模式 |
|---|---|
| 需要跨事件记住值、模式或时间点 | `PAT-STATE-01` |
| 需要计算、映射、取整、量化或夹紧 | `PAT-NUM-01` |
| 需要多源汇总、任一/全部或至少 k 个 | `PAT-AGG-01` |
| 需要日期、时长、时间窗口或节律 | `PAT-TIME-01` |
| 需要重复执行、停止、清零或恢复 | `PAT-LOOP-01` |
| 需要设备跟随、双向同步或按实际状态切档 | `PAT-SYNC-01` |
| 需要跨设备型号、跨规则、模板或虚拟事件 | `PAT-ADAPT-01` |

常见组合：节律照明 = `TIME + NUM + LOOP`；外部可改档设备 = `STATE + SYNC`；重复提醒 = `STATE + LOOP + ADAPT`。

模式用于选择结构和发现风险，不是固定模板。组合模式后仍须根据目标设备 MIOT Spec 重新确定 DID、URN、字段、量程、步进、枚举和动作参数。不得照抄案例中的设备、阈值、变量名或私有标识。

案例知识按以下状态升级：

```text
video → ui-sample → graph-diff → local-tested → gateway-roundtrip → runtime-verified → reusable-pattern
```

视频案例只是设计线索。未达到 `runtime-verified` 的行为不得写成强制校验规则；达到 `reusable-pattern` 还必须满足脱敏、跨场景适用和边界明确，才可作为通用模式推荐。证据可从真实规则、源码或网关样本开始，不要求机械经过每一级。

完整节点字段按需读取 [米家自动化规则完全参考](references/mijia-complete-reference.md)，只读需要的节点小节，不要把全部节点定义和全部案例同时加载。

## 变量生命周期能力

变量管理分为三层，不能把其中一层的限制误判成网关不支持：

| 层级 | 能力与限制 |
|------|------------|
| 网关 API | 支持 `createVar`、`deleteVar`、`getVarValue`、`getVarConfig`、`setVarValue` |
| 专用 MCP 工具 | 使用 `mijia_create_variable`、`mijia_delete_variable`、`mijia_get_variable_value`、`mijia_get_variable_config`、`mijia_set_variable` |
| 通用原始 API 工具 | `mijia_call_api` 只允许只读方法；写方法被拒绝不代表网关没有写能力 |

关键规则：

- 单独的全局变量用 `mijia_create_variable` 创建，数字和字符串都支持；`type: "number"` 时 `value` 传数字（客户端把数字当字符串传来时，数字字符串会自动转成数字，非数字会被拒绝）。
- 规则自己的变量随规则一起声明更省事：
  ```
  mijia_patch_graph (修改规则)
    → variables: [{id: "testNum01", name: "显示名", scope: "rule", type: "number", value: 0}]
  ```
  `scope: "rule"` 表示本规则变量。变量 ID 只需满足下方的 `^[a-zA-Z0-9]+$`，没有固定前缀或长度要求。两种方式创建的变量在 UI 都正常显示。
- `mijia_set_variable` 只修改已存在变量，不会自动创建。
- `varSetNumber`、`varSetString`、`deviceInputSetVar` 和 `deviceGetSetVar` 只写已存在变量，不能用作变量创建器。
- 变量 ID 必须匹配 `^[a-zA-Z0-9]+$`，不能含下划线、连字符或中文；显示名称 `name` 可以包含中文。
- `type` 只能是 `number` 或 `string`，初始值和后续值必须与类型一致。
- `createVar` 的显示名称必须放在 `userData: { name }`，不能传顶层 `name`。缺少 `userData.name` 时变量虽可按 ID 读取，但极客版 UI 的变量选择器不会显示它。
- 删除变量前检查所有规则引用；删除是不可恢复操作。

### 本规则变量的作用域名与创建时机

- 作用域名 = `R` + **规则 ID**（原样拼接）。例：规则 `1700000000000` → 作用域 `R1700000000000`。可用 `mijia_call_api getVarScopeList` 核对。
- 节点里写 `"scope": "rule"` 会被替换成真实作用域的，**只有**新建规则的工具：`mijia_create_graph` 和 `mijia_graph_draft_begin`（草稿提交时创建规则）。
- `mijia_patch_graph` 的 `variables` 参数可以为已有规则新增变量，但只替换 **`variables` 声明里**的 `scope: "rule"`；节点本身不会被改写。补丁里的节点必须用紧凑文本的 `$R.变量名`，或在 JSON 节点里写真实作用域 `R<规则ID>`。
- `mijia_update_graph` 没有 `variables` 参数，也不会替换节点里的 `"scope": "rule"`；用它时先用 `mijia_create_variable` 以真实作用域 `R<规则ID>` 建好变量，或改用 `mijia_patch_graph` 的 `variables`。

### 工具缺失或写入失败时

按以下顺序判断，不要直接宣布“网关无法读写变量”：

1. 查看当前 MCP 工具列表是否包含上述专用变量工具。
2. 工具缺失时检查运行中的 MCP 是否为旧构建；源码新增工具后必须重新构建并重启 MCP，当前进程不会动态注册新工具。
3. 查看 `crates/mijia-mcp/src/tools/`、`crates/mijia-service/src/commit.rs` 和运行中服务的版本，确认工具已加载。
4. `mijia_set_variable` 返回变量不存在时，改用 `mijia_create_variable`，不要尝试用规则节点自动创建。
5. `mijia_call_api` 拒绝 `createVar` 等写方法时，改用专用工具，不要放宽通用工具的只读白名单。
6. 若怀疑功能曾存在但被回归删除，检查 Git 历史或 Session 中的真实工具调用记录，再下结论。

实机验证过的生命周期：创建临时变量 -> 读取配置和值 -> 修改 -> 回读 -> 删除 -> 再次读取确认不存在。创建或恢复变量工具后应完整执行一次该流程，并清理临时变量。

当前 MCP 没有某个工具不代表网关不支持，不要靠猜测 API 名称试探；中枢固件版本带来的变化（0.11.5 节点集合未变）见 [中枢固件版本变化](references/gateway-firmware.md)。

## 规则结构

规则 = `{id, nodes, cfg:{id, enable, uiType:"graph", userData:{name, lastUpdateTime, transform}}}`，`id` 为 13 位纯数字（完整结构见参考的「完整规则结构」）。创建与修改工具会自动补全 `cfg`，一般只需关心 `nodes`。

**节点位置自动布局**：创建和修改时不需要手动设置 `cfg.pos`。新规则按连接关系分层排版（主流程从左到右，分支上下排列，备注在流程上方）；修改已有规则时已有卡片不动，只给新卡片找不重叠的空位；本次摆放或移动的卡片与任何卡片重叠时拒绝写入。

## 关键校验规则

1. **节点 id**：只允许 `[0-9a-zA-Z]`，不能用连字符；下划线结构校验只给 warning（网关可能接受），但紧凑文本不支持，也不要用
2. **outputs 连接格式**：`"portName": ["nodeId.inputPort"]`（必须是点分隔，如 `"cond1.trigger"`）
   - ❌ 错误：`"output": ["cond1"]`（缺少 `.inputPort`）
   - ✅ 正确：`"output": ["cond1.trigger"]`（条件节点的触发输入；timeRange 等条件源连 `cond1.condition`）
3. **outputs 值必须是数组**：`"output": []` ✓，`"output": null` ✗
4. **所有节点必须声明 outputs 端口**：即使没有输出连接，也要声明端口（如 `"outputs": {"output": []}`）
5. **deviceGet**：必须有 `outputs.output` 和 `outputs.output2`
6. **inputs 命名**：事件流程节点多用 `input`，`deviceOutput`、`condition` 用 `trigger`，各类型的完整端口名见下文「节点定义」；`timeRange`、`alarmClock` 等**源节点没有输入端口**（`inputs: {}`）
7. **dtype 映射**：`bool`→`boolean`，`uint8`/`int32`→`int`，`float`→`float`
8. **props 必须存在**：`"props": {}` 不能省略
9. **cfg.name**：值为节点类型名（如 `"deviceInput"`）
10. **cfg.unit/value**：delay 节点的 `cfg.unit` 和 `cfg.value` 是可选的（UI 显示用，单位为 `ms` / `s` / `min` / `hour`）
11. **一个输入口尽量只接一条线**：米家 App 的原生极客版编辑器不允许第二条线接进同一个输入端口；网关本身接受并能运行这种连法（很多通过 MCP 创建的规则在事件输入上就是这样连的），但这样的规则在 App 里将无法再编辑。多源汇聚时优先先接到 `signalOr`（任一事件）的 `input0` / `input1`，再由 `or1.output` 连到目标输入，规则在 App 里仍可编辑。结构校验对这种连法只给 warning，不阻止写入。
12. **端口必须存在**：连到目标节点 `inputs` 里没有声明的端口，或连到没有输入端口的节点（deviceInput、alarmClock、timeRange、onLoad、varChange、deviceInputSetVar、nop），结构校验报 error 并拒绝写入。

## inputs/outputs 工作机制

`"inputs": {"trigger": null}` 里的 `null` **不是"未连接"**，而是**声明端口存在**。连接关系**完全由上游节点的 outputs 数组决定**（`"output": ["cond1.trigger"]`），所以生成规则后要逐个检查 outputs：目标节点存在、端口名是目标 inputs 里声明的、格式为 `目标节点ID.端口名`。

| 类型 | 特征 | 代表节点 |
|------|------|----------|
| **事件源** | 无输入，主动产生流程事件 | deviceInput, alarmClock, onLoad, varChange |
| **条件状态源/变换** | 向 condition 或 logic 提供布尔状态 | timeRange, 设备属性状态, logicOr/logicAnd/logicNot |
| **流程节点** | 接收事件后查询、判断、延时或执行 | deviceGet, condition, delay, deviceOutput |

**⚠️ 无输入节点不能接收上游连接。条件状态通常连接 `condition.condition`，也可以先进入 `logicOr` / `logicAnd` / `logicNot`，再连接 `condition.condition`。**

### 原生页面卡片名与节点类型对照

用户和教程说的是极客版页面上的卡片名，规则里写的是节点类型。名称来自网关当前极客版前端（`ai-config-v5`）：

| 页面卡片名（简化显示名） | 节点类型 | 端口 |
|---|---|---|
| 当-如果-就 | `condition` | 当=`trigger`，如果=`condition`；就=`met`，否则=`unmet` |
| 查询当前状态 | `deviceGet` | 查询=`input`；满足条件=`output`，否则=`output2` |
| 满足全部条件（状态与） | `logicAnd` | `input0..N` → `output` |
| 满足任一条件（状态或） | `logicOr` | `input0..N` → `output` |
| 状态非 | `logicNot` | `input` → `output` |
| 任一事件（事件或） | `signalOr` | `input0..N` → `output` |
| 本规则启用时 | `onLoad` | `output` |
| 切换模式 | `modeSwitch` | `output0..N` |

教程里的「与、或、非」就是这三种写法：与 = 多张查询卡串成一条线，或 `logicAnd`；或 = `logicOr`；非 = `condition.unmet` / `deviceGet.output2` 的「否则」出口，或 `logicNot`。

**按键切换一组灯（已做能力校验）**：一个按键同时开关多盏灯时，查其中一盏作为代表，开着就全关，否则全开；不要每盏灯各自翻转，否则状态不一致时会越按越乱。灯组（`group.*` did，如 `mijia.light.group3`）在网关里是普通设备，可以直接 `set group.xxx 2/1 = true`，也可以作为代表被查询。

```text
k   in <按键> <事件>          -> q
q   get <代表灯> 2/1 = true   -> off1 | on1
off1 set <代表灯> 2/1 = false -> off2
off2 set <灯组>   2/1 = false
on1  set <代表灯> 2/1 = true  -> on2
on2  set <灯组>   2/1 = true
```

### ⚠️ 网关不检查连接完整性（已验证）

网关 `setGraph` 只校验节点级别结构（字段类型、必填字段），不校验连接逻辑：condition 的 condition 端口未连接、deviceGet.output2 连到 state 节点都能保存，但运行时不工作。**因此不能依赖网关报错**；结构校验（`mijia_validate_graph`，写入工具也会自动执行）会拦下未声明的端口、连进无输入节点、condition 缺少来源等错误。

## 工作流程（必须遵循）

当用户要求创建/修改自动化规则时，按以下步骤执行：

1. **理解需求**：分析用户的自动化逻辑，确定需要哪些节点
2. **先写设计表**：列出业务触发、持续状态、true/false/unknown 分支、变量及初值、状态转换、循环启停、恢复动作、失败行为和所选模式
3. **生成节点列表**：按 [完整参考](references/mijia-complete-reference.md) 中的节点定义和上面的连接规则构建 nodes 数组（已有规则优先用紧凑文本）；超过 10 个节点时先列出事件边和状态边两张连接清单
4. **调用能力校验**：使用 `mijia_validate_graph_capabilities`，确认设备字段、权限、类型、范围、动作参数和变量引用
5. **调用结构校验**：使用 `mijia_validate_graph`，检查连接完整性
6. **修复错误**：任一校验器报告 error 时修复并重新校验，直到全部通过
7. **调用 `mijia_create_graph` 或修改工具**：两项校验通过后调用创建/修改工具；工具内部仍会再次校验。修改已有规则优先用 `mijia_patch_graph`（见下文）
8. **确认结果**：回读规则并确认启用状态、变量作用域和关键节点

设计表使用固定格式：

| 项目 | 设计 |
|---|---|
| 业务触发 | 哪个瞬时事件启动流程 |
| 持续状态 | 判断时读取哪些状态，值是否可能陈旧 |
| 分支 | true / false 分别做什么；unknown 如何识别和降级 |
| 变量 | ID、类型、初值、生产者、清理时机 |
| 状态转换 | 当前状态、允许的下一状态、异常兜底 |
| 循环 | start、每轮检查、最大次数、stop、zero |
| 恢复 | 结束、禁用、重启和人工操作后如何收敛 |
| 失败行为 | 查询失败、写入拒绝、校验失败或重试耗尽后停止、保持还是通知 |
| 模式与证据 | 选用的 PAT 及关键命题证据等级 |

`deviceGet.output2` 只表示比较结果不满足，不是查询失败或 unknown 专口。无法直接区分 unknown 时，用初始化/就绪变量、最后更新时间、在线状态或保守停止表达；不要虚构第三个输出端口。

**创建**超过 10 个节点的复杂规则时，不要调用两个独立校验工具后再重复发送完整图。先确认当前 MCP 工具列表包含 `mijia_graph_draft_*`，然后使用分块草稿流程。草稿工具不用于更新现有规则（更新见下文 `mijia_patch_graph` 一节）。草稿流程：

1. `mijia_graph_draft_begin` 创建草稿并取得 `draftId`。
2. `mijia_graph_draft_append` 每批追加 5 至 10 个节点，每个节点只上传一次。
3. 校验失败后用 `mijia_graph_draft_edit` 按 ID 修正或删除节点；用 `mijia_graph_draft_status` 查看轻量状态。
4. `mijia_graph_draft_commit` 只传 `draftId`；服务端一次完成结构校验、设备能力校验、布局和创建，不再调用两个独立校验工具。
5. 放弃方案时调用 `mijia_graph_draft_discard`；草稿保存在 MCP 所在机器当前用户的状态目录里（Windows 为 `%LOCALAPPDATA%\oh-my-sage`，其他系统为 `$XDG_STATE_HOME/oh-my-sage` 或 `~/.local/state/oh-my-sage`，可用环境变量 `OH_MY_SAGE_STATE_DIR` 指定；不只在内存中，MCP 重启后仍在），30 分钟未改动自动过期。

Use both validators for small graphs or if draft tools are unavailable. If a commit is uncertain, retain its draft and reserved graph ID. Read `mijia_graph_draft_status` and `mijia_get_graph` on the original hub. A confirmation attempt must keep the same draft ID. Do not create a replacement draft, resubmit the rule, or delete variables while the outcome is unknown.

### 修改已有规则：用紧凑文本，一条规则一读一写

读写已有规则时优先使用 [规则文本格式](references/rule-text-format.md)，不要来回传节点 JSON。

1. **读**：`mijia_get_graph {id, format:"text"}` 一次拿到备注（Markdown）和全部节点（一行一个）以及 `hash`。大规则只看相关部分：`focus:["节点ID"], depth:1`。已读过且只想确认没变：`ifNoneMatch:<hash>`。
2. **找引用**：「谁在读某变量 / 谁在写某设备属性」用 `mijia_query_rules {variable:"$livingOccupied"}` 或 `{device:"客厅音箱", property:"2/1"}`，不要逐条读规则。
3. **写**：一次 `mijia_patch_graph` 完成全部改动：
   - `add`：新增节点的文本，可多行，可含 `var` 声明和 `@tts`、`@pulse` 宏；ID 已存在会拒绝，不会误覆盖。
   - `replace`：整行替换已有节点；ID 不存在会拒绝。
   - `merge`：只改个别字段或连线（`outputs` 按端口整体替换），`removeIds`：删除节点并清理连线。
   - `note`：`{section, append}`、`{replace, with}`、`{changelog}` 修改备注，不用手工拼富文本，高度自动调整。
   - `variables`: declare only missing variables. On a lost reply, the server checks the hub before reporting success or an unknown outcome. Cleanup requires an acknowledged creation, unchanged ownership and no references.
   - `positions`：`{节点ID: {x, y}}` 只挪卡片；只挪位置也会保存。
   - `layout`：默认只给新卡片找空位；整理乱掉的规则用 `{mode:"full"}` 全图重排，`pinned` 指定不动的卡片。
   - `baseHash` 必传；挪卡片或重排时同时传 `baseLayoutHash`（读取时返回的 `layoutHash`），防止覆盖别人在 App 里挪过的位置。`dryRun:true` 只预览不写网关，但结构、布局、设备能力和变量校验与正式写入相同（本次声明的变量视为已存在），不通过时同样报错。
   - `name` / `enable`：改名或启停，与上面的节点改动一起写入，只保存一次。
4. **不必再单独校验和回读**：写入前已做结构与设备能力两项校验；返回值里的 `diff` 就是改动节点写入后的文本，`warnings` 列出本次新出现的结构警告（如一个输入接了多条线）和日期过滤变化，警告不阻止写入，但应向用户说明。
5. **交付前看布局**：返回值的 `layout` 列出重叠、可能重叠、穿卡连线数和交叉估计；需要确认坐标确实存进网关时传 `verifyLayout:true`（多一次网关往返），结果在 `savedPositionsVerified`。有问题先修再交付，修不了就如实报告。也可随时用只读的 `mijia_check_layout {id}` 检查，或带上 `positions` / `layout` 预览效果。穿卡和交叉是估计值，不代表原生网页实际显示，只用来判断是否好维护。保存会整条重写规则，网关可能重新加载规则，进行中的延时不保证延续，挪卡片也一样。
6. **改动很大**时使用 `mijia-geek-mcp rules pull <id>` 拉取规则，保留文件头和原 ID。修改正文后先运行 `mijia-geek-mcp rules push <file> --dry-run`，获准后再正式提交。
7. **看执行情况**：`mijia_get_log {graph, minutes}`；先用 `summary:true` 看各节点执行次数，找出执行链断在哪一步。
8. `mijia_patch_graph`, `mijia_put_graph_text`, `mijia_update_graph` (full replacement), `mijia_toggle_graph` and `mijia_delete_graph` all require `baseHash` from a fresh `mijia_get_graph` read, including previews. On conflict, reread and reconsider the intended edit. Never substitute a hash from an error. The content revision excludes positions, name and enabled state; check metadata explicitly and include `baseLayoutHash` for moves and full layout.

**⚠️ `mijia_create_graph` / `mijia_patch_graph` / `mijia_put_graph_text` / `mijia_update_graph` 内置了校验逻辑。如果节点连接有 error 级别的问题，工具会返回错误并拒绝调用 setGraph。修复后重新调用即可。**

## 节点定义

每种节点的完整 JSON 结构、字段说明和已实测的注意事项见 [米家自动化规则完全参考](references/mijia-complete-reference.md) 的「设备类 / 时间类 / 流程类 / 逻辑类 / 其他类 / 变量类节点」各节，需要时按节点类型读取对应小节。修改已有规则优先用 [规则文本格式](references/rule-text-format.md)，不必手写节点 JSON。

最容易踩的几条（细节与实测依据见参考）：

- **输入端口名**：`deviceGet`、`varGet`、`delay`、`statusLast`、`varSetNumber`、`varSetString`、`deviceGetSetVar`、`logicNot`、`modeSwitch` 用 `input`；`deviceOutput`、`condition` 用 `trigger`（condition 另有 `condition`）；`loop` 是 `start` / `stop`；`onlyNTimes`、`counter` 是 `input` / `zero`；`register` 是 `setTrue` / `setFalse`；`eventSequence` 是 `input1` / `input2`；`signalOr`、`logicOr`、`logicAnd` 是连续的 `input0..N`。
- **deviceInput 属性卡**：比较为真才向下游发信号；要同时响应「开」和「关」写两张卡（`= true` 和 `= false`）。
- **deviceGet / varGet**：必须同时声明 `output` 和 `output2`；`output2` 只表示比较不满足，不是查询失败，不能连 state 节点。查询结果不等于设备实时状态，安全动作要设计旧值和未知值保护。`deviceGetSetVar` 只有 `output`。
- **condition**：`trigger` 和 `condition` 都必须有来源；`condition` 未连接时网关允许保存，但实测不会走 `met`。
- **statusLast**：输入必须是持续状态（deviceInput 属性、varChange、timeRange、logic 节点、register、counter、statusLast），不能接 `signalOr` 等事件输出；持续为真只触发一次，要再触发需先翻回假。
- **register.output** 是上升沿：只在 false → true 那一刻发一次；接 `condition.condition` 当状态读。
- **logicNot**：输入条件不满足时它满足。
- **varChange**：只在值变化且比较为真时触发，比较本身就是过滤。
- **modeSwitch**：输出端口 `output0..N`；空分支仍占一个模式轮次；外部会改设备状态时优先用状态查询链。
- **用变量写设备属性**：数值属性 `dtype` 用 `number`，`min/max/step` 与属性范围一致；布尔属性 `dtype` 用 `boolean`，不带范围。`deviceInputSetVar` / `deviceGetSetVar` 的 `dtype` 用 `number`，不用 `int` / `float`。
- **定时与时间段**：省略 `days=` 表示「每天」（`"filter": {}`）。指定星期是「自定义」，七天全选也一样。只改时间时保留原来的[日期过滤](references/rule-text-format.md#日期过滤)。
- **delay**：`props.timeout` 是实际执行的整数毫秒；`cfg.unit` / `cfg.value` 只用于界面显示。

## 操作符与 dtype

| dtype | 允许的 operator | v1 值类型 |
|-------|----------------|----------|
| boolean | `=` | true/false |
| int | `>=`, `<=`, `=`, `!=`, `>`, `<`, `between`, `include` | 整数（`include` 时为整数数组；枚举属性必须用 `include`） |
| float | `>`, `<`, `between` | 数字 |
| string | `=` | 字符串 |

`include` 只用于整数型设备属性；`varGet` / `varChange` 不能用。

## 设备控制常见模式

常见取值（仍以目标设备 MIOT Spec 为准）：开关灯 `siid=2, piid=1, value=true/false`；亮度 `siid=2, piid=2, value=1-100`；窗帘开合 `siid=2, piid=1, value=0-100`。

## 详细参考

- [完整节点定义与校验规则](references/mijia-complete-reference.md)
- [规则文本格式](references/rule-text-format.md)
- [知识索引](references/index.md)

## 旧节点与写入恢复

- 旧卡片沿用原 ID。带特殊字符的节点优先用 `merge` 或 `positions`，紧凑文本出现 `raw` 时保留原始字段。若一个端口字符串能指向两个不同节点，先核对画布，不要猜测目标。
- 遇到部分完成或结果不明，先用 `mijia_get_graph` 读取当前卡片和连线，按作用域调用 `mijia_get_variables`。区分保留的占位规则、已创建的变量和最终保存的卡片。不要重发或主动清理未确认的资源。先前操作已核实的提示只针对上次操作。
- 读取设备时区分型号、属性数据格式和在线状态。若有 `typeError`，报告具体服务与属性的编号、原始格式及缺失依据，不把它猜成数字。

## 0.3.0 设备定位与只读巡检

- 只找设备时先用 `mijia_get_rooms` 或 `mijia_get_devices`，按 `room`、`category`、`query`、`online`、`capability`、`group` 组合过滤。使用 `write:亮度` 等前缀区分属性用途。仅需名称时不拉取全部设备详情。设备清单和规格不能证明当前属性值。
- 设备同名用 `房间/名称` 或 DID 区分。`mijia_get_device` 可按能力名过滤，遇到多个匹配服务请查看 `siid`、`piid`、`aiid` 和 `eiid`，不要依赖数组顺序。
- `mijia_device_preferences` 的 `list`、`set_device`、`set_group` 和 `delete_group` 用于当前中枢的本地偏好。别名和组不改米家设备。只在用户要求时改变偏好。管理静态组使用 `dids`，动态组使用 `filter`。收藏使用显式 `favorite` 布尔值。成员缺失时不自动替换。
- 一般健康检查用 `mijia_health_check`，需要关注运行中的自动化时使用 `enabledOnly=true`。默认不检查备份。`complete=false` 表示有数据未读全。`quietGraphs` 不能当作执行失败。优先说明受影响的设备、规则及卡片角色。

## 云台校准与静默归位

- 0.3.5 可显式绑定 3 Pro、4 变焦版和 4 Max AI。查坐标用 position，查独立静默倒计时用 activity。访问记录只有打开时间，不能用来判断观看结束。手机端纯数字裁切也可能无设备变化。
- 常看位 list 返回整表版本 baseHash。update 和 delete 必须传 index、baseHash，先预览，执行前再次确认对象。保留所有 1 号位及主机 2 号位。更新视角后，旧视觉参考必须重新采集。不要手动写归位请求变量模拟事件。
- 独立归位模式让网关保留门磁即时路径，移除周期强制归位。按设备检查 90 秒静默、门状态、常看位和连接。不要同时开启视觉自动控制。

### 3 Pro 直连

- 先检查登录并确认完整 DID 和型号。仅 `chuangmi.camera.061a01` 且服务端单独绑定的设备支持此通道。使用 `mijia_calibrate_camera` 时省略 `execute` 仅预检。
- 只有用户明确允许云台大幅旋转和短暂离开原监控范围时才传 `execute=true`。一次操作只下发一次，`sent` 需另查画面，`unknown` 或超时不得重发。确认恢复时对比同一常看位置的固定参照物。
- 校准后镜头可能停在默认方向。已有归位规则时先等下一次复核，不能用反复写入常看位替代机械校准。不要为该型号虚构校准动作编号。

- 使用 `mijia_camera_ptz` 的 `position` 读坐标，`nudge` 单次点动。使用 `mijia_camera_presets` 的 `list` 读常看位，`goto` 按编号定位，`add` 仅追加。实际写入显式指定 `execute=true`。先记录激活位、坐标及取景参照物。返回设备坐标或激活编号相同也要用画面确认回位。
- 启用规则定时校准时，核对服务端 `MIJIA_CAMERA_CALIBRATION` 的规则编号和时间，网关定时卡片写本规则数字变量 `cameraCalAt=now()`。时间戳并非校准完成证据。按实际耗时设置延迟，再读门磁并调用常看位，不要补发错过的动作。

- 视觉复核模式只使用指定归位规则写的全局 `cameraHomeAt`。关门确认后写 `now()`，开门清零。不要手动改写这个时间戳来模拟事件。查询 `mijia_camera_ptz` 的 `alignment` 仅读取当前画面偏差。以标记辨识、门磁、规则状态和校准后复测共同确认，失配时不自动补发校准。

## 0.4.0 只读状态查询

- 看到 `mijia_get_data_sources` 和 `mijia_get_properties` 后，先复用已有会话，按指定房间、别名、设备或组筛选。只请求需要的属性，区分设备在线、可读资格和已成功读取的值。不要把 `false`、`0` 或空字符串误认为缺失。
- 默认仅接受本地中枢结果。除非用户希望补充缓存，不要启用 `allowHa`。明确区分 `hub`、`hub_event`、`ha_cache`、`cached`、`stale` 和错误。HA 缓存可能来自其他路径。读不到值时禁止临时建规则、写变量或发设备动作来探测。
- `mijia_snapshot` 适合房间、设备组和规则快照。`mijia_compare_snapshot` 用返回的两个快照 ID 对照。`mijia_get_history` 只有本次会话的有限记录，要交代观测时间与缺口。不能把相邻观测估算出的时长说成精确运行时长。
- 分析自动化优先 `mijia_trace`。过去发生的事以 `history` 为准，`current` 仅说明此刻条件和分支。遇到状态不明、缺少回执、旧图或节假日条件，明确说明限制。
