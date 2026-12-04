# Generated contracts

These files are generated, not edited by hand:

```bash
cargo run -p transly-core --bin export-contracts
engine/.venv/bin/python scripts/generate-contracts/generate.py
engine/.venv/bin/python scripts/generate-contracts/check.py
```

| File | Contents |
|---|---|
| `schema.json` | JSON Schema 2020-12 bundle. Every type from `crates/core` is one `$defs` entry; cross-references are `#/$defs/Name`. |
| `fixtures.json` | `{schema_version, fixtures:[{name,type,valid,value}]}`. `type` is one of `x-transly.contracts`. Invalid cases must be rejected by schema plus invariants. |
| `default-settings.json` | The canonical default `Settings` value from `docs/design/15-data-model.md` §2.10. |

`x-transly` carries the tables JSON Schema cannot express: `contracts` (public,
fixture-backed names), `stage_paths` (six pipelines), `stage_traces` (failure
paths end in `cleanup`), `state_transitions`, and `invariants`
(`stage_path`, `state_transition`, and recursive unit ID integrity checks).

`x-transly.contracts` is exactly the set that has fixtures, not every `$defs`
entry. Types reachable only by `$ref` (for example `AssetSourceRef`) are still
generated from `$defs`.

Schema constraints and generated invariants enforce shared boundary shapes in
Rust, Python and TypeScript. Translation unit requests reject duplicate IDs;
request/result pairs also reject missing or foreign IDs and changed envelope
fields. Rust additionally checks entity-level geometry, cue timing, attempt
ordering and pipeline membership before persistence. These checks do not imply
that a pipeline capability is implemented.

Regenerate after any change under `crates/core/src` and commit the output
together with the code change; the Python and front-end generators read these
files, never the Rust source.

`check.py` first exports the Rust authority to a temporary directory and compares
all three contract files, then compares generated consumer bytes and runs shared
fixture verdicts. It does not rewrite stale files.

Accelerator syntax is projected from the Rust value type, including rejection of
leading, trailing, or consecutive `+`. Text links require a nonempty `href` in
every consumer. Shared fixtures cover those invalid values and a valid single-key
binding; the exporter does not replace the value type's accelerator pattern.

The `Id`, `Lang`, `Time`, `Digest` and `Accelerator` patterns use an absolute input
end instead of `$`, whose Python regex semantics also accept a match before a
final newline. Shared invalid fixtures cover newline-suffixed values of these types.

