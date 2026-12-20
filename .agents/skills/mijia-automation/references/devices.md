# 设备和状态

- 用 `mijia devices --room 房间`、`--category light`、`--query 名称`、`--group 组名`、`--offline` 筛选，按需组合。设备重名时用房间/名称或唯一标识。
- `mijia lights --on --fresh` 查询照明设备，不包含所有墙壁回路。灯组可能与单灯重复。
- `mijia get 设备 light/on light/brightness --fresh` 读取指定状态。相同短名要区分服务。音箱静音用 speaker/mute，不要动麦克风。
- `mijia sources` 检查路由。`mijia capabilities 设备 --refresh` 核对授权、范围和动作。路由、规格、授权与实际结果分开判断。
- 用 `mijia snapshot --room 房间` 取关键状态，`mijia compare 快照前 快照后` 看变化。快照随服务会话失效。

- 反查已删除设备时向 `mijia_find_device_usage` 传原 DID。仅按名称搜索时，未找到设备与找到但无引用是两个结果。前者请用 `mijia_get_devices` 核对名称。查看启用状态、残留引用和未能读取的规则。
- `withReadings` 的 Markdown 只展示数值和布尔值等摘要。文本读数、完整属性和未显示的细节请读结构化结果，不要把已过期的数据当成当前状态。

## 0.3.0 设备定位与只读巡检

- 只找设备时先用 `mijia_get_rooms` 或 `mijia_get_devices`，按 `room`、`category`、`query`、`online`、`capability`、`group` 组合过滤。使用 `write:亮度` 等前缀区分属性用途。仅需名称时不拉取全部设备详情。设备清单和规格不能证明当前属性值。
- 设备同名用 `房间/名称` 或 DID 区分。`mijia_get_device` 可按能力名过滤，遇到多个匹配服务请查看 `siid`、`piid`、`aiid` 和 `eiid`，不要依赖数组顺序。
- `mijia_device_preferences` 的 `list`、`set_device`、`set_group` 和 `delete_group` 用于当前中枢的本地偏好。别名和组不改米家设备。只在用户要求时改变偏好。管理静态组使用 `dids`，动态组使用 `filter`。收藏使用显式 `favorite` 布尔值。成员缺失时不自动替换。
- 一般健康检查用 `mijia_health_check`，需要关注运行中的自动化时使用 `enabledOnly=true`。默认不检查备份。`complete=false` 表示有数据未读全。`quietGraphs` 不能当作执行失败。优先说明受影响的设备、规则及卡片角色。

用 `mijia devices --fields name,roomName,online` 缩小结果。遥控器的 quick-mode 和中枢本身的 indicator-light/on 只表示各自的设置。中央空调内机另用 `mijia ac` 查询。布尔故障信号为真但没有数字故障码时要保留原始信号，不从工作状态猜故障原因。
