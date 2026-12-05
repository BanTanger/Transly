# 语音录制（T20）

这里记录语音录制的宿主侧验证：两平台音频采集、停止入队、显式保存与清理。
核心实现与单测在 `crates/capture/src/audio/`、`crates/runtime/src/audio_transport/`
与 `src-tauri/src/speech/`；本目录只存放**宿主侧证据**与复跑说明，不提交运行时
生成的证据文件。

## 复跑

```bash
# 1. 录制命令面（hermetic，无 engine、无设备）
cargo run -p transly-driver -- scenario speech \
  --model-assets <目录> --evidence verification/speech/host

# 2. 背压与设备丢失（写缓冲/磁盘/时长/字节上限 + 设备丢失保留已写部分）
cargo run -p transly-driver -- scenario speech-backpressure --faults all
```

## 验证内容

- 两平台只在用户开始后按指定声源采集；系统声拒绝不回落麦克风；写缓冲满或
  磁盘低于 128 MiB 停止并报 `AUDIO_OVERRUN`，保留已写部分，控制 ping 不被阻塞。
- 停止前无 Document/Job/Segment/推理；停止后音频作为 `job_temp` Asset 入队，
  转写只提交完整 chunk，无 partial 事件；未保存音频在 finish/cancel/exit 删除；
  保存只提升 Asset 保留类别。
- 4h/2GiB/空间不足在开始前拒绝或停止且保留已写部分；多次录制排队；关闭主窗/
  悬浮球不取消排队 Job。

## NOT VERIFIED

| 项 | 状态 | 原因 |
|---|---|---|
| 真实设备采集（CoreAudio/SCK/WASAPI） | NOT VERIFIED | 无音频设备 / 无 Windows 运行时 |
| Windows 命名管道 | NOT VERIFIED | 无 Windows 运行时 |
| 打包后的 App | NOT VERIFIED | 无安装产物 |

真实采集路径必须**分类**（`PermissionDenied`/`DeviceLost`/`SourceUnavailable`/
`Unsupported`/`Internal`），绝不伪造帧。
