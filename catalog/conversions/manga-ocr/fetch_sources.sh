#!/usr/bin/env bash
set -euo pipefail
DEST="${1:-/tmp/transly-controlled-models/manga-ocr/source}"
RIGHTS="${2:-/tmp/transly-controlled-models/rights}"
BASE="https://huggingface.co/kha-white/manga-ocr-base/resolve/aa6573bd10b0d446cbf622e29c3e084914df9741"
mkdir -p "$DEST" "$RIGHTS"
LICENSE="$RIGHTS/manga-ocr-LICENSE@c333b5d.txt"
curl --fail --silent --show-error --location --retry 5 --retry-all-errors -o "$LICENSE" \
  https://raw.githubusercontent.com/kha-white/manga-ocr/c333b5d36e88d539d6b040b4c4cf90ad5ecd4f69/LICENSE
python3 -c 'import hashlib,pathlib,sys; b=pathlib.Path(sys.argv[1]).read_bytes(); assert hashlib.sha256(b).hexdigest()=="c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4" and b"Apache License" in b' "$LICENSE"
for f in pytorch_model.bin config.json preprocessor_config.json special_tokens_map.json tokenizer_config.json vocab.txt; do
  curl --fail --silent --show-error --location --retry 5 --retry-all-errors -o "$DEST/$f" "$BASE/$f"
done
