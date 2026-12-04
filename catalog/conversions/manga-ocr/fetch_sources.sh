#!/usr/bin/env bash
# Re-fetch the pinned manga-ocr-base source members. Network only; hashes are
# checked by convert_manga_ocr.py before the pickle is read with weights_only.
set -euo pipefail
DEST="${1:-/tmp/transly-controlled-models/manga-ocr/source}"
BASE="https://huggingface.co/kha-white/manga-ocr-base/resolve/aa6573bd10b0d446cbf622e29c3e084914df9741"
mkdir -p "$DEST"
for f in pytorch_model.bin config.json preprocessor_config.json special_tokens_map.json tokenizer_config.json vocab.txt; do
  curl -sSL --retry 5 --retry-all-errors -o "$DEST/$f" "$BASE/$f"
done
# Apache-2.0 text of the code repository at the commit that last changed LICENSE.
curl -sSL --retry 5 --retry-all-errors \
  -o /tmp/transly-controlled-models/rights/manga-ocr-LICENSE@686bd5b.txt \
  https://raw.githubusercontent.com/kha-white/manga-ocr/686bd5b33f0215e9bb2679347055b0baeca144/LICENSE
