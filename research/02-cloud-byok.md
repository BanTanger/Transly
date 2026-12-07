# 02 云端 BYOK 接入：模型切换、思考开关与成本

> 结论先行。默认供应商选 **阿里云百炼 Qwen**（`qwen-mt-flash` 走翻译、`qwen3.8-flash` 走结构化批处理），备选 **DeepSeek `deepseek-flash`** 与 **OpenRouter 聚合**。百万中文字符的翻译成本落在 **$0.18–$13.60**，主流可用档 **$0.2–$3.4**。统一接入层只需 12 个供应商字段 + 3 个请求/响应结构；真正的复杂度不在字段，而在「能力矩阵 + 降级链」。

标注约定：`[官方]` = 官方文档/一手 API；`[推断]` = 由官方价格 + 假设推导，未真机跑过；`[实测]` = 本机真实调用（本文没有，全部待复测）。

---

## 0. 结论

| 决策 | 选择 | 理由 | 出处 |
|---|---|---|---|
| 默认供应商 | 阿里云百炼（Qwen） | 专用翻译模型 `qwen-mt-flash`（92 语种、术语干预/记忆库/领域提示、增量流式），OpenAI 兼容，国内直连，价格最低档 | `[官方]` help.aliyun.com/zh/model-studio/machine-translation、.../compatibility-of-openai-with-dashscope |
| 备选 A | DeepSeek `deepseek-flash` | 全 OpenAI 兼容、JSON 输出、思考开关+effort、错峰半价；`/models` 元数据最全 | `[官方]` api-docs.deepseek.com/api/list-models、.../quick_start/pricing |
| 备选 B | OpenRouter | 一把 key 打通 GPT/Claude/Gemini/GLM/Kimi，内置 provider 级 fallback 与 `require_parameters` | `[官方]` openrouter.ai/docs/guides/routing/provider-selection |
| 成本区间 | $0.18–$13.60 / 百万中文字符（zh→en） | 见 §4；主流档 $0.2–$3.4 | `[推断]` |
| 统一层 | 12 字段 ProviderProfile + 3 结构 | 见 §2 | `[推断]` |
| 不支持能力 | 见 §3 末表 | 逐家列出 | `[官方]` |

**一句话**：不要做「OpenAI 兼容层」，要做「能力矩阵 + 降级执行器」。OpenAI 兼容只是最低公分母，各家在结构化输出、思考开关、限流维度上并不等价。

---

## 1. 调研口径

- 抓取时间：2026-12-03，全部为一手官方文档/官方 API。
- 成本模型（`[推断]`，用于横向比较，不是账单）：
  - 1M 源字符；
  - 中文源文 ≈ 0.65 token/字（各厂自述「1 token ≈ 1.5–2 汉字」，取中值），英文源文 ≈ 0.25 token/字；
  - 译出 ≈ 0.55 token/源字（中文译英、英文译中均按此近似）；
  - 汇率 1 USD = 7.1 CNY（**假设，需按当日汇率复核**）；
  - 不含缓存命中、Batch、错峰折扣。
- 公式：`成本/百万源字 = 0.65 × P_in + 0.55 × P_out`（zh→en）；en→zh 把 0.65 换成 0.25。

> 依据：GLM 文档「1 Token ≈ 1.6 汉字」、Kimi 文档「1 Token ≈ 1.5–2 汉字」（`[官方]` docs.bigmodel.cn/cn/guide/start/pricing、platform.kimi.com/docs/pricing/chat）。该比值决定了成本估算的 ±30% 误差带。

---

## 2. 统一接入层

### 2.1 协议族（只支持这 4 条，不要更多）

| protocol | 适用 | 认证 | 端点 |
|---|---|---|---|
| `openai-chat` | OpenAI、DeepSeek、Qwen、Moonshot、Zhipu、OpenRouter、Gemini(兼容) | `Authorization: Bearer` | `POST {baseUrl}/chat/completions` |
| `openai-responses` | OpenAI 新模型（函数调用推荐）、百炼 Responses | `Authorization: Bearer` | `POST {baseUrl}/responses` |
| `anthropic-messages` | Anthropic 原生 | `x-api-key` + `anthropic-version` | `POST {baseUrl}/v1/messages` |
| `gemini-native` | Gemini 原生（仅当需要 `thinking_config` 细粒度时） | `x-goog-api-key` 或 query | `POST /v1beta/models/{model}:generateContent` |

> Gemini 的 OpenAI 兼容入口是 `https://generativelanguage.googleapis.com/v1beta/openai/`（`[官方]` ai.google.dev/gemini-api/docs/openai）。**优先走兼容口**，只在需要 `thinking_level`+`include_thoughts` 时用 native。
> Anthropic 的 `x-api-key` 与 OpenAI 的 `Bearer` 不同，必须按 provider 切换 auth 头（`[官方]` platform.claude.com/docs/en/api/messages）。

### 2.2 最小字段集

**ProviderProfile（持久化，key 只存引用）**

| # | 字段 | 类型 | 说明 |
|---|---|---|---|
| 1 | `id` | string | 稳定主键，如 `qwen` / `deepseek` / `openrouter` |
| 2 | `protocol` | enum | §2.1 四选一 |
| 3 | `baseUrl` | string | 用户可改；预置按供应商填默认 |
| 4 | `apiKeyRef` | string | 指向 OS keychain 的句柄，**永不落明文** |
| 5 | `authStyle` | enum | `bearer` / `x-api-key` / `query-key` |
| 6 | `models` | object | `{translate, structured, fast, vision}` 四个槽位，允许同值 |
| 7 | `capabilities` | object | `{stream, jsonObject, jsonSchema, thinkingToggle, effortLevels[], vision, maxContext}` |
| 8 | `pricing` | object | `{in, out, cacheRead, currency}` 每百万 token |
| 9 | `limits` | object | `{rpm, tpm, concurrency, rpd}`，未知填 `null` |
| 10 | `defaults` | object | `{temperature, maxTokens, thinking, effort, responseFormat}` |
| 11 | `transport` | object | `{timeoutMs, maxRetries, proxy}` |
| 12 | `headers` | record | 额外头（如 OpenRouter 的 `HTTP-Referer`/`X-Title`） |

**TranslateRequest（每次调用）**

```
providerId, model
segments: [{ id, text }]        // 保留 id，回填靠它对齐
sourceLang, targetLang          // 允许 "auto"
glossary: [{src,dst}], domainHint
stream: bool
responseFormat: none|jsonObject|jsonSchema(schema)
thinking: { enabled: bool, effort?: 'none'|'low'|'medium'|'high'|'max'|'xhigh' }
temperature, maxTokens, requestId
```

**TranslateResult**

```
segments: [{ id, text }]
usage: { inTok, outTok, reasoningTok, cachedTok }
finishReason, costEstimate
providerRaw (debug, 已脱敏)
```

> 设计依据：跨家真正不一致的是 #7（能力）、#8（价格）、#9（限流）与 `thinking`/`responseFormat` 的**形状**，不是消息体。把差异收敛进 profile，执行器就是纯函数（Boundary Discipline：在边界解析成域类型，内部不再判协议）。

### 2.3 能力探测

- 启动/换 key 时调 `GET {baseUrl}/models`，把返回映射进 `capabilities`。
- 四家的 `/models` 信息量差异极大，必须写适配器：

| 供应商 | `/models` 返回 | 能否据此推能力 |
|---|---|---|
| OpenAI | `id/object/created/owned_by/shutdown_date` | ❌ 仅 id 列表，能力要内置表 |
| Anthropic | `capabilities.effort{low..xhigh}`、`thinking.types{disabled,adaptive,enabled}`、`structured_outputs` | ✅ 可直接驱动 UI |
| DeepSeek | `context_window`、`max_output_tokens`、`input_modalities`、`effort.supported_levels`、`api_capabilities` | ✅ 最全 |
| Moonshot | `context_length`、`supports_image_in/video_in/reasoning` | ✅ 部分 |
| Qwen / Zhipu / OpenRouter | 模型列表 + 各自元数据 | 🟡 需按厂商字段名映射 |

> 出处：developers.openai.com/api/reference/resources/models/methods/list；platform.claude.com/docs/en/api/models/list；api-docs.deepseek.com/api/list-models；platform.kimi.com/docs/api/list-models；openrouter.ai/docs/api_reference/models（`[官方]`）。

### 2.4 流式

- 统一用 SSE；`stream: true`，增量取 `choices[0].delta.content`。
- 思考增量：DeepSeek/Qwen/Moonshot/Zhipu 都在 `delta.reasoning_content`；OpenAI Responses 用 `reasoning` 事件；Anthropic 是 `content_block` 里的 `thinking` 块。
- 需要 `usage` 时：OpenAI 兼容系要显式 `stream_options: {include_usage: true}`，最后一个 chunk `choices: []` 带 `usage`（Qwen、Moonshot 文档明确）（`[官方]` help.aliyun.com/zh/model-studio/compatibility-of-openai-with-dashscope、platform.kimi.com/docs/api/chat）。
- 流中断不自动重放：OpenAI 明确「流开始后的错误会以事件形式到达，不要自动重放」（`[官方]` developers.openai.com/api/docs/guides/rate-limits）。

### 2.5 结构化输出（SRT 对齐的关键）

| 供应商 | `json_object` | `json_schema` | 备注 |
|---|---|---|---|
| OpenAI | ✅ | ✅ `response_format.json_schema` / Responses `text.format` | 从 GPT-4o 起支持 |
| Anthropic | — | ✅ `output_config.format` | 支持模型见官方清单 |
| Gemini | — | ✅ `response_format: {type:'text', mime_type:'application/json', schema}` | 兼容口传 schema |
| DeepSeek | ✅ | ❌ | 只有 `json_object`；非 JSON 会被替换成空格 |
| Qwen | ✅ 广 | 🟡 仅 `qwen4-max` / `Qwen3.7-Plus` / `Qwen3.8-Flash` / `Qwen3.7-Flash` / `Qwen3.7-Max` / `Qwen3.8-Max`（及百炼上的 DeepSeek） | **`qwen-mt-*` 不支持** |
| Moonshot | — | ✅ `json_schema` + `strict:true` | K3.1 Pro 支持 |
| Zhipu | ✅ | ❌ | 只有 `json_object` |
| OpenRouter | — | 🟡 逐 endpoint 支持 | 需 `provider.require_parameters: true` |

> 出处：developers.openai.com/api/docs/guides/structured-outputs；platform.claude.com/docs/en/build-with-claude/structured-outputs；ai.google.dev/gemini-api/docs/structured-output；api-docs.deepseek.com/guides/json_mode；help.aliyun.com/zh/model-studio/qwen-structured-output；platform.kimi.com/docs/guide/kimi-k3-1-pro-quickstart；docs.bigmodel.cn/cn/guide/capabilities/struct-output；openrouter.ai/docs/guides/features/structured-outputs（`[官方]`）。

**结论**：SRT 批量翻译必须走 `json_schema`（返回 `[{id, text}]`），否则靠正则从自由文本里抠 id 会在长文件上崩。默认供应商要用 `qwen3.8-flash` 而不是 `qwen-mt-flash` 来跑结构化批处理。

### 2.6 思考开关 / effort 映射

统一域值：`none | low | medium | high | max | xhigh`。各家映射：

| 供应商 | 开关字段 | 可关？ | 可用档位 | 默认 |
|---|---|---|---|---|
| OpenAI | `reasoning_effort` / `reasoning.effort` | ✅（GPT-6.2 Astra/Sol 拒 `none`） | none/minimal/low/medium/high/xhigh/max | 模型相关（5.5/6.1 默认 medium） |
| Anthropic | `output_config.effort` + `thinking` | ✅（`thinking.type:disabled`） | low/medium/high/max/xhigh | 模型相关 |
| Gemini | `reasoning_effort` 或 `thinking_level`/`thinking_budget` | ❌ Gemini 3/4 不可关；2.5 可用 `none` | minimal/low/medium/high/xhigh | 模型默认 |
| DeepSeek | `thinking.type` 或 `reasoning_effort` | ✅ | low/high/max（minimal→low、medium→high、xhigh→high） | 开，high |
| Qwen | `enable_thinking`（`extra_body`） | ✅（混合模式） | 混合/仅思考两种模型 | 多数默认开 |
| Moonshot | `reasoning_effort` | ❌ K3.1 Pro 常开 | low/high/max | max |
| Zhipu | `thinking.type` + `reasoning_effort` | ❌ GLM-5.4/5.3/5.3-Flash 关会 400 | max/high/low | max |
| OpenRouter | 透传 `reasoning_effort` | 取决于底层 | 见各模型 `reasoning.supported_efforts` | 见元数据 |

> 出处：developers.openai.com/api/docs/guides/reasoning；platform.claude.com/docs/en/build-with-claude/extended-thinking；ai.google.dev/gemini-api/docs/openai；api-docs.deepseek.com/guides/thinking_mode；help.aliyun.com/zh/model-studio/deep-thinking；platform.kimi.com/docs/guide/kimi-k3-1-pro-quickstart；docs.bigmodel.cn/cn/guide/capabilities/thinking（`[官方]`）。

**翻译场景建议**：字幕翻译**默认关思考或 `low`**，只有成语/双关/长难句才升档。理由：思考 token 按输出计费，字幕是长尾批量，延迟和成本都不划算（`[推断]`）。

---

## 3. 各家差异矩阵 + 不支持能力

### 3.1 横向对比

| 维度 | OpenAI | Anthropic | Gemini | DeepSeek | Qwen(百炼) | Moonshot | Zhipu | OpenRouter |
|---|---|---|---|---|---|---|---|---|
| 协议 | chat/responses | messages | openai-compat / native | chat | chat/responses | chat | chat | chat/responses/messages |
| `/v1/models` 元数据 | 少 | 全 | 中 | 最全 | 中 | 中 | 中 | 全 |
| 流式 | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| `json_schema` | ✅ | ✅ | ✅ | ❌ | 🟡 子集 | ✅ | ❌ | 🟡 逐 endpoint |
| 思考可关 | 🟡 | ✅ | ❌ 3/4 | ✅ | ✅ | ❌ | ❌ 5.4/5.3 | 透传 |
| effort 档位 | 7 档 | 5 档 | 5 档 | 3 档 | 模型相关 | 3 档 | 3 档 | 透传 |
| Vision | ✅ | ✅ | ✅ | flash ✅ / pro ❌ | ✅ | ✅ | ✅ | ✅ |
| 上下文 | 1M 级 | 1M 级 | 1M | 1M | 1M | 1M | 1M | 模型相关 |
| 限流维度 | RPM/TPM 分层 | RPM/ITPM/OTPM | RPM/TPM/RPD | 并发 | TPM 动态 | RPM/TPM/TPD/并发 | 并发 | 额度/预算 |
| 价格 | 中-高 | 高 | 中 | 低 | 最低 | 高 | 中 | 透传+5.5% |

### 3.2 不支持 / 易踩坑清单（必须写进能力矩阵）

1. **DeepSeek 无 `json_schema`**，只有 `json_object`；且非 JSON 输出会被替换成 `U+0020` 空格，`content` 可能「看起来是空的」——必须重试（`[官方]` api-docs.deepseek.com/guides/json_mode）。
2. **DeepSeek 思考模式下 `temperature`/`presence_penalty`/`frequency_penalty` 静默失效**；带 `tools` 时 `reasoning_content` 必须回传，否则 400（`[官方]` .../guides/thinking_mode）。
3. **Qwen-MT 不支持 system message、不支持多轮、不支持结构化输出、不支持思考**，只有单轮 `translation_options`（`[官方]` help.aliyun.com/zh/model-studio/machine-translation）。
4. **Qwen 的 API Key 按地域绑定**，跨地域调用返回 401 `invalid_api_key`，不是 key 失效（`[官方]` .../compatibility-of-openai-with-dashscope）。
5. **Qwen `json_schema` 只覆盖部分模型**，`qwen-mt-*` 不在内（`[官方]` .../qwen-structured-output）。
6. **Zhipu GLM-5.4/5.3/5.3-Flash 不能关思考**，`thinking.type=disabled` 直接 400；且只有 `json_object`（`[官方]` docs.bigmodel.cn/cn/guide/capabilities/thinking、.../struct-output）。
7. **Gemini 3/4 不能关思考**；`reasoning_effort` 与 `thinking_level`/`thinking_budget` 互斥；`xhigh` 只有 4 Neon/Hydrogen 支持（`[官方]` ai.google.dev/gemini-api/docs/openai）。
8. **Moonshot K3.1 Pro 常开思考**，effort 只有 low/high/max，默认 max（`[官方]` .../kimi-k3-1-pro-quickstart）。
9. **Anthropic 旧 extended thinking 已弃用**：Claude 4.7+ 对 `thinking.type=enabled`+`budget_tokens` 返回 400，要用 adaptive thinking + `output_config.effort`（`[官方]` platform.claude.com/docs/en/build-with-claude/extended-thinking）。
10. **Anthropic 4.7+ 新 tokenizer 约 +30% token**，同文本成本比旧模型高约三成（`[官方]` .../about-claude/pricing）。
11. **OpenAI GPT-6 Astra / GPT-6.1 Sol 的 Chat Completions 不支持函数调用**，要用 Responses API；GPT-6.2 Astra/Sol 拒 `reasoning_effort: none`（`[官方]` developers.openai.com/api/docs/guides/reasoning）。
12. **OpenRouter 的 `pricing` 有哨兵值**：`-1` 是动态路由、`0` 是免费变体，排序会错位；结构化输出要 `require_parameters: true`（`[官方]` openrouter.ai/docs/api_reference/models、.../structured-outputs）。

---

## 4. 成本

### 4.1 每百万源字符（zh→en，`[推断]`）

| 模型 | 供应商 | 输入 $/M | 输出 $/M | **zh→en $/M字** | en→zh $/M字 |
|---|---|---:|---:|---:|---:|
| qwen-mt-lite | Qwen | 0.085 | 0.225 | **0.18** | 0.15 |
| qwen-mt-flash | Qwen | 0.099 | 0.275 | **0.22** | 0.18 |
| qwen3.8-flash | Qwen | 0.113 | 0.380 | **0.28** | 0.24 |
| glm-5.3-flash | Zhipu | 0.113 | 0.394 | **0.29** | 0.25 |
| gpt-6-luna | OpenAI | 0.100 | 0.500 | **0.34** | 0.30 |
| claude-haiku-5.5 | Anthropic | 0.100 | 0.500 | **0.34** | 0.30 |
| deepseek-flash（错峰） | DeepSeek | 0.150 | 0.600 | **0.43** | 0.37 |
| qwen-mt-plus | Qwen | 0.254 | 0.761 | **0.58** | 0.48 |
| qwen3.7-plus | Qwen | 0.282 | 1.127 | **0.80** | 0.69 |
| deepseek-flash（峰时） | DeepSeek | 0.300 | 1.200 | **0.85** | 0.73 |
| deepseek-v4-pro（错峰） | DeepSeek | 0.660 | 1.980 | **1.52** | 1.25 |
| gemini-3.8-flash | Google | 0.750 | 3.750 | **2.55** | 2.25 |
| glm-5.3 | Zhipu | 1.127 | 3.944 | **2.90** | 2.45 |
| gpt-6.1-terra | OpenAI | 1.000 | 5.000 | **3.40** | 3.00 |
| qwen3.8-max | Qwen | 1.690 | 5.070 | **3.89** | 3.21 |
| gemini-4-hydrogen | Google | 1.500 | 7.500 | **5.10** | 4.50 |
| kimi-k3.1-pro | Moonshot | 1.831 | 9.577 | **6.46** | 5.73 |
| claude-sonnet-5.5 | Anthropic | 2.000 | 10.000 | **6.80** | 6.00 |
| gemini-4-neon | Google | 3.000 | 15.000 | **10.20** | 9.00 |
| claude-opus-5.5 | Anthropic | 4.000 | 20.000 | **13.60** | 12.00 |

> 价格出处：developers.openai.com/api/docs/pricing；platform.claude.com/docs/en/about-claude/pricing；ai.google.dev/gemini-api/docs/pricing；api-docs.deepseek.com/quick_start/pricing；help.aliyun.com/zh/model-studio/model-pricing；docs.bigmodel.cn/cn/guide/start/pricing（`[官方]`）。Kimi 直连价表为前端渲染抓不到，取百炼转售 ¥13/¥68（`[官方]` 百炼 Kimi 段）。

**可用的成本区间**：
- **$0.18–$0.35 / 百万字**：`qwen-mt-lite`、`qwen-mt-flash`、`qwen3.8-flash`、`glm-5.3-flash`、`gpt-6-luna`、`claude-haiku-5.5`。日常字幕够用。
- **$0.4–$1.0 / 百万字**：`deepseek-flash`、`qwen-mt-plus`、`qwen3.7-plus`。质量与成本平衡。
- **$1.5–$3.5 / 百万字**：`deepseek-v4-pro`、`gemini-3.8-flash`、`glm-5.3`、`gpt-6.1-terra`、`qwen3.8-max`。难句/长文。
- **$5–$14 / 百万字**：Gemini 4 Hydrogen/Neon、Kimi K3.1 Pro、Claude Sonnet/Opus。只做最终润色或高价值稿件。

### 4.2 可叠加的折扣

- **DeepSeek 错峰**：非峰时段半价（峰时 UTC 01–04、06–10 周一至周五，中国节假日除外），批量任务排到错峰能省 50%（`[官方]` .../quick_start/pricing）。
- **Batch API**：OpenAI/Anthropic/Gemini 约 5 折；Anthropic 5 折；Qwen Batch 半价；Moonshot 60%（`[官方]` 各家 pricing）。
- **缓存**：Anthropic 缓存读 0.1×（Opus 5.5/Sonnet 5.5 为 0.05×）；DeepSeek 缓存命中 $0.003–$0.044；Qwen/Kimi 均有上下文缓存。字幕翻译的系统提示 + 术语表应走缓存（`[官方]` 各家 pricing）。
- **OpenRouter**：不给推理加价，但充值时收 5.5%（最低 $0.80）；BYOK 超出免费额度后收 5%（`[官方]` openrouter.ai/docs/faq）。

### 4.3 敏感性（`[推断]`）

- token/字比值从 0.65 变到 0.5 或 0.8，成本同比变化 ±23%。
- 若译文比源文长 30%（中→英常见），输出项抬升约 0.15×P_out。
- 汇率 7.1 若变 6.8/7.4，人民币计价模型（Qwen/Zhipu/Moonshot）成本变 ±4%。
- **结论**：做预算时给 ±30% 带宽，不要用单点数字和用户对账。

---

## 5. 翻译质量

- **没有权威统一榜单**。WMT/FLORES+ 只覆盖部分语言对，且与「字幕口语 + 术语一致 + 时间轴对齐」的实际场景差距大。任何「某家翻译最好」的说法都应标 `[推断]`。
- 定性判断（`[推断]`，需 §10 回归集验证）：
  - **通用质量第一梯队**：GPT-6.x、Claude Opus/Sonnet 5.5、Gemini 4 系列。适合文学、双关、长难句。
  - **中英日互译性价比第一梯队**：Qwen-MT（专用翻译模型，术语/记忆库/领域提示）、DeepSeek-flash、GLM-5.3-Flash。字幕场景够用。
  - **Kimi K3.1 Pro**：多语言与长上下文强，但输出价高（$9.58/M），适合高价值长文。
- **专用翻译模型 vs 通用模型**：Qwen-MT 的价值不在「更聪明」，而在**术语干预、翻译记忆、领域提示、增量流式**这些翻译专属能力（`[官方]` .../machine-translation）。通用模型只能靠 prompt 模拟。
- **必须自建回归集**：100–300 条真实 SRT（中↔英、中↔日），指标用 chrF/COMET + 人工抽检「漏译/串行/术语/时间轴」。这是唯一能证明「换模型没退化」的证据。

---

## 6. 限流

| 供应商 | 维度 | 量级 | 出处 |
|---|---|---|---|
| OpenAI | RPM / TPM | Build 5,000 / 1M；Launch 10k / 4M；Grow 15k / 40M；另有 ramp limit（1M TPM 后每 15 分钟最多 +50%） | developers.openai.com/api/docs/guides/rate-limits |
| Anthropic | RPM / ITPM / OTPM | Start：Opus 5.5 4k RPM / 2M ITPM / 400k OTPM；Build/Scale 递增；有 ramp limit 与月度 spend cap | platform.claude.com/docs/en/api/rate-limits |
| Gemini | RPM / TPM / RPD | 按模型与 Tier（Free/T1-3）；另有 spend-based（T1 $10、T2/T3 $200 / 10 分钟） | ai.google.dev/gemini-api/docs/rate-limits |
| DeepSeek | 并发 | flash 2,500；v4-pro 500（无 RPM 概念） | api-docs.deepseek.com/quick_start/pricing |
| Qwen | TPM（动态）/ RPM（静态） | 动态：按月消费 5M→20M TPM（qwen4-max、qwen3.8-flash）；静态模型给 RPM+TPM | help.aliyun.com/zh/model-studio/rate-limit |
| Moonshot | RPM / TPM / TPD / 并发 | 按累计充值分等级；价格/限流表前端渲染，**需控制台核对** | platform.kimi.com/docs/pricing/limits |
| Zhipu | 并发 | 按模型 + 权益等级；错误码 1302（限流）/1305（过载） | docs.bigmodel.cn/cn/api/rate-limit |
| OpenRouter | 额度/预算 | 免费模型 50 次/天（充值 ≥10 美元后 1,000 次/天）；402 额度、403 预算、429 速率 | openrouter.ai/docs/api_reference/limits、.../faq |

**工程含义**：只有 OpenAI/Anthropic/Gemini/Qwen 有「TPM」概念，DeepSeek/Zhipu 是并发。执行器要同时支持「令牌桶（TPM）」和「信号量（并发）」两种限流器，否则批量字幕会打爆其中一类（`[推断]`）。

---

## 7. 失败降级与重试

### 7.1 错误分类（先分类，再决定重试）

| HTTP / 错误 | 类别 | 重试？ | 动作 |
|---|---|---|---|
| 400 `invalid_request` / schema 不合法 | 请求错误 | ❌ | 修请求；若 `json_schema` 不支持，降级 `json_object` 重试一次 |
| 401 / 403 | 认证 | ❌ | 提示换 key；Qwen 跨地域 401 要提示地域 |
| 404 `model_not_found` / `resource_not_found` | 模型 | ❌ | 刷新 `/models`，回退到 profile 的默认模型 |
| 413 / context_length_exceeded | 长度 | ❌ | 切块；降级到更长上下文模型 |
| 429 `rate_limit` / `slow_down` | 限流 | ✅ | 读 `Retry-After`；否则指数退避 + jitter；降并发 |
| 503 `server_is_overloaded` | 过载 | ✅ | 同上；连续失败切备用 provider |
| 5xx / 网络 / 超时 | 瞬时 | ✅ | 指数退避；有上限 |
| 402 / 403 额度（OpenRouter） | 计费 | ❌ | 提示充值 |

> 依据：OpenAI 明确 `429 slow_down` 与 `503 server_is_overloaded` 要分别处理；`Retry-After` 是**下限**，缺省时指数退避 + jitter；不要重试 quota/billing（`[官方]` developers.openai.com/api/docs/guides/rate-limits）。Anthropic 同样以 `retry-after` 为准，且 429 可能来自 ramp limit（`[官方]` .../rate-limits）。

### 7.2 降级链（有序，不是随机）

```
model(profile.models.translate)
  → 同供应商 cheaper model（如 qwen-mt-flash → qwen3.8-flash）
  → 备用 provider A（deepseek-flash）
  → 备用 provider B（openrouter，允许其内部 fallback）
  → 本地模型（issue #2）或明确失败
```

规则：
- **只在可重试错误上降级**；400/401/402 不降级（否则会把「key 错」变成「换一家继续错」）。
- **单次请求最多降 2 级**，避免雪崩式重试放大限流。
- **OpenRouter 内部 fallback 要显式配**：`provider.allow_fallbacks: true`（默认）、`require_parameters: true`（保证结构化输出可用）、`sort: 'price'|'latency'|'throughput'`（`[官方]` openrouter.ai/docs/guides/routing/provider-selection）。
- **幂等/断点**：以 segment 为单位记录完成状态；重试只补未完成段，避免重复计费（Make Operations Idempotent）。
- **预算护栏**：单次任务设 token/金额上限，超限停止并报「已用 X，剩余 Y 段」。

---

## 8. Key 本地加密

**结论**：不自己造加密。用 OS 凭据库，主进程持有，渲染进程永不接触明文。

- **Electron**：`safeStorage`（异步 API）。macOS → Keychain；Windows → DPAPI；Linux → Secret Service/kwallet，无后端时退化为明文（`getSelectedStorageBackend() === 'basic_text'` 要告警）。异步 API 支持密钥轮换（`shouldReEncrypt`）和临时不可用（`isTemporarilyUnavailable`）。macOS 必须**代码签名**，否则每次更新都可能弹 Keychain 授权（`[官方]` electronjs.org/docs/latest/api/safe-storage）。
- **Tauri**：等价能力用 `tauri-plugin-stronghold` 或 `keyring` crate（走同一套 OS 凭据库）。具体以 issue #8 的壳选型为准。
- **落地规则**：
  1. 明文 key 只在主进程内存里，生命周期最短；
  2. 落盘只存 `apiKeyRef`（句柄）或 `safeStorage` 密文；
  3. 日志/错误上报统一脱敏（`sk-****`）；
  4. 支持「导出/导入配置」时默认不含 key；
  5. 提供「清除所有凭据」入口。
- **威胁模型边界**：OS 凭据库防的是「其他用户/其他 app 读文件」，**不防同用户会话内的恶意软件**。文档要写清楚，不要让用户误以为「加密 = 绝对安全」（`[官方]` 同上，DPAPI/Keychain 语义）。

---

## 9. 代理

- **默认跟随系统代理**；给每个 provider 一个 `proxy: {mode: 'system'|'custom'|'none', url, noProxy[]}` 覆盖。
- 支持 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` 环境变量；支持 `http://` 与 `socks5://`。
- 实现层：Electron 用 `net`/`session.setProxy`；Node 侧用 `undici.ProxyAgent`；Rust/Tauri 用 `reqwest::Proxy`。
- **国内访问 OpenAI/Anthropic/Gemini 基本必须代理**；Qwen/DeepSeek/Zhipu 可直连。UI 上按 provider 给「需要代理」提示。
- 代理 URL 可能含账号密码，**按 secret 处理**（进 keychain，不进日志）。
- 超时：连接超时与首字节超时分开；流式请求不要设总时长上限，只设「无数据超时」。

---

## 10. 推荐、风险、待复测

### 10.1 推荐

| 角色 | 选择 | 理由 |
|---|---|---|
| 默认 | 百炼 Qwen：`qwen-mt-flash`（翻译）+ `qwen3.8-flash`（结构化/通用） | 最便宜、国内直连、专用翻译能力、OpenAI 兼容 |
| 备选 1 | DeepSeek `deepseek-flash` | 便宜、JSON 输出、思考开关、错峰半价 |
| 备选 2 | OpenRouter | 一把 key 覆盖 GPT/Claude/Gemini/GLM/Kimi，内置 fallback |
| 质量升级 | Gemini 3.8 Flash / GPT-6.1 Terra | 中价高质量，适合长文与难句 |

### 10.2 风险

1. **价格与限流会变**：所有数字都是 2026-12-03 快照；Qwen 动态 TPM、Gemini 促销价（3.8 Flash 2027-01-01 起翻倍）、DeepSeek 错峰时段都可能调整。
2. **能力漂移**：模型下线/改名频繁（如 DeepSeek `deepseek-v4-flash` 已退役）。必须靠 `/models` + `shutdown_date` 做启动自检。
3. **结构化输出不是所有模型都真支持**：`json_object` 只保证「是 JSON」，不保证字段；必须用 `json_schema` 或客户端校验 + 重试。
4. **思考开关的语义不一致**：`none` 在 OpenAI 部分模型 400、在 Gemini 3/4 不存在、在 Zhipu 5.4 400。UI 必须按 `capabilities` 灰掉不可用档位，而不是发出去再兜错。
5. **Key 安全**：OS 凭据库有边界；日志脱敏和「不导出 key」是必须项。
6. **合规**：把用户文本发给第三方模型，需要在首次配置时明示并给「仅本地」开关。

### 10.3 仍需真机复测（本文件未做）

- [ ] 用同一份 300 条 SRT 跑 6 家，出 chrF/COMET + 人工抽检，验证 §5 的定性排序。
- [ ] 实测各家首包延迟、流式吞吐、失败率（尤其国内直连 Qwen/DeepSeek vs 代理 OpenAI/Anthropic）。
- [ ] 实测 `json_schema` 在长文件（>200 段）上的截断率和重试率。
- [ ] 实测思考开关对字幕延迟/成本的实际影响（关 vs low vs high）。
- [ ] 实测 `safeStorage` 在 macOS 签名/未签名、Windows 域账号下的行为。
- [ ] 核对 Moonshot 官方价表（前端渲染，本文用百炼转售价代替）。
- [ ] 核对当日 USD/CNY 汇率，重算 §4。
- [ ] 验证 OpenRouter `require_parameters: true` 是否真的把请求路由到支持 `json_schema` 的 endpoint。

---

## 11. 出处

**OpenAI**
- https://developers.openai.com/api/reference/resources/models/methods/list
- https://developers.openai.com/api/docs/guides/reasoning
- https://developers.openai.com/api/docs/guides/structured-outputs
- https://developers.openai.com/api/docs/guides/rate-limits
- https://developers.openai.com/api/docs/pricing

**Anthropic**
- https://platform.claude.com/docs/en/api/models/list
- https://platform.claude.com/docs/en/api/messages
- https://platform.claude.com/docs/en/build-with-claude/structured-outputs
- https://platform.claude.com/docs/en/build-with-claude/extended-thinking
- https://platform.claude.com/docs/en/api/rate-limits
- https://platform.claude.com/docs/en/about-claude/pricing

**Google Gemini**
- https://ai.google.dev/gemini-api/docs/openai
- https://ai.google.dev/gemini-api/docs/structured-output
- https://ai.google.dev/gemini-api/docs/pricing
- https://ai.google.dev/gemini-api/docs/rate-limits

**DeepSeek**
- https://api-docs.deepseek.com/api/list-models
- https://api-docs.deepseek.com/guides/thinking_mode
- https://api-docs.deepseek.com/guides/json_mode
- https://api-docs.deepseek.com/quick_start/pricing

**阿里云百炼 Qwen**
- https://help.aliyun.com/zh/model-studio/compatibility-of-openai-with-dashscope
- https://help.aliyun.com/zh/model-studio/machine-translation
- https://help.aliyun.com/zh/model-studio/qwen-structured-output
- https://help.aliyun.com/zh/model-studio/deep-thinking
- https://help.aliyun.com/zh/model-studio/model-pricing
- https://help.aliyun.com/zh/model-studio/rate-limit

**Moonshot / Kimi**
- https://platform.kimi.com/docs/api/list-models
- https://platform.kimi.com/docs/api/chat
- https://platform.kimi.com/docs/guide/kimi-k3-1-pro-quickstart
- https://platform.kimi.com/docs/pricing/limits

**智谱 Zhipu**
- https://docs.bigmodel.cn/cn/guide/develop/openai/introduction
- https://docs.bigmodel.cn/cn/guide/capabilities/thinking
- https://docs.bigmodel.cn/cn/guide/capabilities/struct-output
- https://docs.bigmodel.cn/cn/guide/start/pricing
- https://docs.bigmodel.cn/cn/api/rate-limit

**OpenRouter**
- https://openrouter.ai/docs/api_reference/models
- https://openrouter.ai/docs/api_reference/limits
- https://openrouter.ai/docs/guides/routing/provider-selection
- https://openrouter.ai/docs/guides/features/structured-outputs
- https://openrouter.ai/docs/faq

**本地加密**
- https://www.electronjs.org/docs/latest/api/safe-storage
