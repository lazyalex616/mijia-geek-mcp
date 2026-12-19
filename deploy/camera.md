# 3 Pro 云台校准

0.3.1 的 `mijia_calibrate_camera` 直接在 Rust 进程中连接一台已绑定的 `chuangmi.camera.061a01`。目前只适用于国区小米账号和 CS2/TCP 局域网连接。摄像机视频服务、手机和 Home Assistant 都无需常驻配合。校准会大幅旋转镜头，短暂离开原来的监控区域。

## 账号和设备绑定

默认关闭。启用后，MCP 需能够访问小米云 HTTPS 服务和绑定的私网 IPv4 摄像机。小米账号的授权范围可能超过单台设备，需按账号凭据保护私有文件。仅在自己控制的主机上使用，禁止提交凭据、家庭设备标识、画面和原始登录日志。

1. 在私有目录准备独立的凭据文件，使用已有、有效的小米账号会话。使用下面的字段，替换全部示例值。服务端不会接收来自 MCP 客户端的令牌、账号、相机地址或任意命令。
2. 让文件仅服务用户可读。Unix 要求普通文件、无符号链接、无组或其他用户权限，推荐 `0400`。Windows 使用专属用户 ACL。文件上限 8 KiB。
3. 设置 `MIJIA_CAMERA_CREDENTIALS` 为服务进程可见的绝对文件路径，另设 `MIJIA_CAMERA_DID` 为独立核对过的同一设备编号。保留[可信网关配置](README.md#physical-gateway-opt-in)。不启用时同时省略两个变量。

```json
{
  "account": "<小米账号数字 ID>",
  "pass_token": "<现有账号 passToken>",
  "did": "<完整摄像机数字 ID>",
  "model": "chuangmi.camera.061a01",
  "mac": "<六组以冒号分隔的十六进制数>",
  "ip": "<摄像机的私网 IPv4 地址>"
}
```

Docker Compose 示例使用独立覆盖文件。路径左侧为宿主机已有的文件，右侧为只读挂载点。更新凭据后确认容器可以读到新文件。

```yaml
services:
  oh-my-sage-mcp:
    environment:
      MIJIA_CAMERA_CREDENTIALS: /run/secrets/mijia-camera.json
      MIJIA_CAMERA_DID: "${MIJIA_CAMERA_DID:?required}"
    volumes:
      - /private/path/camera.json:/run/secrets/mijia-camera.json:ro
```

## 容器网络

CS2 握手从发往摄像机 UDP 32108 的报文开始。摄像机会改用另一个 UDP 端口应答，随后双方建立 TCP 连接。某些 Docker 桥接网络的地址转换会丢弃首个应答，表现为小米云身份验证通过，但摄像机局域网握手超时。

在 Linux 服务器上，若主机直连成功、容器内相同预检超时，可让该 MCP 服务使用 `network_mode: host`，并从合并后的 Compose 配置中删除该服务的 `ports`。原服务监听地址、端口和鉴权策略需要单独核对。主机网络与宿主机共享网络命名空间，端口映射不再生效。验证时使用实际运行的 MCP 工具，避免只检查宿主机连通性。无需改动现有直播服务或对外开放摄像机端口。

## 操作与复核

先用 `mijia_status {"verify":true}` 确认网关登录。预检用 `mijia_calibrate_camera {"did":"<完整设备编号>"}`，它会刷新网关设备清单、核对小米云记录和本机绑定的编号、型号、MAC 与地址，然后建立相机会话并关闭。预检不转动镜头。若相机 IP 改变，先独立确认设备再更新文件。不会扫描网段或自动换绑。

只有用户确认允许转动时才加 `"execute":true`。一次请求只发送一次。工具不会修改常看位、规则或变量，也不会创建校准卡片。校准后镜头会停在默认方向，已有归位规则时等下一次复核，再用相同常看位的固定参照物检查画面。缺少画面证据时无法确认机械到位。

| 返回值 | 说明 |
|---|---|
| `ready` | 预检会话已建立，未下发校准 |
| `sent` | 校准指令已下发，需核对画面 |
| `cooldown` | 五分钟内已有过一次校准预留，本次未发送 |
| `unknown` | 结果不确定，禁止自动重试 |
| 工具错误或 `rejected` | 核对绑定、认证、地址和设备状态 |

私有状态目录下的 `camera-calibration.json` 仅保存最近一次操作的预留时间。它在下发前持久化，进程重启、超时或系统时间回拨不会自动重放。禁止在自动验收、定时巡检或登录检查里触发实际校准。回退时移除本工具的配置和挂载，保留原状态卷。
