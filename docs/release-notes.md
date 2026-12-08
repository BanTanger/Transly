# Transly 发行说明（T30 · 冻结匹配发行物）

本文件是 T30 的交付摘要：汇总冻结包摘要、场景证据、许可清单与本地手动替换说明。
**不推送、不发布。** 真实模型权重与人工 golden 缺失，发行门未放行；本文件记录的是
被拒绝候选的证据与缺口，不是可放行的发行物。

## 状态

- **发行门**：`REFUSED` —— `scripts/release-gate.py` 拒绝放行，不产出可放行清单。
- **拒绝原因**（见 `.audit/t30/` 完整报告）：
  - `model_weights_missing` —— candidate 无 `model_files`，真实权重不在本机。
  - `missing_baseline` —— `bootstrap` full 未通过，`eval/baselines/` 无基线。
  - `corpus_gap` —— 人工录音（sub-15…sub-20）`pending_contribution`、CC0 签署
    `pending_operator_signoff`、60 条人工复核 pending。
  - `not_verified_backend` —— `windows-x86_64`、`darwin-x86_64` 标 `not-verified`。
  - `missing_human` —— 无 `human.jsonl` 绑定真实 `actual.json`。

## 冻结包摘要（964ef30）

| 变体 | platform/arch | build_id | artifact | SHA-256 |
|---|---|---|---|---|
| A | darwin-aarch64 | `964ef3005e4c-release-20261205T195513Z` | `artifacts/Transly-A.zip` | `7a38ec2ab65413cd685c59ef1f92ac52d6710a9270f78de516fd33a249ab8bda` |
| B | darwin-aarch64 | `964ef3005e4c-release-20261205T200000Z` | `artifacts/Transly-B.zip` | `4670c53d2056f1dccf1bb2370c758210bfa866fcb14a71a44c007b3a8a4136b5` |

- 安装路径 `/Applications/Transly.app`；数据根
  `~/Library/Application Support/com.transly.app`（程序包与数据根分离）。
- 签名：ad-hoc，无 Hardened Runtime，DR `designated => identifier "com.transly.app"`。
- `windows-x86_64`、`darwin-x86_64`：NOT VERIFIED（无宿主，见
  `verification/packaging/frozen-packages.json`）。

## 场景证据（T28，964ef30）

发布门读取 T28 冻结包证据 `verification/desktop/<device>/evidence.json`（由
`desktop-acceptance` 场景与 `audit-evidence.py` 生成，绑定当前 `source_commit` 与
逐包 build_id/SHA-256，含 D01–D18 矩阵）。`e2e/` 下的 T21–T23 UI 冒烟套件不是发布
证据，仅供参考（解锁桌面会话 `IOConsoleLocked=No`）：

| 套件 | 报告 | 结果 |
|---|---|---|
| host | `host-report.json` | H0–H7 PASS |
| preferences | `preferences-report.json` | H0/H0b/H1–H7 PASS（含 720×521 尺寸） |
| glossary-history | `glossary-history-report.json` | G0–G6 PASS |
| quick-result | `quick-result-report.json` | Q0–Q5,Q8 PASS；Q6/Q7 NOT VERIFIED |
| speech | `speech-report.json` | S0–S2 PASS；S3–S7 NOT VERIFIED |

NOT VERIFIED 项均为环境阻止观测（无 OCR 模型/校准屏幕区域/真实音频设备/录音会话），
不是产品失败。TCC 权限、双屏/DPI/热插拔、跨权限窗口仍 NOT VERIFIED，需真机手动授权。

## 许可清单

评测语料与原创素材以 **CC0-1.0** 提供（`eval/rights/licenses.json`，操作者签署
`pending_operator_signoff`）。模型权重许可（`catalog/models.json`）：

| 成员 | 许可 | 门禁 |
|---|---|---|
| qwen3-4b-q4_k_m / qwen3-8b-\* | Apache-2.0 | 无 |
| manga-ocr-base / rapidocr-ppocrv5-onnx | Apache-2.0 | 无（manga-ocr 衍生模型发布须注明 Manga109-s 使用） |
| lama-onnx | Apache-2.0 | 仅受控 ONNX 导出，上游 pickle 永不在用户机加载 |
| sensevoice-small-int8 | FunASR Model License 1.1（代码 MIT） | 保留模型名与署名 |
| silero-vad-\* / whisper-turbo-\* | MIT | 无 |
| comic-text-detector-onnx | LicenseRef-CTD-PrivateUse | 作者 README 授权私用；接受声明后才可启用 |
| hunyuan-mt-7b-q4_k_m | Tencent-Hunyuan-Community-License | 地域（EU/UK/KR）排除、100M MAU 需单独许可；接受许可并声明适用地域后可下载与启用 |

许可文本与哈希见 `catalog/` 与 `catalog/conversions/*/evidence/`。

## 本地手动替换说明（不推送、不发布）

干净安装后保留数据的手动覆盖：

1. 退出 Transly（`cmd+Q`），确认无 `transly-app` / `transly-engine` 残留进程
   （`pgrep -fl transly`）。
2. 备份数据根：
   `cp -R "~/Library/Application Support/com.transly.app" /tmp/com.transly.app.bak`。
3. 用冻结 zip 替换程序包：解出 `Transly.app` 后
   `ditto Transly.app /Applications/Transly.app`（`ditto` 保留签名与目录结构）。
4. 重新启动，确认 `Settings`、术语、历史、Asset 与已下载模型仍在（数据根未被覆盖）。
5. 用 `scripts/audit-package.py --package /Applications/Transly.app --checks resources,handshake,exit`
   复跑冒烟；`codesign --verify --deep /Applications/Transly.app` 复核签名。

## NOT VERIFIED 门

| 门 | 状态 | 原因 |
|---|---|---|
| release full 四类/三档/全 backend/#17 | NOT VERIFIED | 真实权重缺失，端到端无法执行 |
| 人工复核绑定实际哈希 | NOT VERIFIED | 人工 golden 与录音同意书缺失 |
| Windows / Intel 后端 | NOT VERIFIED | 无宿主，未构建/审计 |
| 发布清单 | 未生成 | gate 拒绝，不打印可放行清单 |
