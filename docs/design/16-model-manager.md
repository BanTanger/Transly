# 本地模型管理器与硬件档位
采用内置模型清单与受校验的手动 GGUF 导入，Rust 统一管理下载、硬件档位、单模型进程和 GPU 单租约，不做模型市场，不因本地失败转云端。

## 决策

| 决策点 | 结论 | 理由 | 证据 |
|---|---|---|---|
| 管理边界 | Rust 是模型文件、下载锁、进程、队列与 GPU 租约的唯一所有者；Python engine 只执行获准的 OCR、ASR、修复操作 | 避免双重调度与孤儿进程 | `research/13-runtime.md` §2.1、§5.4、§7.3 |
| 模型入口 | 内置版本化清单，手动导入 GGUF；不做搜索、评分、第三方上架或市场 UI | 自用不需要远程目录和供应链扩展面 | `research/13-runtime.md` §6.1、§6.4；[推断] 产品取舍 |
| 默认翻译 | GPU 8GB 档 Qwen3-8B Q4_K_M，16K ctx、q8_0 KV、Flash Attention、单 slot；CPU 默认 Qwen3-4B Q4_K_M | 兼顾许可证与资源预算 | `research/01-local-models.md` §三、§四、§五、§六；`research/13-runtime.md` §3.3、§3.4 |
| Hunyuan | Hunyuan-MT-7B 为显式可选，不默认下载；确认许可后才准下载、导入、启用 | 自用不豁免地域和用途限制 | `research/01-local-models.md` §六 |
| 模型与程序分发 | 权重和 llama.cpp 运行时不进安装包；清单、许可证随包。Python onedir 作为完整资源目录。用户在「设置 → 模型与运行」点固定链接下载 `llama-server` 与相邻库，放到模型根 `runtime/llama/<backend>/` 后启用本地翻译 | 权重和运行时体积大；移出安装包后每次更新只付一次安装包体（issue #121） | `research/13-runtime.md` §6.1；`research/14-packaging.md` §1、§2；issue #121 |
| 后端 | macOS Metal 优先；Windows 内置 Vulkan 与 CPU，可选下载 CUDA 或 ROCm；探测用将要启动的二进制 | 不把驱动存在误判为后端可用 | `research/13-runtime.md` §3.1、§3.2 |
| 生命周期 | 一模型一进程，LLM 同时最多一个；GPU 重任务单租约；900 秒空闲后退出模型进程 | 进程退出确定释放权重、KV 和分配器 | `research/13-runtime.md` §2.2、§4.3、§7.3 |
| 故障恢复 | 普通崩溃五分钟最多自动重启两次；OOM 按固定链降级；缺目录权重由 Job 按该目录 id 自动安装后重试，不转云端、不偷换模型；不重放已开始的流 | 防止重启风暴和重复结果 | `research/13-runtime.md` §5、§8；[推断] 精确预算 |
| 离线导入 | 允许文件选择器手动指定完整 GGUF 分片，先预检，二次确认后复制托管；不执行任意模板或启动参数 | 允许自建模型，但不把路径与外部内容当作可信程序 | `research/13-runtime.md` §6.2、§6.4；[推断] 边界收紧 |

## 契约

### 1. 标识、存储与所有权

本文件服从 `15-data-model.md`。`Asset.id`、`Job.id`、`ProviderProfile.id` 是 UUIDv7 字符串。模型安装包登记为一个 `Asset(kind=model, document_id=null)`，多个分片仍属于同一个 Asset。`manifest.id` 是目录条目键，不是业务实体 ID。`ProviderProfile(kind=local).model_ref` 引用已校验 Asset.id。Settings 通过 ProviderProfile 选择模型，不直接引用目录条目。

```text
macOS：<含 Transly.app 的目录>/Transly-models/
  installed/<asset_id>/manifest.json
  installed/<asset_id>/files/<清单内相对路径>
  installed/<asset_id>/receipt.json
  staging/<operation_id>/manifest.json
  staging/<operation_id>/files/<file_key>.part
  staging/<operation_id>/resume.json
  quarantine/<operation_id>/<file_key>.bad
  trash/<operation_id>/
  locks/

Windows：<安装目录>/models/             # transly-app.exe 所在目录
  installed/<asset_id>/manifest.json
  installed/<asset_id>/files/<清单内相对路径>
  installed/<asset_id>/receipt.json
  staging/<operation_id>/manifest.json
  staging/<operation_id>/files/<file_key>.part
  staging/<operation_id>/resume.json
  quarantine/<operation_id>/<file_key>.bad
  trash/<operation_id>/
  locks/

appLocalDataDir(com.transly.app)/
  runtime/<runtime_build>/<backend>/     # 仅可选、已校验运行时包

resource_dir()/catalog/models.json       # 随应用只读、无远程热更新
resource_dir()/catalog/licenses/
resource_dir()/runtime/llama/<backend>/  # 开发树可暂存；release 安装包不随包
resource_dir()/runtime/whisper/<backend>/
resource_dir()/sidecar/transly-engine/   # PyInstaller onedir
```

PID、socket、port、GPU 租约不存数据库。进程注册只写用户私有临时目录，内容包含 PID、启动时间、可执行文件摘要、父会话 token，不能仅凭 PID 杀进程。Windows 使用 Kill-on-close Job Object。macOS 由同一 Rust 可执行文件的无 WebView guard 持有父生命管道，EOF 后 TERM 模型进程组，2秒未退出则KILL；进程组本身不保证父进程被SIGKILL后的清理。具体 containment 遵循 `20-desktop-integration.md`。

模型根目录跟随用户选择的安装位置。模型不放进 macOS App bundle，应用内更新替换 bundle 时保留同级模型目录。安装位置不可写时（App Translocation、root 所有的 `/Applications`、只读磁盘），以及未打包或开发运行时，回退到 `<data_root>/models`。变更后首次启动时，若安装位置根目录的 `installed/` 中没有模型，而旧 `<data_root>/models` 中有已安装模型，则将旧目录树 rename 到安装位置根目录。若 rename 被拒绝（跨卷、ENOTDIR 等），本次会话继续使用旧根目录，不隐藏已有模型。用户把应用移到另一个位置后，模型根随之改到新位置，旧目录及其中的权重不自动搬迁，需要用户手动移动或重新下载。

### 2. Manifest schema

以下是 JSON Schema Draft 2020-12。每个可安装 variant 一份 manifest。所有对象拒绝未知字段。整数大小统一用 byte，不用展示用的 GB 字符串。省略字段不是兼容策略，升级必须增加 `schema_version` 并显式迁移。

```json
{
	"$schema": "https://json-schema.org/draft/2020-12/schema",
	"type": "object", "additionalProperties": false,
	"required": ["schema_version", "id", "family", "role", "origin", "architecture", "runtime", "runtime_build", "format", "quant", "files", "size_bytes", "aggregate_sha256", "license", "minimum_hardware", "chat_template", "entrypoint", "dependencies"],
	"properties": {
		"schema_version": {"const": 1},
		"id": {"type": "string", "pattern": "^[a-z0-9][a-z0-9._-]{0,95}$"},
		"family": {"type": "string", "minLength": 1, "maxLength": 96},
		"role": {"enum": ["translate", "asr", "ocr", "detect", "inpaint"]},
		"origin": {
			"type": "object", "additionalProperties": false,
			"required": ["kind", "repo", "revision", "provenance"],
			"properties": {
				"kind": {"enum": ["huggingface", "modelscope", "local"]},
				"repo": {"type": ["string", "null"]},
				"revision": {"type": "string", "minLength": 1},
				"provenance": {"enum": ["catalog", "user_verified"]}
			}
		},
		"architecture": {"type": "string", "minLength": 1},
		"runtime": {"enum": ["llama.cpp", "sherpa-onnx", "whisper.cpp", "ctranslate2", "transformers", "onnxruntime", "torchscript"]},
		"runtime_build": {"type": "string", "minLength": 1},
		"format": {"enum": ["gguf", "whisper-ggml", "onnx", "ctranslate2", "safetensors", "torchscript"]},
		"quant": {"enum": ["Q4_K_M", "Q4_K_S", "IQ4_XS", "Q5_0", "Q8_0", "int8", "int8_float16", "fp16", "fp32"]},
		"files": {"type": "array", "minItems": 1, "items": {"$ref": "#/$defs/file"}},
		"size_bytes": {"type": "integer", "minimum": 1},
		"aggregate_sha256": {"$ref": "#/$defs/hash"},
		"entrypoint": {"type": "string", "minLength": 1},
		"dependencies": {"type": "array", "uniqueItems": true, "items": {"type": "string", "minLength": 1}},
		"license": {
			"type": "object", "additionalProperties": false,
			"required": ["code_id", "weights_id", "text_path", "text_sha256", "source_url", "requires_acceptance", "restrictions"],
			"properties": {
				"code_id": {"type": "string", "minLength": 1},
				"weights_id": {"type": "string", "minLength": 1},
				"text_path": {"type": "string", "minLength": 1},
				"text_sha256": {"$ref": "#/$defs/hash"},
				"source_url": {"type": "string", "format": "uri"},
				"requires_acceptance": {"type": "boolean"},
				"restrictions": {"type": "array", "items": {"type": "string", "minLength": 1}}
			}
		},
		"minimum_hardware": {
			"type": "array", "minItems": 1,
			"items": {
				"type": "object", "additionalProperties": false,
				"required": ["os", "arch", "backend", "ram_bytes", "available_ram_bytes", "device_budget_bytes", "ctx_limit", "cpu_features"],
				"properties": {
					"os": {"enum": ["macos", "windows"]},
					"arch": {"enum": ["aarch64", "x86_64"]},
					"backend": {"enum": ["metal", "cuda", "vulkan", "rocm", "cpu"]},
					"ram_bytes": {"type": "integer", "minimum": 1},
					"available_ram_bytes": {"type": "integer", "minimum": 1},
					"device_budget_bytes": {"type": "integer", "minimum": 0},
					"ctx_limit": {"type": "integer", "minimum": 0},
					"cpu_features": {"type": "array", "uniqueItems": true, "items": {"enum": ["avx2", "neon"]}}
				}
			}
		},
		"chat_template": {
			"type": "object", "additionalProperties": false,
			"required": ["mode", "template_id", "sha256", "thinking", "max_context_tokens"],
			"properties": {
				"mode": {"enum": ["none", "embedded_verified", "bundled"]},
				"template_id": {"type": ["string", "null"]},
				"sha256": {"anyOf": [{"$ref": "#/$defs/hash"}, {"type": "null"}]},
				"thinking": {"enum": ["off", "not_applicable"]},
				"max_context_tokens": {"type": "integer", "minimum": 0}
			}
		}
	},
	"$defs": {
		"hash": {"type": "string", "pattern": "^[a-f0-9]{64}$"},
		"file": {
			"type": "object", "additionalProperties": false,
			"required": ["path", "kind", "sha256", "size_bytes", "shard_index", "shard_count", "sources"],
			"properties": {
				"path": {"type": "string", "minLength": 1, "maxLength": 180, "pattern": "^[\\u0020-\\u007E]+$"},
				"kind": {"enum": ["weights", "config", "tokenizer", "vocabulary", "license", "template"]},
				"sha256": {"$ref": "#/$defs/hash"},
				"size_bytes": {"type": "integer", "minimum": 1},
				"shard_index": {"type": "integer", "minimum": 1},
				"shard_count": {"type": "integer", "minimum": 1},
				"sources": {"type": "array", "uniqueItems": true, "items": {"type": "string", "format": "uri"}}
			}
		}
	}
}
```

Schema 之外的安装入口必须执行以下交叉校验，失败为 `MANIFEST_INVALID`。

1. `path` 是可打印 ASCII 相对路径，以 `/` 分隔。拒绝绝对路径、盘符、反斜杠、空段、`.`、`..`、NUL、非 ASCII 字符、Windows 保留名、符号链接、大小写折叠后重复路径。非 ASCII 路径在不同文件系统上的归一化与折叠规则不一致，构建器与运行时无法给出一致判定，因此直接拒绝；限定 ASCII 后，折叠重复即 ASCII 小写后重复。所有文件必须仍处于 staging 根内。
2. `size_bytes = sum(files.size_bytes)`。`entrypoint` 和 `license.text_path` 必须引用已有成员。许可证摘要必须与成员一致。非分片文件的 index/count 都是 1。GGUF 分片的 index 必须完整覆盖 1..count，模型名、架构、量化与 GGUF split 元数据必须一致，不拼接分片为一个大文件。
3. `aggregate_sha256 = SHA256(UTF8(按 path 字节序排序后，每文件拼接 path + NUL + 十进制 size_bytes + NUL + sha256 + LF))`。Asset.sha256 存此值，receipt 另存单文件原始 SHA-256；来源校验始终比较原始文件摘要，不能混用。
4. 远程成员至少有一个固定的 HTTPS 来源。HF 使用完整 commit SHA，GitHub release 资产使用明确的 tag，不接受 `main`、`latest`。镜像与原站使用同一文件 SHA-256。`local` 记录受控构建或本地导入，revision 为内容的 aggregate_sha256。受控构建可托管，本地导入的 `sources` 为空。离线 manifest 不含用户原路径。
5. `role=translate` 只接受 `llama.cpp + gguf`，模板必须为 bundled 或 embedded_verified，有非空 ID、摘要和 ctx 上限；摘要必须等于 `catalog/templates/<template_id>.jinja` 已审核模板字节的 SHA-256，bundled 表示随包发送这些字节，embedded_verified 表示模型内嵌的模板与已审核字节一致；Qwen 关闭 thinking。其他角色模板 mode=none、ID/hash=null、thinking=not_applicable、ctx=0。
6. runtime、format、architecture、quant 组合必须出现在随包兼容表。无 Python `trust_remote_code`，不加载下载来的 `.py`，不接受手动 pickle checkpoint。catalog 中需转换的模型在受控构建中转换并固定摘要，用户机器不做转换。模型列表只投影本构建带运行时的条目；已安装但运行时缺失的条目保留，供用户删除并回收空间。
7. `minimum_hardware` 至少有一个当前平台可满足条目；CPU 的 device_budget_bytes=0。物理最低值与当前可用预算都要满足。dependencies 是其他 manifest.id，构建时检查存在且无环，包含 VAD 等辅助权重；下载该条目时安装器为每个尚未完整安装的依赖先建一个独立 operation（intent 为 `dependency:<id>`，重复点击不重启已运行的依赖），全部 `Completed` 后才开始下载本条目，依赖失败则以 `DEPENDENCY_MISSING` 点名该依赖；运行时不会自行发起下载。

### 3. 内置清单与硬件最低值

表内大小是研究中的近似展示值，不是可下载 manifest 的 `size_bytes`。发布清单生成器必须对固定 revision 的所有成员取真实大小与 SHA-256，校验许可文本，生成上述完整记录。研究未给出的 SHA-256 不在本设计中编造。catalog 缺任何真实摘要、转换产物或完整成员时构建失败，不以占位记录发布。

| manifest.id 系列 | 角色、文件集合 | 格式与量化 | 许可证约束 | 最低硬件准入，非性能承诺 | Chat template |
|---|---|---|---|---|---|
| `qwen3-8b-q4_k_m`、`qwen3-8b-q4_k_s`、`qwen3-8b-iq4_xs` | translate；单 GGUF 或全套 `*-00001-of-0000N.gguf`、许可 | GGUF；Q4_K_M 约 4.9GB，其余以产物为准 | Apache-2.0 | RAM 16GiB、当前可用 RAM 8GiB；GPU 档见下表；不作为 CPU 自动首选 | Qwen3 bundled，hash 固定，`--jinja --reasoning off`，禁止思考输出；模板上限 32768，默认只用 16384 |
| `qwen3-4b-q4_k_m` | translate；GGUF、许可 | GGUF Q4_K_M，约 2.4GB | Apache-2.0 | RAM 8GiB、可用 5GiB；GPU 有效预算≥3.5GiB或 CPU；ctx 4096 | 同 Qwen3，模板摘要独立核对 |
| `hunyuan-mt-7b-q4_k_m` | translate；社区 GGUF 完整分片、原始与量化来源许可 | GGUF Q4_K_M，约 4.4GB | Tencent Hunyuan Community License；不适用欧盟、英国、韩国，月活超一亿另行授权，禁止用于改进其他模型；不能把社区量化写成 Apache | RAM 16GiB、可用 8GiB、GPU 有效预算≥6.5GiB，默认 ctx 8192；用户显式选，不自动切入 | Hunyuan 专用 bundled prompt/template，按该 revision 模型卡固定，不套用 Qwen3 thinking 模板 |
| `sensevoice-small-int8` | asr；ONNX、tokens、配置、许可，依赖 catalog 中 Silero VAD | ONNX int8，权重约 239MB | 代码与权重 MIT | RAM 4GiB、可用 1GiB、CPU；GPU预算0 | none |
| `whisper-turbo-ggml`、`whisper-turbo-ct2` | asr；whisper.cpp ggml 权重约 1.62GB，或 CT2 的 model.bin/config/tokenizer/vocabulary，全套许可与 VAD | whisper-ggml fp16，CT2 int8_float16；两种产物各自独立 manifest | MIT；turbo 只转写，不使用其 task=translate | RAM 8GiB、可用 3GiB；Metal/Vulkan/CPU 用 whisper.cpp；Windows NVIDIA 可选 CT2 CUDA，有效预算≥3GiB、batch=1 | none |
| `manga-ocr-base` | ocr；safetensors、config、tokenizer、preprocessor、许可，约 400MB | transformers safetensors fp32，禁 remote code | Apache-2.0 | RAM 4GiB、可用 1.5GiB、CPU；GPU非必需 | none |
| `rapidocr-ppocrv5-onnx` | ocr；PP-OCRv5 检测与识别 ONNX、字典、配置、许可，体积以构建产物为准 | ONNX；检测与识别各一份 | 代码 Apache-2.0，模型 PaddleOCR Apache-2.0；推理依赖逐项核验 | RAM 4GiB、可用 1GiB、CPU；GPU 预算≥1GiB 时可用 | none |
| `comic-text-detector-onnx` | detect；导出 ONNX、配置、许可，权重约 100–300MB | ONNX fp32 | 代码 GPL-3.0，权重许可按固定来源单独记录；private 自用保留许可，不对外分发此集成 | RAM 4GiB、可用 1GiB、CPU；GPU模式预算≥1GiB | none |
| `lama-onnx` | inpaint；受控导出 ONNX、配置、许可 | ONNX fp32，真实大小从构建产物取 | LaMa Apache-2.0；不用许可未核清的漫画微调权重 | RAM 8GiB、可用 3GiB；CPU可用，GPU模式有效预算≥3GiB，输入按 tile 限制 | none |

Whisper 的 CT2 与 ggml 文件不互转、不共用摘要。选定平台只下载该平台要用的 variant。中文、粤语优先 SenseVoice CPU，其余语种优先 turbo；字幕存在则不获取 ASR 租约。漫画使用 comic-text-detector 和 RapidOCR。当前安装包没有 transformers，`manga-ocr-base` 仅保留目录记录，不提供安装或列为可用能力。LaMA 只在取色不满足条件时申请，模型、配置和许可均来自 `models-v1` 发布包。Python 不自行联网取权重。

Hunyuan-MT 需要显式接受许可才能下载、导入和启用：门禁判定基于许可文本摘要与用户声明，改写 manifest 的 `license` 字段不能绕过许可文本校验。Hunyuan 下载和离线导入都先展示完整许可、地域和用途限制。用户声明适用地域且同意后存 `{license_text_sha256, accepted_at, declaration}`，不采集地理位置。声明在受限地域则拒绝启用并推荐 Qwen3。许可文本变化使接受记录失效。手动导入不绕过此门禁；未知许可只可作为 `LicenseRef-UserProvided` 记录，由用户提供文本并声明有权自用，不冒充许可证审核结论。

### 4. 下载、续传与磁盘

```text
resume.json v1
  operation_id: UUIDv7
  manifest_digest: SHA256
  files: [{path, expected_sha256, expected_size_bytes, received_bytes,
           source_index, etag: string|null, last_modified: string|null}]
  intent: active | paused

receipt.json v1
  asset_id: UUIDv7
  manifest_digest: SHA256
  aggregate_sha256: SHA256
  file_hashes: [{path, sha256, size_bytes}]
  provenance: catalog | user_verified
  verified_at: RFC3339 UTC
  license_acceptance: {license_text_sha256, accepted_at, declaration}|null
  installed_at: RFC3339 UTC
```

- 缺模型（Job 发起）：先把精确目录 id、体积、固定来源和许可摘要写入 Job 错误，并进入可恢复的 `Interrupted` 等待态。只有用户点“下载并继续”才授权该 Job 代、该目录项的安装；未选择时不启动下载。许可未接受时，先显示许可名、文本摘要和限制，接受声明后才启动下载。暂不下载保留输入和已完成阶段；停止任务仍走取消。安装仍由 `ModelManager` 管理，Job 只发起并轮询。安装失败保留模型服务的错误码、消息键、动作和诊断 id。不可下载的来源、本构建缺少运行时、或 `origin.kind=local` 的条目不进入确认流程，也不由 Job 自动下载；`origin.kind=local` 但有托管来源的 LaMa 仍可在模型管理中由用户显式启动下载。OOM 降级链语义不变，缺权重不转云端、不偷换模型.
- 模型分片是上游文件；HTTP 下载不再自造并行字节块。单文件一个顺序 Range 流，全应用最多两个文件并发，剩余文件排队。每个 operation 和目标 Asset 均持有独占写锁。
- `.part` 与安装目录同卷。每收到 4MiB 或经过 1 秒，先同步数据再原子更新 resume.json。恢复时以实际长度重新对账并重算前缀哈希，不信任保存的哈希中间态。
- 有强 ETag 才发 `Range: bytes=n-` 和 `If-Range`。206 必须验证 Content-Range 起点、总大小。200 表示忽略续传，清空该 partial 从头下载。416 先核对长度，长度等于目标则完整校验，否则从头。ETag 改变、manifest_digest 变化或无可用强校验器时，该文件从头重取。已通过 SHA-256 的其他分片不重下。
- 网络中断最多三次自动重试，退避 1、2、4 秒；429 遵循 Retry-After 且最多60秒。耗尽后保留 partial，状态 failed，用户可继续。401/403 不循环；用户调整来源或代理。暂停、取消下载都保留 partial，只有显式“清除未完成下载”才删除。
- 默认 HF，用户可选 ModelScope 或配置 HTTPS 镜像 base URL。镜像只能替换同一固定文件，不能替换期望摘要；跨来源续传必须重新验证强 ETag，通常从头。重定向最多五跳，拒绝降级 HTTP；不向新 host 发送原站认证头。
- 代理支持系统代理或显式 HTTP/HTTPS/SOCKS5，默认系统。凭据进 OS credential store，无后端时进数据根 `config.env`，不进 Settings 导出或日志。内部 UDS、named pipe、127.0.0.1 永不走代理。不会读取浏览器 cookie 下载模型。
- 全部文件完成后逐一流式 SHA-256，GGUF 再做结构、split、模板和张量检查；非 GGUF 检查文件组合并在禁止联网的 runtime 中做最小加载。失败文件进入隔离区，其他已校验分片保留。catalog 文件自动清空失败 partial 并从另一允许来源重下该文件一次，再失败则 `CHECKSUM_MISMATCH`，不得就绪。隔离区每 operation 最多保留一个坏文件，重试前删除旧副本，避免占两份坏权重。手动导入失败不自动下载。
- 完整校验后先落 manifest、receipt 并 fsync，原子 rename staging 至 installed，再事务登记 Asset。崩溃恢复扫描 receipt：已 rename 未登记则补登记，已登记而文件缺失则标 unavailable。未有 receipt 的目录不能加载。重入相同 aggregate 且安装完整时返回已有 Asset，不重复复制。
- 预留空间为 `尚未落盘的成员字节 + max(成员总字节×10%, 512MiB)`，加上其他活动 operation 的预留；离线复制需预留完整输入大小和余量。旧版本不被覆盖，新旧并存时旧版本已占空间也计入。权重按原文件下载，不在客户端解压模型 archive。空间低于预留则下载暂停为 `DISK_FULL`，不删除用户文件。
- 清理页面分别显示已安装、未完成、隔离、可清理字节。就绪模型不自动淘汰；删除需显示引用的 ProviderProfile、Job 与空间，用户确认。当前运行、排队或待恢复 Job 引用返回 `MODEL_IN_USE`。仅 Profile 引用时需先显式解绑。历史 Translation 的摘要保留但不阻止删除，重跑需重新安装。删除先移入 trash、事务标 unavailable 后删除自有文件，绝不删除导入源文件。
- 模型目录迁移先暂停下载并排空运行请求，复制到新根、校验每个 receipt 后切换根指针。失败仍使用旧根，不混合两套路径；旧根由用户确认清理。移动根不改变 Asset.id 或摘要。

### 5. 手动离线 GGUF 导入

```text
models_import_inspect(paths[]) -> {
  inspection_id, expires_at, family, architecture, quant, shard_count,
  size_bytes, aggregate_sha256, matched_catalog_id|null,
  template_id, minimum_hardware, provenance, warnings[], license_text_sha256
}
models_import_commit(inspection_id, confirmed_aggregate_sha256,
                     license_declaration|null) -> operation_id
```

第一次操作是选择文件，不是同意运行。预检读取 GGUF 魔数、版本、张量目录、完整分片、架构、量化、ctx 和 tokenizer，完整算 SHA-256。与 catalog 摘要一致则采用 catalog 来源与许可；不一致的模型标 `user_verified`，摘要仅证明内容一致性，不证明作者身份。

第二次操作展示模型、体积、分片数、硬件档位、来源警告、许可证与模板。用户点击“校验并导入此模型”并满足许可门禁才调用 commit。inspection 10分钟过期，commit 重新核对文件身份、大小与摘要，拒绝预检后变化。复制到 staging 时再算摘要，防止选中的源文件并发改变；不硬链，不直接引用用户任意路径，不改写源文件。

手动导入仅接受本版本兼容表内的 translate GGUF。未知架构、缺分片、无可识别 tokenizer 直接失败。模板只允许匹配随包已审计模板，或用用户在预检中选择的兼容 bundled 模板覆盖；不执行任意 embedded Jinja，不接受用户 CLI 参数。非 GGUF 模型手动导入不在本版范围，须使用内置清单的离线文件包及其 manifest。手动导入模型不自动量化、不自动加入别的模型族的降级链。

### 6. 硬件探测与档位

```text
hardware snapshot
  os, arch, physical_ram_bytes, available_ram_bytes, cpu_features[]
  devices[]: {stable_device_id, name, vendor, driver_version, backend,
              dedicated_bytes, budget_bytes, usage_bytes,
              recommended_working_set_bytes|null, probe_result}
  fingerprint: hash(OS + arch + device IDs + driver + runtime_build)
  probe_result: available | missing_runtime | missing_driver | unsupported | failed
```

1. macOS 用 sysctl 取 RAM 与 CPU，Metal API 枚举 MTLDevice、读取 recommendedMaxWorkingSetSize；system_profiler JSON 仅用于诊断。运行随包 Metal llama-server `--list-devices`，限时10秒，再用最小支持模型做加载能力探测。Metal 无设备、加载失败或当前 RAM 预算不足则 CPU。Intel Mac 也必须实际探测，不能根据系统名推定支持。
2. Windows 用 DXGI 枚举 adapter/LUID、QueryVideoMemoryInfo 取预算和 usage；可选 `nvidia-smi` 只判断可选 CUDA 包和驱动，不当作可用证明。默认跑内置 Vulkan 的 `--list-devices`。用户启用 NVIDIA 加速且已校验 CUDA 包时探测 CUDA，失败回 Vulkan；AMD 显式启用 ROCm 时检查版本支持表并跑该包 `--list-devices`，失败回 Vulkan。不设置 HSA_OVERRIDE_GFX_VERSION 绕过支持表。
3. 候选后端的实际设备必须匹配选择的 adapter，不能探测独显却在核显启动。混合显卡不匹配时提示 Windows“高性能”图形设置。Vulkan/CUDA/ROCm 均失败则 CPU。无 AVX2 的 x86_64 使用随包通用 CPU build，不执行非法指令；性能不作保证。
4. 缓存只存设备指纹与成功组合。每次加载和申请 GPU 前重新取可用 RAM/设备预算。驱动、runtime_build、模型 aggregate 任一变化就重做能力探测和 fit，不跨 GPU 盲复用。

`effective_budget` 是已经预留系统余量后的可用数。Windows 为 `min(DXGI budget - current_usage, backend reported free) - 512MiB`；Metal 为 `min(recommended working set - 本应用当前GPU占用, os_proc_available_memory()) - 2GiB`。负值按0。统一内存不能当作独立 VRAM 加到 RAM 上。下表是准入策略 [推断]，不是研究实测硬件保证。启动前还必须满足 manifest 最低硬件并通过 `llama-fit-params` 对权重、KV、compute 的估算，估算高于 effective_budget 就选择下一行。

| 优先匹配条件 | 自动翻译模型/量化 | ctx 与 KV | 不满足时的下一选择 |
|---|---|---|---|
| 独显标称≥8GiB，或 Metal RAM≥16GiB；effective_budget≥6.5GiB；可用RAM≥8GiB | Qwen3-8B Q4_K_M | 16384，q8_0，FA on | Q4_K_M 8192 |
| effective_budget≥5.8GiB；RAM≥16GiB、可用≥8GiB | Qwen3-8B Q4_K_M | 8192，q8_0，FA on | Q4_K_S 8192 |
| effective_budget≥5.4GiB；RAM≥16GiB、可用≥8GiB | Qwen3-8B Q4_K_S | 8192，q8_0，FA on | IQ4_XS 4096 |
| effective_budget≥4.8GiB；RAM≥16GiB、可用≥8GiB | Qwen3-8B IQ4_XS | 4096，q8_0，FA on | Qwen3-4B GPU |
| effective_budget≥3.5GiB；RAM≥8GiB、可用≥5GiB | Qwen3-4B Q4_K_M | 4096，q8_0，FA on | Qwen3-4B CPU |
| 无可用 GPU，或 GPU预算不足；RAM≥8GiB、可用≥5GiB | Qwen3-4B Q4_K_M，CPU `-ngl 0` | 4096，f16，FA off | 提示关闭其他应用释放内存；仍不足则失败 |

默认不提升 Q5/Q8 权重，即使显存更多也维持 Q4_K_M 和16K；调参应另建 ProviderProfile。Vulkan 不支持 FA 或 q8 KV 时，先尝试同模型 f16 KV、ctx最多8192、FA off，重新 fit；不满足预算则走表中下一模型/量化，不开系统内存隐式回退。CPU 不强求 q8 KV。`-np 1 -b 512 -ub 256 --cache-ram 1024` 固定，ctx 是总 token 预算，prompt、上下文、glossary 与生成预留合计必须小于它。长文按句与既定 ±2 句上下文分段，不自动开32K。

本地 Qwen3 在 `sentence_window` 模式下不把邻句写进提示词，避免模型把邻句的译文填到当前段。每个段落 ID 下只放该段原文，保留原有顺序和术语表。云端服务、其他本地模型和漫画整页模式仍使用原有上下文。

### 7. 运行时、GPU 租约与队列

```text
RuntimeState = stopped | starting | ready | busy | stopping | backoff | failed
stopped -> starting -> ready -> busy -> ready
ready -> stopping -> stopped
starting|ready|busy -> backoff -> starting
starting|ready|busy|backoff -> failed

acquire_runtime(job_id, asset_id, generation, priority) -> lease_id
release_runtime(lease_id) -> released
priority = interactive | realtime | batch | prewarm
lease = {lease_id, owner_job_id, generation, resource: gpu|cpu_heavy,
         model_asset_id, acquired_at}
```

- Rust 管理 llama-server，不经 Python，单模型单进程；macOS 使用 `20-desktop-integration.md` 的 `--supervise-llama` guard 分支启动，Windows直接spawn纳入Job Object。同一 Asset 禁止重复启动。模型切换先排空/取消当前请求、停旧进程并 wait，再启动新进程，KV 不跨模型复用。macOS LLM HTTP 走用户私有 UDS，Windows 走随机端口 127.0.0.1，随机 API key 不交给 WebView。engine 控制面、数据面及打包细节见桌面集成设计。
- 默认不在 App 启动时无条件预热。首个需要本地模型的 Job 获取租约后启动，health=200 且 `/props` 确认有效 ctx/template 后才 ready。启动最多90秒，每秒探针；503仅表示 starting。ready/busy 每5秒探测，连续3次超时或连接拒绝按崩溃处理；busy期间503不能重新当ready放行。
- 单用户一个推理请求执行，其余排队。队列上限64个“待执行阶段”，不是文档所有 Segment；文档流式送下一段。第65个返回 QUEUE_FULL，Job 保持可继续，不丢 Segment。优先级 interactive、realtime、batch、prewarm，同级 FIFO；batch 等待30秒后临时提升至interactive，同级按原入队时间，prewarm 永不抢占。
- 一个 GPU 租约覆盖所有 Metal/CUDA/Vulkan/ROCm 重任务，包括 LLM、GPU ASR、GPU OCR、LaMa。ANE/CPU 不冒充独立无限内存，仍检查 RAM；CPU 重任务另有一个共享槽，避免 ASR/OCR 和 CPU LLM 各自吃满核数。
- GPU LLM idle 且队列为空时开始900秒 TTL；有新请求重置。TTL到期停止进程并wait，释放租约。不是仅将 UI 改成闲置。GPU 任务切换不等 TTL，在当前 Segment/cue/tile 完成后停 LLM。交互优先级不能中途杀掉已开始的正常请求。
- engine 收到 release 必须销毁 session/model、gc、清缓存并回复 released。2秒未确认则 supervisor 停 engine、wait后重启，原活动 Job 标 interrupted；新租约必须等旧进程退出，不因超时假装显存已释放。正常释放后重新查询 usage，达不到新任务预算则报 MEMORY_PRESSURE，不同时加载。
- 取消排队请求立即移除；取消活动请求关闭流并丢弃未提交输出，2秒未响应则终止所属子进程，wait后释放租约。其他待执行 Job 不取消。App退出同样 drain/kill/wait，不能留下运行时。
- 普通崩溃以 model manifest.id 为键，滚动5分钟内最多重启两次，退避1秒、2秒。第三次失败熔断至failed；用户“重试运行时”或设备指纹变化才清除，不靠新建 Job 绕过。成功存活五分钟自然清除旧失败计数。已取消/正常停止不计失败，确定性 manifest/模板/校验错误不自动重启。
- Runtime重启只恢复资源，不自动恢复 Job。活动 Job 变 interrupted，已提交 Translation 保留，流式半成品丢弃；用户显式 resume 后才按 `15-data-model.md` 创建新 generation。旧 generation 的迟到事件与结果拒绝落盘。进程重启不得重放已经向UI发出部分文本的请求。

### 8. OOM 的固定动作

启动/推理 OOM 或调度前内存不足都先停止对应运行时并 wait，释放租约、重取设备预算。不得原参数无限重试，不提高系统内存回退开关，不关闭系统安全限制。

| 序号 | 候选配置 | 相对上一步唯一主要变化 | 后续失败 |
|---|---|---|---|
| S0 | Qwen3-8B Q4_K_M，16K q8 KV，GPU | 默认 | S1 |
| S1 | Qwen3-8B Q4_K_M，8K q8 KV，GPU | 缩 ctx | S2 |
| S2 | Qwen3-8B Q4_K_S，8K q8 KV，GPU | 降量化 | S3 |
| S3 | Qwen3-8B IQ4_XS，4K q8 KV，GPU | 更小量化与 ctx | S4 |
| S4 | Qwen3-4B Q4_K_M，4K q8 KV，GPU | 降模型规模 | S5 |
| S5 | Qwen3-4B Q4_K_M，4K f16 KV，CPU | 停GPU，改CPU | OOM_EXHAUSTED |

每个候选对同 Job 只试一次，最多五次转换，不回到已失败配置。初始档位从表中匹配处开始。FA不支持时的 f16/8K 兼容探测每个后端最多一次，不计为普通崩溃重启；仍计入五次配置转换总预算。OOM 与普通崩溃的预算独立，但总转换预算不因此增加。

Qwen3 缺目标已校验 Asset 时不再暂停：Job 按该目录 id 自动安装后重试（不换模型族、不转云端、不偷换其他档位），失败才停下提供“下载此档”“改选已安装4B”“停止任务”。手动下载必须用户发起；自动安装不自动接受许可、不装离线包或本构建不带的运行时；继续后不清零该 Job 已用预算。Hunyuan 或手动模型不被静默替换为 Qwen，最多原模型 ctx减半至4096与CPU两种本地候选，CPU须满足该模型最低配置；否则停下让用户改 ProviderProfile。OCR/ASR/inpaint OOM 每阶段只允许 GPU转CPU一次，输入保留；LaMa还沿既定tile边界重做，不缩图或取消修复掩饰成功。

只有当前请求未发出 partial 时才允许自动重试当前未提交 Segment。发出partial后则 Job interrupted，显式resume。requested ProviderProfile、revision与Job.execution_fingerprint列不变。effective params与Asset摘要按generation写Job.execution记录，Translation保存实际effective execution_fingerprint，遵循 `15-data-model.md`。UI显示“已降为4B/CPU”；已提交Translation保留各自的来源，不重写为新模型。更换模型不得改变翻译质量档和glossary内容。

### 9. Tauri command API 与事件

所有 command 仅给本应用受信 WebView，Rust 校验文件选择授权和参数，不暴露任意路径写入、shell或CLI。返回 `Result<response, ModelError>`；长操作立即返回 operation_id。重复提交相同 intent_key 返回同一活动 operation。API 的 model_asset_id 是 Asset.id，catalog_id 是 manifest.id。

```text
models_list() -> {catalog_entries[], installed[], operations[], hardware}
models_probe_hardware(force: bool) -> hardware_snapshot
models_accept_license(catalog_id, license_text_sha256, declaration) -> acceptance_receipt
models_set_network(mode: system|direct|explicit_proxy, proxy_url_without_credentials|null,
                   credential_handle|null, mirror_base_url|null) -> network_snapshot
models_plan(catalog_id, backend_preference) -> {
  files[], remaining_bytes, required_free_bytes, chosen_profile, warnings[]
}
models_download(catalog_id, source_id, intent_key) -> operation_id
models_pause(operation_id) -> operation_snapshot
models_resume(operation_id) -> operation_snapshot
models_cancel(operation_id) -> operation_snapshot
models_import_inspect(paths: authorized_file_handles[]) -> inspection
models_import_commit(inspection_id, confirmed_aggregate_sha256,
                     license_declaration|null) -> operation_id
models_verify(model_asset_id) -> operation_id
models_load(asset_id) -> {asset_id, profile_id, state: "ready"}
models_unload(asset_id) -> {asset_id, profile_id: null, state: "stopped"}
models_remove_plan(model_asset_id) -> {confirmation_token, bytes, references[]}
models_remove(confirmation_token) -> operation_id
models_cleanup_plan(scope: partials|quarantine|trash) -> {confirmation_token, files[], bytes}
models_cleanup(confirmation_token) -> operation_id
models_migrate_root(authorized_directory_handle, intent_key) -> operation_id
models_get_operation(operation_id) -> operation_snapshot
```

默认模型根目录为 §1 的安装位置根目录；`models_migrate_root` 仅在当前会话覆盖该默认值。

load 必须通过 ProviderProfile，不能绕过有效参数快照。当前有用户请求时 unload 返回 MODEL_IN_USE。清理和删除 token 绑定文件集、引用修订与空间摘要，10分钟过期；提交时引用变了就拒绝并重新展示。API没有“运行任意导入路径”。模型下载不创建虚假翻译 Job，模型 operation 是技术操作记录，不加入HistoryEntry。

事件名 `models://progress`，每秒最多10次，状态变更与终态立即发送。重新打开设置先读snapshot再订阅，订阅竞态用seq和最后一次snapshot对账。

```json
{
	"schema_version": 1,
	"operation_id": "UUIDv7",
	"catalog_id": "qwen3-8b-q4_k_m",
	"model_asset_id": null,
	"seq": 17,
	"state": "verifying",
	"detail": "sha256",
	"file": {"path": "model.gguf", "index": 1, "count": 2},
	"bytes_done": 2097152,
	"bytes_total": 4900000000,
	"transfer_bytes_per_second": null,
	"eta_seconds": null,
	"queue_position": null,
	"runtime_state": "stopped",
	"effective_profile": null,
	"error": null,
	"at": "2026-12-04T12:00:00Z"
}
```

示例数值仅演示事件，不是模型真实大小或进度。`bytes_*` 是当前 phase 完成量，换phase归零；UI明确分开“下载”与“校验”，不把已下100%显示为已就绪。加载无可信字节进度时这两项为null，使用不定进度。error为null或`{code, retryable, message_key, action_ids[], diagnostic_id}`，不得含密钥、源文件路径、输入文本。seq在同operation严格递增，UI丢弃小于等于已见seq；终态快照保留到用户关闭操作记录，不能只靠瞬时事件。

### 10. UI 状态进入与退出

模型管理放在现有720×520偏好浮层“模型与运行”区域，列表呈现内置条目、已安装体积、硬件推荐与导入按钮，不加市场页面或首页卡片墙。列表只投影本构建带运行时的条目；已安装但运行时缺失的条目保留，显示无法运行并提供移除。主页任务卡显示本次引擎来源（`本地模型` / `云端服务` 与配置名）和阶段进度，不展示模型技术参数或价格。视觉沿用 Transly token，不在本票新增样式。

本地翻译使用单独安装的 llama.cpp。将 `llama-server` 与相邻库解压到模型根目录下的 `runtime/llama/metal/`（macOS）、`runtime/llama/vulkan/`（Windows）或 `runtime/llama/cpu/`。运行时发现与加载使用同一解析规则，先检查 `resource_dir()/runtime/llama/<backend>/`，再检查模型根目录；任一位置缺少对应的后端子目录和可执行文件时都视为未安装。点“重新检测”，在已安装的翻译模型旁点“加载并设为默认”。启动前校验权重和许可。启动成功后才写入默认服务。手动再次加载可重试已熔断的模型。“卸载”释放进程并取消对应服务，不删除权重。

开发验收使用已安装的 Qwen3-4B 和独立运行时。设置 `TRANSLY_TEST_PYTHON` 为能启动 engine 的 Python，运行 `cargo run -p transly-driver -- scenario local-model-job --models-root <模型目录>`。命令使用临时数据库，通过默认服务翻译两段英文，按序号核对原文和选中的译文。第一段须译出狐狸跳过狗，第二段须译出在周五前审查拉取请求。重复或对调译文均不通过。验收最后检查模型已停止、默认服务已清空。

UI state 是安装/运行两个状态机的投影，不能用六个互相独立 boolean。优先级为阻断失败、活跃下载/校验、活跃运行、就绪、未下载。就绪的Asset修复校验时必须先停止runtime，不能一边验证一边改写运行文件。

| UI state / 中文 | 进入条件 | 退出条件 | 操作 |
|---|---|---|---|
| `not_downloaded` / 未下载 | 无完整receipt、无活动下载；可有暂停partial | download进入downloading；离线inspect后commit进入verifying；删除完成也回此态 | 下载、导入；partial存在显示继续/清除；离线禁下载但保留导入 |
| `downloading` / 下载中 | 合法manifest、许可、预留空间、锁均满足，至少一文件正传输或网络退避 | 全文件完成进入verifying；pause/cancel回not_downloaded并标保留partial；不可恢复错误进failed | 暂停、取消、查看字节 |
| `verifying` / 校验中 | 下载完整、导入复制校验，或显式修复 | 全体hash/结构/许可/receipt完成进ready；任何校验失败进failed，自动重下时回downloading；取消回not_downloaded，旧完整Asset仍有效则回ready | 取消、查看校验阶段；禁加载 |
| `ready` / 就绪 | 完整receipt与数据库一致，未加载；启动前存在性/大小检查通过 | load进running.detail=starting；verify进verifying；remove完成回not_downloaded；文件变化进failed | 加载、完整校验、删除 |
| `running` / 运行中 | runtime处于starting/ready/busy/stopping/backoff，模型文件仍已就绪 | TTL、unload或正常切换wait完成回ready；熔断或确定错误进failed | 展示准备/空闲/执行/卸载/重启子状态；可请求卸载但busy不强杀 |
| `failed` / 失败 | operation阻断错误、文件损坏、运行时熔断 | 用户选对应补救后downloading/verifying/running；关闭可恢复的operation错误且完整Asset仍有效则ready；清除残留且无Asset则not_downloaded | 仅展示错误允许的操作，不用一个“重试”覆盖所有情况 |

设置关闭不取消下载；App退出暂停下载、保存partial，重开显示继续，不自动连网。安装态 ready 不代表运行时已加载，运行时失败不等于删除权重。队列等待通过queue_position展示，不新增假下载百分比。

### 11. 错误与补救动作

| code | 确定动作 | 用户可执行补救 |
|---|---|---|
| `MANIFEST_INVALID` / `UNSUPPORTED_MODEL` | 拒绝写入与启动，不重试 | 选内置模型、导入支持架构的GGUF、升级应用后重试 |
| `DEPENDENCY_MISSING` | 依赖未安装完成前不下载本条目，不重试 | 先在模型管理里安装并完成点名的依赖条目，再回到本条目 |
| `LICENSE_REQUIRED` / `LICENSE_RESTRICTED` | 未同意或地域不适用则禁止启用 | 阅读并声明适用，或改用Qwen3；受限地域不提供强行继续 |
| `NETWORK_OFFLINE` / `NETWORK_RETRY_EXHAUSTED` | 保留partial，不转镜像或云端暗中重试 | 联网后继续、配置代理、显式切镜像、离线导入 |
| `SOURCE_UNAUTHORIZED` / `SOURCE_NOT_FOUND` | 停止当前来源，不循环401/403/404 | 选另一允许来源，核查代理或清单版本；不索取浏览器cookie |
| `DISK_FULL` / `PATH_DENIED` | 停写并保留已同步partial | 清理未完成/隔离文件、选可写模型目录、释放空间 |
| `CHECKSUM_MISMATCH` | 隔离坏文件，仅一次自动重下；再次失败保持failed且不可load | 换可信来源重新取该分片、完整校验、检查磁盘；无“忽略校验” |
| `INCOMPLETE_SHARDS` / `SOURCE_CHANGED` | 拒绝导入commit，不留下ready Asset | 重新选全套分片或重新预检 |
| `TEMPLATE_UNSUPPORTED` | 拒绝启用，不猜prompt | 选择兼容bundled模板、导入支持模型；不能粘任意模板执行 |
| `BACKEND_UNAVAILABLE` / `DEVICE_LOST` | 停进程；设备丢失后本会话禁用故障后端，按探测链本地回退 | 更新驱动、选Vulkan或CPU、在Windows选高性能GPU、重新探测 |
| `MEMORY_PRESSURE` / `OOM_EXHAUSTED` | 先wait释放资源，执行有限降级；耗尽则Job中断/失败 | 关闭占内存应用、下载较小量化或4B、显式改用CPU；不建议调TDR或取消水位保护 |
| `START_TIMEOUT` / `RUNTIME_CRASH_LOOP` | 按90秒启动限与两次重启预算熔断 | 查看脱敏诊断、校验模型、改后端、用户触发重试 |
| `QUEUE_FULL` / `MODEL_IN_USE` | 不丢任务、不删文件、不强抢租约 | 等待、取消排队项、停止相关Job或先解绑Profile |
| `ROOT_MIGRATION_FAILED` | 保持旧根有效并报告失败阶段 | 释放目标空间、选另一目录、重新迁移 |

## 流程

### 首次准备与翻译

1. 启动只读随包catalog、探测指纹和安装receipt，不下载权重。用户在偏好浮层看到推荐量化与准确下载体积。
2. 用户选择下载或离线导入。下载先处理许可、空间和文件锁；导入先预检，再二次确认复制。
3. 下载完整进入校验。hash失败按契约隔离和有界重取，不能启动。全部通过才原子安装并登记Asset。
4. 用户以该Asset建立或选择ProviderProfile。新Job固定requested profile revision；运行前按预算选择有效profile并记execution_fingerprint。
5. 调度取得GPU或CPU槽，启动对应进程、health和props通过后发一个Segment。排队请求不直接访问llama-server。
6. 完成结果以数据库提交为准。无后续任务900秒后停止进程，wait完成释放租约，Asset仍为就绪。

### GPU ASR、漫画与翻译切换

1. 视频有字幕时直接用字幕，不启动ASR。中文无字幕走SenseVoice CPU；其他语言走已安装turbo平台variant。 未安装 turbo 时，SenseVoice 覆盖的语言（zh/en/ja/ko/yue 与自动识别）回落到 SenseVoice；其他语言仍按缺模型暂停。
2. GPU ASR与LLM互斥，在cue边界完成后释放ASR，再加载LLM翻译。未安装平台variant时 Job 按该目录 id 自动安装后重试，不偷换引擎或上云；手动下载入口仍提供。
3. 漫画先完成comic-text-detector、RapidOCR、右到左排序；默认CPU，取得GPU时同样单租约。LaMA仅在取色不可用时按tile执行。
4. engine归还资源未确认时终止并wait，不先发LLM新租约。模型冷切换在偏好浮层显示原因，Job主进度不伪造百分比。

### 中断、损坏与恢复

1. 下载崩溃后扫描staging和resume，核对manifest、文件长度、ETag；用户点继续才连网，完整成员不重取。
2. 运行时OOM先停进程、wait，再按固定表选择一个新配置。缺权重时 Job 按该目录 id 自动安装后重试（OOM 降级链本身不变）；自动转换用尽则失败，不转云端。
3. 普通崩溃可以有界恢复runtime，但活动Job成为interrupted。显式resume只派发未提交Segment，旧generation结果不落盘。
4. 启动快速检查发现文件大小变化则撤销可用性、完整校验；校验坏的Asset禁止新Profile引用与加载，已有结果仍可查看。
5. App重新启动核对本会话进程注册和Job Object，不按模糊进程名杀其他应用。receipt与数据库对账后才重新给出可用模型列表。

## 验收

以下是实施验收断言，本设计任务不声称已执行这些测试。

1. 对每个内置variant，JSON Schema与交叉规则均通过；删除任一SHA-256、分片、许可摘要或hardware字段则构建失败。catalog中没有浮动revision、伪造hash或未核许可的转换产物。
2. 8GiB GPU满足有效预算时推荐Qwen3-8B Q4_K_M、16K、q8_0、np=1；模拟预算不足依次命中量化表，CPU只自动推荐4B，不把模型文件大小当总占用。
3. 模拟Metal无设备、CUDA缺DLL、ROCm不支持卡、Vulkan丢设备，分别得到规定的本地回退。所有本地路径失败时网络捕获不存在云请求。
4. 下载到中途退出再打开，继续使用206且不重复已校验分片；服务器返回200、416、ETag变化时分别执行规定重置，不把响应追加成损坏GGUF。
5. 篡改一个分片时不可出现ready；只隔离该文件并自动重下一次，再失败为CHECKSUM_MISMATCH。UI没有忽略校验按钮。
6. 手动GGUF第一次选择不加载进程；只有预检、二次确认和复制期hash全部通过才生成Asset。预检后修改源文件、缺一个split、嵌入未知模板都不能绕过门禁。
7. 同时提交LLM、GPU ASR和LaMa，最多一个GPU租约；engine不释放时先终止wait，不能短时双占。busy取消不把半截输出提交为Translation。
8. 模拟OOM沿S0至S5每配置最多一次；缺Q4_K_S时 Job 按该目录 id 自动安装后重试，五次转换后确定终止。已出partial的请求不自动重放。
9. 同model五分钟连续三次普通崩溃，仅出现两次自动restart，第三次failed；新Job不清熔断。重启runtime后Job仍interrupted，显式resume才执行。
10. 对UI六种状态逐项触发进入与退出条件，启动、卸载、退避呈running子状态，不显示虚假下载百分比。重开偏好可由snapshot恢复终态，乱序seq不倒退。
11. 队列第65个阶段收到QUEUE_FULL且Segment未丢失；同级FIFO，batch等待30秒可调度，预热不能饿死前台。
12. 空闲900秒后模型进程实际退出且租约释放；重新请求会重新加载。迁移中失败仍可用旧根；删除Asset不删除用户导入源文件。
13. 模型操作、代理和诊断日志不包含输入文本、API key、代理口令、浏览器cookie；本机模型HTTP请求不经过代理。

## 待拍板

无。

## 证据与假设

- [已定] 个人自用private、Tauri 2与Python sidecar、无账号遥测、默认离线、本地失败不上云、无模型市场、GPU单租约、8GB默认16K/q8_0。固定上下文优先于研究早期的商业分发或敏感模式建议；不引入研究中的无审查模型、Ollama/LM Studio适配器或云端末级降级。
- [已定] 运行时采用llama.cpp单模型进程、用真实二进制探测、Range与sha256、独立校验后原子安装。依据 `research/13-runtime.md` §2、§3.1、§6.2、§6.3。
- [已定] 资源目录打包完整onedir与原生库，不把Python可执行文件单独丢进externalBin。依据 `research/14-packaging.md` §1、§2；签名与DR归桌面集成票。
- [已定] Qwen许可Apache-2.0，Hunyuan有地域与用途限制；资源数字是研究估算而非此票测量。依据 `research/01-local-models.md` §三、§四、§五、§六。
- [已定] SenseVoice CPU优先中文，turbo平台产物独立管理。依据 `research/06-asr-subtitles.md` §0.1、§1.1、§1.3、§1.4。本票不采用该分册的“本地失败云兜底”建议。
- [已定] comic-text-detector与RapidOCR用于必需OCR，LaMA是取色失败兜底；GPL集成只用于private自用。依据 `research/03-ocr.md` §3.1、§3.2；`research/04-image-pipeline.md` §3.3、§6、§7。代码许可不自动等于权重许可。
- [推断] 精确最低RAM、预算阈值、900秒退出策略、队列64、30秒提级、两次重启与五次转换是实现策略，不是性能实测。依据 `research/13-runtime.md` §3.4、§4、§5、§7、§8 推导；只能通过版本化变更调整，不由运行时任意试探。
- [推断] 手动导入采用受控模板与双阶段确认。Jev决策选择validated_manual，confidence=0.999；普通崩溃选择bounded，confidence=0.874。决策只用于这两个边界，不替代模型文件来源证据。
- [待测] Windows CUDA/Vulkan/ROCm实际峰值、8B16K是否满足预算、Metal统一内存压力、非GGUF转换产物的最小加载与tile峰值，沿 `research/13-runtime.md` §10 执行。未通过的组合不进入发布兼容表；这不是待产品拍板，失败动作已有本地降级或明确阻断。

## 新实体提议

无业务新实体。manifest、receipt、hardware snapshot、runtime lease和model operation均为本地技术记录，不进入Document、HistoryEntry或翻译Job集合。模型与分片由既有Asset表达，执行选择由ProviderProfile表达。
