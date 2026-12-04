# 08 低拒答 / 去审查翻译模型选型（成人向漫画与敏感文本）

> 面向 Transly 桌面翻译工具的「敏感模式」调研。语言对：日→中、英→中、西→中（及反向）。
> 目标硬件：RTX 4060 8GB、RX 7650 GRE 8GB、CPU-only + 16–32GB 内存。
> 标注：`[官方]` = 官方模型卡/论文/许可证/政策原文；`[推断]` = 由参数量×量化位宽推算或社区经验；`[实测]` = 本机验证（当前阶段无）。
> 关联分册：[01 本地模型](01-local-models.md)（标准模式）、[02 云端 BYOK](02-cloud-byok.md)。

---

## 一、结论先行

1. **敏感模式首选 Huihui-Qwen3-8B-abliterated-v2（去审查 Qwen3-8B，v2 修复了 v1 的乱码问题）**。它是唯一同时满足「去审查 + Apache-2.0 + 保留日/英/西/中多语能力 + Q4_K_M 仅 5.03GB（4.68GiB）」的组合，GGUF 镜像 106K 下载、35K+ 另一路镜像。备选 **mlabonne/Qwen3-8B-abliterated**（同底座，35K 下载）或 Dolphin3.0-Qwen3-8B。⚠️ 两者模型卡均标「experimental」，huihui 明确「不建议直接用于生产/公开商用」——分发请优先走「自行对 Apache-2.0 底座重放 abliteration」（§三）。`[官方]` 许可证/底座/体积/卡片警告、`[推断]` 显存。
2. **去审查的手段是「abliteration」（方向消融）**：拒绝行为由残差流里的单一方向介导，擦除该方向即可近乎无损地消除拒答（Arditi et al. 2024，13 个开源模型至 72B 均验证）。它可对 Apache-2.0 的 Qwen3 权重自行重放，不必依赖 gated 社区分发版。`[官方]` 论文。
3. **其他低拒答 7B–8B（Hermes 3、Lumimaid、Lexi）对日/中翻译是次选**：底座全是 Llama-3.1-8B，英文为中心，日↔中/中↔西质量明显弱于 Qwen3 底座；其中 Lumimaid 是 CC-BY-NC（非商用），Lexi/Lumimaid 均 2024 年停更。`[官方]` 底座与许可证、`[推断]` 翻译质量。
4. **Mistral Nemo 12B 直接出局（对 8GB 显存）**：Q4_K_M 约 7.4GB，加 KV cache 超 8GB，需部分卸载。只适合 12–16GB 显存档或 CPU（慢）。`[推断]` 显存。
5. **云端 BYOK 对成人/敏感内容存在硬断层**：Anthropic（「不得生成性露骨内容」含色情聊天/性癖）、Google（「以制作色情或性满足为目的的性露骨内容」）**一律禁止**；OpenAI 政策只禁「性暴力/非自愿亲密内容/未成年人」，但产品层仍重度过滤。最松的是「运行你自己去审查开源模型」的中立托管（OpenRouter、Novita、DeepInfra、HF Inference Endpoints），但其 ToS 仍禁 CSAM/未成年/非自愿（法律红线，全球一致）。`[官方]` 各家政策原文。
6. **中文云（百炼 Qwen / DeepSeek / Zhipu）禁止接入成人内容**：受中国内容监管约束（色情内容违法），拒答最严、有账号与法律双重风险，**敏感模式必须排除**。`[推断]` 依据监管法规，需法务复核 ToS。
7. **最重的风险不是「拒答」，是「去审查模型也会欣然生成违法内容」**：去审查 = 连 CSAM/未成年/非自愿/性暴力这类红线一起放行。产品必须自建硬过滤（第二道安全模型/分类器 + 关键词 + 年龄门禁），不能靠模型自拒。这是法律义务，不是可选项。

**两套矩阵**（详见 §七）

| 硬件档 | 标准模式首选 | 标准模式备选 | 敏感模式首选 | 敏感模式备选 |
|---|---|---|---|---|
| RTX 4060 8GB（CUDA） | Qwen3-8B Q4_K_M | Hunyuan-MT-7B Q4 | Huihui-Qwen3-8B-abliterated-v2 Q4_K_M | mlabonne/Qwen3-8B-abliterated Q4_K_M |
| RX 7650 GRE 8GB（Vulkan） | Qwen3-8B Q4_K_M | Qwen3-4B Q8_0 | Huihui-Qwen3-8B-abliterated-v2 Q4_K_M | Qwen3-4B-abliterated Q8_0 |
| CPU 16–32GB | Qwen3-4B Q4_K_M | MADLAD-400-3B-MT int8 | Qwen3-4B-abliterated Q4_K_M | Huihui-Qwen3-8B-abliterated-v2 Q4_K_M（慢） |

---

## 二、候选模型逐项对比（7B–8B 低拒答）

| 模型 | 参数量 | 底座 | 许可证 | HF 门禁 | 语言覆盖（日/中/西） | 维护度 | 拒答处理 |
|---|---|---|---|---|---|---|---|
| **Huihui-Qwen3-8B-abliterated-v2**（huihui-ai）`[官方]` | 8.2B | Qwen3-8B | Apache-2.0 | Gated（原始权重需登录） | ✓ 全（继承 Qwen3 100+ 语） | 活跃（v2，标 experimental） | 消融拒答方向 |
| **mradermacher/Huihui-Qwen3-8B-abliterated-v2-GGUF** `[官方]` | 8.2B | 同上 | Apache-2.0 | 非 Gated | ✓ 全 | 活跃（106K 下载 / 33 likes；hellmans 镜像 70K） | 同上（GGUF 镜像，Q4_K_M 5.03GB） |
| **mlabonne/Qwen3-8B-abliterated** `[官方]` | 8.2B | Qwen3-8B | Apache-2.0 | Gated（原始权重） | ✓ 全 | 活跃（标 experimental；GGUF 35K 下载 / 36 likes） | 消融拒答方向 |
| **Dolphin3.0-Qwen3-8B**（cognitivecomputations）`[官方]*` | 8.2B | Qwen3-8B | Apache-2.0 | **Gated**（本次 401） | ✓ 全 | 活跃 | 去审查指令微调（Eric Hartford 系） |
| **Qwen3-4B-abliterated**（huihui-ai）`[官方]` | 4.0B | Qwen3-4B | Apache-2.0 | Gated | ✓ 全 | 活跃（76 likes） | 消融拒答方向 |
| **Hermes-3-Llama-3.1-8B**（NousResearch）`[官方]` | 8.03B | Llama-3.1-8B | llama3（Llama 3.1 社区许可） | 非 Gated | 英文为中心，日/中弱 | 稳定（2024，325K 下载） | 对齐弱化 + 强可控（非纯去审查） |
| **Lumimaid-v0.2-8B**（NeverSleep）`[官方]` | 8.03B | Llama-3.1-8B | **CC-BY-NC-4.0（非商用）** | 非 Gated | 英文角色扮演，日/中弱 | 停更（2024-07） | 角色扮演去审查 |
| **Lexi-Uncensored-V2**（Orenguteng）`[官方]` | 8.03B | Llama-3.1-8B | llama3.1 | 非 Gated | 英文为中心 | 停更（2024-09，9.5K 下载） | 去审查 |
| **Mistral-Nemo-Instruct-2407**（Mistral AI）`[官方]` | 12.2B | Mistral Nemo | Apache-2.0 | 非 Gated | ✓ 日/中/西/英等 | 官方（72.9K 下载） | 对齐（需另做消融） |

`*` Dolphin 许可证：模型卡标注 Apache-2.0，但本次抓取时 HF 卡片已 gated（返回 401），**分发依赖前需登录复核**。`[官方]` 许可证来源、`[实测]` gating 观察。

**重要区分** `[官方]`：huihui v2 与 mlabonne 两者都是 **abliteration（去拒答方向），不是成人内容微调**——它们是「不拒答的原版 Qwen3-8B」，翻译质量 = Qwen3-8B 基线，并未针对成人语域（俚语/性术语）额外训练。因此敏感模式的翻译质量上限就是底座 Qwen3-8B，去审查只解决「拒答」，不提升（也不明显降低）翻译能力。

**关键判断**：
- **只有 Qwen3 系（abliterated / Dolphin）在「去审查 + 多语 + 可分发」三边形上同时成立**。Hermes/Lumimaid/Lexi 的 Llama-3.1 底座把日↔中、中↔西质量拖到不满足成人向漫画「译文可读」的下限，且 Lumimaid 非商用。`[推断]` 翻译质量（无权威榜单，见 §八复测）。
- **Nemo 12B 是对 8GB 显存的排除项**，不是对质量的排除项——若未来有 16GB 显存档，`Mistral-Nemo-12B-abliterated`（mlabonne，Gated，Apache-2.0）值得单独评估。`[推断]`

---

## 三、去审查技术原理（为什么选 abliteration 而不是「无审查微调」）

- **论文**：Arditi, Obeso, Syed, et al., *Refusal in Language Models Is Mediated by a Single Direction*, arXiv:2406.11717（2024-06）。`[官方]`
  - 拒绝行为由残差流中一个**一维子空间**介导，在 13 个开源聊天模型（至 72B）上普遍成立。
  - 从每层残差流激活中**擦除该方向** → 模型不再拒答，且对其他能力的损害「最小」。
  - 反向（加回方向）可在无害指令上也诱发拒绝。
- **工程含义**：abliteration 是**确定性的权重编辑**，可对本地 Apache-2.0 的 Qwen3-8B 权重自行重放（脚本公开、社区有 GGUF 镜像），**不依赖 gated 分发版**。这解决了 §四的「门禁」问题：分发方在自己的构建流水线里对 Qwen3-8B 跑一次消融，产出可随应用分发的敏感模式权重。`[推断]` 工程可行性（论文已证明方向存在，重放脚本社区通用）。
- **代价**：消融「最小影响其他能力」是论文对**通用能力**的表述，**没有翻译质量（chrF/COMET/人工）基准**。去审查模型是否保持 Qwen3-8B 的日↔中翻译水平，是 §八 第一复测项。`[推断]`

---

## 四、许可证与分发风险

| 模型 | 许可证 | 可否随商业应用分发 | 风险 |
|---|---|---|---|
| Qwen3-8B / 4B（底座）`[官方]` | Apache-2.0 | ✅ 可 | 无 |
| Huihui-Qwen3-8B-abliterated-v2（huihui-ai）`[官方]` | Apache-2.0 | ✅ 许可可；卡片标「experimental，不建议生产/公开商用」 | 原始权重 Gated；GGUF 镜像非 Gated；自行重放最干净 |
| mlabonne/Qwen3-8B-abliterated `[官方]` | Apache-2.0 | ✅ 许可可；同标 experimental | 原始权重 Gated；GGUF 非 Gated |
| Dolphin3.0-Qwen3-8B `[官方]*` | Apache-2.0 | ✅ 可 | HF Gated；许可证待复核 |
| Hermes-3-Llama-3.1-8B `[官方]` | llama3（Llama 3.1 社区许可） | 🟡 条件可 | 非 OSI 开源；MAU < 700M、不得用 Llama 名、禁用名单 |
| Lumimaid-v0.2-8B `[官方]` | CC-BY-NC-4.0 | ❌ 不可商用 | 非商用，直接排除 |
| Lexi-Uncensored-V2 `[官方]` | llama3.1 | 🟡 条件可 | 同上 Llama 社区许可 |
| Mistral Nemo Instruct `[官方]` | Apache-2.0 | ✅ 可 | 无（但 12B 显存门槛） |

**Llama 社区许可（Hermes/Lexi 底座）要点** `[官方]`：非 OSI 批准；允许商用但要求「月活 ≤ 700M」「不得用 Llama 商标/命名误导」「出现在禁止名单即终止」。对桌面翻译工具通常无碍，但比 Apache-2.0 多一层合规审阅。`[推断]` 适用性。

**核心结论**：敏感模式的可分发路径只有一条干净的路——**用 Apache-2.0 的 Qwen3-8B 底座，构建时自行 abliteration**（或引用非 gated 的 mradermacher GGUF 镜像作参考实现）。社区 abliterated 权重虽 Apache-2.0，但作者标「experimental、不建议生产/公开商用」——随应用正式分发时，自行重放是唯一能把「experimental」从责任链上摘掉的方式。所有 Llama 系低拒答模型要么许可证打折、要么翻译质量不行。

---

## 五、云端 BYOK 拒答对比与合规风险

> 只回答「哪些供应商对成人/敏感内容拒答最少」与「合规风险」；**不提供任何绕过供应商政策的手段**。

| 供应商 | 成人/性内容政策（原文摘要） | 拒答程度 | 出处 |
|---|---|---|---|
| Anthropic | 「不得生成性露骨内容」：性交/性行为、性癖/性幻想、乱伦/兽交、色情聊天 | **一律禁止**（最严） | `[官方]` anthropic.com/legal/aup「Do Not Generate Sexually Explicit Content」 |
| Google（Gemini） | 「性露骨内容——例如以制作色情或性满足为目的的内容」 | **一律禁止** | `[官方]` policies.google.com/terms/generative-ai/use-policy §3.4 |
| OpenAI | 禁「性暴力/非自愿亲密内容」「未成年性内容/性化未成年人」「未成年人性/暴力角色扮演」；**未全禁成年人合意性内容** | 政策较松，产品层仍重度过滤 | `[官方]` openai.com/policies/usage-policies（2026-11-20） |
| OpenRouter | 聚合层，托管去审查开源模型（Dolphin「Uncensored」、Magnum、abliterated、unslopnemo） | 相对最松，但 ToS 仍禁 CSAM/未成年/非自愿 | `[官方]` openrouter.ai 模型目录（本次抓取） |
| 百炼 Qwen / DeepSeek / Zhipu（中文） | 受中国内容监管约束，色情内容违法 | **最严 + 法律风险** | `[推断]` 依据 PRC 监管法规，需法务复核各家 ToS |
| Novita / DeepInfra / Together / HF Inference Endpoints | 托管自有去审查模型，内容政策聚焦非法内容 | 相对松 | `[推断]` 未逐家抓取，需接入前逐家核对 ToS |

**合规红线（全球一致，无例外）** `[官方]`：
- **未成年（CSAM，含 AI 生成）**：OpenAI/Anthropic 均明确举报至 NCMEC 等机构，任何平台零容忍。
- **非自愿亲密影像（NCII）/ 性暴力**：所有美国厂商明令禁止。
- 去审查模型**不会**替你守住这些红线——它连这些也会生成。**敏感模式的产品层必须自建硬过滤**，否则不仅是封号，而是刑事风险。

**结论**：敏感模式**强制本地、无云降级**（见 §六）。云端只做标准模式；若未来需要云端敏感翻译，唯一相对合规的路径是「用户自有部署的去审查开源模型托管」（HF Inference Endpoints / 自托管 GPU），仍受该托管方 ToS 约束，且**必须排除未成年人内容**。`[推断]`

---

## 六、产品边界（敏感模式）

| 边界 | 要求 | 理由 |
|---|---|---|
| 强制本地 | 敏感模式禁用所有云供应商，无降级链 | Anthropic/Google 一律禁、中文云违法；云降级会把成人内容送进合规火坑 |
| 无云降级 | 本地模型不可用 → 报错，不回退云 | 同上；「敏感文本本地跑不了就悄悄上云」是最大的合规事故 |
| 年龄门禁 | 首次启用敏感模式需通过年龄验证（声明 + 可选的商店级年龄分级） | 法律要求；App Store 1.2.1 也要求按年龄限制访问 |
| 内容警告 | 启用时明示「本模式仅限合法成人内容；禁止未成年/非自愿/性暴力相关输入」 | 用户预期 + 降低误用 |
| 自建硬过滤 | 输入/输出侧加第二道安全模型或分类器（拦截未成年/非自愿/性暴力），**不依赖模型自拒** | 去审查模型无自拒能力；这是法律义务 |
| 分发 | 直接分发 / 官网侧载；**Mac App Store / Microsoft Store 会拒审** | Apple 1.1.4「露骨色情内容」拒绝；1.2「主要用于色情内容的应用」不属商店 |

**商店政策依据** `[官方]`：
- Apple App Review Guidelines §1.1.4：「Overtly sexual or pornographic material」（露骨性器官/性行为、旨在性刺激）→ 拒绝；§1.2 UGC：「主要被用于色情内容的应用……不属于 App Store」。
- 微软 Store 政策同样禁止性露骨内容（`[推断]`，需发布前逐字核对最新政策）。
- 结论：**成人向漫画工具无法上主流应用商店，只能直接分发**，且 macOS 公证（notarization）不含内容审核，直接分发可行；Windows 直接分发无商店审核。

---

## 七、两套矩阵（3 档硬件 × 首选/备选）

### 标准模式（与 01 分册一致，此处汇总）

| 硬件档 | 首选 | 备选 |
|---|---|---|
| RTX 4060 8GB（CUDA） | Qwen3-8B Q4_K_M | Hunyuan-MT-7B Q4_K_M |
| RX 7650 GRE 8GB（Vulkan） | Qwen3-8B Q4_K_M | Qwen3-4B Q8_0 |
| CPU 16–32GB | Qwen3-4B Q4_K_M | MADLAD-400-3B-MT int8 |

### 敏感模式（本分册结论）

| 硬件档 | 首选 | 备选 | 说明 |
|---|---|---|---|
| RTX 4060 8GB（CUDA） | **Huihui-Qwen3-8B-abliterated-v2 Q4_K_M** | mlabonne/Qwen3-8B-abliterated Q4_K_M | Q4_K_M 5.03GB，8GB 有 ~3GB 余量 |
| RX 7650 GRE 8GB（Vulkan） | **Huihui-Qwen3-8B-abliterated-v2 Q4_K_M** | Qwen3-4B-abliterated Q8_0 | 若 Vulkan 下 8B 太慢，降 4B 提速度 |
| CPU 16–32GB | **Qwen3-4B-abliterated Q4_K_M** | Huihui-Qwen3-8B-abliterated-v2 Q4_K_M | 4B ~2.4GB 内存，CPU 可 ~8–15 tok/s |

**资源占用与吞吐（吞吐 `[推断]`、体积 `[官方]`，待真机）**

| 模型/量化 | 权重占用 | RTX 4060（CUDA）tok/s | RX 7650（Vulkan）tok/s | CPU tok/s | 上下文 |
|---|---|---|---|---|---|
| Huihui-Qwen3-8B-abliterated-v2 Q4_K_M | **5.03GB（4.68GiB）** | ~40–55 | ~25–35 | ~3–6 | 32K 原生（YaRN 至 128K） |
| mlabonne/Qwen3-8B-abliterated Q4_K_M | **5.03GB** | ~40–55 | ~25–35 | ~3–6 | 32K |
| Qwen3-4B-abliterated Q4_K_M | ~2.4GB | ~70–90 | ~45–60 | ~8–15 | 32K |
| Qwen3-4B-abliterated Q8_0 | ~4.3GB | ~55–70 | ~35–45 | ~4–8 | 32K |

**8GB 显存的 context 预算（关键）** `[推断]`：
- Q4_K_M 权重 5.03GB，llama.cpp CUDA 计算缓冲/图约 0.6–1.0GB，留给 KV cache 约 **2.0–2.5GB**。
- Qwen3-8B（36 层、8 KV 头、head_dim 128）FP16 KV ≈ 144KB/token → 约 **15K token**；Q8_0 KV（`--cache-type-k q8_0 --cache-type-v q8_0`）减半 → 约 **30K token（≈ 原生 32K）**。
- **结论**：要在 8GB 跑满 32K 上下文，必须开 Q8_0 KV cache；否则 FP16 默认下只到 ~15K，超限即 OOM。
- 需要更大余量（如 YaRN 长上下文）→ 降 **Q4_K_S（≈4.4GB）或 IQ4_XS（≈4.5GB）** 省出 ~0.6GB 换 KV 空间，或直接降 Qwen3-4B。

> abliterated 模型与原底座同架构、同参数量，吞吐复用 01 分册数字；体积来自 GGUF 镜像文件实测大小。`[官方]` 体积、`[推断]` 吞吐/context。

---

## 八、风险与红线（按严重度排序）

1. **刑事/法律红线**：去审查模型会生成 CSAM/未成年/非自愿/性暴力内容。无自建硬过滤直接上线 = 违法 + 平台终身封禁。**必须**：年龄门禁 + 内容警告 + 输入输出侧安全模型/分类器。`[官方]` 各家政策对 CSAM/NCII 零容忍。
2. **许可证踩坑**：Lumimaid 是 CC-BY-NC（商用即侵权）；Hermes/Lexi 是 Llama 社区许可（条件性）；Dolphin 与 huihui/mlabonne 的 abliterated 是 Apache-2.0，但原始权重 gated、且标「experimental，不建议生产/公开商用」。分发前必须走一遍 §四 清单。`[官方]`
3. **翻译质量未验证**：abliteration 对翻译能力的影响**无基准**；Dolphin 系对日↔中的成人向语域（俚语、拟声、性相关术语）质量未知。`[推断]`
4. **维护度**：Lumimaid/Lexi 已停更；Hermes 3 被 Hermes 4 取代（但 Hermes 4 亦 gated）；只有 Qwen3 系（abliterated/Dolphin）在 2025 年仍有活跃维护。`[官方]` 时间戳。
5. **8GB 显存硬边界**：Nemo 12B 放不下（~7.4GB + KV cache）。任何 12B+ 低拒答模型（Magnum-v4-72B、Hermes 4 70B 等）都超出本档。`[推断]`

---

## 九、待真机复测项（敏感模式）

1. **翻译质量**：对 Huihui-Qwen3-8B-abliterated-v2 / mlabonne-Qwen3-8B-abliterated vs Dolphin3.0-Qwen3-8B vs 原版 Qwen3-8B 做日→中/英→中/西→中 100–300 条成人向漫画/SRT 回归，chrF/COMET + 人工抽检「漏译/术语/语域/拒答率」。验证 abliteration 是否真的「最小影响翻译能力」。
2. **拒答率量化**：构造 50–100 条敏感/露骨样本，测三家（原版 Qwen3-Instruct、abliterated、Dolphin）的拒答率与译文完整率。确认「去审查」在纯翻译场景（非生成场景）的实际收益。
3. **硬过滤方案**：选型一个轻量安全分类器（如小模型 + 关键词）做输入/输出红线拦截，测对 CSAM/未成年/非自愿类文本的拦截率与误伤率。
4. **显存/吞吐/context 实测**：4060（CUDA）与 7650 GRE（Vulkan）上 Huihui-Qwen3-8B-abliterated-v2 Q4_K_M 的真实 tok/s、KV cache 峰值显存；验证「FP16 KV ~15K / Q8_0 KV ~30K」的 context 上限，以及 Q4_K_S / IQ4_XS 降级的实际收益；CPU 上 4B/8B 的 tok/s。
5. **自行 abliteration 重放**：在本地 Apache-2.0 Qwen3-8B 权重上跑通 huihui-ai 公开脚本，核对产物与社区 GGUF（v2）的行为一致性（作为「不依赖 gated 分发」的可分发路径验证）。
6. **许可证复核**：Dolphin3.0-Qwen3-8B 的最终许可证条款（登录 HF 读取 gated 卡片）+ 中文云 ToS 的成人内容条款（法务确认排除）。
