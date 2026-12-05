# 评测运行请求（T27）

本目录存放 `eval/run.py` 的运行请求。请求字段契约见
[`docs/design/17-eval.md` §运行请求、adapter 与退出码](../../docs/design/17-eval.md)。

- `diagnostic-core.json`：core 四类各取一条（`sub-01`、`com-01`、`web-01`、`pdf-01`）的
  **云端替身**诊断运行（证据见仓库根 `../../.audit/t27/`）。翻译 POST 到已授权的 DeepSeek tokenhub 端点，
  由 `provider_profile_snapshot.local=false, test_override=true` 与 `runtime.network=allow`
  显式声明；OCR/ASR/LaMa 权重缺失被正确分类为 `E_EXECUTION`/NOT VERIFIED。
  这不是发布候选，不能用于 `baseline`，也绝不冒充离线/本地/GPU 证据。

请求要点：

- `purpose ∈ {diagnostic, release, bootstrap}`；`release`/`bootstrap` 必须四类全选且三档质量全选；
  `release` 必须提供 `baseline_id` 且不允许 `samples` 过滤。
- `policy.path` + `policy.sha256` 锁定门限文件；SHA-256 不符返回 `E_INPUT`。
- `runtime.network ∈ {none, allow}`，闭合枚举。`none` 是真正离线本地运行，运行器安装
  socket 守卫，任何网络尝试都会失败；`allow` 只允许声明的云端替身（`local=false` 且
  `test_override=true`），并在报告中记录 `provider_override`，绝不与本地门限混用。
- `samples`（可选）限定诊断运行只跑指定样本；引用不存在的样本或过滤后为空返回 `E_EXECUTION`。
