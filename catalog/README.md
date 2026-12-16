# Bundled model catalog

Read-only model metadata for the local model manager (`docs/design/16-model-manager.md` §2-§3). Weight bytes are never committed; only manifests, license texts, chat templates and the evidence that produced each digest.

| path | role |
|---|---|
| `schema.json` | normative Draft 2020-12 schema, copied verbatim from design §2 |
| `models.json` | published array of complete manifests, generated; this is what the binary embeds |
| `blocked.json` | required design rows that cannot be published yet, with the exact missing artifact |
| `sources/entries.json` | authored pin list: origin, members, license/template bundles, hardware rows, required ids |
| `evidence/<id>.json` | per-member digest provenance (`hf_lfs_oid`, `pinned_download`, `controlled_build`) |
| `conversions/<model>/` | checked-in conversion recipe, rights evidence and build receipt; weight artifacts stay outside git |
| `licenses/` | the exact license text the manifest references and installs |
| `templates/` | bundled Qwen3 and Hunyuan chat templates |

## Trust model

No digest is authored by hand. `evidence/` records where each one came from:

* `hf_lfs_oid` — the SHA-256 published by the upstream LFS pointer at a full commit SHA. The offline catalog builder does not download those weight files; the two controlled conversions fetch their licensed source checkpoints separately.
* `pinned_download` — a small text member (license, config, tokenizer, vocabulary, template) downloaded once from a pinned URL and hashed. The evidence records the URL and, when upstream exposes it, the git blob SHA-1 cross-check.
* `controlled_build` — an artifact produced outside Git. A fresh checkout checks the complete receipt SHA-256 pinned in evidence, including origin, toolchain, source members and conversion results, plus the checked-in recipe and fetch-script digests; the fetch script must download the same license URL the receipt and manifest declare. `verify_receipts.py` separately hashes actual external artifacts; the offline metadata gate does not claim to load missing weights.

`--verify --offline` rebuilds `models.json` and `blocked.json` in memory from sources + evidence + bundles and fails on a missing or mutated member, digest, license, template, minimum-hardware row, floating revision, unsafe or non-ASCII path, shard gap, case-fold duplicate, unpinned/non-HTTPS source, evidence key drift, dependency gap or cycle, or a stale checked-in artifact. Exit codes: `0` complete, `1` invalid, `2` published rows valid but required coverage incomplete (`blocked.json` non-empty).

```
python3 scripts/build-model-catalog.py               # regenerate
python3 scripts/build-model-catalog.py --verify --offline
python3 scripts/catalog-negative-cases.py           # the same gate, mutated
```

`scripts/catalog-negative-cases.py` runs the builder against a temporary copy of
`catalog/` with one mutation per case (member, digest, license, template,
hardware row, path, evidence shape, receipt origin, fetch pin) and requires
exit 1 for each, then exit 0 for the unmodified tree.

## Controlled conversions

`origin.kind = "local"` records a controlled conversion. `repo` is null and `revision` is the computed `aggregate_sha256`. We commit the recipe and receipt, not the weights. A conversion can be downloaded when every member has a pinned HTTPS source and the app ships its runtime. `lama-onnx` uses the `models-v1` GitHub release for the ONNX weights, configuration and license. The installer checks each file against its catalog digest.

Members without sources still require a verified offline package. The desktop app does not ship the Transformers runtime, so it omits `manga-ocr-base` from install and capability choices. An existing installation remains removable.

## Runtime use

```rust
let catalog = transly_runtime::catalog::Catalog::embedded()?;      // Result, never panics
let manifest = catalog.get(id).ok_or(/* surface MANIFEST_INVALID */)?;
let admission = transly_runtime::catalog::admit(
    manifest, catalog, &hardware_snapshot, acceptance.as_ref(),
)?;
```

`get(id) == None` means the id is not published; callers must report it, never synthesize an entry. `admit` validates the manifest, requires exact license-text acceptance and hardware/dependency admission. Hunyuan opens only through an applicable-region acceptance; absent, stale or restricted declarations fail at their own license gate first.

Rules the runtime re-checks, so a hand-written or user-imported manifest cannot slip past the builder:

* Member paths are printable ASCII; the case-fold duplicate test is ASCII lowercasing, the same rule the builder applies.
* A translate template's digest must equal the reviewed bytes in `catalog/templates/<template_id>.jinja`, compiled into the binary. `embedded_verified` requires the model to carry exactly that template; a hash that is merely present is not verification.
* `LicenseAcceptance` is `{catalog_id, license_text_sha256, accepted_at, declaration}`; `accepted_at` is an RFC3339 UTC timestamp.
* A `LicenseRef-...PrivateUse` grant requires the `PrivateUse` declaration whether or not `requires_acceptance` is set.
* A restricted license opens only through its acceptance: rewriting the license text changes the digest, so a stale acceptance cannot open it.

## Published license corrections

* SenseVoice weights are `FunASR-Model-License-1.1`, not MIT; the design table's "MIT" applies to FunASR code only.
* `comic-text-detector-onnx` is an explicit private-use entry. The weights have no redistribution grant: `weights_id` is `LicenseRef-CTD-PrivateUse`, the license member is the author README at a pinned commit, and the conditional Apache grant plus restrictions are quoted in the manifest. It is not Apache-2.0 or GPL-3.0 weight licensed and must not be bundled or released. Activation requires `LicenseDeclaration::PrivateUse`.
* Hunyuan is published with its territory-restricted license; download and activation require accepting that text and declaring the territory applies.
* Whisper CT2 `quant` is `fp16`, the on-disk format; `int8_float16` is a runtime compute type.
* Silero VAD ships one variant per manifest; alternate quant files are not shards.
