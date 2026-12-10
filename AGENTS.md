# Transly / 译界

跨平台翻译工具：视频字幕、音频、网页正文、实时语音、图片/漫画、视频 ASR。
四端：Windows、macOS、Android、Web。

## Agent skills

### Issue tracker

Issues and specs live as GitHub issues in `BanTanger/Transly`, managed with the `gh` CLI.
See `docs/agents/issue-tracker.md`.

### Triage labels

Five canonical triage roles: `needs-triage`, `needs-info`, `ready-for-agent`,
`ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` + `docs/adr/`. See `docs/agents/domain.md`.

## Agent mode

非平凡任务（多文件改动、迁移、定位不清的 bug）先读 `skill://poteto-mode`，按它匹配的 playbook 执行；它负责读原则、开子代理和验证。简单问答、单命令操作不触发。

## Gates

推送前跑 `python3 scripts/gate.py --all`；CI 跑的是同一条命令（`.github/workflows/verify.yml`），
所以本地绿就等于 PR 绿。新增检查只加一行 `GATES`，不要在 CI 里再写一份命令。

## Rules and what enforces them

只收录“没有检查就会重复犯”的规则。判断类规则留在 `poteto-mode`，不在这里重复。

| 规则 | 执行者 |
|---|---|
| 测试替身只放在 `cfg(any(test, feature = "fixture"))` 后面；发布包不得启用任何 crate 的 `fixture` feature | 编译期 `cfg` 门（`crates/capture/src/fixture.rs`）+ `scripts/check-dependencies.py` 检查 `cargo tree -p transly-app -e features` |
| 跨语言契约、UI/Stage 注册表、模型目录只能由生成器产出，禁止手改 | `scripts/gate.py` 跑 `generate-contracts/check.py`、`generate-ui-registry.py --check`、`generate-pipeline-registry.py --check`、`build-model-catalog.py --verify --offline` |
| 分层：`transly-core` 不依赖 Tauri/SQLite/同层 crate；frontend 的 feature 不互相 import；前端不引入 UI 框架 | `scripts/check-dependencies.py`（含 `--self-test` 的植入违规用例） |
| 包审计只认“由被审提交、干净工作树构建”的产物 | `scripts/audit-package.py` 的 `--expect-commit`（默认 HEAD）与 `source_dirty` 检查 |
|测试必须在干净 checkout 上可跑；需要外部密钥/权重时显式跳过并写明原因，不得假装通过|`scripts/gate.py` 跑全量测试；测试内的 `eprintln!` 跳过 + `TRANSLY_*` 前提|
| 产品版本只由 `scripts/set-version.py` 写入（Cargo.toml/Cargo.lock/tauri.conf.json/package.json/pyproject.toml 五处必须一致）|`scripts/gate.py` 的 `version` 门；合并 main 后由 `.github/workflows/release.yml` 自动升版并出双端包|
| 验证默认走无窗口 CLI（`transly-driver` / `cli.mjs`）；只有像素、布局、可访问性需要真实窗口，且必须先得到操作者同意|`.cursor/skills/verify-transly/scripts/verify.mjs` 的 `launch`/`journey` 在 `TRANSLY_VERIFY_GUI=1` 之前 exit 64；`scripts/cli.mjs` 是一条命令的无窗口路径|
|WebView 命令面只有一份来源：`command_specs/*.json`。`generate_handler!` 里的每个命令必须有 spec，每个 dispatch 命令必须被 `commands/mod.rs` 路由到 spec 声明的模块；前端只能通过 `frontend/src/ipc/tauri-invoke.ts` 调用 `TransportCommand`（生成命令 + `ui_invoke`/`ui_status`）里的名字，禁止直接 import `@tauri-apps/api/core`|`scripts/generate-ui-registry.py --check`（`ui-registry` 门，同时产出 `ui_registry_generated.rs` 与 `command-routes.generated.ts`）+ 前端 `TransportCommand` 类型 + `scripts/check-dependencies.py` 的 `check_tauri_invoke_imports` + `frontend/tests/ipc/commands.test.ts`|
|Rust 能返回的每个 `message_key` 必须在 `frontend/src/app/messages.ts` 有展示文案；feature 不得自建第二份目录|`scripts/check-message-keys.py`（`messages` 门）；例外写进脚本 `ALLOWED`，需原因、到期日、审批人|
|封闭失败词表（`VL_*`/`WEB_*`）的每个变体都必须映射到自己的展示文案，不得退回通用的 `stage.engine_transport`；映射不能有通配臂|`src-tauri/src/pipeline_dispatch.rs` 的穷尽 `match` + 迭代 `VideoLinkError::ALL`/`WebLinkError::ALL` 的测试（新增变体即失败）+ `scripts/check-message-keys.py` 要求文案存在|
|声明的 Rust 最低版本必须覆盖 `Cargo.lock` 里每个依赖的 `rust-version`；依赖抬高下限时在同一提交里显式改 `[workspace.package] rust-version`|`scripts/check-msrv.py`（`msrv` 门）|
|release 安装包不随包 llama.cpp 运行时，本地翻译由用户在「设置 → 模型与运行」点固定链接下载；smoke 包要暂存运行时也只允许 `llama-server`、它的共享库闭包和 `LICENSE`，整个发行版不得进包（每次更新的下载量就是用户等的时间）|`scripts/stage-llama-runtime.py`（`llama-staging` 门跑 `--self-test`）；`release.yml` 不再暂存运行时；`scripts/audit-package.py` 对缺失运行时放行、对残缺运行时仍失败|
|安装包体积是红线：`bundle.resources` 不得超过 200 MiB；不得随包任何浏览器自动化驱动（如 Playwright 的 `driver/node`）；同一文件不得以两份实体副本出现（要么用符号链接，要么只留一份）；提高上限必须在同一提交里写明原因|`scripts/audit-package.py` 的 `check_bundle_weight`（每次打包后跑 `--checks resources`）+ `packaging` 门：`test_the_bundled_automation_driver_stays_out`、`test_a_library_shipped_twice_fails`、`test_a_link_is_not_a_duplicate`|

新增规则时，先找“让错误写法编译不过”或“让 CI 失败”的执行者；找不到才写成上表之外的文档说明。

