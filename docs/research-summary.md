# Transly 调研索引（research/00–19）

> 这是索引，不是新需求：每份分册解决什么问题、结论是什么、哪些已进入当前产品、哪些仍待真机验证。
> 结论与数字全部沿原文，不合并、不改写；与 `spec.md` 或 `research/19` 不一致的地方单列在 §4，不在这里裁决。
> 标注口径：**[已定]** = 原文以明确结论或推荐给出；**[推断]** = 原文自标推断/推算/建议，未实测；**[待测]** = 原文列入真机复测清单。是否进入产品看每条的「影响」行，标签本身不代表规格已采纳。
> 文件范围：`00`、`01`–`07`、`09`、`10`、`12`–`14`、`19`，共 14 份。**`08`、`11` 不存在**（引用缺口见 §5）。

## 1. 怎么用

- 先读 [00 汇总](../research/00-synthesis.md) 拿基线，再用本索引定位分册；00 只是地图，不代替原文。
- 与实现有关的硬边界看 §3；写规格或改设计前先看 §4 的过期论断，避免把旧结论当现状。
- 每个分册小节只保留「用途 / 结论 / 推断 / 待测 / 影响」，细节回原文。

## 2. 分册索引

### 00 · [技术调研汇总](../research/00-synthesis.md)

- **用途**：把各分册收敛成一张基线表、六项功能映射、跨切面契约、许可证红线和待测清单。
- **[已定]** 桌面壳 Tauri 2 + Python sidecar；本地推理 llama.cpp `llama-server`；默认本地模型 Qwen3-8B Q4_K_M；图片检测 comic-text-detector、识别 manga-ocr、修复取色优先/LaMa 兜底；PDF 走 pypdfium2 + pdfplumber + pypdf + RapidOCR；ASR 字幕优先、whisper.cpp turbo 与 SenseVoice 分工；个人自用、默认全本地、BYOK 可选且默认关闭。
- **[推断]** 各层性能预算、成本区间与「六项功能 → 管线」映射是收敛提案，不是实测。
- **[待测]** 三档硬件的 tok/s、显存、ROCm/Vulkan 可用性；竖排日文排序与回填 IoU；取色阈值、MI-GAN FID、CJK 禁则；Windows 无独显 ASR、两小时影片内存与时间漂移；打包后 TCC 归属与 WebView 渲染差异。
- **影响**：全局基线，对应 spec 的决策表、§2.1 文档优先级与 §2.2 六条管线。§8 的「待定」列表已被 spec 声明不覆盖，见 §4。

### 01 · [本地模型选型](../research/01-local-models.md)

- **用途**：为日↔中、英↔中、西↔中选本地翻译模型，覆盖 RTX 4060 8GB、RX 7650 GRE 8GB 与 CPU-only。
- **[已定]** Qwen3-8B 是唯一同时满足 Apache-2.0、覆盖三语对、32K 原生上下文、全生态支持的选项；Hunyuan-MT-7B 与 Seed-X-7B 纯翻译质量更高但有地域/用途许可限制；Tower 不含日语且 CC-BY-NC，直接排除；NLLB 非商用；MADLAD-400 Apache-2.0 可作 CPU 快速档；AMD 走 Vulkan 最稳。
- **[推断]** 显存按参数量×位宽推算（Q4_K_M≈0.61 B/参数，8B≈4.9GB）；tok/s 为社区区间；Vulkan≈CUDA 的 60–80%。
- **[待测]** 三档硬件实测吞吐；7650 GRE 的 ROCm gfx1102 支持；8GB 下 Q8 是否溢出；日↔中盲测；SRT 时间轴/换行保持；NLLB/MADLAD 512–1024 上下文截断；CPU-only 可接受度；Gemma 3 gated 下载合规。
- **影响**：质量三档的默认模型与硬件推荐（`design/16-model-manager.md`）、F1–F3 的本地翻译路径。

### 02 · [云端 BYOK 接入](../research/02-cloud-byok.md)

- **用途**：云端模型切换、能力矩阵、思考开关、成本、限流、失败降级与 key 本地加密。
- **[已定]** 不做「OpenAI 兼容层」，做「能力矩阵 + 降级执行器」；默认百炼 `qwen-mt-flash` 走翻译、`qwen3.8-flash` 走结构化批处理；SRT 批量必须 `json_schema`；字幕默认关思考或 `low`；key 只存引用、走 OS 凭据库、日志脱敏；Qwen-MT 不支持 system/多轮/结构化输出/思考。
- **[推断]** 成本 $0.18–$13.60/百万中文字符、$0.2–$3.4 主流档，按 0.65/0.55 token 系数与汇率 7.1 推算，误差带 ±30%；质量梯队为定性判断。
- **[待测]** 6 家同跑 300 条 SRT 出 chrF/COMET；首包延迟/吞吐/失败率；`json_schema` 长文件截断率；思考开关对字幕成本的实际影响；`safeStorage` 在签名与域账号下的行为；Moonshot 价表与当日汇率；OpenRouter `require_parameters` 路由。
- **影响**：§2.4 的 Provider/凭据设置、§2.5 的 key 与发送范围、错误表的 BYOK 行。BYOK 始终是可选路径，不是默认。

### 03 · [OCR 是否必需](../research/03-ocr.md)

- **用途**：判断图片/漫画回填管线能否用多模态直译替代 OCR 与检测。
- **[已定]** 必需 OCR：回填依赖逐文字块像素坐标与阅读顺序，多模态给不了；检测 comic-text-detector 主选、PaddleOCR det 备选、CRAFT 不用于漫画；识别日漫 manga-ocr 主选、多语 PaddleOCR；多模态只能承担「翻译 + OCR 纠错」。
- **[推断]** 竖排日文排序正确率需实测；通用 VLM 竖排弱于 manga-ocr；云 VLM 成本/隐私劣势。
- **[待测]** 真实竖排多列气泡的排序；气泡内文字与拟声词的框质量/漏检；让 VLM 输出坐标的 IoU 与错位率；本地 OCR 与云 VLM 的延迟对比。
- **影响**：F5 的「先定位再 OCR、坐标驱动回填」，以及不把多模态直译当作坐标替代。

### 04 · [图片/漫画回填与导出](../research/04-image-pipeline.md)

- **用途**：检测→OCR→翻译→修复→排版→导出的管线、背景修复选型、CJK 排版与许可证矩阵。
- **[已定]** 取色优先、inpaint 兜底；渐变、网点、纹理、半透明气泡、文字压线稿等场景取色失效；LaMa（Apache-2.0）默认、AOT-GAN 无许可证禁用、MI-GAN（MIT）端侧、patchmatch 无模型兜底；manga-image-translator/BallonsTranslator/comic-text-detector 为 GPL-3.0，只读参考不链接；CJK 禁则/竖排/字号自适应无现成库，需自研。
- **[推断]** 取色判定（局部方差/梯度阈值）；中文译文常比日文长 1.2–1.5 倍；路线 B（云 LLM 翻译）质量最高——见 §4。
- **[待测]** 取色失效阈值；MI-GAN 在漫画背景的 FID；CJK 禁则与竖排标点；整页 LLM 的 token 成本；RT-DETR 气泡权重许可。
- **影响**：F5 漫画回填、Q07 的回填 IoU 与溢出；导出格式以 spec F5 为准，不沿用本文的分层导出建议。

### 05 · [PDF 解析与导出](../research/05-pdf.md)

- **用途**：三类 PDF 的判别、提取/渲染/装配库选型、扫描件回填与版面保真边界。
- **[已定]** 文本层/扫描件/漫画 PDF 按每页可提取字符数判别，扫描件与漫画无纯算法区分；默认栈 pypdfium2 + pdfplumber + pypdf + RapidOCR 全为宽松许可；PyMuPDF 能力最强但 AGPL-3.0；PDF 无 reflow，译文只能原位缩字号或像素覆盖；字体缺 CJK 字形必须换字体。
- **[推断]** 判别阈值需样本校准；覆盖式回填的可读性；漫画 PDF 复用图片管线而不在 PDF 层做气泡检测。
- **[待测]** 三类判别阈值；RapidOCR 与 Tesseract 的 bbox/速度；EN→ZH、ZH→EN、JA→ZH 缩字号可读性；`get_charbox` 与原位替换精度；Tesseract/TESSDATA 打包体积。
- **影响**：F5 的 PDF 保持页数/页尺寸/顺序、溢出标出不裁字、Q07。

### 06 · [ASR 与字幕流水线](../research/06-asr-subtitles.md)

- **用途**：ASR 引擎选型、字幕优先判定、VAD、时间戳、yt-dlp 能力与合规、SRT 译后重排。
- **[已定]** 第一决策是先判有无可用字幕；turbo 默认（809M、约 6GB、官方 8×），但不能 `translate`、粤语退化；中文/粤语 SenseVoice（AISHELL-1 CER 2.96% vs Whisper-L-v3 5.14%，本机 int8 CPU 73×）；Parakeet 无中文；VAD 必需，faster-whisper 默认 2s/400ms 会产出不可用时间轴（字幕建议 300–500ms/100–200ms）；cue 边界用 VAD+句末标点，不用 Whisper 段级时间戳；重排六步 + Netflix CPS/行长约束；yt-dlp 不打包、不内置 cookie、不做服务端下载。
- **[推断]** 六步重排算法；中译英最容易爆 CPS；中文 2 秒 cue 最多 18 字；中文 2 小时片输出缓存 3–5 万 token。
- **[待测]** Windows 无独显与 3060 6GB；中文剧集（BGM/重叠）人工可读性；2 小时内存与漂移；重排前后 CPS 超限率；`json3` 与自有边界的 P50/P95；Chrome 127+ ABE；App Store 对 URL 导入的判定。
- **影响**：F1 字幕 QA、F2 转写、F6 来源顺序；Q03/Q04。其中「自动字幕不作译文源」「云端 ASR 兜底」两处与 spec 不同，见 §4。

### 07 · [桌面外壳](../research/07-desktop-shell.md)

- **用途**：Tauri 2 / Electron / 原生的取舍，以及截图、热键、剪贴板、划词、音频回环与 macOS/Windows 权限。
- **[已定]** Tauri 2（Rust 核心）+ Python sidecar，系统 webview；Electron 仅在纯 JS 团队或必须统一 capture 管线时；截屏用 ScreenCaptureKit / Windows.Graphics.Capture；热键被占用会静默失败，必须给可见反馈与改绑；划词顺序 AX/UIA → 剪贴板 → OCR；音频用 SCK `capturesAudio`、CoreAudio Tap（14.2+）或 WASAPI loopback；TCC 归属「负责进程」，授权后需重启 App，dev 环境结果不算数。
- **[推断]** 内存基线 30–80MB（Tauri）/150–300MB（Electron）；§10 的实时监听延迟预算是工程估算——该场景已移出 v1，见 §4。
- **[待测]** macOS 13/14.2/15 的捕获与 TCC；Win 10/11 loopback、黄框、UIPI；AX/UIA 在 Chrome/Edge/VS Code/Office 的命中率；端到端延迟；公证与首启；更新流程。
- **影响**：平台、权限、热键、剪贴板、划词与捕获，落到 `design/20-desktop-integration.md` 与 spec §2.3/§2.5。

### 09 · [链接正文与图片提取](../research/09-web-extraction.md)

- **用途**：把 URL 提取成「有序正文块 + 图片」，供阅读模式与图片回填。
- **[已定]** Trafilatura（基准 F-Score 0.926）主选，Readability.js 备选，Boilerpipe 排除；静态优先，SPA 才用系统已安装的 Chrome/Edge 经 DevTools Protocol 渲染（Playwright 自带 ~150MB 驱动，不随包）；图片下载带 `Referer:<文章URL>` 过防盗链；Trafilatura ≥2.4.0 已内置懒加载属性；canvas 与 CSS 背景图只能尽力；SSRF 防护必须保持开启。
- **[推断]** 图片位置 = 块数组下标；SPA 判定启发式（空正文/框架空壳/域名清单）；正文失败最终让用户粘贴。
- **[待测]** 懒加载属性覆盖度；国内图床防盗链与签名时效；SPA 渲染延时拐点；无系统浏览器时的降级；`favor_precision`/`favor_recall` 在日中/英中上的差异；canvas 页面占比；付费墙/登录墙文案的法务口径。
- **影响**：F3 的静态/动态边界、图片回填与失败入口。文中「登录态抓图、自动接受 cookie、付费墙绕过」与 spec 冲突，见 §4。

### 10 · [浏览器 Cookie 与 yt-dlp](../research/10-browser-cookies.md)

- **用途**：macOS/Windows 读取浏览器登录态 cookie 交给 yt-dlp 的完整链路与安全边界。
- **[已定]** cookie 留在 sidecar 内存，不落盘、不出进程、不进日志；Firefox 的 `moz_cookies.value` 明文，工程摩擦最小；Windows Chrome/Edge 127+ 的 App-Bound Encryption 使第三方解密失败，是设计变更不是参数问题（yt-dlp issue #10927）；macOS Chromium 需 Keychain 授权弹窗，Safari 需 Full Disk Access；「关浏览器」的真实原因是 WAL 未 checkpoint，不是文件锁；降级为手动 cookies.txt（Netscape 格式、换行符匹配系统、0600）。
- **[推断]** Windows 默认 Firefox、macOS Chrome/Firefox 均可、Safari 作显式备选；不引导用户关闭 ABE。
- **[待测]** 打包后 Keychain 弹窗与 FDA；Win ABE 复现与自动降级；不关浏览器时 WAL 陈旧窗口；PyInstaller 产物内 `cookiesfrombrowser` 可用性；cookies.txt 两端换行符；YouTube ToS 原文法务复核。
- **影响**：F6 的浏览器支持矩阵、一次性 cookies.txt 只读入口、§2.5 的凭据不落盘。§6.3 的存储建议与 spec 冲突，见 §4。

### 12 · [翻译提示、术语与评测](../research/12-translation-quality.md)

- **用途**：Prompt 模板、术语/专名管理、日→中难点、质量 rubric 与基准采集。
- **[已定]** 默认句级翻译 + 前后各 1–2 句上下文，漫画整页；术语一致性靠术语表注入 + 专名一致率，而不是模型记性；自动指标排序 COMET > chrF ≫ BLEU；本地 Qwen3 默认关 thinking；翻译采样 temp ≤0.3；专名一致率阈值字幕/漫画 0.90、网页/PDF 0.85；差异用 `comet-compare` 判显著。
- **[推断]** 上下文窗口、`max_chars` 18–22、三档参数映射、回译校验定位（只作自检，非主指标）——原文均自标推断；0.90/0.85 后被 spec Q02 采用为验收门限，但未新增实测。
- **[待测]** COMET 在 ja→zh 与人工 DA 的相关性；thinking 开关的收益/延迟；拟声词映射表覆盖；术语表 token 预算；一致率阈值真值；LLM judge 自我偏袒；专用翻译模型与通用 LLM 盲测。
- **影响**：质量三档、术语表（§2.4）、Q01/Q02。评测集规模与 02 的 100–300 条口径不一，见 §5。

### 13 · [本地推理运行时](../research/13-runtime.md)

- **用途**：LLM 生命周期、GPU 后端探测与发行包、8GB 显存预算、GGUF 下载校验、并发/切换/崩溃恢复、与 OCR/ASR 共存。
- **[已定]** llama.cpp `llama-server` 自托管；一个常驻模型一个进程，router 模式仍 experimental（子进程被杀后 5–7s 才纠正状态）；Windows 默认 Vulkan 包（38.6MB），CUDA（375.5+391.4MB）可选，macOS Metal（17.1MB），CPU 25.6MB 兜底；8GB 默认 8B Q4_K_M + 16K ctx + q8_0 KV + FlashAttention（合计 6.5–7.0GiB），32K q8 只剩 0–0.4GiB；量化 V cache 必须配 `-fa`；`--reasoning off` 关思考；GGUF 用 HF `lfs.oid` 的 sha256 校验（实测与本地一致）；GPU 单租约，OCR/ASR 走 CPU/ANE；supervisor 状态机 + 指数退避 + 降级。
- **[推断]** 32K q8 在 8GB 不稳定且表现为换页卡顿；Vulkan 的 FA/q8 KV 因驱动而异；切换冷 8–12s、热 2–4s；8B 冷盘启动 60–90s。
- **[待测]** 4060/7650 GRE/M 系列/Intel 的显存与 tok/s；kill -9 后恢复时延；2 小时批量曲线；续传/ETag/磁盘满；ORT/CTranslate2/PyTorch 的 VRAM 叠加与 DLL 冲突；CoreML EP 首次编译。
- **影响**：模型进程与排队（`design/16`）、§2.3 的「等待本地处理资源」、错误表的 OOM 行。§4.2/§8 的「敏感模式」不在当前产品范围，见 §4。

### 14 · [打包、签名与更新](../research/14-packaging.md)

- **用途**：Tauri 2 的 macOS/Windows 打包、签名、TCC、公证、更新与首启模型下载/磁盘布局。
- **[已定]** 自用基线 macOS ad-hoc + 稳定 Designated Requirement（默认 ad-hoc 的 DR 是 cdhash，每次重建都会让 TCC 权限清零）；Windows 不签名（自签名与无签名在 SmartScreen 上一致，SAC 只能整体关闭）；v1 不做自动更新；PyInstaller `--onedir` 进 `bundle.resources`，不能当 `externalBin`；Tauri 默认 `hardenedRuntime:true` 与 ad-hoc 组合会让 sidecar dylib 加载失败；`Contents/Resources` 里的 Mach-O 需预签；模型外置、用 Local 不用 Roaming、排除 Time Machine；GitHub 单文件上限 2GiB。
- **[推断]** 安装包 300MB–1.5GB；Defender 首启扫描 10–30s；HF 大文件并发过高会限流。
- **[待测]** 稳定 DR 跨两次构建的 TCC 实际保留；`xattr -dr` 后双击放行；`resource_dir()` 在 `.app` 与 dev 下的解析；PyInstaller 对 `_internal` 每个 dylib 的签名；Win SmartScreen 文案；Defender 首启耗时；WebView2 离线失败提示；4.9GB 续传；安装包实际体积。
- **影响**：spec 的「分发与升级」决策、§2.5 的本机根目录与保留规则、`design/20` 的 TCC 验收。

### 19 · [实时可行性、批量替代与烧录字幕](../research/19-realtime-viability.md)

- **用途**：论证实时字幕的显存/延迟/质量代价、给出移出 v1 的替代路径，并定义烧录字幕、双路合并与字幕条时钟。
- **[已定]** 实时字幕移出 v1（已定）；音频两路改为录制后排队，捕获代码不减、减去环形缓冲/partial 发布/背压；烧录字幕改为批量抽帧 OCR（2–3 帧/秒、32×8 汉明距离 ≤3 去重、连续 2 帧确认、时间用 PTS 不用帧号）；片源判定顺序 文本轨 → 图形轨 → 画面烧录 → 音频；无音轨与 VAD 语音比例 <5% 同等处理；双路先判整片关系再逐条合并（同句相似度 ≥0.6 合一条、<0.9 标待核对；不同句保留双行）；模型不参与合并；润色是独立可选动作、默认关；字幕条 = 一个时钟 + OCR 校准（迟滞 0.82/0.6、±0.5s 微调、连续 10 秒未命中标「仅按时间」）。
- **[推断]** 7650 GRE 上 final 1.0–2.4s、24 分钟一集双路约 10–12 分钟、采样下载 360p 约 100–200MB、长录音转写耗时；均为推算。
- **[待测]** 区域 OCR 单帧耗时与整片次数；淡入淡出/卡拉 OK 的 cue 边界误差；PTS 不连续片源的帧→时间映射；无音轨 `ffprobe` 判定；2 小时录音转写耗时；8B 的 tg 与显存峰值。
- **影响**：spec v1.1/v1.2 的 F4 录制、F6 本地视频/画面字幕/双路合并、字幕条时间规则、P27–P29；`design/15` §2.12 等旧实时契约等待按 §5.4 重发。

## 3. 跨切面硬边界

| 边界 | 研究依据 | 结论（沿原文） | 当前 spec 锚点 | 未决 / 待测 |
|---|---|---|---|---|
| 本地优先 / BYOK | 00 §2、§4、§8；02 §0、§10；13 §8 | 默认全本地；BYOK 可选且默认关闭；本地失败不转云；OCR/ASR 仍本地 | §决策「路由」、§2.4、§2.5、错误表 | 云内自动换供应商是否允许（02 §7.2 与 spec「不静默换供应商」并列，见 §4） |
| 许可证红线 | 00 §5；01 §六；04 §7；05 §1、§9；06 §8 | Qwen3/MADLAD/LaMa/manga-ocr/MI-GAN/whisper.cpp/SenseVoice 可复用；AOT-GAN 无许可证禁用；manga-image-translator/BallonsTranslator/comic-text-detector 为 GPL，只能读源码重写；PyMuPDF AGPL 需授权；Hunyuan-MT/Seed-X 需法务 | 个人自用、仓库与应用 private；模型清单与许可展示在 `design/16` | 研究以「商用/随包分发」为前提，与 private 定位的张力见 §4 |
| 平台范围 | 07 §0.3、§8；14 §1、§4；10 §一 | macOS 13+（Apple Silicon 与 Intel 分架构）、Windows 10 22H2/11 x64；Tauri；macOS ad-hoc + 稳定 DR；Windows 不签名 | §决策「平台」「分发与升级」 | TCC 保留、SmartScreen/SAC 文案均待真机 |
| 无实时 | 19 §0、§5、§7；06 §0.2、§7 | 不做边听边译、流式 ASR、partial 发布、实时悬浮字幕；录音后排队是唯一音频路径 | §2.1 非目标、F4、P07 | 已定，无未决 |
| 链接视频不下载画面 | 19 §6.5；spec F6；`design/18` | 链接路径只取字幕轨或纯音频；画面字幕仅本地文件；采样下载画面仅作「用户显式确认」候选，未被采纳 | §2.1、F6、P11 | 若将来要处理链接烧录，B 路径需重开产品决策 |
| Cookie 处理 | 10 §一、§五、§六；06 §6.2；spec §2.5 | 只在当前任务内存读取与使用；不创建 cookie 文件/数据库副本/凭据 dump；已有 cookies.txt 只读、不复制、不缓存；不打包、不批量、不上传；不自动换浏览器 | §2.5、F6 错误动作 | cookies.txt 是否允许复制入应用目录，10 §6.3 与 spec 冲突，见 §4 |
| 字幕条时钟 | 19 §6.6；spec §2.3 | 一个墙钟负责连续显示，OCR 只在区域变化时校准；命中校准到该 cue 起点；无字时就是秒表；未命中不隐藏、按当前时钟显示；连续两条对不上提示「字幕可能不对应」；10 秒无命中标「仅按时间」 | §2.3「字幕条的时间规则」、P27 | 校准阈值的真值、长片漂移、PTS 不连续待测 |

## 4. 冲突与过期论断

> 只列「研究文件说了什么」与「`spec.md` / `research/19` 现在怎么说」，两边都给出处；不在这里替产品决定谁对。表中「备注」只说明差异性质。

| # | 研究论断（来源 + 节） | 现行说法（来源 + 节） | 备注 |
|---|---|---|---|
| 1 | 00 §8 把数据模型、模型管理器、评测集、桌面集成、打包列为「待定」 | spec §2.1、§证据与假设：旧待定列表不覆盖本次桌面范围，`design/15`–`20` 已闭合 | 00 的列表过期；后续决策在 design 分册，不在 00 |
| 2 | 00 §4 降级链写「OCR 失败 → 多模态」 | spec §2.5「不因 OCR 失败触发云视觉」；F5「不把多模态直译当作坐标替代」 | 若坚持多模态，只能本地、且不承担坐标 |
| 3 | 04 §8 推荐「路线 B：云 LLM 翻译 + 本地修复」为主 | spec §决策「默认全本地，BYOK 默认关闭」；§2.5 OCR/ASR 不上云 | 路线 B 与产品定位冲突 |
| 4 | 04 §4.4 溢出第三条为「截断 + 省略号（仅非气泡正文）」 | spec F5「不裁字蒙混通过」；Q07 截断为零 | 截断不再可接受 |
| 5 | 04 §5 把 XCF/PSD 分层导出称为「刚需」 | spec F5 只列 PNG/WebP 与 PDF 输出；§2.1 不做漫画编辑器 | 分层编辑不在首版 |
| 6 | 04 §6.2 把 BallonsTranslator 的 WYSIWYG 编辑交互当作最佳参照 | spec §2.1 非目标「不做漫画绘图编辑器」 | 参考价值保留，功能不进入 |
| 7 | 06 §0.3 平台自动字幕「默认不作为最终稿、不直接当译文源」 | spec F6：人工字幕 → 平台自动字幕 → 均无才下音频 ASR | 自动字幕被接受为第二顺位来源 |
| 8 | 06 §0.2 给出云端 ASR 兜底矩阵 | spec F2「不云端转写」；§2.5 OCR/ASR 仍本地 | 云端矩阵不再有产品路径 |
| 9 | 06 §6.3、10 §7.4 提出「分市场开关：App Store 版关下载」 | spec §决策「不商业分发」、§2.1 不做商店；macOS ad-hoc、Windows 不签名 | 前提（上架）已不存在 |
| 10 | 02 §7.2 降级链自动切到备用 provider / OpenRouter | spec §2.4 云请求前展示接收方；错误表「不静默换供应商」 | 云内自动切换需产品确认，当前不允许静默 |
| 11 | 02 §8 以 Electron `safeStorage` 为实现主体 | spec §2.5 只采用「OS 凭据库 + 只存引用」原则；壳已定为 Tauri（07/13） | 原则有效，Electron 细节不适用 |
| 12 | 07 §9.3 建议 Tauri updater + GitHub Releases 做自动更新 | 2026-12-08 起改为应用内一键更新：校验发布清单、完整备份、退出后助手替换同一安装路径；仍不注册 Tauri updater、不产出 updater artifacts | 自动更新采用，但实现不是 Tauri updater |
| 13 | 07 §0.4、§10 给出实时监听 partial 200–900ms、final 0.5–2.0s 的预算 | 19 §5.3、§7：实时移出 v1，F4 改为录制后排队 | 预算不再作为产品门限；捕获部分仍适用 |
| 14 | 09 §4.4/§5.2 用页面登录态抓图、自动接受 cookie、允许付费墙绕过扩展；§5.3 提及 nodriver | spec F3「匿名隔离的动态渲染」「不代登录，不自动接受授权」；§2.1 不绕过付费墙 | 三条都被当前边界排除 |
| 15 | 10 §6.3 建议把 cookies.txt 存到应用数据目录、权限 0600、提供清除入口 | spec §2.5：已有 cookies.txt 只读、不复制、不修改、不缓存 | 存储方式冲突，spec 更严 |
| 16 | 10 §5.3 称 macOS 上 Chrome 与 Firefox 均可作默认 | spec F6、§2.4：默认预选已安装的 Firefox，其他浏览器仅显式选择 | 默认值以 spec 为准 |
| 17 | 12 §4.2 快速档面向「实时语音」；§6.1 基准配比含「实时/划词 15」 | 19 §5.3、spec F4：无实时；F5 仍有划词 | 配比中的实时部分需替换，原文未改 |
| 18 | 13 §4.2、§8 讨论「敏感模式 8B」与切进程/新 key；§6.5 举例 abliterated 模型 | spec §2.1 非目标「不做敏感模式、无审查模型选型」；00 §8 也已定不做 | 相关段落仅作历史背景 |
| 19 | 19 §5.4 称「本地视频是否成为输入」「用户面任务队列」两个决策未闭合 | spec v1.1：F6 已含本地视频；§决策「任务单位」允许排队，P12 验收 | 19 写作时点早于 spec v1.1，结论已被采用但正文未回写 |
| 20 | 00 §5、01 §六、04 §7、05 §1 以「能否商用/随产品分发」为许可证判据 | spec §决策：个人自用、仓库与应用 private、不商业分发 | 判据前提变了；AGPL/GPL/无许可的事实仍成立，只是 v1 不触发分发场景 |

**研究之间口径不一（未裁决）**

- 检测器：03 §6 把 GPL-3.0 的 comic-text-detector 列为主选；00 §5 与 04 §7 说 GPL 只能读源码做干净室重写、应换 Apache 系。两份都未撤回。
- 评测集规模：02 §5 要求 100–300 条真实 SRT；12 §6 给 50 条为最低、100 条为推荐配比。未说明以哪个为准。
- 图形字幕轨：06 §0.3 说「图形轨只能 OCR 或走 ASR」；19 §6.1 进一步说图形轨逐张位图 OCR 比烧录便宜、应排在烧录之前。后者是细化，未回写 06。

## 5. 编号与引用缺口

- **`08`、`11` 不存在**。`12` §7.3 引「[08] §七」的 KV 预算、`13` §9 引「08 分册」的模型许可，均指向缺失文件；对应内容实际在 `13` §3.4 与 `01` §六。
- `04` §6 提到「本仓库另一调研 06-*」指图片管线，但 `06` 现为 ASR/字幕，编号已错位。
- `19` 引用的 `design/22-hardsub-ocr.md`、`tech-proposal` §3/§5/§8、`design/15` §2.12、`design/18` §流程、`design/20` §3–§4 仍是实时契约；spec 变更记录已声明这些位置需按 19 §5.4 重发后才能作为实现依据。
- spec 自身也引用 19 §6.2/§6.6/§6.7 作为 P27–P29 的依据，因此 19 的 §6 是当前唯一有效来源；其 §2–§3 的延迟与显存数字仍标 [推断]。
