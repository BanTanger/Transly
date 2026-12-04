# GGUF parser fixtures

These files are **not models**. Every one is a synthetic GGUF v3 byte string
that exists so `crates/runtime/src/model_install/gguf.rs` and the manual-import
gate can be tested without downloading a weight. The single tensor in each file
holds fixed `f32` values (`1.0..8.0` or `0.0..3.0`); nothing here can translate,
recognise text, or represent a real architecture.

Regenerate with:

```sh
python3 tests/fixtures/gguf/generate.py
```

Output is deterministic: rerunning must leave `git status` clean apart from the
files themselves.

| file | what it exercises |
|---|---|
| `qwen3-tiny-00001-of-00002.gguf`, `qwen3-tiny-00002-of-00002.gguf` | complete two-shard set with `split.no`/`split.count`, Q4_K_M `general.file_type`, 32K context, `gpt2` tokenizer with three tokens, and the audited `qwen3-chatml` template embedded byte-for-byte |
| `qwen3-tiny-alt.gguf` | valid single-file Qwen3-shaped model whose digest matches no published entry, so user-verified tests cannot take the catalog branch |
| `unknown-arch.gguf` | architecture `llama`, outside the bundled compatibility table |
| `unknown-template.gguf` | embedded template text that matches no audited bundled template |
| `no-template.gguf` | no `tokenizer.chat_template`; import must demand an explicit bundled template |
| `bad-split-00001-of-00003.gguf` | declares three shards while being the only selected file |
| `quant-unknown.gguf` | `general.file_type` 999, which maps onto no supported quantization |
| `no-tensor.gguf` | parseable header with zero tensors; import rejects it |
| `truncated.gguf` | tensor data end past EOF; the header is rejected, not deferred to llama.cpp |
| `tokenizer-missing.gguf` | no `tokenizer.ggml.model`; unrecognisable tokenizer |
| `bad-version.gguf` | GGUF version 2 |
| `bad-magic.bin` | `GGML` magic |
| `user-license.txt` | user-provided license text for the private-use gate |

Structural validation was cross-checked with llama.cpp's own reader:
`llama-gguf <file> r n` parses every metadata key, tensor descriptor and payload
correctly. (`r` with its data self-check compares against the example writer's
own `100+i` payload pattern, so those fixtures intentionally fail that
particular assertion.)

No fixture is used to claim runtime compatibility, quantization quality, model
size or hardware fit. Those come only from real published manifests and measured
runs.
