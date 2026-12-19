## 工作流程（必须遵循）

当用户要求创建/修改自动化规则时，按以下步骤执行：

1. **理解需求**：分析用户的自动化逻辑，确定需要哪些节点
2. **先写设计表**：列出业务触发、持续状态、true/false/unknown 分支、变量及初值、状态转换、循环启停、恢复动作、失败行为和所选模式
3. **生成节点列表**：按 [完整参考](mijia-complete-reference.md) 中的节点定义和上面的连接规则构建 nodes 数组（已有规则优先用紧凑文本）；超过 10 个节点时先列出事件边和状态边两张连接清单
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

读写已有规则时优先使用 [规则文本格式](rule-text-format.md)，不要来回传节点 JSON。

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
6. **改动很大**时使用 `mijia rules pull <id>` 拉取规则，保留文件头和原 ID。修改正文后先运行 `mijia rules push <file> --dry-run`，获准后再正式提交。
7. **看执行情况**：`mijia_get_log {graph, minutes}`；先用 `summary:true` 看各节点执行次数，找出执行链断在哪一步。
8. `mijia_patch_graph`, `mijia_put_graph_text`, `mijia_update_graph` (full replacement), `mijia_toggle_graph` and `mijia_delete_graph` all require `baseHash` from a fresh `mijia_get_graph` read, including previews. On conflict, reread and reconsider the intended edit. Never substitute a hash from an error. The content revision excludes positions, name and enabled state; check metadata explicitly and include `baseLayoutHash` for moves and full layout.

**⚠️ `mijia_create_graph` / `mijia_patch_graph` / `mijia_put_graph_text` / `mijia_update_graph` 内置了校验逻辑。如果节点连接有 error 级别的问题，工具会返回错误并拒绝调用 setGraph。修复后重新调用即可。**

## 旧节点与写入恢复

- 旧卡片沿用原 ID。带特殊字符的节点优先用 `merge` 或 `positions`，紧凑文本出现 `raw` 时保留原始字段。若一个端口字符串能指向两个不同节点，先核对画布，不要猜测目标。
- 遇到部分完成或结果不明，先用 `mijia_get_graph` 读取当前卡片和连线，按作用域调用 `mijia_get_variables`。区分保留的占位规则、已创建的变量和最终保存的卡片。不要重发或主动清理未确认的资源。先前操作已核实的提示只针对上次操作。
- 读取设备时区分型号、属性数据格式和在线状态。若有 `typeError`，报告具体服务与属性的编号、原始格式及缺失依据，不把它猜成数字。
