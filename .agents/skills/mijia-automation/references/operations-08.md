# 0.8 日常操作

1. 先读已有规则、中文备注、当前设备能力和变量作用域。用户只提问时只读。需要修改时先定位对象，校验设备和连线，核对 baseHash，移动卡片还要 baseLayoutHash。按 [编辑工作流](rule-editing.md) 执行和回读。
2. 修改前可用 `mijia automation conflicts` 查看潜在共用目标和循环，再用 `mijia backup PATH` 对规则做私有快照。历史和本地变量包含家庭信息，禁止发布。快照不含实时值。0.9 起用 rules archive 创建可逐条恢复的私有版本。仅在需要追溯时调用 `mijia automation replay GRAPH_ID`，重放只读取证据。
3. `mijia automation lint` 查已加载策略，指定私有文件时本机离线检查。`mijia automation simulate FILE` 使用模拟帧，不会写设备。`mijia automation explain RULE` 查原因。pause、resume、acknowledge 都是管理操作，需要明确授权和 --execute。不明回执先独立核对。
4. `mijia bridge status` 纯读，`mijia bridge refresh NAME` 预览，附 --execute 才写专用请求变量刷新。`mijia bridge set NAME on|off` 适用于授权布尔量，0.9 起也可指定绑定的数值档位。严禁在另一条路径写入结果未知时重发。确认同一中枢、图版本、readbackTransport、actual。仅在独立核对确认读请求悬挂时使用 `mijia bridge reset NAME --execute` 清除读请求，禁止伪造回执或自动重发设备动作。
5. `mijia ac comfort` 检查恒温，`mijia ac stats DEVICE --days 7` 查看估算。多人或传感器覆盖不完整时不得自动关机。房间以现场分组为准，`mijia room status` 的无人记录无法证明房间无人。
6. `mijia scene run PLAN.json` 先预览，获准后加 --execute。部分已执行的步骤可能已生效，不重复整个场景。用 `mijia metrics`、`mijia routes`、`mijia cert doctor`、`mijia network audit` 分开诊断权限、路径、证书和联网用途。
