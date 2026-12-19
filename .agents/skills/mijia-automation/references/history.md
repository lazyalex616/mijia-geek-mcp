# 历史和轨迹

- `mijia history 设备 属性 --days 7 --limit 100` 查询观测。可用 --minutes，最长 365 天。检查 historySource、historyArchive、retentionLimited、complete 和区间缺口。持久化只保留已验证网关的本地数值及布尔观测，不回填早期历史。
- `mijia rules trace 规则名或编号 --minutes 60`。历史卡片和连接证据与当前条件分开陈述。日志缺失时不可用当前状态推断过去。
- 需要详细证据时附加 --json 或 --verbose。时间窗口按实际覆盖范围解释，变化记录间隔不代表持续工作时长。
