# 1.0 本地操作

先检查 mijia status 和 mijia version，沿用已有会话。commission 检查接入条件。card DID 区分设备型号支持、已授权和在线。问答只读，设备控制要明确目标和实际授权。

1. 新自动化用 recipes list、recipes show night，按输出提供设备 DID、siid、piid 和 value。recipes preview night bindings.json 仅预检停用副本。检查实际接线、手动优先和离线分支。生成模板不代表已安装。
2. 修改已有规则先 pull、diff，再 rules push FILE... --dry-run --export DIR。保留候选文件，运行 rules cases GRAPH --seed INPUT、rules test GRAPH --cases SUITE --before ID。验证范围看断言、分支覆盖、未决定时器和缺失输入。模拟停用规则时只在私有副本启用。
3. 用 journal export --days 1 --out day.json 和 rules replay GRAPH day.json --before ID 比较历史输入。rules shadow BEFORE AFTER --minutes 30 --samples 2 --interval 60 只观察。查看 gaps、truncated、retentionLimited，无法判断时如实说明。规则回执不能当成物理动作。
4. 用户授权后使用已核对的 rules push FILE... --plan DIGEST。rules batch PATH 核对回执，rules guard PATH SUITE 评估，rules undo PATH 预览。只有明确需要恢复时，才带 --execute --plan DIGEST。结果不明一律停下查证。恢复规则不会撤回已发生的动作。
5. rules drift BACKUP 检查外部修改，rules map home.svg --nas 查看关联。rules prune DIR --keep-days 90 仅预览待清理的备份。所有导出留在私有目录。
6. scene inspect FILE 检查导出结构，scene convert FILE OUT 预检且不执行。账号、场景名和列表不足以还原动作。bridge plan DID 仅生成候选，独立核对后才能授权。energy --days 7 仅读有单位的实测通道，没有记录不能推断零度电。
7. access list、access audit 仅供管理者复核。按需要给副客户端独立权限。不要输出任何密钥、配对码或 bearer。BLE 需要兼容接收器，Apple 家庭需要单独配对。

健康检查用 health report --json。先看 offline.count，再看 hubOnly、removable 和 exceptions。不要把本地不可达说成 App 离线，不要用属性读取超时判断纯事件按键故障。metering 中 no_measured_load 表示开关已开、测得 0 W 且故障码为 0，无法推断实际接了什么。能耗只报告实测通道、覆盖时间和估算范围。用户通过对话或 CLI 查看，项目没有网页面板。
