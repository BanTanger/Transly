# 业界怎么把设计语言交给模型

## 结论

主流做法不是“写一份大文档”，而是四层：

1. **Token 单一来源**：颜色、间距、圆角、动效写成机器可读的 token，组件只能引用。
2. **仓库级上下文**：`AGENTS.md` / `CLAUDE.md` 给入口，Skill 用“元数据 → 正文 → 参考文件”三级加载。
3. **设计到代码的桥**：Figma MCP / Code Connect 取真实变量与组件，或维护组件注册表。
4. **可执行的护栏**：设计 lint、硬编码扫描、截图回归，代替“请保持风格一致”这种口头要求。

## 证据

| 做法 | 来源 | 关键点 |
|---|---|---|
| Token 标准 | [DTCG](https://www.designtokens.org/) | 颜色、间距、字号是不可再分的 token，跨工具共享 |
| Token 编译 | [Style Dictionary](https://styledictionary.com) | 一份 token 输出 CSS / iOS / Android / JS |
| 仓库上下文 | [agents.md](https://agents.md) | 给 agent 一个固定入口，写命令、约束、PR 规则 |
| 渐进披露 | [anthropics/skills](https://github.com/anthropics/skills) | 元数据约 100 词常驻；SKILL.md 触发时加载（<500 行）；references/scripts 按需 |
| 设计到代码 | [Figma MCP](https://github.com/figma/mcp-server-guide) | 抽取变量、组件、布局；Code Connect 复用真实组件 |
| 设计 lint | [impeccable](https://impeccable.style) | 62 条规则检测模板感、对比度、间距等问题 |

视觉回归（Storybook + Chromatic 或 Playwright 截图对比）是常见补充，本次未单独验证，按行业惯例使用。

## 这套 handoff 怎么分层

| 层 | 文件 | 约 token | 何时加载 |
|---|---|---|---|
| 0 元数据 | `SKILL.md` frontmatter | 80–120 | 常驻，用于触发 |
| 1 触发正文 | `SKILL.md` | 900 | 命中设计任务时 |
| 2 结构与原则 | `DESIGN.md` §1–4、§12–13 | 1.5k | 每次实现前 |
| 3 Token | `tokens.css` | 1.2k | 写样式前 |
| 4 组件契约 | `components.md` 单节 | 300–900 | 写该组件前 |
| 5 无文件降级 | `ONE-PAGER.md` | 1k | 对方不能读文件时整份粘贴 |
| 不加载 | `/Users/zz/DesignProto/transly/index.html` + `app.css` + `app.js` | 约 40k | 只作为参考，按需用浏览器打开 |

原则：**常驻只放触发词，正文按需读，校验交给脚本**。

## 为什么不让对方读原型代码

原型是 162 KB 的单页演示，包含六套主题、五种布局、状态机。整份读会占掉大量上下文，
而且会把演示代码当成生产规范。正确用法是：

- 读 `DESIGN.md` 的结论。
- 读 `tokens.css` 的变量。
- 看 3 张截图建立视觉印象。
- 需要交互细节时用浏览器打开原型，按标签页点，而不是把源码塞进上下文。

## 迭代怎么保持不跑偏

1. 新需求先判断属于哪个屏幕与组件，再读对应契约。
2. 只允许改 token 或复用组件；新组件先补 `components.md`。
3. 交付前跑 `scripts/check-design.sh`，再跑 `impeccable detect`。
4. 截图与 `shots/27-33` 对比，至少覆盖首页、结果、设置。
5. 设计变更单独提交，一次只改一个维度，方便回退。
