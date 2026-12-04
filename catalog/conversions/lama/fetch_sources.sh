#!/usr/bin/env bash
set -euo pipefail
DEST="${1:-/tmp/transly-controlled-models/lama}"
RIGHTS="${2:-/tmp/transly-controlled-models/rights}"
mkdir -p "$DEST" "$RIGHTS"
LICENSE="$RIGHTS/lama-LICENSE@552cd55.txt"
curl --fail --silent --show-error --location --retry 5 --retry-all-errors -o "$LICENSE" \
  https://raw.githubusercontent.com/advimman/lama/552cd55c94c9a143080aa855e7a8bdb2998d55bb/LICENSE
python3 -c 'import hashlib,pathlib,sys; b=pathlib.Path(sys.argv[1]).read_bytes(); assert hashlib.sha256(b).hexdigest()=="4ceeeac5a802e86c413c22b16cce8e9a22027b0250c97e6f8ac97c14cf0542c0" and b"Apache License" in b' "$LICENSE"
curl --fail --silent --show-error --location --retry 5 --retry-all-errors -o "$DEST/big-lama.zip" \
  https://huggingface.co/smartywu/big-lama/resolve/05cb2be7f8dbe6ca7c6e78f4fc827a4b2baaa4a9/big-lama.zip
if [ ! -d "$DEST/lama-src/.git" ]; then
  git clone https://github.com/advimman/lama.git "$DEST/lama-src"
fi
git -C "$DEST/lama-src" checkout -q 786f5936b27fb3dacd2b1ad799e4de968ea697e7
