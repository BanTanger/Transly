# UI 设计语言（镜像）

本目录是 `/Users/zz/DesignProto/transly/handoff/` 的只读镜像，随设计包一起版本化，方便实施者与 agent 在仓库内直接读取。

- `DESIGN.md`：产品原则、信息架构、屏幕契约、排版、动效、禁止项。
- `tokens.css`：六套主题的语义变量，组件只能引用变量。
- `components.md`：十个组件的结构与状态。
- `CHECKLIST.md` / `scripts/check-design.sh`：交付前自检。
- `ONE-PAGER.md`：给无法读文件的会话用的单页版。

可点原型与截图不随仓库分发，仍在 `DesignProto/transly/`（`index.html`、`shots/`）。本目录不参与产品构建，也不得整份拷进 `frontend/`；实施时按 `DESIGN.md` 重写组件。
