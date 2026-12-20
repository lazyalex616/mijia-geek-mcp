# 云台校准、静默归位和常看位管理

0.3.1 的 `mijia_calibrate_camera` 直接在 Rust 进程中连接一台已绑定的 `chuangmi.camera.061a01`。目前只适用于国区小米账号和 CS2/TCP 局域网连接。摄像机视频服务、手机和 Home Assistant 都无需常驻配合。校准会大幅旋转镜头，短暂离开原来的监控区域。

## Optional WAN hold and TV preview (0.5.2)

Enable the external viewing hold only with a metering source. It never classifies silence on a router as the absence of Wi-Fi viewers. A camera upload can be a live session or a cloud event. The result is a reason to postpone a return and never a command to move.

1. Keep the camera bindings, verified hub, existing return cards and door priority. The new hold affects the MCP's ordinary preset returns and its guarded primary calibration. The two native camera alarms and immediate door actions remain independent.
2. Set `MIJIA_CAMERA_TRAFFIC_KEY` on the HTTP server to the absolute path of a private file containing a dedicated, random 32-byte key as 64 hexadecimal characters. Mount read-only with mode 0400. Keep it separate from MCP authorization. Omit it to disable the meter and remove its HTTP route.
3. A restricted forwarder sends a signed body every three seconds. See [meter setup](camera_traffic/README.md). Check `mijia_camera_ptz` with `op=activity` for `wanState`, `returnHeld` and `remainingSeconds`. Confirm no holds are stuck before leaving the installation unattended.
4. The first suspicious sample pauses return. Two distinct active readings within nine seconds mark likely viewing. The detector uses remote upload rate (5 KiB/s), counter deltas and burst detection. Wait for at least six seconds without further hits before beginning a new 90-second quiet interval. Missing, inconsistent, stale or reset readings block the affected camera. A fresh clear interval restores eligibility. Brief uploads may cause a late return. A lost feed intentionally suspends ordinary returns.
5. Optional `MIJIA_CAMERA_PREWARM` takes one existing non-doorbell TV alias ending in `_tv` on the local go2rtc instance. The monitor opens an MP4 consumer on loopback port 1984 to keep the encoder ready. It discards chunks in memory without storing frames. The TV alias retains its existing resolution, GPU usage and bitrate. The camera's original RTSP path and Mi Home app are unchanged. Omit the setting to release the consumer.

   For a 4 Zoom with few simultaneous video sessions, append `@zoom` to that camera's alias, for example `front_tv@zoom`. This requires the zoom peer and its WAN and Wi-Fi meters. The suffix is local to MCP and never sent to go2rtc. The monitor releases its own preview when the camera is being watched. It waits for stable quiet readings and an available home position before opening it again. Existing TV and HA consumers keep their streams. A new request while the preview is suspended can have a slower first frame. Detection takes several samples, so two simultaneous opens can still contend for a camera connection. Check live bytes on both clients before counting a concurrency test. To restore continuous preview, remove just the suffix.

## 通过中枢调整摄像机和门铃设置

本节使用[本地控制配对](home_assistant/README.md#optional-controls-in-050)。这些设置只走已绑定中枢的 MIPS 通道，无需打开视频或操作云台。下文的直连云台、视觉复核和常看位管理继续使用各自的授权和传输方式。

用 `mijia capabilities 设备 --refresh --json` 核对当前型号、地址、枚举和 `allowed`。仅为需要的属性配对。下表给出允许配对的端口，格式为服务编号/属性编号。未知型号、规格不匹配、没有本地路由或未单独授权都不能写入。

| 型号 | 图像设置 | 其他 |
|---|---|---|
| `chuangmi.camera.061a01` | 夜视 2/3、时间水印 2/4、微光全彩 2/6、HDR 开关 2/13、畸变校正 2/14、HDR 模式 2/15 | 人形追踪 2/11、扬声器音量 6/1 |
| `xiaomi.camera.083ac1` | 夜视 2/3、时间水印 2/4、微光全彩 2/6、畸变校正 2/14、变焦 2/21 | 人形追踪 2/11、扬声器音量 6/2 |
| `xiaomi.camera.pc02` | 夜视 2/3、时间水印 2/4、宽动态 2/5、微光全彩 2/6、HDR 开关 2/11、畸变校正 2/13、变焦 2/20、滤镜 29/1 | 人形追踪 2/9、扬声器音量 6/1 |
| `midr.cateye.sd400` | 夜视 2/3、时间水印 2/4、畸变校正 2/5 | 门铃铃声 2/7、扬声器音量 6/2、接收器铃声 9/1、氛围灯开关 12/1 和亮度 12/2 |

- 先用 `mijia get 设备 2/3 --fresh` 读取当前值，再用 `mijia set 设备 2/3 2 --dry-run` 预览自动夜视。切勿跨型号套用开关值，前两款夜视 0 开、1 关，后两款正好相反。
- 3 Pro 的两个 HDR 属性同名，需按数字地址选择。门铃与接收器的铃声也可用 `video-doorbell/ringtone` 和 `receiver/ringtone` 区分。仅允许音量 1–100，不开放静音、麦克风、隐私、摄像机电源、录像策略、指示灯及任何相机或门铃动作。
- 变焦以 10 个刻度为一倍，两个变焦型号分别允许 10–90 和 10–120。已启用的静默归位可能随后恢复目标倍率。人形追踪会影响镜头朝向，必须独立授权，且不接受多项操作和命名场景。
- 从 0.8.1 起，4 变焦版的 `camera-control/zoom-ratio` 和 `2/21` 使用同一校验流程。例如数值 `14` 对应 App 的 1.4 倍档位。目标值只下发一次，收到肯定回执后，最多在原有的 4 秒预算内进行 5 次本地回读，连续两次匹配才标为 `verified`。结果提供 `firstReadback`、`actual` 和 `readbackCount`。这些值表示设备报告的档位。取景变化另用同一路画面的固定参照物核对。
- 0.8.3 处理重复档位。实测通过 10/2 调用常看位后，2/21 已报告常看倍率，再次写入上一次手动倍率却可能收到成功回执且画面不变。此现象不能确定发生于中枢还是设备固件。单项本地变焦在已绑定的 4 变焦版上核对归位时间、倍率通知、当前 1 号位及观看保护。条件满足时，预览列出 `zoomSync`。执行先从同一中枢确认实际倍率，将该倍率显式同步到 2/21，再复核位置和归位标记，最后写一次所需档位。同步值取自当前 1 号位。同步回执丢失、倍率改变或复核未通过时跳过目标写入，查看 `zoomSync.status` 和 `reason`，不要自动补发。是否为单项取决于实际请求。未命名且只有一项的 `batch` 与 `set` 等价。多项请求、命名场景及其余机型不做额外同步。
- 0.8.4 起，缓存的 `positionAgeSeconds` 在读取时按上次有效位置采样重新计算。流量记录刷新不会更新位置时间。超过 5 个整秒的样本不参与倍率同步，活动报告超过 8 秒按未知处理。
- 若从未读到目标值，查看 `zoom_not_applied`。短暂命中后又读到不同值时查看 `zoom_changed_back`。仅最后一次读到目标时返回 `uncertain` 和 `zoom_not_confirmed`。回执丢失或回读缺失时保留不确定状态。不要重发。可用 `mijia get 设备 2/21 --fresh` 和 `activity` 对照，再检查现有的倍率和归位时间戳。
- 仅在获准执行并核对预览后使用 `--execute`。门铃休眠时读取可能失败。不要用呼叫、视频或自动重发来唤醒。回读与目标值相符仅代表设备报告的属性一致。

## 三款机型的独立静默归位

0.3.5 可为一台 3 Pro 绑定两台可选副机。以下配置均需单独启用。只使用安装者自己的相机和账号，沿用下文私有挂载和可信网关。没有启用时保留单机行为。

| 设备 | 独立 DID 环境变量 | 归位目标 | 倍率通知 |
|---|---|---|---|
| chuangmi.camera.061a01 | `MIJIA_CAMERA_DID` | 根据门磁选 1 或 2 | 无设备倍率 |
| xiaomi.camera.083ac1 | `MIJIA_CAMERA_ZOOM_DID` | 1 | 2/21 |
| xiaomi.camera.pc02 | `MIJIA_CAMERA_MAX_DID` | 1 | 2/20 |

在私有凭据 JSON 根节点加 `peers` 数组，每项含 `did`、`model`、`mac` 和 `ip`，每种副机至多一台。完整 DID 必须与相应的环境变量一致。启动后核对云端绑定。读取失败的设备暂停归位，恢复后重新观察。控制通道占用本地会话，不打开视频。若设备并发会话已满，可能无法读取坐标。

设置 `MIJIA_CAMERA_RETURN_GRAPH` 指向已启用的归位规则。禁止同时设置 `MIJIA_CAMERA_AUTO_ALIGN=1`。可保留 `MIJIA_CAMERA_VISION_FILE` 做只读测量。搬动底座或修改视角后，原参考图不再可靠。不要以图像偏移推断电机故障。

### 原生卡片与信号

- 在归位图中保留门磁事件的即时联动。餐厅开门位置请求写全局数字变量 `cameraHomeAt=0`。关门位置请求需再次确认门磁关闭后写 `now()`。启用前核实当前门状态和该变量。
- 为每台设备分别创建全局数字变量 `camProReturn`、`camZoomReturn`、`camMaxReturn`，初值 0。各用一张 `varChange > 0`，关闭预加载。副机直连 `deviceOutput 10/2 = 1`。主机接 `deviceGet 2/2 = false`，两个出口依次到开门和关门的 signalOr.input1。每个 signalOr 分别连接常看位输出和前述门状态标记路径。主机门磁事件直接接各自的 input0。移除原来无条件定期归位的回路。连续正数可能无法再次触发卡片。服务先清零已有的请求，至少等待 40 毫秒，重新检查规则版本、标记和零值后才发新时间戳。请勿手动写这些变量。
- 两台副机各用一张 `deviceInputSetVar` 订阅倍率，数字类型，无预加载。分别记录到全局数字变量 `camZoomRatio` 和 `camMaxRatio`，再分别将 `now()` 写入 `camZoomAt` 和 `camMaxAt`。这四项初始为 0。倍率每 10 个刻度为一倍。时间戳仅触发采样，断线、时间戳缺失或下发前再次变化都会阻止该次副机归位。
- 服务每 2 秒检查局域网电机和网关时间戳。倍率通知会加速批量实读，空闲时约 30 秒刷新一次常看位和倍率。偏离目标后加快检查，准备下发前再实读。两轴各容许一个刻度的量化差，倍率须匹配。任何坐标、目标、倍率变化都会重新等待 90 秒，设备已在目标时无操作。采样中断超过 15 秒会重新计时。
- 达到静默时间后，仅取该设备最近 5 分钟内最后一次米家访问的时间，用于延后请求。人员、地点、账号和终端信息不保存。访问记录无法证明有人持续观看，手机端纯数字裁切可能无设备事件。门磁事件仍优先。NAS 离线时，普通静默归位暂停。
- 使用 `mijia_camera_ptz` 的 `op=activity` 查看最近采样、当前目标、剩余静默秒数和倍率。返回的秒数基于采样，最后的访问记录复核可能延长等待。`op=position` 会实时查询电机。监测运行时复用已授权的局域网会话，列表重查云端身份和设备属性。手动点动、直连云台校准和视觉检查仅支持主机。

### 常看位更新与删除

三台均可使用 `mijia_camera_presets`。下文的 `add`、`list`、`goto` 同样适用，新增项默认一倍。修改前读取 `list` 的整表版本 `baseHash`，按固定 `index` 选择目标。

- `update` 传入 `baseHash`、`index`，另传新 `name` 或成对的 `angle` 和 `elevation`。保留编号、顺序、倍率与其他字段。
- `delete` 传入 `baseHash` 和 `index`。禁止删除任何设备的 1 号位或主机 2 号位。其他编号若另有联动，删除前先查引用。
- 默认预览，核对后显式设置 `execute=true`。版本冲突重新读表。网关归位一直按编号查最新坐标，无需重做每张卡。若在手机中删除并重建，需确认新编号。

### 有条件的云台校准

`MIJIA_CAMERA_CALIBRATION` 支持 `<规则ID>@HH:MM` 或 `<规则ID>@HH:MM,HH:MM`。两个窗口由同一规则的本地变量 `cameraCalAt` 触发。可用第二个定时卡片检查一天内的门磁计数，达到维护门槛才写入。启用静默归位后，定时云台校准还要求主机处于关门位、静默、没有近期访问且电机位置复核通过，自动云台校准共享六小时持久冷却。未触发的窗口不会补发。由静默归位模式负责校准后回位时，不要另接无条件延时回位。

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

私有状态目录下的 `camera-calibration.json` 仅保存最近一次操作的预留时间。它在下发前持久化，进程重启、超时或系统时间回拨不会自动重放。自动验收、健康巡检和登录检查均不得触发实际校准。回退时移除本工具的配置和挂载，保留原状态卷。

## 直接定位

0.3.3 增加两种工具。沿用本页的绑定和授权。设备返回的 `angle` 和 `elevation` 是水平和俯仰刻度，不能直接换算成角度。返回的坐标和预设编号不代表摄像机实际光轴，检查回位精度还需要对比相同视角的固定物体。

| 目的 | 工具 | 示例参数 |
|---|---|---|
| 读取当前坐标 | `mijia_camera_ptz` | `{"did":"<DID>","op":"position"}` |
| 预览一次向上轻点 | `mijia_camera_ptz` | `{"did":"<DID>","op":"nudge","direction":"up"}` |
| 读取设备常看位表 | `mijia_camera_presets` | `{"did":"<DID>","op":"list"}` |
| 预览到已有的 1 号位 | `mijia_camera_presets` | `{"did":"<DID>","op":"goto","index":1}` |
| 预览追加常看位 | `mijia_camera_presets` | `{"did":"<DID>","op":"add","name":"中景","angle":50,"elevation":50}` |

`nudge`、`goto` 和 `add` 必须另传 `"execute":true` 才会执行。方向仅支持 `left`、`right`、`up`、`down`，一次调用发一次短按，不持续转动。不要用相反方向的同次数点动来保证回位。执行后用 `position` 检查设备反馈，用实际画面复核偏差。

常看位操作通过米家账号和 [MIoT 属性](https://github.com/MiEcosystem/miot-plugin-sdk/wiki/04-miot_spec) 完成。读取 10.1 返回整张表，切换时将选定编号写入 10.2。自动化使用已有编号，勿把列表顺序当作编号。若只需要改变取景点，先在手机中保留所需预设，再引用其编号。

`add` 会追加到手机使用的常看位表中。两个输入刻度为 1 到 101 的整数。名字限 1 到 8 个字母、汉字、数字或空格。设备最多 6 项，禁止重名、重复坐标和覆盖。写入前会再读取一次，若内容改变就停止。米家没有提供整表条件更新，操作时请避免在手机同时编辑。既有字段原样保留，不改变巡航。手机端缩略图由 App 管理，可能需要重新进入页面。新增后的 `verified` 表示整表回读一致，切换后的 `verified` 只代表激活编号已确认。返回 `unknown` 时先重新读表并核对画面，禁止自动重发。

## 由网关规则触发校准

仅在用户明确安排定时校准时启用。MCP 服务配置 `MIJIA_CAMERA_CALIBRATION=<规则ID>@HH:MM`，使用 UTC+8 及 24 小时制，不得写入登录码。正式部署还需已连接的可信网关和本页的单台相机绑定。未配置时没有定时任务。

- 在同一条网关规则中建立本规则数字变量 `cameraCalAt`，初值 0。每天相同时间的定时卡片把 `now()` 写入它。不要用加载时触发的节点。
- 触发窗口为当分钟的前 15 秒。服务仅在该窗口每两秒读一次标记，确认时间戳属于本次、网关身份未变、规则仍启用、设备在线后，尝试一次校准。未收到有效标记不校准，过时不补发。手动和定时校准共享持久化冷却。该标记只负责触发，不能用作完成回执。
- 未启用静默归位时，网关在写时间戳后延迟足够时间再查询门磁，两条路径分别确认开、关状态后调用对应常看位。延时要覆盖调度等待、连接时间和实测校准时长。接口没有可靠的完成事件，保留定期归位复核。
- 调整时间须同时更新规则和服务配置。停用规则会阻止下一次定时触发。操作记录只输出 `camera schedule` 和状态，不输出账号或设备标识。

## 归位后的视觉复核

0.3.4 支持单台 3 Pro。默认关闭，部署时先使用观察模式。此功能用已有 go2rtc 的本地 JPEG 接口取图，控制仍走原生相机通道。手动检查 `mijia_camera_ptz` 的 `op=alignment` 只读一帧，不能触发校准。返回的 `dx`、`dy` 以 2960×1666 为标尺，正值代表固定标记向右、向下移动。未匹配时返回 `unknown`。使用已存在的只读内网视频源，不向客户端开放视频地址或帧内容。

### 信号和条件

在归位规则中创建全局数字变量 `cameraHomeAt`，初值 0。该变量只供绑定规则写入，注意勿与其他规则重名。发往 2 号位时写 0。请求 1 号位时再次确认门磁为关，确认后写 `now()` 毫秒值。保留门磁事件和定期归位。先核对其他设备是否使用相同编号和坐标。

MCP 每七秒读取一次信号。仅处理已绑定网关、相机和启用规则在 6 至 28 秒前产生的新归位事件。每事件先读一帧，任一轴偏移达到 90 像素才继续。三帧必须不同，每帧都有两处匹配且均超限，每轴波动不超过 10 像素。相机电机读数还需接近 1 号位，水平差不超过 6、俯仰差不超过 9 个设备刻度。画面不可靠、切到门口、门磁变化、网关换代、规则改动或超时均应放弃当前判断。

自动模式下先核对常看位表。如果 1 号位的参考坐标已变化、相机明确报告其他常看位、或电机读数超出允许窗口，放弃本次动作。若当前电机坐标偏离目标，优先仅调用一次 1 号位并用三帧复测，不在同一事件继续校准。若之后仍有偏移，下次真实归位时会重新评估。

如果电机已报告准确到位，但画面持续超限，才发起一次完整校准。与手动流程共用私有冷却记录，视觉触发距最近一次校准至少六小时。发送后等待 45 秒，再核对规则和信号。仍是原关门事件时回 1 号位，明确收到开门信号时改回 2 号位。新归位事件由原门磁规则接管。回到 1 号位后再等六秒取三帧，各轴偏差都不超过 60 像素才能判定恢复。未恢复不连续反复转动。等待时长依据实测，非设备完成回执。

### 私有参考文件

`MIJIA_CAMERA_VISION_FILE` 指向服务可读的私有 JSON 绝对路径。Unix 下权限建议为 `0400`，只读挂载，最大 512 KiB。文件包含局部家庭画面，请勿提交、打印或上传。设置 `MIJIA_CAMERA_AUTO_ALIGN=1` 才能自动执行。验证完成后可移除该相机的 `MIJIA_CAMERA_CALIBRATION` 时间绑定和对应规则分支。不要长期并用两种触发策略。

| 键 | 含义 |
|---|---|
| `did` / `model` / `graph` | 对应已绑定的摄像机编号、型号和归位规则编号 |
| `angle` / `elevation` | 1 号常看位电机坐标 |
| `source` | 只允许私网或回环 IPv4 上的 `http(s)://<IP>:<port>/api/frame.jpeg?src=<stream>`，不允许账号、额外参数、主机名和重定向 |
| `origin` | 基准图上主标记的中心 `[x,y]`，以 1480×833 为标尺 |
| `samples` | 2 至 12 个模板，至少一项是基准归位画面，一项是开门画面作为排除对照 |

每个模板取自同一张缩放到 1480×833 的灰度图。选两处互不重合、稳定且对比明显的固定细节，避开活动门、人物、时间水印和屏幕。`home` 为布尔值，指明是否为关门视角。`anchor` 与 `check` 分别为两个图块中心。主标记 `mark` 为 42×50，辅助标记 `seal` 为 42×58，均按行存为一维灰度字节数组。不同光照或不同偏移的模板记录相同物理标记在样本中的实际位置。若移动相机或改变预设，先关闭自动模式，重新选取基准并验证。

## Remote video workers (0.5.3)

A second optional [signed meter](camera_traffic/README.md#remote-relay-accounting) accounts for a known remote relay, separately per camera. Check `wanBytesPerSecond` and `relayBytesPerSecond` on activity responses. Both are estimates averaged over a recent interval. Relay accounting uses an extra read-only transport key, with no Go or camera account required on the receiver for this extra input.

When this extra relay is configured, the 3 Pro releases the control connection after each query to leave space for a phone. While parked it samples at intervals up to 30 seconds. After it notices movement it samples about every eight seconds, increasing frequency for the final check. A change of target forces a new read. Activity responses expose `positionAgeSeconds`. An explicit position query still requests a live read. Missing control samples suspend return until the camera is accessible again. Scheduled calibration still compares a new live motor position before dispatch.
When independent relay accounting is enabled, a failed control connection to a camera with valid device readings is checked again after 15 seconds (0.5.4). An unavailable sample never authorizes movement. This is a read retry only.

## Optional Wi-Fi hold

The [NAS meter](camera_traffic/README.md#local-wi-fi-viewing) adds per-camera `wifiState`, `wifiBytesPerSecond` (estimated extra upload) and `wifiCounterFrozen` to activity. A disabled input has no effect. A configured input that is missing, inconsistent, frozen or stale blocks the idle return. WAN and Wi-Fi holds are combined per camera. The 90 seconds start from the latest evidence of activity. On a confirmed transition from viewing to quiet, the monitor can count a verified quiet tail of up to 18 seconds for Wi-Fi or 24 seconds for a metered WAN relay. It needs a measured active interval and at least two subsequent quiet intervals. A lost feed, a frozen counter or a new motor/zoom event cannot be backdated.

When a viewer takes the motor connection, the monitor suspends movement and reports a hold. On the first fresh pose after reconnection it can count elapsed time since the later of the two confirmed releases, even if the viewer moved the lens. This requires a known pose before the visit, a continuous traffic feed, a viewing interval and the same door and preset context. At most 70 seconds count, leaving at least 20 seconds for fresh motor checks. A release older than 90 seconds is discarded. A later zoom notification, new visit or new change of position extends the deadline. An interrupted feed or a change of target invalidates the recovery interval. After startup or a meter outage a new 30-second uninterrupted viewing interval, excluding the quiet tail, can establish new evidence. The door, marker and preset must be stable, both meters must be available and quiet at release, and a fresh pose is still required. An interrupted or very short visit may still take longer.

A high initial WAN increment is provisional. `wanBurstPending` means the worker is checking whether the extra traffic continues. It vetoes movement without treating each overlapping average as a new visit. `isolatedUploadAgeSeconds` is the age of a recently isolated increment, if any. It describes a traffic pattern, not the identity of the sender. A short Mi Home visit that coincides with it remains protected by the visit check. See [traffic metering](camera_traffic/README.md) for limits.

For live verification, use two independent connections to the camera. Check that the second client receives new frames. Leave it playing for longer than 90 seconds after the first disconnects, then compare the final disconnect, gateway signal and observed position. Repeat in the opposite order. Two consumers reusing the same background relay do not establish two independent streams.

The timer does not guarantee an exact app close time. A blocked read-only check is reported via `returnCheckFailure` and `returnRetryMs`. Transient checks start with the next two-second poll and back off through repeated failures. Never replay uncertain signals. The final dispatch still requires fresh motor data, the current target and cloud visit check. Door events are separate. The signal estimates activity without identifying or counting people.
