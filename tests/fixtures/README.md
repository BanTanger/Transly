# Transly 待验证素材集

记录时间 2026-12-04。这里只登记输入和抓取方法，不提交大体积视频、音频或字幕导出。真实验收在 M2/M3/M4 能力票完成后执行，入口见 `docs/verification-plan.md`。

## 素材清单

| 编号 | 素材 | 本地路径或来源 | 状态 |
|---|---|---|---|
| A | Bilibili 视频 `BV1pC1XzXEz8`，两 P，各 1237 秒 | `https://www.bilibili.com/video/BV1pC1XzXEz8/`（去掉 `spm_id_from`） | 可用 |
| B | 素材 A 的文本字幕轨 | `tests/fixtures/video/bv1pC1XzXEz8-p2-ai-zh.srt`（481 条，13.02–1219.48 秒）<br>`tests/fixtures/video/bv1pC1XzXEz8-p2-ai-zh.json`（原始 body） | 可用。来自 P2 的 B 站 AI 中文字幕；P1 无文本轨 |
| C | 日文漫画单页，六格，竖排对白，右下水印「颯狐狐 @ 顾某的熊喵」 | `tests/fixtures/visual/manga-page-01.png`，1125×1635 | 可用 |
| D | 系统声音录制输入 | 播放素材 A，语音入口选系统声音 | 可用，依赖 macOS 屏幕/系统音频权限 |
| E | 本地 ASR 输入 | 素材 A 的音频，或素材 D 的录音 | 待模型就绪；只验证本地转写，不接云端 |
| F | 视频与音频下载夹具 | `tests/fixtures/video/bv1pC1XzXEz8-p1-10s.mp4`（10.0 秒，480p，约 397 KiB）<br>`tests/fixtures/video/bv1pC1XzXEz8-p1-60s.m4a`（60.0 秒，AAC，约 927 KiB） | 可用；完整视频仍不提交，720p 及以上需会员 |

## 抓取命令

B 站只在 P2 暴露 AI 中文字幕，P1 的“中英字幕”没有文本轨。已登录后取 `subtitle_url` 下载 JSON 并转成 SRT。不要把 cookie 写入仓库或日志。

```bash
# 先取 cid
curl -s 'https://api.bilibili.com/x/web-interface/view?bvid=BV1pC1XzXEz8' | jq '.data.pages[] | {page,cid,part}'

# 登录态下取字幕列表
curl -s 'https://api.bilibili.com/x/player/v2?aid=117705340357522&cid=44051336203' \
  | jq '.data.subtitle.subtitles'
```

视频 / 音频下载只作为测试夹具，放在 `tests/fixtures/video/`，不进入产品数据目录，也不证明产品会下载视频画面。已实际下载 10 秒 480p 视频与 60 秒音频并用 `ffprobe` 验证可解码。

```bash
mkdir -p tests/fixtures/video
HOME=/Users/zz yt-dlp --cookies-from-browser chrome \
  -f 'bv*[height<=480]+ba/b[height<=480]' \
  -o 'tests/fixtures/video/BV1pC1XzXEz8-p1.%(ext)s' \
  'https://www.bilibili.com/video/BV1pC1XzXEz8/?p=1'

# 只取音频，供本地 ASR
HOME=/Users/zz yt-dlp --cookies-from-browser chrome \
  -f 'ba' -x --audio-format wav \
  -o 'tests/fixtures/video/BV1pC1XzXEz8-p1.%(ext)s' \
  'https://www.bilibili.com/video/BV1pC1XzXEz8/?p=1'
```

## 对应验收

| 场景 | 用到的素材 | 重点 |
|---|---|---|
| V1 SRT 字幕翻译 | A + B | 有文本字幕时零 ASR；cue 数量与时间码逐条一致；不下载画面 |
| V2 无字幕音频转写 | A 或 E | 只取音频；本地 ASR；临时媒体清理 |
| V3 漫画汉化导出 | C | 六格右到左；气泡不裁字；导出 PNG 可打开 |
| V4 系统录音与 ASR | A + D + E | 停止后才转写；无实时 partial；不上传音频 |
| 视频下载验证 | A + F | 测试夹具可解码；产品链接路径不下载视频画面 |

## 约束

- 素材只用于本人有权访问的内容，不绕过 DRM、付费墙、地域限制或登录限制。
- 不提交 Bilibili cookie、签名 URL、原始视频或录音。
- B 站字幕已取到，但只来自 P2 的 AI 中文轨；P1 没有文本轨。需要英文源 SRT 时改用 P1 音频本地 ASR 生成，不冒充平台字幕。
