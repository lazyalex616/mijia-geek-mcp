# 1.1 本地工作流

先 mijia status 和 mijia version。保持现有会话。按请求选择最低必要权限，管理操作设置 MIJIA_CHANGE_REASON。精简 MCP 仅供读取。

1. 排查异常用 rules timeline 设备 --days 1 或 rules checkup --days 1。必要时用 --out 写入私有目录。附近有回执不证明因果，归档缺口按日志、事件和属性分开看。无回执不能解释成手动操作。最新设备值看 card DID --live。五台空调一起评估用 ac review --days 1。
2. 观察先生成候选图。在需要持续运行的主机上用 rules observe create DIR ID GRAPH --duration 1h 或 1d、7d、30d。目录私有，定时运行 rules observe tick DIR。用 list DIR、result DIR JOB、stop DIR JOB 管理。观察结果检查版本、覆盖、证据和截断。禁止向设备发送模拟动作。
3. rules snapshot DIR NAME 保存命名版本，可指定 --room、--device 或 --rule。rules verify DIR 深检，rules changes SNAPSHOT 比较，rules recover SNAPSHOT 预览。出现未确认批次先 rules reconcile BATCH。核对中枢、覆盖风险、变量和修改范围，确认后再带 --execute --plan DIGEST。未知结果不重发。
4. 普通场景先 scene inventory FILE，之后 scene import FILE OUT --home HOME --id ID，再 scene run OUT --dry-run。缺条件和动作的场景不可猜测。group add/remove NAME DID 先预览。MIJIA_HOME 显式选定后用 homes snapshot FILE、homes diff FILE。
5. energy 是计量数据，energy estimate JOURNAL PROFILES 是独立估算。账户授权、设备写入、摄像头拉流、蓝牙注册与 Apple 配对独立处理。bridge enroll 只生成专用的组合读取规则，部署授权仍需单独核对。过期读取和未确认请求不能视作备用路径就绪。
6. 更新包需要压缩包、.sha256 和 .sha256.sig，先 mijia verify --archive FILE。确认备份和版本再升级。
