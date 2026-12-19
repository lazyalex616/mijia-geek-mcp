# 规则文本格式

读写已有规则时，推荐使用这种紧凑文本格式代替节点 JSON。一行写一个节点，固定内容（节点类型名、版本、设备 URN、输入端口声明、输出端口声明、比较类型 dtype、动态变量的取值范围等）由服务端自动补全。

实测 40 条规则（795 个节点）都能做到「JSON 转文本再转回 JSON」完全一致。文本体积约为 `mijia_get_graph` 默认 JSON 摘要的一半，写入时只需写有意义的部分，通常是同等 JSON 的五分之一左右。

## 中文能力和单位

```text
a set 主卧/主灯 开关 = 开
b set 主卧/主灯 亮度 = 30%
c get 客厅空调 室温 between 18℃ 28℃
d set 客厅空调 目标温度 = 23.5℃
e do 音箱 播报 {"文本":"到家了"}
```

以上仅展示卡片写法，各行依赖对应型号真实声明的能力。设备使用 DID、精确名称、私有别名或 `房间/名称`，含空格时加 JSON 双引号。属性、事件和动作可用标准英文短名或已识别的中文同义词。多路服务用 `light/亮度` 或 `2/亮度` 限定，仍有多个候选时显式提供数字地址。查询可返回多个候选，写入必须唯一。

所有带单位的字面量必须符合声明的属性单位、范围、步长及类型。百分比不会被自动换算到任意数值区间。枚举按设备的真实值表转换。例如 `人体存在 = 有人` 依赖该型号明确提供的状态枚举。`无人移动时长 = 120秒` 可匹配单位为分钟且枚举描述为 2 Minutes 的属性，实际写入的是这项枚举的编码。具名动作输入按该动作的参数表转换，缺失、多余、重复或不兼容的参数会被拒绝。导出保留实际 DID、数字地址和底层值。

## 旧节点标识

新卡片 ID 只使用英文字母和数字。旧卡片可以沿用原来的点号、横线、下划线和中文等字符。编辑带空格的旧 ID 时，在 `replace` 中使用 JSON 双引号。连线以最后一个点号区分节点和端口。出现简写无法无损表达的分隔符时保留 `raw` 格式。若整串恰好也是另一张卡片的 ID，或扩展端口本身包含点号，先核对原始连线，避免误删。

## 哪里用到

| 用途 | 方式 |
|---|---|
| 读取规则 | `mijia_get_graph {id, format:"text"}` |
| 只看某几个节点及其上下游 | `mijia_get_graph {id, focus:["saveVol"], depth:1}` |
| 新增、替换节点 | `mijia_patch_graph {id, baseHash, add:"...", replace:"..."}` |
| 整条规则替换 | `mijia_put_graph_text {id, baseHash, text}`，或本地 `mijia-geek-mcp rules push` |
| 跨规则查询的返回结果 | `mijia_query_rules` 的 `lines` |
| 写入后的改动明细 | `mijia_patch_graph` 返回的 `diff` |

The file client sends `# base:` as `baseHash` and, when present, `# layout:` as `baseLayoutHash`. Keep both headers unchanged while editing. Older files without the layout header can still update logic. Moving existing cards or requesting a full layout requires the saved layout revision. Keep the original ID and inspect the hub before resubmitting an uncertain write.

## 节点写法

```text
节点ID  类型简写  参数  [+{差异}]  [-> 连线]
```

| 写法 | 对应节点 |
|---|---|
| `a in <设备> 2/1 = true [preload]` | deviceInput（属性） |
| `a in <设备> 3.e1012 [args=[...]] [preload]` | deviceInput（事件） |
| `a get <设备> 2/1 = false` | deviceGet |
| `a set <设备> 2/2 = 30` | deviceOutput 写常量 |
| `a set <设备> 2/2 = $m2Bright` | deviceOutput 写变量（自动补 dtype 与 min/max/step） |
| `a do <设备> 7.a3 [{"piid":1,"value":"你好"}]` | deviceOutput 执行动作 |
| `a getvar <设备> 2/1 $R.savedVol` | deviceGetSetVar |
| `a vget $sleepMode = 1` | varGet |
| `a vchange $homeArrival = 1 [preload]` | varChange |
| `a vset $R.ms = "now()-{{$R.at}}"` | varSetNumber |
| `a sset $R.text = "缺水啦，{{$R.name}}"` | varSetString |
| `a delay 1.5s` / `a last 5s` / `a loop 2min` | delay / statusLast / loop |
| `a ntimes 1` / `a counter 3` | onlyNTimes / counter |
| `a range 16:00:00-20:59:59 [days=1,2,3]` | timeRange（缺省为每天） |
| `a at 21:00:00 [days=1,2,3]` | alarmClock 定时（缺省为每天） |
| `a sunset -30 @30.0,120.0` / `a sunrise +30 @...` | alarmClock 日落/日出（偏移单位为分钟） |
| `a condition`、`a signalOr`、`a onLoad` 等 | 没有参数的节点直接写类型名 |

- **设备**可以写 did，也可以写设备名称（名称含空格时加双引号）。名称不唯一时会报错并列出候选。
- **比较**支持 `=`、`!=`、`>`、`>=`、`<`、`<=`、`include [1,2]`、`between 1 5`。`include` 只用于整数型设备属性（`in`、`get` 的 int 属性，枚举属性必须用它）；`vget`、`vchange` 以及 float、bool、string 属性不能用 `include`。
- **变量**：`$名` 是全局变量，`$R.名` 是本规则变量，`$作用域.名` 是其他作用域的变量。
- **时长**单位：`ms`、`s`、`min`、`h`。`h` 写入为原生编辑器的单位 `hour`（`cfg.unit:"hour"`），读回仍显示为 `h`；旧规则里保存的 `cfg.unit:"h"` 也能原样读写。`last`（statusLast）的时长必须大于 0，`eventSequence` 的 `timeout` 也不能为 0，网关不接受，解析时就会报错。
- **日出日落偏移**必须是整数分钟（如 `sunset -30`），写小数会报错。

## 日期过滤

`range`、`at`、`sunrise` 和 `sunset` 共用以下选项。`day` 与 `inHoliday` 不能同时出现。

| 米家 App 选项 | 紧凑文本 | `props.filter` |
|---|---|---|
| 每天 | 省略 `days=` | `{}` |
| 自定义（例：周一至周三） | `days=1,2,3` | `{"day":[1,2,3]}` |
| 法定工作日 | `days=workday` | `{"inHoliday":false}` |
| 法定节假日 | `days=holiday` | `{"inHoliday":true}` |

星期编号从 0（周日）到 6（周六）。`r range 12:00:00-02:00:00` 表示「每天」；加上 `days=0,1,2,3,4,5,6` 则是「自定义」七天全选。执行日期相同，但原生编辑器区分这两种设置。

只改时间时，保留读到的 `days=` 或 `+{...}`。旧版导出的文本可能省略了七天全选的 `days=`，升级后写回旧文件前请对照新读取的文本。`mijia_patch_graph` / `mijia_put_graph_text` 会在 `warnings` 中提示日期设置的变化。

## 连线

```text
slp vget $sleepMode = 1 -> on | cond
range range 16:00:00-20:59:59 -> cond.condition
wait delay 1.5s -> speak, restDelay
```

- `|` 分隔第一、第二个输出端口：varGet/deviceGet 是 `output | output2`，condition 是 `met | unmet`；modeSwitch 没有固定端口，`|` 按位置依次对应 `output0 | output1 | output2 | …`，有几段就声明几个端口（空段也占一个模式）。
- 逗号分隔同一端口的多个目标。
- 目标只写节点 ID 时，自动使用目标的默认输入端口：delay、varGet、varSet 等为 `input`，deviceOutput、condition 为 `trigger`，loop 为 `start`，onlyNTimes/counter 为 `input`，register 为 `setTrue`。
- 其他端口必须写明，例如 `cond.condition`、`loopL.stop`、`or1.input1`、`ntimes1.zero`。连到目标没有声明的端口、或连到没有输入端口的节点（in、at、range、vchange、onLoad 等）会被拒绝写入。
- 少见的输出端口用 `端口名: 目标` 的写法。
- 两条线接到同一个输入端口时网关可以运行，但米家 App 的原生编辑器不允许这样连，App 里将无法再编辑这条规则；写入时会在 `warnings` 里提示，建议先接到 `signalOr` 再汇合。

## 注释

整行以 `#` 开头（前面可以有空格）的行是注释，解析时跳过，可以写在任意两行节点之间。注释不会保存到网关：`mijia_get_graph` 读回、`mijia-geek-mcp rules push` 写入后刷新本地文件时都不再有注释，需要长期保留的说明请写进备注（`<<< ... >>>`）。行尾注释不支持（`#` 及其后的内容会被当作参数）；备注块内部以 `#` 开头的行是备注正文，不是注释。

## 备注

```text
<<< note1
**用途**
- 傍晚有人在客厅时自动开灯。

**变更**
- 2026-10-31 - 新增回家开门开灯。
>>>
```

整行粗体是段落标题，`- ` 开头是列表项。备注里出现其他富文本格式时，服务端会改用差异或原始 JSON 表示该节点，保证不丢内容。

修改备注推荐用 `mijia_patch_graph` 的 `note` 操作，不必重写全文：

```json
[
  {"section": "陷阱", "append": "改睡眠时间要同时改 at22 和 eveRange"},
  {"replace": "30 分钟", "with": "15 分钟"},
  {"changelog": "2026-10-31 - 换气改为 15 分钟"}
]
```

## 差异与兜底

简写无法完整表达某个节点时，行尾会出现 `+{...}`，里面是该节点与简写默认值不同的字段（值为 `null` 表示删除该字段）。例如旧版本规则：

```text
odd set lamp1 2/1 = false +{"cfg":{"version":0}}
```

When shorthand cannot reproduce a card exactly, export `nodeId raw {JSON}`. Treat JSON extension fields, rich-text attributes, nulls and empty ports as significant. With shorthand the final `+{...}` applies shallow differences; `null` there removes a key. Use raw JSON to preserve literal nulls. The saved layout stays on the hub and is carried forward by ID. Keep header-like lines inside `<<<` / `>>>` notes as note text.

## 预览（dryRun）

`mijia_patch_graph` 和 `mijia_put_graph_text` 的 `dryRun:true` 不写网关、不创建变量，但校验与正式写入相同：解析文本、结构校验（连线、端口、ID 等）、卡片布局检查、设备能力校验（属性是否存在、读写权限、取值范围），以及变量检查（引用的变量是否存在、类型是否一致、要声明的变量与网关上已有的是否冲突）。本次调用里声明的变量（`var` 行、`variables` 参数、宏自动生成的变量，任意作用域）视为已存在。校验不通过时和正式写入一样返回错误，警告随结果返回。预览通过后正式写入仍可能因网关写入失败、期间规则被改动（hash 不一致）等原因失败。

## 变量声明与宏

```text
var $R.at number 0 "清空时间"
@pulse arr $homeArrival hold=3min -> next
@tts hi 客厅音箱 volume=50 text=$R.sayText restore=40s -> after
```

- `var` reuses matching declarations. For `mijia_create_graph`, declare only local `$R.name` variables and create other scopes separately. If a response is lost, preserve the original IDs and inspect the reported outcome. Only acknowledged, unreferenced, unchanged resources can be removed after a definite rejection. Do not repeat a write when its outcome is unknown.
- `@pulse 前缀 $变量 hold=时长`：变量先置 0，隔 10 毫秒再置 1（同一条执行链里连写 0、1 时 varChange 看不到变化，已实测），保持一段时间后回 0。展开为 `arr`、`arrGap`、`arrOn`、`arrHold`、`arrOff` 五个节点。
- `@tts 前缀 音箱 volume=数值或$变量 text="文本"或$变量 [restore=40s]`：记住原音量、设置音量、等待 1.5 秒、播报，同时开始恢复计时，到时恢复原音量。展开为六个节点，并声明 `$R.前缀Vol`。音量属性和播放文本动作按设备能力自动查找。

宏只是写入时的展开，网关里保存的仍是普通节点，读回来时显示为展开后的节点。

## 规则文件同步

在本机运行原生命令，连接已登录的 HTTP 服务。私有令牌通过客户端环境变量 `OH_MY_SAGE_TOKEN` 传入。默认 stdio 进程没有 HTTP 地址。

```bash
export OH_MY_SAGE_URL=http://127.0.0.1:3790/mcp

mijia-geek-mcp rules pull                 # 拉取全部规则到 ./rules/<规则ID>.rule
mijia-geek-mcp rules push rules/123.rule --dry-run   # 预览改动
mijia-geek-mcp rules push rules/123.rule  # 写入，并用网关返回的规范文本刷新本地文件
mijia-geek-mcp rules status               # 检查网关上的规则是否被改过
```

文件头记录了规则 ID 和拉取时的 hash。网关上的规则在此期间被改过（例如在米家 App 里改过）时，push 会拒绝写入，请先拉到另一个目录比较，保留本地未提交的改动。

建议把 `rules/` 放进一个私有 git 仓库：写入前能看清 diff，改坏了也能退回。规则文件里有设备 ID，不要提交到公开仓库。
