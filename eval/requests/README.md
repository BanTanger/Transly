# 评测运行请求（T27）

本目录存放 `eval/run.py` 的运行请求。请求字段契约见
[`docs/design/17-eval.md` §运行请求、adapter 与退出码](../../docs/design/17-eval.md)。

- `diagnostic-core.json`：core 四类各取一条（`sub-01`、`com-01`、`web-01`、`pdf-01`）的
  诊断运行。翻译走已授权的 DeepSeek 云端替身（`test_override`，`local=false`，见
  `.audit/t27/`），OCR/ASR/LaMa 权重缺失被正确分类为 `E_EXECUTION`/NOT VERIFIED。
  这不是发布候选，不能用于 `baseline`。

请求要点：

- `purpose ∈ {diagnostic, release, bootstrap}`；`release`/`bootstrap` 必须四类全选。
- `policy.path` + `policy.sha256` 锁定门限文件；SHA-256 不符返回 `E_INPUT`。
- `candidate.provider_profile_snapshot.local` 控制翻译走本地 Rust host 还是云端替身。
  本地为默认且离线（`runtime.network: "deny"`）；云端替身必须显式 `test_override: true`
  并在报告中记录 `provider_override`，绝不冒充本地/GPU 证据。
- `samples`（可选）限定诊断运行只跑指定样本；缺省跑所选 `suite` 的全部样本。
