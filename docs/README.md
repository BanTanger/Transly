# Transly 文档索引

先看自己要做的事，再按对应顺序读。产品行为以 `spec.md` 为准，技术契约以 `tech-proposal.md` 与 `design/` 为准，调研只提供证据。

## 想快速理解产品

1. `product-walkthrough.md`：用大白话讲每个功能怎么用、软件做什么、边界在哪。
2. `ui/transly-demo/explain.html`：可点击的功能说明页，逐步播放输入、处理、结果与前后端职责。
3. `ui/transly-demo/index.html`：可操作的界面仿真。模型、捕获与网络都是模拟，页面有标识。

## 想知道结论从哪来

1. `product-decisions.md`：已确认、助手决定、仍待确认分开记录，避免把提问当批准。
2. `research-summary.md`：每份调研解决什么、结论是什么、哪些过期、哪些还待真机。
3. `research/`：原始调研。数字和推断只在这里查，不在规格里重写。

## 要实现

1. `spec.md`：用户可见行为与验收 P01–P29。
2. `backend-flows.md`：系统架构与六条功能链路，每步由谁执行、失败如何收口。
3. `tech-proposal.md`：模块、接口、选型与资源边界。
4. `design/15`–`22`：数据模型、模型管理、评测、视频、桌面集成、前端架构、画面字幕。
5. `implementation.md`：后端能力票、依赖与验收归属。
6. `implementation-frontend.md`：F01–F13 前端 PR 与每步验证。
7. `verification-plan.md`：真人素材的端到端场景。

## 要评审界面

1. `ui/DESIGN.md`、`ui/tokens.css`、`ui/components.md`：唯一设计语言。
2. `ui/acceptance-matrix.md`：本轮仿真的可观察断言。
3. `ui/transly-demo/README.md`：启动方式与模拟边界。

## 状态词

- **已定**：有用户确认或已闭合设计决策。
- **推断**：工程初值或保守收口，尚无实测。
- **待测**：需要真机、真实素材或真实模型才能回答。
- **模拟**：只在 Web 仿真中成立，不能当作生产能力。
