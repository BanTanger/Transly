# 06 · ASR 与字幕流水线选型（faster-whisper / whisper.cpp / SenseVoice / Parakeet / large-v3-turbo）

> 调研日期 2026-12-03。标注：`[官方]` 一手文档/论文，`[源码]` 代码事实，`[实测]` 本机跑出，`[推断]` 工程判断。
> 实测环境：Apple M5 / 16GB / macOS（Darwin 25.3）；whisper-cli（Homebrew）、faster-whisper 1.2.1 + CTranslate2 4.9.1、sherpa-onnx 2.0.3。

## 0. 结论

1. 字幕任务的第一决策不是选模型，而是**判有没有可用字幕**（§0.3）：有官方/内嵌人工字幕就用，不跑 ASR。
2. 本地默认选 **Whisper large-v3-turbo**：809M 参数、约 6GB 显存、官方标称 8× 速度；生态最全（faster-whisper / whisper.cpp / WhisperKit 都支持）。中文不要用它打头阵。
3. 中文/粤语首选 **SenseVoiceSmall**（234M，MIT 许可）：AISHELL-1 CER 2.96% vs Whisper-large-v3 的 5.14%；本机 int8 CPU 实测 **73× 实时**。
4. 英文/欧语可选 **Parakeet TDT 0.6B v3**（600M，CC-BY-4.0）：LibriSpeech clean 1.93%，加载需 2GB 内存。
5. 云端只做兜底：ElevenLabs Scribe v3 / Deepgram Nova-3 / Azure Batch（§0.2）。
6. yt-dlp 能拿字幕、能下载，但**默认不打包、不内置 cookie、不做服务端下载**：违反 YouTube ToS，并直接踩 App Store 审核 5.2.3（§6.3）。

## 0.1 本地引擎推荐矩阵

| 场景 | 首选 | 备选 | 依据 |
|---|---|---|---|
| macOS Apple Silicon，默认 | whisper.cpp + turbo（Metal） | WhisperKit（CoreML/ANE）、faster-whisper（MPS） | 实测 18.0× vs 4.6×（§1.6） |
| macOS，中文内容 | SenseVoiceSmall int8（sherpa-onnx） | whisper.cpp + turbo | 中文 CER 显著更低（§2.1） |
| Windows + NVIDIA | faster-whisper（CUDA fp16 + `BatchedInferencePipeline`） | whisper.cpp（Vulkan） | 批量 8：13 分钟音频 17s / 6.1GB 显存（[官方]） |
| Windows 无独显 | whisper.cpp AVX2 + turbo，或 SenseVoice int8 | Whisper small int8 | 实测 CPU 2.9×（§1.6）；官方 CPU 表 small int8 1m42s/13min |
| 英文/欧语 | Parakeet TDT 0.6B v3（FluidAudio CoreML / NeMo） | Whisper large-v3 | LS clean 1.93%（[官方] model card） |
| 多语种长尾（>10 语种） | Whisper large-v3 / turbo | 云端 | Whisper tokenizer 定义约 100 种语言（[源码] tokenizer.py） |
| 隐私优先 / 离线 | 本地任一，模型下载即离线 | — | 数据不出端 |

**平台可用性事实**：whisper.cpp 支持 Metal、Core ML（encoder 上 ANE，官方称 >3× CPU）、Vulkan、OpenVINO（[官方] README）；sherpa-onnx 覆盖 macOS(x64/arm64)、Windows(x64/x86/arm64)、iOS、Android，且把 SenseVoice 转成 ONNX（[官方] 文档）；WhisperKit / FluidAudio 只做 Apple 平台（[官方] README）。

## 0.2 云端矩阵

价格均为 2026-12-03 官网/官方价格 API 抓取值，按分钟折算。质量列来自 OpenAI 官方发布的 FLEURS 评测（各家同一口径，OpenAI 自评，存在主场偏差）。

| 服务 | 价格 | FLEURS en WER | FLEURS cmn WER | 备注 |
|---|---|---|---|---|
| ElevenLabs Scribe v3 | $0.20/hr（≈$0.0033/min） | 3.95%（v1） | 6.33%（v1） | 90+ 语种，含 diarization |
| AssemblyAI STT-3.7 | $0.21/hr | — | — | 32 语种、code switching；Universal-2 $0.15/hr |
| Deepgram Nova-3 | $0.0048/min 单语（原价 $0.0077）；多语 $0.0058 | 5.08%（nova-2） | 无有效数值 | 60+ 语种，流式强 |
| Azure Speech S1 | 实时 $1.00/hr；Batch $0.18/hr | — | — | 官方 Retail Prices API 取值 |
| OpenAI gpt-4o-transcribe | 未核实（官网价格页为 JS 渲染，本次抓取失败） | 2.46% | 7.03% | 质量第一梯队，价格需发布前复核 |

> 说明：上表 WER 出自 OpenAI 2025-03 发布页内嵌评测数据（whisper-large-v3 在同表为 en 4.07% / cmn 7.82%）。给出中文数值的模型里 Scribe v1 的 6.33% 最低；其余（gpt-4o-transcribe 7.03%、gpt-4o-mini-transcribe 7.71%、whisper-large-v3 7.82%）都是 OpenAI 自家模型，属自评口径。

## 0.3 字幕优先判定（先于任何 ASR）

1. **容器内嵌字幕轨**：`ffprobe -select_streams s` 能看到 `codec_type=subtitle`。文本轨（subrip/ass/mov_text/webvtt）直接提取，零成本；图形轨（PGS/VobSub/dvd_subtitle）只能 OCR 或走 ASR。
2. **同名外挂字幕**（`.srt/.ass/.vtt`）优先于内嵌，用户可能已校对。
3. **平台官方人工字幕**：质量最高，但下载受 ToS 约束（§6.3），只对用户显式提供的链接做单条处理。
4. **平台自动字幕**：默认**不作为最终稿**。特征是无标点、40–80 字符长行、时间均匀；可作为 ASR 的 `initial_prompt` 或对照，不直接当译文源。
5. 以上都没有 → ASR。

判定实现建议：人工字幕的启发式（有句末标点、CPS ≤ 限值、cue 数/分钟合理、无重叠）与自动字幕（无标点、cue 时长方差极小）可用规则打标；打不准时把两版都给用户选，别静默赌。

## 1. 五个引擎的事实底牌

### 1.1 Whisper large-v3 / large-v3-turbo

- 官方模型表：`large` 1550M / ~10GB 显存 / 1×；`turbo` 809M / ~6GB / ~8×；`small` 244M / ~2GB / ~4×（A100、英文语音测得，[官方] openai/whisper README）。
- turbo 是 large-v3 剪枝后微调：**解码层 32 → 4**，速度大增、质量小幅下降；**未用翻译数据训练**，`--task translate` 不可用，会原样返回原语言（[官方] model card + README）。
- 官方维护者原话：turbo 跨语种接近 large-v2，但在泰语、粤语上退化更明显（[官方] openai/whisper discussion #2363）。
- 许可：权重 MIT（[官方] model card）。

### 1.2 faster-whisper（CTranslate2）

- 同精度下比 openai/whisper 快至多 4×，CPU/GPU 都支持 int8（[官方] README）。
- 关键能力：`BatchedInferencePipeline`（批量解码，官方示例直接写 `WhisperModel("turbo")`）、`word_timestamps=True`（cross-attention + DTW）、内置 Silero VAD（`vad_filter=True`，批量模式默认开）。
- 官方基准（13 分钟音频，RTX 3070 Ti 8GB）：large-v2 fp16 beam5 1m03s / 4525MB；fp16 batch8 **17s / 6090MB**；int8 59s / 2926MB；int8 batch8 16s / 4500MB。CPU（i7-12700K，8 线程）：small int8 1m42s / 1477MB，batch8 int8 51s。
- 依赖：CUDA 12 + cuDNN 9；FFmpeg 不需要（PyAV 自带解码）。

### 1.3 whisper.cpp（ggml）

- 纯 C/C++，模型 GGUF 化；Apple 端 Metal + Core ML（encoder 走 ANE，官方称比纯 CPU 快 3× 以上）、Windows/Linux Vulkan、OpenVINO。
- 内置 VAD：`--vad -vm ggml-silero-v6.2.0.bin`（[官方] README §VAD）。
- 模型体积：`ggml-large-v3-turbo.bin` 实测 **1.62GB**（下载自 HF `ggerganov/whisper.cpp`）。
- 适合做**桌面端内嵌引擎**：单二进制、无 Python 运行时、许可证 MIT。

### 1.4 SenseVoiceSmall / Fun-ASR（阿里 Tongyi）

- SenseVoiceSmall：234M、非自回归、支持 zh/yue/en/ja/ko，附带情感与音频事件标签（[官方] 论文 arXiv 2407.04051）。
- 速度（A800、batch 1、含 VAD；编码器-解码器模型 beam5）：SenseVoice-S RTF 0.007，10s 音频延迟 70ms；Whisper-large-v3 为 RTF 0.111 / 1281ms（[官方] 论文 Table 7）。
- 质量（CER/WER %，[官方] 论文 Table 6）：AISHELL-1 2.96（Whisper-L-v3 5.14）；WenetSpeech test_meeting 7.44（18.87）；test_net 7.84（10.48）；CommonVoice yue 7.09（10.41）；zh-CN 10.78（12.55）；LibriSpeech clean 3.15（1.82，英文弱于 Whisper）。
- 许可：代码/权重 MIT（仓库 LICENSE）。ONNX int8 实测 239MB。
- Fun-ASR-Nano-2512：800M，Apache-2.0，zh/en/ja + 7 大方言 + 26 口音；AISHELL-1 1.80、WenetSpeech meeting 6.60、net 6.01（[官方] README，Whisper-L-v3 同表 4.72/18.39/11.89）；RTFx PyTorch 21×、vLLM 340×。ModelScope checkpoint 原生带 CTC 字符时间戳，HF 版本暂不带（[官方] README 明确写出该差异）。
- 注意：同一 Whisper-L-v3 在 SenseVoice 论文与 Fun-ASR 表的数值不完全一致（如 AISHELL-1 5.14 vs 4.72），源于评测脚本/文本归一化差异；只做同表内比较，不要跨表混用。

### 1.5 Parakeet TDT（NVIDIA）

- `parakeet-tdt-0.6b-v3`：600M，25 种欧洲语言（自动语种识别），NeMo 2.4 推理，加载需 ≥2GB 内存（[官方] HF model card）。
- 质量：LibriSpeech clean 1.93%、TED-LIUM v3 2.75%、SPGI 3.97%、GigaSpeech 9.59%、Earnings-22 11.42%、AMI 11.31%；25 语种 FLEURS 均值约 11.97%（对 card 中 25 个 FLEURS 值取平均，本人计算）。
- **没有中文**。这是选择它做英文/欧语专用通道、而非通用默认的根本原因。
- 时间戳：TDT 在解码时输出 token 级时间戳，HF 处理器直接返回 `decoded_timestamps`（[官方] model card 示例代码）。
- 许可 CC-BY-4.0（需署名）。
- 独立榜单对照（HF Open ASR Leaderboard，英文 8 数据集均值）：Whisper-large-v3 7.70% @7.45×；Parakeet-TDT-1.1B 6.95% @1.7×；Canary-1B 6.67% @9.8×（[官方] 数据集 `reach-vb/open-asr-leaderboard-evals-all`）。

### 1.6 本机实测（吞吐，不是质量）

同一段 110s 音频（11s JFK 样本循环 10 次；英文，仅测速度），Apple M5 / 16GB；SenseVoice 行改用 56s 中文音频（5.6s 样本循环 10 次）。

| 引擎 / 配置 | 音频耗时 | 实时倍率 |
|---|---|---|
| whisper.cpp turbo，Metal，beam1 | 6.10s | **18.0×** |
| whisper.cpp turbo，Metal，beam5 | 6.66s | 16.5× |
| whisper.cpp turbo，`-ng` 纯 CPU，8 线程，beam1 | 37.87s | 2.9× |
| faster-whisper turbo，MPS float16，beam1 | 24.08s | 4.6× |
| faster-whisper turbo，MPS float32，beam1 | 34.88s | 3.2× |
| faster-whisper turbo，CPU int8，8 线程，beam1 | 43.08s | 2.6× |
| SenseVoiceSmall int8，CPU，8 线程（56s 中文音频） | 0.76s | **73×** |

结论：
- 每个配置只跑一次，未取中位数，也未做 profile；run-to-run 波动预期 ±5–10%，把 18× 当量级看，不要当精确值。编码器在 Metal 下占大头是经验判断，本次未验证。
- Apple 端 whisper.cpp(Metal) 比 faster-whisper(MPS) 快约 4×：桌面端别默认上 Python 运行时。
- CPU-only Windows 笔记本上，turbo 只有 ~2.9×，一部 45 分钟剧集约 15 分钟；这就是必须有低配降级路径（small / SenseVoice）的原因。
- SenseVoice 的 73× 是"非自回归 + int8"的真实红利，中文场景没有理由用 Whisper 跑全片。
- 模型加载：whisper.cpp 加载 + 1s 音频端到端 1.06s；faster-whisper MPS 缓存命中加载 2.65s。首次下载 1.6GB 不计入上表。

## 2. 质量：按语言拆开看

### 2.1 中文 / 粤语（决定产品基本盘）

| 数据集（CER/WER %） | Whisper-S | Whisper-L-v3 | SenseVoice-S | SenseVoice-L | Paraformer-zh |
|---|---|---|---|---|---|
| AISHELL-1 | 10.04 | 5.14 | **2.96** | 2.09 | 1.95 |
| AISHELL-2 test_ios | 8.78 | 4.96 | 3.80 | 3.04 | 2.85 |
| WenetSpeech meeting | 25.62 | 18.87 | 7.44 | 6.73 | 6.97 |
| WenetSpeech net | 16.66 | 10.48 | 7.84 | 6.01 | 6.74 |
| CommonVoice zh-CN | 19.60 | 12.55 | 10.78 | 7.68 | 10.30 |
| CommonVoice yue | 38.97 | 10.41 | **7.09** | 6.78 | — |

（[官方] SenseVoice 论文 Table 6。注：该表是 2024 年数据，但方向性结论与 Fun-ASR 2025 表一致：中文场景 Whisper 系明显落后。）

中文工程结论：
- 普通话影视对白：SenseVoice 或 Fun-ASR-Nano；Whisper turbo 只在"需要近百语种统一模型"时才用。
- 粤语：SenseVoice（7.09）远好于 Whisper（10.41），且 Whisper turbo 对粤语退化更明显（官方原话）。
- 方言/口音重的内容：Fun-ASR-Nano（方言集 WER 28.18 vs Whisper 66.14，[官方] README 行业表）。
- 不要被"Whisper 是 SOTA"的旧印象绑定：那是对英文与多语种覆盖，不是中文 CER。

### 2.2 英文 / 欧语

- 短音频干净英文：Parakeet 0.6B v3 1.93%（LS clean）≈ Whisper large-v3 1.82%（同集）。差距在噪声/口音/会议场景拉开（GigaSpeech 9.59 vs Whisper 维度的更高值）。
- 长音频与会议：Parakeet v3 的 AMI 11.31 说明它对重叠语音并不神奇，别把它当万能。
- 若产品只做中英：模型组合应为 SenseVoice（中）+ Parakeet 或 turbo（英），而不是一个 Whisper 打天下。

### 2.3 字幕场景特有的错误画像（比 WER 更重要）

- **静音/纯音乐段幻觉**：Whisper 会在无人声处生成"谢谢观看""字幕由…提供"之类；VAD 是必需项，不是优化项（WhisperX 明确把 VAD 作为降幻觉手段，[官方]）。
- **重复循环**：长静音或低信噪比触发同一句反复输出；faster-whisper 提供 `condition_on_previous_text=False`、`hallucination_silence_threshold` 两个止血阀（参数存在于 [源码] transcribe.py）。
- **数字/专名**：中文 ITN 差异会让"9 点"变"九点"；SenseVoice 有 `use_itn` 开关（[官方]）。
- **中英混说**：Whisper 系 token 语言切换偶发整段翻转；SenseVoice 按句识别 zh/yue/en/ja/ko 五种语言，句内频繁混说仍是弱点。
- **标点**：Whisper 与 SenseVoice 自带标点；Parakeet v3 也含标点与大小写（[官方] model card "Punctuations and Capitalizations included"）。字幕必须有标点，否则断句与 CPS 计算全废。

## 3. 速度、显存与内存

| 引擎 | 参数 | 磁盘 | 运行时内存/显存 | 备注 |
|---|---|---|---|---|
| Whisper large-v3 | 1550M | ~3GB | ~10GB（官方表） | 最稳质量，最重 |
| Whisper large-v3-turbo | 809M | 1.62GB（ggml）/1.62GB（CT2） | ~6GB | 8× 速度 |
| faster-whisper large-v2 int8 | 1550M | ~1.5GB（CT2 int8，[推断]） | 2.9GB 显存（beam5） | 官方基准 |
| SenseVoiceSmall | 234M | 239MB（ONNX int8） | <1GB | CPU 友好 |
| Fun-ASR-Nano | 800M | ~1.6GB（fp16，[推断]） | 视框架 | 中文/方言最强 |
| Parakeet TDT 0.6B v3 | 600M | 445MB（CoreML encoder） | ≥2GB | 25 欧语 |

工程含义：
- **8GB 内存的 Windows 笔记本**：只能跑 SenseVoice int8 / Whisper small；turbo 会 swap。
- **显存 4GB 的老 NVIDIA**：faster-whisper int8 beam5（2.9GB）可行，fp16 batch8（6.1GB）不可行。
- 量化收益明确：int8 显存约为 fp16 的 2/3，官方对 int8 只承诺"效率可进一步提升"，质量损失需按语种实测（[官方] README）。
- 长视频内存不随片长增长（30s 窗口流式），但**输出缓存**要自己控：2 小时片子约 3–5 万 token 文本。

## 4. VAD

### 4.1 为什么必须

VAD 在字幕流水线里承担四件事：切段（长音频分块）、去静音（省算力）、压幻觉（Whisper 在静音上编造）、给 cue 边界一个与文本无关的锚。

### 4.2 Silero VAD 的实际参数

- 许可证 MIT（仓库 LICENSE 已核实），16kHz 输入，ONNX/torch 两版，faster-whisper 与 whisper.cpp 都内置。
- faster-whisper 默认值（[源码] `faster_whisper/vad.py`）：`threshold=0.5`、`min_silence_duration_ms=2000`、`speech_pad_ms=400`、`min_speech_duration_ms=0`。
- **两个默认值陷阱**：
  1. `min_silence_duration_ms=2000` 是为"整片转写"设计的；做字幕会把 1.5s 的停顿并进同一 cue，导致单条字幕过长。字幕场景建议 300–500ms。
  2. `speech_pad_ms=400` 会把 cue 端点上下一各扩 0.4s，相邻 cue 直接重叠。字幕场景建议 100–200ms，并在输出前做重叠裁剪。
- whisper.cpp 的 VAD 走 `--vad -vm <ggml-silero>`，参数少，适合桌面端"够用就好"。

### 4.3 与字幕切分的关系

VAD 边界 ≠ 字幕边界。VAD 只回答"这里有没有人声"，字幕还要回答"这句话多长、读得完吗"。正确顺序：VAD 切块 → ASR 出句 → 按标点/停顿二次切分 → CPS 校验。

反例：拿 VAD 段直接当 cue，会得到 0.4s 的"嗯"和 9s 的长句并存。

## 5. 时间戳与词级对齐

### 5.1 各家时间戳从哪里来

| 引擎 | 原始时间戳 | 粒度 | 坑 |
|---|---|---|---|
| Whisper 系 | 每 30s 窗口内的 timestamp token | 20ms/token（[源码] audio.py：`TOKENS_PER_SECOND=50`） | 段级时间戳可偏数秒（WhisperX 明说 "can be inaccurate by several seconds"） |
| faster-whisper 词级 | cross-attention + DTW | 词/字 | 中文按 token（常是字/词混合），需再按标点归并 |
| whisper.cpp | token 时间戳，`-ml` 控制切分 | token | `--output-json-full` 才带 token 明细 |
| SenseVoice | sherpa-onnx 输出 token 时间戳（[源码] `offline-recognizer-sense-voice-impl.h`） | token | FunASR 官方 pipeline 里通常用 VAD 段作边界 |
| Fun-ASR-Nano | CTC 字符时间戳，仅 ModelScope checkpoint（[官方] README） | 字符 | HF 旧权重没有，会 fail closed 不返回时间戳 |
| Parakeet TDT | 解码时 TDT duration 输出 | token（帧级，约 80ms 量化，[推断]） | 标点已含（官方 card），时间戳按帧量化 |

### 5.2 用哪个做 cue 边界

推荐策略（[推断]，但每条都有上面的证据支撑）：

1. **cue 起止**用 VAD 语音段 + 句末标点，不用 Whisper 段级时间戳直接当边界。
2. **cue 内部拆分**（一句话太长要拆两屏）用词级/字级时间戳做锚点，拆分点必须落在词边界与标点处。
3. **对齐校验**：把词时间戳与 ASR 文本做一次单调性检查（start 递增、end ≥ start），异常段落回退到按字数比例分配。实测 faster-whisper 的 `word_timestamps=True` 在 110s 重复语音上给出 0.00–0.52s 的合理切分（首词 " And"），没有跳变。
4. **已知文本强制对齐**（用户提供台词/字幕稿、只缺时间）用 WhisperX（wav2vec2 音素对齐，70× 实时、<8GB 显存）或 MFA；中文音素对齐模型覆盖弱于英文，需单独验证。

### 5.3 字幕场景的硬规则

- 时间戳单调、不重叠、不留 <0.2s 的碎片 cue（间隙 ≥80ms 即可）。
- 不允许"用词级时间戳把一句话拆成 0.5s 一屏"：拆分同时受 CPS 与最小 0.83s 约束（§7.2）。
- 音乐/掌声段的时间戳不可信：ASR 文本若落在非 VAD 语音段内，直接丢弃该 cue。

## 6. yt-dlp：能力、参数、平台与合规

### 6.1 字幕提取

- 选项（[官方] README §Subtitle Options）：`--write-subs`（人工字幕）、`--write-auto-subs`（自动字幕）、`--list-subs`、`--sub-langs "zh-Hans,en.*"`（支持正则与排除）、`--sub-format`、`--convert-subs srt`。
- YouTube 抽出的原始格式集合为 `json3 / srv1 / srv2 / srv3 / ttml / srt / vtt`（[源码] `_video.py`：`_SUBTITLE_FORMATS`）。
- **要词级时间就留 `json3`**：YouTube 的 json3 带每词 offset；转成 srt 会丢掉词级信息。建议 `--sub-format "json3/srv3/vtt/best"`，再用自家转换器出 srt。
- 自动字幕与人工字幕同名不同质：`--list-subs` 会标注 automatic，产品侧应把"自动字幕"标成低置信来源（§0.3）。

### 6.2 cookie、PO token、限流

- cookie：`--cookies-from-browser chrome|firefox|safari`，或 `--cookies cookies.txt`（Netscape 格式，首行必须是 `# Netscape HTTP Cookie File`，换行符需匹配系统，否则 400）（[官方] FAQ）。
- 风险：导出的是**全站 cookie**；FAQ 原文提醒该文件不能落入他人之手。产品里绝不能把 cookie 上传到服务器，也不应持久化明文。
- PO token：YouTube 对部分播放/字幕请求要求 Proof of Origin，yt-dlp 支持 `po_token` 的 `gvs/player/subs` 三种 context（[官方] README Extractor Options）；字幕请求也可能需要 `subs` context 的 token。
- 限流：`--sleep-requests`、`--sleep-interval/--max-sleep-interval`、`--limit-rate`、`--throttled-rate`、`--retry-sleep` 是官方给的礼貌参数；YouTube 对单次 http chunk >10MB 的请求直接限速（[官方] FAQ 原话）。
- 429/403：属于 IP 级软封，FAQ 的解法是浏览器过 CAPTCHA 后带同 IP、同 UA 的 cookie；这意味着**服务端批量下载会很快被封**，这是产品架构约束，不是参数问题。

### 6.3 合规与产品边界（高优先级）

- YouTube ToS 禁止未经授权的下载/复制，官方唯一合法的离线观看入口是 Premium 客户端内的下载功能（[官方] support.google.com/youtube/answer/11977233）。ToS 原文抓取在本网络环境被阻断（youtube.com 不可达），引用前需法务复核条款原文。
- 绕过签名/PO token 属于规避技术保护措施，落在 17 U.S.C. §1201 反规避条款射程内（[官方] law.cornell.edu/uscode/text/17/1201）；欧盟成员国私有复制例外不覆盖"规避保护措施"。
- Apple 审核明确：`5.2.3 Audio/Video Downloading`——应用不得在未获来源明确授权的情况下提供保存/转换/下载第三方媒体（点名 YouTube、SoundCloud、Vimeo），且"流式播放也可能违反使用条款"（[官方] App Store Review Guidelines）。这条足以让带下载器的 macOS App 被拒。
- 可执行的产品边界（[推断]，建议写进 ADR）：
  1. 主路径是**用户本地文件**（拖拽/打开），下载器不是默认能力。
  2. URL 导入只在用户显式粘贴链接、且使用用户自有 cookie 时触发，客户端本地执行，不经我方服务器。
  3. 不打包 cookie、不做批量队列、不做"下载整个频道"。
  4. 分市场开关（App Store 版本关闭下载；官网版按法务结论决定）。
  5. 字幕优先：能从用户本地视频里抽内嵌字幕，就不联网。

## 7. SRT 时间轴保真与译后断句重排

### 7.1 SRT 的硬事实

- 时间码 `HH:MM:SS,mmm`，逗号分隔毫秒，序号从 1 递增，空行分隔条目；SRT 没有正式规范，是事实标准（Wikipedia SubRip 条目）。
- 播放器普遍容忍重叠与乱序，但**我们的输出不允许**：上游容忍不等于下游正确。
- SRT 无样式。需要字体/位置/双语排版时应输出 ASS；字幕翻译产品默认 SRT 足够。

### 7.2 不可破坏的时间约束

以 Netflix 交付规范为参照（专业字幕标准，消费级播放器可略放宽，但不要放宽 CPS）：

| 约束 | 值 | 来源 |
|---|---|---|
| 单条最短时长 | 5/6 s ≈ 0.83s | Netflix General Requirements |
| 单条最长时长 | 7s | 同上 |
| 最多行数 | 2 行，通常 1 行 | 同上 |
| 英文每行字符 | ≤42 | Netflix English (US) TTSG |
| 英文阅读速度 | ≤20 CPS（儿童 17） | 同上 |
| 简体中文每行字符 | ≤16 | Netflix Simplified Chinese TTSG |
| 简体中文阅读速度 | ≤9 CPS（儿童 7） | 同上 |

推论（[推断]）：
- 中文 9 CPS 意味着 2 秒的 cue 最多 18 字；英译中通常变短，中译英通常变长 1.5–2.5 倍，**中译英是最容易爆 CPS 的方向**。
- 一条 42 字符的英文行按 20 CPS 需要 2.1 秒；若源 cue 只有 1.2 秒，只能删减信息，不能硬塞。

### 7.3 译后重排算法（六步，[推断] 设计建议）

数值约束来自 §7.2 的官方规范；步骤本身是工程提案，需用 §9 的指标验收。

1. **归一化**：按 start 排序；裁剪重叠（前一条 end = min(end, 下一条 start − 80ms)）；丢弃 <0.2s 的碎片；合并同说话人且间隔 <200ms 的片段。
2. **成句**：用标点 + 停顿（>0.6s）把 ASR 片段还原成句子。翻译必须以句为单位，逐 cue 翻译会丢上下文、代词指代全错。
3. **句级翻译**：带上下文窗口（前后各 1–2 句）+ 术语表；要求输出纯文本，不带时间。
4. **重新切分**：按目标语言 CPS/行长上限切成 N 段；切分点优先级：句末标点 > 逗号/分号 > 连词（and/but/because/that）> 介词短语边界；禁止切在"冠词+名词""动词+宾语""数字+单位""人名中间"。
5. **时间分配**：在源句时间跨度内按各段源语言词数（或字数）比例分配时长；每段再套 §7.2 的 min/max；不足最短时长的，只能向后吞并静音，不得压到下一段语音上。
6. **QA 闸门**：CPS 超限 → 交给 LLM 做"压缩改写"（删语气词、合并从句、保留信息点），而不是加速阅读；压缩后仍超限 → 允许延长至 7s 或拆成两条，但必须保持时间单调。

### 7.4 断行规则

- 英文（Netflix General 的断行顺序）：优先在标点后断；其次在连词前；再次在介词前；不要把冠词与名词、形容词与名词拆开；不产生只有 1 个词的孤行。
- 中文：每行 ≤16 字，两行时下重上轻（pyramid）；禁则处理——句号/逗号/顿号/问号/感叹号不得出现在行首，左引号/左括号不得出现在行尾；不拆词（用词典或分词器校验）；数字、年份、单位不拆行。
- 双语字幕：两行分别是源/目标时，两条各自的 CPS 预算减半；建议默认单语，双语作为高级选项。
- 中译英断行时不要按源中文的断点照搬，必须在英文语法边界重新断。

### 7.5 工程细节

- 编码：UTF-8 无 BOM；Windows 老播放器可能按 GBK 解码导致乱码，作为已知问题记录，不做自动转码。
- 时间保留毫秒；只有"烧录/压制"场景才吸附到帧格（24/25/30fps），软字幕吸附反而引入抖动。
- 参考实现：`pysubs2`（读写 SRT/ASS）、`ffmpeg -map 0:s:0`（抽内嵌轨）、`ffprobe`（判字幕轨类型）。
- 输出前做一次"总时长漂移"校验：首条 start 与末条 end 应落在源音频 ±1s 内。

## 8. 风险

1. **合规风险最高**：下载器 + App Store 5.2.3 + YouTube ToS + DMCA 1201。这是最可能导致产品被拒/下架的风险，优先于技术选型。
2. **模型许可证**：Parakeet CC-BY-4.0 要求署名；Whisper/SenseVoice/whisper.cpp/faster-whisper/WhisperKit 为 MIT，FluidAudio/Fun-ASR 为 Apache-2.0，yt-dlp 为公有领域，Silero VAD 为 MIT（逐个核实过 LICENSE）。
3. **供应链**：faster-whisper 的 turbo CT2 权重来自社区转换（`deepdml/...`）；生产应自己用 `ct2-transformers-converter` 从官方 OpenAI 权重转换，并锁定哈希。
4. **中文质量波动**：影视对白有 BGM、混响、方言，论文 CER 在真实剧集上会明显变差；必须以剧集样本复测。
5. **turbo 的边界**：不能做 translate、粤语退化；别把"官方默认模型"当成"所有语言最优"。
6. **yt-dlp 时效性**：YouTube 的 client/PO token 策略几乎每月变，任何内置方案都需要持续发版；这也是不做服务端下载的另一理由。
7. **VAD 默认值**：faster-whisper 的 2s/400ms 默认值会直接产出不可用的字幕时间轴，必须覆盖。

## 9. 待真机复测清单

- [ ] Windows x64 无独显（8GB/16GB 内存）跑 whisper.cpp turbo 与 SenseVoice int8 的真实耗时（本机只有 Apple Silicon 数据）。
- [ ] Windows + RTX 3060 6GB 跑 faster-whisper fp16 batch8 是否 OOM（官方基准是 8GB 卡 6.1GB 占用）。
- [ ] Intel Mac（若仍支持）上的 Metal/CPU 表现。
- [ ] 中文剧集（含 BGM、多人重叠）上 SenseVoice vs Fun-ASR vs Whisper turbo 的人工可读性评分，而不只是 CER。
- [ ] 2 小时影片的端到端内存曲线与字幕总漂移。
- [ ] 字幕重排前后 CPS 超限率、平均每条字数、用户可读性主观分。
- [ ] `json3` 词级时间戳与自家字幕边界的偏差分布（P50/P95）。
- [ ] yt-dlp 在 Windows 上 `--cookies-from-browser chrome` 的 DPAPI 兼容性，以及 Chrome 127+ App-Bound Encryption 的影响。
- [ ] App Store 审核对"URL 导入"功能的实际判定（提交前做法务与审核预沟通）。

## 10. 来源

- openai/whisper README（模型表、turbo 说明）https://github.com/openai/whisper
- Whisper large-v3-turbo model card https://huggingface.co/openai/whisper-large-v3-turbo
- openai/whisper discussion #2363（turbo 发布说明）https://github.com/openai/whisper/discussions/2363
- openai/whisper `whisper/audio.py`（20ms token）https://github.com/openai/whisper/blob/main/whisper/audio.py
- SYSTRAN/faster-whisper README（基准、VAD、批量）https://github.com/SYSTRAN/faster-whisper
- faster-whisper `vad.py` 默认参数 https://github.com/SYSTRAN/faster-whisper/blob/master/faster_whisper/vad.py
- ggml-org/whisper.cpp README（Metal/CoreML/Vulkan/VAD）https://github.com/ggml-org/whisper.cpp
- WhisperX README（70×、对齐、时间戳偏差）https://github.com/m-bain/whisperX
- WhisperKit 论文（0.46s 延迟、2.2% WER）https://arxiv.org/abs/2507.10860
- FluidAudio README / ParakeetUltra.md（ANE 倍率、WER）https://github.com/FluidInference/FluidAudio
- SenseVoice 论文 Table 6/7 https://arxiv.org/abs/2407.04051
- SenseVoice 仓库 https://github.com/FunAudioLLM/SenseVoice
- Fun-ASR README（模型表、行业集）https://github.com/QwenAudio/Fun-ASR
- Parakeet TDT 0.6B v3 model card https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3
- HF Open ASR Leaderboard 结果数据 https://huggingface.co/datasets/reach-vb/open-asr-leaderboard-evals-all
- sherpa-onnx SenseVoice 文档与 C API https://k2-fsa.github.io/sherpa/onnx/sense-voice/index.html
- sherpa-onnx 结果结构（token 时间戳）https://github.com/k2-fsa/sherpa-onnx/blob/master/sherpa-onnx/c-api/c-api.h
- sherpa-onnx SenseVoice 时间戳实现 https://github.com/k2-fsa/sherpa-onnx/blob/master/sherpa-onnx/csrc/offline-recognizer-sense-voice-impl.h
- faster-whisper 解码参数（`vad_filter`/`word_timestamps`/`hallucination_silence_threshold`）https://github.com/SYSTRAN/faster-whisper/blob/master/faster_whisper/transcribe.py
- Silero VAD 仓库与 LICENSE https://github.com/snakers4/silero-vad
- yt-dlp README（字幕/网络/提取器参数）https://github.com/yt-dlp/yt-dlp
- yt-dlp FAQ（cookie、429/403、10MB 限速）https://github.com/yt-dlp/yt-dlp/wiki/FAQ
- yt-dlp `_video.py` 字幕格式表 https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/youtube/_video.py
- YouTube Premium 下载帮助（官方离线入口）https://support.google.com/youtube/answer/11977233
- Netflix Timed Text Style Guide: General / English (US) / Simplified Chinese
  - https://partnerhelp.netflixstudios.com/hc/en-us/articles/215758617
  - https://partnerhelp.netflixstudios.com/hc/en-us/articles/217350977
  - https://partnerhelp.netflixstudios.com/hc/en-us/articles/215986007
- Apple App Store Review Guidelines 5.2.3 https://developer.apple.com/app-store/review/guidelines/
- 17 U.S.C. §1201 https://www.law.cornell.edu/uscode/text/17/1201
- SubRip 格式（Wikipedia）https://en.wikipedia.org/wiki/SubRip
- OpenAI 音频模型发布页（FLEURS 评测数据）https://openai.com/index/introducing-our-next-generation-audio-models/
- Deepgram 定价 https://deepgram.com/pricing
- AssemblyAI 定价 https://www.assemblyai.com/pricing
- ElevenLabs 定价 https://elevenlabs.io/pricing/api
- Azure Retail Prices API（Speech S1）https://prices.azure.com/api/retail/prices
