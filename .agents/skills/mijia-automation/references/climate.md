# 中央空调

- 先 `mijia status`，再用 `mijia ac` 读取全部已绑定内机。0.7.0 的原生 VRF 可以在极客版离线时独立使用。人为暂停或家庭身份不匹配时停止操作。极客版只列父网关，切勿把父网关开关当成空调开关。不要猜测子设备 ID。
- 单机用 `mijia ac 主卧`，只接受唯一名称或去除“空调”后的精确简称。同名就停。目标温度 temperature 和实测室温 roomTemperature 分开解释。查看 fault、online、errors 和 allowed。
- 用 `mijia ac 主卧 温度 26 --dry-run` 预览。只在用户明确要求且目标及新值校验一致时改用 `--execute`。单独调温不附带开机或切换模式。开关用 开、关。模式用 制冷、制热、送风、除湿。风速用 自动、低、中、高。目标温度只能是 16–32 整数。
- `route=vrf_lan` 表示二级网关局域网路径。查 `transport` 区分 NAS 直连 `native_miio` 和 HA 代发 `ha_adapter`。控制失败不能改走官方云端。检查 change.status、change.actual、complete。回执未知时只读核对，不重试。回读和物理制冷效果分开陈述。
- 有 CLI 时直接调用。仅有 MCP 时，控制或完整入口可用 `mijia_climate`，只读精简入口不含此工具。没有 CLI 和授权入口时保留当前会话，不尝试通用 API 或创建临时规则。

## 组合控制与预设

| 用途 | 示例 |
|---|---|
| 读取多间房 | `mijia ac "客厅,餐厅"` |
| 预览多个设置 | `mijia ac 主卧 制冷 26 低风 开机 --dry-run` |
| 预览多间房 | `mijia ac "客厅,餐厅" 模式 制冷 温度 25 --dry-run` |
| 预览所有绑定内机 | `mijia ac all power off --dry-run` |
| 每间房使用不同设置 | `mijia ac batch plan.json --dry-run` |
| 在当前 CLI 机器保存预设 | `mijia ac preset save 夜间 主卧 温度 26 风速 低` |
| 从批量文件保存预设 | `mijia ac preset save 分区 batch plan.json` |
| 查看本地预设 | `mijia ac preset list` |
| 预览已保存的设置 | `mijia ac preset 夜间 --dry-run` |
| 查看有限时段的运行历史 | `mijia ac history 主卧 --days 7 --json` |

批量文件是 UTF-8 JSON 数组，最多 32 步。每项含 `device`、`property`、`value`。开关 `power` 用布尔值，`mode` 的 0 到 3 依次为制冷、制热、送风、除湿，`fan` 的 0 到 3 依次为自动、低、中、高，`temperature` 用整数。可用 `before` 要求当前值匹配，用 `deviceKey` 校验原始内机绑定。禁止同一属性重复出现。

组合控制和预设仅适用于原生 VRF。预设保存前自动预览并锁定内机身份，不覆盖同名文件。预设不会自动同步到 NAS 自动化。批量按输入顺序逐步回读，已满足的项显示 `unchanged`。开机和模式切换会检查其他房间的制冷制热冲突。遇到 `modeConflict` 不要自行关闭其他房间的设备。

核对 `changes` 每一项及 `complete`。任何失败可能已有部分项目生效，后续项目会跳过，不能直接重放整批。历史缺口不能算作持续运行，不推算电量。
