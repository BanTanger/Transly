# Desktop packaging

T04 builds the real PyInstaller onedir sidecar and the minimal Tauri package. The
contract is `docs/design/20-desktop-integration.md` §5; T29 extends the same
auditor instead of adding a second packager.

## Commands

```bash
python3 scripts/package-desktop.py --target aarch64-apple-darwin --profile smoke
python3 scripts/audit-package.py \
  --package target/release/bundle/macos/Transly.app \
  --checks resources,handshake,exit
python3 -m unittest discover -s packaging/tests -v
```

`--target` accepts the host triple or `host`. A different triple is rejected:
T04 does not fake a cross-build.

## Inputs

| Input | Rule |
|---|---|
| `engine/entry.py` | frozen with `--onedir --console --contents-directory _internal` |
| `engine/requirements-build.lock` | CPython 3.12, every artifact hash-pinned |
| `frontend/dist` | built by the Tauri `beforeBuildCommand`; never cleared by staging |
| `build/desktop-resources/` | the only staging output, recreated per build |
| `staging/llama/<backend>/` | preferred validated llama runtime |
| host `llama-server` | accepted for `--profile smoke` only, with copied dylibs and notices |

The engine is never an `externalBin`. `build/desktop-resources/` maps to the app
resource root, so the packaged paths are:

```text
<App>/Contents/Resources/sidecar/transly-engine/transly-engine
<App>/Contents/Resources/sidecar/transly-engine/_internal/
<App>/Contents/Resources/runtime/llama/metal/llama-server
<App>/Contents/Resources/build-manifest.json
```

## Signing and profiles

`--profile smoke` on macOS performs ad-hoc signing (`codesign --sign -`) with
Hardened Runtime disabled; Windows smoke packages are unsigned. There is no
Developer ID, notarization, updater plugin or updater artifact.

The CLI accepts only `--profile smoke`. T04 cannot produce a release, and no
environment token enables a release path. T29 owns any later release workflow.

## macOS minimum OS

A host Homebrew llama build on macOS 26 reports `minos 26.0`. The manifest records
the highest staged Mach-O minimum OS as `minimum_os`, plus `minimum_os_target` for
the 13.0 product floor. The audit prints a note when they differ; a smoke package
is never described as macOS 13 compatible.

## Prerequisites

- CPython 3.12 (`python3.12` on PATH, `uv python find 3.12`, or `--python`)
- network access for the hash-pinned pip install on the first build
- Tauri 2 CLI: `@tauri-apps/cli` in `frontend/` or `cargo install tauri-cli --version '^2'`
- a complete llama runtime (staging/llama or host Homebrew)
- `pnpm` for the frontend `beforeBuildCommand`

Launch an App by its canonical executable path. Tauri deliberately refuses
symlink-based executable discovery on macOS; `/tmp` is a symlink to `/private/tmp`
on this host. Do not disable that check to make a smoke invocation pass.

