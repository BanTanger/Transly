# 14 · 打包、签名与更新（Packaging, Signing & Updates）

> 范围：Tauri 2 桌面端的 macOS / Windows 打包、代码签名、TCC、公证、自动更新、首启模型下载与磁盘布局。
> 结论先行；关键结论标注 `[官方]` / `[实测]` / `[推断]`，未真机复测项见 §8。
> 版本基线：tauri 2.13.0、tauri-cli 2.13.0、tauri-bundler 2.11.0、tauri-plugin-updater 2.14.1、PyInstaller 6.22.3（crates.io / npm / PyPI 官方 registry，2026-12）；本机 macOS 26.3（Darwin 25.3，arm64）。

---

## 0. 结论（TL;DR）

### 0.1 自用基线与分发基线

Transly 明确定位是「个人自用」，打包策略必须按这个前提选，否则会为不需要的合规付双倍成本。

| 项 | 自用（推荐） | 分发（给他人 / 公开） |
|---|---|---|
| macOS 签名 | **ad-hoc + 稳定 Designated Requirement** | Developer ID Application + 公证 |
| macOS 产物 | 本地 `.app`；要拷给别人用 `ditto` 出 `.zip` | `.dmg`（公证 + staple） |
| Windows 签名 | **不签名**（自签名等于没签，见 §4.3） | Artifact Signing（$9.99/月）或 OV |
| Windows 产物 | NSIS `Transly_x.y.z_x64-setup.exe`，per-user | 同左 |
| 自动更新 | **v1 不做**（§5.3） | `tauri-plugin-updater` + GitHub Releases |
| 模型权重 | 首启下载到 `appLocalDataDir/models`，**不进安装包** | 同左 |

一句话：**自用阶段唯一必须做对的是 macOS 的 TCC 归属与稳定签名身份**，其余全部可以推迟。理由见 §3.2 的实测——ad-hoc 默认签名的 DR 是 cdhash，每次重建都会让系统把新版本当成另一个 App，屏幕录制/辅助功能/麦克风权限全部清零。

### 0.2 三个会真出事的技术判断

1. **PyInstaller `--onedir` 不能直接塞进 `externalBin`**。Tauri 的 `externalBin` 只复制单个文件（源码见 §2.1），而 onedir 是「可执行文件 + `_internal/` 目录」。正确做法是把 onedir 整个放进 `bundle.resources`，Rust 侧从 `resource_dir()` 拉起（§2.3）。
2. **Tauri 默认 `hardenedRuntime: true`，与 ad-hoc 签名组合会让你 sidecar 的 dylib 加载失败**。实测报错 `mapping process and mapped file (non-platform) have different Team IDs`（§3.4）。两个修法二选一，别等到打包完成才发现。
3. **Tauri 只对 `externalBin`、frameworks 和 `.app` 签名，不签 `Contents/Resources` 里的 Mach-O**。所以资源里的 onedir 必须由 PyInstaller 自己用 `--codesign-identity` 预签，否则公证必挂（§2.5）。

---

## 1. Tauri 2 的打包产物矩阵

### 1.1 命令与产物

```bash
# 默认：构建 + 打包所有按平台配置的 target
pnpm tauri build

# 拆分：只编译，再单独出包（自定义流水线时用）
pnpm tauri build --no-bundle
pnpm tauri bundle --bundles app,dmg        # macOS
pnpm tauri bundle --bundles nsis           # Windows
```

`[官方]` 各 target 的平台限制与产物：

| target | 产物 | 只能在该宿主构建 | 说明 |
|---|---|---|---|
| `app` | `Transly.app` 目录 | macOS | 最基础产物，DMG 内含它 |
| `dmg` | `Transly_x.y.z_aarch64.dmg` | macOS | 默认窗口 660×400，`.app` + Applications 符号链接 |
| `nsis` | `Transly_x.y.z_x64-setup.exe` | 任意（可交叉） | 自用首选；per-user 免管理员 |
| `msi` | `Transly_x.y.z_x64_en-US.msi` | **仅 Windows** | WiX v3，需要 VBSCRIPT 可选功能 |
| `deb`/`rpm`/`appimage` | — | 本仓库不涉及 | — |

`[官方]` 交叉编译 Windows 的代价：NSIS + LLVM/LLD + `cargo-xwin` + `rustup target add x86_64-pc-windows-msvc`，官方原话是「last resort」。Mac 上只出 macOS 包、Windows 上只出 Windows 包，是最省事的形态。

### 1.2 需要改的配置面

`[官方]` Tauri 2 会按平台自动合并 `tauri.macos.conf.json` / `tauri.windows.conf.json`（JSON Merge Patch，RFC 7396）。**不要在一个 `targets` 里同时写三端产物**，否则在 macOS 上跑 `build` 会因为找不到 WiX 而失败。

`src-tauri/tauri.conf.json`（公共部分）：

```jsonc
{
  "build": {
    // 每次 tauri build 前先跑 PyInstaller；资源必须在 Tauri 复制资源之前就位
    "beforeBuildCommand": "pnpm build:sidecar"
  },
  "bundle": {
    // source 目录的「内容」落到 target；target 为 "" 表示 $RESOURCE 根
    // 于是 dist/sidecar/... → $RESOURCE/sidecar/...
    "resources": { "../dist/": "" },
    "createUpdaterArtifacts": false
  }
}
```

`src-tauri/tauri.macos.conf.json`：

```jsonc
{
  "bundle": {
    "targets": ["app", "dmg"],
    "macOS": {
      "minimumSystemVersion": "11.0",
      "signingIdentity": "-",
      "hardenedRuntime": false,
      "entitlements": "./entitlements.plist"
    }
  }
}
```

`src-tauri/tauri.windows.conf.json`：

```jsonc
{
  "bundle": {
    "targets": ["nsis"],
    "windows": {
      "webviewInstallMode": { "type": "downloadBootstrapper", "silent": true },
      "nsis": { "installMode": "currentUser" },
      "bundleVCRuntime": true
    }
  }
}
```

`[官方]` `bundle.macOS.minimumSystemVersion` 默认是 `10.13`，但 Tauri 2 自身的开发前提是 macOS 10.15+，而 Python 运行时（python-build-standalone / python.org universal2）通常要求 11.0 或 12.0。**必须显式抬高**，否则在旧系统上会出现「安装成功但启动即崩」。

---

## 2. Python sidecar：`externalBin` 与 PyInstaller onedir 的真坑

### 2.1 `externalBin` 的契约（源码级）

`[官方]` 配置：

```jsonc
{ "bundle": { "externalBin": ["binaries/transly-engine"] } }
```

要求同目录下存在按 target triple 命名的副本：

```
src-tauri/binaries/transly-engine-aarch64-apple-darwin
src-tauri/binaries/transly-engine-x86_64-pc-windows-msvc.exe
```

triple 用 `rustc --print host-tuple` 取（Rust 1.84+）。

`[官方]` 关键实现（`tauri-bundler/src/bundle/macos/app.rs::copy_binaries_to_bundle`）——**每个 `externalBin` 就是一个文件，复制到 `Contents/MacOS/`**：

```rust
let dest_dir = bundle_directory.join("MacOS");
for bin in settings.binaries() {
    let dest_path = dest_dir.join(bin.name());
    fs_utils::copy_file(&bin_path, &dest_path)?;
}
```

Windows 侧同理，NSIS 模板里是 `{{#each binaries}} File /a "/oname={{this}}" ... {{/each}}`，落到 `$INSTDIR` 下扁平一层。

### 2.2 为什么 onedir 塞不进去

`[官方]` PyInstaller 6 起的 onedir 布局是**目录**：

```
transly-engine/
├── transly-engine          # bootloader 可执行文件
└── _internal/              # 所有 .so/.dylib/.dll、Python 运行时、数据文件
    ├── libpython3.12.dylib
    ├── base_library.zip
    └── ...
```

（`_internal` 可用 `--contents-directory` 改名，但仍是子目录。）

`externalBin` 只认单个文件，把 `transly-engine` 这个可执行文件拷走、`_internal/` 丢掉，运行必然找不到运行时。这不是配置问题，是接口不匹配。

### 2.3 三条落地路线

| 方案 | 做法 | 优点 | 代价 | 结论 |
|---|---|---|---|---|
| A. `--onefile` 当 externalBin | 打单文件 sidecar | 配置最省事，完全符合契约 | 每次启动解压到临时目录（几十 MB 到数 GB），首启 1–5s；签名/公证下临时目录内的 dylib 加载更脆 | 仅当 sidecar 很小（<100MB）时可用 |
| B. **onedir 进 `bundle.resources`** | onedir 输出到 `dist/sidecar/`，`resources: { "../dist/": "" }`，Rust 从 `resource_dir()/sidecar/transly-engine` 启动 | 目录结构完整；启动零解压；可增量替换 | 需要自己写 spawn 与健康检查；`resource_dir()` 两端路径不同 | **推荐** |
| C. 双层：externalBin 放瘦 launcher | launcher 负责找 `_internal` | 保留 `app.shell().sidecar()` 的便利 | 多一个进程与一份代码 | 不值得 |

### 2.4 方案 B 的实现要点

```rust
use tauri::{path::BaseDirectory, Manager};

let engine = app
    .path()
    .resolve("sidecar/transly-engine", BaseDirectory::Resource)?;
// macOS: .../Transly.app/Contents/Resources/sidecar/transly-engine
// Windows: C:\Users\<u>\AppData\Local\Transly\sidecar\transly-engine.exe

let mut child = std::process::Command::new(&engine)
    .arg("--ipc-fd=3")
    .spawn()?;
```

`[官方]` PyInstaller 的 bootloader 把 `sys._MEIPASS` 设为 `_internal/` 的绝对路径，**由可执行文件自身位置推导，与 cwd 无关**。所以只要 onedir 目录结构完整，从哪里拉起都行；`current_dir` 是可选的行为约束，不是正确性的前提。

`[官方]` `bundle.resources` 的落点：macOS 是 `Contents/Resources/`，Windows 是 `$INSTDIR`（NSIS 模板 `SetOutPath $INSTDIR` 后按相对路径 `File`）。map 形式是 `{源: 目标}`，源为目录时其**内容**落到目标下并保留子结构，目标 `""` 表示 `$RESOURCE` 根。

不用 `tauri-plugin-shell` 的 `sidecar()` 有两个理由：资源不在它的查找范围内；自己 spawn 才能在 Rust 侧持有 `Child` 做退出清理（见 07 §2.3 的孤儿进程问题）。

### 2.5 签名责任划分（源码证据）

`[官方]` `app.rs` 收集的签名目标只有三类：

```rust
sign_paths.extend(framework_paths);                 // bundle.macOS.frameworks
sign_paths.extend(bin_paths.map(..is_an_executable: true));  // externalBin
sign_paths.push(SignTarget { path: app_bundle_path, .. });   // .app 本体
```

然后 inside-out 逐个 `codesign --force -s <id> [--options runtime] [--entitlements ...] <path>`。**`Contents/Resources` 里的 Mach-O 一个都不签。**

所以方案 B 必须自己预签 onedir：

```bash
pyinstaller --onedir --windowed \
  --codesign-identity "Developer ID Application: <Name> (<TEAMID>)" \
  --osx-entitlements-file entitlements.plist \
  engine.py
```

`[官方]` PyInstaller 的行为：指定 `--codesign-identity` 时会自动加 `--options=runtime`（硬编码），并对每个收集到的二进制与 `.app` 做 `--deep` 签名。自签证书在这里会直接失败（`mapped file has no Team ID`），所以「自签 + 公证」这条路走不通，只能走 ad-hoc（不加 runtime）或真 Developer ID。

### 2.6 端到端步骤（可照抄）

**macOS（自用基线）**

`package.json` 里的 `build:sidecar`（`beforeBuildCommand` 调它，不要在别处重复构建）：

```bash
set -euo pipefail

# 干净 venv：不要用系统 Python，PyInstaller 会把宿主 site-packages 一起收进去
python3.12 -m venv .venv-build
. .venv-build/bin/activate
pip install -r requirements-build.txt
pyinstaller --onedir --windowed --clean --noconfirm \
  --name transly-engine \
  --contents-directory _internal \
  --distpath dist/sidecar \
  engine.py
# → dist/sidecar/transly-engine/{transly-engine, _internal/}
```

构建与后处理：

```bash
# 1. Tauri 构建（beforeBuildCommand 先跑 sidecar，再复制资源、编译、打 .app）
pnpm tauri build --bundles app

# 2. 后处理：稳定 DR（§3.3）。Tauri 不支持配 DR，只能在这一步补
APP="src-tauri/target/release/bundle/macos/Transly.app"
codesign --force -s - --identifier com.transly.app \
  -r='designated => identifier "com.transly.app"' "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"

# 3. 分发（自用）：ditto 打包，签名与 DR 原样保留（实测 round-trip 通过）
ditto -c -k --keepParent "$APP" dist/Transly.zip
```

**Windows（自用基线，PowerShell）**

```powershell
# 由 beforeBuildCommand 调用的 build:sidecar
py -3.12 -m venv .venv-build
.\.venv-build\Scripts\Activate.ps1
pip install -r requirements-build.txt
pyinstaller --onedir --noconsole --clean --noconfirm `
  --name transly-engine --contents-directory _internal `
  --distpath dist/sidecar engine.py

# 构建（产出 -setup.exe）
pnpm tauri build --bundles nsis
# → src-tauri\target\release\bundle\nsis\Transly_x.y.z_x64-setup.exe
```

**为什么自用不要 DMG**

`[官方]` `tauri bundle --bundles dmg` 会先重新把 `.app` 复制进 bundle 目录（`bundle_project` 开头就 `remove_dir_all` 再 `create_dir_all`），**后处理过的 DR 会被覆盖**。Tauri 没有「app 打包完、dmg 封盘前」的钩子，所以只能二选一：

- 自用：直接 `ditto -c -k --keepParent` 出 zip（签名、xattr、符号链接全保留，实测 `codesign --verify` 通过）。
- 要 DMG：自己用 `hdiutil create -srcfolder` 从**已后处理**的 `.app` 封盘，不要用 Tauri 的 dmg target。

**验收动作（两端一致）**

1. 在**干净用户**下安装（Windows 新建本地账号；macOS 新建标准用户），确认没有依赖开发机环境。
2. 从安装位置启动，等 sidecar `health` 就绪，跑一次「截图 → OCR → 翻译」。
3. 退出后确认 `transly-engine` 进程已消失（`Get-Process` / `pgrep`）。
4. macOS 额外确认：`系统设置 → 隐私与安全性` 里出现 `Transly`，且**重新构建一次后仍然在**（这就是 §3.3 的验收点）。

---

## 3. macOS：签名、TCC 与公证

### 3.1 四条路线的真实成本

| 路线 | 命令 | 需要 | TCC 权限存活 | Gatekeeper | 结论 |
|---|---|---|---|---|---|
| 完全不签 | `--no-sign` | 无 | — | 拒绝 | 不可用（arm64 直接被杀） |
| **ad-hoc** | `signingIdentity: "-"` | 无 | **默认每次重建清零** | 需手动放行一次 | 自用可用，必须加 §3.3 |
| 自签证书 | `security find-identity` 里的自建身份 | 10 分钟建证书（需标为 Always Trust） | 身份不变则存活 `[推断]` | 同 ad-hoc | 可选，收益不明显 |
| Developer ID | Apple Developer $99/年 | 付费账号 | 存活 | 无提示 | 分发才需要 |

`[实测]` 未签名 arm64 二进制直接被内核杀掉：

```
$ codesign --remove-signature ./bin && ./bin
exit=137   # 128 + SIGKILL
```

所以 macOS 上不存在「不签」这个选项，只有「签谁的」。

### 3.2 ad-hoc 的致命细节：DR 是 cdhash

`[官方]` TN2206 定义：所有签名代码都有 Designated Requirement（DR），系统用它**识别「这是不是同一个 App 的更新版本」**——TCC、Keychain ACL、LaunchServices 都依赖它。

`[实测]` ad-hoc 签名的 DR 长这样：

```
$ codesign -s - -f ./app && codesign -d -r- ./app
# designated => cdhash H"86f78e4f4fb0d18bbf9a005fa1148985bbbb0a06"
TeamIdentifier=not set
Identifier=app-555549441f420f45aa2d3e6787b64705a8b26344
```

cdhash 是内容哈希。**改一行代码、重新编译，DR 就变**，系统会认为这是另一个 App：屏幕录制、辅助功能、麦克风全部从头问一遍，`tccutil reset` 都省了。

### 3.3 解法：显式稳定 DR（自用必做）

`[官方]` `codesign -r` 可以指定 DR；`[实测]` 对 `.app` 使用 `-r=` 形式有效（空格分隔的 `-r '...'` 在 macOS 26 上会报 usage），且**不要**加 `--options runtime`（与 §1.2 的 `hardenedRuntime: false` 保持一致，否则 §3.4 的库校验问题会回来）：

```bash
APP="target/release/bundle/macos/Transly.app"

codesign --force -s - \
  --identifier com.transly.app \
  -r='designated => identifier "com.transly.app"' \
  "$APP"

codesign --verify --deep --strict --verbose=2 "$APP"
# → Transly.app: valid on disk / satisfies its Designated Requirement

codesign -d -r- "$APP"
# → designated => identifier "com.transly.app"    ← 稳定，跨版本不变
codesign -dv "$APP" | grep flags
# → flags=0x2(adhoc)                             ← 无 runtime，符合预期
```

`--identifier` 必须等于 `Info.plist` 的 `CFBundleIdentifier`（Tauri 默认就从它推导），写显式只是让脚本自证；两者不一致会把 App 身份劈成两个，TCC 照样清零。

Tauri 没有暴露 DR 配置项（`MacConfig` 里只有 `signingIdentity` / `hardenedRuntime` / `entitlements`），**必须在 `tauri build` 之后跑一步后处理**。写进 `build:mac` 的 npm script 里即可。

取舍：DR 只绑 bundle id，意味着任何自称 `com.transly.app` 的应用都能满足这个 requirement。对个人工具有限收益下可接受；如果要分发，换 Developer ID，DR 自然带 Team ID。

### 3.4 Hardened Runtime 与库校验（实测踩坑）

Tauri 的 `MacConfig.hardened_runtime` 默认 `true`，会对所有 `is_an_executable` 目标加 `--options runtime`。`[实测]` 最小复现：

```
$ codesign -s - -f --options runtime libfoo.dylib && codesign -s - -f --options runtime app
$ ./app
dyld: Library not loaded: @rpath/libfoo.dylib
Reason: code signature ... not valid for use in process:
        mapping process and mapped file (non-platform) have different Team IDs
exit=134
```

原因：Hardened Runtime 开启 Library Validation，要求加载的库与主进程 Team ID 相同；ad-hoc 没有 Team ID，于是任何非平台库都过不去。PyInstaller 的 `_internal/*.dylib` 正是这种情况。

`[实测]` 两个修法都验证通过：

1. **关掉 hardened runtime**：`"hardenedRuntime": false`（自用推荐，最小改动）。
2. **加 entitlement**：

```xml
<key>com.apple.security.cs.disable-library-validation</key><true/>
```

`[实测]` 顺带发现：Hardened Runtime 下 dylib 的 install name 不能是裸相对路径，会报 `relative path not allowed in hardened program`。PyInstaller 6 已经用 `@rpath`/`@loader_path`，正常不会撞上；但如果你自己编 dylib，记得设 `-install_name @rpath/...`。

### 3.5 公证（notarization）是否必需

| 场景 | 需要公证？ | 实际表现 |
|---|---|---|
| 本机构建、本机运行 | **不需要** | 无 quarantine 属性，直接双击就跑 |
| 打包 DMG 拷给另一台 Mac（U 盘/局域网） | 不需要 | 只要没有 `com.apple.quarantine` |
| 从浏览器下载（微信/AirDrop 也算） | **需要** | 未公证 → 「无法验证开发者」/「已损坏」 |

`[官方]` Apple：macOS Catalina 起默认要求公证；未公证的 App 只能走「系统设置 → 隐私与安全性 → 仍要打开」。

`[实测]` macOS 26.3 上 `spctl --add` / `--master-disable` 已移除，只剩 `--assess` 与 `--global-disable`。所以旧教程里的「加白名单」不成立，只能：

```bash
xattr -dr com.apple.quarantine /Applications/Transly.app
```

`[官方]` Tauri 的公证走 `APPLE_API_ISSUER` + `APPLE_API_KEY` + `APPLE_API_KEY_PATH`（App Store Connect API），或 `APPLE_ID` + `APPLE_PASSWORD`（app-specific）+ `APPLE_TEAM_ID`；构建后自动 notarize + staple，`--skip-stapling` 可跳过装订。`[官方]` 免费 Apple Developer 账号**不能公证**。

### 3.6 TCC 归属：终端跑不等于 App 跑

`[官方]` 从终端/IDE 启动时，TCC 权限归属「负责进程」也就是终端，不是 Transly。`[官方]` 屏幕录制/系统音频授权后还需要重启 App 才生效（07 §8.1 已记录）。这条在打包阶段的含义是：**所有权限链路必须在 `.app` 产物上复测**，`tauri dev` 里的结果不算数。

---

## 4. Windows：打包与签名

### 4.1 NSIS vs MSI

| 维度 | NSIS（`-setup.exe`） | MSI（WiX v3） |
|---|---|---|
| 构建宿主 | Windows / Linux / macOS 均可 | **仅 Windows** |
| 额外依赖 | 无（Windows 上 Tauri 自动下载 NSIS） | WiX v3 + VBSCRIPT 可选功能 |
| 默认安装位置 | `%LOCALAPPDATA%\Transly`（currentUser） | `Program Files`（perMachine） |
| 需要管理员 | 否 | 是 |
| updater 支持 | ✅ `/UPDATE` 静默参数 | ✅ `msiexec /i` |
| 结论 | **自用选这个** | 只在需要企业分发时考虑 |

`[官方]` NSIS 模板（`installer.nsi`）确认了安装路径分支：

```nsis
StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"   ; perMachine
StrCpy $INSTDIR "$LOCALAPPDATA\${PRODUCTNAME}"     ; currentUser
```

per-user 安装对个人工具是纯收益：不弹 UAC、卸载不需要管理员、更新不需要提权。

### 4.2 WebView2 运行时

`[官方]` `bundle.windows.webviewInstallMode` 默认 `downloadBootstrapper`（静默）。含义：

- 安装时需要联网拉 WebView2 引导器；
- Win11 自带，Win10 大部分有，但**不能假设**；
- 离线/内网环境要改 `offlineInstaller`（+127MB）或 `fixedRuntime`（+180MB）。

个人自用保持默认即可，但要在安装包里写清楚「首次安装需要联网」。

### 4.3 未签名与 SmartScreen 的官方口径

`[官方]` 微软 2026 年的 SmartScreen reputation 文档给出的对照表，直接决定了「要不要买证书」：

| 证书类型 | 首次下载行为 |
|---|---|
| Microsoft Store | 无警告（微软重签） |
| 有效证书（OV/EV） | 警告，直到声誉累积；显示已验证发布者名 |
| **无签名** | 警告「Windows 保护了你的电脑」，用户要点「更多信息 → 仍要运行」 |
| **自签名** | **与无签名完全一致** |

`[官方]` 同一文档明确：**EV 证书早已不再豁免 SmartScreen**；未签名版本之间的声誉不继承。所以对个人工具，花钱买自签名的收益是 0，OV 的收益也要等「数周 + 数百次干净安装」才显现。

### 4.4 Smart App Control（Win11）

`[官方]` 启用 enforcement 模式时，「未知的、未签名的代码默认被阻止」；只接受 Microsoft 智能服务认可或受信任 CA 签名的二进制。`[官方]` Tauri 文档补充：SAC 不能单独放行某个 App，只能整体关闭。

含义：如果目标机器开了 SAC，未签名的 Transly 根本起不来，且没有「仍要运行」的逃生口。自用机器上确认一下 `设置 → Windows 安全中心 → 应用和浏览器控制` 即可；要给别人的机器装，就必须签名。

### 4.5 如果确实要签

`[官方]` 三条路：

1. 本地 keystore：`certificateThumbprint` + `digestAlgorithm: "sha256"` + `timestampUrl`（+ `tsp: true` 视 CA 而定）。
2. CI：`WINDOWS_CERTIFICATE`（base64 pfx）环境变量。
3. Azure Artifact Signing（原 Trusted Signing）：`signCommand` 自定义，$9.99/月起，无需硬件令牌。

`[官方]` 时间戳必须加，否则证书到期后已发布的安装包全部失效。

### 4.6 PyInstaller 在 Windows 上的两个具体问题

- **VC++ 运行时**：`[官方]` `bundle.windows.bundleVCRuntime: true` 会把 `vcruntime140.dll` 等一起打进安装目录，避免用户机器缺 Redistributable。PyInstaller 通常自己会带，但 sidecar 与 Tauri 主体是两套构建，建议显式打开。
- **首启杀软扫描**：onedir 少则几百、多则上万个小文件，Windows Defender 首次启动会逐个扫描，表现为「第一次打开要 10–30 秒，第二次秒开」`[推断]`。缓解手段：安装时预热（`NSIS_HOOK_POSTINSTALL` 里跑一次 `--version`）、或把 sidecar 目录加入排除项（仅自用可行）。

---

## 5. 自动更新

### 5.1 机制

`[官方]` `tauri-plugin-updater`：

- **签名强制，不可关闭**。minisign 公私钥：`tauri signer generate -w ~/.tauri/transly.key`，公钥写进 `plugins.updater.pubkey`（必须是内容，不能是路径），私钥通过 `TAURI_SIGNING_PRIVATE_KEY` 注入构建（`.env` 不生效）。
- `bundle.createUpdaterArtifacts: true` 才会产出 `.sig`。
- 端点支持 `{{current_version}}` / `{{target}}` / `{{arch}}` 模板，或静态 `latest.json`。
- 生产模式强制 HTTPS（`dangerousInsecureTransportProtocol` 可关，不建议）。
- 服务端无更新返回 `204 No Content`。

### 5.2 产物与安装语义

| 平台 | 更新包 | 安装方式 |
|---|---|---|
| macOS | `Transly.app.tar.gz` + `.sig` | 解压到临时目录，再 `rename`/`swap` 替换原 `.app`（要求同卷） |
| Windows | `Transly_x.y.z_x64-setup.exe` + `.sig` | `ShellExecuteW` 拉起安装器，带 `/UPDATE`；`installMode` 默认 `passive`（进度条、无需交互） |

`[官方]` macOS 实现的注释写得很清楚：临时目录必须与 `.app` 同设备，否则报 `TempDirNotOnSameMountPoint`；替换是单步 `swap_bundle`，不支持时退化成两次 rename。

**关键推论**：更新包是应用自己下载的，**不带 `com.apple.quarantine`**（只有浏览器/AirDrop 会打）。所以自更新本身不会触发 Gatekeeper。但**新版本是新的 cdhash**——如果 ad-hoc 签名没有 §3.3 的稳定 DR，一次更新就会把 TCC 权限清零。

### 5.3 自用是否值得做：不做

| 方案 | 实现成本 | 自用价值 |
|---|---|---|
| Tauri updater | 中（签名密钥 + 托管 + 发布流水线） | 低：本机构建，根本不需要下载 |
| 手动替换 `.app` / 重装 exe | 0 | 高 |
| 「检查更新」打开 GitHub Releases | 低（一次 HTTP GET） | 中：多机时有用 |

推荐：v1 关掉 `createUpdaterArtifacts`，在「关于」页放一个指向 Releases 的链接。**触发升级的条件**写死为任一条：装到第二台机器 / 给非开发者使用 / 发布频率高到手动替换不可接受。

如果一定要做，最小实现是静态 `latest.json` 放 GitHub Releases（`tauri-action` 自动生成）：

```json
{
  "version": "0.2.0",
  "notes": "…",
  "pub_date": "2026-12-04T00:00:00Z",
  "platforms": {
    "darwin-aarch64": { "signature": "<.sig 内容>", "url": "https://…/Transly.app.tar.gz" },
    "windows-x86_64": { "signature": "<.sig 内容>", "url": "https://…/Transly_x64-setup.exe" }
  }
}
```

`[官方]` GitHub Release 单文件上限 **2 GiB**，且 Tauri 会先校验整个 `latest.json` 再比版本。这条直接决定了 §6 的模型必须外置——Qwen3-8B Q4_K_M 的 4.9GB 无论怎么切都塞不进单个 asset。

---

## 6. 首次启动与磁盘布局

### 6.1 为什么不把模型打进安装包

- 体积：全量权重约 7–8GB（Qwen3-8B Q4_K_M 4.9GB + whisper large-v3-turbo 1.62GB + manga-ocr ~0.4GB + SenseVoice int8 0.24GB + LaMa ~0.2GB）`[官方/推断]`。
- 更新：Tauri 的更新是整包替换，没有 delta。模型进包 = 每次改一行代码重下 8GB。
- 许可：Hugging Face 上的 gated 权重不能随安装包再分发（见 08 的分发红线）。
- 结论：**安装包只带代码与运行时，权重按需下载**。

### 6.2 磁盘布局

`[官方]` Tauri 路径 API 的解析规则（`${dataDir}/${bundleIdentifier}` 等）：

| 用途 | macOS | Windows |
|---|---|---|
| `appConfigDir()` | `~/Library/Application Support/com.transly.app` | `%APPDATA%\com.transly.app` |
| `appDataDir()` | `~/Library/Application Support/com.transly.app` | `%APPDATA%\com.transly.app`（Roaming） |
| `appLocalDataDir()` | `~/Library/Application Support/com.transly.app` | `%LOCALAPPDATA%\com.transly.app` |
| `appCacheDir()` | `~/Library/Caches/com.transly.app` | **`%LOCALAPPDATA%\com.transly.app`** ⚠️ |
| `appLogDir()` | `~/Library/Logs/com.transly.app` | `%LOCALAPPDATA%\com.transly.app\logs` |

⚠️ `[官方]` Windows 上 `appCacheDir()` 与 `appLocalDataDir()` **解析到同一个目录**（`dirs::cache_dir()` 在 Windows 就是 `%LOCALAPPDATA%`）。所以「缓存」与「数据」在 Windows 无法用 API 区分，必须靠子目录约定。

推荐落盘结构（统一用 `appLocalDataDir()` 作根）：

```text
<appLocalDataDir>/                     # macOS: ~/Library/Application Support/com.transly.app
│                                      # Windows: %LOCALAPPDATA%\com.transly.app
├── config.json                        # 设置、ProviderProfile、热键
├── models/
│   ├── index.json                     # 已安装清单 + 版本 + sha256
│   ├── .downloads/*.part              # 断点续传临时文件（同卷，保证 rename 原子性）
│   ├── qwen3-8b-q4km/0.1.0/
│   │   ├── model.gguf
│   │   └── manifest.json              # 文件列表、大小、sha256、来源 URL
│   └── whisper-large-v3-turbo/0.1.0/
├── runtime/                           # 本地 ASR/MT 的临时 socket、PID
└── logs/
```

`.part` 必须放在 `models/` 同卷目录，因为「下载完成 → 校验 → 落位」靠 `rename` 实现原子性；跨卷 rename 会退化成 copy + delete，中途崩溃就留下半个模型。不要用 `std::env::temp_dir()`（macOS 在 `/var/folders`，Windows 可能在另一个卷）。

三条硬性理由：

1. **Windows 必须用 Local 不用 Roaming**。`appDataDir()` 在 Windows 指向 `%APPDATA%`（Roaming），域环境下登录/注销会同步漫游配置，几 GB 权重会把登录卡死。
2. **macOS 的 `Application Support` 默认进 Time Machine 备份**，5–8GB 每次备份都重复。用 `URLResourceValues.isExcludedFromBackup = true` 排除 `models/` 目录（`[官方]` Foundation API），或退化用 `xattr -w com.apple.metadata:com_apple_backup_excludeItem com.apple.backupd <dir>`。
3. **版本化目录 + `index.json`** 让安装/回滚是纯 rename，天然幂等（principle: Make Operations Idempotent）。

### 6.3 下载器设计

`[实测]` Hugging Face 的 `resolve` 端点支持断点续传与内容校验：

```
$ curl -sSIL https://huggingface.co/Qwen/Qwen3-8B/resolve/main/config.json
accept-ranges: bytes
x-linked-size: 728
x-linked-etag: "d46195ac87f837ad233d02b2f80f148bf7c005e0"
```

`x-linked-etag` 就是 LFS 对象的 SHA256。据此设计：

1. **manifest 先行**：`index.json` 记录每个文件 `{ name, size, sha256, urls[] }`，URL 列表按优先级（自建镜像 → HF → ModelScope）。
2. **下载到 `.part`**：`Range: bytes=<已有>-` 续传，校验 `Content-Range` 与总大小。
3. **校验后原子落位**：SHA256 通过才 `rename` 进版本目录，再更新 `index.json`（写临时文件 + rename）。
4. **并发 1–2**：大文件单连接足够；并发过高在 HF 上会触发限流 `[推断]`。
5. **磁盘检查**：开工前 `fs2::available_space` 比较 `总大小 × 1.2`，不足直接给「需要 X GB，当前 Y GB」。
6. **崩溃恢复**：启动时扫 `models/*/*/` 里缺文件或 `.part` 残留的条目，标记为「需修复」，UI 提供「继续/删除」。
7. **离线导入**：允许用户选本地 `.gguf` 目录，复制或硬链接进版本目录——国内网络下这是最实用的兜底。

### 6.4 首启状态机

```
未安装 ──下载──▶ 校验中 ──OK──▶ 就绪 ──▶ 可推理
   │                 │
   └──离线导入───────┘
                     └──失败──▶ 可重试 / 切镜像 / 降级到云端
```

要点：sidecar 启动与模型就绪解耦。sidecar 先起来暴露 `health`，模型未就绪时返回 `503 model_not_ready`；UI 显示进度而不是白屏。这样「下载 4.9GB」不会看起来像卡死。

### 6.5 安装包体积预算

| 组成 | 量级 | 说明 |
|---|---|---|
| Tauri 壳（Rust + 前端） | 5–20MB | 官方称最小可 <600KB，实际带 Web 资源与插件 |
| Python 运行时 + 依赖 | 300MB–1.5GB | torch/ctranslate2 是主要头寸 `[推断]` |
| 模型 | 0（外置） | 见 §6.1 |
| **安装包合计** | **约 300MB–1.5GB** | 粗于一般桌面应用，但可接受 |

如果超过 800MB，说明依赖没裁干净：优先用 CPU-only wheel、拆掉用不到的 `torch` 子模块、或把 ASR/OCR/MT 拆成独立 sidecar 按需安装。

---

## 7. 坑清单

| # | 坑 | 症状 | 处理 |
|---|---|---|---|
| 1 | ad-hoc 默认 DR | 每次重建权限清零 | §3.3 显式 `-r` |
| 2 | `hardenedRuntime: true` + ad-hoc | dylib 加载失败，Team ID 不符 | `hardenedRuntime: false` 或加 `disable-library-validation` |
| 3 | onedir 塞 `externalBin` | 缺 `_internal`，启动即崩 | §2.3 方案 B |
| 4 | 资源里的 Mach-O 未预签 | 公证失败 / 运行被拦 | PyInstaller `--codesign-identity` |
| 5 | `minimumSystemVersion` 默认 10.13 | 旧系统装完起不来 | 显式抬到 11.0/12.0 |
| 6 | 模型放 Roaming | 域账号登录卡死 | 用 `appLocalDataDir()` |
| 7 | 模型进 Time Machine | 备份膨胀数 GB | `isExcludedFromBackup` |
| 8 | GitHub 单文件 2GiB | 上传失败 | 模型外置到对象存储 |
| 9 | `tauri dev` 里测 TCC | 权限归属终端，误判 | 只在 `.app` 上复测 |
| 10 | 未签名 + SAC | 无「仍要运行」入口 | 关 SAC 或签名 |
| 11 | sidecar 孤儿进程 | 强杀后残留、占端口 | Rust 持有 `Child` + 启动时清理 |
| 12 | 更新后 TCC 重置 | 用户以为坏了 | 稳定 DR（§3.3） |

---

## 8. 仍需真机复测（`[待测]`）

- [ ] macOS 26 上「ad-hoc + 稳定 DR」后，屏幕录制/辅助功能/麦克风在**连续两次构建**之间是否真的保留（本机只验证了 DR 字符串，未验证 TCC 实际行为）。
- [ ] 同机 `xattr -dr com.apple.quarantine` 后双击启动是否放行（macOS 26 未实测）。
- [ ] onedir 进 `bundle.resources` 后，`resource_dir()` 在 `.app` 与 `tauri dev` 下的两种解析结果。
- [ ] PyInstaller `--codesign-identity` 对 `_internal` 里全部 dylib 是否逐个签上（`codesign -dv` 抽查 + `spctl --assess`）。
- [ ] Windows 11 上 per-user NSIS 安装 + 未签名，SmartScreen 的实际文案与「仍要运行」路径。
- [ ] Windows 首次启动的 Defender 扫描耗时（onedir 文件数对首启延迟的影响）。
- [ ] WebView2 `downloadBootstrapper` 在无网络机器上的失败提示是否可理解。
- [ ] 4.9GB 模型在 HF 上的断点续传实测吞吐（国内网络），以及 ModelScope 镜像可用性。
- [ ] 安装包实际体积（裁依赖前后各测一次）。

---

## 9. 参考来源

- Tauri 2 文档：`https://v2.tauri.app/`（distribute、macos-application-bundle、dmg、windows-installer、sign/macos、sign/windows、embedding-external-binaries、embedding-additional-files、plugin/updater、reference/config）
- Tauri 源码：`github.com/tauri-apps/tauri`（`crates/tauri-bundler/src/bundle/macos/app.rs`、`crates/tauri-bundler/src/bundle/settings.rs`、`crates/tauri-macos-sign/src/keychain.rs`、`crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi`、`crates/tauri-utils/src/config.rs`）
- Tauri 插件源码：`github.com/tauri-apps/plugins-workspace`（`plugins/updater/src/updater.rs`）
- Apple：TN2206《macOS Code Signing In Depth》（Designated Requirement）、`support.apple.com/en-us/102445`《Safely open apps on your Mac》
- Microsoft：`learn.microsoft.com`（SmartScreen reputation for Windows app developers、Smart App Control overview、Microsoft Defender SmartScreen）
- PyInstaller 6 文档：`pyinstaller.org`（feature-notes 的 macOS binary code signing、operating-mode 的 one-folder 布局、CHANGES 的 `_internal` 与 setuid 校验）
- GitHub Docs：`about-releases`（单文件 2 GiB 上限）
- 本机实测：macOS 26.3 / arm64（ad-hoc DR、Library Validation、`spctl` 选项、HF Range 头）
