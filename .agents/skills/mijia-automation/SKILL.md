---
name: mijia-automation
description: 米家、海尔中央空调、VRF、多联机、中枢、智能家居、设备控制、房间灯光、历史状态、极客版自动化、场景、变量、故障与摄像机。优先使用本机 mijia CLI，复用现有服务。
metadata:
  author: oh-my-sage
  version: "1.1.0"
---

# 米家

命令不熟悉时，用 `mijia list --limit 10`、`mijia help ac --json` 或 `mijia schema mijia_climate` 离线查参数。

1. 优先运行 `mijia status`，复用已连接的服务。只安装了原生长命令时可用 `mijia-geek-mcp`。先读相关主题，按任务获取最少量数据。默认紧凑输出，--json 保留完整结构。
2. CLI 缺失时再用精简 MCP，先 `mijia_status`。认证恢复期间等待并复查，不主动断开或新建网关会话。不要打印凭据或把登录码放入命令行。
3. 查连接优先用 `mijia sources`。中枢直连为 `native_mips`，空调直连为 `native_miio`。`ha_adapter` 表示 HA 代读。证书续期与设备读写分开判断。
4. 读请求禁止变更设备或规则。执行前核对目标、授权与预览。写入结果不明时只读核对，不自动重放。未授权不得调用云端。需要底层操作时使用 `mijia rules call 工具名 JSON参数`，此命令按工具实际语义执行。

| 任务 | 按需读取 |
|---|---|
| 体检、操作时间线、后台观察、快照、批次恢复、签名 | [1.1 工作流](references/operations-11.md) |
| 候选图、测试、历史回放、批次撤销、模板库、权限、用电 | [1.0 工作流](references/operations-10.md) |
| 模拟、排障、批量修改、设备迁移、模板、历史版本 | [0.9 工作流](references/operations-09.md) |
| 自然语言编辑、预检、备用通道、场景 | [本地工具](references/operations-08.md) |
| 断网、续签、联动、事件、告警 | [本地运行](references/local-operations.md) |
| 空调、调温、模式、风速、VRF | [中央空调](references/climate.md) |
| 设备、在线、房间、快照 | [设备](references/devices.md) |
| 灯光、开关、音箱、临时场景、批量控制 | [本地控制](references/control.md) |
| 历史、规则为什么执行 | [历史与轨迹](references/history.md) |
| 缺少工具、异常值、离线、健康检查 | [排障](references/diagnostics.md) |
| 规则卡片、变量、触发和连线 | [规则设计](references/automation.md) |
| 规则编辑、校验、回读和恢复 | [修改规则](references/rule-editing.md) |
| 云台、常看位与校准 | [摄像机](references/camera.md) |

修改极客版规则前读取备注和当前版本，保留原始 ID 及未知字段。每次更新都携带 baseHash，改动位置还需 baseLayoutHash。草稿回执不能证明网关已保存。
