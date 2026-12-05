# GPU 资源竞争与交接（T34）

本目录记录跨能力 GPU 竞争场景的宿主侧证据。核心实现与单测在
`tools/driver/src/scenarios/gpu_contention.rs` 与 `crates/runtime/tests/runtime.rs`，
本目录只存放**复跑说明**与运行时证据，不提交运行时生成的证据文件。

## 验证内容

`gpu-contention` 场景驱动共享且不改动的调度器（T09 交付的租约契约），把 LLM
（`qwen3-8b-q4_k_m`）、GPU ASR 平台 variant（`whisper-turbo-ggml`）与 LaMa
（`lama-onnx`）作为三个 GPU 重任务并发提交，断言：

- 全程最多一个 GPU 租约，三能力不重叠；
- 前一进程释放（`request_stop` + `confirm_stopped`）后才授予下一能力，按入队顺序交接；
- batch 等待 30 秒后提升至 interactive 并按原入队时间执行；
- 第 65 个待执行阶段返回 `QUEUE_FULL` 且原单元可继续，不丢 Segment；
- 取消活动请求与 OOM 缺失权重暂停都不泄漏租约、不重复提交、不触发云请求；
- 权重经 catalog 逐项校验（大小 + sha256）后才生成 `candidate` 并真正拉起运行时进程
  （llama-server / whisper-cli），记录 PID/起止时间；缺失、空文件或篡改的权重一律
  `NOT VERIFIED`，绝不伪造就绪。
- LaMa 不拉起进程：产品 LaMa 是进程内 Python
  `onnxruntime.InferenceSession(providers=["CPUExecutionProvider"])`
  （`engine/transly_engine/image/lama.py`），不争夺 GPU 租约，标记
  `NOT VERIFIED`（`GPU LaMa not delivered`），绝不 spawn 一个不存在的
  `onnxruntime` 可执行文件。

CPU ASR（`sensevoice-small-int8`）只用于断言它**不是** GPU 竞争替代品，绝不冒充。

## 复跑

```bash
# 1. 调度契约单测（共享调度器，本票不改动）
cargo test -p transly-runtime --test runtime

# 2. 跨能力 GPU 竞争场景（证据写到本目录 host/，已 gitignore）
cargo run -p transly-driver -- scenario gpu-contention \
  --model-assets <权重目录> --faults all \
  --evidence verification/runtime-contention/host
```

## 缺测分类

本宿主具备真实 Metal GPU（Apple Silicon）与 `llama-server`、`whisper-cli` 二进制，
缺失的只有 Qwen3/Whisper/LaMa 权重。LLM 与 GPU ASR 标记
`NOT VERIFIED`（`no <model> weights`），不下载权重、不以 CPU ASR 或 fake 代替 GPU
竞争。LaMa 独立标记 `NOT VERIFIED`（`GPU LaMa not delivered`）：即使权重在场，
产品 LaMa 也是进程内 CPU onnxruntime，不争夺 GPU 租约。空文件与篡改文件同样被拒绝：
空权重报 `empty <model> weights`，大小或 sha256 不匹配报
`<model> weights size/hash mismatch`。场景记录平台/backend/build 与逐项 catalog
摘要、租约/设备/进程记录，权重经校验通过才真正拉起 LLM 与 GPU ASR 运行时进程。

| 能力 | manifest | 状态 | 缺测原因 |
|---|---|---|---|
| LLM | qwen3-8b-q4_k_m | NOT VERIFIED | 无 Qwen3-8B 权重 |
| GPU ASR | whisper-turbo-ggml | NOT VERIFIED | 无 whisper turbo GGML 权重 |
| LaMa | lama-onnx | NOT VERIFIED | GPU LaMa 未交付（产品为进程内 CPU onnxruntime） |
| CPU ASR 守卫 | sensevoice-small-int8 | 策略断言 | CPU-only，绝不代替 GPU 竞争 |
