# 发布证据（T30）

本目录是 `scripts/release-gate.py` 的输入证据与发布请求 fixture。gate 本身不写
本目录；运行时产物（gate 拒绝报告、发布清单草稿）留在 `.audit/t30/`（gitignored）。

## 发布门

```bash
python3 scripts/release-gate.py \
  --frozen-packages verification/packaging/frozen-packages.json \
  --package artifacts/Transly-A.zip --package artifacts/Transly-B.zip \
  --eval-run eval/eval-runs/<darwin-aarch64 run_id> \
  --eval-run eval/eval-runs/<windows-x86_64 run_id> \
  --desktop-evidence verification/desktop \
  --packaging-evidence verification/packaging \
  --json
```

退出码：`0` 放行并打印可放行清单；`1` 拒绝并分类打印缺项 / 不匹配项。

`--eval-run` 可重复：每个冻结的 platform/arch/backend 都要有自己的评测报告；
缺一个后端即拒绝。桌面证据读取 T28 的
`verification/desktop/<device>/evidence.json`（`e2e/` 下的 T21–T23 套件不是发布
证据），要求证据绑定当前 `source_commit`、每个冻结变体 `ok: true` 且带冻结
`build_id`、每个场景都是 `pass`（`not-verified` / `fail` 均拒绝）；旧证据（如
绑定 `f43c0f6`）会以 stale 拒绝。

## 发布请求 fixture

`request-release-full.json` 是 release full 的运行请求：`purpose=release`、
`suite=full`、四类全选、三档全选、`baseline_id` 指向待建立的基线。它按
[`docs/design/17-eval.md` §运行请求](../../docs/design/17-eval.md) 冻结
candidate 指纹（working_tree / prompt / template / model_files / glossary）。
真实权重与人工 golden 缺失，因此该请求当前无法产生 `gate=pass` 的 report：
`eval/run.py run` 会以 `E_BASELINE_MISMATCH`（无基线）或 `E_EXECUTION`（无权重）
结束，release-gate 则以 `missing_baseline` / `model_weights_missing` /
`missing_human` / `corpus_gap` 拒绝。

## NOT VERIFIED

| 项 | 状态 | 原因 |
|---|---|---|
| release full 通过报告 | NOT VERIFIED | 真实模型权重与人工 golden 缺失 |
| Windows / Intel 后端 | NOT VERIFIED | `frozen-packages.json` 标 `not-verified`，无宿主 |
| 发布清单 | 未生成 | gate 拒绝，不打印任何可放行清单 |
