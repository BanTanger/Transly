#!/usr/bin/env python3
"""Offline check that both receipts describe the files on disk right now.

Does not need the source artifacts or any network. Usage:
  python verify_receipts.py \
    --manga-out /tmp/transly-controlled-models/manga-ocr/out \
    --lama-out  /tmp/transly-controlled-models/lama/out
"""
import argparse
import hashlib
import json
import os


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(8 * 1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def check(receipt_path, out_dir):
    rec = json.load(open(receipt_path))
    errors = []
    recipe = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..",
                                           rec["build"]["recipe"]))
    if sha256_file(recipe) != rec["build"]["recipe_sha256"]:
        errors.append(f"recipe digest mismatch: {recipe}")
    members = rec.get("output_members", rec.get("members"))
    for m in members:
        p = os.path.join(out_dir, m["path"])
        if not os.path.exists(p):
            errors.append(f"missing {p}")
            continue
        size = os.path.getsize(p)
        digest = sha256_file(p)
        if size != m["size_bytes"] or digest != m["sha256"]:
            errors.append(f"{m['path']}: size {size} sha {digest} != recorded")
    print(f"{rec['model_id']}: {'PASS' if not errors else 'FAIL'} ({len(members)} members)")
    for e in errors:
        print("  " + e)
    return not errors


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--manga-out", required=True)
    ap.add_argument("--lama-out", required=True)
    args = ap.parse_args()
    here = os.path.dirname(os.path.abspath(__file__))
    ok = check(os.path.join(here, "manga-ocr", "receipt.json"), args.manga_out)
    ok = check(os.path.join(here, "lama", "receipt.json"), args.lama_out) and ok
    raise SystemExit(0 if ok else 1)


if __name__ == "__main__":
    main()
