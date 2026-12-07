# 桌面验收证据（T28）

这里记录 T28 在冻结包上执行的权限 / 资源 / 隐私 / 故障场景证据。核心验证在
`tools/driver/src/scenarios/desktop.rs`（`desktop-acceptance` 场景）、
`tests/desktop/verify_frozen.py` 与 `tests/security/audit-evidence.py`；
本目录只存放**宿主侧证据**与复跑说明。`e2e/` 下的 E2E 报告随仓库提交（PR
正文引用的机器可读证据）；其余运行时产物不提交。

## 复跑

```bash
cargo run -p transly-driver -- scenario desktop-acceptance \
  --frozen-packages verification/packaging/frozen-packages.json \
  --evidence verification/desktop/darwin-aarch64 --launch
python3 tests/security/audit-evidence.py verification/desktop/darwin-aarch64
```

## 证据布局

`<device>/`（如 `darwin-aarch64/`）下生成：

- `evidence.json` —— 机器可读证据：每个冻结包的 SHA-256、build_id、OS、设备、
  codesign/DR/Info.plist/updater/build 核验结果，D01–D18 矩阵，日志/崩溃保留
  状态，以及 `--launch` 的干净安装握手 + 父死残留记录。
- `evidence.md` —— 同证据的人类可读摘要。
- `canary-audit.json` —— `audit-evidence.py` 的 canary / 残留 / 保留审计结果。
- `darwin-aarch64/variant-{A,B}/Transly.app` —— 从冻结 zip 解出的签名包（用于
  逐包核验，不提交）。
- `launch-stderr.log` —— `--launch` 捕获的 stderr（用于断言 `job_host_ready`）。

## 当前冻结（7742462）

本次在合并头 `77424623e2e105553d08553a0ec9fb38da64cc3d` 上重新冻结 A/B，
取代 `964ef30` 的旧证据（T30/T35 合并后旧冻结已作废）。A/B 为同一产品的两个
变体构建（build_id 仅时间戳不同）：

| 变体 | build_id | artifact_sha256 | manifest_digest |
|---|---|---|---|
| A | `77424623e2e1-release-20261205T215822Z` | `af0ad317bbeef841c9ca7d7878f79ff645f2c07ba26ac1310947765dfe88f438` | `sha256:d1634f6d9ff9f86a6273969b69f6148255f4cedcfeb70d80baf0e4eac008671c` |
| B | `77424623e2e1-release-20261205T220003Z` | `28cbe01f3ae639bd57dd37e6b14ec1d5834b2900859796b577ee61a850591c97` | `sha256:980082b0d3c0084c129a3e8d8421dda10e1ed06b940b58120cf7b0c4284edcf2` |

`--validate-frozen` 通过（`validate-frozen-packages: ok`，exit 0）。本 README
与 `e2e/` 的更新是 evidence-only 提交：冻结包 zip 字节、A/B SHA-256 与
`frozen-packages.json` 均为本次重新冻结的产物。

## E2E（7742462，variant-A，锁定会话）

五个套件的机器可读报告在 `e2e/`，由 `frontend/tests/e2e-runner/host.mjs`
在冻结包 A（`77424623e2e1-release-20261205T215822Z`）上生成。本次会话的
控制台处于**锁定**状态（`IOConsoleLocked=Yes`），窗口截图 / AX 门被环境阻止，
记为 `not_verified` 并写明 `screencapture -l` 或 AX 的确切失败原因，重跑一次
结果一致，不做假。报告里 `ok` 是三态：`true` = PASS，`false` = FAIL，`null` =
NOT VERIFIED（环境阻止观测，不是产品失败）。

| 套件 | 报告 | PASS | FAIL | NOT VERIFIED |
|---|---|---|---|---|
| host | `e2e/host-report.json` | H0–H4, H7 | — | H5, H6（锁定：`screencapture -l` 无法取窗口） |
| preferences | `e2e/preferences-report.json` | H0, H0b, H1, H7 | — | H2（锁定：窗口 bounds 量得 706×511 vs 契约 720×520，显示器处于非原生 1512×982@1x；配置未变，上一解锁运行量得 720×521）, H3–H6（锁定：`screencapture -l` 失败） |
| glossary-history | `e2e/glossary-history-report.json` | G0–G4, G6 | — | G5（锁定：AX 无 overlay 按钮） |
| quick-result | `e2e/quick-result-report.json` | Q0–Q4, Q8 | — | Q5（锁定：AX driver 超时）, Q6（无 OCR 模型/校准屏幕区域）, Q7（套件未驱动取消+迟到结果窗口交互） |
| speech | `e2e/speech-report.json` | S0–S2 | — | S3–S7（无真实音频设备/录音会话/OCR 模型/屏幕区域） |

在 `frontend/` 下复跑（`--out` 指向本目录的 `e2e/`）：

```bash
node tests/e2e-runner/host.mjs --suite host --app <Transly.app> --out ../verification/desktop/e2e
node tests/e2e-runner/host.mjs --suite preferences-desktop --app <Transly.app> --out ../verification/desktop/e2e
node tests/e2e-runner/host.mjs --suite glossary-history --app <Transly.app> --out ../verification/desktop/e2e
node tests/e2e-runner/host.mjs --suite quick-result --app <Transly.app> --out ../verification/desktop/e2e
node tests/e2e-runner/host.mjs --suite speech --app <Transly.app> --out ../verification/desktop/e2e
```

## 证据绑定与失效

每份证据绑定包 SHA-256、build_id、OS 与设备。任一包重新冻结会改变其
SHA-256 / build_id，对应 T28 证据失效，须重跑上述命令。证据不会声称
Windows / Intel / 真机 TCC 已验证；缺真机即标 NOT VERIFIED，不从终端代验 TCC。

## NOT VERIFIED

| 项 | 状态 | 原因 |
|---|---|---|
| Windows x86_64 | NOT VERIFIED | 无 Windows 宿主（NSIS currentUser 与干净用户 no-Python 启动未跑） |
| darwin x86_64 | NOT VERIFIED | 无 Intel macOS 宿主 |
| TCC 权限（屏幕录制 / 系统音频 / AX / 输入监控 / 麦克风） | NOT VERIFIED | 需真机手动授权与系统弹窗，不能自动授予 |
| 双屏负坐标 / DPI / 热插拔 | NOT VERIFIED | 无第二显示器 |
| 热键冲突 / 密码框划词 / 高权限窗口 | NOT VERIFIED | 需真实 GUI 跨权限窗口 |

## 包级验收（acceptance 3）：日志轮转 / 崩溃保留

重冻结于 `7742462` 后，`--launch` 启动的冻结包实际创建了 `logs/` 与
`crashes/`，包级 acceptance 3 为 **PASS**：

- `logs/` 存在（本次实测 5 个文件，最大 375 字节），写入结构化白名单日志
  （`diagnostics_ready` + `job_host ready`，字段仅
  `timestamp/level/component/code/build_id/session_id/…`）。
- `crashes/` 目录存在（干净启动无崩溃，故为空）。
- 轮转与保留上限由 `src-tauri/src/logging.rs` 的可注入上限单元测试证明
  （2 MiB × 5 × 7 天；崩溃 10 × 30 天；7 项测试全部通过）。
- 旧的 NOT IMPLEMENTED / 待重冻结结论已作废（`evidence.json` 的
  `log_rotation.supersedes` / `crash_retention.supersedes` 已指向新证据）。
