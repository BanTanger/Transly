# 评测语料（T26）

本目录是 [docs/design/17-eval.md](../docs/design/17-eval.md) 所说评测语料的落地实现。
full 恰 60 条（字幕 20、漫画 20、网页 10、PDF 10），core 恰 40 条，成员关系由每个样本的
`manifest.json` 计算，没有第二份顶层清单。

## 重建与校验

```bash
python3 eval/tools/build-fixtures.py             # 重建全部非录音资源
python3 eval/tools/build-fixtures.py --verify    # 重建到临时目录并逐字节比对
python3 eval/tools/build-fixtures.py --validate-only --require-reviewed  # 缺人工/录音时返回 4
python3 -m pytest eval/tests/test_corpus.py -q
```

退出码遵循 #17：`0` 语料契约成立，`2` 为 E_INPUT（缺资产、权利、哈希、配额或路径非法），
`4` 为 E_REVIEW_REQUIRED（结构成立但缺人工复核或真人录音）。

## 缺口

本仓库没有真人录音、人工复核和手绘/扫描原件，不得伪造。相关样本在 manifest 的
`gaps` 中写明 `NOT VERIFIED`，并由 `--require-reviewed` 以 4 结束；真人录音的同意书与
再分发条件记录在 [`rights/recordings.json`](rights/recordings.json)，贡献者签署前
`recordings.json` 保持 `pending_contribution`，任何 TTS 或合成音频都不满足该要求。
- CC0 奉献需操作者签署：`licenses.json` 的 `operator_signoff` 目前是 `pending_operator_signoff`，`--require-reviewed` 会把它列为缺口。
