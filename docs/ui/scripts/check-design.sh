#!/usr/bin/env bash
# Deterministic design checks for Transly implementations.
# usage: bash check-design.sh <target-dir>
# Files containing "design-allow-hardcoded" are skipped (for generated art / SVG).
set -u

TARGET="${1:-}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TOKENS="$ROOT/tokens.css"

if [ -z "$TARGET" ] || [ ! -d "$TARGET" ]; then
  echo "usage: check-design.sh <target-dir>" >&2
  exit 2
fi

fail=0

need="--bg --panel --sunk --ink --ink-2 --muted --line --line-strong --accent --on-accent --accent-soft --chip --shadow-window --focus-ring --radius-card --radius-control --dur-press --dur-enter --dur-sheet --ease-out --ease-drawer --ease-soft"
for v in $need; do
  if ! grep -q -- "$v:" "$TOKENS"; then
    echo "✗ token missing: $v"
    fail=1
  fi
done

for t in quiet liquid paper swiss terminal bento; do
  if ! grep -q "data-theme=\"$t\"" "$TOKENS"; then
    echo "✗ theme missing: $t"
    fail=1
  fi
done

TMP="$(mktemp)"
find "$TARGET" -type f \( \
  -name '*.css' -o -name '*.html' -o -name '*.js' -o -name '*.jsx' \
  -o -name '*.ts' -o -name '*.tsx' -o -name '*.vue' -o -name '*.svelte' \) \
  ! -path '*/node_modules/*' ! -path '*/dist/*' ! -path '*/build/*' > "$TMP"

count=0
while IFS= read -r f; do
  [ -z "$f" ] && continue
  if [ "$(cd "$(dirname "$f")" && pwd)/$(basename "$f")" = "$TOKENS" ]; then continue; fi
  if grep -q "design-allow-hardcoded" "$f"; then continue; fi
  count=$((count + 1))

  if grep -nE 'transition:[^;]*\ball\b' "$f"; then
    echo "  ↑ transition: all in $f"
    fail=1
  fi
  if grep -nE 'ease-in([^-]|$)' "$f" >/dev/null; then
    echo "✗ ease-in used in $f"
    grep -nE 'ease-in([^-]|$)' "$f" | head -5
    fail=1
  fi
  if grep -nE '#[0-9a-fA-F]{3,8}\b' "$f" >/dev/null; then
    echo "✗ hardcoded hex in $f"
    grep -nE '#[0-9a-fA-F]{3,8}\b' "$f" | head -5
    fail=1
  fi
done < "$TMP"
rm -f "$TMP"

if [ "$fail" -eq 0 ]; then
  echo "✓ design check passed ($count files)"
else
  echo "✗ design check failed"
fi
exit "$fail"
