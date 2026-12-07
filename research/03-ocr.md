# 03 · 图片/漫画翻译管线是否必需 OCR

> 结论先行：**必需（yes）**。只要目标是「抹掉原文字并把译文画回原位」的回填式汉化，检测层（文字框坐标）就无法被多模态大模型直译替代。多模态 LLM 能当「翻译器」甚至「OCR 纠错」，但不能可靠产出逐文字块的精确坐标；而回填恰恰依赖坐标。Transly 应采用 A（检测→OCR→翻译→回填）为主管线，B（多模态直读翻译）仅作为翻译/纠错环节的可选增强。

---

## 1. 一句话结论

| 问题 | 结论 |
|---|---|
| 图片/漫画管线是否必需 OCR | **是**。回填需要逐文本框的像素级坐标 + 阅读顺序，这属于检测/定位任务，多模态 LLM 直译给不了 |
| 检测层推荐 | comic-text-detector（DBNet 系、漫画专用）；备选 PaddleOCR det / 原版 DBNet；CRAFT 不要用于漫画 |
| 识别层推荐 | 日漫主用 manga-ocr；多语言/通用备选 PaddleOCR（PP-OCRv5/v6）；EasyOCR、TrOCR、云 Vision 为备选 |
| 排序层推荐 | 漫画右→左 + 竖排：manga-image-translator 的 `rtl`/panel 排序（参考实现）；PaddleOCR 有 textline orientation 分类辅助 |
| 多模态能否替代坐标 | **不能替代**。能替代的是「翻译 + OCR 纠错」环节，不是检测/回填 |

---

## 2. 为什么必需 OCR：回填的前提是坐标

回填式汉化（erase + redraw）的最小闭环是：

```
检测(文字框+mask) → 识别(文字) → 翻译 → 擦除(inpaint) → 按框排版回填
```

每一步都依赖第一步产出的**逐文本块多边形坐标**（用于生成 mask、inpaint 原字、把译文放进原框）。这是成熟项目 `manga-image-translator`（10.7k★）的既有架构：detector → OCR → translator → inpainter → renderer，且明确注释「don't use craft for manga」、默认 `rtl: true`（右→左阅读顺序）。[官方]

多模态 LLM（GPT-4o / Gemini / Qwen-VL）的定位能力是「对象级」的，不是「文字行级」的像素坐标：

- OCRBench v2（arXiv:2501.00321）对 LMM 的文本定位（text localization）与细粒度感知做了专门评估，结论是「大多数 LMM 得分低于 50/100」，五大短板之一就是「fine-grained perception（细粒度感知）」与「layout perception（版面感知）」。文字框坐标正是细粒度感知 + 版面感知的叠加。[官方]
- PaddleOCR 官方声称 PP-OCRv6 在检测+识别上「surpassing mainstream VLMs (Qwen3-VL-235B, GPT-5.5)」，且只用 34.5M 参数。这反过来说明通用 VLM 在文字检测/识别上并非强项。[官方 · 厂商自测]
- Qwen2.5-VL（arXiv:2502.13923）虽自称「precise object localization」「robust document parsing」，但表述落在对象定位与文档解析，未承诺文字行级的回填坐标。[官方]

结论：**B（多模态直读翻译）能替换的是「翻译」环节，替换不了「检测→回填」环节。** 坐标不可靠时，擦除和排版会错位，这是硬失败而非可接受的近似。

---

## 3. 各层选型对比

### 3.1 检测层（text detection）

| 方案 | 特点 | 漫画适配 | 出处 |
|---|---|---|---|
| **comic-text-detector**（推荐） | DBNet 系，专训漫画/动漫文字；~13k 张（1/3 Manga109-s、1/3 DCM、1/3 合成） | ✅ 专为漫画，产出 bbox+textline+mask | [官方] dmMaze/comic-text-detector |
| PaddleOCR det（备选） | PP-OCRv5/v6 检测，通用场景强，支持竖排检测 | ⚠️ 通用，漫画气泡需调阈值 | [官方] PaddleOCR |
| DBNet（备选/底层） | 可微二值化分割检测，ResNet-18 在 MSRA-TD500 达 F-measure 82.8@62FPS | ⚠️ 通用场景文本 | [官方] arXiv:1911.08947 |
| CRAFT（不推荐） | 字符级检测 | ❌ 漫画专用项目明说「don't use craft for manga」 | [官方] manga-image-translator |

comic-text-detector 本身是 `manga-image-translator` 的训练脚本仓库，`BallonsTranslator`（dmMaze）是把 comic-text-detector + manga-ocr 打包的桌面工具，是距 Transly 目标最近的在产实现。[官方]

### 3.2 识别层（text recognition）

| 方案 | 特点 | 日漫适配 | 出处 |
|---|---|---|---|
| **manga-ocr**（日漫推荐） | Vision Encoder Decoder，专训 Manga109-s；支持横排+竖排+振假名（furigana）+多行一次前向；模型 ~400MB | ✅✅ 日漫首选 | [官方] kha-white/manga-ocr |
| PaddleOCR PP-OCRv5/v6（通用推荐） | 多语言统一模型（50/109 语言），轻量（tiny 1.5M / medium 34.5M），支持单字坐标 | ✅ 多语言/中英场景 | [官方] PaddleOCR |
| EasyOCR（备选） | CRAFT 检测 + CRNN 识别，80+ 语言，上手最快 | ⚠️ 日语可用但非漫画专训 | [官方] JaidedAI/EasyOCR |
| TrOCR（备选） | 微软 Transformer OCR，**仅限单行图**，需外部检测切片 | ⚠️ 依赖上游检测切行 | [官方] microsoft/trocr-base-printed |
| 云 Vision（Google 等） | `TEXT_DETECTION`/`DOCUMENT_TEXT_DETECTION` 返回全文+逐词 bbox，多语言 | ✅ 质量稳，但按量付费+上云 | [官方] cloud.google.com/vision/docs/ocr |

关键差异：manga-ocr 是唯一明确为「日漫竖排+振假名+低清图」训练的识别模型，且支持**多行单次前向**（漫画气泡整块直接读，不必先切行）。其余识别器都假设「已切好的单行/单块输入」，高度依赖上游检测质量。[官方 + 推断]

### 3.3 阅读顺序 / 排序层（reading order）

漫画顺序是**右→左**（面板）且日文气泡常为**竖排**（tategaki，自上而下、列自右而左）。[推断 · 领域常识]

- `manga-image-translator` 以 `rtl: true` + panel/text_region 排序作为参考实现，`direction: auto` 可强制横排/竖排排版。[官方]
- PaddleOCR 提供 `textline_orientation_classification`（PP-LCNet 文本行方向分类），用于先判横/竖/倒转再识别，是竖排日文的可复用组件。[官方]
- 尚未发现针对「日漫竖排 + RTL 阅读顺序」的公开 VLM 基准；**竖排日文准确率与排序正确率需真机复测**（见 §5）。[推断]

---

## 4. 方案 B 的量化定位：多模态直翻能做什么、不能做什么

| 维度 | 多模态 LLM 直读翻译 | 结论来源 |
|---|---|---|
| 文字框坐标准确率 | 弱。OCRBench v2 显示 LMM 文本定位/细粒度感知普遍 <50/100 | [官方] arXiv:2501.00321 |
| 竖排日文准确率 | 无公开基准；通用 VLM 以横排场景文本为主训，竖排日文预期弱于 manga-ocr | [推断 · 待实测] |
| 成本 | 按图计 token（图像块数×每块 token），每张图都要付费；本地 OCR 模型下载后推理零边际成本 | [推断 · 公开计费结构] |
| 隐私 | 原图（漫画版权内容）上传第三方（OpenAI/Google）；本地 OCR 全程离线 | [推断] |

务实用法：manga-image-translator 已提供 `chatgpt_2stage`——用 GPT 做「OCR 纠错 + 翻译」，但仍由 comic-text-detector 出框、manga-ocr 出文。这说明**最成熟的开源项目也没有用 VLM 出坐标**，只把 VLM 当翻译/纠错器。[官方]

---

## 5. 仍需真机复测项

1. **竖排日文排序**：manga-ocr 在真实日漫竖排气泡（多列）上的顺序是否满足回填需求；候选对比 PaddleOCR + textline_orientation。
2. **检测框对气泡的覆盖**：comic-text-detector vs PaddleOCR det 在「气泡内文字 + 拟声词（效果字）」上的框质量与漏检率。
3. **多模态出坐标的实测下限**：让 GPT-4o / Qwen2.5-VL 输出 JSON 坐标，量一下 IoU 与回填错位率，验证「不能替代」在本项目目标图集上是否成立。
4. **成本/延迟**：本地 manga-ocr + 检测的端到端延迟 vs 云 VLM 单图延迟，为「本地优先」选型定调。

---

## 6. 推荐结论

- **架构**：A 管线（检测→识别→翻译→回填）为主；B 仅作翻译/纠错增强。
- **检测**：comic-text-detector 主选，PaddleOCR det 备选；不用 CRAFT。
- **识别**：日漫 manga-ocr 主选，多语言/中文 PaddleOCR 备选，EasyOCR 快速上手兜底。
- **排序**：复用 manga-image-translator 的 RTL + panel 排序思路；竖排日文用 PaddleOCR textline_orientation 或 manga-ocr 原生竖排支持。
- **多模态定位**：**不能替代坐标**，只承担「翻译 + OCR 纠错」。
