# 10 · 浏览器 Cookie 提取与 yt-dlp 接入（macOS / Windows）

> 范围：Transly 桌面端「视频链接」功能读取用户当前登录态 cookie 并交给 yt-dlp 的完整链路——
> 浏览器 cookie 位置与加密（Keychain / DPAPI / Safari binarycookies）、yt-dlp `--cookies-from-browser`
> 的行为与限制、Tauri sidecar 的安全读取方式、失败降级到手动 cookies.txt、ToS/DMCA 与个人使用声明。
> 结论先行；关键结论标注 `[官方]`（一手文档/政策/论文）、`[源码]`（yt-dlp 源码事实）、`[实测]`（本机验证，当前阶段无）、`[推断]`（工程判断）。
> 版本基线：yt-dlp 2026.03.17（本机 Homebrew）/ 源码 master@2026-12-04；Chrome App-Bound Encryption 上线于 Chrome 127。
> 关联分册：[06 ASR/字幕](06-asr-subtitles.md) §6（yt-dlp 能力与合规）、[07 桌面壳](07-desktop-shell.md) §2（Tauri sidecar 打包与 IPC）、§8（TCC 权限）。

---

## 一、结论先行

1. **推荐链路：cookie 留在 sidecar 内存里，永不落盘、永不出进程**。让 Python sidecar 内嵌/调用 yt-dlp，
   用 `cookiesfrombrowser`（或 `--cookies-from-browser`）参数直接读浏览器并跑完下载；Rust/webview 层只下发
   「URL + 用哪个浏览器」两个字段，cookie 值不跨 IPC 边界、不写 `cookies.txt`、不进日志。`[源码]` yt-dlp
   `--cookies-from-browser` 读进内存后仅在显式指定 `--cookies FILE` 时才写盘。
2. **两端最可靠的浏览器是 Firefox**：`cookies.sqlite` 里 `moz_cookies.value` 是**明文**，无 Keychain/DPAPI、
   无 App-Bound 加密、不弹权限提示、复制库即读。这是「读 cookie 给 yt-dlp」这条链路上工程摩擦最小的选择。`[源码]`
3. **最大的坑是 Windows 上 Chrome/Edge 127+ 的 App-Bound Encryption（ABE）**：Chrome 127（2024-07-30）起把
   Windows 端 cookie 的 AES 密钥从「仅 DPAPI」改成「DPAPI + 绑定应用身份」，第三方程序（含 yt-dlp）用
   `CryptUnprotectData` 解 `Local State` 的 `encrypted_key` 会得到错误结果 → cookie 解密失败。这是 yt-dlp 已知
   未决问题（issue #10927），**不是参数问题，是设计变更**。`[官方]` Google Security Blog 2024-07-30、`[源码]`
   `WindowsChromeCookieDecryptor` / `_get_windows_v10_key`。
4. **macOS 上 Chrome/Edge 读取会弹 Keychain 授权**：yt-dlp 调 `security find-generic-password -w -a "<浏览器>" -s "<浏览器> Safe Storage"`
   取 AES 密钥，首次触发系统「是否允许 Transly 访问钥匙串项」弹窗；Safari 则需给 App 授 **Full Disk Access**。
   两者都不需要「关浏览器」。`[源码]` `_get_mac_keyring_password`、`[官方]` yt-dlp issue #13190（Safari FDA 外部解法）。
5. **「关浏览器」的真实原因不是锁，是 WAL 未提交数据**：yt-dlp 是先把 SQLite 库**复制**到临时目录再读
   （`_open_database_copy`），所以不会因浏览器持有锁而失败；但只复制主库文件、不带 `-wal` 侧文件，浏览器运行时
   尚未 checkpoint 到主库的**最新 cookie 会缺失**。要拿到登录态最新值，稳妥做法是关浏览器或让用户先完成一次登录
   （cookie 已 checkpoint）。`[源码]` `_open_database_copy`、`[推断]` WAL 后果。
6. **失败降级 = 手动 cookies.txt**（Netscape 格式）：走浏览器扩展导出，或 `yt-dlp --cookies-from-browser X --cookies file.txt`
   一次性导出（注意：导出的是**全站 cookie**，文件必须 0600 权限、不入日志、不同步）。`[官方]` yt-dlp FAQ。
7. **合规上，cookie 只是用户自有凭据，本身不违法**；违法风险全部落在「下载/规避技术保护措施」这个**动作**上，
   与 cookie 读取机制无关。个人使用声明 + 不打包 cookie + 不批量 + 客户端本地执行，是同一套边界（见 §七，交叉引用 06 §6.3）。

**两端浏览器矩阵速览**（详表见 §二）

| 浏览器 | macOS | Windows | 首选度 |
|---|---|---|---|
| Firefox | 明文，无需关 | 明文，无需关 | ⭐⭐⭐ 最推荐 |
| Chrome | Keychain 弹窗，无需关 | **127+ ABE 阻断** | macOS ⭐⭐ / Windows ❌ |
| Edge | Keychain 弹窗，无需关 | **同 ABE 风险** | macOS ⭐⭐ / Windows ❌ |
| Safari | 需 Full Disk Access | 无 | macOS ⭐（UX 最差） |
| Brave/Opera/Vivaldi/Whale | 同 Chromium | 同 Chromium | 备选 |

---

## 二、两端浏览器矩阵（详细）

> 位置均来自 yt-dlp `_get_chromium_based_browser_settings` / `_firefox_browser_dirs` / `_extract_safari_cookies` 的**实际取值**。`[源码]`

### 2.1 macOS

| 浏览器 | Cookie 库路径 | 加密 | 读取是否需要权限/弹窗 | 需要关浏览器 | 备注 |
|---|---|---|---|---|---|
| **Firefox** | `~/Library/Application Support/Firefox/Profiles/<profile>/cookies.sqlite` | **明文**（`moz_cookies.value`） | 否 | 否（最新值需已 checkpoint） | 最省事；FF142+ schema v16 起 expiry 用毫秒 |
| **Chrome** | `~/Library/Application Support/Google/Chrome/<Profile>/Cookies`（SQLite） | AES-128-CBC，密钥存 Keychain「Chrome Safe Storage」 | **是**（Keychain 授权弹窗） | 否 | 弹窗归因于 Transly.app |
| **Edge** | `~/Library/Application Support/Microsoft Edge/<Profile>/Cookies` | 同 Chrome，Keychain「Microsoft Edge Safe Storage」 | **是** | 否 | 同上 |
| **Brave** | `~/Library/Application Support/BraveSoftware/Brave-Browser/<Profile>/Cookies` | 同 Chrome（Keychain「Brave Safe Storage」） | 是 | 否 | |
| **Opera** | `~/Library/Application Support/com.operasoftware.Opera/Cookies` | 同 Chrome（Keychain「Opera Safe Storage」） | 是 | 否 | 不支持多 profile |
| **Vivaldi / Whale** | `~/Library/Application Support/Vivaldi/…`、`…/Naver/Whale/…` | 同 Chrome | 是 | 否 | |
| **Safari** | `~/Library/Cookies/Cookies.binarycookies`（备用：`~/Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies`） | **不加密**（二进制 plist） | **是**（需 Full Disk Access） | 否 | FDA 是最差 UX，需跳系统设置 |

### 2.2 Windows

| 浏览器 | Cookie 库路径 | 加密 | 读取是否需要权限/弹窗 | 需要关浏览器 | 备注 |
|---|---|---|---|---|---|
| **Firefox** | `%APPDATA%\Mozilla\Firefox\Profiles\<profile>\cookies.sqlite` | **明文** | 否 | 否 | 最省事 |
| **Chrome** | `%LOCALAPPDATA%\Google\Chrome\User Data\<Profile>\Network\Cookies` | AES-256-GCM（v10），密钥由 DPAPI 保护的 `Local State.os_crypt.encrypted_key`；旧 cookie 直接 DPAPI | **Chrome 127+ 被 ABE 阻断**（解密失败） | 否（但 ABE 才是拦路虎） | issue #10927 未决 |
| **Edge** | `%LOCALAPPDATA%\Microsoft\Edge\User Data\<Profile>\Network\Cookies` | 同 Chromium；Edge 亦引入 ABE | **同 ABE 风险** | 否 | `[推断]` Edge 随 Chromium 更新 |
| **Brave / Vivaldi / Whale** | `%LOCALAPPDATA%\BraveSoftware\Brave-Browser\User Data\…`、`…\Vivaldi\User Data\…`、`…\Naver\Naver Whale\User Data\…` | 同 Chromium | 随各自 Chromium 版本 | 否 | |
| **Opera** | `%APPDATA%\Opera Software\Opera Stable\…` | 同 Chromium | 随版本 | 否 | 不支持多 profile |
| **Safari** | —（macOS/iOS only） | — | — | — | |

> keyring_name 细节（决定 macOS Keychain 里的 service/account 名）：Chrome→`Chrome`、Edge→`Microsoft Edge`、Brave→`Brave`、Opera→`Opera`、Vivaldi→`Vivaldi`、Whale→`Whale`（Windows 上 Edge/Opera/Vivaldi 分别回落为 `Chromium`/`Chromium`/`Chrome`）。`[源码]`

---

## 三、加密机制细节（为什么有的要弹窗、有的会失败）

### 3.1 Chromium 系（Chrome/Edge/Brave/Opera/Vivaldi/Whale）——三平台三套

yt-dlp 源码 `ChromeCookieDecryptor` 类 docstring 的原文口径 `[源码]`：

| 平台 | v10 cookie | 非 v10 cookie | 密钥来源 |
|---|---|---|---|
| **macOS** | AES-128-CBC，密钥来自 Keychain | **明文**（旧数据） | `security find-generic-password -w -a "<浏览器>" -s "<浏览器> Safe Storage"` |
| **Windows** | AES-256-GCM，密钥被 DPAPI 加密 | **DPAPI 直接加密** | `Local State` JSON 的 `os_crypt.encrypted_key`（base64，`DPAPI` 前缀），用 `CryptUnprotectData` 解出 AES 密钥 |
| **Linux** | v10 AES-CBC 固定密钥 / v11 走 keyring | — | gnomekeyring / kwallet / basictext |

- **macOS 密钥派生**：`PBKDF2-SHA1(salt="saltysalt", iterations=1003, keylen=16)` → AES-128-CBC（`[源码]` `MacChromeCookieDecryptor.derive_key`，
  对照 Chromium `os_crypt_mac.mm`）。这也是为什么 yt-dlp 一定要过 Keychain：拿到「Chrome Safe Storage」口令后本地派生密钥。
- **Windows 密钥链**：`Local State` 里的 `os_crypt.encrypted_key` 本身是 DPAPI 密文（前缀 `DPAPI`），yt-dlp 用 `ctypes` 调
  `crypt32.CryptUnprotectData` 解出真正的 AES-256-GCM 密钥（`[源码]` `_get_windows_v10_key` / `_decrypt_windows_dpapi`）。

### 3.2 Chrome 127+ Windows App-Bound Encryption（本链路最大风险）

- **机制**（`[官方]` Google Security Blog，2024-07-30）：Chrome 127 起，Windows 端先用 DPAPI 保护，再叠一层
  **App-Bound Encryption**——由一个有系统权限的服务把「发起解密的应用程序身份」编码进密文，解密时校验；**换任何一个
  非 Chrome 程序来解密都会失败**。目标是打信息窃取恶意软件（infostealer）。首期迁移对象就是 **cookie**，后续扩展到
  密码/支付/持久令牌。
- **后果**（`[源码]` + `[官方]` issue #10927）：yt-dlp 解 `Local State` 的 `encrypted_key` 得到错误/空密钥 →
  `_get_windows_v10_key` 返回 None → `WARNING: failed to decrypt with DPAPI` → `AttributeError: 'NoneType' object has no attribute 'decode'`。
- **可配置项**：Google 提供了 `ApplicationBoundEncryptionEnabled` 企业策略可关闭；失败时 Chrome 在 Application 日志
  发 Event ID 257（source `Chrome`）。`[官方]`
- **工程含义**：**不要指望 Windows Chrome/Edge 的 `--cookies-from-browser` 稳定工作**。产品默认推荐 Firefox，或走手动
  cookies.txt 降级；不建议引导用户关 ABE（那是主动降低浏览器安全，且需改企业策略/注册表，对个人用户不成立）。`[推断]`

### 3.3 Firefox——明文，无加密

- 位置：`cookies.sqlite`；读取走 `moz_cookies` 表，`SELECT host, name, value, path, expiry, isSecure`，**`value` 直接取明文，
  无任何解密步骤**（`[源码]` `_extract_firefox_cookies`）。
- 注意 FF142+（cookies DB schema v16）把 expiry 从**秒**改成**毫秒**，yt-dlp 已按 `db_schema_version >= 16` 除以 1000 校正（`[源码]`）。
- 支持 `::CONTAINER`（多账号容器），`none` 表示非容器 cookie。`[官方]` README。

### 3.4 Safari——不加密但受 TCC 保护

- 格式：`Cookies.binarycookies` 是**二进制 plist**（每页 4KB 对齐 + 页表头），yt-dlp 内置解析器 `parse_safari_cookies`，
  **无加密**（`[源码]` `_extract_safari_cookies` / `DataParser`）。
- 唯一门槛是 **Full Disk Access**：`~/Library/Cookies` 与 Safari 容器目录受 macOS TCC 保护，读它必须给运行 yt-dlp 的进程
  （终端，或打包后的 Transly.app）授 Full Disk Access。yt-dlp 社区把它定为「只能外部解决」的问题（`[官方]` issue #7392 / PR #13190）。

---

## 四、yt-dlp `--cookies-from-browser` 行为与限制

### 4.1 语法与支持面 `[官方]` README

```
--cookies-from-browser BROWSER[+KEYRING][:PROFILE][::CONTAINER]
```

- 支持浏览器：`brave, chrome, chromium, edge, firefox, opera, safari, vivaldi, whale`。
- `+KEYRING`（仅 Linux Chromium）：`basictext | gnomekeyring | kwallet | kwallet5 | kwallet6`。
- `:PROFILE`：profile 名或路径；`:PROFILE` 缺省时用**最近访问**的 profile（`_find_files` 取 `st_mtime` 最新）。`[源码]`
- `::CONTAINER`（仅 Firefox）：容器名，`none` = 非容器；缺省用全部容器。`[官方]`

### 4.2 读取流程 `[源码]`

1. 定位 cookie 库（按平台路径，多 profile 取最新）；2. **复制**到临时目录（`_open_database_copy`，前缀 `yt_dlp`）；
3. 开临时 SQLite，读 `meta.version`（决定是否裁掉 hash 前缀，`meta_version >= 24`）；4. 按平台选解密器；5. 逐条解密
   `encrypted_value` → 组 `YoutubeDLCookieJar`（内存）→ 交给 extractor。

### 4.3 限制清单（按严重度）

| 限制 | 平台 | 原因 | 缓解 |
|---|---|---|---|
| **ABE 阻断** | Win Chrome/Edge 127+ | App-Bound Encryption 绑定应用身份 | 改用 Firefox / 手动 cookies.txt |
| **Keychain 弹窗** | macOS Chrome/Edge/Brave… | `security find-generic-password` 取密钥 | 产品引导用户「始终允许」 |
| **Full Disk Access** | macOS Safari | TCC 保护 `~/Library/Cookies` | 引导用户授 FDA，或改 Chrome/Firefox |
| **WAL 未提交** | 全平台 | 只复制主库、不带 `-wal` | 关浏览器或先完成一次登录 |
| **Linux keyring 探测** | Linux Chromium | 桌面环境 keyring 后端不一 | 显式 `+KEYRING`（本产品桌面端不涉及 Linux，仅备注） |
| **导出即全站** | 全平台 | `--cookies FILE` 写所有站点 cookie | 0600 权限、不落日志、不上传 |

### 4.4 关浏览器到底要不要？

- **锁不是问题**：yt-dlp 复制库再读，浏览器持锁不阻塞。`[源码]`
- **要关的是为了拿最新值**：Chrome/Firefox 的 cookie 库都是 SQLite WAL 模式，运行时最新写入在 `-wal` 侧文件、可能未
  checkpoint 进主库；yt-dlp 只复制主库 → 拿到的可能是几分钟前的快照。**「登录后马上抓取会员内容」这种场景务必关浏览器
  或用刚刚刷新过 cookie 的会话**。`[推断]`（WAL 语义是 SQLite 事实，未 checkpoint 时间窗口是工程推断）

---

## 五、Tauri sidecar 的安全读取

> 架构前提沿用 07 §2：Python sidecar（PyInstaller `--onedir`，`externalBin` 按 `-$TARGET_TRIPLE` 命名），Rust 侧 `spawn`
> 并持有 `Child`，stdio JSON lines 控制面。本节只补 cookie 相关的安全与权限。

### 5.1 原则：cookie 不出 sidecar、不落盘、不进日志

| 做法 | 说明 |
|---|---|
| ✅ 用 `cookiesfrombrowser=['chrome', None, None, None]`（Python API）或 `--cookies-from-browser chrome` | cookie 读进内存直接用于请求，**默认不写盘** `[源码]` |
| ✅ 下载动作整体放 sidecar 内完成 | cookie 不跨 IPC 边界；Rust/webview 只收「成功/失败/进度」 |
| ❌ 不要同时给 `--cookies FILE` | 那会把**全站** cookie 明文写盘 `[官方]` FAQ |
| ❌ 不要 `--print http_headers` / `--write-pages` / `-j` 带 cookie 的调试输出 | 会泄 `Cookie:` 头；`--write-pages` 落全量 HTTP 响应（含 `Set-Cookie`） |
| ❌ 不要开 verbose cookie 日志并持久化 | sidecar stderr 只在内存/短期缓冲，落盘前必须剥离 `Cookie:` 行 |

推荐实现：sidecar 暴露一个 `extract(url, browser, profile?)` 命令，内部构造 `YoutubeDL({'cookiesfrombrowser': [...]})`，
返回值只含结构化元数据（标题/格式/字幕列表），**永不返回 cookie 明文**；下载同理。`[推断]` 设计建议。

### 5.2 权限提示（macOS TCC 归属）

- **Keychain 弹窗归因于 Transly.app**：sidecar 是子进程，TCC 归「负责进程」= 打包后的 `.app`（同 07 §2.3）。首次读 Chrome
  会弹「Transly 想访问钥匙串里的 'Chrome Safe Storage'」，用户需选「始终允许」。`[官方]` TCC 机制（同 07 §8.1）。
- **Safari 需给 Transly.app 授 Full Disk Access**：在「系统设置 → 隐私与安全性 → 完全磁盘访问」勾选。这是硬门槛，产品应
  给一键跳转 + 失败提示，或干脆默认引导用户用 Firefox/Chrome 而非 Safari。`[官方]` issue #13190。
- **dev 构建坑**：从终端/IDE 直接跑时，TCC 归「终端/IDE」而非 Transly.app，权限测试必须在打包后复测。`[官方]`（同 07 §11.1）。

### 5.3 进程与命令安全

- sidecar 由 Rust `spawn`、`kill_on_drop`/退出清理，防孤儿进程（同 07 §2.3）。
- 命令参数（URL/browser/profile）由 Rust 侧**白名单校验**后传给 sidecar，禁止 webview 直接拼 shell 字符串（避免注入）。
  `[推断]` 设计建议。
- Windows 上建议默认 browser=`firefox`（ABE 免疫）；macOS 上 `chrome`/`firefox` 均可，`safari` 作显式备选。`[推断]`

---

## 六、失败降级：手动 cookies.txt

### 6.1 触发降级的场景

- Windows Chrome/Edge 触发 ABE（解密失败）；macOS Keychain 弹窗被用户拒绝；Safari 未授 FDA；目标浏览器未安装；用户
  只想给单站点 cookie 而非全站。`[推断]`

### 6.2 降级路径（按推荐度）

1. **浏览器扩展导出**（`[官方]` yt-dlp FAQ 点名）：Chrome 用 **Get cookies.txt LOCALLY**、Firefox 用 **cookies.txt**
   扩展，导出到本地文件。⚠️ FAQ 特别警告：非「LOCALLY」版的 "Get cookies.txt" 已被报恶意并下架，务必只装 LOCALLY 版。
2. **yt-dlp 自导出**：`yt-dlp --cookies-from-browser firefox --cookies cookies.txt`（可加任意目标 URL 触发一次空提取），
   得到 Netscape 格式全站 cookie。⚠️ 这是全站 cookie，必须提醒用户文件敏感。
3. **手动编辑**：首行必须是 `# Netscape HTTP Cookie File`（或 `# HTTP Cookie File`）；**换行符必须匹配 OS**——Windows 用
   CRLF（`\r\n`）、Unix/macOS 用 LF（`\n`），错了会 `HTTP Error 400`。`[官方]` FAQ。

### 6.3 存储与安全要求 `[推断]`（应写进实现）

- 存到应用数据目录（`~/Library/Application Support/Transly` / `%APPDATA%\Transly`），权限 **0600**。
- 不写入日志、不纳入崩溃上报、不云同步、**绝不上传服务器**（同 06 §6.3 硬规则）。
- 提供给用户「清除已导入 cookie」入口。

---

## 七、ToS / DMCA 风险与个人使用声明

> 结论：**cookie 读取机制本身不违法**——它是用户自己机器上、用户自己的登录凭据，yt-dlp 只在本机内存里用。所有法律风险
> 都绑定在「下载/复制受保护内容」这个**动作**上，与本分册的 cookie 链路是两回事。完整合规分析见 [06 §6.3](06-asr-subtitles.md)，此处只列与 cookie 相关的增量。

| 风险 | 说明 | 出处 |
|---|---|---|
| **YouTube ToS** | 禁止未经授权的下载/复制；cookie 只是「登录态」，不改变「下载」本身的违约性质 | `[官方]` 06 §6.3（ToS 原文抓取被墙，需法务复核） |
| **DMCA §1201 反规避** | 绕过签名/PO token 属规避技术保护措施；cookie 提取不构成规避，但「用 cookie + 绕签名下载」整体可能落入射程 | `[官方]` 17 U.S.C. §1201（见 06） |
| **App Store 5.2.3** | 应用不得未授权保存/下载第三方媒体（点名 YouTube 等）；带下载器的 macOS App 会被拒 | `[官方]` App Store Review Guidelines（见 06） |
| **凭据泄露** | cookies.txt 是**全站**会话凭据，落入他人之手 = 账号劫持；这是比 ToS 更直接的现实风险 | `[官方]` yt-dlp FAQ 原文警告 |

**个人使用声明的边界**（`[推断]`，建议写进 ADR，与 06 §6.3 同源）：
1. 主路径是用户本地文件；URL 下载只在用户**显式粘贴链接**且使用**用户自有 cookie** 时触发，**客户端本地执行**。
2. **不打包** cookie、**不建批量队列**、**不做服务端下载**、**不做「下载整个频道」**。
3. cookie 全在内存、不落盘、不上传（§五）。
4. 分市场开关：App Store 版关下载；官网版按法务结论决定（同 06 §6.3）。

---

## 八、风险（按严重度排序）

1. **Windows Chrome/Edge ABE 导致功能静默失效**：Chrome 127+ 已是事实，且会扩展到密码等更多秘密；`--cookies-from-browser chrome`
   在 Windows 上不可依赖，必须默认 Firefox + cookies.txt 双降级。`[官方]` + `[源码]`
2. **凭据泄露面**：一旦任何路径把 cookie 写盘/写日志/进崩溃上报，等于把用户全站会话暴露。安全边界（§五/§六）是硬要求，
   不是优化项。`[官方]` FAQ 警告、`[推断]` 工程风险。
3. **macOS 权限 UX 摩擦**：Keychain 弹窗 + Safari FDA 两条都要求用户主动授权，且 TCC 归属在 dev/打包间不一致，易在测试环境
   「误判为已通过」。`[官方]` TCC 机制、`[推断]` 体验评估。
4. **WAL 快照陈旧**：不关浏览器拿到的可能是旧 cookie，导致「明明登录了却 403」。需要在失败路径提示「关闭浏览器后重试」。`[推断]`
5. **合规红线**：下载器 + App Store 5.2.3 + ToS + DMCA 1201（详见 06 §6.3），是产品能否上线/上架的首要风险，优先于所有技术选型。`[官方]`

---

## 九、待真机复测项

- [ ] macOS 打包后：Chrome/Edge 首次 `--cookies-from-browser` 的 Keychain 弹窗文案与「始终允许」后的持续性；Safari 授 FDA 前后的可读性。
- [ ] Windows 10/11：Chrome 127+/Edge 最新版 `--cookies-from-browser` 是否复现 ABE 解密失败（预期失败，验证降级路径自动切换 Firefox）；Firefox 明文读取成功率。
- [ ] 不关浏览器 vs 关浏览器：同一登录态下「刚登录的视频」能否拿到最新 cookie（验证 WAL 陈旧的时间窗口大小）。
- [ ] sidecar 端到端：`cookiesfrombrowser` Python API 在 PyInstaller 打包产物内可用（sqlite3 模块、ctypes DPAPI、`security` 命令可用性），且 cookie 不出现在任何落盘日志。
- [ ] cookies.txt 降级：Netscape 格式 + 两端换行符（CRLF/LF）导入后 400 是否消除；0600 权限与「清除导入」入口。
- [ ] 合规：发布前法务复核 YouTube ToS 原文（youtube.com 当前网络环境不可达，需换环境抓取）与目标市场 App Store/商店政策逐字核对。

---

## 参考资料（一手来源）

- yt-dlp 源码 `yt_dlp/cookies.py`（master@2026-12-04，本机抓取）：`ChromeCookieDecryptor` / `MacChromeCookieDecryptor` / `WindowsChromeCookieDecryptor` / `_get_windows_v10_key` / `_get_mac_keyring_password` / `_extract_firefox_cookies` / `_extract_safari_cookies` / `_open_database_copy` / `_get_chromium_based_browser_settings` / `_firefox_browser_dirs`。
- yt-dlp `README.md` §Filesystem Options（`--cookies-from-browser` / `--cookies` / `--no-cookies-from-browser`）与 §Features。
- yt-dlp `FAQ.md`（wiki）："How do I pass cookies to yt-dlp?"（Netscape 格式、换行符、扩展、全站导出警告、429/403 用法）。
- Google Security Blog：*Improving the security of Chrome cookies on Windows*，2024-07-30（App-Bound Encryption、Chrome 127、`ApplicationBoundEncryptionEnabled`、Event ID 257）。
- yt-dlp issue #10927（DPAPI 解密失败，ABE 现象，open）；issue #7392 / PR #13190（Safari Full Disk Access 外部解法）。
- Chromium `components/os_crypt/sync/`：`os_crypt_mac.mm`（PBKDF2-SHA1 1003 次）、`os_crypt_win.cc`（DPAPI/AES-GCM）、`key_storage_linux.cc`（源码内引用的上游）。
- App Store Review Guidelines §5.2.3 / 17 U.S.C. §1201：见 [06 §6.3](06-asr-subtitles.md) 原文引用。
