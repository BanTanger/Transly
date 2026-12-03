# 本地翻译模型选型调研（日中 / 英中 / 西中及反向）

> 面向 Transly 桌面翻译工具的技术选型。目标语言对：日↔中、英↔中、西↔中（双向）。
> 目标硬件：RTX 4060 8GB、RX 7650 GRE 8GB、CPU-only + 16–32GB 内存。
> 标注等级：`[官方]` = 官方模型卡/论文/许可证原文；`[推断]` = 由参数量×量化位宽推算或社区经验值；`[实测]` = 本机验证（当前阶段无，见"需真机复测项"）。

---

## 一、结论先行

1. **通用 LLM 派（首选）**：Qwen3-8B 是唯一同时满足「许可证干净（Apache-2.0）+ 覆盖日/英/西/中 + 32K 原生上下文 + llama.cpp/Ollama/LM Studio/vLLM 全生态支持」的模型，且 8B Q4 只占 ~5GB，8GB 显存轻松容纳。`[官方]` 参数与许可证、`[推断]` 显存。
2. **专用翻译派（质量更高但有许可证代价）**：Hunyuan-MT-7B（WMT25 30/31 项第一，含粤语/繁体）与 Seed-X-7B（7B 内翻译 SOTA，对齐 GPT-4/Gemini-2.5）在纯翻译质量上胜过通用 LLM，但许可证均有地域/用途限制（见 §六），商业化需法务复核。`[官方]`
3. **Tower 直接排除**：TowerInstruct 只有 10 种语言且**不含日语**，无法覆盖日↔中；许可证 CC-BY-NC 非商用。`[官方]`
4. **ALMA/X-ALMA 归为遗产**：13B 规模偏大（8GB 显存 Q4 也几乎放不下），且基于 LLaMA-2 底座（社区许可证限制），已被 Tower/Hunyuan-MT/Seed-X 取代。`[官方]` 规模与底座、`[推断]` 替代判断。
5. **编码器-解码器派（NLLB/MADLAD/Opus-MT）只做 CPU 降级档**：上下文 512–1024 token，无法整段处理 SRT 长文本；但 MADLAD-3B（Apache-2.0）与 NLLB-3.3B 经 CTranslate2 int8 在 CPU 上速度远快于 LLM 解码，适合"极致低配 + 分段翻译"。`[官方]` 上下文与许可证。
6. **AMD 卡**：RX 7650 GRE（RDNA3/gfx1102）走 llama.cpp Vulkan 后端最省心（跨平台、免 ROCm 装机），性能约为同档 NVIDIA CUDA 的 60–80% `[推断]`；Linux 下可试 ROCm 但 gfx1102 支持有风险。

**三档硬件选型（首选 / 备选）**

| 硬件档 | 首选 | 备选 |
|---|---|---|
| RTX 4060 8GB | Qwen3-8B Q4_K_M（CUDA） | Hunyuan-MT-7B Q4_K_M（翻译质量优先） |
| RX 7650 GRE 8GB | Qwen3-8B Q4_K_M（Vulkan） | Qwen3-4B Q8_0（若 8B 在 Vulkan 下太慢） |
| CPU-only 16–32GB | Qwen3-4B Q4_K_M（质量） | MADLAD-400-3B-MT int8（速度，Apache-2.0） |

---

## 二、候选模型逐项对比

| 模型 | 参数量 | 架构 | 语言覆盖 | 上下文 | 许可证 | 对日/英/西/中覆盖 |
|---|---|---|---|---|---|---|
| **Qwen3-4B** `[官方]` | 4.0B（非嵌入 3.6B） | Dense causal（36 层，GQA 32/8） | 100+ 语言 | 32K 原生，YaRN 至 128K | Apache-2.0 | ✓ 全 |
| **Qwen3-8B** `[官方]` | 8.2B（非嵌入 6.95B） | Dense causal（36 层，GQA 32/8） | 100+ 语言 | 32K 原生，YaRN 至 128K | Apache-2.0 | ✓ 全 |
| **Hunyuan-MT-7B** `[官方]` | ~7B | Dense causal（Qwen2 系） | 33 语言（含 yue 粤语、zh-Hant 繁体） | 32K `[推断]` | Tencent Hunyuan Community（地域限制） | ✓ 全 |
| **Seed-X-7B** `[官方]` | 7B | Mistral 系 causal | 28 语言 | 32K `[推断]` | OpenMDW（ByteDance） | ✓ 全 |
| **TowerInstruct-7B-v0.2** `[官方]` | ~6.7B | Llama-2 系 causal | **10 语言（无日语）** | 2048（训练）/4K（底座） | CC-BY-NC-4.0 | ✗ 缺日 |
| **ALMA-13B** `[官方]` | 13B | Llama-2 系 causal | en↔{de,cs,is,zh,ru}（10 对） | 4K `[推断]` | 权重 MIT，底座 LLaMA-2 | ✗ 缺日/西 |
| **X-ALMA-13B** `[官方]` | 13B | Llama-2 系 causal | 50 语言 | 4K `[推断]` | 权重 MIT，底座 LLaMA-2 | ✓ 全 |
| **NLLB-200-3.3B** `[官方]` | 3.3B（另有 600M/1.3B/54B） | Encoder-decoder（M2M100 系） | 200 语言 | **512 token** | CC-BY-NC-4.0 | ✓ 全 |
| **MADLAD-400-3B-MT** `[官方]` | 3B（另有 7B/10B/8B） | Encoder-decoder（T5，32 层，d_model 1024） | 419 语言 | 512（训练）/1024（config） | Apache-2.0 | ✓ 全 |
| **Opus-MT** `[官方]` | ~74M–300M（按语言对） | Encoder-decoder（Marian） | 单对模型 | ~512 token | 多为 Apache-2.0/MIT | 部分（见下） |
| **Gemma 3 4B-IT** `[官方]` | 4B（非嵌入 3.4B） | Dense causal（局部:全局注意力） | 140+ 语言 | **128K**（4B/12B/27B；1B 为 32K） | Gemma ToU（gated，限制性） | ✓ 全 |

**Opus-MT 覆盖补注** `[官方]`：Helsinki-NLP 有 `en-zh`、`zh-en`、`zh→{de,fi,it,nl,sv,uk,vi,ms,he,bg}`、`opus-tatoeba-es-zh`、`opus-mt-tc-big-zh-ja`。**无直接 ja→zh 与 zh→es**，需借英语中转，且中文质量弱（ja-en 仅 BLEU 41.7 @Tatoeba）。`[官方]` 模型卡评分。

---

## 三、量化与资源占用

> 显存/内存按「权重 + KV cache + 计算缓冲」计。量化位宽换算：Q4_K_M≈0.61 B/参数，Q5_K_M≈0.71 B/参数，Q8_0≈1.06 B/参数，FP16≈2 B/参数 `[推断]`。实际运行需再加 0.5–1.5GB 开销（随上下文增长）。

| 模型 | FP16 | Q8 | Q5_K_M | Q4_K_M | 8GB 显存能否放 Q4 |
|---|---|---|---|---|---|
| Qwen3-4B | ~8.0 GB | ~4.3 GB | ~2.9 GB | ~2.4 GB | ✓ 宽裕 |
| Qwen3-8B | ~16.4 GB | ~8.7 GB | ~5.8 GB | ~4.9 GB | ✓ |
| Hunyuan-MT-7B | ~14.8 GB | ~7.9 GB | ~5.3 GB | ~4.4 GB | ✓ |
| Seed-X-7B | ~14.5 GB | ~7.7 GB | ~5.1 GB | ~4.3 GB | ✓（官方另有 AWQ-Int4） |
| TowerInstruct-7B | ~13.5 GB | ~7.1 GB | ~4.8 GB | ~4.1 GB | ✓ |
| ALMA/X-ALMA-13B | ~26 GB | ~13.8 GB | ~9.2 GB | ~7.9 GB | ✗ 基本放不下（需部分卸载） |
| Gemma 3 4B | ~8.0 GB | ~4.3 GB | ~2.9 GB | ~2.4 GB | ✓ |
| MADLAD-400-3B | ~6.0 GB | int8 ~3 GB | — | — | ✓ |
| NLLB-200-3.3B | ~6.6 GB | int8 ~3.5 GB | — | — | ✓ |
| Opus-MT（单对） | <0.5 GB | — | — | — | ✓（任何档） |

`[推断]` 全部数字由参数×位宽推算；`[官方]` 仅 Seed-X 官方 AWQ-Int4/GPTQ-Int8 的存在性。

---

## 四、吞吐估算（tok/s）

> 以下为社区经验区间 `[推断]`，**必须真机复测**（见 §七）。llama.cpp 推理，短输入解码。

| 模型/量化 | RTX 4060 8GB（CUDA） | RX 7650 GRE 8GB（Vulkan） | CPU-only（AVX2，8–12 核） |
|---|---|---|---|
| Qwen3-4B Q4_K_M | ~70–90 | ~45–60 | ~8–15 |
| Qwen3-8B Q4_K_M | ~40–55 | ~25–35 | ~3–6 |
| Hunyuan-MT-7B / Seed-X-7B Q4 | ~40–55 | ~25–35 | ~3–6 |
| Gemma 3 4B Q4 | ~70–90 | ~45–60 | ~8–15 |
| MADLAD-3B int8（CTranslate2） | ~100+ | ~60–80 | ~15–30 |
| NLLB-3.3B int8（CTranslate2） | ~100+ | ~60–80 | ~20–40 |
| Opus-MT（CTranslate2） | ~200+ | ~120+ | ~50–150 |

`[推断]`。CUDA 与 Vulkan 差异取 Vulkan≈CUDA 的 60–80%；CPU 为 llama.cpp 稠密解码经验值。CTranslate2 的 int8 编码器-解码器在 CPU 上显著快于同规模 LLM 解码。

---

## 五、推理运行时支持矩阵

| 模型 | llama.cpp | Ollama | LM Studio | vLLM | 备注 |
|---|---|---|---|---|---|
| Qwen3-4B/8B | ✓ CUDA/Vulkan/ROCm | ✓ | ✓ | ✓（≥0.8.5） | `[官方]` 卡明确列出全部 |
| Hunyuan-MT-7B | ✓（社区 GGUF，Qwen2 系） | ✓（社区 GGUF） | ✓（社区 GGUF） | ✓ | 官方另有 fp8（需 compressed-tensors）`[官方]` |
| Seed-X-7B | ✓（Mistral 系） | ✓（社区 GGUF） | ✓ | ✓（官方推荐 vLLM 0.8.0） | 官方 AWQ-Int4/GPTQ-Int8 `[官方]` |
| TowerInstruct-7B | ✓（Llama 系） | ✓ | ✓ | ✓ | — |
| ALMA/X-ALMA-13B | ✓（Llama-2 系） | △ | △ | △ | 无官方量化 |
| NLLB-200 | ✗ | ✗ | ✗ | △（实验性） | **走 CTranslate2** |
| MADLAD-400 | ✓（llama.cpp 支持 T5） | ✗ | ✗ | △ | 或 CTranslate2 `[官方]` gguf 标签 |
| Opus-MT | △（Marian 支持弱） | ✗ | ✗ | ✗ | **走 CTranslate2** |
| Gemma 3 | ✓ | ✓ | ✓ | ✓ | gated 需授权下载 |

`[官方]` 出处：各模型卡 + Qwen3 卡"local use"段；`[推断]` 社区 GGUF 可得性。

---

## 六、许可证与商业化风险（重点）

| 模型 | 许可证 | 可否商用/随产品分发 |
|---|---|---|
| Qwen3 4B/8B | Apache-2.0 `[官方]` | ✓ 最干净，无传播限制 |
| Hunyuan-MT-7B | Tencent Hunyuan Community License `[官方]` | ⚠️ **不适用欧盟/英国/韩国**（地域限制），月活>1 亿需另行授权，禁用于改进其他模型 |
| Seed-X-7B | OpenMDW `[官方]` | ⚠️ ByteDance 自订，需法务逐条复核（用途限制、是否可随商业桌面端分发） |
| TowerInstruct-7B | CC-BY-NC-4.0 `[官方]` | ✗ 非商用 |
| ALMA/X-ALMA | 权重 MIT，底座 LLaMA-2 Community `[官方]` | ⚠️ 底座限制实质继承 |
| NLLB-200 | CC-BY-NC-4.0 `[官方]` | ✗ 非商用 |
| MADLAD-400 | Apache-2.0 `[官方]` | ✓ |
| Opus-MT | Apache-2.0/MIT（依模型）`[官方]` | ✓ |
| Gemma 3 | Gemma ToU `[官方]` | ⚠️ 限制性条款 + gated，非 OSI 认证 |

**结论**：若要随商业桌面应用分发，Apache-2.0 的 **Qwen3 与 MADLAD-400** 是零风险首选；Hunyuan-MT / Seed-X 的翻译质量更高但需法务评估条款；Tower/NLLB 因非商用直接出局。

---

## 七、需真机复测项（关键，不可跳过）

1. **tok/s 实测**：三档硬件 × (Qwen3-8B Q4 / Qwen3-4B Q4 / Hunyuan-MT-7B Q4 / MADLAD-3B int8)，llama.cpp 与 CTranslate2 各测短输入与长输入（SRT 整段）。
2. **RX 7650 GRE 的 ROCm 可用性**：gfx1102 是否被 ROCm 6.x 识别；Vulkan 后端实际吞吐；macOS 下 MoltenVK 表现。
3. **8GB 显存下 Q8 是否溢出**：Qwen3-8B Q8（~8.7GB）+ KV cache 在 4060 上 OOM 与否；长上下文（>8K）下 KV cache 增长对 8GB 的压力。
4. **日↔中质量盲测**：Hunyuan-MT-7B vs Seed-X-7B vs Qwen3-8B，用日漫/字幕/网页语料做 BLEU/COMET + 人工评分（通用 LLM 在纯翻译上常弱于专用模型，需验证差距）。
5. **SRT 格式保持**：Qwen3-8B 是否能按要求保留时间轴/换行/标签；专用模型（Seed-X 无 chat template、无格式指令）在字幕场景的可用性。
6. **NLLB/MADLAD 512–1024 上下文**：长句/整段翻译是否截断；分段策略是否可行。
7. **CPU-only 档实际可接受度**：Qwen3-4B Q4 在 16GB 内存 + 8 核下的真实 tok/s 与质量，判断是否达到"可用"门槛。
8. **Gemma 3 4B gated 下载与 ToU**：企业分发场景是否合规，是否值得引入。
9. **Hunyuan-MT 粤语/繁体对 Transly 目标语的价值**：若需粤语/繁体则 Hunyuan-MT 权重更高。

---

## 八、参考来源

- Qwen3-4B / Qwen3-8B 模型卡（HuggingFace，Apache-2.0，32K 原生/YaRN 128K，Ollama/LMStudio/llama.cpp/vLLM 支持）`[官方]`
- tencent/Hunyuan-MT-7B 模型卡 + License.txt（33 语言，WMT25 30/31 第一，Tencent Hunyuan Community License 地域限制）`[官方]`
- ByteDance-Seed/Seed-X-Instruct-7B README（Mistral 系 7B，28 语言，OpenMDW，官方 vLLM/AWQ/GPTQ，arXiv:2507.13618）`[官方]`
- Unbabel/TowerInstruct-7B-v0.2 模型卡（CC-BY-NC-4.0，10 语言无日语）`[官方]`
- haoranxu/ALMA-13B 模型卡（MIT 权重，LLaMA-2 底座，10 语言对）`[官方]`
- X-ALMA 论文摘要 arXiv:2410.03115（50 语言，13B）`[官方]`
- facebook/nllb-200-3.3B 模型卡（CC-BY-NC-4.0，200 语言，512 token 上限）`[官方]`
- google/madlad400-3b-mt 模型卡 + config.json（Apache-2.0，T5，419 语言，max_pos 1024，gguf 标签）`[官方]`
- Helsinki-NLP/opus-mt-ja-en 模型卡（Apache-2.0，Marian，BLEU 41.7）及 HF API 语言对枚举 `[官方]`
- google/gemma-3-4b-it 模型卡 + Gemma 3 官方 model card（gemma ToU，gated，4B/12B/27B = 128K 上下文，140+ 语言）`[官方]`

> 显存、tok/s、ROCm/Vulkan 相对性能均为 `[推断]`，以 §七 真机复测为准。
