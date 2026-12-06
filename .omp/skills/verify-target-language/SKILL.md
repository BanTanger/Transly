---
name: verify-target-language
description: Verify persisted translation target-language consistency after changes to store translation insertion, writer transactions, document language ownership, or core language validation.
---

# Verify translation target-language consistency

Property. A translation write accepts matching target languages, rejects a different document target language, and preserves earlier rows without partial writes when that rejection aborts a transaction.

Harm. A broken check can persist wrong-language output under a document's requested language or leave an incomplete translation batch in the user's library.

## Run the check

1. Read the coverage record below and compare the changed functions with its sync commit.
2. From the repository root, run the following command.

```bash
python3 .omp/skills/verify-target-language/verify.py
```

3. Require exit 0 and both Rust tests to pass. Read `evidence/baseline.log` and `evidence/latest.json` beside this skill.
4. If the property fails, report the generated language pair or operation sequence and its observed error or persisted rows. Keep the property unchanged until you establish whether the implementation or the check is wrong.

The runner requires Python 3.9+, Rust 1.95.0 through rustup, and the dependencies in the root `Cargo.lock` in the Cargo cache. Install the toolchain with `rustup toolchain install 1.95.0 --profile minimal` if needed. Cargo runs with `--offline --locked`. A missing toolchain or uncached dependency is a prerequisite failure, not a property failure. Use the repository's normal dependency-fetch procedure rather than weakening those flags.

The runner copies the current workspace source and lockfile into a temporary directory. It adds `check.rs` as a scratch integration test for `transly-store`. It uses the real core types, SQLite migrations, serialized writer, translation INSERT, and read APIs. It neither extracts nor simulates the product function. The source checkout remains unchanged. Each database and HOME is temporary. The compiler cache is isolated under the system temporary directory. The runner launches no app, engine, or network request and reads no provider key.

## Read a failure

- `LANGUAGE_REJECTION` means a mismatched write returned something other than `InvalidEntity { entity: "translation", code: "INVALID_ARGUMENT" }`.
- `LANGUAGE_PERSISTENCE` means a rejected translation exists or the persisted translation/document join has a language mismatch.
- `MATCHING_WRITE` means an otherwise valid matching translation was rejected or did not round-trip unchanged.
- `ATOMIC_ROLLBACK` means a failed transaction changed the committed set of rows or damaged the pre-existing sentinel translation.
- A compile, migration, fixture-validation, or tool failure requires checking correspondence before calling the result a product defect.

Operation numbers identify the generated trace. Operation 0 inserts English into the English document. Operation 1 inserts Japanese into that document. Operation 2 inserts Japanese into the Japanese document. Operation 3 inserts English into that document. Odd operations must fail. `atomic=true` submits the whole sequence through one `Database::write` closure with `?` error propagation. `atomic=false` submits each insert as its own transaction and continues after rejection.

## Prove the check can fail

Run the following after changing the check or its covered implementation.

```bash
python3 .omp/skills/verify-target-language/verify.py --self-test
```

Require the baseline to pass, both mutants to fail at their expected assertions, and the restored source to pass. Only the scratch copy is mutated. The runner restores each scratch file in `finally` and removes the scratch directory on exit.

The first mutant removes the language guard in `WriterTx::insert_translation`. The counterexample creates an English document, adds its segment, then inserts a Japanese translation. The incorrect implementation accepts that write instead of rejecting it.

The second mutant commits the writer transaction on an error instead of rolling it back. The counterexample starts with a committed sentinel, inserts one matching translation inside a batch, then attempts a mismatched translation. The API returns the correct error but leaves the first batch row committed. The check must reject this partial result.

## Coverage record

Last correspondence review and sync commit: `11edf3e47d6d979c7633bb18b36ee9fedf64afa7`.

| Real code | Covered behavior |
| --- | --- |
| `crates/store/src/database/write.rs`, `WriterTx::insert_translation` | Validated entities, segment-to-document ownership, exact `Lang` equality guard, translation persistence |
| `crates/store/src/database/write.rs`, `Database::insert_translation` | Single-insert transaction entrypoint |
| `crates/store/src/database/mod.rs`, `Database::write`, `run_task` | Commit on success, rollback on propagated rejection, preservation of previously committed rows |
| `crates/store/src/database/write.rs`, `WriterTx::commit` | Real SQLite commit completion |
| `crates/store/src/queries/mod.rs`, `Database::get_translation` | Public readback and rejected-row absence |
| `crates/core/src/entities.rs`, `Document::validate`, `Translation::validate` | Concrete valid language fixtures and valid translation payloads |
| `crates/core/src/values.rs`, `Lang` | Case-sensitive stored equality. This check does not add BCP47 canonicalization. |

The language matrix enumerates all 196 combinations of seven document tags, seven translation tags, selected/unselected status, and direct/batch insert entrypoints. Tags are `en`, `ja`, `zh-Hans`, `zh-Hant`, `pt-BR`, `EN`, and `en-US`.

The sequence check enumerates all 168 traces formed by every word of lengths 1 through 3 over four operations, under two transaction modes. Each trace starts with two documents, one segment per document, and a committed matching sentinel. Generated translations have unique IDs and increasing versions. Sequence translations are unselected to avoid conflating the language property with selected-version uniqueness.

This is bounded exhaustive property checking on the real Rust code, not a universal proof. The repository has no configured Rust/SQLite verifier. A TLA+ model would duplicate an equality check and transaction semantics without exercising the actual guard. This finite generator is deterministic and needs no new dependency. The workspace lockfile pins dependencies, and the runner pins the toolchain.

## Keep the check synchronized

When covered code changes after the sync commit, inspect its new behavior before trusting an old pass. Update the fixtures, input bounds, coverage record, and mutation anchors when the intended contract changes. Run the self-test again. Move the sync commit forward only after confirming that the check describes the covered code at that commit. Use `/maintain-formal-verification-skill` when changes landed without this correspondence review.

## Outside this check

The check does not prove correctness for all BCP47 strings, unbounded sequences, multiple writer processes, crashes, disk-full failures, arbitrary SQL through `connection()`, or callers that swallow a transaction error. It does not exercise model-origin translations, provider profiles, job generation/cancellation guards, `commit_unit` filesystem publication, document-language changes through other SQL paths, selected-version uniqueness, export/render behavior, or the launcher view state machine. `commit_unit` calls the guarded insert, but that call path is not claimed as exercised coverage.
