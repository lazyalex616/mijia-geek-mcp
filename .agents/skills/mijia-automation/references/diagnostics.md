# 诊断

先 `mijia status` 和 `mijia version` 核对连接及完整服务目录。精简 MCP 仅列出 8 项，数量不同属预期。版本不一致或长会话目录过期时优先继续使用已验证的 CLI，勿重启网关。用 `mijia doctor --with-readings`、`mijia sources` 及 `mijia snapshot --issues` 检查路由、订阅和异常。区分离线、不可读、超时、预算、值类型不匹配和未观察到变化。仅用户需要时允许 --allow-ha，始终标明来源。再按需查规则轨迹。
## 0.4.0 只读状态查询

- 看到 `mijia_get_data_sources` 和 `mijia_get_properties` 后，先复用已有会话，按指定房间、别名、设备或组筛选。只请求需要的属性，区分设备在线、可读资格和已成功读取的值。不要把 `false`、`0` 或空字符串误认为缺失。
- 默认仅接受本地中枢结果。除非用户希望补充缓存，不要启用 `allowHa`。明确区分 `hub`、`hub_event`、`ha_cache`、`cached`、`stale` 和错误。HA 缓存可能来自其他路径。读不到值时禁止临时建规则、写变量或发设备动作来探测。
- `mijia_snapshot` 适合房间、设备组和规则快照。`mijia_compare_snapshot` 用返回的两个快照 ID 对照。`mijia_get_history` 包含本次会话及可选本地归档的有限记录，要交代观测时间与缺口。不能把相邻观测估算出的时长说成精确运行时长。
- 分析自动化优先 `mijia_trace`。过去发生的事以 `history` 为准，`current` 仅说明此刻条件和分支。遇到状态不明、缺少回执、旧图或节假日条件，明确说明限制。

## 0.6.0 本地连接

检查 `mijia sources` 的 hubTransport、vrfTransport、haAdapterConfigured、nativeHub、subscriptions。nativeHub 内的 discovery、connection、certificateExpiresAt、renewalDue 和 renewal 分别说明发现、连接及续签状态。单次读取用 --fresh，缓存的来源只代表原采样。历史库中没有记录的传输信息不可推定。部署后优先复用连接，不要自行运行 native-check 争用在线 MQTT 身份。控制回执和读回路径必须一致，结果未知时不要重发。
