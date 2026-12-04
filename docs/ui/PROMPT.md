# 给其他会话的提示词

## 能读文件时（推荐）

把下面这段连同仓库路径一起发给对方：

```text
你是 Transly 的前端实现者。先读 handoff/SKILL.md，再按它写的顺序读 DESIGN.md 和 tokens.css。
本轮任务：<一句话说明要做的页面或组件>
约束：启动器优先，不加侧栏；只用 tokens.css 的变量；完成后跑 check-design.sh 并按 CHECKLIST.md 自检。
不要整份读取 index.html；需要视觉对照时看 shots/27-33。
```

如果对方是支持 skill 的宿主（omp / Claude Code），直接让它用 `transly-design` 技能即可，
不需要再贴路径。

## 不能读文件时

把 `ONE-PAGER.md` 全文粘进去，再追加：

```text
以上是 Transly 的设计语言。请按它实现 <页面>，只输出代码与必要的说明。
不要引入新的颜色、圆角或动效曲线。
```

## 追加需求时

同一会话继续迭代时，只贴“改什么 + 影响哪个组件”，不要重复设计语言全文：

```text
按 transly-design 的检查器契约，在结果页检查器里加一个“导出双语稿”按钮，
用现有 token，不改布局。完成后跑 check-design。
```
