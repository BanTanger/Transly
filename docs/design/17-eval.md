# 评测集与验收标准
以 60 条可再分发的固定样本覆盖四条管线，用嵌套 40 条 core checklist 做日常检查，以绝对质量门限和相对基线漂移共同阻断不合格发布。

## 决策

| 决策点 | 结论 | 理由 | 证据（research 文件 + §节） |
|---|---|---|---|
| 数量口径 | full 为字幕 20、漫画 20 页、网页 10、PDF 10，共 60 条。core 固定选其中 40 条，不合并样本、不减少 full 数量 | 必答数量合计 60，验收的 30–50 条对应 core checklist | `research/12-translation-quality.md` §六.1，分层采集 50–100 条 |
| 采源 | 首套全部原创，文本、录音、漫画、HTML、PDF、golden 以 CC0-1.0 提供。后续只接纳逐项有可再分发证据的 CC0-1.0、CC-BY-4.0 或公有领域材料 | 私用产品不等于可以在仓库重新分发第三方作品 | `research/09-web-extraction.md` §5；`research/06-asr-subtitles.md` §6.3 |
| 翻译裁决 | 人工忠实度、流畅度、术语三轴决定译文质量。chrF 用于回归预警，COMET 经 ja→zh 校准后才参与预警，均不覆盖人工结论 | 字符重合不代表语义正确，COMET 的 ja→zh 校准仍缺证据 | `research/12-translation-quality.md` §五、§九.1 |
| 阈值性质 | 下文是首版产品验收门限，不是假称已达到的实验结果。首次实跑必须同时满足绝对门限，才可建 baseline | 不能拿不合格的初始输出当作合格基准 | `research/12-translation-quality.md` §五.3、§九.5 |
| 字幕门限 | 单语中文 9 CPS、16 字每行，英文 20 CPS、42 字每行，最多两行，时长 834–7000 ms | 固定边界才能比较断句和时间轴回归 | `research/06-asr-subtitles.md` §5.3、§7.2–§7.4 |
| 图像与 PDF | 分别评 OCR、区域定位、排版、背景修复。回填 IoU 测区域，不对两种合理译文的字形像素做 IoU | 逐像素比较会错误惩罚合法字体和译法 | `research/04-image-pipeline.md` §4；`research/05-pdf.md` §4–§8 |
| 运行边界 | 本机离线评测，无账号、无遥测，不读取浏览器 cookie，不回退云端。评测复用产品管线，不建立第二套翻译实现 | 输入冻结后才可复现质量差异 | `research/12-translation-quality.md` §六.3、§七；`research/09-web-extraction.md` §3、§5 |
| 发布闸门 | 模型、prompt、chat template、量化、上下文策略、相关引擎变更跑 full。任一必需项失败、缺测或人工待审都不放行 | 只看平均分会掩盖单类管线失效 | `research/12-translation-quality.md` §六.3、§七；`research/06-asr-subtitles.md` §9 |

## 契约

### 语料规模与 checklist

一条样本是一个独立目录。字幕是一段 30–90 秒、8–25 个原始 SubtitleCue 的片段。漫画是一页，含至少 4 个可译 TextBlock。网页是一个冻结页面，正文 800–2000 个 Unicode 字符。PDF 是一份 1–3 页文档，至少 10 个 TextBlock。长句标签按源文计，ja 至少 60 个非空白字符，en 至少 35 个空格分词 token。

| feature | full ID | 语言对 | core ID | 必须覆盖的类型 |
|---|---|---|---|---|
| `subtitle` | `sub-01` 至 `sub-20` | 01–10、15–18 为 ja→zh-Hans，共 14。11–14、19–20 为 en→zh-Hans，共 6 | 01–08、11–12、15–16、19–20，共 14 | 01–10 有人工字幕。11–14 有人工字幕且至少两种输入格式。15–20 禁用字幕走 ASR，其中 15–16 为干净 ja，17–18 为含噪 ja，19 为干净 en，20 为含噪 en |
| `comic` | `com-01` 至 `com-20` | 01–16 为 ja→zh-Hans，17–20 为 en→zh-Hans | 01–12、17–18，共 14 页 | 01–12 为日文竖排且右→左阅读。13–16 为日文横排或混排。17–20 为英文横排。01–08、17–18 为纯色气泡，09–16、19–20 为网点、渐变或线稿背景 |
| `web` | `web-01` 至 `web-10` | 01–06 为 ja→zh-Hans，07–10 为 en→zh-Hans | 01–04、07–08，共 6 | 01–04、07–08 为静态文章。05、09 为本地 JS 渲染页，保存渲染前后 DOM。06、10 为表格、列表与图片混排页 |
| `pdf` | `pdf-01` 至 `pdf-10` | 01–06 为 ja→zh-Hans，07–10 为 en→zh-Hans | 01–04、07–08，共 6 | 01–02、07–08 为 born-digital。03–04、09–10 为扫描件。05–06 为文字层与扫描混合件。至少 2 份双栏、2 份表格、2 份竖排、2 份含脚注与公式，标签可重叠 |

core 为 14 + 14 + 6 + 6 = 40 条，full 为 60 条。core 含 ja→zh-Hans 30 条，full 含 42 条。每行均可直接展开成 ID checklist。`suite` 是 manifest 中冻结的成员关系，不能由运行者临时挑容易的样本。

每类同时满足以下配额，标签可重叠。

| 配额 | 字幕 20 | 漫画 20 | 网页 10 | PDF 10 |
|---|---:|---:|---:|---:|
| `easy / medium / hard` | 5 / 9 / 6 | 5 / 9 / 6 | 2 / 5 / 3 | 2 / 5 / 3 |
| `high_name_density` | ≥6 | ≥6 | ≥3 | ≥3 |
| `long_sentence` | ≥5 | ≥4 | ≥4 | ≥4 |
| `number_unit` | ≥4 | ≥3 | ≥3 | ≥3 |
| `subject_ellipsis`、`honorific`、`onomatopoeia`、`false_friend` | 每种在 ja 字幕与 ja 漫画中各 ≥2 | 同左 | 以长句、书面语为主，不强造拟声词 | 以长句、书面语为主，不强造拟声词 |

专名密度为 `源文专名出现次数 / 源文句子数`，人工标注出现次数，不用 NER 输出当真值。密度 ≥0.5，且有 ≥3 个唯一专名、每个出现 ≥2 次，才可标 `high_name_density`。每类至少另有 1 条无专名样本，检查分母为零的处理。难度按组合现象定义，easy 只有一个无歧义现象，medium 有两个现象，hard 有至少三个现象或同时有版面、音频噪声障碍。不得仅凭模型得分反向标难度。

字幕的 ASR 样本全部含至少 2 秒的人工标注静音或纯音乐区间。含噪样本由原创干净录音混入自制噪声，固定 SNR 为 10 dB，并保留干净源。所有字幕样本保存单语与双语两种排版 golden。额外用同一英文样本的人工中文参考作为 zh-Hans→en 重排输入，测英文 CPS 与长度膨胀，不增加目录数量，也不冒充独立翻译样本。

### 采源与许可证

1. 首套按上表写原创对话、文章、绘制原创漫画，录制真人同意公开的语音，并由这些源生成 PDF。不得临摹现役作品角色、摘取电影台词或复制付费页面。
2. 对文本、音频、图片、字体、背景音和内嵌图片分别保存权利证据。原创贡献者签署 CC0-1.0 声明，真人录音另附再分发同意书。禁止使用未获同意的声音克隆。
3. 外部候选只能在其内容级许可证允许复制、修改、翻译及再分发后入库。保存原 URL、作者、抓取日期、许可证原文及 SHA-256，CC-BY 必须保存署名与修改说明。公有领域材料必须说明来源地区及适用依据，不能只写“网上公开”。
4. 不接受 `all rights reserved`、仅研究用途、禁止衍生、来源不明或仅允许个人下载的材料。不把组件代码的开源 LICENSE 当作示例漫画、音频或网站正文的许可。首套不引入 NC、ND、SA 条款，以免额外义务和地域歧义。
5. 可再分发不等于允许任意采集。不得绕过登录墙、付费墙或 DRM。运行评测只读取仓库快照，禁止从视频网站临时下载，禁止把本机 cookie 放入样本或报告。
6. 字体使用 OFL 字体，保留字体许可证与文件哈希。第三方字体不因样本 CC0 声明而改许可。来源证据不足时该目录不进入 suite，不能以省略媒体文件的方式将其计入 60 条。

### 目录与 manifest

以下路径是待实现的契约，不表示仓库已有语料或脚本。

```text
eval/
	corpus/<feature>/<id>/
		manifest.json
		input/                       # 原始文件与固定派生输入
		rights/                      # LICENSE、署名、授权与来源快照
		golden/
			content.json              # 文本、翻译集合、术语出现位置
			layout.json               # 坐标、顺序、时间与区域标注
			masks/                    # 无损 PNG，原始页面像素网格
			preview/                  # 人工参考图，不作逐像素硬比较
	policy/v1.json                  # 本文门限的机器可读转录
	baselines/<baseline_id>/        # report.json、human.jsonl、输入指纹
	eval-runs/<run_id>/
		request.json
		report.json
		summary.md
		human.jsonl
		samples/<feature>/<id>/<quality>/
			actual.json
			artifacts/
```

运行记录固定写入 `eval/eval-runs`，不得写入产品运行数据库、HistoryEntry 或用户 Asset 目录。文件均为 UTF-8，JSON 字段不允许未知字段。相对路径不能含 `..`、绝对路径或指向目录外的符号链接。每个文件都在哈希清单内，修改 golden 必须提升 `corpus_revision`，旧报告不能自动继承人工评分。

```json
{
	"schema_version": 1,
	"corpus_revision": "1",
	"id": "com-01",
	"feature": "comic",
	"suite": ["core", "full"],
	"source_language": "ja",
	"target_language": "zh-Hans",
	"difficulty": "hard",
	"tags": ["vertical", "rtl_order", "subject_ellipsis", "high_name_density"],
	"source_sentence_count": 12,
	"proper_noun_occurrence_count": 8,
	"source": {
		"kind": "original",
		"uri": "urn:transly:corpus:com-01",
		"author": "贡献者公开署名",
		"acquired_at": "2026-12-04",
		"license": "CC0-1.0",
		"attribution": "",
		"modified": false,
		"rights_files": ["rights/CC0.txt", "rights/declaration.txt"]
	},
	"inputs": [
		{"path": "input/page.png", "role": "primary", "media_type": "image/png", "sha256": "<64位小写十六进制>"}
	],
	"variants": ["end_to_end", "gold_text", "gold_translation"],
	"expected_routes": ["ocr", "color_fill"],
	"required_metrics": ["rubric", "proper_noun", "ocr_cer", "fill_iou", "overflow", "visual"],
	"golden": {
		"content": "golden/content.json",
		"layout": "golden/layout.json",
		"reference_author": "人工译者公开署名",
		"reviewer": "人工复核者公开署名"
	},
	"files_sha256": {"golden/content.json": "<64位小写十六进制>"}
}
```

`feature ∈ {subtitle, comic, web, pdf}`。`difficulty ∈ {easy, medium, hard}`。`inputs.role ∈ {primary, audio, subtitles, rendered_dom, asset, derived}`。哈希示例是格式占位，实际 manifest 必须为真哈希。`files_sha256` 覆盖该目录内除 manifest 自身之外的所有文件。manifest 自身由 suite 指纹覆盖。`source.kind ∈ {original, licensed, public_domain}`；`licensed` 必须提供非空 URL 与 attribution，`public_domain` 必须另有权利依据文件。

`content.json` 按 Document、Segment、TextBlock、Translation、SubtitleCue、GlossaryTerm 的既定语义保存评测投影，不另造产品实体，也不规定产品数据库主键格式。Translation 属于 Segment，按 `segment_id` 回填。TextBlock 只描述源文布局，不按渲染分辨率定义 Translation。质量档位固定为 `fast|standard|refined`，语言使用 BCP 47。

```text
content.json:
	segments[]:
		segment_id: string
		translations: string[1..N]       # Segment 可接受的完整译文，不做句内拼接
		acceptable_notes: string[]       # 同义表达、敬语与省略约束
		facts[]: {id, description, severity: critical|major}
		text_blocks[]:
			block_id: string
			reading_order: int            # 从 0 连续递增
			source_text: string           # 人工逐字转录
			glossary_occurrences[]:
				{term_id, source_span: [start,end], allowed_targets: string[]}
	glossary_terms[]: {term_id, source, preferred_target, allowed_targets, notes}
	web_units[]: {unit_id, source_text, label: body|boilerplate, dom_path, ordinal}
	asr: null | {transcript, speech_intervals_ms: [start,end][], language}

layout.json:
	pages[]: {page_index, width_px, height_px, source_to_pixel_matrix[6]}
	regions[]:
		{block_id, page_index, text_polygon_px, placement_polygon_px,
		 allowed_ink_mask, erase_mask, protected_mask, direction: horizontal|vertical,
		 min_font_px, reading_order}
	subtitle_cues[]:
		{cue_id, segment_id, start_ms, end_ms, source_text,
		 allowed_start_ms: [min,max], allowed_end_ms: [min,max]}
	pdf: null | {page_count, page_sizes_pt[], untranslated_regions[]}
```

所有 span 采用 Unicode code point 下标，左闭右开，按原始 `source_text` 计。图像坐标原点为左上，像素区域右边界和下边界不包含。PDF 统一以 216 dpi 渲染到原点左上的像素坐标，矩阵保留 PDF point 到像素的变换。golden 的正文顺序和气泡顺序均人工确定。`placement_polygon_px` 标注允许排版的完整区域，不是参考译文墨迹的外接框。`min_font_px` 按样本冻结，漫画不得低于 14 px，PDF 不得低于相当于 9 pt 的像素高度。扫描模糊度属于输入，不得通过缩小评测图片掩盖。

### 指标计算与硬门限

记 `c` 为本次结果，`b` 为同 corpus、policy、feature、语言、质量档位的 baseline。`pp` 表示百分点，`δ` 表示分数绝对差，不是相对百分比。每个硬指标同时满足绝对门限与漂移门限才 pass。分 feature、语言和质量档位汇总，不能用跨类均值抵消失败。表中单样本门限对每条样本生效。比例默认不四舍五入后判定。

人工先按每个 Translation 对齐的源 Segment 标注，再计算样本内均值，最后等权平均样本。三轴均为 1–5 整数，不使用研究中的 0 档，空输出直接记 1。术语轴在无术语样本上为 `not_applicable`，不按 5 分奖励。

| 分数 | 忠实度 | 流畅度，即译文可读性 | 术语 |
|---|---|---|---|
| 1 | 核心意思反转、漏掉主体，或基本无有效译文 | 大部分无法理解，含无关解释或乱码 | 大部分专名错译，无法追踪角色 |
| 2 | 大意部分正确，多处实质遗漏或增译 | 必须反复猜测才能理解，存在多处断裂句 | 多处换名、漏名或术语选择不当 |
| 3 | 主干正确，至少一处主语、数字、方向或语气实质错误 | 能理解，但有明显日式语序、生硬搭配或不合语域 | 多数正确，有一处影响理解的漂移 |
| 4 | 信息完整，无实质错漏，仅有轻微语气偏差 | 一遍可读，只有不影响理解的轻微生硬或标点问题 | 专名正确一致，只有非关键称谓轻微不当 |
| 5 | 信息、关系、语气和语域均保留，无可指出的错漏 | 自然且符合场景，无需修改即可阅读 | 专名、术语与人物称谓全部恰当且一致 |

| 指标 | 公式或判定句 | 绝对 pass 门限 | 回归允许漂移 |
|---|---|---|---|
| 人工三轴 | 每轴分别取样本均分，再取 feature 均分。不用三轴平均掩盖忠实度低分 | 快速三轴均 ≥3.5，标准均 ≥4.0，精翻均 ≥4.2。每个受评样本忠实度 ≥3，任一 Critical 错误为 0 容忍 | 每轴 feature 均值下降 ≤0.2，单样本下降 ≤1.0，且不得新增 Critical |
| 专名一致率 | 每个样本的唯一专名集合为 U。一个专名的所有出现必须各有对齐译名，且整份 Document 只用同一规范形式。`一致率=满足条件的专名数/|U|`。漏译算失败，不用 NER 重新定义 U | 字幕、漫画每样本 ≥0.90，网页、PDF 每样本 ≥0.85。所有 preferred_target 强制术语的出现命中率必须 100%，一致错译由忠实度判失败 | feature 宏平均下降 ≤2 pp，且不得新增强制术语错误 |
| 字幕可读合规率 | `合规 cue 数/全部输出 cue 数`。cue 同时满足下文 CPS、行长、行数、时长才合规 | ≥99%，每样本 ≥95%。目标语文本不得为空。纯英文重排变体同样验收 | 下降 ≤0.5 pp，且不得新增单样本不合格 |
| 字幕结构与时间对齐 | `0≤start<end≤音频时长`；按序单调；相邻间隙 ≥80 ms；每个源句及其重排 cue 均在 golden 允许时间窗内 | 结构合规 100%。首尾与源范围偏差均 ≤1 s；句级起止绝对误差 P95 ≤300 ms，最大 ≤1000 ms | 结构零新增错误，P95 增加 ≤50 ms |
| 回填 IoU | 预测的排版可用区域 P 与 golden placement 区域 G，`IoU=|P∩G|/|P∪G|`。按页面 Hungarian 一对一最大 IoU 匹配，未匹配 gold 或多余预测区域计 0，分母为 `max(gold数,预测数)` | 漫画、PDF 分别区域平均 ≥0.85，每样本 ≥0.75。额外报告检测 text_polygon IoU，不与排版区域混用 | feature 均值下降 ≤0.02，单样本下降 ≤0.05 |
| 排版溢出率 | 每块提供独立、未裁剪的目标字形 alpha mask A，含描边。`像素溢出率=Σ|A\allowed_ink_mask|/Σ|A|`；`块溢出率=有任一越界像素的块数/全部目标块数` | 像素 ≤0.5%，块 ≤2%；侵入 protected_mask 为 0，缺字、截断、低于 min_font_px 为 0 容忍 | 像素增加 ≤0.1 pp，块增加 ≤1 pp，零容忍项不得新增 |
| OCR CER | 按 gold 阅读顺序拼接全文，`CER=(替换S+删除D+插入I)/gold字符数`，不裁掉未检测区域。字准报告为 `1-CER`，允许 CER >1 | 漫画 CER ≤8%，单页 ≤15%；扫描 PDF CER ≤5%，单份 ≤10%。born-digital PDF 提取 CER ≤1%，单份 ≤2% | 每 feature CER 增加 ≤1 pp，单样本增加 ≤2 pp |
| ASR CER / WER | 同一编辑距离公式。ja、zh 用字符，en 用词。CER、WER 都报告，但门限按源语言决定 | ja：干净 CER ≤12%，含噪 ≤20%；en：干净 WER ≤10%，含噪 ≤20%。每样本不超过其所属组门限再加 10 pp。无语音区间不得产出非空 cue | 各语言、噪声组增加 ≤2 pp，单样本增加 ≤3 pp，静音幻觉零新增 |
| 网页正文 precision / recall | 按下文冻结 DOM 字符出现位置计算 `P=TP/(TP+FP)`、`R=TP/(TP+FN)`、`F1=2PR/(P+R)` | 宏平均 P ≥0.95、R ≥0.95、F1 ≥0.95；每页 P、R ≥0.90。body 阅读顺序逆序对数为 0 | P、R、F1 各下降 ≤1 pp，任何页面不得新增顺序错误 |
| 导出与视觉检查 | PDF 页数、页尺寸、页顺序、表格单元格归属与 golden 一致。漫画阅读顺序正确。人工查看是否误擦线稿、残留原文、错配气泡、缺字或不可读 | 结构 100%，视觉实质缺陷为 0。可接受的字体差异不计错误 | 零新增实质缺陷 |

字幕字符数用渲染后的 Unicode grapheme cluster 数。中文包含标点，不含空白和换行。英文包含标点及词间空格，不含换行。`CPS=字符数/((end_ms-start_ms)/1000)`。单语中文 ≤9 CPS 且每行 ≤16，英文 ≤20 CPS 且每行 ≤42，每 cue 最多 2 行，时长 834–7000 ms。日文未在研究里取得独立规范值，按同属 CJK 的保守口径处理：≤9 CPS、每行 ≤16 全角字符，同样用 grapheme cluster 计数 [推断]；研究只核到 zh/en 的 Netflix 值，日文更严的行业值未取证，因此不放宽也不另造数字。双语最多源语一行、目标语一行，各自使用对应语言 CPS 上限的 50%，行长上限不变；ja 源行同样适用上述 CJK 口径。不得删去信息来刷合规率，gold `facts` 的漏译交由忠实度裁决。

OCR 和 ASR 的规范化固定为 Unicode NFC，移除 Unicode 标点和空白，英文 casefold。en WER 在 casefold 后把标点替换为空格，连续空白折叠，再按空格分词。禁止繁简转换、数字 ITN 改写、同音替换或删除不认识的字符。另报告未规范化 CER，用于定位数字和标点变化。gold 字符数为 0 的静音区间只判是否输出幻觉，不参与 CER 除法。无专名的样本专名指标为 `not_applicable`，不能伪装 100%。必需组没有有效分母是语料错误，不是 pass。

网页 golden 以冻结渲染后 DOM 的可见正文为准。文章标题、正文、正文列表、表格单元格、图片说明属于 body，导航、广告、评论、相关推荐、页脚属于 boilerplate。以 DOM 文本节点及其中非空白 grapheme 的出现位置作为单位，NFC 后只折叠空白，不去标点。预测文本与原页面可见文本做保序一对一字符对齐，优先最长连续匹配，平局取最早未占用位置。匹配到 body 的位置为 TP，匹配到 boilerplate 或无法匹配的输出字符为 FP，未输出的 body 位置为 FN。重复输出只能匹配一次，其余计 FP。相同短句在正文与导航重复时，adapter 的 DOM provenance 用于消歧，不能凭文本集合去重。报告同时列出微平均和逐页分数，但宏平均与单页门限决定 pass。正文为空却有非空 gold 时 P、R 均记 0。

### 自动指标与人工分工

- chrF 固定使用 sacreBLEU 的 chrF，`char_order=6, word_order=0, beta=2, lowercase=false`，分数 0–100。每个 Segment 与完整参考译文逐个比较，取最高分，按源字符数加权成样本分，再等权平均样本。记录包版本、signature 与参考集合哈希。chrF 无跨体裁绝对 pass 分数；相对 baseline 下降 >2 分触发 `review_required`，只有完成对应样本人工复核且硬门限合格才 pass。BLEU 不进入闸门。
- COMET 固定一个 metric checkpoint、模型哈希、包版本和运行精度，保留未经裁剪的原始分数，不假定任何 checkpoint 都严格输出 0–1。每个 Segment 对各个完整参考分别评分取最高值，样本内等权平均。全套模型和权重先下载，实际评测时离线运行，不与翻译模型并占 GPU 租约。
- 首次校准固定选 40 条 ja→zh 样本，字幕 01–10、15–18 共 14，漫画 01–16 共 16，网页 01–05 共 5，PDF 01–05 共 5。对每条在标准档生成 baseline 和一个固定候选的两份匿名输出，均做人工 DA，0–100 分只评语义保留。在 80 份输出的 COMET 与 DA 上计算 Spearman ρ，但这仍是 40 条独立样本，置信区间按样本成对重采样，不能把两份输出当作独立样本。另报告每条候选减 baseline 的 COMET 与 DA 差值及其方向是否一致，防止只测到样本难度。
- 以样本为单位 bootstrap 1000 次，seed 固定为 17。只有 `ρ≥0.60` 且 95% bootstrap 下界 ≥0.30，COMET 才标记 `calibrated=true`。常数分或无法计算相关性视为未校准。候选应包含现有不同模型或量化配置，不人为篡改译文制造相关性。未通过时 COMET 仅附录，主流程仍靠 chrF 预警和人工，不阻塞产品发布。
- 已校准 COMET 相对 baseline 下降 >0.02 触发 `review_required`，不设置未经验证的绝对分数门限。metric checkpoint、语言对或规范化口径变更后重新校准。不得用提升的 COMET 抵消 Critical、CER、溢出或时间轴失败。
- 人工必须评省略主语、敬语、拟声词、数字、同形异义、专名是否译对，以及漫画气泡归属、竖排、背景损伤、PDF 多栏表格顺序和网页遗漏。自动掩码和指标不能替代这些判断。LLM judge 只标可疑位置，不得填写 `human.jsonl` 或签署人工结论，回译同样只做诊断。
- 首个 baseline、首次更换模型家族、golden 修改均对 full 的 60 条做 100% 人评。后续全局变更对 core 的 40 条，即 66.7%，逐条全篇人评，另加所有非 core 的 hard 样本、新失败样本及自动预警样本。不得只抽每篇前几句。每个启用质量档位分别评，不沿用其他档位评分。
- 由维护者做主评即可，不以找到第二位评审者作为个人项目发布的前提。每次人评按 ID 哈希稳定选 20% 做隐藏标签复评，至少间隔 24 小时。若有第二位评审者则改为其独立评分。任一轴相差 >1 分时复核全文并记录最终分和理由，不取对严重错误失明的简单平均。

### 运行请求、adapter 与退出码

`eval/run.py` 只实现编排与评测。四个 adapter 复用桌面 Python sidecar 的真实业务入口，返回已有领域对象的评测投影和诊断产物。`gold_text`、`gold_translation` 只用于故障定位，发布质量始终以 `end_to_end` 判定。

```text
python eval/run.py run --request <request.json>
python eval/run.py finalize --run-dir eval/eval-runs/<run_id> --human <human.jsonl>
python eval/run.py baseline --run-dir eval/eval-runs/<run_id> --baseline-id <id>

request.json:
	version: 1
	run_id: string                      # [a-z0-9-]+，不可覆盖已有目录
	purpose: diagnostic|release|bootstrap
	suite: core|full
	features: (subtitle|comic|web|pdf)[]  # release/bootstrap 必须四类全选
	qualities: (fast|standard|refined)[]  # release 必须含全部已启用档位
	policy: {path, sha256}
	baseline_id: string|null            # bootstrap 才可 null
	candidate:
		git_revision: string
		working_tree_sha256: string
		provider_profile_snapshot: object # 去掉密钥，强制 local
		model_files: {path, sha256}[]
		quantization: string
		kv_quantization: string
		context_tokens: int
		chat_template_sha256: string
		prompt_sha256: string
		thinking: boolean
		glossary_sha256: string
		sampling: {seed: 17, temperature, top_p, top_k, max_tokens}
		engine_versions: object          # llama.cpp、OCR、ASR、PDF、提取器、字体
	metric_versions: object             # 包、COMET 权重、normalization、分词 signature
	runtime: {network: "deny", gpu_concurrency: 1, sample_timeout_seconds: 1800}
```

`context_tokens` 默认 16384，KV 默认 q8_0，模型一进程。测别的候选配置必须显式记录，不悄改默认。adapter 执行前不接触翻译参考，读取 golden 的工作由独立评测阶段完成。诊断变体只注入其明确需要的 gold 输入。构建产物包含未提交修改时用 `working_tree_sha256` 固定实际内容，不能只记 commit。

每个实际 Translation 投影必须含 `segment_id, quality, source_language, target_language, text, input_fingerprint, execution_fingerprint`。两种 fingerprint 按 `docs/design/15-data-model.md` 的 Translation 契约生成，分别绑定实际源文、上下文、术语与执行配置；报告额外记录 corpus、policy 和构建哈希。不用评测自己的 candidate 哈希替代产品的输入与执行指纹。

```python
# 类型为接口规格，不是实现。文件路径都位于本次 run 目录内。
Feature = Literal["subtitle", "comic", "web", "pdf"]
Quality = Literal["fast", "standard", "refined"]
Variant = Literal["end_to_end", "gold_text", "gold_translation"]

class Adapter(Protocol):
	feature: Feature
	def prepare(self, manifest: dict, work_dir: Path) -> dict: ...
	def execute(self, prepared: dict, candidate: dict, quality: Quality,
		variant: Variant, work_dir: Path) -> dict: ...
	def project(self, execution: dict, work_dir: Path) -> dict: ...

# project 返回值统一格式
actual = {
	"document": dict,                 # Document 的只读投影
	"segments": list[dict],           # Segment、TextBlock、Translation 及源对齐
	"subtitle_cues": list[dict],      # start_ms、end_ms、渲染后 lines
	"regions": list[dict],            # polygon、未裁剪 glyph mask、字号、来源块
	"web_units": list[dict],          # 文本、顺序、DOM provenance
	"asr": dict | None,               # 原始转录、时间与语音区间
	"routes": list[str],              # 实际执行过的步骤，不能凭配置填充
	"artifacts": list[dict],          # 文件路径、media_type、sha256
	"warnings": list[dict]
}
```

| adapter | `prepare` 输入与 route 断言 | `execute` 必须产生的实际输出 |
|---|---|---|
| `subtitle` | 人工字幕样本读取本地字幕；ASR 样本不暴露字幕文件。人工字幕样本 `asr_invocations=0` | 实际转录、句级翻译、重排前后 SubtitleCue、单语及双语导出；ASR 样本有转录与 VAD 区间 |
| `comic` | 原图解码，保持原始尺寸；执行 comic-text-detector、manga-ocr、右→左排序 | OCR TextBlock、整页上下文翻译、取色或 LaMa 实际 route、擦除 mask、排版区域、未裁剪字形 mask、最终图 |
| `web` | 本地 fixture 及资源；JS 变体由本机隔离的 fixture origin 渲染，外网禁用 | 提取前后的 DOM、正文有序块、DOM provenance、图片位置和句级翻译。若产品未走渲染而只读静态 HTML，不注入 rendered_dom 替它过关 |
| `pdf` | 以 pypdfium2 渲染，pdfplumber 提取，pypdf 装配，扫描区用 RapidOCR，不用 PyMuPDF | 分页分类、源坐标和阅读顺序、OCR、翻译、回填区域与最终 PDF；保留每页渲染图和页尺寸 |

COMET 在翻译进程结束、释放 GPU 租约后执行。adapter 不通过 cloud BYOK 补救失败。stdout 只输出一条结果 JSON，日志写 stderr 和本次目录，禁止包含源 cookie、API key 或用户路径中的私人信息。

```text
退出码：
	0  合格。finalize 后 gate=pass；bootstrap 的 0 只表示可建立 baseline，不表示已有发布许可。
	1  E_GATE_FAILED。硬门限或漂移门限失败。
	2  E_INPUT。manifest、许可、哈希、policy、路径、suite 配额或请求无效。
	3  E_EXECUTION。引擎未安装、OOM、超时、adapter 崩溃、缺必需产物。
	4  E_REVIEW_REQUIRED。自动执行完成，但缺必需人工评分或自动预警未复核。
	5  E_BASELINE_MISMATCH。baseline 不存在，或 corpus、policy、metric 口径不兼容。
	130 E_CANCELLED。用户取消，报告保持 incomplete，不得续作 pass。
```

有多个错误时，终态优先顺序为取消、输入错误、baseline 不兼容、执行错误、硬失败、待人工、合格，报告仍保留全部错误。单样本执行失败后可继续收集其他样本证据，但最终必须返回 3，不能以失败样本不进分母后返回 0。原始产物写完后再写报告，不覆盖已有 run。`finalize` 不重跑推理，只核对请求、actual 与人工文件哈希并重算 gate。

```json
{
	"schema_version": 1,
	"run_id": "release-candidate-001",
	"status": "complete",
	"gate": "review_required",
	"exit_code": 4,
	"suite": "full",
	"corpus_sha256": "<suite指纹>",
	"policy_sha256": "<门限指纹>",
	"candidate_sha256": "<配置与实际构建指纹>",
	"baseline_id": "accepted-001",
	"platform": {"os": "macos", "arch": "arm64", "backend": "metal"},
	"counts": {"required_samples": 60, "completed_samples": 60, "missing_human": 40},
	"groups": [],
	"samples": [],
	"errors": [],
	"artifacts": []
}
```

`groups` 每项含 `feature, language, quality, stratum, metric, value, numerator, denominator, baseline_value, delta, absolute_pass, drift_pass, status`。`stratum` 用于干净、含噪及难度标签，非适用项使用 null 并给理由。`samples` 每项记录所有指标、源与产物 SHA-256、实际 routes、人工状态及失败证据路径。`status ∈ {complete, incomplete}`，`gate ∈ {pass, fail, review_required, invalid}`。缺值用 null，不写 NaN 或“估计通过”。

`human.jsonl` 每行绑定 `run_id, feature, sample_id, quality, actual_sha256, reviewer, reviewed_at, adequacy, fluency, terminology, da, defects, resolved_alerts, adjudication`。`defects` 每项有 `segment_id, severity, kind, evidence`。`da` 仅校准轮必需，`terminology` 在无术语时为 null。`summary.md` 只列运行配置、gate、分组分数与漂移、失败 ID、缺失人工项和产物相对链接，不复制全部语料。

## 流程

1. 按 checklist 创建原创样本，补齐 rights、golden、标签和哈希。人工复核 transcript、时间窗、术语出现位置、区域与正文标签，冻结 corpus revision。样本缺文件、配额不足或许可不清时以 E_INPUT 结束。
2. 首次以 `purpose=bootstrap`、full 和所有启用档位运行。固定模型权重、量化、chat template、prompt、glossary、上下文和随机种子。对 macOS 与 Windows 实际支持的推理 backend 分别留报告，不把不同 backend 混成一个 baseline。
3. 按 GPU 单租约依次执行端到端管线，先翻译再卸载模型，后跑 COMET。gold_text 隔离 OCR、ASR、正文提取误差，gold_translation 隔离排版错误。任何诊断成功都不能替代失败的端到端结果。
4. 自动计算全部指标，生成人评清单和预览。输出格式污染、Segment 漏失、gold facts 丢失、强制术语错配均进入失败或人工核查，不以自动删除文本修饰得分。
5. 完成规定人评并执行 finalize。首次 baseline 需要 full 100% 人评及全部绝对门限通过。`baseline` 命令只接受已完成、无待审、无失败的报告，将该报告和指纹复制到新目录，不覆盖旧 baseline。
6. 日常局部管线开发可跑 core。模型权重、量化精度、KV 量化、prompt、chat template、thinking、上下文窗口、glossary 注入规则变化必须跑 full，所有启用质量档位和发布目标 backend 都要重跑。OCR、ASR、字幕重排、网页提取、PDF、字体或回填策略变化也跑 full，避免共用模块的连带回归。
7. 发布候选必须有对应构建指纹的 full 报告，完成人工覆盖并返回 0。已有同指纹、同 backend 的报告可复用，不因重复执行得到更好分数而挑选结果。日常每个候选只跑一次固定 seed；OOM 或异常后修复环境可新建 run，原失败报告保留。
8. E_GATE_FAILED 阻断打包发布。定位失败 ID 和指标，修复后新建 run。E_REVIEW_REQUIRED 等人工完成，不能降为 warning。E_EXECUTION 记录异常和已有产物，不回退云端或替换模型。E_BASELINE_MISMATCH 重跑旧配置形成同口径对照，不能在同一候选评审中放宽门限消除失败。
9. 所有报告留在 `eval/eval-runs/<run_id>/`，baseline 留在 `eval/baselines/<baseline_id>/`。保留每次发布和被拒候选的 JSON、摘要、人工记录及 SHA-256。大型中间文件可由维护者手动清理，但 baseline、发布和失败定位所需产物必须保留；清理后报告标注 artifact unavailable，不能再冒充可复验。

## 验收

- [ ] full 恰有 60 个独立目录，字幕 20、漫画 20 页、网页 10、PDF 10。core 恰有上文指定 40 条。目录计数、语言、难度与现象配额均由 manifest 可计算。
- [ ] 对 40 条 core 展开四类 ID checklist 后，每条可定位到源文件、权利证据、人工 golden、必需指标及 pass 门限，不需要再决定抽哪条。
- [ ] 每个源文件及派生资产均有可再分发依据与真哈希。缺少其中任一项时运行返回 2，不进行下载或提示用户补 cookie。
- [ ] 四种 adapter 的端到端执行都调用真实产品入口。字幕优先样本的 ASR 调用次数为 0，ASR 样本必须实际转录，漫画和扫描 PDF 必须实际 OCR。
- [ ] 三档分别报告三轴 rubric，达到快速 3.5、标准 4.0、精翻 4.2，并满足零 Critical 及漂移限制。缺人工记录返回 4，不能用 COMET 或 LLM judge 填充。
- [ ] 专名漏译计入不一致，强制术语任何一次不命中即失败。无专名样本为 not_applicable，不改变有专名样本的分母。
- [ ] 中文、英文及双语重排变体均能按固定字符口径复算 CPS、行长、时长和合规率。新增重叠、越界、静音幻觉不能由均值抵消。
- [ ] 替换一页输出为裁剪过的字形时，未裁剪 mask 与完整文本检查能发现截断。回填 IoU 不比较译文字形，溢出率不只检查最终裁剪图。
- [ ] 漫画、扫描 PDF、born-digital PDF、ja ASR、en ASR、网页正文各有独立分组，任何必需组缺测都不 pass。
- [ ] 网页重复正文计多余 FP，漏尾段计 FN，导航同名文本不能靠集合去重刷分。10 页逐页及宏平均分数均可复算。
- [ ] 人工首次覆盖 60 条，常规至少覆盖 40 条及额外必审样本。盲复评记录和分歧处理均绑定同一 actual 哈希。
- [ ] COMET 有 40 条 ja→zh 校准记录才可启用预警资格。未校准时显示 uncalibrated，不把相关性要求变成产品上线的额外人工阻碍。
- [ ] 同一 run 的 report.json、summary.md、human.jsonl 和所有产物能相互校验。失败、取消、超时、baseline 不兼容及未审分别返回规定退出码。
- [ ] 发布指纹与通过报告完全一致。core-only、诊断变体、未通过 backend、失败样本被剔除或人工待审均阻断发布。

## 待拍板

无。阈值为本设计冻结的首版门限，不以尚未实测为由留空；之后变更必须提升 policy 版本并保留旧口径结果。

## 证据与假设

- [已定] 默认本地、云端 BYOK 关闭、本地失败不回退云端，Tauri 2 与 Python sidecar、GPU 单租约、一模型一进程、16K context 与 q8_0 KV 来自本轮固定决策。研究中的旧平台范围与云端建议不覆盖这些约束。
- [已定] 句级翻译加前后各 2 句上下文、漫画整页上下文及 glossary 注入来自本轮固定决策。`research/12-translation-quality.md` §二、§五、§六提供评测现象与人工参考结构。
- [已定] 字幕时间、行长、CPS 的参照值来自 `research/06-asr-subtitles.md` §5.3、§7.2–§7.4。834 ms 是对 5/6 秒作保守毫秒上取整，不是重新引用的标准原值。
- [推断] 60 条 full 加 40 条 core 是同时保留任务明确数量与 30–50 条 checklist 的设计选择。全套原创并 CC0 的方案避免对未查证外部数据集许可证作承诺。本文没有声称已经采集任何素材。
- [推断] rubric 从研究的 0–5 收敛为 1–5，分档门限、CER、IoU、溢出、正文 P/R、漂移和人工比例为产品验收政策，不是研究给出的实测成绩。研究依据分别为 `research/12-translation-quality.md` §五、§六，`research/06-asr-subtitles.md` §2、§5、§7，`research/04-image-pipeline.md` §4，`research/05-pdf.md` §4–§8。
- [推断] 网页 DOM 字符出现位置的 P/R 口径是本项目可复算的评测定义。`research/09-web-extraction.md` §1.2 的官方跨站分数只能解释指标选择，不能与本套 10 页分数直接比较。
- [待测] COMET 对 ja→zh 的相关性按本文 40 条协议实测。`research/12-translation-quality.md` §五.1、§九.1 明确存在校准缺口。无有效相关性时自动降为附录，不降低人工门限。
- [待测] 不同 chat template、thinking、量化、OCR 和 ASR backend 的真实质量差异尚无本套结果。必须记录实际哈希，按 `research/12-translation-quality.md` §七与 `research/06-asr-subtitles.md` §2、§9 逐组评估。

## 新实体提议

无产品领域新实体。manifest、run request、report、人工评分记录、baseline 和 adapter 都是评测工具文件或接口，不进入 Document、Job、HistoryEntry 或 Settings 的业务存储。
