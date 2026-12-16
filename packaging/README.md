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

# T29 release: nested signing + zip round-trip, then the full audit and freeze.
python3 scripts/package-desktop.py --target aarch64-apple-darwin --profile release
.venv-build/bin/python scripts/audit-package.py \
  --package target/release/bundle/macos/Transly.app \
  --artifact artifacts/Transly-A.zip \
  --artifact-manifest artifacts/package-manifest-A.json \
  --checks all --variant A \
  --freeze verification/packaging/frozen-packages.json \
  --evidence .audit/t29/aarch64-apple-darwin-A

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

## Release profile and the `all` gate

`--profile release` builds the same onedir sidecar and Tauri app as smoke, then
adds the signed zip (`artifacts/Transly-A.zip`) and the external
`artifacts/package-manifest-A.json` that the "About → check local package" surface
reads. It performs no certificate signing, notarization, upload or publish.

Each native job runs `scripts/audit-package.py` on the checked-out tag with
`--expect-commit` set to `git rev-parse HEAD`. Both jobs require `resources`,
`handshake`, `exit`, `clean-install`, `pdf`, and `compatibility`. Windows audits
`build/desktop-resources` and checks the versioned NSIS installer's digest. It
does not run the installer. macOS audits the signed `Transly.app` and uses
`zip-roundtrip` to verify the archived app.

After its audit passes, each job transfers its files through an Actions artifact.
Only `publish` creates the GitHub release draft or uploads release assets. It
requires both jobs to succeed and verifies both checksum files after download.
If either audit fails, the workflow uploads nothing to GitHub Releases.

For `pdf` or `all`, run the auditor with `.venv-build/bin/python` on macOS or
`.venv-build\Scripts\python.exe` on Windows. The auditor uses the hash-pinned
`pypdf` reader to reopen each export and check the translated text on its only
page. The frozen engine still runs with an empty `PATH` and no build environment.

`--checks all` runs every per-package check. `nsis-peruser` is config-only (it
reads `tauri.windows.conf.json`, not a built installer), so it runs on every
host; a non-Windows host verifies the config and records the NSIS runtime itself
as NOT VERIFIED. `overwrite-survival` is a separate cross-package A→B audit and
is not part of `all`.

| Check | What it proves |
|---|---|
| `resources` | onedir layout, manifest, llama runtime closure, forbidden artifacts |
| `handshake` | `engine.hello`/`engine.ping` with an empty PATH and no system Python |
| `exit` | bounded `engine.shutdown` and the 3s stdin-EOF exit, no owned process |
| `signing` | every Mach-O verifies, no Hardened Runtime marker, stable DR |
| `zip-roundtrip` | the signed `.app` zip expands to the same build (manifest digest, build id, source commit, DR) and still verifies |
| `nsis-peruser` | config-only: NSIS `currentUser` and unsigned (runtime NOT VERIFIED off Windows) |
| `notices-sbom` | no undeclared GPL / nonfree FFmpeg / weights / updater; writes an SBOM with each component bound to its exact license file path + digest |
| `compatibility` | the external manifest agrees with the build manifest, its `manifest_digest` and the artifact hash |
| `clean-install` | a clean copy launches without the dev tree and exits with no residue (macOS) / a clean onedir handshakes with no Python (Windows) |
| `pdf` | The frozen engine renders and exports the text-layer and scanned PDFs in `engine/tests/pdf/fixtures` without warnings. Only OCR and translation use `--test-fixtures`. The auditor reopens both exports. |
| `overwrite-survival` | seed-then-overwrite: A install + Settings/glossary/history/Assets markers survive a B overwrite, roots stay separate (`--overwrite-with`) |

`--freeze` requires the full `all` gate and a real `--artifact`/`artifact_sha256`
before it writes `verification/packaging/frozen-packages.json` under
`<platform>-<arch>`. A partial `--checks` or a missing artifact is refused, so a
frozen record always carries an artifact path and hash. Freezing a package
invalidates any earlier T28 permission/privacy evidence for the same platform:
T28/T30 consume only this manifest, never a rebuild or a development launch.

Validate the frozen manifest before trusting it:

```bash
python3 scripts/audit-package.py --validate-frozen verification/packaging/frozen-packages.json
```

Every frozen platform must carry both the `A` and `B` variants, and each
artifact must exist and hash to its recorded SHA-256. A dropped or emptied
`variants` object, a single-variant freeze, or a missing/hand-edited hash fails
the validator (exit non-zero).

## Inputs

| Input | Rule |
|---|---|
| `engine/entry.py` | frozen with `--onedir --console --contents-directory _internal` |
| `engine/requirements-build.lock` | CPython 3.12, every artifact hash-pinned. Include the full `pdf` extra and its dependencies because the build uses `pip --no-deps`. |
| `frontend/dist` | built by the Tauri `beforeBuildCommand`; never cleared by staging |
| `build/desktop-resources/` | the only staging output, recreated per build |
| `staging/llama/<backend>/` | preferred validated llama runtime (git-ignored staging input) |
| host `llama-server` | accepted on macOS (smoke and release), with copied dylibs and notices; the manifest discloses `minimum_os_measured` so a Homebrew build never claims the macOS 13 floor |

Run `engine/.venv/bin/python scripts/check-dependencies.py` with the engine test
environment. It checks the build lock's SHA-256 pins and version ranges against
the base dependencies, the full `pdf` extra, and the packaged OCR and ASR runtimes.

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

Tauri copies each resource by content, so it turns PyInstaller's dylib symlinks
into full copies: the same `libonnxruntime.dylib` (29 MB) shipped twice in the
0.1.17 macOS package, ~45 MB per build. `restore_resource_symlinks` re-links the
copied entries before signing. Weigh the package on the built `.app`, never on
`build/desktop-resources/`: the staged tree keeps the links, so it understates
what the copy adds.

`audit-package.py --checks resources` then holds the result to
`check_bundle_weight`: resources under 200 MiB, no browser-automation driver, and
no file packaged twice. Raising the ceiling is a code change with a reason, not
a silent drift.

## Signing and profiles

`--profile smoke` and `--profile release` on macOS both perform ad-hoc signing
(`codesign --sign -`) with Hardened Runtime disabled; Windows packages are
unsigned. There is no Developer ID, notarization, updater plugin or updater
artifact. `release` additionally produces the signed zip and the artifact
manifest, but no environment token enables certificate signing or publishing.

## macOS minimum OS

The schema in `docs/design/20-desktop-integration.md` §5 allows `13.0` (macOS) or
`10.0.19045` (Windows) and nothing else. `minimum_os` is that schema value; the
audit fails when it is anything else. A host Homebrew llama build on macOS 26
reports `minos 26.0`, so the manifest discloses it separately as
`minimum_os_measured`, `Info.plist` is raised to the measured value, and the
audit notes that this package does not claim the 13.0 floor.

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

