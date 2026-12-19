## 设计新自动化时的知识检索

不要一开始就堆节点。先把需求拆成：触发、状态、变换、条件、动作、退出、恢复，再读取 [知识索引](index.md) 中最相关的一至三个模式文件。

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

完整节点字段按需读取 [米家自动化规则完全参考](mijia-complete-reference.md)，只读需要的节点小节，不要把全部节点定义和全部案例同时加载。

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

当前 MCP 没有某个工具不代表网关不支持，不要靠猜测 API 名称试探；中枢固件版本带来的变化（0.11.5 节点集合未变）见 [中枢固件版本变化](gateway-firmware.md)。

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

## 节点定义

每种节点的完整 JSON 结构、字段说明和已实测的注意事项见 [米家自动化规则完全参考](mijia-complete-reference.md) 的「设备类 / 时间类 / 流程类 / 逻辑类 / 其他类 / 变量类节点」各节，需要时按节点类型读取对应小节。修改已有规则优先用 [规则文本格式](rule-text-format.md)，不必手写节点 JSON。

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
- **定时与时间段**：省略 `days=` 表示「每天」（`"filter": {}`）。指定星期是「自定义」，七天全选也一样。只改时间时保留原来的[日期过滤](rule-text-format.md#日期过滤)。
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

- [完整节点定义与校验规则](mijia-complete-reference.md)
- [规则文本格式](rule-text-format.md)
- [知识索引](index.md)
