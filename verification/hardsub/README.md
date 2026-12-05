# 离线画面烧录字幕与双路合并（T35）

这里记录画面字幕（hardsub）与双路合并的验证：区域校验、PTS 抽帧与 32×8 哈希
跳帧、连续两帧确认归并 cue、双路合并与可选润色。核心实现与单测在
`engine/transly_engine/hardsub/`、`engine/tests/hardsub/`；Rust 侧 Stage handler 在
`src-tauri/src/pipeline_handlers/hardsub.rs`。本目录只存放复跑说明，运行时证据放
`.audit/t35/`（gitignored），不提交运行时生成的证据文件。

## 复跑

```bash
# 1. 纯函数与注册单测（区域/哈希/抽帧/归并/合并/润色）
python3 -m pytest engine/tests/hardsub -q

# 2. 画面字幕全链路（Rust 分派 → Python 注册 → fixture seam）
cargo run -p transly-driver -- scenario hardsub \
  --model-assets <目录> --fixture-server tests/fixtures/hardsub --faults all

# 3. 双路合并（先写两路 artifact，再走 merge_cues；零模型调用）
cargo run -p transly-driver -- scenario hardsub-merge --faults all

# 4. Rust 侧 Stage handler 与注册
cargo test -p transly-app

# 5. 注册表与契约一致性
python3 scripts/generate-pipeline-registry.py --check
engine/.venv/bin/python scripts/generate-contracts/check.py
```

## 验证内容

- 区域无效（越界/退化/小于 64×24）返回 `VL_HARDSUB_REGION_INVALID`；区域来自
  `region-<job>.json` 工作区清单，确认一次后整个 Job 复用，绝不自动启用。
- 采样按 PTS 以 2 帧/秒排程，32×8 差值哈希与上一保留帧汉明距离 ≤3 跳过；文本
  归一化后连续 2 帧相同才接受；淡入淡出半截、卡拉 OK 抖动、快速对白不产生半截
  或重复 cue。帧只在内存，单帧 ≤256 KiB、在途 ≤2，不写盘、不建 Asset。
- 双路合并按语言、偏移（1 秒桶互相关 ±10 秒）、覆盖率与相似度执行：≥0.6 合一条
  （OCR 文本 + ASR 时间，`source=both`），<0.6 双行保留；0.6–0.9 标 `needs_review`。
  模型调用数为零，时间码不由模型生成。
- 润色是纯函数，默认关闭，只改单条译文；失败保留原译，不合并、不新建 cue、不改
  时间码或来源标记。

## NOT VERIFIED

| 项 | 状态 | 原因 |
|---|---|---|
| 真实 ffmpeg 抽帧（`sample_frames` 生产路径） | NOT VERIFIED | 本工作区无打包 ffmpeg，走 fixture seam |
| 真实 RapidOCR/manga-ocr 逐张识别（`ocr_hardsub` 生产路径） | NOT VERIFIED | 权重未随包分发，且 T13 识别器按文件路径裁剪，无内存接口 |
| 24 分钟片 2 帧/秒的实测 OCR 次数与耗时 | NOT VERIFIED | 无真实媒体与权重；报告记录 fixture 下的 `ocr_count` 与 `elapsed_seconds`，不用帧级算法冒充精度 |
| 真实 GPU 租约竞争 | NOT VERIFIED | 无 GPU；CPU 模式 OCR 不占 GPU 租约由路由保证 |

真实识别路径必须**分类**（`MissingModelError`/`DependencyError`），绝不伪造 cue。
