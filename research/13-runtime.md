# 13 · 本地推理运行时（LLM 生命周期、GPU 后端与多模型共存）

> 范围：Transly 桌面端（macOS + Windows）本地 LLM 推理的运行时选型、Tauri sidecar 集成、CUDA/Vulkan/ROCm/Metal 探测与参数、8GB 显存预算、GGUF 获取与校验、并发/切换/回收、崩溃恢复，以及与 OCR/ASR/图片模型共存。
> 标注：`[实测]` = 本次在 Apple M5 / 16GB / macOS（Darwin 25.3）、llama.cpp build 8360 上跑出；`[官方]` = 官方文档/源码/发行物；`[源码]` = 代码事实；`[推断]` = 工程推算，未真机验证。
> 版本基线：llama.cpp master b12973（2026-12-03 nightly，本机 8360）；ONNX Runtime 1.30.x 文档（本机 1.19.2）；huggingface_hub 1.8.0；PyTorch 2.8.0；Tauri 2.13；Ollama 文档 2026-12；LM Studio 0.4.x。

---

## 0. 结论先行

1. **运行时选 llama.cpp `llama-server`，作为 Tauri sidecar 自托管**。MIT、单二进制、Metal/CUDA/Vulkan/ROCm 全覆盖、参数可控（KV 量化、ctx、fit、reasoning 关闭），是唯一同时满足「可分发 + 8GB 可控 + 全后端」的选项。`[官方]`
2. **一个常驻模型一个进程**（单模型模式），由应用层 Rust supervisor 管加载/卸载/健康检查/重启/切换。llama.cpp 的 router 模式（`--models-dir`）仍标 **experimental**，实测子进程被 kill 后 5–7s 才纠正状态，期间请求 500，不作生产依赖。`[实测]`
3. **Windows 默认发 Vulkan 包**（38.6MB，覆盖 NVIDIA/AMD/Intel），CUDA 包（375.5MB + cudart 391.4MB）作为可选加速下载；macOS 发 Metal 包（17.1MB）；CPU 包（25.6MB）保底。Vulkan 相对 CUDA 约 60–80% 吞吐，但省约 770MB 安装体积与驱动矩阵。`[官方]` 体积、`[推断]` 吞吐。
4. **8GB 安全上限：Qwen3-8B Q4_K_M + 16K ctx + q8_0 KV + FlashAttention**。权重 ~4.56GiB（4.9GB）、KV 16K q8 ≈ 1.125GiB、计算/上下文开销 ~0.8–1.3GiB，合计 ~6.5–7.0GiB；32K q8 的 KV 就到 2.25GiB，合计 ~7.6–8.1GiB，只剩 0–0.4GiB，极易换页/OOM。默认 `-c 16384`，`--fit` 作兜底。`[推断]` + 实测 0.6B 校验。
5. **下载与校验**：HF 官方 + ModelScope（国内）；校验用 HF LFS `sha256`（API 的 `lfs.oid`，实测与文件 sha256 完全一致），再落一份 `llama-gguf-hash` 逐张量清单；续传用 HTTP Range + `.part` + ETag；离线导入用 `--models-dir` / `ollama create` / `lms import`。`[实测]`/`[源码]`
6. **共存原则：GPU 单资源，同一时刻只跑一个 GPU 重任务**。LLM 常驻时 OCR/ASR 走 CPU/ANE，或先 sleep/unload LLM；macOS 用 `recommendedMaxWorkingSetSize`（实测 16GB 机器为 12713MiB）与 `os_proc_available_memory()`；Windows 用 DXGI `QueryVideoMemoryInfo` 的 budget，而不是 `nvidia-smi` 的 free。`[官方]`/`[实测]`
7. **崩溃恢复**：supervisor 状态机 + 指数退避 + 降级（ctx 减半 → `-ngl` 部分卸载 → CPU）；启动时清理孤儿进程与陈旧 socket；请求带 id 幂等，分段结果落盘续译。
8. **最大风险**：8GB 上多运行时叠加不会干净 OOM，而是 WDDM/统一内存换页造成长时间卡顿；必须在调度层串行化并留 0.5–1GB 余量。

> 范围说明：本文只覆盖桌面双端（macOS/Windows）。Android 需要单独的运行时评估（llama.cpp Android / MediaPipe LLM / NNAPI），Web 端只能走 WASM/WebGPU 小模型或云端，两者不复用本 sidecar 架构。

---

## 1. 运行时对比

| 维度 | llama.cpp server | Ollama | LM Studio | Python transformers | vLLM | MLX / mlx-lm |
|---|---|---|---|---|---|---|
| 形态 | 单二进制 HTTP server | 常驻服务 + CLI + 安装器 | 专有 GUI + 内置服务 | Python 库 | Linux GPU server | Apple 专用库 |
| 许可证 | MIT `[官方]` | MIT `[官方]` | 专有 EULA，限制再分发 `[官方]` | Apache-2.0 | Apache-2.0 | MIT |
| 可随应用分发 | ✓ | ✓（但安装器/服务冲突） | ✗ | ✓ | ✓（仅 Linux） | ✓（仅 Apple） |
| Windows GPU | CUDA/Vulkan/ROCm/SYCL/OpenVINO | CUDA/ROCm/Vulkan | CUDA/Vulkan（内置 llama.cpp）、MLX | CUDA（需自建） | CUDA/ROCm | ✗ |
| macOS GPU | Metal（官方包内置） | Metal（llama.cpp/MLX runner） | Metal（llama.cpp/MLX） | MPS | ✗ | ✓ |
| GGUF | 原生 | 原生（自有 blob 存储） | 原生 | ✗（需转换） | ✗（需转换） | ✗（需转换） |
| KV 量化 | 每模型可配 `-ctk/-ctv` | 全局 `OLLAMA_KV_CACHE_TYPE` | GUI/API 配置 | 手写 cache | 支持 | 有限 |
| 并发 | `-np` + continuous batching | `OLLAMA_NUM_PARALLEL`、队列 | JIT + TTL | 手写 | 强 | 手写 |
| 模型切换 | router（experimental）或进程级 | 内置 LRU + keep_alive | JIT + TTL 自动卸载 | 手写 | 多模型 | 手写 |
| 可控性 | 全参数 | 环境变量为主 | GUI 为主 | 全 Python | 全参数 | 全参数 |
| 适用结论 | **主路径** | 可选 BYO 适配器 | 仅 BYO 适配器 | 仅转换/研究 | 排除（桌面） | Apple 备选 |

### 1.1 llama.cpp server 为什么是主路径

- **参数即产品能力**：`-ngl`、`-c`、`-ctk/-ctv`、`-fa`、`-np`、`--fit`、`--sleep-idle-seconds`、`--cache-ram`、`--models-*`、`--api-key`、`--metrics`，全部可按模型/设备下发。`[官方]`
- **单进程隔离**：模型崩溃只死一个子进程，supervisor 可重启；内存释放靠进程退出，干净且可预测。
- **LLM 专用**：不承担 OCR/ASR，避免 Python 依赖与 GIL；与 Python sidecar 解耦。
- **发行物现成**：每夜构建按后端拆包，Windows/macOS/Linux 全覆盖（见 §3.2）。`[官方]`

### 1.2 Ollama：可选适配器，不做内嵌

- 优点：API 稳定（`/api/chat`、`/api/ps`、`/api/pull`、`/api/create`）、并发语义清晰（`OLLAMA_MAX_LOADED_MODELS` 默认 3×GPU、`OLLAMA_NUM_PARALLEL` 默认 1、`OLLAMA_MAX_QUEUE` 512、超限 503）、keep_alive 可控（`-1` 常驻 / `0` 立即卸载）。`[官方]`
- 缺点：模型存储在自有 blob 库（`blobs/sha256-*` + `manifests/`），与应用模型目录双份；KV 量化与并行是全局环境变量；需要用户安装服务，和 Tauri 更新生命周期冲突。
- 结论：只做「已有 Ollama」的 BYO provider（`http://127.0.0.1:11434`），不打包、不代管。

### 1.3 LM Studio：不可分发，只能 BYO

- 专有 EULA 明确限制再分发/再许可；桌面应用 + `llmster` 无头守护进程，`lms` CLI 可 `server start`、`load --gpu --context-length`、`unload`；v1 REST 有 `models/load|unload|download`，JIT 加载 + idle TTL 自动卸载。`[官方]`
- 结论：同 Ollama，只做可选 provider（`http://127.0.0.1:1234`），绝不随包分发。

### 1.4 Python transformers：只做转换与研究

- 8GB 上 Qwen3-8B FP16 权重 ~16GB，放不下；4-bit 需 bitsandbytes 等额外栈，Windows 支持与打包都更重；无 GGUF、无内置 server、无 continuous batching。`[官方]` 权重体积、`[推断]` 工程成本。
- 保留用途：`convert_hf_to_gguf.py` 转换、量化对比、OCR/ASR 模型定义（由 Python sidecar 承担，不在 LLM 路径）。

### 1.5 其他

- **vLLM**：吞吐强，但面向 Linux + NVIDIA/ROCm 服务器，无 Windows/macOS 桌面路径，排除。
- **MLX / mlx-lm**：Apple Silicon 上快，但仅 Apple、模型格式与 GGUF 不同，跨端一致性差；作为 macOS 性能备选，不作主路径。
- **llama-cpp-rs / FFI 直接链接**：省一个进程，但失去崩溃隔离、模型热切换与多后端动态加载，签名/构建复杂度更高；不推荐。

---

## 2. 推荐架构

```
┌──────────────────────────── Tauri 2 (Rust core) ────────────────────────────┐
│  RuntimeManager    硬件探测 / 后端包选择 / 参数 profile / 降级              │
│  ModelStore        GGUF 目录 / 元数据 / 校验清单 / 许可证                    │
│  Downloader        HF + ModelScope / Range 续传 / sha256 / 代理              │
│  ProcessSupervisor spawn / health / restart / killpg|Job / 日志环形缓冲      │
│  JobScheduler      GPU lease / 队列 / 优先级 / 取消                          │
│  LlmClient         OpenAI 兼容 / SSE / 超时 / 重试 / 请求去重                │
└───────────────┬───────────────────────────────┬─────────────────────────────┘
                │ UDS (macOS) / 127.0.0.1:port   │ stdio + local socket
                ▼                               ▼
      llama-server (Metal/CUDA/Vulkan/CPU)   transly-ai sidecar (Python)
      单模型进程，按需加载/休眠                 ONNX Runtime / CTranslate2 /
                                               PyTorch：OCR、ASR、图像修复
```

### 2.1 组件职责

| 组件 | 职责 | 关键约束 |
|---|---|---|
| RuntimeManager | 探测设备、选后端包、生成启动参数、记录 profile | 探测必须用「将要运行的那个二进制」，避免版本/驱动错配 |
| ModelStore | 模型目录布局、元数据、`manifest.sha256`、许可证文件 | 模型不进安装包；目录可迁移 |
| Downloader | 解析 HF/ModelScope、断点续传、校验、代理 | 下载与校验分离；先 `.part` 后原子改名 |
| ProcessSupervisor | 拉起/健康/重启/退出清理 | 必须用进程组/Job object，防孤儿 |
| JobScheduler | GPU 租约、串行化、优先级、取消 | 同一时刻一个 GPU 重任务 |
| LlmClient | OpenAI 兼容调用、流式、超时、重试 | 请求 id 幂等；503=加载中 |

### 2.2 进程模型：单模型进程，不用 router 做生产

**推荐**：每个常驻模型一个 `llama-server` 进程，参数在启动时固定；切换模型 = 停旧进程 + 起新进程。

理由（实测）：

- router 模式启动即打 `NOTE: router mode is experimental`。`[实测]`
- router 为每个模型起子进程，监听 `127.0.0.1:<ephemeral>`，router 自己只做代理；子进程被 `kill -9` 后，router 仍报 `loaded`，下一次请求返回 `500 proxy error: Could not establish connection`，约 5–7s 后才纠正为 `unloaded`；期间 `load` 返回 200 但状态仍 `unloaded`。`[实测]` build 8360。
- 单模型模式下 `/health` 语义明确：加载中 `503 {"error":{"message":"Loading model"...}}`，就绪 `200 {"status":"ok"}`。`[实测]`/`[官方]`

**router 仍可用于**：开发期模型管理 UI、`/models/sse` 的下载/加载进度、多模型演示。若使用，必须固定 nightly 版本并做崩溃回归（master 已加 `--models-memory-margin`、SSE 状态事件）。`[官方]`

### 2.3 HTTP 契约

| 端点 | 用途 | 备注 |
|---|---|---|
| `GET /health` | 就绪探针 | 200=ready，503=loading；公开，无鉴权 `[实测]` |
| `POST /v1/chat/completions` | 翻译主接口 | OpenAI 兼容，支持 SSE 流式 |
| `GET /v1/models` | 模型列表 | 契约稳定 |
| `GET /props` | ctx、模板、slot 数 | 需 API key `[实测]` |
| `GET /slots` | 每 slot 进度/速度 | 需 API key；无 slot 时 400 `[实测]` |
| `GET /metrics` | Prometheus 指标 | 需 API key；router 模式需 `?model=` `[官方]` |
| `POST /models/load` / `unload` | 显式加载/卸载 | 仅 router 模式；单模型模式用进程生命周期 |
| `GET /models/sse` | 下载/加载进度事件 | 单模型模式也可用 `[官方]` |

**鉴权**：`--api-key <random>`（或 `--api-key-file`）。实测 `/health`、`/models`、`/v1/models` 公开；`/props`、`/slots`、`/metrics` 无 key 返回 401。`[实测]` 这层 key 只防同机其它进程误用，不防同用户恶意进程（可从命令行读到）；真正的边界是 UDS + 目录权限。

**端口策略**：

- macOS：`--host $TMPDIR/transly-llm.sock`，实测绑定 `unix:///...`，`/health` 可用；`$TMPDIR` 为每用户 0700 目录（实测 49 字符），UDS 路径远低于 104 上限。`[实测]`/`[官方]` 头文件。
- Windows：`--host 127.0.0.1 --port 0`，从 stdout 解析 `server is listening on http://127.0.0.1:<port>`；避免固定端口冲突，绑定 loopback 不触发防火墙弹窗。`[实测]`（macOS 同机制）
- 进程退出后 socket 文件可能残留，启动前必须 `unlink`；端口无此问题。`[实测]`

### 2.4 Tauri sidecar 集成

**配置**（`src-tauri/tauri.conf.json`）：

```json
{
  "bundle": {
    "externalBin": ["binaries/llama-server"]
  }
}
```

同目录必须存在带 target triple 后缀的二进制，如 `llama-server-aarch64-apple-darwin`、`llama-server-x86_64-pc-windows-msvc`。`[官方]`

注意：`sidecar()` 只传**文件名**（`llama-server`），不要传 `binaries/llama-server`；`binaries/...` 是 `externalBin` 的源路径，打包后二进制位于应用可执行目录旁。`[官方]`

**Rust 侧**：

```rust
use tauri_plugin_shell::ShellExt;
use tauri_plugin_shell::process::CommandEvent;

let cmd = app.shell().sidecar("llama-server")?
    .args(args)
    .env("LLAMA_CACHE", model_dir)
    .set_process_group(true)   // POSIX: killpg; Windows: Job object
    .kill_on_drop(true);
let (mut rx, mut child) = cmd.spawn()?;
while let Some(ev) = rx.recv().await {
    match ev {
        CommandEvent::Stdout(line) => { /* 解析 "listening on" / 日志 */ }
        CommandEvent::Stderr(line) => { /* 错误分类：OOM/驱动/文件损坏 */ }
        CommandEvent::Terminated(p) => { /* 重启状态机 */ }
        _ => {}
    }
}
```

关键点（均来自插件源码）：

- `set_process_group(true)` 在 POSIX 用 `killpg`、Windows 用 Job object 终止整棵进程树；`kill_on_drop(true)` 在 `CommandChild` 被 drop 时兜底。这正是防 sidecar 孤儿的正解。`[源码]`
- Windows 下插件以 `CREATE_NO_WINDOW` 启动，不会闪控制台。`[源码]`
- `CommandEvent::{Stdout,Stderr,Terminated}` + `CommandChild::pid()` 足以做日志、健康与退出码分类。`[源码]`
- 权限：`capabilities` 里需 `shell:allow-spawn`/`shell:allow-execute`，并在 `allow` 中声明 sidecar 名称与参数范围（`sidecar: true`）。`[官方]`

**IPC 选择**：

- 控制面/日志：stdout（JSON lines 或文本）。
- 推理面：UDS（macOS）/ loopback（Windows）+ OpenAI HTTP；Rust 用 `reqwest::ClientBuilder::unix_socket(path)`。`[官方]`
- 不要把音频帧/大图走 Tauri event 系统；走本地 socket 或 Python sidecar 内部队列。`[官方]`（Tauri 文档明确 event 不面向低延迟高吞吐）

### 2.5 打包、签名与体积

- macOS：sidecar 及其依赖的 `libggml*.dylib`、`libllama*.dylib`、`libmtmd*.dylib` 必须在 `externalBin`/`Frameworks` 内一起 codesign + notarize；Hardened Runtime 下未签名 dylib 会被拦。`[官方]`
- Windows：DLL 与 exe 同目录；静态链接可省 VC++ 运行库；CUDA 包的 `cudart` DLL 单独分发（见 §3.2）。
- 体积（zip，2026-12-03 b12973）：macOS arm64 17.1MB / x64 12.8MB；Windows CPU 25.6MB / Vulkan 38.6MB / CUDA 375.5MB（另 cudart 391.4MB）/ ROCm 314.8MB。`[官方]`
- 模型权重不进安装包；首次启动按设备下载。

### 2.6 启动时序（建议）

1. App 启动 → 读上次 profile 与设备指纹（GPU 名 + 驱动版本）。
2. 若 `active_model` 存在：后台拉起 `llama-server`（`--sleep-idle-seconds` 长），UI 显示「预热中」；冷启动实测 6.5s（Metal 首次编译 + 397MB 模型），后续启动显著更快。`[实测]`
3. 用户首次翻译：若进程未就绪，请求排队并显示进度；就绪后放行。
4. 空闲 10–30 分钟：`--sleep-idle-seconds` 自动释放模型与 KV；下次请求自动唤醒（0.6B 实测 0.33s；8B 预期 1–3s，`[推断]`）。
5. 切换模式（标准 ↔ 敏感）：停旧进程 → 起新进程；不要在同一进程内换模型。

---

## 3. GPU 后端：探测、发行包与启动参数

### 3.1 探测（按可靠性排序）

**首选：用即将运行的二进制自报**

```sh
llama-server --list-devices
```

实测 macOS 输出：

```
Available devices:
  MTL0: Apple M5 (12124 MiB, 12123 MiB free)
  BLAS: Accelerate (0 MiB, 0 MiB free)
```

格式来自 ggml 设备 API（`- %-8s: %s (%zu MiB, %zu MiB free)`），对所有后端一致（CUDA0 / Vulkan0 / ROCm0 / MTL0 / CPU）。`[源码]`/`[实测]`

**辅助探测**：

| 平台 | 手段 | 用途 |
|---|---|---|
| Windows NVIDIA | `nvidia-smi --query-gpu=name,memory.total,driver_version,compute_cap --format=csv,noheader,nounits` | 判断是否值得下载 CUDA 包；驱动版本门槛 |
| Windows 任意 GPU | DXGI `IDXGIAdapter3::QueryVideoMemoryInfo`（local/non-local） | **进程可用预算**，比 total/free 更准；超预算会换页卡顿 `[官方]` |
| Windows 任意 GPU | `vulkaninfo --summary`（可选） | Vulkan 设备/驱动诊断 |
| macOS | `system_profiler SPDisplaysDataType -json`、`sysctl -n hw.memsize`、`hw.model` | 芯片名、Metal 家族、物理内存 `[官方]` |
| macOS 运行时 | `MTLDevice.recommendedMaxWorkingSetSize`、`os_proc_available_memory()` | GPU 建议上限、进程剩余可用内存 `[官方]` |

实测 M5/16GB：`recommendedMaxWorkingSetSize = 12713.12 MB`（约 75%）。`[实测]`

**注意**：

- `nvidia-smi` 的 free 是驱动视角，不等于本进程可用；Windows 必须用 DXGI budget，并留 512MB–1GB 余量。`[官方]`
- 混合显卡笔记本需在 Windows「设置 → 显示 → 图形」为应用指定「高性能」，否则 sidecar 可能落到 iGPU；应用内应检测到落在 iGPU 时提示用户。`[官方]`（Windows 图形设置）

### 3.2 发行包选择

| 目标 | 推荐包 | 体积 | 说明 |
|---|---|---|---|
| macOS Apple Silicon | `llama-bXXXXX-bin-macos-arm64.tar.gz` | 17.1MB | Metal 内置，无需额外驱动 `[官方]` |
| macOS Intel | `...-macos-x64.tar.gz` | 12.8MB | Metal 可用则用，否则 CPU |
| Windows NVIDIA（默认） | `...-win-vulkan-x64.zip` | 38.6MB | 覆盖 NVIDIA/AMD/Intel，免 CUDA 工具链 `[官方]` |
| Windows NVIDIA（可选加速） | `...-win-cuda-12.4-x64.zip` + `cudart-...win-cuda-12.4-x64.zip` | 375.5 + 391.4MB | 驱动 ≥551（12.4）；13.5 包需更新驱动 `[官方]` |
| Windows AMD | Vulkan（默认）；ROCm 可选 | 38.6 / 314.8MB | ROCm 10.0 包仅对受支持卡；7650 GRE 走 Vulkan 更稳 `[官方]`/`[推断]` |
| Windows CPU | `...-win-cpu-x64.zip` | 25.6MB | 无 GPU 或驱动异常兜底 |
| Linux（CI/服务端） | `...-ubuntu-x64` / `-vulkan-x64` / `-cuda-*` | 23.8–233.7MB | 桌面端不发布，但可用于基准 |

**策略**：安装包内置 CPU + Vulkan（Windows）/ Metal（macOS）；首次检测到 NVIDIA 且用户选择「加速」时，再下载 CUDA 包（含 cudart），校验后启用；失败自动回退 Vulkan。

### 3.3 启动参数（按后端）

通用翻译 profile（Qwen3-8B / 敏感 8B）：

```sh
llama-server \
  -m <model.gguf> \
  --host <uds 或 127.0.0.1> --port <0 或固定> \
  --api-key <random> \
  -ngl 99 -c 16384 \
  -ctk q8_0 -ctv q8_0 -fa on \
  -np 1 -b 512 -ub 256 \
  --jinja --reasoning off \
  --temp 0.2 --top-p 0.9 --top-k 40 --repeat-penalty 1.05 \
  --cache-ram 1024 --no-webui --metrics \
  --sleep-idle-seconds 900 \
  --threads <物理核数>
```

要点：

- `-ctk/-ctv q8_0` **必须配 `-fa on`**：源码在量化 V cache 且未开 FA 时直接抛 `quantized V cache requires flash attention`。`[源码]`
- `--reasoning off` 会同时把模板变量 `enable_thinking` 置为 `false`（源码 `arg.cpp` 的 `--reasoning` 分支），实测日志打印 `chat template, thinking = 0`，prompt 中生成空的 `<think></think>`。不要再手写 `--chat-template-kwargs '{"enable_thinking":false}'`，该写法已被标记 deprecated。不关的话，Qwen3 默认先吐思维链，翻译延迟和 token 成本都会翻倍。`[源码]`/`[实测]`
- `-np 1` 单用户串行；应用层做队列。要并发时必须显式 `-kvu`（统一 KV 池），否则 `-c` 会被按 slot 均分（实测 `-c 4096 -np 2` → `n_ctx_seq=2048`，`kv_unified=false`）。`[实测]`/`[源码]`
- `-ub 256` 降低计算缓冲，翻译场景 prompt 短，prefill 损失可接受；`--cache-ram 1024` 把默认 8192MiB 的 host prompt cache 压到 1GB，避免常驻内存膨胀。`[官方]`
- `--sleep-idle-seconds` 让空闲时释放模型与 KV，进程保留；比直接杀进程唤醒更快。`[官方]`/`[实测]`

按后端差异：

| 后端 | 关键参数 | 备注 |
|---|---|---|
| macOS Metal | `-ngl 99`、`-fa on`、q8 KV | 统一内存；`--mlock` 不需要；首次启动 Metal 编译约 6.5s `[实测]` |
| Windows CUDA | `-ngl 99`、`-fa on`、q8 KV；`CUDA_VISIBLE_DEVICES` 选卡 | 需匹配 cudart；`GGML_CUDA_ENABLE_UNIFIED_MEMORY` 仅 Linux `[官方]` |
| Windows Vulkan | `-ngl 99`、`-fa on`、q8 KV；`-dev Vulkan0` | 若 FA/量化 KV 不支持 → 回退 f16 KV + 8K ctx；`GGML_VK_ALLOW_SYSMEM_FALLBACK=1` 可把 OOM 变慢速兜底 `[源码]` |
| Windows/Linux ROCm | `-ngl 99`；`HIP_VISIBLE_DEVICES`；必要时 `HSA_OVERRIDE_GFX_VERSION` | gfx1102（7600/7650 GRE 级）支持有限，优先 Vulkan `[官方]`/`[推断]` |
| CPU | `-ngl 0`、f16 KV、`-t <物理核>` | q8 KV 需 FA，CPU 上不保证；4B 才实用 `[源码]`/`[推断]` |

**自动适配**：启动前跑一次

```sh
llama-fit-params -m <model.gguf> [-c <期望 ctx>] [-np 1]
```

实测 0.6B：`-c 8192 -np 1` 投影 1569MiB，耗时 0.11s，输出 `-c 8192 -ngl -1`；不带 `-c` 时投影 5151MiB。它复用 `--fit` 的内存模型，可在模型安装/驱动更新后跑一次并缓存 profile。`[实测]`

### 3.4 8GB 显存：context 与 KV 量化预算

Qwen3-8B：36 层、8 个 KV head、head_dim 128（HF `config.json`：`num_hidden_layers=36`、`num_key_value_heads=8`、`head_dim=128`、`max_position_embeddings=40960`；官方标 32K 原生 + YaRN 扩展）。KV 每 token：

```
FP16: 2(K,V) × 36 × 8 × 128 × 2B = 147,456 B = 144 KiB/token
q8_0: 一半 = 72 KiB/token
q4_0: 四分之一 = 36 KiB/token
```

实测校验（Qwen3-0.6B，28 层、8 KV head、128 dim，8K ctx、q8 KV）：llama.cpp 内存明细 `context 476 MiB`，与 `28×8×128×2×1B×8192 ≈ 448MiB`（加对齐）吻合。`[实测]`

| ctx | FP16 KV | q8_0 KV | q4_0 KV |
|---|---|---|---|
| 4K | 0.56 GiB | 0.28 GiB | 0.14 GiB |
| 8K | 1.13 GiB | 0.56 GiB | 0.28 GiB |
| 16K | 2.25 GiB | 1.13 GiB | 0.56 GiB |
| 32K | 4.50 GiB | 2.25 GiB | 1.13 GiB |

8GB 整机预算（4060，DXGI budget 约 7.5–7.8GiB）：

| 组成 | 16K q8 | 32K q8 | 说明 |
|---|---|---|---|
| 权重 Q4_K_M | 4.56 | 4.56 | Qwen3-8B（4.9GB）；敏感版 5.03GB≈4.68GiB |
| KV | 1.13 | 2.25 | 公式见上 |
| 计算/图缓冲 | 0.5–0.8 | 0.5–0.8 | `-ub 256` 取下限；实测 0.6B 为 300MiB |
| 驱动/上下文 | 0.3–0.5 | 0.3–0.5 | 每进程 CUDA context，`[推断]` |
| 合计 | **6.5–7.0** | **7.6–8.1** | 32K 只剩 0–0.4GiB |

结论：

- **默认 16K + q8_0 + FA**：按 7.5–7.8GiB 预算留 0.5–1.3GiB 给 OCR/ASR/系统，稳定。
- 需要 32K：降 Q4_K_S / IQ4_XS（省 ~0.5GB）或换 Qwen3-4B；不要硬上 32K q8。
- 长文档翻译靠**分段**而不是堆 ctx；SRT/网页段落通常 <2K token。
- `--fit on`（默认）+ `--fit-target 768` + `--fit-ctx 8192`：不钉 `-c` 时让 llama.cpp 按当时 free 选最大 ctx；钉了 `-c` 就按钉的值，fit 不再调 ctx。`[官方]`
- 再紧：`--no-kv-offload` 把 KV 放 RAM（慢但省显存），或 `-ngl` 减层（如 28/36）部分卸载。`[官方]`

### 3.5 加载、预热与休眠实测

| 场景 | 实测 | 说明 |
|---|---|---|
| 冷启动（首次 Metal 编译 + 397MB 模型） | 6.50s 到 `/health` 200 | 同环境另一次启动里 Metal 管线编译耗时 6.8s；之后启动复用缓存，会明显更快 `[实测]` |
| 加载中探针 | 503 `Loading model` | 客户端应轮询而非直接失败 `[实测]` |
| 空闲休眠 | `--sleep-idle-seconds 5` → `is_sleeping:true` | `/props` 可查 `[实测]` |
| 唤醒 | 0.6B 唤醒 + 4 token 用时 0.33s | 8B 预计 1–3s（page cache 热）`[实测]`/`[推断]` |
| 并发 | `-np 2`，两条 150-token 请求各 1.04s | continuous batching 生效 `[实测]` |
| 0.6B 吞吐（M5） | pp128 4818 t/s，tg64 161 t/s | `llama-bench` `[实测]` |

---

## 4. 多模型并发、切换与内存回收

### 4.1 并发语义

- `-np` 默认 auto = 4 且 `kv_unified=true`；显式 `-np N>1` 时默认 **非统一**，`n_ctx_seq = n_ctx / N`，总 KV = `n_ctx`。实测 `-c 4096 -np 2` → 每 slot 2048。`[源码]`/`[实测]`
- 单用户翻译建议 `-np 1` + 应用层队列；要 2 路并发则 `-np 2 -kvu`（共享池），并用 `--kv-unified-per-slot` 限制单请求上限。`[官方]`
- `--cont-batching` 默认开；`-np 1` 下无影响。`[官方]`

### 4.2 切换策略

| 切换 | 做法 | 代价 |
|---|---|---|
| 标准 8B ↔ 敏感 8B | 停进程 → 起进程（或 router unload/load） | 冷 8–12s，热 2–4s `[推断]` |
| 8B ↔ 4B（低配降级） | 同上；4B 权重 2.4GB，加载更快 | 质量下降，需回归 |
| 目标语言/术语表 | 不换模型，换 system prompt | 复用 KV 前缀，prefill 更省 |
| 切换前预取 | 用户悬停/选择模式时预加载 | 用内存换感知延迟 |

- 切换后**不要复用旧进程的 KV**：停进程即释放；若用 router，`POST /models/unload` + `/slots/{id}?action=erase`。`[官方]`
- 敏感模式建议**新进程 + 新 key + 清空 prompt cache**，避免上一模式文本残留在 slot 缓存。`[推断]`（隐私）

### 4.3 内存回收

| 运行时 | 回收手段 | 说明 |
|---|---|---|
| llama.cpp | 进程退出（最干净）；`--sleep-idle-seconds` 释放模型+KV；`--cache-ram 0/1024` 限制 host 缓存 | KV 在加载时按 `-c` 固定分配，不能运行中缩小 `[官方]` |
| ONNX Runtime | 销毁 `InferenceSession`；`enable_cpu_mem_arena=False`；`enable_mem_pattern=False`（一次性大图） | arena 默认只增不减 `[官方]` |
| PyTorch | `del model; gc.collect(); torch.mps.empty_cache()` / `torch.cuda.empty_cache()` | MPS 还有 watermark 机制（见 §7）`[官方]` |
| CTranslate2 | `del translator; gc.collect()`；进程退出最稳 | CUDA 缓存分配器不保证立即归还 `[推断]` |

- Windows：任务管理器/`nvidia-smi` 看到的显存下降可能滞后；以 DXGI `CurrentUsage` 为准。`[官方]`
- macOS：`os_proc_available_memory()` 在每次调度前现查，不要缓存。`[官方]`

---

## 5. 崩溃恢复

### 5.1 失败模式

| 现象 | 根因 | 处理 |
|---|---|---|
| 启动即退，stderr `failed to allocate` / `out of memory` | 权重+KV+compute 超预算 | 降 ctx（16K→8K）→ 降 `-ngl`（36→28）→ CPU |
| 加载成功，首请求崩 | 量化/FA 组合不被后端支持 | 读 stderr；回退 f16 KV、关 FA、换 Vulkan/CPU |
| Vulkan `VK_ERROR_DEVICE_LOST` | 驱动重置/超时 | 重启进程；本会话禁用该后端 |
| Windows 进程被杀、驱动重置 | TDR（默认 2s）`[官方]` | 重启；避免超长单 kernel（一般不会） |
| router 子进程死，父进程仍报 loaded | router 状态未及时回收（build 8360） | 请求 500；5–7s 后才标记 unloaded，下次请求需重新加载；生产不用 router `[实测]` |
| socket 文件残留 | 非正常退出 | 启动前 `unlink`；失败重试 `[实测]` |
| 模型文件损坏/截断 | 下载中断/磁盘错误 | sha256 校验；`--check-tensors`；隔离并重下 |

### 5.2 Supervisor 状态机

```
Stopped → Starting → Ready → Busy → Stopping → Stopped
                 ↘ Failed → Backoff → Starting
```

规则：

- 启动超时：0.6B 冷启动 6.5s；8B 冷盘给 60–90s，超时判失败。`[实测]`/`[推断]`
- 健康探针：每 5s `GET /health`；503 视为 loading，连续 3 次超时/连接拒绝 → 重启。
- 退避：1s、2s、4s、8s，上限 30s；5 分钟内 3 次失败 → 降级 profile（§8）。
- 失败分类：读 stderr 关键字（`out of memory`、`failed to allocate`、`device lost`、`error loading model`），决定降级维度而不是盲目重启。
- 请求重试：仅对连接失败/503 重试；对已开始流式的请求不重试，避免重复输出；用 request id 去重。

### 5.3 幂等与断点续译

- 翻译任务按 `document_id + segment_index` 落盘状态（SQLite）；每次只提交未完成分段；崩溃后从最后完成段继续。`[推断]`
- 同一段落的请求带 `request_id`，结果缓存到段落表；重试命中缓存直接返回。
- 流式输出只在 UI 展示，**以落盘的最终结果为准**；崩溃时丢弃半截流。
- 批量字幕：每 N 段提交一次 checkpoint，避免整片重跑。

### 5.4 孤儿与端口清理

- POSIX：Tauri `set_process_group(true)` → `killpg(pid, SIGKILL)`；启动时扫描 pidfile + `kill(pid,0)` + 进程名匹配。`[源码]`
- Windows：同上的 Job object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），父进程退出即整组终止。`[源码]`/`[官方]`
- 启动时清理：陈旧 `.sock`（`unlink`）、旧 pidfile、临时 `.part`（保留可续传的）、崩溃日志转储。
- 单实例：Tauri single-instance 插件，避免两个 app 抢同一模型目录/端口。`[官方]`

---

## 6. GGUF 获取：来源、校验、续传、离线导入

### 6.1 来源

| 来源 | 适用 | 说明 |
|---|---|---|
| Hugging Face | 默认 | `/{repo}/resolve/{rev}/{file}`，302 到 CDN，支持 Range；LFS 文件有 `lfs.oid`（sha256）`[官方]`/`[实测]` |
| ModelScope | 国内网络 | `snapshot_download`；源码用 Range 续传 + sha256 流式校验 `[源码]` |
| Ollama registry | 已有 Ollama 用户 | `ollama pull`；blob 内容寻址，`ollama create` 可导入本地 GGUF `[官方]` |
| LM Studio 目录 | 已有 LM Studio 用户 | `lms get` / `lms import`；不代管 `[官方]` |
| 本地文件 | 离线/自建 | 用户选择 `.gguf`，复制/硬链到模型目录并登记 |
| 自建镜像 | 企业/受限网络 | 可配置 base URL + 代理；必须带 sha256 清单 |

**不要**把权重打进安装包：体积、许可证、更新频率都不合适。

### 6.2 校验

1. **HF LFS sha256**：`GET https://huggingface.co/api/models/{repo}/tree/{rev}?recursive=true` 的 `lfs.oid` 即文件 sha256；下载后流式计算比对。实测 `unsloth/Qwen3-0.6B-GGUF` 的 Q4_K_M：`lfs.oid = ac2d9771…524a`，本地 `shasum -a 256` 完全一致。`[实测]`
2. **GGUF 结构校验**：`llama-gguf-hash --sha256 model.gguf` 生成逐张量 + 整文件清单；`--check manifest.sha256` 复验。实测 397MB 用时 1.7s，输出 `Verification results ... Success`。`[实测]` 5GB 约 20–30s，适合安装时一次，不必每次启动。
3. **加载期校验**：`--check-tensors` 检查张量数据非法值；GGUF 头损坏会直接报错。`[官方]`
4. **策略**：下载 → 校验 → 写 `manifest.sha256` + `model.json`（repo、rev、quant、size、sha256）→ 原子改名；校验失败删除并重试。启动时只做大小/存在性快速检查，完整校验放「修复」按钮。

### 6.3 断点续传

| 实现 | 机制 | 事实 |
|---|---|---|
| huggingface_hub | `.incomplete` 临时文件 + HTTP Range；断点重试；LFS sha256 校验 | 1.8.0 已移除 `resume_download` 参数，续传是默认行为 `[源码]` |
| llama.cpp 下载器 | `.part` + `.etag`；HEAD 取 ETag，partial 的 ETag 不匹配则丢弃；206 校验；416/200 回退重下；文件锁防并发 | `common/download.cpp` `[源码]` |
| llama-server router | `POST /models` 后台下载，`/models/sse` 进度；`/models/unload` 暂停并保留 partial，重新 POST 续传；`DELETE` 丢弃 partial | `[官方]` |
| Ollama | `sha256-<digest>-partial` 多段文件 + Range；分片并发、stall 检测、重试；完成后 sha256 校验，失败删除 | `[源码]` |
| ModelScope | Range + 流式 sha256 | `[源码]` |

实践要点：

- 下载目录与模型目录同盘，避免最后 rename 跨盘复制。
- 磁盘预留 = 文件大小 × 1.1（临时 + 解压/多分片）。
- 代理：`HTTPS_PROXY`/`HTTP_PROXY`；`NO_PROXY=127.0.0.1,localhost`。
- 断点跨重启：保留 `.part` 与 ETag；模型更新（ETag 变）则丢弃旧 partial。`[源码]`

### 6.4 离线导入

| 路径 | 做法 |
|---|---|
| llama.cpp | `llama-server --models-dir <dir>` 直接扫描目录；多文件模型放子目录（`mmproj-*.gguf` 必须以 `mmproj` 开头）`[官方]` |
| 单模型 | `-m /path/model.gguf`；可选 `--mmproj` 视觉投影 `[官方]` |
| Ollama | `Modelfile` 写 `FROM /path/model.gguf`（分片用 `FROM /path/model-*.gguf`），`ollama create name`；导入不会再量化 `[官方]` |
| LM Studio | `lms import <file>`（复制进其模型目录）`[官方]` |
| 从 Ollama 库导入 | `blobs/sha256-*` 内容是 GGUF；检测 `GGUF` 魔数后可复制/硬链到自有目录，按 manifest 取模型名 `[推断]`（源码可证 blob 路径） |

离线模式：

- 设 `HF_HUB_OFFLINE=1`，huggingface_hub 不发网络请求；但要求本地快照完整，否则抛 `IncompleteSnapshotError`。`[官方]`
- 应用层维护「模型可用」状态，离线时禁用下载入口而不是报错。

### 6.5 目录布局

```
<app_data>/models/
  Qwen3-8B-Q4_K_M/
    model.gguf
    manifest.sha256
    model.json
    LICENSE.txt
  Huihui-Qwen3-8B-abliterated-v2-Q4_K_M/
  .downloads/
    <sha256>.part
    <sha256>.part.etag
```

- macOS `~/Library/Application Support/<bundle-id>/models`；Windows `%APPDATA%\<bundle-id>\models`（Tauri `app_data_dir()`）。`[官方]`
- 模型目录可迁移：设置里换路径，先校验再切换；下载/加载均以新路径为准。
- 长路径（Windows >260）：用 `\\?\` 前缀或在清单层限制；建议默认目录不嵌套过深。`[官方]`

---

## 7. 与 OCR/ASR/图片模型共存

### 7.1 运行时矩阵

| 能力 | 推荐运行时 | 设备 | 备注 |
|---|---|---|---|
| LLM 翻译 | llama.cpp | Metal/CUDA/Vulkan/CPU | 主路径 |
| OCR 检测/识别 | ONNX Runtime（CoreML/CUDA/DirectML/CPU） | ANE/GPU/CPU | CoreML EP 支持 ANE，需 `ModelCacheDirectory` 否则每次编译（可达分钟级）`[官方]` |
| ASR（Whisper） | whisper.cpp（Metal/Vulkan）或 CTranslate2/faster-whisper（CUDA/CPU） | GPU/CPU | CTranslate2 设备支持 `cpu/cuda/mps(experimental)/auto` `[官方]` |
| 中文/粤语 ASR | sherpa-onnx + SenseVoice int8 | CPU | 低占用、快 `[官方]` |
| 图像修复 | LaMa/MI-GAN（PyTorch 或 ONNX） | GPU 突发/CPU | 峰值显存高，按需加载 |
| 文本检测 | comic-text-detector（ONNX/PyTorch） | CPU/GPU | 与 OCR 同批调度 |

### 7.2 显存/内存预算（8GB 档）

| 组件 | 占用 | 依据 |
|---|---|---|
| Qwen3-8B Q4 + 16K q8 KV + compute | 6.5–7.0GiB | §3.4 |
| faster-whisper turbo int8_float16 | ~1.5–2GB VRAM | `[推断]`（模型 ~1.6GB） |
| whisper.cpp turbo Q5 | ~1.6GB（Metal 统一内存） | `[推断]` |
| SenseVoiceSmall int8 | ~250–400MB | `[官方]` 参数量 |
| manga-ocr | ~400MB | `[官方]` 体积 |
| comic-text-detector | ~100–300MB | `[推断]` |
| ONNX Runtime CUDA context | ~300–500MB/进程 | `[推断]` |
| CTranslate2 CUDA context | ~300–500MB/进程 | `[推断]` |

结论：**8GB 不能同时常驻 LLM + GPU ASR + 图像修复**。必须串行或把后两者放 CPU。

### 7.3 调度策略

1. **GPU 租约**：`JobScheduler` 维护唯一 GPU 租约；LLM 常驻时，OCR/ASR 请求默认走 CPU/ANE。
2. **抢占**：实时字幕/截图翻译需要 GPU ASR 时，先让 LLM `sleep`（`--sleep-idle-seconds` 触发或显式停进程），完成后再唤醒；UI 明确「切换中」。
3. **优先级**：前台交互（划词、截图）> 实时字幕 > 批量字幕/文档 > 后台预热。
4. **串行化**：CPU 重任务（OCR 批处理、ASR 解码）并发度 = 1，避免线程超订；ONNX `intra_op_num_threads` 与 llama.cpp `-t` 不要同时吃满物理核。
5. **冷却**：批量任务结束 `del session/model + gc + empty_cache`；观察 RSS/VRAM 回落到基线再跑下一个。

### 7.4 macOS 统一内存与 Windows WDDM

**macOS**：

- Metal、CoreML/ANE、MPS 共享同一块统一内存；`recommendedMaxWorkingSetSize` 是建议上限（M5/16GB 实测 12.7GB），超过会换页或触发 jetsam。`[官方]`/`[实测]`
- PyTorch MPS 默认 `PYTORCH_MPS_HIGH_WATERMARK_RATIO=1.7`（相对 recommended max），低水位 1.4；`0.0` 表示取消硬上限（可能系统级 OOM）。建议显式设为 `1.0` 或按预算调低，并在批处理后 `torch.mps.empty_cache()`。`[源码]`
- 调度前查 `os_proc_available_memory()`（返回距 dirty limit 的剩余字节，快照值，不要缓存）。`[官方]`

**Windows**：

- DXGI `QueryVideoMemoryInfo` 给出本进程预算；超预算会间歇冻结/换页，而不是立即失败。`[官方]`
- CUDA 分配也计入 WDDM 预算；NVIDIA 控制面板的「系统内存回退」会把 OOM 变成慢速换页，不建议依赖。`[推断]`
- 混合显卡：为应用指定「高性能」；否则 sidecar 可能在 iGPU 上跑。`[官方]`
- TDR 默认 2s；正常推理 kernel 很短，不会触发；超长图像 kernel 需拆分。`[官方]`

### 7.5 线程与 DLL 冲突

- ORT CPU 默认 `intra_op_num_threads=0` → 物理核数，且默认开启自旋（耗电）；后台应用设 `session.intra_op.allow_spinning=0` 降低空转。`[官方]`
- Windows CUDA：`onnxruntime-gpu` 1.27+ 默认 CUDA 13.0，1.21–1.26 默认 CUDA 12.8，均需 cuDNN 9；与 PyTorch 的 CUDA/cuDNN 版本必须同大版本，可用 `onnxruntime.preload_dlls()` 从 torch 的 nvidia 包加载。`[官方]`
- 建议 Python sidecar 锁死版本组合（ORT / cuDNN / CTranslate2 / torch），不要跟随用户环境。
- DirectML EP：Windows 10 1903+、DX12 设备；适合 AMD/Intel 的 ONNX 推理，性能低于 CUDA 但兼容面广。`[官方]`

---

## 8. 降级矩阵

| 层 | 一级 | 二级 | 三级 | 四级 |
|---|---|---|---|---|
| 后端 | CUDA | Vulkan | CPU | 禁用本地 |
| KV | q8_0 + FA | f16 + 8K ctx | `--no-kv-offload`（KV 在 RAM） | `-ngl` 部分卸载 |
| 模型 | 8B Q4 | 4B Q4 | MADLAD/CT2（CPU 快速） | 云端（若允许） |
| 上下文 | 16K | 8K | 4K + 分段 | 逐句 |
| 运行时 | 内置 llama.cpp | 用户 Ollama | 用户 LM Studio | 云端 BYOK |
| ASR | GPU whisper | CPU int8 | SenseVoice CPU | 云端 ASR（若允许） |
| OCR | CoreML/CUDA | CPU ONNX | 云端 Vision（若允许） | 提示失败 |
| 崩溃 | 重启进程 | 降 ctx | 降 ngl | CPU/报错 |

隐私约束：敏感模式**不允许**降级到云端；只能本地降级或明确失败。`[已定]`（见 00 汇总）

---

## 9. 风险（按严重度）

1. **router 模式 experimental**：状态回收滞后、500 窗口；生产必须用单模型进程 + 自管 supervisor。`[实测]`
2. **8GB 是硬边界**：8B + 32K q8 不稳定；多运行时叠加会触发换页，表现为「卡死」而非报错。`[推断]`
3. **Vulkan 的 FA/量化 KV 组合因驱动而异**：必须在目标机验证；失败要能自动回退 f16/CPU，而不是启动即崩。`[推断]`
4. **Windows CUDA 体积与驱动矩阵**：CUDA 包 + cudart 近 800MB；驱动过旧直接不可用；默认 Vulkan 可规避。`[官方]`
5. **macOS 首次 Metal 编译 6.5s**：首启体验差；需要预热与进度提示。`[实测]`
6. **模型下载中断/镜像不可用**：必须有续传、校验、离线导入；国内默认 HF 可能不可达。`[官方]`/`[推断]`
7. **签名/公证**：sidecar 与嵌套 dylib 漏签会导致 Gatekeeper 拦截或公证失败。`[官方]`
8. **本地 API key 不是安全边界**：只防误用；同用户进程可读命令行。真正的隔离靠 UDS 目录权限与进程边界。`[推断]`
9. **模型许可证**：Qwen3 Apache-2.0 可分发；Huihui/abliterated 标 experimental，分发前按 08 分册处理。`[官方]`

---

## 10. 真机复测清单

### 10.1 4060 8GB（Windows CUDA）

- [ ] Qwen3-8B Q4_K_M + 16K q8 KV：DXGI budget、实际峰值、tok/s、是否换页。
- [ ] 32K q8 的失败形态（OOM/换页/驱动重置）；`--fit` 自动选出的 ctx。
- [ ] CUDA 12.4 与 13.5 包在 551/580 驱动上的可用性；cudart 随包是否免装工具链。
- [ ] Vulkan 回退的 tok/s 与 FA/q8 KV 支持。
- [ ] 混合显卡笔记本：sidecar 是否落到 dGPU；「高性能」设置是否生效。

### 10.2 RX 7650 GRE 8GB（Windows Vulkan / ROCm）

- [ ] Vulkan：`-fa on` + q8 KV 是否可用；tok/s；DEVICE_LOST 复现。
- [ ] ROCm 10.0 包（gfx1102）是否识别；`HSA_OVERRIDE_GFX_VERSION` 是否需要。
- [ ] 8GB 下 16K q8 的稳定性；`GGML_VK_ALLOW_SYSMEM_FALLBACK` 的代价。

### 10.3 macOS（M 系列 / Intel）

- [ ] 首次 Metal 编译时间、二次启动时间；8B 冷/热加载。
- [ ] LLM + whisper.cpp Metal 并发时的统一内存压力与掉帧。
- [ ] `os_proc_available_memory()` 与 `recommendedMaxWorkingSetSize` 的实际约束。
- [ ] 系统睡眠唤醒后 Metal 上下文是否失效、是否需要重启进程。
- [ ] Intel Mac（AMD dGPU / iGPU）Metal 与 CPU 回退。

### 10.4 运行时与生命周期

- [ ] 子进程 `kill -9` 后 supervisor 的检测时延与恢复；单模型模式 vs router。
- [ ] `--sleep-idle-seconds` 唤醒 8B 的时延；频繁唤醒的功耗。
- [ ] 连续 2 小时批量翻译的 RSS/VRAM 曲线、KV 碎片、热降频。
- [ ] App 强杀后无孤儿进程（macOS `pgrep`、Windows Job）。
- [ ] UDS 路径长度/权限；Windows 端口 0 解析；防火墙无弹窗。

### 10.5 下载与校验

- [ ] 下载中杀进程后续传（HF/ModelScope/llama.cpp/Ollama）。
- [ ] 服务端 ETag 变化、416、200 忽略 Range 的处理。
- [ ] 磁盘满、代理、证书、超时；离线导入后 `HF_HUB_OFFLINE=1` 的行为。
- [ ] sha256 全量校验耗时（5GB）与误报；`llama-gguf-hash --check` 清单。
- [ ] Ollama blob 导入与 LM Studio import 的实际兼容性。

### 10.6 共存

- [ ] ORT CoreML EP 首次编译与 `ModelCacheDirectory` 复用；ANE 实际分流。
- [ ] ORT CUDA + CTranslate2 CUDA + llama.cpp CUDA 三进程的 VRAM 叠加与 DLL 冲突。
- [ ] PyTorch MPS watermark 调低后的 OOM 行为与 `empty_cache` 效果。
- [ ] 图像修复（LaMa）峰值显存；与 LLM 同时跑是否卡死。
- [ ] 线程超订（llama `-t` + ORT intra）对延迟的影响。

---

## 11. 参考来源

**llama.cpp**

- `tools/server/README.md`（router 模式、`--models-dir/-max/-memory-margin`、`/models/load|unload|sse`、`--sleep-idle-seconds`、`--fit`）`[官方]`
- `common/arg.cpp`（`--host` 支持 `.sock`、`--port`、`--api-key`、`--cache-ram`）`[源码]`
- `common/common.cpp`（`--list-devices` 输出格式）`[源码]`
- `src/llama-context.cpp`（`n_ctx_seq = n_ctx / n_seq_max`；量化 V cache 需 FA）`[源码]`
- `tools/server/server.cpp`（`-np` auto=4 + `kv_unified`；角色/路由）`[源码]`
- `common/download.cpp`（Range、`.part`、`.etag`、锁、重试）`[源码]`
- Releases b12973 资产清单与体积（2026-12-03）`[官方]`
- `docs/build.md`（Metal/CUDA/HIP/Vulkan/SYCL；`CUDA_VISIBLE_DEVICES`、`HIP_VISIBLE_DEVICES`、`HSA_OVERRIDE_GFX_VERSION`）`[官方]`
- 本机实测：build 8360，M5/16GB/macOS 26；见 §3.5、§4.1、§5.1。

**Tauri**

- Sidecar 指南（`externalBin`、`-$TARGET_TRIPLE`、`app.shell().sidecar()`、权限）`[官方]`
- `plugins-workspace/plugins/shell/src/process/mod.rs`（`set_process_group`、`kill_on_drop`、Job object、`CREATE_NO_WINDOW`、`CommandEvent`）`[源码]`
- `reqwest::ClientBuilder::unix_socket` `[官方]`

**ONNX Runtime**

- Execution Providers 总览；CUDA EP（1.27+ CUDA 13.0、1.21–1.26 CUDA 12.8、cuDNN 9、`gpu_mem_limit`、`arena_extend_strategy`、`preload_dlls`）`[官方]`
- CoreML EP（`MLComputeUnits`、`ModelFormat=MLProgram`、`ModelCacheDirectory`、`RequireStaticInputShapes`）`[官方]`
- DirectML EP（Windows 10 1903+、DX12）`[官方]`
- 线程调优（intra/inter、自旋默认开启）`[官方]`

**PyTorch**

- `torch.mps.empty_cache`、`set_per_process_memory_fraction` `[官方]`
- `aten/src/ATen/mps/MPSAllocator.mm`（`PYTORCH_MPS_HIGH_WATERMARK_RATIO` 默认 1.7、`PYTORCH_MPS_LOW_WATERMARK_RATIO` 1.4、0.0 取消上限）`[源码]`

**模型与下载**

- Qwen3-8B `tokenizer_config.json` 的 `enable_thinking` 分支 `[官方]`
- Hugging Face Hub 下载/缓存文档（`local_dir`、Xet、`HF_HUB_OFFLINE`、`IncompleteSnapshotError`）`[官方]`
- `huggingface_hub` 1.8 `file_download.py`（`.incomplete`、Range、LFS sha256 ETag）`[源码]`
- HF `tree?recursive=true` 的 `lfs.oid`（实测与文件 sha256 一致）`[官方]`/`[实测]`
- ModelScope `file_download.py`（Range + sha256）`[源码]`
- Ollama 文档（并发/keep_alive/KV cache/模型目录/导入）与源码（`-partial` 分片、Range、sha256 校验）`[官方]`/`[源码]`
- LM Studio v1 REST、`lms server start/load`、JIT/TTL、EULA `[官方]`

**平台**

- Apple `MTLDevice.recommendedMaxWorkingSetSize`；`os/proc.h` 的 `os_proc_available_memory` `[官方]`/SDK 头文件
- Microsoft DXGI `IDXGIAdapter3::QueryVideoMemoryInfo`（budget/usage）`[官方]`
- Microsoft TDR 注册表（`TdrDelay` 默认 2s、`TdrLevel` 默认 Recover）`[官方]`
- Microsoft Job Objects（进程树终止）`[官方]`

> 本节所有 `[推断]` 项以 §10 真机复测为准；显存/吞吐数字随驱动、功耗策略、模型量化版本波动，发布前需在目标机型重跑。
