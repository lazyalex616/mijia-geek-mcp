# 米家极客版 0.9 工作流

先 `mijia status` 和 `mijia version`。保留已连接的会话。读写首选中枢，空调走 VRF。工具参数以 `mijia help rules` 和 `mijia schema TOOL` 为准。旧服务升级前不要尝试新增 dryRun 参数。只问问题时只读取，不提交。

## 用户要查原因

1. 先确认目标房间、设备、时间段，重名时查 ID。用 `rules investigate 设备或规则 --minutes 60` 看关联规则，再用 `rules trace ID --minutes 60 --limit 100` 看单条轨迹。明确区分日志、当前读数、可能原因、缺失证据。
2. `automation conflicts` 静态检查。加 `--evidence` 按近期回执调整优先级。优先排查同一属性反向设置、条件重叠和循环，别把共用设备直接判为冲突。
3. 要图时在私有目录用 `rules render ID review.svg --trace trace.json`，或 `rules map home.svg`。需要 PNG 或 Mermaid 时分别改扩展名为 .png 或 .mmd。参数、设备 ID、图中标签、语音内容和日志均可能是隐私。

## 用户要批量改规则

1. 先搜索实际引用，排除 BAK、备份与用户明确排除的房间。读当前图、备注、作用域、设备可用能力。用 `rules archive DIR` 留存当天的版本，或 `backup home.json` 私下快照。不要把文件提交到仓库。
2. 执行 `rules pull ID1 ID2 --dir DIR`，编辑文本正文和对应备注，保留原始 ID 和版本。用 `rules status --dir DIR` 检查本地和网关变化。双方都改过时重新读取并合并。逐条 `rules diff FILE` 核对卡片、变量、连线和参数。用 `rules push FILE1 FILE2 --dry-run` 整批预检。列出每条实际受影响的规则与修改前后值。
3. 模拟用原生图 JSON，1.0 可通过 rules push FILE --dry-run --export DIR 生成候选图。用 `rules simulate GRAPH SCENARIO`、`rules compare BEFORE AFTER SCENARIO`，或 `rules rehearse SCENARIO GRAPH1 GRAPH2`。GRAPH 可用 ID、图文件，或带引号的 "home.json#ID"。同一测试输入至少覆盖阈值两侧、跨午夜、重复触发、手动打断和离线。禁用副本仅在模拟文件内将 cfg.enable 设为 true。模拟输出动作不表示硬件已执行。缺值时给出影响，勿用猜测的初值冒充实测。
4. 明确授权写入后再执行整批 push。任何部分失败立即停止，独立回读已执行项，禁止整批重发。用 `rules history ID --dir DIR` 查历史。恢复时 `rules restore SNAPSHOT.json` 先预览，核对后附 `--execute --plan DIGEST`。恢复不覆盖当前开关、名字和变量实时值。
5. 替换设备用 `rules migrate OLD NEW [ID...] --export DIR` 预览。只匹配能力和量程相容的端口。复制房间先 `rules template ID room.json`，再 `rules suggest room.json 房间名`。单独保存 bindings 对象，补全所有空缺，核对传感器位置和多路开关通道。用 `rules copy room.json bindings.json 新名字 --export DIR` 预览。确认后移除 --export，附 `--execute --plan DIGEST`。副本保持停用，启用另作判断。排版用 `rules layout ID`，确认版本和坐标后才执行。

示例场景文件，事件时间为相对起点的毫秒数，设备 ID、服务和属性需换成现场数据。

```json
{"date":"2026-12-21","start":"23:59:00","untilMs":600000,"initial":{"variables":{"global/night":1}},"events":[{"at":0,"did":"motion","siid":2,"eiid":1},{"at":180000,"did":"motion","siid":2,"eiid":1},{"at":240000,"did":"lamp","online":false}]}
```

## 历史和备用控制

- `room environment --days 30`、`history DEVICE PROPERTY --days 90 --bucket day`、`stats DEVICE`、`health report`。先检查留存、覆盖和截断。未记录不代表未使用或已离线。
- `diagnose --expired-cert` 仅演练。先查 `bridge status`。有单独授权才用 `bridge set NAME on|off|档位`，先预览。禁止在另一条路径结果不明时改通道重发。证书签发和日常设备访问分开说明。
