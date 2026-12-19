# 直接控制

1. 使用 `mijia capabilities 设备 --refresh --json` 确认唯一对象、服务、属性、动作和授权。多路开关需明确通道。不要从名称猜测回路。先查状态，跳过已达到目标的操作。
2. 使用 `mijia set 设备 light/brightness 35` 或 `mijia action 设备 play-control/pause` 预览。用户已授权且预览准确时，追加 `--execute` 执行。避免将隐私信息放在语音参数里。
3. 批量输入用 UTF-8 私有 JSON 文件，示例为 `[{"device":"房间/灯","property":"light/on","value":true}]`。先 `mijia batch 文件 --dry-run`，再按授权执行。禁止把整组和成员叠加，不要猜测冲突指令。
4. `mijia scene save 场景名 文件` 只保存已通过预览的本机方案。`mijia scene list` 查看名称。`mijia scene 场景名` 预览，附加 `--execute` 执行。不会创建极客版规则。
5. 检查 complete 和每个 status。verified 说明中枢读回与目标一致，原值回写不能证明物理变化。accepted 仅表示动作已接收。遇到 uncertain、mismatch、skipped 或缺失回执先读回并核对，不重试。批量操作不能保证原子性。
6. 保持局域网控制。禁止通过通用 API、临时自动化或云端绕过未授权的端口。取暖开启、危险动作及未绑定的设备不能在此路径执行。电源插座单独处理，先明确负载和授权。
