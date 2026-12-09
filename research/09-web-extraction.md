# 09 · 链接正文 + 图片提取管线（Readability / Trafilatura / Boilerpipe）

> 面向 Transly「链接」功能的调研：把用户粘贴的 URL 提取成「正文 + 图片」，供阅读模式重排与图片回填翻译。
> 结论先行；关键结论标注 `[官方]`（官方文档/README/论文）、`[源码]`（代码事实）、`[推断]`（工程判断，待真机复测）。
> 关联分册：[00 汇总](00-synthesis.md)（链接 = 正文提取 → 图片 → 翻译 → 阅读模式/图片回填）、[07 桌面壳](07-desktop-shell.md)（Tauri + Python sidecar，本管线跑在 sidecar 内）。

---

## 0. 结论（TL;DR）

| 决策 | 选择 | 理由 | 出处 |
|---|---|---|---|
| 正文提取器 | **Trafilatura**（Python，Apache-2.0） | 基准 F-Score 0.926 全场最高；与 sidecar 同语言；内置元数据/评论/图片/robots/UA 轮换/cookie/SSRF 防护 | `[官方]` trafilatura 文档 |
| 备选 A | Readability.js（`@mozilla/readability`，Apache-2.0） | Firefox Reader View 同款算法；但 JS 需 jsdom 桥接，且 Trafilatura 内部已嵌 readability 作 fallback | `[官方]` GitHub README |
| 备选 B | 排除 Boilerpipe | Java、Google Code 迁移中、实际停更、许可证「Other」；Python 移植 boilerpy3 基准 0.807 明显落后 | `[官方]` GitHub / `[实测]` 基准表 |
| 动态渲染 | **静态优先，headless 兜底** | Trafilatura 只吃 raw HTML、不执行 JS；SPA 才需要浏览器渲染 | `[官方]` troubleshooting「Page requires JavaScript」 |
| 头less浏览器 | Playwright（Python 版，Apache-2.0），优先复用系统 Chrome/Edge | 与 sidecar 同语言；`sync_playwright` + `page.content()` 喂回 Trafilatura | `[官方]` trafilatura/playwright 文档 |
| 图片下载 | httpx 带 `Referer: <文章URL>` 抓图 | 防盗链按 Referer 判定，补齐即过 | `[官方]` MDN Referer + `[推断]` 工程惯例 |
| 输出 | 自定义 `blocks` 数组 schema（§6） | 位置 = 数组序；对齐 Transly Document→Segment→TextBlock 模型 | `[推断]` |

**一句话**：正文提取是成熟问题，Trafilatura 一个库覆盖 90% 需求（含元数据/评论/懒加载图片/robots 礼貌），真正难的是三条硬边界——**SPA 动态渲染、CSS 背景图与 canvas 这类不在 `<img>` 里的图、防盗链**。这三条各自要单独处理，且都只能「尽力 + 降级」，无法保证通用成功。

---

## 1. 正文提取器对比（Readability / Trafilatura / Boilerpipe）

### 1.1 三库逐项对比

| 维度 | Trafilatura | Readability.js | Boilerpipe |
|---|---|---|---|
| 语言 | Python（+CLI） | JavaScript（Node 需 jsdom） | Java（Python 移植 boilerpy3） |
| 许可证 | Apache-2.0（<1.8.0 为 GPLv3+） | Apache-2.0 | 「Other」 |
| 维护度 | 活跃（2026，v2.3/2.4） | 活跃（Mozilla） | 停更（Google Code 迁移中，README 自述 WIP） |
| 算法 | 规则（XPath）+ readability/jusText fallback 级联 | 启发式打分（nbTopCandidates、charThreshold=500） | 文本块密度规则（TextBlock 分类器） |
| 元数据 | title/author/date/sitename/image/language/categories/tags | title/byline/siteName/lang/publishedTime/excerpt/dir | 无 |
| 评论 | 内建（include_comments） | 无 | 无 |
| 图片 | 内建（含懒加载属性） | 依赖 content HTML 再自抓 | 有 ImageExtractor（弱） |
| 输出格式 | txt/md/json/csv/xml/xmltei | 结构化 JS 对象 | 文本 |
| 礼貌/robots | 内建（robots.txt + Crawl-delay + sleep + UA 轮换） | 无 | 无 |

### 1.2 基准数据（Trafilatura 官方评测，2026-10-02，990 文档）

主文提取 F-Score（precision×recall 平衡）：

| 库 | Precision | Recall | F-Score |
|---|---|---|---|
| **trafilatura 2.3.0 standard** | 0.906 | 0.946 | **0.926** |
| trafilatura precision | 0.924 | 0.921 | 0.922 |
| readability-lxml 0.9 | 0.892 | 0.817 | 0.853 |
| news-please 1.6.16 | 0.932 | 0.757 | 0.836 |
| boilerpy3 1.0.7 | 0.818 | 0.796 | 0.807 |
| goose3 3.1.22 | **0.936** | 0.713 | 0.810 |

`[官方]` 来源：trafilatura.readthedocs.io/en/latest/evaluation.html。要点：goose3 精度最高但召回塌方（只抓标题党式短正文）；boilerpy3 在部分页面直接报错（容错差）；Trafilatura 是精度/召回最平衡的。

> 注：基准里测的是 `readability-lxml`（Python 移植），不是 Readability.js 本体；但 Trafilatura 的 fallback 级联内部就嵌了一份 readability 移植，等于「readability 作为兜底」已经包含在内。`[官方]` extraction-overview。

### 1.3 为什么是 Trafilatura（而非裸 Readability.js）

1. **语言对齐**：sidecar 是 Python（07 分册），Trafilatura 直接 `pip install` 即用；Readability.js 要在 Python 里调需经 jsdom/Node 桥接，多一层进程边界。`[推断]`
2. **一站式**：元数据、评论、图片、robots 礼貌、UA 轮换、cookie、SSRF 防护全内置，不用自己拼 httpx + 解析 + robotparser。`[官方]`
3. **降级链已内建**：主规则 → readability → jusText → baseline → recall 五级级联（§2），单库即覆盖「简单页到难页」。`[官方]`

---

## 2. 广告/导航/评论过滤机制

### 2.1 各库怎么做

- **Trafilatura**：清洗阶段先删 `<script>/<style>/<nav>/<footer>` 等，再用 XPath 规则定位主内容元素，剪掉 link-heavy 段落；`MANUALLY_CLEANED`（整块删）/`MANUALLY_STRIPPED`（去标签留文字）两张列表可自定义。`[官方]`
- **Readability.js**：对候选节点打「内容分」，用 link density（链接密度）判「shadiness」剔除导航/相关阅读；`linkDensityModifier` 可调阈值。`[官方]`
- **Boilerpipe**：把 DOM 切成 TextBlock，按词数/链接密度规则分类（`DensityRulesClassifier`、`NumWordsRulesClassifier`）决定 content/boilerplate。`[源码]` 包结构。

### 2.2 Trafilatura 五级 fallback 级联

```
清洗 → 规则主提取 → 对比 readability → 对比 jusText → baseline 兜底 → recall 升级
```

- `favor_precision=True`：更激进剪评论/链接段，跳过 baseline/recall（正文更干净）。
- `favor_recall=True`：放松链接密度阈值、保留列表/尾段（正文更全、可能带噪）。
- `include_comments` 默认开（论坛页评论即正文，自动识别）；`include_tables` 默认开。

`[官方]` extraction-overview。**对 Transly 的建议**：阅读模式用 `standard`；「正文更干净」诉求用 `favor_precision`；翻译完整性诉求用 `favor_recall`——三个模式并存，让用户可选，比只锁一个更稳。`[推断]`

---

## 3. SPA 动态渲染：是否需要 headless Chromium

### 3.1 事实：Trafilatura/Readability 都不执行 JS

官方 troubleshooting 原文：「Trafilatura works on raw HTML. If a page uses JavaScript to render its content, render it first with a browser automation library and pass the resulting HTML to `extract()`」。`[官方]`

Readability.js 同理：它只吃 DOM，Node 下用 jsdom 且官方「strongly recommend」禁掉 jsdom 的脚本执行（安全）。`[官方]` README。

**结论**：SPA（React/Vue/Angular 客户端渲染、内容由 XHR/fetch 填充）必须 headless 渲染；纯服务端渲染（SSR）的博客/新闻页不需要，raw HTML 足够。`[官方]+[推断]`

### 3.2 静态 vs 动态判定（不盲目开浏览器）

开 Chromium 代价高（见 3.3），应先静态尝试、命中 SPA 信号再升级。判定启发式（按成本递增）：

1. **提取结果为空/过短**：`extract()` 返回 `None` 或字数 < `MIN_OUTPUT_SIZE` → 疑似 JS 渲染。`[官方]` troubleshooting 排查顺序第 2 条。
2. **raw HTML 正文近零 + 框架空壳**：`<div id="root">`/`<div id="app">` 内无文本、大量 `<script type="module">` → SPA 强信号。`[推断]`
3. **已知 SPA 域名清单**：维护一份「必用浏览器」的域名表（部分新媒体站）跳过静态尝试。`[推断]`

### 3.3 headless 方案与体积代价

| 方案 | 体积 | 说明 |
|---|---|---|
| Playwright + 捆绑 Chromium | **~150MB+** 二进制 | 最简单，但桌面安装包暴涨，与 07 分册「Tauri 轻量」目标冲突 |
| Playwright `channel="chrome"`（mac）/`channel="msedge"`（Win） | **0**（复用系统浏览器） | 推荐默认；系统必装 Chrome/Edge，走 CDP 免捆绑 |
| nodriver（undetected Chrome）+ browserforge（指纹） | 复用系统 Chrome | Trafilatura 官方点名的「绕过检测」方案，付费墙/反爬站用 |

> **实施后更正（2026-12-09）**：上一行的「0」只算对了浏览器本体，算漏了 Playwright 自己的驱动。
> Python 版 Playwright 无论 `channel` 指向谁，都会随包带 `playwright/driver/node`（macOS arm64 实测 140 MB，
> 整个 `playwright` 目录 154 MB），占当时 340 MB 安装包的 45%。实测还发现 `wait_until="networkidle"`
> 会在延迟渲染的页面上提前返回骨架 DOM。因此实现改为直接用系统 Chrome/Edge 的 DevTools Protocol
> 渲染（`engine/transly_engine/web/cdp.py`），不引入任何浏览器或自动化驱动；渲染完成信号改为
> 「`load` 之后可见文本稳定 0.6 秒」，并用正文长度增长避免读到骨架。
> 原始方案对比保留在此，作为「体积结论必须按最终产物实测」的案例。

`[官方]` playwright.dev（Chromium/WebKit/Firefox 多引擎、headless）、trafilatura troubleshooting（nodriver/browserforge 原文）。

**SPA 渲染「何时算完」**：`page.goto()` 只等 `load` 事件，SPA 内容在其后异步填充。Playwright 官方：「There is no way to tell that the page is loaded」。务实做法：`wait_until="networkidle"` 或等一个正文选择器出现，再加固定短延时。`[官方]` playwright navigations 页。这是「尽力」而非「保证」，需真机校准延时。`[推断]`

---

## 4. 懒加载与图片提取

### 4.1 各类图片来源与覆盖情况

| 来源 | 是否在 `<img>` 内 | 提取难度 | 备注 |
|---|---|---|---|
| `src` | ✓ | 易 | 直接读 |
| `data-src` / `data-lazy-src` / `data-original` / `data-srcset` | ✓（属性） | 易 | **Trafilatura ≥2.4.0 已内置**解析这些懒加载属性 |
| `srcset` + `sizes` | ✓（属性） | 易 | Trafilatura 已内置；选最大档或按 sizes 选 |
| `<picture>` + `<source>` | ✓ | 易 | Trafilatura 已内置 |
| `<noscript>` 里的 `<img>` | ✓ | 易 | Trafilatura 已内置（懒加载降级兜底） |
| `loading="lazy"` | ✓ | 无影响 | 只是浏览器行为提示，URL 本就在 HTML 里，提取无碍 |
| **CSS `background-image`** | ✗（内联 style/样式表） | 中 | Trafilatura 不覆盖；需自解析 style 属性与 `<style>`/外链 CSS |
| **`<canvas>`** | ✗（JS 像素数据） | **难/不可** | HTML 里只有空 canvas，像素由 JS 绘制，静态提取必然拿不到；需浏览器执行 JS 后截图或读 canvas.toDataURL |

`[官方]`：懒加载属性支持见 trafilatura usage-python「include_images：also from lazy-loading attributes, srcset, <picture> and <noscript>」；`loading=lazy`/srcset/picture 机制见 MDN。

### 4.2 `include_images=True` 的输出形态

图片渲染进**所有**输出格式：txt/markdown/json 里是内联 `![alt](src)`，xml/xmltei 里是 `<graphic>` 元素（携带 alt/src/title）。`[官方]` FAQ「Images render in every output format once include_images=True」。但要拿到「图片 URL + alt + 位置」的结构化列表，用 `bare_extraction()` 返回的 `Document` 对象更直接（见 §6）。`[推断]`

### 4.3 CSS background-image 与 canvas 的处理

- **background-image**：在清洗后残留的 DOM 上遍历 `[style*="background-image"]` 与 `<style>`/外链 CSS 的 `url(...)`，正则抽 URL，按「正文容器内 + 非重复背景图」过滤掉 logo/装饰。覆盖率低、误报多，列为尽力项。`[推断]`
- **canvas**：只能在浏览器上下文里 `canvas.toDataURL()` 或对元素截图。属「动态渲染」路径的加分项，不进静态主链路。`[推断]`

### 4.4 防盗链（hotlink protection）与图片下载

机制：图片 CDN 读请求的 `Referer` 头，非白名单域（如非文章所在域名、或为空）直接返回 403/占位图。`[官方]` MDN Referer 文档（Referer 用于「identify referring pages」）。

**下载方案**：抓图时显式带 `Referer: <文章URL>`（或用 `Referer: <origin>`），多数防盗链即放行。`[推断]` 工程惯例，需真机验证特定 CDN（如微博/公众号/知乎图床的签名 URL 可能还需其它参数）。两条补充：

1. **图床签名/过期 URL**：部分 CDN 的图片 URL 带时效签名（`?x-expires=...&x-signature=...`），必须「页面上那一刻的原 URL」尽快下载，缓存图片而不要缓存 URL。`[推断]`
2. **浏览器路径天然过防盗链**：走 Playwright 渲染时，用页面上下文（`page.evaluate` fetch / request 对象带页面的 cookie 与 referrer）抓图，防盗链与登录态图床一起解决，但更重。`[推断]`

---

## 5. 登录墙/付费墙、robots/ToS、频率限制

### 5.1 robots.txt / ToS（合规底线）

- **robots.txt**：Trafilatura 内建遵守（`focused_crawler` 读 robots + `Crawl-delay`），等价 `urllib.robotparser`。但 Transly 是**用户单次贴 URL** 的抓取，不是爬虫遍历，robots 主要约束「自动发现/批量抓」，单条用户请求遵循与否属于「用户点击该链接」的行为，风险远低于爬虫。`[官方]`+`[推断]`
- **ToS**：不得绕过付费墙/登录墙自动抓取受版权保护内容（见 5.2），不得大规模镜像。Transly 定位「个人阅读 + 翻译」应限制为**用户有权访问的内容**。`[推断]` 需法务复核（与 06/08 分册的视频/敏感内容合规同一口径）。

### 5.2 登录墙/付费墙

| 类型 | 技术判断 | 建议 |
|---|---|---|
| Cookie 墙（GDPR 弹窗/年龄确认） | Trafilatura 支持 `COOKIE` / `COOKIE_FILE`（Netscape 格式）注入 | 允许用户自备 cookie，或浏览器路径里自动点「接受」 |
| 登录墙（需账号） | 技术可过（注入用户 cookie），但内容受 ToS 保护 | 只允许「用户自己登录后的 cookie」抓「自己有权看」的内容 |
| 付费墙（paywall） | Trafilatura 官方点明「可结合浏览器自动化 + paywall-bypass 扩展」`[官方]` | **不建议内置绕过**；正确姿势是让用户已购/已订阅时贴内容或导 cookie；绕过属灰色地带且有法律风险 |

`[官方]` troubleshooting「A browser automation library can also be combined with a paywall-bypass extension to handle cookie walls and paywalls」——官方只陈述技术可能，不代表合规背书。`[推断]`

### 5.3 频率限制与封禁

- **单用户单次抓取**：频率风险低，但同一个站连续多篇仍可能触发限流。Trafilatura 内置 `SLEEP_TIME`（默认 5s）、`Crawl-delay`、UA 随机轮换、URL 去重。`[官方]`
- **被 UA 封禁**：`USER_AGENTS` 配置自定义 UA（每请求随机取一条）。`[官方]` settings。
- **被 IP 封禁**：官方明说「download functions do not bypass such restrictions」，需 `--input-dir` 本地再处理或换 IP。`[官方]`
- **SSRF 防护**：默认 `SSRF_PROTECTION=on`，阻断 localhost/内网 IP（防用户贴 `http://127.0.0.1/...` 打内网）。**Transly 必须保持开**，这是桌面工具的安全关键。`[官方]` settings。
- **INSECURE_SSL_FALLBACK**：默认 on（证书错重试无校验），有被中间人读 cookie 的风险，个人工具可保留但建议提示。`[官方]`

---

## 6. 输出 schema

对齐 00 分册的 `Document → Segment → TextBlock → BBox → Translation` 模型。链接功能产出的「正文」必须是**有序块**，图片位置 = 块在数组中的下标，阅读模式按序重排、图片回填按位置插回。`[推断]`

```json
{
  "url": "https://example.org/post/1",
  "title": "文章标题",
  "author": "作者",
  "date": "2026-12-04",
  "sitename": "Example",
  "language": "zh",
  "description": "摘要",
  "main_image": "https://example.org/og.jpg",
  "blocks": [
    {"type": "heading", "level": 2, "text": "小节标题"},
    {"type": "paragraph", "text": "正文段落…", "links": [{"href": "…", "text": "锚文本"}]},
    {"type": "list", "ordered": false, "items": ["项1", "项2"]},
    {"type": "quote", "text": "引文"},
    {"type": "code", "language": "python", "text": "print(1)"},
    {"type": "table", "rows": [["a","b"],["1","2"]]},
    {"type": "image", "src": "https://example.org/img.jpg", "alt": "图说", "title": "图片标题"}
  ],
  "comments": ["评论1", "评论2"],
  "raw_html": null
}
```

字段来源对照（`[官方]` trafilatura metadata 表 + Readability parse 返回）：

| schema 字段 | Trafilatura `Document` | Readability `parse()` |
|---|---|---|
| title / author / date / sitename / language / description | title / author / date / sitename / language / description | title / byline / publishedTime / siteName / lang / excerpt |
| main_image | image（OG/meta/JSON-LD） | 需自抓 content 首图 |
| blocks | 需从 text + `include_links`/`include_images` 重组 | content（HTML）+ serializer=identity 可拿 DOM |
| comments | comments | 无 |

**落地建议**：用 `bare_extraction(html, with_metadata=True, include_images=True, include_links=True)` 拿 `Document`，再按 `<p>/<h*>/<li>/<blockquote>/<pre>/<img>` 结构切 `blocks`；比直接吃 JSON 字符串更可控，且能拿到图片的 `alt/src/title` 与顺序。`[推断]`

---

## 7. 推荐栈与失败降级链

```
用户贴 URL
  │
  ├─ [0] 前置：robots.txt 校验 + SSRF 校验（Trafilatura 内建）→ 违规则拒
  │
  ├─ [1] 静态提取（默认，轻量）
  │      fetch_url() → extract()/bare_extraction(standard, include_images=True)
  │      → 成功且 ≥ MIN_OUTPUT_SIZE → 出 schema
  │
  ├─ [2] 失败降级：SPA 动态渲染
  │      Playwright(channel=系统 Chrome/Edge) → page.goto(networkidle) → page.content()
  │      → 喂回 extract() → 出 schema
  │
  ├─ [3] 图片下载（与正文解耦，异步）
  │      httpx 带 Referer:<文章URL> 抓 blocks[].image.src
  │      → 失败(403防盗链/签名过期) → 浏览器上下文抓 / 标记缺失占位
  │
  └─ [4] 兜底：正文仍为空
         html2txt()（全页文本）→ 或提示「无法提取，请粘贴正文」让用户手动输入
```

- **静态优先**：90% 的博客/新闻/技术文 raw HTML 足够，零额外体积、秒级。`[推断]`
- **动态按需**：只在 SPA 信号（§3.2）触发，且复用系统浏览器避免打包 Chromium。`[推断]`
- **图片不阻塞正文**：图片下载失败只降级占位，不影响正文翻译与阅读模式。`[推断]`
- **正文失败不硬报错**：最终兜底是「请用户粘贴正文」，因为有些页面（纯 canvas 漫画站、强反爬）技术上拿不到，硬抓无意义。`[推断]`

---

## 8. 仍需真机复测项

1. **懒加载属性覆盖实测**：用真实含 `data-src`/`data-srcset`/`<picture>` 的页面验证 Trafilatura ≥2.4.0 的图片提取是否全覆盖，还是部分属性仍需自解析。`[待测]`
2. **防盗链抽样**：微博/公众号/知乎/B站等国内图床，带 `Referer` 是否稳定 200；签名 URL 的时效窗口多长，决定「抓图要抓多快」。`[待测]`
3. **SPA 渲染延时校准**：`networkidle` vs 固定延时 vs 等选择器，在 3–5 个真实 SPA 站上比较「渲染完整性 vs 耗时」的拐点。`[待测]`
4. **系统浏览器复用可行性**：macOS `channel="chrome"` / Windows `channel="msedge"` 在无该浏览器时如何优雅降级（提示装 Chrome，还是回退捆绑 Chromium）。`[待测]`
5. **`favor_precision` vs `favor_recall` 在日中/英中内容上的主观差异**：基准集偏欧语，中文长文/日文博客的干净度需人工抽样确认默认档。`[待测]`
6. **canvas 内容占比抽样**：多少比例的「漫画/信息图」页面是 canvas 绘制、静态提取必然拿不到，据此决定是否值得投入「浏览器截图兜底」。`[待测]`
7. **ToS 合规口径**：付费墙/登录墙内容「用户自备 cookie 抓自己有权看的内容」这条边界，需法务确认是否可写进产品文案。`[待确认]`

---

## 附：一手来源清单

- Trafilatura 文档（trafilatura.readthedocs.io）：index（Apache-2.0/功能）、evaluation（2026-10-02 基准）、extraction-overview（五级级联/元数据源）、usage-python（include_images/懒加载属性）、settings（UA/COOKIE/SSRF/SLEEP_TIME）、downloads（robots/Crawl-delay/礼貌）、troubleshooting（「Page requires JavaScript」+ Playwright/nodriver/browserforge + paywall-bypass）、faq（图片输出形态）
- Mozilla Readability（github.com/mozilla/readability）：Apache-2.0、parse() 返回字段、jsdom 用法、DOMPurify 安全建议
- Boilerpipe（github.com/kohlschutter/boilerpipe）：Java、「Other」许可证、Google Code WIP 迁移自述、TextBlock/分类器包结构
- MDN：Lazy loading（`loading` 属性）、Responsive images（srcset/sizes/picture）、Referer 头（防盗链机制）
- Playwright（playwright.dev）：多引擎/headless、navigations（「无信号判断页面已加载」、networkidle）
