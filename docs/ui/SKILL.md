---
name: transly-design
description: Transly 翻译客户端的设计语言与前端实现规范。任何为 Transly 新增或修改界面的工作都必须先读它，包括页面、组件、样式、主题、动效、布局、文案，以及“照着这个原型实现”“优化界面”“加一个设置项”这类请求。它规定启动器优先的信息架构、六套主题 token、组件契约和验收命令。即使任务没有点名设计，只要产物是 Transly 的界面，就使用本技能。
---

# Transly 设计语言

## 目标

让任何模型产出的 Transly 界面，和原型 `/Users/zz/DesignProto/transly/index.html` 是同一套语言：
启动器是唯一常驻页面，结果以文档呈现，设置与历史是浮层，颜色和动效只来自 token。

## 读取顺序（省上下文）

按需读，不要一次全读：

1. 永远先读 `DESIGN.md` 的第 1–4 节和第 12–13 节（约 4k 字符）。这决定结构。
2. 写任何样式前读 `tokens.css`，只用其中的变量。
3. 写某个组件前，只读 `components.md` 里对应的一节。
4. 需要视觉对照时，打开 `/Users/zz/DesignProto/transly/shots/27-33` 的截图；不要整份读 `/Users/zz/DesignProto/transly/index.html`（约 70KB）。
5. 需要看真实交互时，用浏览器打开 `/Users/zz/DesignProto/transly/index.html`，按 `?tab=layouts` 操作。

## 硬规则

- 首页 = 启动器：输入框 + 六个模式 + 三条最近记录。禁止加常驻侧栏或卡片墙。
- 任务在首页原地展开为进度卡；完成后整窗切成结果文档；返回键回首页。
- 结果页默认只有文档。语言、烧录、导出放进右侧 296px 检查器，按需滑出。
- 设置是 720×520 浮层，左侧五类，开关即时生效；不要做成整页。
- 历史是 `⌘J` 可搜索面板；不要分页，不要批量操作。
- 只用 `tokens.css` 的语义变量。组件里不写 hex、圆角、时长。
- 一个强调色，只用于当前状态、主按钮、进度。
- 动效只改 `transform` / `opacity` / `filter`；160ms 按压，200–300ms 进场，460ms 抽屉。
- 界面中文；SRT / ASR / OCR / mp3 等技术词保留。
- 主题只换 token 与少量圆角/字族，不换结构。

## 工作流

1. 判断屏幕类型：启动器 / 结果 / 检查器 / 偏好 / 历史。
2. 在 `components.md` 找对应契约，复用它，不新造一套。
3. 用 `tokens.css` 的变量写样式；新增 token 先改 tokens 并说明用途。
4. 写完对照 `CHECKLIST.md` 自检。
5. 跑验证：
   ```bash
   # 在技能目录内执行；仓库集成时换成 handoff/scripts/check-design.sh
   bash scripts/check-design.sh <目标目录>
   npx -y impeccable@latest detect <目标目录>
   ```
6. 截图确认，至少覆盖首页、结果、设置三个状态。

## 不要做

- 不把原型 HTML/CSS 整份拷进生产代码，它是参考实现。
- 不新增第二套设计语言、第二个强调色、第二套圆角。
- 不为了“更丰富”加装饰卡片、渐变文字、自动轮播。
- 不把低频设置塞进主流程。

## 文件

| 文件 | 用途 | 何时读 |
|---|---|---|
| `DESIGN.md` | 原则、信息架构、屏幕契约、排版、动效、禁止项 | 每次 |
| `tokens.css` | 六套主题的语义变量 | 写样式前 |
| `components.md` | 十个组件的结构与状态 | 写组件前 |
| `CHECKLIST.md` | 12 条验收 + 命令 | 交付前 |
| `/Users/zz/DesignProto/transly/shots/27-33` | 启动器六态截图 | 需要对照时 |
| `/Users/zz/DesignProto/transly/index.html` | 可点原型 | 需要看交互时，按需打开 |
