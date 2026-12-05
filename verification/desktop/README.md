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

## 当前冻结（964ef30）

本次在合并头 `964ef3005e4c7319ecc0a6097ba3ddcb6808161a` 上重新冻结 A/B，
取代 `f43c0f6` 的旧证据（旧证据已作废）：

| 变体 | build_id | artifact_sha256 |
|---|---|---|
| A | `964ef3005e4c-release-20261205T195513Z` | `7a38ec2ab65413cd685c59ef1f92ac52d6710a9270f78de516fd33a249ab8bda` |
| B | `964ef3005e4c-release-20261205T200000Z` | `4670c53d2056f1dccf1bb2370c758210bfa866fcb14a71a44c007b3a8a4136b5` |

本 README 与 `e2e/` 的更新是 evidence-only 提交：冻结包 zip 字节、A/B
SHA-256 与 `frozen-packages.json` 均未变。

## E2E（964ef30，variant-A）

五个套件的机器可读报告在 `e2e/`，由 `frontend/tests/e2e-runner/host.mjs`
在冻结包 A 上生成。报告里 `ok` 是三态：`true` = PASS，`false` = FAIL，
`null` = NOT VERIFIED（环境阻止观测，不是产品失败）。套件整体结论为
UNVERIFIED 时仍可能有 FAIL 门；下表逐门列出。

| 套件 | 报告 | PASS | FAIL | NOT VERIFIED |
|---|---|---|---|---|
| host | `e2e/host-report.json` | H0–H4, H7 | — | H5, H6（会话锁定；`screencapture -l <window>` 报 `could not create image from window`） |
| preferences | `e2e/preferences-report.json` | H0, H0b, H1, H7 | H2（实测 648×470，期望 720×520） | H3, H4, H5 theme heading, H5 theme grid, H6（会话锁定） |
| glossary-history | `e2e/glossary-history-report.json` | G0–G4, G6 | — | G5（会话锁定；AX `list-buttons` 无 术语/历史） |
| quick-result | `e2e/quick-result-report.json` | Q0–Q4, Q8 | — | Q5（会话锁定；AX `texts` 超时）, Q6（无 OCR 模型/真实屏幕区域）, Q7（无窗口交互） |
| speech | `e2e/speech-report.json` | S0–S2 | — | S3–S7（无真实音频设备/OCR 模型或窗口观测） |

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

重冻结于 `964ef30` 后，`--launch` 启动的冻结包实际创建了 `logs/` 与
`crashes/`，包级 acceptance 3 为 **PASS**：

- `logs/` 存在，写入结构化白名单日志（`diagnostics_ready` + `job_host ready`，
  字段仅 `timestamp/level/component/code/build_id/session_id/…`）。
- `crashes/` 目录存在（干净启动无崩溃，故为空）。
- 轮转与保留上限由 `src-tauri/src/logging.rs` 的可注入上限单元测试证明
  （2 MiB × 5 × 7 天；崩溃 10 × 30 天；7 项测试全部通过）。
- 旧的 NOT IMPLEMENTED / 待重冻结结论已作废（`evidence.json` 的
  `log_rotation.supersedes` / `crash_retention.supersedes` 已指向新证据）。
