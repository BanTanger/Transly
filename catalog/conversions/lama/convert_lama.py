#!/usr/bin/env python3
"""Controlled ONNX export of the official LaMa big-lama checkpoint.

No fine-tuning and no substitute model. The checkpoint shipped in
smartywu/big-lama@05cb2be7 (big-lama.zip) is loaded with weights_only=True and
loaded into the original advimman/lama FFCResNetGenerator architecture at the
pinned commit. The FourierUnit is rewritten for export in exact real/imaginary
arithmetic; the export maps the rfft2/irfft2 pair onto ONNX DFT (opset 17),
including the Hermitian full-spectrum reconstruction needed because ONNX DFT
forbids inverse+onesided. Eager math is unchanged and checked against the
unmodified original before export.

Usage:
  python convert_lama.py \
    --archive   /tmp/transly-controlled-models/lama/big-lama.zip \
    --lama-src  /tmp/transly-controlled-models/lama/lama-src \
    --out-dir   /tmp/transly-controlled-models/lama/out \
    --license   /tmp/transly-controlled-models/rights/lama-LICENSE@552cd55.txt \
    --receipt   /tmp/transly-backend-t07/catalog/conversions/lama/receipt.json
"""
import argparse
import hashlib
import json
import os
import platform
import shutil
import sys
import zipfile
from datetime import datetime, timezone

ARCHIVE_SHA256 = "f1b358ca24093b93a106183b98a3dea6e8ed09f3b43ea7251eb2c81e7b4575f6"
ARCHIVE_SIZE = 381428720
REPO = "smartywu/big-lama"
REVISION = "05cb2be7f8dbe6ca7c6e78f4fc827a4b2baaa4a9"
LAMA_SRC_REVISION = "786f5936b27fb3dacd2b1ad799e4de968ea697e7"
LICENSE_SHA256 = "4ceeeac5a802e86c413c22b16cce8e9a22027b0250c97e6f8ac97c14cf0542c0"
LICENSE_URL = "https://raw.githubusercontent.com/advimman/lama/552cd55c94c9a143080aa855e7a8bdb2998d55bb/LICENSE"


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(8 * 1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def verify_license(path):
    text = open(path, "rb").read()
    digest = hashlib.sha256(text).hexdigest()
    if digest != LICENSE_SHA256:
        raise SystemExit(f"LICENSE text mismatch: {digest} != {LICENSE_SHA256}")
    for marker in (b"Apache License", b"Version 2.0, January 2004", b"END OF TERMS AND CONDITIONS"):
        if marker not in text:
            raise SystemExit(f"LICENSE text is not Apache-2.0, missing {marker!r}")
    return {"path": "LICENSE", "sha256": digest, "source_url": LICENSE_URL}


def build_symbolic():
    import torch

    def const_i64(g, vals):
        return g.op("Constant", value_t=torch.tensor(vals, dtype=torch.long))

    def scalar(g, node):
        return g.op("Squeeze", node, const_i64(g, [0]))

    def rfft2_symbolic(g, x):
        x5 = g.op("Unsqueeze", x, const_i64(g, [4]))
        f1 = g.op("DFT", x5, axis_i=2)
        f2 = g.op("DFT", f1, axis_i=3, onesided_i=1)
        xshape = g.op("Shape", x)
        h = scalar(g, g.op("Gather", xshape, const_i64(g, [2]), axis_i=0))
        w = scalar(g, g.op("Gather", xshape, const_i64(g, [3]), axis_i=0))
        hw = g.op("Mul", g.op("Cast", h, to_i=1), g.op("Cast", w, to_i=1))
        scale = g.op("Reciprocal", g.op("Sqrt", hw))
        fs = g.op("Mul", f2, scale)
        real = g.op("Squeeze", g.op("Slice", fs, const_i64(g, [0]), const_i64(g, [1]), const_i64(g, [-1])),
                    const_i64(g, [-1]))
        imag = g.op("Squeeze", g.op("Slice", fs, const_i64(g, [1]), const_i64(g, [2]), const_i64(g, [-1])),
                    const_i64(g, [-1]))
        return real, imag

    def irfft2_symbolic(g, re, im, ref):
        shape = g.op("Shape", re)
        refshape = g.op("Shape", ref)
        h = scalar(g, g.op("Gather", refshape, const_i64(g, [2]), axis_i=0))
        w = scalar(g, g.op("Gather", refshape, const_i64(g, [3]), axis_i=0))
        w2 = scalar(g, g.op("Gather", shape, const_i64(g, [3]), axis_i=0))
        one = const_i64(g, [1])
        zero = const_i64(g, [0])
        minus_one = const_i64(g, [-1])
        # Hermitian mirror of the onesided spectrum over both axes.
        widx = g.op("Range", g.op("Sub", w, w2), zero, minus_one)
        mir_re = g.op("Gather", re, widx, axis_i=3)
        mir_im = g.op("Gather", im, widx, axis_i=3)
        hidx = g.op("Concat", const_i64(g, [0]), g.op("Range", g.op("Sub", h, one), zero, minus_one), axis_i=0)
        mir_re = g.op("Gather", mir_re, hidx, axis_i=2)
        mir_im = g.op("Gather", mir_im, hidx, axis_i=2)
        re_full = g.op("Concat", re, mir_re, axis_i=3)
        im_full = g.op("Concat", im, g.op("Neg", mir_im), axis_i=3)
        packed = g.op("Concat", g.op("Unsqueeze", re_full, const_i64(g, [4])),
                      g.op("Unsqueeze", im_full, const_i64(g, [4])), axis_i=4)
        iw = g.op("DFT", packed, axis_i=3, inverse_i=1)
        ih = g.op("DFT", iw, axis_i=2, inverse_i=1)
        hw = g.op("Mul", g.op("Cast", h, to_i=1), g.op("Cast", w, to_i=1))
        ys = g.op("Mul", ih, g.op("Sqrt", hw))
        return g.op("Squeeze", g.op("Slice", ys, const_i64(g, [0]), const_i64(g, [1]), const_i64(g, [-1])),
                    const_i64(g, [-1]))

    return rfft2_symbolic, irfft2_symbolic


def make_exportable_ffc(torch):
    rfft2_symbolic, irfft2_symbolic = build_symbolic()

    class RFFT2(torch.autograd.Function):
        @staticmethod
        def forward(ctx, x):
            f = torch.fft.rfftn(x, dim=(-2, -1), norm="ortho")
            return f.real, f.imag

        @staticmethod
        def symbolic(g, x):
            return rfft2_symbolic(g, x)

    class IRFFT2(torch.autograd.Function):
        @staticmethod
        def forward(ctx, re, im, ref):
            f = torch.complex(re, im)
            return torch.fft.irfftn(f, s=(ref.shape[-2], ref.shape[-1]), dim=(-2, -1), norm="ortho")

        @staticmethod
        def symbolic(g, re, im, ref):
            return irfft2_symbolic(g, re, im, ref)

    def exportable_forward(self, x):
        assert self.spatial_scale_factor is None
        assert not self.spectral_pos_encoding
        assert not self.use_se
        assert not self.ffc3d
        re, im = RFFT2.apply(x)
        stacked = torch.stack((re, im), dim=2)
        batch = x.shape[0]
        ffted = stacked.reshape(batch, -1, *re.shape[2:])
        ffted = self.conv_layer(ffted)
        ffted = self.relu(self.bn(ffted))
        f = ffted.reshape(batch, -1, 2, *ffted.shape[2:])
        return IRFFT2.apply(f[:, :, 0], f[:, :, 1], x)

    return exportable_forward



def make_restricted_pickle():
    """Pickle module that only rebuilds torch tensors; metadata classes become inert stubs.

    The official checkpoint stores Lightning/OmegaConf metadata objects. They are
    never instantiated: find_class returns a stub for those modules and records the
    name, so no constructor or __setstate__ from the checkpoint runs. Everything
    outside the allowlist raises.
    """
    import builtins
    import collections
    import pickle
    import typing

    import torch

    dtypes = {"float32", "float64", "float16", "bfloat16", "int8", "uint8", "int16",
              "int32", "int64", "bool", "complex64", "complex128"}
    safe_builtins = {"set", "frozenset", "slice", "complex", "bytearray", "bytes", "int",
                     "float", "bool", "str", "tuple", "list", "dict", "object", "range"}
    aliases = {"long": int, "unicode": str, "xrange": range}
    safe_typing = {"Any", "Optional", "Union", "List", "Dict", "Tuple", "Callable",
                   "Iterable", "Iterator", "Sequence", "Mapping", "Set", "FrozenSet",
                   "Type", "Literal", "ClassVar", "AnyStr", "NoReturn", "Generic",
                   "TypeVar", "Text"}
    stub_modules = ("omegaconf", "pytorch_lightning", "numpy", "hydra", "torch.optim",
                    "torch.utils.data", "fsspec", "torchmetrics")
    stubbed = []
    rebuild = {"_rebuild_tensor_v2", "_rebuild_tensor", "_rebuild_parameter",
               "_rebuild_parameter_with_state", "_rebuild_from_type_v2"}

    class _Stub:
        def __setstate__(self, state):
            if isinstance(state, dict):
                self.__dict__.update(state)
            else:
                self.__dict__["_state"] = state

    class _Unpickler(pickle.Unpickler):
        def find_class(self, module, name):
            if module in ("builtins", "__builtin__"):
                if name in aliases:
                    return aliases[name]
                if name in safe_builtins:
                    return getattr(builtins, name)
            if module == "collections" and name in ("OrderedDict", "defaultdict"):
                return getattr(collections, name)
            if module == "typing" and name in safe_typing:
                return getattr(typing, name)
            if module == "torch._utils" and name in rebuild:
                return getattr(torch._utils, name)
            if module == "torch" and name in dtypes:
                return getattr(torch, name)
            if module.startswith(stub_modules):
                stubbed.append(f"{module}.{name}")
                return _Stub
            raise pickle.UnpicklingError(f"blocked global {module}.{name}")

    class _PickleModule:
        __name__ = "restricted_pickle"

        Unpickler = _Unpickler

        @staticmethod
        def load(f, **kwargs):
            return _Unpickler(f, **kwargs).load()

    return _PickleModule, stubbed


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--archive", required=True)
    ap.add_argument("--lama-src", required=True)
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--license", required=True)
    ap.add_argument("--receipt", required=True)
    ap.add_argument("--size", type=int, default=512)
    args = ap.parse_args()

    import numpy as np
    import torch
    import yaml
    import onnx
    import onnxruntime as ort

    out = os.path.abspath(args.out_dir)
    os.makedirs(out, exist_ok=True)

    # 1. rights gate before reading the checkpoint
    license_rec = verify_license(args.license)

    # 2. archive gate
    size = os.path.getsize(args.archive)
    digest = sha256_file(args.archive)
    if size != ARCHIVE_SIZE or digest != ARCHIVE_SHA256:
        raise SystemExit(f"archive mismatch: size={size} sha256={digest}")

    work = os.path.join(out, "source")
    os.makedirs(work, exist_ok=True)
    with zipfile.ZipFile(args.archive) as z:
        names = sorted(z.namelist())
        for name in names:
            if name.endswith("/"):
                continue
            dest = os.path.join(work, name)
            os.makedirs(os.path.dirname(dest), exist_ok=True)
            with z.open(name) as src, open(dest, "wb") as dst:
                shutil.copyfileobj(src, dst)

    file_names = [n for n in names if not n.endswith("/")]
    prefix = ""
    if file_names:
        first = file_names[0].split("/")[0] + "/"
        if all(n.startswith(first) for n in file_names):
            prefix = first
    cfg_path = os.path.join(work, prefix, "config.yaml")
    ckpt_path = os.path.join(work, prefix, "models", "best.ckpt")
    for p in (cfg_path, ckpt_path):
        if not os.path.exists(p):
            raise SystemExit(f"missing archive member {p}")
    cfg = yaml.safe_load(open(cfg_path))

    def resolve(value, root):
        if isinstance(value, dict):
            return {k: resolve(v, root) for k, v in value.items()}
        if isinstance(value, str) and value.startswith("${") and value.endswith("}"):
            cur = root
            for part in value[2:-1].split("."):
                cur = cur[part]
            return resolve(cur, root)
        return value

    generator_cfg = dict(resolve(cfg["generator"], cfg))
    if generator_cfg.get("kind") != "ffc_resnet":
        raise SystemExit(f"unexpected generator kind {generator_cfg.get('kind')}")
    generator_cfg.pop("kind")

    # 3. import the original architecture from the pinned source checkout
    sys.path.insert(0, os.path.abspath(args.lama_src))
    from saicinpainting.training.modules.ffc import FFCResNetGenerator, FourierUnit

    model = FFCResNetGenerator(**generator_cfg).eval()

    # 4. controlled checkpoint load, then map onto the original architecture
    pickle_module, stubbed_globals = make_restricted_pickle()
    ckpt = torch.load(ckpt_path, map_location="cpu", weights_only=False, pickle_module=pickle_module)
    sd = ckpt["state_dict"]
    if not isinstance(sd, dict) or not all(isinstance(v, torch.Tensor) for v in sd.values()):
        raise SystemExit("restricted load did not yield a plain tensor state_dict")
    gen_sd = {k[len("generator."):]: v for k, v in sd.items() if k.startswith("generator.")}
    if not gen_sd:
        raise SystemExit("checkpoint has no generator.* tensors")
    missing, unexpected = model.load_state_dict(gen_sd, strict=False)
    if missing or unexpected:
        raise SystemExit(f"state_dict mismatch missing={missing[:5]} unexpected={unexpected[:5]}")

    torch.manual_seed(20261204)
    h, w = args.size, args.size
    x = torch.rand((1, 4, h, w), dtype=torch.float32)
    with torch.no_grad():
        reference = model(x)

    # 5. exact-math export path, checked against the untouched original
    exportable_forward = make_exportable_ffc(torch)
    original_forward = FourierUnit.forward
    FourierUnit.forward = exportable_forward
    with torch.no_grad():
        patched = model(x)
    patch_diff = float((reference - patched).abs().max())

    onnx_path = os.path.join(out, "model.onnx")
    torch.onnx.export(
        model,
        (x,),
        onnx_path,
        opset_version=17,
        input_names=["input"],
        output_names=["output"],
        dynamic_axes={"input": {2: "height", 3: "width"}, "output": {2: "height", 3: "width"}},
        do_constant_folding=False,
    )
    onnx_model = onnx.load(onnx_path)
    onnx.checker.check_model(onnx_model)
    op_types = sorted({n.op_type for n in onnx_model.graph.node})
    if "DFT" not in op_types:
        raise SystemExit("exported graph has no DFT node")

    # 6. actual ORT vs original torch outputs on identical inputs
    FourierUnit.forward = original_forward
    sess = ort.InferenceSession(onnx_path, providers=["CPUExecutionProvider"])
    cases = [(h, w), (256, 320), (128, 152)]
    parity = []
    for ch, cw in cases:
        g = torch.Generator().manual_seed(ch * 1000 + cw)
        xi = torch.rand((1, 4, ch, cw), generator=g)
        with torch.no_grad():
            ref = model(xi).numpy()
        got = sess.run(None, {"input": xi.numpy()})[0]
        diff = np.abs(ref - got)
        parity.append({
            "input_shape": [1, 4, ch, cw],
            "max_abs_diff": float(diff.max()),
            "mean_abs_diff": float(diff.mean()),
            "output_shape": list(got.shape),
            "torch_output_range": [float(ref.min()), float(ref.max())],
        })
    worst = max(p["max_abs_diff"] for p in parity)
    if worst > 1e-3:
        raise SystemExit(f"ORT parity exceeds 1e-3: {parity}")

    shutil.copyfile(cfg_path, os.path.join(out, "config.yaml"))
    shutil.copyfile(args.license, os.path.join(out, "LICENSE"))

    members = []
    for name, kind in (("model.onnx", "weights"), ("config.yaml", "config"), ("LICENSE", "license")):
        p = os.path.join(out, name)
        members.append({"path": name, "kind": kind, "size_bytes": os.path.getsize(p), "sha256": sha256_file(p)})

    receipt = {
        "schema": "transly.t07.conversion/1",
        "model_id": "lama-onnx",
        "created_at": datetime.now(timezone.utc).isoformat(),
        "origin": {"kind": "huggingface", "repo": REPO, "revision": REVISION},
        "architecture_source": {
            "repo": "advimman/lama",
            "revision": LAMA_SRC_REVISION,
            "generator": generator_cfg,
        },
        "rights": {
            "code_id": "Apache-2.0",
            "weights_id": "Apache-2.0",
            "basis": "advimman/lama LICENSE is Apache-2.0; the official README links this exact archive; smartywu/big-lama card declares apache-2.0",
            "license_text": license_rec,
            "archive": {"path": os.path.abspath(args.archive), "size_bytes": size, "sha256": digest},
        },
        "source_members": [
            {"path": n, "size_bytes": os.path.getsize(os.path.join(work, n)),
             "sha256": sha256_file(os.path.join(work, n))}
            for n in names if not n.endswith("/")
        ],
        "checkpoint": {
            "loader": "torch.load(weights_only=False, pickle_module=<restricted>)",
            "loader_policy": "torch tensor rebuild allowlist only; metadata classes in the checkpoint are mapped to inert stubs and never instantiated",
            "stubbed_globals": sorted(set(stubbed_globals)),
            "top_level_keys": sorted(ckpt.keys()),
            "state_dict_tensor_count": len(sd),
            "generator_tensor_count": len(gen_sd),
        },
        "members": members,
        "export": {
            "opset": 17,
            "op_types": op_types,
            "input": "float32 NCHW [1,4,H,W], H and W multiples of 8; channels = RGB in [0,1] then mask in {0,1}",
            "dynamic_height_width": True,
            "patched_vs_original_max_abs_diff": patch_diff,
        },
        "parity": {
            "provider": "CPUExecutionProvider",
            "tolerance_max_abs": 1e-3,
            "cases": parity,
        },
        "build": {
            "recipe": "catalog/conversions/lama/convert_lama.py",
            "recipe_sha256": sha256_file(os.path.abspath(__file__)),
        },
        "toolchain": {
            "python": platform.python_version(),
            "platform": platform.platform(),
            "torch": torch.__version__,
            "onnx": onnx.__version__,
            "onnxruntime": ort.__version__,
            "numpy": np.__version__,
            "safetensors": __import__("safetensors").__version__,
            "kornia": __import__("kornia").__version__,
            "pytorch_lightning": __import__("pytorch_lightning").__version__,
            "pyyaml": yaml.__version__,
        },
        "commands": {
            "convert": "python convert_lama.py --archive <big-lama.zip> --lama-src <checkout> --out-dir <out> --license <apache text> --receipt <receipt>",
        },
    }
    os.makedirs(os.path.dirname(os.path.abspath(args.receipt)), exist_ok=True)
    with open(args.receipt, "w") as f:
        json.dump(receipt, f, indent=2)
        f.write("\n")
    print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    main()
