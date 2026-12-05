# 跨能力 GPU 竞争集成证据（T34）

本目录是 T34 的集成证据脚手架，承接 `docs/implementation.md` T34 的独占 scope
`tests/integration/runtime-contention/`。跨能力竞争的行为断言落在共享调度器
`crates/runtime/tests/runtime.rs`（T09 交付，本票不改动），宿主侧证据由
`gpu-contention` driver 场景写入 `verification/runtime-contention/`。

## 集成边界

- **真实调度契约**：`cargo test -p transly-runtime --test runtime` 覆盖单租约、
  释放后交接、batch 30 秒提升、第 65 阶段 `QUEUE_FULL`、取消与有界恢复。
- **跨能力驱动**：`cargo run -p transly-driver -- scenario gpu-contention
  --faults all --evidence verification/runtime-contention/host` 把 LLM、GPU ASR
  variant 与 LaMa 作为三个 GPU 重任务并发提交，采集设备/租约/进程记录并分类缺测。
  权重经 catalog 逐项校验（大小 + sha256）通过后才会真正拉起运行时进程
  （llama-server / whisper-cli / onnxruntime）并记录 PID/起止时间。
- **缺测分类**：本宿主具备真实 Metal GPU 与 `llama-server`、`whisper-cli` 二进制，
  缺失的只有 Qwen3/Whisper/LaMa 权重。三项能力均标记 `NOT VERIFIED`
  （`no <model> weights`），空文件报 `empty <model> weights`、篡改报
  `<model> weights size/hash mismatch`；不下载权重、不以 CPU ASR 或 fake 代替 GPU
  竞争。

## 复跑

```bash
cargo test -p transly-runtime --test runtime
cargo run -p transly-driver -- scenario gpu-contention --faults all \
  --evidence verification/runtime-contention/host
```

本目录内的运行产物不提交，见 `.gitignore`。
