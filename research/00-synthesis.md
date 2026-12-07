# 00 · Transly 技术调研汇总

> 研究分册的交叉结论。详细证据见各分册；本文只做决策收敛。
> 标注：[已定] = 调研给出明确推荐；[待定] = 需要产品决策；[待测] = 需真机验证。

## 1. 一句话

技术栈可行。两个真正的卡点不是算法，而是许可证与合规：模型/图片组件的许可证决定能否分发，视频链接抓取决定产品边界。

## 2. 推荐基线

| 层 | 推荐 | 备选 | 关键约束 |
|---|---|---|---|
| 桌面壳 | Tauri 2 + Python sidecar | Electron | macOS TCC、Windows 签名；常驻后台 |
| 本地翻译 | Qwen3-8B Q4_K_M | Hunyuan-MT-7B Q4（质量）/ Qwen3-4B（低配） | Apache-2.0；8GB 显存约 4.9GB |
| 推理运行时 | llama.cpp `llama-server` sidecar | Ollama（可选适配） | 一模型一进程；8GB 默认 16K ctx + q8_0 KV |
| 云端翻译（可选） | 百炼 Qwen（qwen-mt-flash） | DeepSeek / OpenRouter | 默认关闭；能力矩阵 + 降级链；百万字 $0.18–$13.60 |
| 文字检测 | comic-text-detector | PaddleOCR det / DBNet | 漫画专训；CRAFT 不用于漫画 |
| OCR | manga-ocr（日） | PaddleOCR / EasyOCR | 竖排；约 400MB |
| 图片修复 | 取色优先，LaMa 兜底 | MI-GAN / patchmatch | AOT-GAN 无许可证，禁用 |
| PDF | pypdfium2 + pdfplumber + pypdf + RapidOCR | PyMuPDF（AGPL） | 无 reflow；缩字号是硬边界 |
| ASR | whisper.cpp turbo / SenseVoice | faster-whisper / Parakeet | 字幕优先；yt-dlp 合规风险 |
| 打包 | Tauri ad-hoc + 稳定 DR | 分发时才公证/签名 | onedir 走 resources；Windows 不签名 |

## 3. 六项功能映射

| 功能 | 管线 |
|---|---|
| SRT 字幕 | 解析 → 分段 → 翻译 → 时间轴/断句重排（CPS/行长）→ 导出 srt/ass/vtt |
| 音频 | ASR → SRT → 同上 |
| 链接 | Trafilatura 正文 → 图片 → 翻译 → 阅读模式 / 图片回填 |
| 语音录制 | 系统回环 / 麦克风 → 临时音频 → 队列 → ASR → 翻译 → 结果文档 |
| 划词/截图 | 热键/选中/剪贴板/截图 → OCR → 翻译 → 浮层 |
| 视频链接 | 文本字幕轨 → 图形轨 OCR → 烧录 OCR → 都没有才 ASR → SRT 管线 |

## 4. 跨切面契约

- 数据模型：Document → Segment → TextBlock → BBox → Translation；SubtitleCue 独立；ProviderProfile 统一云端（可选）。
- 降级链：本地 → 原文；BYOK 可选、默认关闭；OCR 失败 → 多模态；选中文本失败 → 剪贴板 → OCR。
- 隐私：内容默认不出端；录制音频不出端，默认为 job_temp，任务结束即删，显式保存才成为资产；云调用按功能关闭。
- 性能预算：批量按句与帧计，翻译 300–900ms/句、区域 OCR 0.1–0.2s/帧；实时指标随 F4 移出 v1 不再作为门限，见 [19](19-realtime-viability.md) §3、§6.2。

## 5. 许可证红线

| 组件 | 许可 | 结论 |
|---|---|---|
| Qwen3 | Apache-2.0 | 可分发 |
| Hunyuan-MT | 腾讯社区许可（地域限制） | 商用/分发前法务确认 |
| Seed-X | OpenMDW | 法务复核 |
| NLLB / Tower | CC-BY-NC | 非商用 |
| PyMuPDF | AGPL-3.0 | 闭源商用需买授权 |
| manga-image-translator / BallonsTranslator / comic-text-detector | GPL-3.0 | 只能读源码做干净室重写 |
| AOT-GAN | 无许可证 | 禁用 |
| LaMa / manga-ocr / MI-GAN / pypdfium2 / pdfplumber / pypdf / RapidOCR / whisper.cpp / SenseVoice | Apache-2.0 / MIT / BSD | 可复用 |

## 6. 仍需真机复测

- 4060 / 7650GRE / CPU 的 tok/s、显存、ROCm/Vulkan 可用性。
- 竖排日文排序与回填 IoU。
- 取色阈值、MI-GAN FID、CJK 禁则逐字核对。
- Windows 无独显 ASR、2 小时影片内存与时间漂移。
- 打包后 TCC 授权归属、WKWebView/WebView2 渲染差异。

## 7. 分册

- [01 本地模型](01-local-models.md)
- [02 云端 BYOK](02-cloud-byok.md)
- [03 OCR](03-ocr.md)
- [04 图片管线](04-image-pipeline.md)
- [05 PDF](05-pdf.md)
- [06 ASR/字幕](06-asr-subtitles.md)
- [07 桌面壳](07-desktop-shell.md)
- [09 网页提取](09-web-extraction.md)
- [10 浏览器 Cookie](10-browser-cookies.md)
- [12 翻译质量](12-translation-quality.md)
- [13 运行时](13-runtime.md)
- [14 打包](14-packaging.md)
- [19 实时、批量与烧录字幕](19-realtime-viability.md)

## 8. 已定 / 待定

已定：个人自用；默认全本地，BYOK 可选且默认关闭；自动召唤 A+D 默认；视频用当前登录态 cookie 单条解析；不做敏感模式。

待定：数据模型、模型管理器、评测集、桌面集成、打包，见 #15 / #16 / #17 / #18 / #20。

[已定] F4 实时字幕移出 v1。音频两路改为录制后排队转写，烧录字幕改为批量 OCR 出 cue，两者都复用批量管线；规格与设计文档尚未同步，改动清单见 [19](19-realtime-viability.md) §5.4。
