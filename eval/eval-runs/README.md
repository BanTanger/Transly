# 评测运行记录（T30）

`eval/run.py run --request <request.json>` 把运行记录固定写入
`eval/eval-runs/<run_id>/`，绝不写入产品运行数据库、HistoryEntry 或用户 Asset
目录（[`docs/design/17-eval.md` §目录与 manifest](../../docs/design/17-eval.md)）。

`release-gate.py --eval-run eval/eval-runs/<run_id>` 从这里读取 `report.json`、
`request.json`、`human.jsonl` 与 `samples/<feature>/<id>/<quality>/actual.json`，
核对人工记录是否绑定真实 `actual.json` 哈希，以及包/模型/prompt/template/corpus/
policy/工作树指纹是否全部匹配。

## 运行目录内容（不提交）

- `request.json` —— 冻结的请求（purpose/suite/features/qualities/candidate/policy）。
- `report.json` / `summary.md` —— gate、分组分数、样本指标与失败 ID。
- `human.jsonl` —— 人工评分记录，每行绑定 `actual_sha256`。
- `samples/<feature>/<id>/<quality>/actual.json` 及诊断产物。

## NOT VERIFIED

| 项 | 状态 | 原因 |
|---|---|---|
| release full 运行 | NOT VERIFIED | 真实权重缺失，四类端到端无法执行 |
| human.jsonl | NOT VERIFIED | 人工 golden 与录音同意书缺失 |
