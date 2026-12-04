#!/usr/bin/env bash
# Re-fetch the official LaMa checkpoint and the pinned architecture source.
# The zip sha256 is checked by convert_lama.py before the checkpoint is read.
set -euo pipefail
DEST="${1:-/tmp/transly-controlled-models/lama}"
mkdir -p "$DEST/rights"
curl -sSL --retry 5 --retry-all-errors -o "$DEST/big-lama.zip" \
  https://huggingface.co/smartywu/big-lama/resolve/05cb2be7f8dbe6ca7c6e78f4fc827a4b2baaa4a9/big-lama.zip
if [ ! -d "$DEST/lama-src/.git" ]; then
  git clone https://github.com/advimman/lama.git "$DEST/lama-src"
fi
git -C "$DEST/lama-src" checkout -q 786f5936b27fb3dacd2b1ad799e4de968ea697e7
curl -sSL --retry 5 --retry-all-errors -o "$DEST/rights/lama-LICENSE@552cd55.txt" \
  https://raw.githubusercontent.com/advimman/lama/552cd55c94c9a143080aa855e7a8bdb2998d55bb/LICENSE
