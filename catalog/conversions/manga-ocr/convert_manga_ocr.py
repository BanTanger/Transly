#!/usr/bin/env python3
"""Controlled pickle -> safetensors conversion for kha-white/manga-ocr-base.

Runs offline against an already downloaded, pinned source directory. No network.
Every source member is size- and SHA-256-checked before torch.load, the pickle is
read with weights_only=True (tensors only, no arbitrary code execution), and the
result is compared name/dtype/shape/content against the original state dict.

Usage:
  python convert_manga_ocr.py \
    --source-dir /tmp/transly-controlled-models/manga-ocr/source \
    --out-dir    /tmp/transly-controlled-models/manga-ocr/out \
    --license    /tmp/transly-controlled-models/rights/manga-ocr-LICENSE@c333b5d.txt \
    --receipt    /tmp/transly-backend-t07/catalog/conversions/manga-ocr/receipt.json
"""
import argparse
import hashlib
import json
import os
import platform
import shutil
import sys
from datetime import datetime, timezone

import torch

REPO = "kha-white/manga-ocr-base"
REVISION = "aa6573bd10b0d446cbf622e29c3e084914df9741"
WEIGHTS = "pytorch_model.bin"
WEIGHTS_SHA256 = "c63e0bb5b3ff798c5991de18a8e0956c7ee6d1563aca6729029815eda6f5c2eb"
WEIGHTS_SIZE = 444135475
CONFIG_MEMBERS = [
    "config.json",
    "preprocessor_config.json",
    "special_tokens_map.json",
    "tokenizer_config.json",
    "vocab.txt",
]
CONFIG_DIGESTS = {
    "config.json": (77546, "8c0e395de8fa699daaac21aee33a4ba9bd1309cfbff03147813d2a025f39f349"),
    "preprocessor_config.json": (228, "af4eb4d79cf61b47010fc0bc9352ee967579c417423b4917188d809b7e048948"),
    "special_tokens_map.json": (112, "303df45a03609e4ead04bc3dc1536d0ab19b5358db685b6f3da123d05ec200e3"),
    "tokenizer_config.json": (486, "d775ad1deac162dc56b84e9b8638f95ed8a1f263d0f56f4f40834e26e205e266"),
    "vocab.txt": (24072, "344fbb6b8bf18c57839e924e2c9365434697e0227fac00b88bb4899b78aa594d"),
}
LICENSE_SHA256 = "c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4"
LICENSE_URL = (
    "https://raw.githubusercontent.com/kha-white/manga-ocr/"
    "c333b5d36e88d539d6b040b4c4cf90ad5ecd4f69/LICENSE"
)
# Non-persistent deterministic buffer in the pickle, recomputed from arange by the model.
POSITION_BUFFER_KEYS = ("decoder.bert.embeddings.position_ids",)


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(8 * 1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def member(path, kind):
    return {
        "path": os.path.basename(path),
        "kind": kind,
        "size_bytes": os.path.getsize(path),
        "sha256": sha256_file(path),
    }


def verify_license(path):
    text = open(path, "rb").read()
    digest = hashlib.sha256(text).hexdigest()
    if digest != LICENSE_SHA256:
        raise SystemExit(f"LICENSE text mismatch: {digest} != {LICENSE_SHA256}")
    markers = [b"Apache License", b"Version 2.0, January 2004", b"END OF TERMS AND CONDITIONS"]
    missing = [m.decode() for m in markers if m not in text]
    if missing:
        raise SystemExit(f"LICENSE text is not the Apache-2.0 text, missing {missing}")
    return {"path": "LICENSE", "sha256": digest, "source_url": LICENSE_URL}


def tensor_digest(sd):
    """Order-independent digest over every tensor's identity and content."""
    h = hashlib.sha256()
    for name in sorted(sd):
        t = sd[name]
        h.update(name.encode())
        h.update(str(t.dtype).encode())
        h.update(str(tuple(t.shape)).encode())
        h.update(t.detach().cpu().contiguous().view(torch.uint8).numpy().tobytes())
    return h.hexdigest()


def compare_state_dicts(src, dst, ignore=()):
    src = {k: v for k, v in src.items() if k not in ignore}
    dst = {k: v for k, v in dst.items() if k not in ignore}
    if sorted(src) != sorted(dst):
        missing = sorted(set(src) - set(dst))
        extra = sorted(set(dst) - set(src))
        raise SystemExit(f"tensor name mismatch: missing={missing[:8]} extra={extra[:8]}")
    mismatches = []
    total = 0
    for name in sorted(src):
        a, b = src[name], dst[name]
        total += a.numel()
        if a.dtype != b.dtype or tuple(a.shape) != tuple(b.shape) or not torch.equal(a, b):
            mismatches.append(
                {
                    "name": name,
                    "src_dtype": str(a.dtype),
                    "dst_dtype": str(b.dtype),
                    "src_shape": list(a.shape),
                    "dst_shape": list(b.shape),
                }
            )
    if mismatches:
        raise SystemExit(f"tensor content mismatch: {mismatches[:5]}")
    return {"tensor_count": len(src), "element_count": total, "exact_equal": True, "ignored": sorted(ignore)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--source-dir", required=True)
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--license", required=True)
    ap.add_argument("--receipt", required=True)
    args = ap.parse_args()

    from safetensors.torch import load_file, save_file

    src = os.path.abspath(args.source_dir)
    out = os.path.abspath(args.out_dir)
    os.makedirs(out, exist_ok=True)

    # 1. rights gate before touching weights
    license_rec = verify_license(args.license)

    # 2. member identity gate
    weights_path = os.path.join(src, WEIGHTS)
    size = os.path.getsize(weights_path)
    if size != WEIGHTS_SIZE:
        raise SystemExit(f"{WEIGHTS} size {size} != pinned {WEIGHTS_SIZE}")
    digest = sha256_file(weights_path)
    if digest != WEIGHTS_SHA256:
        raise SystemExit(f"{WEIGHTS} sha256 {digest} != pinned {WEIGHTS_SHA256}")

    source_members = [member(weights_path, "weights")]
    for name in CONFIG_MEMBERS:
        p = os.path.join(src, name)
        if not os.path.exists(p):
            raise SystemExit(f"missing pinned member {name}")
        expected_size, expected_hash = CONFIG_DIGESTS[name]
        if os.path.getsize(p) != expected_size or sha256_file(p) != expected_hash:
            raise SystemExit(f"pinned source member changed: {name}")
        kind = "config"
        if name == "vocab.txt":
            kind = "vocabulary"
        elif name.startswith("tokenizer"):
            kind = "tokenizer"
        source_members.append(member(p, kind))

    # 3. controlled load: tensors only, never pickle executable payloads
    state = torch.load(weights_path, map_location="cpu", weights_only=True)
    if not isinstance(state, dict) or not all(isinstance(v, torch.Tensor) for v in state.values()):
        raise SystemExit("weights_only load did not yield a plain tensor dict")
    src_sd = dict(state)
    src_digest = tensor_digest(src_sd)

    # 4. load into the real architecture, then write the offline directory
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    import transformers
    from transformers import AutoImageProcessor, AutoTokenizer, VisionEncoderDecoderModel

    src_model = VisionEncoderDecoderModel.from_pretrained(src, local_files_only=True, trust_remote_code=False).eval()
    # the pickle, read with weights_only, must be exactly what transformers loads
    bin_cmp = compare_state_dicts(src_sd, src_model.state_dict(), ignore=POSITION_BUFFER_KEYS)

    for name in CONFIG_MEMBERS:
        shutil.copyfile(os.path.join(src, name), os.path.join(out, name))
    shutil.copyfile(args.license, os.path.join(out, "LICENSE"))
    st_path = os.path.join(out, "model.safetensors")
    # Deterministic layout: sorted keys, one copy per shared storage.
    seen = {}
    tensors = {}
    tied_skipped = []
    for name in sorted(src_sd):
        if name in POSITION_BUFFER_KEYS:
            continue
        ptr = src_sd[name].data_ptr()
        if ptr in seen:
            tied_skipped.append({"stored_as": seen[ptr], "alias": name})
            continue
        seen[ptr] = name
        tensors[name] = src_sd[name].contiguous()
    save_file(tensors, st_path, metadata={"format": "pt"})

    # 5. compare every stored tensor against the source state dict
    out_sd = load_file(st_path)
    stored_cmp = compare_state_dicts({k: src_sd[k] for k in out_sd}, out_sd)
    tied = []
    for a in src_sd:
        for b in src_sd:
            if a < b and src_sd[a].data_ptr() == src_sd[b].data_ptr() and torch.equal(src_sd[a], src_sd[b]):
                tied.append([a, b])
    kinds = {"vocab.txt": "vocabulary", "tokenizer_config.json": "tokenizer"}
    out_members = [member(os.path.join(out, "model.safetensors"), "weights"),
                   member(os.path.join(out, "LICENSE"), "license")]
    out_members += [member(os.path.join(out, n), kinds.get(n, "config")) for n in CONFIG_MEMBERS]

    # 6. minimal offline load of the converted directory in transformers
    new_model = VisionEncoderDecoderModel.from_pretrained(out, local_files_only=True, trust_remote_code=False).eval()
    sd_new = new_model.state_dict()
    load_cmp = compare_state_dicts(src_model.state_dict(), sd_new)

    tokenizer = AutoTokenizer.from_pretrained(out, local_files_only=True, trust_remote_code=False)
    token_ids = tokenizer("漫画", add_special_tokens=False)["input_ids"]
    proc = AutoImageProcessor.from_pretrained(out, local_files_only=True, trust_remote_code=False)
    size = proc.size
    h, w = (size["height"], size["width"]) if isinstance(size, dict) else (size, size)
    gen = torch.Generator().manual_seed(20261204)
    pixel_values = torch.rand((1, 3, h, w), generator=gen)
    start = src_model.config.decoder_start_token_id
    dec_ids = torch.tensor([[start]], dtype=torch.long)
    with torch.no_grad():
        logits_src = src_model(pixel_values=pixel_values, decoder_input_ids=dec_ids).logits
        logits_new = new_model(pixel_values=pixel_values, decoder_input_ids=dec_ids).logits
        ids_src = src_model.generate(pixel_values=pixel_values, max_new_tokens=8, do_sample=False)
        ids_new = new_model.generate(pixel_values=pixel_values, max_new_tokens=8, do_sample=False)
    forward = {
        "input": f"seeded torch.rand (1,3,{h},{w})",
        "logits_shape": list(logits_new.shape),
        "logits_max_abs_diff": float((logits_src - logits_new).abs().max()),
        "greedy_ids_equal": bool(torch.equal(ids_src, ids_new)),
        "greedy_ids": ids_new.tolist(),
        "tokenizer_class": type(tokenizer).__name__,
        "tokenizer_sample_ids": token_ids,
    }
    if forward["logits_max_abs_diff"] != 0.0 or not forward["greedy_ids_equal"]:
        raise SystemExit(f"offline forward parity failed: {forward}")

    # 7. receipt
    receipt = {
        "schema": "transly.t07.conversion/1",
        "model_id": "manga-ocr-base",
        "created_at": datetime.now(timezone.utc).isoformat(),
        "origin": {"kind": "huggingface", "repo": REPO, "revision": REVISION},
        "rights": {
            "code_id": "Apache-2.0",
            "weights_id": "Apache-2.0",
            "basis": "model card declares apache-2.0 (README.md front matter); code repository LICENSE is the Apache-2.0 text",
            "license_text": license_rec,
            "model_card": "https://huggingface.co/kha-white/manga-ocr-base/blob/"
                          f"{REVISION}/README.md",
        },
        "source_members": source_members,
        "source_state_dict_sha256": src_digest,
        "output_members": out_members,
        "conversion": {
            "loader": "torch.load(weights_only=True)",
            "target": "safetensors.torch.save_file (sorted keys, one copy per shared storage)",
            "pickle_vs_transformers_compare": bin_cmp,
            "stored_tensor_compare": stored_cmp,
            "tied_weight_groups_stored_once": tied,
            "tied_aliases_skipped": tied_skipped,
            "loaded_state_dict_compare": load_cmp,
            "offline_forward": forward,
        },
        "build": {
            "recipe": "catalog/conversions/manga-ocr/convert_manga_ocr.py",
            "recipe_sha256": sha256_file(os.path.abspath(__file__)),
        },
        "toolchain": {
            "python": platform.python_version(),
            "platform": platform.platform(),
            "torch": torch.__version__,
            "transformers": transformers.__version__,
            "safetensors": __import__("safetensors").__version__,
        },
        "commands": {
            "convert": "python convert_manga_ocr.py --source-dir <source> --out-dir <out> --license <apache text> --receipt <receipt>",
        },
    }
    os.makedirs(os.path.dirname(os.path.abspath(args.receipt)), exist_ok=True)
    with open(args.receipt, "w") as f:
        json.dump(receipt, f, indent=2, sort_keys=False)
        f.write("\n")
    print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    main()
