# 评测基线（T30）

`eval/run.py baseline --run-dir <run_dir> --baseline-id <id>` 把一份已完成、无待审、
无失败的报告连同指纹复制到 `eval/baselines/<id>/`。基线只接受 `gate=pass` 且
`status=complete` 的报告，并且必须与当前 corpus、policy、metric 口径和 backend
兼容（[`docs/design/17-eval.md` §流程](../../docs/design/17-eval.md)）。

`release-gate.py` 从这里读取 `--eval-run` 引用的基线，核对它与当前工作树指纹一致。
bootstrap 合格后才允许建立 baseline；目前真实权重与人工 golden 缺失，因此本目录
尚无任何基线，`release-gate` 会以 `missing_baseline` 拒绝放行。

## 基线目录内容（不提交）

- `report.json` / `summary.md` / `request.json` / `human.jsonl` —— 由 `baseline`
  命令逐字节复制自源 run，不覆盖已有基线。

## NOT VERIFIED

| 项 | 状态 | 原因 |
|---|---|---|
| 首个 baseline | NOT VERIFIED | 真实模型权重缺失，bootstrap full 无法执行 |
| 人工 golden（录音 / 复核 / CC0 签署） | NOT VERIFIED | 见 `eval/rights/recordings.json` 与 `licenses.json` |
