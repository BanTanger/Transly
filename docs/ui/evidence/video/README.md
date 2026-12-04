# Transly 体验录像

| 项 | 值 |
|---|---|
| 录制工具 | PixPin 3.6.6.0，屏幕录制 |
| 原始文件 | `transly-walkthrough-pixpin-original.mp4`（功能段）<br>`transly-walkthrough-home-pixpin-original.mp4`（首页段） |
| 交付文件 | `transly-walkthrough.mp4` |
| 时长 | 78.2 秒 |
| 编码 | H.264，30 fps，1240×804 |
| 来源区域 | 浏览器内的 Transly 仿真窗口，裁掉浏览器侧栏、标签栏和 PixPin 工具栏 |
| 缩略图 | `contact-sheet.png`（约每 9 秒一帧） |

交付文件由两段 PixPin 录制拼成：先录首页，再录功能操作。两段都做了同一次裁剪与再编码，去掉窗口左侧浏览器侧栏、顶部标签栏和录制工具栏；画面内容未改写，没有用截图拼接冒充连续操作。拼接点是一次直接切换，没有黑屏。

## 覆盖内容

1. 首页：居中标题、输入框、六个模式、底部任务进度空状态。
2. 字幕结果、音频/网页/语音/截图/漫画/PDF/链接视频/本地视频的演示结果。
3. 字幕条：挂载内置 SRT 并按时间播放。
4. 历史：`⌘J` 浮层与本地搜索。
5. 设置：Provider 与 BYOK。

未进录像、由截图或交互验收覆盖：功能说明页动画、模式历史页、任务行从“任务正在处理中”变为“已完成”、六主题逐个切换、画面校准。这些在 `docs/ui/evidence/screenshots/` 与 `verification-report.json` 中。

## 校验

```bash
ffprobe -v error -show_entries format=duration,size:stream=codec_name,width,height,avg_frame_rate \
  -of json docs/ui/evidence/video/transly-walkthrough.mp4
```

已实际抽取 0、10、30、55、65、70、78 秒画面，确认首页、结果、字幕条、历史与设置可见，不是黑屏或静止占位。录像中没有账号、密钥、cookie 或聊天内容。
