# Cookie 会话读取与 canary 审计（T18）

这里记录视频链接管线的 cookie 读取边界验证。核心实现与单测在
`engine/transly_engine/video/cookies/` 与 `engine/tests/video/cookies/`，
本目录只存放**宿主侧证据**与复跑说明，不提交运行时生成的证据文件。

## 验证内容

`cookie-audit` 场景驱动 Python 审计模块，在带唯一 canary 的夹具浏览器库上跑完
成功、失败、取消、崩溃四条终态路径，然后从**第二个进程**独立扫描应用目录、
日志、IPC 与导出目录中的 canary，并核对文件访问跟踪确认没有新建 Cookie DB
或 Local State 副本。

## 复跑

```bash
# 1. Python 单测（快照/WAL/stat、解密、Netscape 导入、授权、矩阵、审计）
cd engine && .venv/bin/python -m pytest tests/video/cookies -q

# 2. 宿主侧 canary 审计（证据写到本目录 host/，已 gitignore）
canary=$(mktemp); printf 'CANARY-%s' "$(uuidgen)" > "$canary"
cargo run -p transly-driver -- scenario cookie-audit \
  --canary-file "$canary" --evidence verification/cookies/host
```

## 八格浏览器支持矩阵

代码中为表驱动（`engine/transly_engine/video/cookies/matrix.py`），逐格断言见
`test_matrix.py`。真实 Keychain / DPAPI / Full Disk Access 在无浏览器与系统权限
的夹具环境中不可执行，下列格子均标记为 `NOT VERIFIED: needs real <browser/OS>`：

| 平台 | 浏览器 | 状态 | 验证 |
|---|---|---|---|
| macOS | Firefox | available（明文） | 夹具验证 |
| macOS | Chrome | required（Keychain） | NOT VERIFIED：需真实 macOS Keychain |
| macOS | Edge | required（Keychain） | NOT VERIFIED：需真实 macOS Keychain |
| macOS | Safari | required（Full Disk Access） | NOT VERIFIED：需打包后 App + FDA |
| Windows | Firefox | available（明文） | NOT VERIFIED：需真实 Windows |
| Windows | Chrome | unsupported（ABE 禁用） | 策略断言（不发起读取） |
| Windows | Edge | unsupported（ABE 禁用） | 策略断言（不发起读取） |
| Windows | Safari | unsupported（无此平台） | 策略断言（不发起读取） |
