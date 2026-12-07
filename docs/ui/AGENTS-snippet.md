## 设计语言

- 任何 Transly 界面改动，先读 `handoff/SKILL.md`，按其顺序读 `handoff/DESIGN.md` 与 `handoff/tokens.css`。
- 只允许 `tokens.css` 的语义变量；不新增第二套颜色、圆角或动效曲线。
- 结果页默认只有文档，选项走检查器；不要加常驻侧栏。
- 交付前跑：`bash handoff/scripts/check-design.sh <src 目录>`，必须通过。
