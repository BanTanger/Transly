# UI 设计语言（镜像）

本目录是 `/Users/zz/DesignProto/transly/handoff/` 的只读镜像，随设计包一起版本化，方便实施者与 agent 在仓库内直接读取。

- `DESIGN.md`：产品原则、信息架构、屏幕契约、排版、动效、禁止项。
- `tokens.css`：六套主题的语义变量，组件只能引用变量。
- `components.md`：十个组件的结构与状态。
- `CHECKLIST.md` / `scripts/check-design.sh`：交付前自检。
- `ONE-PAGER.md`：给无法读文件的会话用的单页版。

可点原型与截图不随仓库分发，仍在 `DesignProto/transly/`（`index.html`、`shots/`）。本目录不参与产品构建，也不得整份拷进 `frontend/`；实施时按 `DESIGN.md` 重写组件。

## 当前规格的 Web 仿真

`transly-demo/` 是按当前 `docs/spec.md` 重写的可操作仿真，不是旧四端原型的副本。

- `transly-demo/index.html`：启动器、六模式、结果文档、检查器、设置、历史、字幕条与模型管理。
- `transly-demo/explain.html`：独立功能说明页，逐步演示每个功能的输入、处理、结果与前后端职责。
- `transly-demo/catalog.js`：两页共用的功能目录，避免说明与仿真各写一份。
- `acceptance-matrix.md`：本轮实际点击验收的断言，不代替产品安装包验收。
- `verification-results.md`：22 项逐项结果、发现的问题与修复、截图与录像路径。
- `evidence/`：当前版本的截图、录像和后端流程图 SVG。

运行方式见 `transly-demo/README.md`。所有模型推理、原生捕获和网络访问在仿真中均为模拟，页面必须明确标注。
