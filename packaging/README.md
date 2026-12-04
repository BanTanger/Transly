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
python3 -m pytest packaging/tests
```

`--target` accepts the host triple or `host`. A different triple is rejected:
T04 does not fake a cross-build. The Tauri `--bundles` value follows the
platform: `app` on macOS, `nsis` on Windows, so `find_package` and the Windows
acceptance path agree on the artifact.

The audit binds the package to source: `build-manifest.json` carries the full
`source_commit` and a `build_id` of `<commit>-<profile>-<UTC stamp>`, and the
audit fails when either does not match `--expect-commit` (default: the repo
HEAD), and it fails when `source_dirty` is true: a package built from an
uncommitted tree is not evidence even when its `build_id` carries `-dirty`.

## Inputs

| Input | Rule |
|---|---|
| `engine/entry.py` | frozen with `--onedir --console --contents-directory _internal` |
| `engine/requirements-build.lock` | CPython 3.12, every artifact hash-pinned |
| `frontend/dist` | built by the Tauri `beforeBuildCommand`; never cleared by staging |
| `build/desktop-resources/` | the only staging output, recreated per build |
| `staging/llama/<backend>/` | preferred validated llama runtime (git-ignored staging input) |
| host `llama-server` | accepted for `--profile smoke` only, with copied dylibs and notices |

Generated paths are not committed: `build/`, `.venv-build/`,
`transly-engine.spec`, `packaging/build-manifest.json` and `staging/llama/` are
all ignored. The installer copies the generated manifest, it is not a source
file.

The host runtime is located through Homebrew itself (`brew --prefix`,
`brew --prefix <keg>`). Without a Homebrew prefix that matches the host
architecture (`/opt/homebrew` on Apple Silicon, `/usr/local` on Intel) the
build fails with a prerequisite error instead of falling back to the ARM path.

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

The schema in `docs/design/20-desktop-integration.md` §5 allows `13.0` (macOS) or
`10.0.19045` (Windows) and nothing else. `minimum_os` is that schema value; the
audit fails when it is anything else. A host Homebrew llama build on macOS 26
reports `minos 26.0`, so the manifest discloses it separately as
`minimum_os_measured`, `Info.plist` is raised to the measured value, and the
audit notes that this smoke package does not claim the 13.0 floor.

## Verified scope

macOS Apple Silicon is the only platform this ticket has built and audited.
Windows (NSIS) and Intel macOS remain unverified: their code paths are
implemented, but no run on those targets produced evidence here.

## Prerequisites

- CPython 3.12 (`python3.12` on PATH, `uv python find 3.12`, or `--python`)
- network access for the hash-pinned pip install on the first build
- Tauri 2 CLI: `@tauri-apps/cli` in `frontend/` or `cargo install tauri-cli --version '^2'`
- a complete llama runtime (staging/llama or host Homebrew)
- `pnpm` for the frontend `beforeBuildCommand`

Launch an App by its canonical executable path. Tauri deliberately refuses
symlink-based executable discovery on macOS; `/tmp` is a symlink to `/private/tmp`
on this host. Do not disable that check to make a smoke invocation pass.

