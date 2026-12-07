# 图片/漫画汉化回填与导出 — 技术调研与选型

> 面向 Transly（译界）图片/漫画汉化回填能力。只做选型，不写产品代码。
> 结论先行；关键结论标注 `[实测]`（一手仓库/README/源码）、`[官方]`（官方文档/论文）、`[推断]`（据源码与社区经验归纳，待真机复测）。

## 1. 结论先行

1. **管线收敛为六段**：检测（text detection）→ OCR → 翻译 → 修复（erase/inpaint）→ 排版（typeset）→ 导出。三段可复用开源组件已高度成熟：检测用 DBNet/RT-DETR 系、OCR 用 manga-ocr/mit 系、修复用 LaMa/AOT/patchmatch。真正难且没有现成库的是「排版（CJK 竖排+禁则+字号自适应）」与「取色 vs inpaint 的决策」。`[实测]`
2. **取色优先、inpaint 兜底**：文字在纯色/低纹理气泡上时，直接取样局部底色并重绘文字（取色），比整块 inpaint 快一个量级且无生成伪影；背景一旦出现渐变、网点（screentone）、纹理、速度线、半透明气泡、文字压线稿，取色即失效，必须 inpaint。`[推断]`
3. **inpaint 首选 LaMa**（WACV 2022，Apache-2.0，大掩码、分辨率鲁棒），漫画专用微调权重 `dreMaz/AnimeMangaInpainting` 已被 comic-translate 验证。AOT-GAN（ICCV 2021）质量相近但**上游 researchmm/AOT-GAN 无许可证**，商用风险最高。MI-GAN（ICCV 2023，MIT）是端侧轻量替代，适合无 GPU 场景。`[官方]`+`[实测]`
4. **许可证风险集中在 AOT-GAN 与 GPL 传染**：manga-image-translator、BallonsTranslator、comic-text-detector 均为 GPL-3.0，直接链接/嵌入其代码会把 Transly 拖入 GPL；AOT-GAN 无 license 属最大雷点。LaMa(Apache-2.0)、MI-GAN(MIT)、manga-ocr(Apache-2.0) 可安全复用。`[实测]`
5. **推荐路线**：以「云 LLM 翻译 + 本地 LaMa/patchmatch 修复 + 自研 CJK 排版」为主（comic-translate 的翻译思路 + BallonsTranslator 的编辑体验），离线性需求再降级为全本地栈。`[推断]`

---

## 2. 一条可落地管线（检测→OCR→翻译→修复→排版→导出）

```
输入图片 (PNG/JPG/WebP)
  │
  ├─ [1] 检测 text/bubble detection
  │      DBNet(默认) / comic-text-detector(CTD) / RT-DETR-v2(comic-translate 气泡+文字联合)
  │      → 文本框 (quad/poly) + 气泡框 + 置信度
  │
  ├─ [2] OCR
  │      manga-ocr (日) / mit_32px·mit48px_ctc (日英汉韩, 附带文字颜色提取=取色)
  │      → 原文 + 文字颜色 (fg) + 描边色 (stroke) + 方向(横/竖)
  │
  ├─ [3] 翻译
  │      传统: Sugoi / DeepL / 彩云 / Papago
  │      推荐: LLM (GPT/Claude/Gemini) 喂整页上下文, 远语言对质量碾压传统机翻 [comic-translate 实测]
  │      → 译文 + 语气/敬称规约 (manga-image-translator 内置 honorific 规则)
  │
  ├─ [4] 修复 erase/inpaint (决策见 §3)
  │      ┌ 纯色/平坦背景 → 取色, 直接以底色覆盖原文, 零模型
  │      └ 复杂背景     → LaMa(默认) / AOT / patchmatch(非DL) / MI-GAN(端侧)
  │      → 无文字的背景图层 (clean plate)
  │
  ├─ [5] 排版 typeset (见 §4)
  │      字体回退链 → 竖排/横排 → CJK 禁则 → 描边 → 字号自适应 → 溢出收缩/裁剪
  │      → 渲染好的文字层
  │
  └─ [6] 导出 (见 §5)
         PNG/WebP/JPG 合成图 / XCF·PSD 分层 / PDF / EPUB·CBZ (整卷)
```

> 管线形态可参考 manga-image-translator 的 `manga_translator/` 包结构，其模块划分（`detection/`、`ocr/`、`translators/`、`inpainting/`、`mask_refinement/`、`textline_merge/`、`rendering/`、`colorization/`、`upscaling/`、`save.py`）几乎就是上图的工程化映射。`[实测]`

---

## 3. 背景修复：取色 vs Inpaint

### 3.1 取色（color sampling）的原理与依据

漫画文字的「回填」本质是：把原文擦掉，在同一位置用目标语言重画。当文字落在**单色填充的气泡/色块**上时，无需生成式修复——只要取到该区域底色，用矩形覆盖原文即可，文字重绘时用 OCR 顺带提取的原文字颜色（`fg`）与描边色（`stroke`）直接渲染。

- manga-image-translator 的 `mit_32px` / `mit48px_ctc` OCR 模型自带「颜色提取」；`manga-ocr` **不提取颜色**（BallonsTranslator README 明示「注意选用该模型程序不会提取颜色」）。`[实测]`
- 取色成本几乎为零（一次区域均值/中值采样），无伪影、无 GPU、可撤销。`[推断]`

### 3.2 取色失效条件（何时必须 inpaint）

以下任一出现，取色即不可用，必须走 inpaint：`[推断]`（据漫画绘制工艺与现有工具行为归纳，需真机复测边界）

| 失效条件 | 原因 |
|---|---|
| **渐变背景**（渐变气泡、天空/光晕） | 单色采样无法覆盖，覆盖矩形会露出色阶断层 |
| **网点/半调** screentone（网点纸） | 底色非纯色，覆盖后网点纹理被截断 |
| **纹理/阴影线** hatching、速度线 speed lines | 纹理穿过文字，需生成补全 |
| **半透明气泡** | 文字后的画面透出，需还原透出内容 |
| **文字压线稿/边框/人物** | 文字骑跨前景物体，擦除须补全物体轮廓 |
| **非均匀光照/着色**（打光、腮红、阴影渐变） | 区域色值非恒定 |
| **多色/双色文字**（渐变字、描边字底色复杂） | 单点采样错误 |
| **印章/拟声词（效果字）** onomatopoeia | 属图形而非文本，OCR 常漏检，需整块 inpaint |

判定建议：对每个文本框取底区域做**色散度/梯度检测**（局部方差、边缘响应），低于阈值走取色，否则走 inpaint。comic-translate 的「algorithmic segmentation based on detection boxes」与 BallonsTranslator 的「方法1/方法2 抹除」正是这条判定线的工程化雏形。`[推断]`

### 3.3 Inpaint 模型对比

| 模型 | 出处/许可 | 特点 | 使用方 `[实测]` |
|---|---|---|---|
| **LaMa** | WACV 2022, advimman/lama, **Apache-2.0** | 傅里叶卷积、大掩码、分辨率鲁棒；漫画微调 `dreMaz/AnimeMangaInpainting` | comic-translate（默认）、manga-image-translator（`lama_large`/`lama_mpe`） |
| **AOT-GAN** | ICCV 2021, arXiv 2104.01431, researchmm/AOT-GAN, **无许可证** | 聚合上下文变换、高分辨率；质量与 LaMa 相近 | BallonsTranslator（「AOT 修复模型来自 manga-image-translator」）、manga-image-translator（`inpainting_aot.py`） |
| **MI-GAN** | ICCV 2023, Picsart-AI-Research/MI-GAN, **MIT** | 「mobile 端简单基线」，参数量远小于 SOTA（README 气泡图以参数量为半径），低 FID；IOPaint、微信 inpaint_wechat 已集成 | 无漫画专用用例，端侧候选 |
| **patchmatch** | 非 DL（Photoshop 修复画笔同源算法） | 无模型、无 GPU、快；复杂结构差 | BallonsTranslator（PyPatchMatchInpaint 修改版） |

选型结论：
- **默认 LaMa**：许可干净 + 漫画微调权重现成 + 两个主流工具验证。
- **离线/无 GPU 兜底 patchmatch**：BallonsTranslator 用它做「修复画笔」交互。
- **端侧（移动/嵌入式）MI-GAN**：MIT 许可、轻量，但需自评漫画背景的 FID 是否够用。
- **避开 AOT-GAN**：质量无显著优势且无许可证（见 §7）。

---

## 4. 排版与文字渲染（typeset）

这是全管线里**最难且最无现成库**的一段。manga-image-translator 的 `rendering/text_render.py` 是目前最完整的 CJK 参考实现（约 1258 行，freetype 直渲染）。`[实测]`

### 4.1 字体匹配与回退链

- 目标语言字体必须含全量字形，否则缺字（tofu）。comic-translate README 明示「确保所选 Font 支持目标语言字符」。`[实测]`
- manga-image-translator 用**回退链**：用户字体 → `Arial-Unicode-Regular.ttf` → `msyh.ttc`(微软雅黑) → `msgothic.ttc`，逐字回退，freetype `Face` 缓存 + `lru_cache`。`[实测]`
- 字体匹配策略：优先按原文风格匹配（衬线/无衬线/手写/圆体），至少为「正文/强调/拟声词」三档各备一款；中文简体建议思源黑体/思源宋体（OFL 许可，商用安全）。`[推断]`

### 4.2 描边（stroke/outline）

- 漫画文字几乎都有描边（白字黑边 / 黑字白边）。OCR 提取 `fg`（字色）+ `stroke`（描边色）；manga-image-translator 的 `add_color` 用 `stroke_char_map` 单独渲染描边层，描边宽度按字号比例 `border_size ≈ max(0.07 × font_size, 1)`。`[实测]`
- 若 OCR 未给描边色（如 manga-ocr），取 `stroke = 白/黑与 fg 的对比色` 兜底。`[推断]`

### 4.3 竖排/横排 + CJK 禁则

- manga-image-translator 完整实现**竖排**：`calc_vertical` / `put_char_vertical` / `put_text_vertical`，并对 CJK 兼容形式做方向适配——`CJK_Compatibility_Forms_translate(cdpt, direction)` 在竖排时旋转「ー」等字符、切换标点方向。`[实测]`
- **横排**：`calc_horizontal` 支持词级换行、连字符 hyphenate、RTL（`calc_horizontal_rtl`）。`[实测]`
- **CJK 禁则处理（kinsoku）**：行首禁排「、。，．：；！？）」』〗〕」』””·」等、行尾禁排「（［｛『【「等；日文追加「ー」「々」「ぁぃぅぇぉ」等不可行首。当前开源三工具均**未见显式禁则表**，靠「整字符块换行 + 竖排逐字」绕过；Transly 需自建禁则表（全角标点 `Unicode` 区段规则），否则会出现行首孤立标点的低级瑕疵。`[推断]`（此点为差异化机会）
- 竖排时中文标点需**旋转/居中**（如「、」竖排居中于字格），manga-image-translator 用 `put_char_vertical` 的 `offset` 处理。`[实测]`

### 4.4 字号自适应与溢出

- manga-image-translator 通过 `calc_horizontal(font_size, text, max_width, max_height)` / `calc_vertical(font_size, text, max_height)` **给定字号判断能否放下**，调用方从大字号向下二分，直至文本适配文本框。`[实测]`
- 溢出处理三条路：① 缩小字号到下限（min font size，避免不可读）；② 扩展文本框到气泡内/允许溢出；③ 截断+省略号（仅非气泡正文）。中文翻译通常比日文原文长 1.2–1.5 倍，字号自适应是必选项。`[推断]`
- manga-image-translator 已知短板：渲染区域由「检测到的文字」而非「气泡」决定，英文排版不完美（README 自述）。Transly 若复用气泡检测（RT-DETR）可做得更好。`[实测]`

---

## 5. 导出格式

| 格式 | 说明 | 来源 `[实测]` |
|---|---|---|
| PNG / WebP | 合成图（无损/有损） | manga-image-translator `save.py`：`png`,`webp` |
| JPG | 合成图（质量参数 `save_quality`） | 同上 `jpg`,`jpeg` |
| **XCF** | GIMP 分层：原图底层 + inpaint 独立层，可回编辑 | manga-image-translator `gimp_render.py`，README 详述分层语义 |
| **PSD** | Photoshop 分层（经 PhotoshopAPI/ag-psd） | manga-image-translator `psd`；comic-translate 用 ogkalu2/PhotoshopAPI |
| PDF | 整卷/多页合成 | manga-image-translator `pdf` |
| EPUB / CBR / CBZ | 整卷电子书/漫画压缩包 | comic-translate（Images/PDF/EPUB/CBR/CBZ） |
| SVG / KRA | 矢量/库转格式 | manga-image-translator 已定义类但**注释未实现**（`save.py` 中 `SvgFormat`/`KraFormat` 被注释） |

选型建议：
- **分层导出是刚需**：XCF/PSD 让用户回改。PSD 用 ogkalu2/PhotoshopAPI（MIT/Apache 系，见 §6），XCF 用 manga-image-translator 的 `gimp_render.py` 思路。`[推断]`
- 整卷场景（漫画阅读）追加 EPUB/CBZ；实时/单张场景 PNG/WebP 足够。`[推断]`

---

## 6. 参考工具架构 / 可复用模块 / 许可证

### 6.1 manga-image-translator（`zyddnys/manga-image-translator`，简称 MIT；即任务清单中的「mit_dl」——社区以其缩写指代其深度学习本地推理栈，与云 API 版 cotrans.touhou.ai 相对）

- **许可**：GPL-3.0。`[实测]`
- **架构**：`manga_translator/` 包内模块化——`detection/`（ctd、dbnet_convnext、craft、paddle_rust、panel_finder）、`ocr/`（model_32px、model_48px、model_48px_ctc、manga_ocr、ocr_large）、`translators/`（google/deepl/chatgpt/ollama/deepseek 等 20+）、`inpainting/`（lama、lama_mpe、aot、sd、guided_ldm、none）、`mask_refinement/`、`textline_merge/`、`rendering/`、`colorization/`、`upscaling/`、`save.py`。`[实测]`
- **可复用模块**：`text_render.py`（CJK 竖排/横排/描边/字号自适应，全管线最值得借鉴的单文件）、`save.py` 的 ExportFormat 注册模式（png/webp/jpg/xcf/psd/pdf）、`detection/dbnet_convnext.py`、`ocr` 各模型封装。
- **注意**：它是**服务/脚本形态**（`server/` + `front/` + Docker），不是可嵌入库；复用需抽取单模块。

### 6.2 BallonsTranslator（`dmMaze/BallonsTranslator`）

- **许可**：GPL-3.0。`[实测]`
- **架构**：PySide6 桌面 GUI（画板/修复画笔/文本编辑三模式），重度依赖 manga-image-translator（「本项目重度依赖 manga-image-translator」）。检测用 `dmMaze/comic-text-detector`（GPL-3.0，仅日/英文）；OCR 三选一（mit_32px / mit48px_ctc 带取色，或 manga_ocr 不带色）；修复 = AOT + patchmatch（非 DL）；翻译 = Google/彩云/Papago/DeepL/Sugoi。`[实测]`
- **可复用价值**：**编辑交互范式**（WYSIWYG 富文本、字体样式预设、批量自动排版、矩形抹除+修复画笔、OCR 并翻译选中框）——这是「桌面端体验」的最佳参照，而非其模型管线。
- **注意**：翻译器接入走「继承基类实现两接口」的插件式设计，可借鉴。

### 6.3 comic-translate（`ogkalu2/comic-translate`）

- **许可**：Apache-2.0。`[实测]`
- **架构**：桌面 App + 浏览器扩展；检测用 **RT-DETR-v2**（`ogkalu/comic-text-and-bubble-detector`，11k 张漫画/网漫/欧美漫画训练，气泡+文字联合检测）+ 算法分割；OCR = manga-ocr(日) / Pororo(韩) / PPOCRv5(其余)，可选 Gemini 2.0 Flash、Azure Vision；修复 = LaMa（`dreMaz/AnimeMangaInpainting`，经 lama-cleaner）+ AOT-GAN；翻译 = GPT-4.1 / Claude-4.5 / Gemini-2.5 **喂整页上下文**；渲染 = 气泡/文本框内自动换行。格式 = Images/PDF/EPUB/CBR/CBZ。`[实测]`
- **可复用价值**：**「LLM 翻译 + 整页上下文」是翻译质量的正确解**（远语言对碾压传统机翻）；气泡检测（RT-DETR）+ PSD 导出（PhotoshopAPI）。
- **许可最干净**（Apache-2.0），但其「检测模型 + LLM」依赖云端/大模型推理。

### 6.4 可复用模块汇总表

| 模块 | 最优来源 | 许可 | 复用方式 |
|---|---|---|---|
| 文本检测 DBNet/CTD | manga-image-translator `dbnet_convnext` | GPL-3.0（传染） | 换 Apache 系实现（如 PaddleOCR/RT-DETR） |
| 气泡检测 | comic-translate `comic-text-and-bubble-detector`（RT-DETR） | 模型权重另议 | 需查权重许可 |
| OCR | manga-ocr | **Apache-2.0** | 直接嵌入 |
| OCR（带取色） | mit_32px / mit48px_ctc | 随 GPL 仓库 | 取色逻辑自研替代 |
| Inpaint | LaMa + AnimeMangaInpainting | **Apache-2.0** | 直接嵌入 |
| Inpaint（端侧） | MI-GAN | **MIT** | 直接嵌入 |
| 排版 | `text_render.py` | GPL-3.0 | **自研**（只做参考，不可照抄） |
| PSD 导出 | ogkalu2/PhotoshopAPI | 宽松 | 直接嵌入 |

---

## 7. 许可证风险矩阵

| 组件 | 许可 | 商用风险 | 结论 |
|---|---|---|---|
| LaMa (advimman/lama) | Apache-2.0 | 低 | ✅ 可复用 |
| manga-ocr (kha-white) | Apache-2.0 | 低 | ✅ 可复用 |
| MI-GAN (Picsart) | MIT | 低 | ✅ 可复用 |
| comic-translate (ogkalu2) | Apache-2.0 | 低 | ✅ 可参考/复用模块 |
| **AOT-GAN (researchmm)** | **无许可证** | **高** | ❌ 商用禁用，除非取得作者授权 |
| manga-image-translator | GPL-3.0 | 中（传染） | ⚠️ 只读参考，不链接/不嵌入代码 |
| BallonsTranslator | GPL-3.0 | 中（传染） | ⚠️ 同上 |
| comic-text-detector (dmMaze) | GPL-3.0 | 中（传染） | ⚠️ 换 Apache 系检测器 |

核心风险：**AOT-GAN 无许可证**是最明确的雷点（上游 researchmm/AOT-GAN 仓库无 LICENSE，GitHub API 返回 NOLIC）；而 manga-image-translator/BallonsTranslator 的 GPL-3.0 意味着「复制/链接其代码」会传染，但「读源码做干净室重写 + 只复用 Apache/MIT 依赖」不触发。`[实测]`

---

## 8. 竞争路线对比（≥2 条）

### 路线 A：全本地深度学习（BallonsTranslator / manga-image-translator 模式）

- 检测(DBNet/CTD) + OCR(manga-ocr/mit) + 翻译(Sugoi/本地 LLM) + 修复(LaMa/AOT/patchmatch) + 本地排版。
- **优点**：离线、隐私、可控、无 API 成本、可批量。
- **缺点**：GPU 门槛（默认 6G 显存，BallonsTranslator README）、模型体积与维护、翻译质量弱于 SOTA LLM（远语言对易崩）、GPL 依赖需绕开。

### 路线 B：云 LLM + 轻量本地修复（comic-translate 模式）

- 检测(RT-DETR/云) + OCR(云视觉/PPOCR) + **翻译(GPT/Claude/Gemini 喂整页上下文)** + 修复(LaMa 本地) + 排版。
- **优点**：翻译质量最高（整页语境 + honorific 规约）、检测免训练、代码许可最干净（Apache）。
- **缺点**：API 成本与隐私（图片外发）、离线不可用、长卷延迟。

### 路线 C：纯 CV/非 DL（patchmatch + 取色）兜底

- 无 GPU、零模型，patchmatch 修复 + 取色重绘，仅适合简单纯色气泡。
- **优点**：极快、无依赖、无许可风险，可作 A/B 的降级路径。
- **缺点**：复杂背景（网点/渐变/速度线）效果差。

**对比结论**：Transly 建议 **B 为主 + A 的排版/编辑体验 + C 兜底**——即「云 LLM 翻译（质量）+ 本地 LaMa 修复（成本/隐私可控）+ 自研 CJK 排版（差异点）+ 取色/patchmatch 快速通道」。若产品定位偏「隐私/离线」，则退回 A 并换掉 GPL 组件。`[推断]`

---

## 9. 风险与仍需真机复测项

1. **取色失效的精确判定阈值**：色散/梯度检测的阈值需在真实漫画语料上标定（§3.2 为推断）。`[待复测]`
2. **MI-GAN 对漫画背景的 FID**：论文在自然图像集评估，漫画网点/线稿场景无公开数据。`[待复测]`
3. **AOT-GAN 授权**：若确有质量诉求，需联系 researchmm 作者确认许可。`[待确认]`
4. **CJK 禁则与竖排标点**：需自建禁则表并真机核对行首行尾标点、竖排「ー」/中文标点旋转。`[待复测]`
5. **LLM 翻译的 prompt 与成本**：整页上下文的 token 开销、长页截断策略、术语一致性需实测。`[待复测]`
6. **气泡检测模型权重许可**：comic-translate 的 RT-DETR 权重（`ogkalu/...`）许可未在 README 明示。`[待确认]`
