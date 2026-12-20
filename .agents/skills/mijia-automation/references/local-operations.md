# 本地运行和自动化

先运行 `mijia status`。极客版暂未登录时使用 `mijia offline` 核对本地清单、证书和 VRF 绑定。`mijia offline 设备 属性` 强制用离线路径实读单个属性，不断开共享连接。主动暂停不得绕过。规则和变量只允许极客版登录后访问。

- `mijia cert status` 和 `mijia cert doctor` 查看签发方、到期时间、上次检查结果和订阅确认。自动续签的 standby 只说明当前未到期。不能据此宣称已向小米成功续签。
- `mijia health` 汇总中枢、空调、温度计和自动化。使用 ageMs、stale、fresh 判断读数。温差来自同一房间的唯一温度计，多个来源或数据不足时留空。
- `mijia events` 查看去除参数的瞬时事件。`mijia watch --limit 10` 每两秒读一页，默认十页。gap 表示有缺口，不据此补发。原生属性历史与瞬时事件分开。
- `mijia automation status` 查看私有策略、预设、人工暂停和最近求值。预览不会写设备。图内时间戳和全局请求变量可能直接触发控制，变更前按真实设备操作核对授权、对象和影响。
- `mijia ac history 房间 --days 7` 查看已采集的范围、故障样本和估计开机分钟。空调历史不含未经核实的操作者。查看 [中央空调](climate.md) 了解预设。
