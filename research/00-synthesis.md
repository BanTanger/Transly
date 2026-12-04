# 00 · Transly 技术调研汇总

> 八份分册的交叉结论。详细证据见各分册；本文只做决策收敛。
> 标注：[已定] = 调研给出明确推荐；[待定] = 需要产品决策；[待测] = 需真机验证。

## 1. 一句话

技术栈可行。两个真正的卡点不是算法，而是许可证与合规：模型/图片组件的许可证决定能否分发，视频链接抓取决定产品边界。敏感模式再叠一层法律红线。

## 2. 推荐基线

| 层 | 推荐 | 备选 | 关键约束 |
|---|---|---|---|
| 桌面壳 | Tauri 2 + Python sidecar | Electron | macOS TCC、Windows 签名；常驻后台 |
| 本地翻译 | Qwen3-8B Q4_K_M | Hunyuan-MT-7B Q4（质量）/ Qwen3-4B（低配） | Apache-2.0；8GB 显存约 4.9GB |
| 敏感模式翻译 | Huihui-Qwen3-8B-abliterated-v2 Q4_K_M | mlabonne/Qwen3-8B-abliterated | 仅本地；5.03GB；必须自建硬过滤 |
| 云端翻译 | 百炼 Qwen（qwen-mt-flash） | DeepSeek / OpenRouter | 能力矩阵 + 降级链；百万字 $0.18–$13.60 |
| 文字检测 | comic-text-detector | PaddleOCR det / DBNet | 漫画专训；CRAFT 不用于漫画 |
| OCR | manga-ocr（日） | PaddleOCR / EasyOCR | 竖排；约 400MB |
| 图片修复 | 取色优先，LaMa 兜底 | MI-GAN / patchmatch | AOT-GAN 无许可证，禁用 |
| PDF | pypdfium2 + pdfplumber + pypdf + RapidOCR | PyMuPDF（AGPL） | 无 reflow；缩字号是硬边界 |
| ASR | whisper.cpp turbo / SenseVoice | faster-whisper / Parakeet | 字幕优先；yt-dlp 合规风险 |

## 3. 六项功能映射

| 功能 | 管线 |
|---|---|
| SRT 字幕 | 解析 → 分段 → 翻译 → 时间轴/断句重排（CPS/行长）→ 导出 srt/ass/vtt |
| 音频 | ASR → SRT → 同上 |
| 链接 | 正文提取 → 图片 → 翻译 → 阅读模式 / 图片回填 |
| 实时语音 | 系统回环 → VAD → 流式 ASR → 翻译 → 悬浮字幕 |
| 划词/截图 | 热键/选中/剪贴板/截图 → OCR → 翻译 → 浮层 |
| 视频链接 | 字幕优先 → 无字幕 ASR → 下载 → 走 SRT 管线；合规边界待定 |

## 4. 跨切面契约

- 数据模型：Document → Segment → TextBlock → BBox → Translation；SubtitleCue 独立；ProviderProfile 统一云端。
- 降级链：云 → 本地 → 原文；OCR 失败 → 多模态；选中文本失败 → 剪贴板 → OCR。
- 隐私：敏感图 OCR/回填不出端；实时音频默认本地；云调用可按功能关闭。
- 敏感模式：强制本地、无云降级；自建安全分类器硬过滤 CSAM / 未成年 / 非自愿 / 性暴力；年龄门禁；Apple 商店不可分发成人内容。
- 性能预算：实时 partial 200–900ms，final 0.5–2.0s（推断，待真机）。

## 5. 许可证红线

| 组件 | 许可 | 结论 |
|---|---|---|
| Qwen3 | Apache-2.0 | 可分发 |
| Huihui / mlabonne Qwen3-8B abliterated | Apache-2.0 | 可分发；卡片标 experimental，原始权重 Gated |
| Lumimaid | CC-BY-NC | 非商用，排除 |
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
- 敏感模式：日→中盲测、拒答率、Q4_K_M + Q8_0 KV 的 8GB 上限。

## 7. 分册

- [01 本地模型](01-local-models.md)
- [02 云端 BYOK](02-cloud-byok.md)
- [03 OCR](03-ocr.md)
- [04 图片管线](04-image-pipeline.md)
- [05 PDF](05-pdf.md)
- [06 ASR/字幕](06-asr-subtitles.md)
- [07 桌面壳](07-desktop-shell.md)
- [08 无审查模型](08-uncensored-models.md)

## 8. 待用户决定

1. 产品定位：自用 / 可分发非商业 / 商业。
2. 处理边界：混合默认是否接受；哪些功能强制本地。
3. 自动召唤定义。
4. 视频链接下载的合规边界。
5. 桌面双端是否要账号与同步。
6. 本地模型是默认还是可选。
7. 敏感模式范围：仅成人向创作，还是覆盖政治/暴力等更宽内容；非法内容硬过滤边界。
