# 中央空调

- 先 `mijia status`，再用 `mijia ac` 读取全部已绑定内机。极客版只列父网关，切勿把父网关开关当成空调开关。不要猜测子设备 ID。
- 单机用 `mijia ac 主卧`，只接受唯一名称或去除“空调”后的精确简称。同名就停。目标温度 temperature 和实测室温 roomTemperature 分开解释。查看 fault、online、errors 和 allowed。
- 用 `mijia ac 主卧 温度 26 --dry-run` 预览。只在用户明确要求且目标及新值校验一致时改用 `--execute`。一次一台一个属性，单独调温不附带开机或切换模式。开关用 开、关。模式用 制冷、制热、送风、除湿。风速用 自动、低、中、高。目标温度只能是 16–32 整数。
- `route=vrf_lan` 表示二级网关局域网路径。查 `transport` 区分 NAS 直连 `native_miio` 和 HA 代发 `ha_adapter`。控制失败不能改走官方云端。检查 change.status、change.actual、complete。回执未知时只读核对，不重试。回读和物理制冷效果分开陈述。
- 有 CLI 时直接调用。仅有 MCP 时，控制或完整入口可用 `mijia_climate`，只读精简入口不含此工具。没有 CLI 和授权入口时保留当前会话，不尝试通用 API 或创建临时规则。
