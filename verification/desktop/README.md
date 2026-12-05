# 桌面验收证据（T28）

这里记录 T28 在冻结包上执行的权限 / 资源 / 隐私 / 故障场景证据。核心验证在
`tools/driver/src/scenarios/desktop.rs`（`desktop-acceptance` 场景）、
`tests/desktop/verify_frozen.py` 与 `tests/security/audit-evidence.py`；
本目录只存放**宿主侧证据**与复跑说明，不提交运行时生成的证据文件。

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

## 证据绑定与失效

每份证据绑定包 SHA-256、build_id、OS 与设备。T29 任一包重新冻结会改变其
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
| 日志轮转 / 崩溃保留 | 能力已实现，包级证据待重冻结 | 已实现于 `src-tauri/src/logging.rs`；T29 现有冻结构建先于该模块，`logs/`/`crashes/` 目录须 T29 重新冻结后才能取得包级证据，旧的 NOT IMPLEMENTED 结论已作废 |
