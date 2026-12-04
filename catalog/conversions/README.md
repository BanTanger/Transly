# T07 controlled conversion artifacts

Real conversion outputs for the two catalog entries that cannot ship as downloaded
pickles. No placeholder digests. Weights stay outside git under
`/tmp/transly-controlled-models`; this directory holds the recipes, rights evidence,
receipts and a verifier.

## Rights gate (checked before any weights download)

| entry | code / weights | text | sha256 |
|---|---|---|---|
| manga-ocr-base | Apache-2.0 (model card + code repo) | `manga-ocr/evidence/LICENSE`, from `kha-white/manga-ocr@c333b5d3` | `c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4` |
| lama-onnx | Apache-2.0 (advimman/lama LICENSE + big-lama card) | `lama/evidence/LICENSE`, from `advimman/lama@552cd55c` | `4ceeeac5a802e86c413c22b16cce8e9a22027b0250c97e6f8ac97c14cf0542c0` |

Both texts are the full Apache License 2.0, not an SPDX string. No download starts
unless the text digest and markers match. Model cards are stored beside the licenses.

## Sources

- `kha-white/manga-ocr-base@aa6573bd10b0d446cbf622e29c3e084914df9741`
  `pytorch_model.bin` 444135475 B sha256
  `c63e0bb5b3ff798c5991de18a8e0956c7ee6d1563aca6729029815eda6f5c2eb`
  plus `config.json`, `preprocessor_config.json`, `special_tokens_map.json`,
  `tokenizer_config.json`, `vocab.txt` (hashes in the receipt).
- `smartywu/big-lama@05cb2be7f8dbe6ca7c6e78f4fc827a4b2baaa4a9`
  `big-lama.zip` 381428720 B sha256
  `f1b358ca24093b93a106183b98a3dea6e8ed09f3b43ea7251eb2c81e7b4575f6`,
  architecture from `advimman/lama@786f5936b27fb3dacd2b1ad799e4de968ea697e7`.

## Environment

Python 3.12.13, isolated venv, exact package set in `requirements.lock.txt`.
Key pins: torch 2.8.0, transformers 4.57.1, safetensors 0.6.2, onnx 1.19.1,
onnxruntime 1.23.2, numpy 2.3.5, kornia 0.8.1, pytorch-lightning 2.5.6,
fugashi 1.5.1, unidic-lite 1.0.8. No network is used by either converter once the
source artifacts and license text exist.

## manga-ocr-base

`convert_manga_ocr.py` reads the pickle with `torch.load(weights_only=True)` (tensors
only, no code execution), rejects any source size/hash drift, writes a deterministic
safetensors file (sorted keys, one copy per shared storage) and verifies:

- 264 source tensors, exact equal after reload; safetensors stores 262 because two
  tied groups are stored once and restored by the loader
  (`decoder.bert.embeddings.word_embeddings.weight` ==
  `decoder.cls.predictions.decoder.weight`, and the two `cls.predictions` biases).
- `decoder.bert.embeddings.position_ids` is a non-persistent deterministic arange
  buffer in the pickle, ignored and rebuilt by the model.
- Offline `transformers` load with `local_files_only`: logits max abs diff 0.0 and
  identical greedy token ids on a seeded 224x224 input; `BertJapaneseTokenizer`
  loads from the artifact directory alone and produces ids [3365, 3700] for 漫画.

Artifacts in `/tmp/transly-controlled-models/manga-ocr/out`:

| file | bytes | sha256 |
|---|---|---|
| model.safetensors | 444055680 | `0258ed554abde341ef9568c05e6de145a2c3cb480170dee7b5fddc48aa3e2859` |
| config.json | 77546 | `8c0e395de8fa699daaac21aee33a4ba9bd1309cfbff03147813d2a025f39f349` |
| preprocessor_config.json | 228 | `af4eb4d79cf61b47010fc0bc9352ee967579c417423b4917188d809b7e048948` |
| special_tokens_map.json | 112 | `303df45a03609e4ead04bc3dc1536d0ab19b5358db685b6f3da123d05ec200e3` |
| tokenizer_config.json | 486 | `d775ad1deac162dc56b84e9b8638f95ed8a1f263d0f56f4f40834e26e205e266` |
| vocab.txt | 24072 | `344fbb6b8bf18c57839e924e2c9365434697e0227fac00b88bb4899b78aa594d` |
| LICENSE | 11357 | `c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4` |

## lama-onnx

`convert_lama.py` checks the archive hash, extracts `config.yaml` + `models/best.ckpt`,
and does not use the unsafe default pickle path. The checkpoint carries Lightning and
OmegaConf metadata objects, so it is read with an explicit allowlist of tensor
rebuilds, safe builtins, collections and typing globals. Metadata classes map to
inert stubs without executing their code. 2185 state tensors load, 989 for the generator. No
fine-tuning, no other weights.

The FourierUnit is rewritten for export in exact real/imaginary arithmetic. Eager
output is identical to the untouched original (max abs diff 0.0). The ONNX graph uses
opset 17 `DFT` nodes (144 of them), including a Hermitian full-spectrum rebuild
because ONNX forbids `inverse=1` together with `onesided=1`. Widths can be odd inside
the network (152/8 = 19), so the reconstruction derives the full width from the input
tensor, not from `floor(W/2)+1`. Input is float32 `[1,4,H,W]`, H and W multiples of 8,
channels RGB in [0,1] plus mask; output is `[1,3,H,W]` sigmoid. Height and width are
dynamic.

ORT CPU vs unmodified torch, same input, three shapes:

| input | max abs diff | mean abs diff |
|---|---|---|
| 1x4x512x512 | 3.27e-05 | 3.94e-07 |
| 1x4x256x320 | 3.63e-05 | 9.29e-07 |
| 1x4x128x152 | 2.08e-05 | 6.06e-07 |

Artifacts in `/tmp/transly-controlled-models/lama/out`:

| file | bytes | sha256 |
|---|---|---|
| model.onnx | 205672470 | `aa1a97cdaaa76698dc3c4f20cb94ac3c4ccaf3dd4128eddee3914b42cdb8fcc5` |
| config.yaml | 3947 | `4fdeed49926e13b101c4dd9e193acec9e58677dfdb4ba49dd6a3a8927964e2a7` |
| LICENSE | 11348 | `4ceeeac5a802e86c413c22b16cce8e9a22027b0250c97e6f8ac97c14cf0542c0` |

## Run

```bash
# fetch once (network); each script takes [destination] [rights directory]
bash manga-ocr/fetch_sources.sh
bash lama/fetch_sources.sh

# convert (offline)
python manga-ocr/convert_manga_ocr.py \
  --source-dir /tmp/transly-controlled-models/manga-ocr/source \
  --out-dir /tmp/transly-controlled-models/manga-ocr/out \
  --license /tmp/transly-controlled-models/rights/manga-ocr-LICENSE@c333b5d.txt \
  --receipt manga-ocr/receipt.json

python lama/convert_lama.py \
  --archive /tmp/transly-controlled-models/lama/big-lama.zip \
  --lama-src /tmp/transly-controlled-models/lama/lama-src \
  --out-dir /tmp/transly-controlled-models/lama/out \
  --license /tmp/transly-controlled-models/rights/lama-LICENSE@552cd55.txt \
  --receipt lama/receipt.json

# offline integrity check against the receipts
python verify_receipts.py \
  --manga-out /tmp/transly-controlled-models/manga-ocr/out \
  --lama-out /tmp/transly-controlled-models/lama/out
```

## Distribution

Per `docs/design/16-model-manager.md` §5 these are local built-in catalog entries:
`origin.kind=local`, revision = aggregate digest computed by the catalog builder,
empty sources, consumed by explicit offline import. There is no external host and no
release action here. Receipts are `transly.t07.conversion/1` and carry a `build` block
pinning each recipe by sha256. `catalog/evidence/*.json` pins the receipt and the
`fetch_sources.sh` that produced the license text, and the builder requires the
fetch script to download the same license URL the receipt and manifest declare.
The artifact hashes above are re-hashed by `verify_receipts.py`, not trusted from
prose.
