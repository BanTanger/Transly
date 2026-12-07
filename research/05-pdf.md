# 05 · PDF 解析与导出选型

> 结论先行：PDF 翻译本质是「提取原文（带精确坐标）→ 翻译 → 在相同版面回填译文」。版面保真的上限由「回填方式」决定，不由提取库决定。推荐**许可友好的宽松栈**（pypdfium2 + pdfplumber + pypdf + RapidOCR）作为默认，能力最强的 PyMuPDF 因 AGPL 作为「买商业授权或开源合规」条件下的首选。

## 1. 结论摘要

1. **三库分工清晰**：渲染/位图 = pdfium（pypdfium2）或 PyMuPDF；字符级坐标 + 表格 = pdfplumber；文件级拆分/合并/装配 = pypdf。三者都宽松许可（BSD/Apache/MIT），可免授权商用。[官方]
2. **唯一 AGPL 大坑是 PyMuPDF**：功能最全、最快，但 AGPL-3.0 / 商业双授权，闭源商业分发需向 Artifex 买授权或开源合规。是否用它只取决于授权预算，不取决于技术。[官方]
3. **三类 PDF 靠「每页可提取字符数」判别**：文本层 PDF 有真实文字（含坐标）；扫描件是整页位图、无文字层；漫画 PDF 是扫描件的特例（整页图 = 画 + 气泡）。识别逻辑简单，但「扫描件 vs 漫画」无法纯算法区分。[推断]
4. **扫描件/漫画只能走「渲染→OCR→回填」**，无法 reflow：回填 = 在原文位置画白底 + 写译文（覆盖式）或写不可见文字层（检索式）。前者是翻译工具的可行路线，后者不解决「让用户看到译文」。[推断]
5. **回填保真的硬边界**：PDF 无 reflow 模型，译文长度 ≠ 原文长度时只能自动缩字号塞进原 bbox，CJK↔拉丁互译时易缩到不可读；字体缺目标语言字形时必须换字体（如 Noto Sans CJK），字形度量随之改变。[官方/推断]
6. **推荐栈**：pypdfium2（渲染+基础文本）+ pdfplumber（字符级坐标、表格）+ pypdf（装配）+ RapidOCR（离线中英 OCR）。备选：PyMuPDF 单库全包（需商业授权）。

## 2. 三类 PDF 与判别

| 类型 | 内容结构 | 可提取文字 | 翻译路径 |
|---|---|---|---|
| 文本层 PDF | 字体字形 + 定位指令 + ToUnicode 映射 | 有（带坐标） | 提取→翻译→**原位替换**（redact + insert）|
| 扫描件 PDF | 整页/多图位图，无文字层 | 无 | 渲染→OCR→翻译→**覆盖式回填** |
| 漫画 PDF | 整页位图（画 + 气泡文字）| 无 | 渲染→OCR（气泡检测）→翻译→**气泡内回填**→重装配 |

**判别方法**：逐页 `extract_text` 统计字符数。字符数 ≈ 0 且页面含大图 → 扫描件/漫画；字符数 > 阈值 → 文本层。[推断] 无纯算法可区分「扫描件」与「漫画」——漫画页通常无段落文本、气泡文字离散，但这是启发式，需真机样本校准。[推断]

**文本层 PDF 的隐性坑**：提取文字依赖 ToUnicode CMap。缺/坏 ToUnicode 时提取结果可能是乱码或 `!!!`（PDF 规范允许 PDF 不含 ToUnicode）。[官方 PDF 规范，推断为常见故障]

## 3. 库对比

| 能力 | PyMuPDF (fitz) | pdfplumber | pypdf | pypdfium2 (PDFium) |
|---|---|---|---|---|
| 许可证 | AGPL-3.0 / 商业 | MIT | BSD-3-Clause | Apache-2.0（绑定）+ PDFium BSD-3-Clause |
| 底层 | MuPDF (C) | pdfminer.six (纯 Py) | 纯 Python | PDFium (C, Chromium 引擎) |
| 文本提取 | ★★★ 多模式 | ★★★ 字符级坐标 | ★★ 仅纯文本 | ★★ 基础文本+字符框 |
| 布局/坐标 | ★★★ rawdict | ★★★ chars/lines/rects | ✗ | ★★ charbox |
| 表格 | 有（find_tables）| ★★★ 最强 | ✗ | ✗ |
| 图片提取 | ★★★ get_images | ★ 仅位置+流 | ★ 基础 | ★★ 对象遍历 |
| 字体提取 | ★★★ | ★ 仅名字/大小 | ★ | ★ |
| 渲染成位图 | ★★★ | ★ to_image(调试) | ✗ | ★★★ 高保真 |
| PDF 修改/生成 | ★★★ | ✗（明确不支持）| ★★ 拆分/合并/裁剪 | ★ 受限 |
| OCR 内置 | ★★★ get_textpage_ocr | ✗ | ✗ | ✗ |
| Markdown 提取 | ★★★ to_markdown (2.x) | ✗ | ✗ | ✗ |
| 速度 | 最快 | 慢 | 中 | 快 |

注：pdfplumber README 明确「不提供 PDF 生成/修改、OCR」[官方]；pypdf 明确「可拆分/合并/裁剪/变换/加密码/提文本，无布局」[官方]；pymupdf4llm 已并入 pymupdf 2.x（原 pymupdf4llm 包已成空壳）[官方]。

## 4. 文本/布局提取细节

- **PyMuPDF** `page.get_text()` 支持 `text/blocks/words/dict/rawdict/html/json/xhtml/xml` 等模式；`rawdict` 给出每字符 bbox、字体、字号、颜色、flags，是原位替换所需的最小信息。[官方 API]
- **pdfplumber** `page.chars` 每字符含 `x0/x1/top/bottom/fontname/size/matrix/颜色`，`extract_words()` 带 bbox，`extract_text(layout=True)` 保布局，`find_tables/extract_tables` 用线+文字对齐重建表格（0.5.0 重写，含策略参数）。[官方 README]
- **pypdfium2** `page.get_textpage()` → `get_text_range()` 得纯文本，`get_charbox(i)` 得字符框，可组合出坐标；渲染 `page.render(scale=…)` 得 `PdfBitmap` 可转 PIL/NumPy。[官方]
- **图片提取**：pdfplumber `page.images` 只有位置/尺寸/流，「不支持重建图片内容」[官方]；要拿像素图用 PyMuPDF `get_images()`+`extract_image` 或 pypdfium2 对象遍历。漫画/扫描件本质是整页渲染，无需单独提图。

## 5. 扫描件路径：渲染 → OCR → 回填

```
扫描 PDF → pypdfium2/PyMuPDF 每页 render(scale≈3, ~216dpi+)
        → 位图 → OCR（含文字 bbox）
        → LLM 翻译（按段/气泡）
        → 回填：原文 bbox 画白底 + 写译文（覆盖式）
        → pypdf/Pillow/img2pdf 把新位图重装配成 PDF
```

**OCR 引擎选型**（许可证均 Apache-2.0 [官方]）：

| 引擎 | 许可证 | 特点 | 适用 |
|---|---|---|---|
| RapidOCR | Apache-2.0 | PaddleOCR 模型转 ONNX，纯 pip 离线、中英默认、快、无 Paddle 依赖 | **桌面默认** |
| PaddleOCR | Apache-2.0 | PP-OCR 系列，CJK 精度高，可微调 | 服务端/GPU/极限精度 |
| Tesseract | Apache-2.0 | 传统引擎，需语言包，印制品尚可 | 稀有语言兜底 |

- 覆盖式回填的拟合问题：译文通常比原文长（CJK→拉丁）或短，需在 bbox 内自动缩字号（autosize）；缩到不可读时应溢出到空白区或加脚注。[推断]
- 检索式回填（不可见文字层，即「可搜索 PDF」）保版 100%，但不展示译文，只适合「扫描件转文字」场景，不适合「翻译工具让用户读译文」。[推断]

## 6. 漫画 PDF 路径

漫画是扫描件的特例，差异在**文字检测**：需先定位气泡/文字区域（文本框检测，PaddleOCR 的 det 模型 / DB 文本检测 / YOLO 气泡检测），OCR 只跑气泡内 → 翻译 → 气泡内擦除原文（inpainting）+ 重绘译文 → 重装配。检测质量决定效果，OCR 库只解决其中「文字识别」一环。[推断]

> 与图片/漫画汉化（本仓库另一调研 06-*）高度重叠：漫画 PDF 可先按整页渲染成图片，再走图片漫画管线，最后用 pypdf 装配回 PDF。避免在 PDF 层单独实现气泡检测。[推断]

## 7. 导出与双语对照

| 导出形态 | 实现 | 保真 |
|---|---|---|
| 译文 PDF（文本层，原位替换）| PyMuPDF `add_redact_annot` + `apply_redactions` + `insert_text` | 高（字体/字号需替换）|
| 译文 PDF（扫描/漫画，覆盖式）| 渲染→回填→`img2pdf`/Pillow 装配 | 位图级保真 |
| 图片导出 | pypdfium2 `render` / PyMuPDF `get_pixmap(dpi=…)` → PNG/JPEG | 高（DPI 决定清晰度）|
| 双语对照 | 原文页图 ‖ 译文页图并排（两页/上下），或 overlay 双语双色 | 视排版 |

- `img2pdf`（LGPL）可直接把 PNG/JPEG 序列无损打包成 PDF [官方]；若在意 LGPL 也可用 Pillow 逐页存 PDF（较慢）。pypdf 负责拆分/合并/旋转/加元数据。[官方]

## 8. 版面保真边界（无法保真的硬限制）

1. **无 reflow**：PDF 文字绝对定位，译文长度变化必然破坏对齐，只能原位缩放字号。[官方 PDF 规范 / 推断]
2. **字体字形缺失**：原字体（如拉丁衬线体）缺 CJK 字形，回填必须换 CJK 字体，字形度量（advance width）不同导致溢出/不齐。[推断]
3. **复杂版式**：多栏、表格、竖排、RTL、图文混排，提取顺序与回填对齐都会错位；pdfplumber 的坐标是可用底料，但重排正确性需人工校准。[推断]
4. **扫描/漫画无法原位替换文字层**：只能像素级覆盖，译文背景与纸张/画风色差、气泡外溢是固有缺陷。[推断]
5. **数字/公式/脚注**：公式多为矢量图或特殊字体，提取即失真。[推断]

## 9. 推荐与决策

- **默认（免授权、可闭源商用）**：`pypdfium2`（渲染/基础文本）+ `pdfplumber`（字符坐标/表格）+ `pypdf`（装配）+ `RapidOCR`（扫描/漫画 OCR）。全栈 BSD/Apache/MIT。[推荐]
- **单库全包（能力最强）**：`PyMuPDF` 覆盖提取/渲染/redact/OCR/Markdown，但**闭源商业分发需 Artifex 商业授权或 AGPL 合规**；开源项目用 AGPL 可零成本。[备选]
- **不建议单独依赖 pypdf 做翻译提取**：无布局/无渲染，只做文件级装配。[推荐]

## 10. 风险

1. **PyMuPDF 的 AGPL 传染性**是最大授权风险：误用会导致商业闭源分发违反 AGPL。[官方]
2. OCR 中文精度与「覆盖式回填」的缩字号效果需真机样本验证；漫画气泡检测无现成「PDF 层」方案，需复用图片漫画管线。[推断]
3. ToUnicode 缺失导致的乱码、竖排/RTL 版式，都是「看起来能跑、细节大量翻车」的重灾区，需留人工校正出口。[推断]

## 11. 仍需真机复测项

- 三类 PDF 判别阈值（每页字符数、图片覆盖率）用真实样本校准。
- RapidOCR vs Tesseract 在扫描件（中英混排、低分辨率）上的 bbox 精度与速度。
- 覆盖式回填：不同语言对（EN→ZH、ZH→EN、JA→ZH）的缩字号可读性。
- pypdfium2 `get_charbox` 组合坐标是否满足原位替换精度，与 pdfplumber `chars` 对比。
- PyMuPDF `get_textpage_ocr` 的 Tesseract/TESSDATA 打包体积（桌面安装包影响）。

## 参考来源

- PyMuPDF 文档：`pymupdf.readthedocs.io`（License and Copyright 页、RAG 页、textpage）。[官方]
- pdfplumber README（对象/表格/「Comparison to other libraries」节）。[官方]
- pypdf README 与 PyPI 元数据（`license_expression: BSD-3-Clause`, v7.2.0）。[官方]
- pypdfium2 README 与 PyPI 元数据（`BSD-3-Clause, Apache-2.0`, v5.15.2）；PDFium `chromium/pdfium` LICENSE（BSD-3-Clause 主体）。[官方]
- Tesseract / PaddleOCR / RapidOCR 仓库 LICENSE（均 Apache-2.0）；RapidOCR README（模型 ONNX 化、中英默认）。[官方]
