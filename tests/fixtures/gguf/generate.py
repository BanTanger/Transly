#!/usr/bin/env python3
"""Generate the tiny GGUF fixtures in this directory.

These files are *not models*. They are the smallest byte strings that exercise
the GGUF v3 header, metadata, tensor-directory and split rules in
`crates/runtime/src/model_install/gguf.rs`. They carry one F32 tensor with
deterministic values so a reviewer can inspect every byte, and they are far too
small and too random to translate anything.

Run from anywhere: `python3 tests/fixtures/gguf/generate.py`. Output is
byte-stable; rerunning must not change the checked-in files.
"""

from __future__ import annotations

import pathlib
import struct

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[2]
ALIGNMENT = 32

T_F32 = 0
T_UINT32 = 4
T_STRING = 8
T_ARRAY = 9

TEMPLATE = (REPO / "catalog" / "templates" / "qwen3-chatml.jinja").read_text(encoding="utf-8")


def string(value: str) -> bytes:
    raw = value.encode("utf-8")
    return struct.pack("<Q", len(raw)) + raw


def string_array(values: list[str]) -> bytes:
    out = struct.pack("<IQ", T_STRING, len(values))
    for value in values:
        out += string(value)
    return out


class Kv:
    def __init__(self, key: str, type_id: int, payload: bytes):
        self.key = key
        self.type_id = type_id
        self.payload = payload

    def encode(self) -> bytes:
        return string(self.key) + struct.pack("<I", self.type_id) + self.payload


def arch_kv(architecture: str) -> Kv:
    return Kv("general.architecture", T_STRING, string(architecture))


def file_type_kv(file_type: int) -> Kv:
    return Kv("general.file_type", T_UINT32, struct.pack("<I", file_type))


def context_kv(architecture: str, context: int) -> Kv:
    return Kv(f"{architecture}.context_length", T_UINT32, struct.pack("<I", context))


def tokenizer_kvs() -> list[Kv]:
    return [
        Kv("tokenizer.ggml.model", T_STRING, string("gpt2")),
        Kv("tokenizer.ggml.tokens", T_ARRAY, string_array(["a", "b", "c"])),
    ]


def template_kv(template: str | None) -> list[Kv]:
    if template is None:
        return []
    return [Kv("tokenizer.chat_template", T_STRING, string(template))]


def split_kvs(index: int, count: int) -> list[Kv]:
    return [
        Kv("split.no", T_UINT32, struct.pack("<I", index)),
        Kv("split.count", T_UINT32, struct.pack("<I", count)),
    ]


def tensor(name: str, dims: list[int], type_id: int, offset: int, payload: bytes) -> tuple[bytes, bytes]:
    header = string(name) + struct.pack("<I", len(dims))
    for dim in dims:
        header += struct.pack("<Q", dim)
    header += struct.pack("<IQ", type_id, offset)
    return header, payload


def write_gguf(
    path: pathlib.Path,
    *,
    metadata: list[Kv],
    tensors: list[tuple[str, list[int], int, bytes]],
    truncate_data: bool = False,
    version: int = 3,
    magic: bytes = b"GGUF",
) -> None:
    header = magic + struct.pack("<IQQ", version, len(tensors), len(metadata))
    for kv in metadata:
        header += kv.encode()

    offsets: list[int] = []
    data = b""
    for _, _, _, payload in tensors:
        while len(data) % ALIGNMENT != 0:
            data += b"\x00"
        offsets.append(len(data))
        data += payload

    for (name, dims, type_id, _), offset in zip(tensors, offsets):
        tensor_header, _ = tensor(name, dims, type_id, offset, b"")
        header += tensor_header
    while len(header) % ALIGNMENT != 0:
        header += b"\x00"
    while len(data) % ALIGNMENT != 0:
        data += b"\x00"

    body = b"" if truncate_data else data
    path.write_bytes(header + body)


def f32(values: list[float]) -> bytes:
    return struct.pack(f"<{len(values)}f", *values)


def base_metadata(architecture: str = "qwen3") -> list[Kv]:
    return [
        arch_kv(architecture),
        Kv("general.name", T_STRING, string("Transly tiny parser fixture")),
        file_type_kv(15),
        context_kv(architecture, 32768),
        *tokenizer_kvs(),
        *template_kv(TEMPLATE),
    ]


def main() -> None:
    # Two shards of a Qwen3-shaped, Q4_K_M-declared set with the audited
    # template embedded byte-for-byte.
    for index in (1, 2):
        write_gguf(
            HERE / f"qwen3-tiny-0000{index}-of-00002.gguf",
            metadata=base_metadata() + split_kvs(index, 2),
            tensors=[("blk.0.weight", [2, 2], T_F32, f32([1.0 + index, 2.0, 3.0, 4.0]))],
        )

    write_gguf(
        HERE / "unknown-arch.gguf",
        metadata=base_metadata(architecture="llama"),
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
    )

    # A valid single-file Qwen3-shaped model that does not match any published
    # catalog digest. User-verified tests use this so they cannot accidentally
    # take the catalog-matched branch.
    write_gguf(
        HERE / "qwen3-tiny-alt.gguf",
        metadata=base_metadata(),
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([5.0, 6.0, 7.0, 8.0]))],
    )

    write_gguf(
        HERE / "unknown-template.gguf",
        metadata=[
            arch_kv("qwen3"),
            file_type_kv(15),
            context_kv("qwen3", 32768),
            *tokenizer_kvs(),
            *template_kv("{{ this template is not audited }}"),
        ],
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
    )

    write_gguf(
        HERE / "no-template.gguf",
        metadata=[
            arch_kv("qwen3"),
            file_type_kv(15),
            context_kv("qwen3", 32768),
            *tokenizer_kvs(),
        ],
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
    )

    # Declares three shards while being the only selected file.
    write_gguf(
        HERE / "bad-split-00001-of-00003.gguf",
        metadata=base_metadata() + split_kvs(1, 3),
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
    )

    write_gguf(
        HERE / "quant-unknown.gguf",
        metadata=[
            arch_kv("qwen3"),
            file_type_kv(999),
            context_kv("qwen3", 32768),
            *tokenizer_kvs(),
            *template_kv(TEMPLATE),
        ],
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
    )

    write_gguf(
        HERE / "no-tensor.gguf",
        metadata=[
            arch_kv("qwen3"),
            file_type_kv(15),
            context_kv("qwen3", 32768),
            *tokenizer_kvs(),
            *template_kv(TEMPLATE),
        ],
        tensors=[],
    )

    write_gguf(
        HERE / "truncated.gguf",
        metadata=[
            arch_kv("qwen3"),
            file_type_kv(15),
            context_kv("qwen3", 32768),
            *tokenizer_kvs(),
            *template_kv(TEMPLATE),
        ],
        tensors=[("blk.0.weight", [8], T_F32, f32([0.0] * 8))],
        truncate_data=True,
    )

    write_gguf(
        HERE / "tokenizer-missing.gguf",
        metadata=[
            arch_kv("qwen3"),
            file_type_kv(15),
            context_kv("qwen3", 32768),
            *template_kv(TEMPLATE),
        ],
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
    )

    write_gguf(
        HERE / "bad-version.gguf",
        metadata=base_metadata(),
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
        version=2,
    )

    write_gguf(
        HERE / "bad-magic.bin",
        metadata=base_metadata(),
        tensors=[("blk.0.weight", [2, 2], T_F32, f32([0.0, 1.0, 2.0, 3.0]))],
        magic=b"GGML",
    )

    (HERE / "user-license.txt").write_text(
        "Transly test fixture license.\n"
        "This text exists only so the import tests can exercise a user-provided\n"
        "license gate. It grants nothing.\n",
        encoding="utf-8",
    )


if __name__ == "__main__":
    main()
