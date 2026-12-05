# 安全审计证据（T28）

`audit-evidence.py` 是 T28 的 canary / 残留 / 保留审计入口。它从第二个进程独立
扫描，验证：

1. 冻结包仍绑定其记录的 SHA-256 / build / OS（防 T29 重新冻结后旧证据冒充）；
2. 日志 / IPC / 磁盘中无 canary / 敏感值泄漏（零命中）；
3. 取消 / 父死后无已核验所属进程残留（transly-app / transly-engine /
   llama-server）；
4. §6 日志轮转（2 MiB × 5 × 7 天）与崩溃保留（10 × 30 天）契约，要么满足、
   要么如实记录为未实现。

用法与结果见 `verification/desktop/README.md` 与 `tests/desktop/README.md`。
