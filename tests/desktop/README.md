# 桌面权限 / 资源 / 隐私 / 故障验收（T28）

本目录是 T28 的宿主侧脚手架，承接 `docs/implementation.md` T28 的独占 scope
`tests/desktop/`。实际验证由两个独立入口完成，这里只放**第二意见核验脚本**与
复跑说明，不提交运行时生成的证据文件。

## 验证入口

| 入口 | 作用 |
|---|---|
| `verify_frozen.py` | 安装前第二意见：逐包核验 SHA-256 与包内 `build-manifest.json` 的 build_id |
| `tools/driver/src/scenarios/desktop.rs` | `desktop-acceptance` 场景：核验 SHA-256/codesign/DR/Info.plist/updater/build，记录 D01–D18 矩阵与日志/崩溃保留状态 |
| `tests/security/audit-evidence.py` | canary 审计：日志/IPC/磁盘零泄漏、取消/父死零残留、无云请求 |

## 复跑

```bash
# 1. 安装前第二意见（纯 stdlib，无网络、不安装）
python3 tests/desktop/verify_frozen.py --artifacts .audit/t28/packages

# 2. 冻结包场景（核验摘要、签名、DR、build；记录 D01-D18；--launch 补父死残留）
cargo run -p transly-driver -- scenario desktop-acceptance \
  --frozen-packages verification/packaging/frozen-packages.json \
  --evidence verification/desktop/darwin-aarch64 --launch

# 3. canary 审计（从第二个进程独立扫描）
python3 tests/security/audit-evidence.py verification/desktop/darwin-aarch64
```

## 证据绑定

每份证据都记录包 SHA-256、build_id、OS 与设备（`evidence.json` 的
`packages.*.artifact` 与 `packages.*.bundle`，以及 `host`）。T29 重新冻结会改
变任一包的 SHA-256 / build_id，对应 T28 证据随之失效，需重跑全部三个入口。

## 边界

- 只消费 T29 冻结包，不从工作树重建替代。冻结产物是 gitignored 的
  `artifacts/` 输出，须先从 T29 冻结产物暂存到 `.audit/t28/packages/`（见
  `verify_frozen.py` 的默认查找路径）。
- 真机 TCC（屏幕录制 / 系统音频 / AX / 输入监控 / 麦克风）、双屏、Windows 与
  Intel 宿主不可用时，对应 D 场景标记 `NOT VERIFIED` 并记录原因，绝不从终端
  或 driver 输出代验 TCC。
- 冻结构建（T29 现有产物）先于日志模块，因此 §6 日志轮转（2 MiB × 5 × 7 天）与
  崩溃保留（10 × 30 天）尚未体现在包内 `logs/` / `crashes/` 目录里；该能力已在
  `src-tauri/src/logging.rs` 实现，旧的 NOT IMPLEMENTED 结论已作废，需 T29
  重新冻结后才能取得包级证据。证据如实记录为“not present in this frozen build”，
  不把当前冻结构建当作已通过 acceptance 3。

## 运行产物

`verify_frozen.py` 与 `audit-evidence.py` 不写本目录；`desktop-acceptance`
把证据写到 `verification/desktop/<device>/`（见该目录 `.gitignore`）。
