---
name: verify-transly
description: "Prove or regression-check Transly launcher behaviour. Default is the headless CLI (`transly-driver` scenarios: commands, Job host, pipelines, store, engine) — it opens no window and takes no focus. The real window is opt-in, for pixels, layout and accessibility only."
---

# verify-transly

Two paths. Pick the cheapest one that answers the question, and say which you
used.

| Question | Path |
|---|---|
| Does the command do the right thing? Does the Job reach `succeeded`? Is the row in SQLite? Did the pipeline call the engine? | **Headless CLI** — `scripts/cli.mjs <scenario>` |
| What does the user see? Layout, spacing, focus order, a swipe animation, a screenshot | **Window** — `scripts/verify.mjs launch`, opt-in |

The CLI drives the same `JobHost`, product commands, store and Python engine the
window does, through `tools/driver`. It never starts Tauri, Vite or the
accessibility driver, so it cannot steal the operator's focus. The window proves
only what pixels can; it costs a real window, an Accessibility grant and the
foreground.

**The window is opt-in.** `verify.mjs launch` exits 64 unless
`TRANSLY_VERIFY_GUI=1` is set, and you set that only after the operator agreed
in this conversation to give up the foreground. "I need evidence" is not
agreement; the CLI is the evidence for everything except the picture itself.

Everything below runs from the **repository root** of this checkout (wherever
it is cloned). Do not hard-code a machine-local path such as
`/private/tmp/transly-t21`.

```bash
cd "$(git rev-parse --show-toplevel)"
```

The feature map lives in `features/` (index: `features/README.md`). Its
"Driving it with verify.mjs" sections describe the window path; read the
feature, then decide whether the CLI can answer it first.

## Headless CLI (default)

```bash
node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip
```

That one command:

1. starts `scripts/mock-llm.mjs` on a free loopback port with
   `--translate '【验证】第{n}句译文'`. It is the external model boundary, not
   the app: the `anthropic-messages` adapter accepts a loopback `messages_url`
   on purpose (`crates/runtime/src/llm/cloud.rs`), and the driver's assertions
   need a real translation (no kana, has Han), so the template answers Chinese
   instead of echoing the source;
2. writes the canonical `ProviderProfile` it uses to
   `verification/verify-transly/cli/<run>/provider-profile.json`;
3. runs `cargo run -p transly-driver -- scenario text-roundtrip` against the
   real app assembly, with `TRANSLY_SMOKE_PROVIDER_TOKEN` set to a throwaway
   value (the credential never leaves the process);
4. prints the driver's summary line and exits with its code. The mock's outbound
   requests are in `verification/verify-transly/cli/<run>/mock-requests.jsonl`.

Discover what else the CLI can prove:

```bash
cargo run -p transly-driver -- list
node .cursor/skills/verify-transly/scripts/cli.mjs --no-provider video -- --fixture-url http://127.0.0.1:8765
```

`text-roundtrip` covers the launcher's text Job end to end: idempotent create,
stable Segment ids, translation versions, restart, source edit, manual version,
reorder, version selection, explicit retranslate, keyword screening and an
in-flight cancel. Other scenarios take their own fixtures and are listed with
`transly-driver list`; `--` forwards the rest of the line to the driver
unchanged.

### Additional headless scenarios

Use these scenarios when the question is engine lifecycle, OCR routing, or stored-job recovery:

```bash
node .cursor/skills/verify-transly/scripts/cli.mjs --no-provider engine-lifecycle -- --faults all
node .cursor/skills/verify-transly/scripts/cli.mjs --no-provider ocr -- --fixtures tests/fixtures/visual
node .cursor/skills/verify-transly/scripts/cli.mjs job-recovery -- --faults all
```

`engine-lifecycle` checks the real engine handshake, `release_gpu`, a ready ping, bounded restarts, and shutdown. `ocr` uses a synthetic fixture seam to check stage routing, geometry, and order. A second engine run disables the seam and uses a nonexistent model root. It asserts a classified pause for `comic-text-detector-onnx`. This proves the missing-detector gate, not real manga recognition. `job-recovery` closes and reopens the Job host. It then checks persisted translations and recovery behavior. It does not prove that temporary link inputs survive restart.

During `job-recovery`, the CLI's loopback server holds the cancellation case's reply until `cancel_job` returns. This orders the late-reply check without delaying normal translations. Direct driver runs with an external provider do not control when that provider replies.

After restart, queued web and video link jobs with lost temporary inputs must not run. They require reimport. Verify the recovered state and reimport action separately. A generic Job-host restart does not prove link-restart behavior.


## Window (opt-in)

Only when the question is the picture or the accessibility tree, and the
operator agreed:

```bash
TRANSLY_VERIFY_GUI=1 node .cursor/skills/verify-transly/scripts/verify.mjs launch --fresh
```

Read the rest of this file before driving. It is written for the window path.
Read-only commands (`ax dump`, `texts`, `rect`, `shot`, `db`, `window`) never
raise the window; only actions (`click`, `type-into`, `drag`, `scroll`) take the
foreground, and only after the operator agreed.

`launch --fresh` does this, in order:

1. Reuses the Vite dev server on `http://127.0.0.1:1420` **only when it serves
   this checkout's `frontend/`** (it checks the listener's cwd); otherwise it
   starts `node frontend/node_modules/vite/bin/vite.js --port 1420 --strictPort`
   itself. A server from another checkout is a hard error — this skill never
   stops a server it did not start.
2. Starts `scripts/mock-llm.mjs` on a free loopback port. This is the external
   model boundary, not the app: the app's `anthropic-messages` adapter accepts
   `http://127.0.0.1:<port>` on purpose (`messages_url` in
   `crates/runtime/src/llm/cloud.rs`), and the server answers the strict
   `{"translations":[{"id","text"}]}` JSON the adapter validates.
3. Writes `runs/<id>/provider.json` and starts `cargo tauri dev --no-watch` with:
   - `HOME=/tmp/transly-verify-home` (override: `TRANSLY_VERIFY_HOME`), so the
     app's data root is
     `/tmp/transly-verify-home/Library/Application Support/com.transly.app/transly/`
     and the user's own database is never opened;
   - `RUSTUP_HOME` / `CARGO_HOME` taken from the real HOME (cargo cannot find a
     toolchain under a replaced HOME);
   - `TRANSLY_SMOKE_PROVIDER_PROFILE` / `TRANSLY_SMOKE_PROVIDER_TOKEN`
     (`src-tauri/src/lib.rs`): the app's own fixture seam for a provider profile
     and an in-memory credential, so the run needs no Keychain entry and no real
     key. Without it a fresh database has no provider and every composer submit
     fails with `error.provider_disabled` — that is the product's first-run
     behavior, not a harness bug.

Ready means both: the app log contains `job_host_ready` **and** the pid of
`target/debug/transly-app` is found under the `cargo tauri dev` process. The
command then prints the instance JSON (pid, group pid, data root, db path, mock
port, Vite pid, git head) and writes it to `runs/<id>/instance.json`.

`--fresh` wipes only
`/tmp/transly-verify-home/Library/Application Support/com.transly.app` so the
journey starts from an empty database. It never touches `$HOME`.

Teardown is `verify.mjs stop` (see Cleanup). A short-lived session is fine: the
app stays up between commands, so launch once and drive several journeys.

## Doctor

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs doctor
```

Read-only, and the first thing to run when anything looks wrong. It fails (exit
1) on any of: app pid gone or running another executable; `job_host_ready` or
`engine_ready` missing from the log; data root outside the isolated home; missing
SQLite schema; no `settings` row; port 1420 not serving this checkout; the
loopback LLM not answering `/health`; no Accessibility permission; another
process owning the frontmost window; `target/debug/transly-app` older than the
Rust sources (a stale binary would verify the wrong code). The result is also
written to `runs/<id>/doctor.json`.

## Drive

The harness is `scripts/ax-driver.swift`, compiled once to
`/tmp/transly-verify-ax-driver` (a stable path, so macOS keeps the Accessibility
grant). It is a pid-targeted fork of
`frontend/tests/e2e-runner/ui-driver.swift`: that driver resolves the app by
bundle id, and a `cargo tauri dev` binary has no LaunchServices bundle record, so
with the user's own Transly open it can resolve to the wrong window. This one
takes the pid `launch` recorded and checks the executable path.

Reads (`dump`, `texts`, `buttons`, `rect`, `window`, `value`) work whatever is in
front. Actions (`click`, `clickat`, `type-into`, `focus`, `selectall`) raise that
pid first and refuse with exit 4 unless its window is the frontmost layer-0
window. Two processes can share one bundle id and macOS will not let the second
one take the front: drive when no other Transly instance (and no system dialog
such as SecurityAgent) holds the foreground, or the action is refused by design.

Go through the wrapper; it supplies the pid and adds no state:

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs ax dump        # role | title | description | placeholder | value
node .cursor/skills/verify-transly/scripts/verify.mjs ax texts       # static text values
node .cursor/skills/verify-transly/scripts/verify.mjs ax buttons     # buttons and links
node .cursor/skills/verify-transly/scripts/verify.mjs ax rect 检查器  # geometry of every match
node .cursor/skills/verify-transly/scripts/verify.mjs ax click 返回首页
node .cursor/skills/verify-transly/scripts/verify.mjs ax type-into 要翻译的文本 "今日はいい天気ですね。"
node .cursor/skills/verify-transly/scripts/verify.mjs ax clickat 640 420
node .cursor/skills/verify-transly/scripts/verify.mjs ax window      # "<windowId> x y w h"
node .cursor/skills/verify-transly/scripts/verify.mjs ax raise       # front the target and prove it
node .cursor/skills/verify-transly/scripts/verify.mjs ax scroll 40 1 0    # began, fingers right
node .cursor/skills/verify-transly/scripts/verify.mjs ax scroll 40 2 0    # changed (repeat for travel)
node .cursor/skills/verify-transly/scripts/verify.mjs ax scroll 0 4 0     # ended = release
node .cursor/skills/verify-transly/scripts/verify.mjs ax drag 300 300 900 400   # left-button drag
node .cursor/skills/verify-transly/scripts/verify.mjs shot home      # window-only PNG
node .cursor/skills/verify-transly/scripts/verify.mjs db "SELECT state FROM job;"
```

Rules that keep a run honest:

- Address controls by their accessible name (an `aria-label` or the visible
  text), never by coordinates unless `ax rect` just reported them.
- One action, then the observable state: a click's exit code proves nothing.
- Hidden workspace panels remain in the accessibility tree. Assert the state
  that follows an action (`aria-pressed`, the form that appeared, the row that
  gained a label), not a string that also exists while hidden.
- Read side effects too: `db` (read-only) for jobs, documents, segments,
  translations, settings; the mock log for outbound model calls.

### Two-finger gestures

`ax scroll <dx> <phase> <momentum>` posts one continuous trackpad scroll with
AppKit's `CGScrollPhase` bits: `1` began, `2` changed, `4` ended, `8`
cancelled, `0` none. The Rust bridge forwards those phases to the launcher, so
the WebView sees a real release edge. `dx` is the CGEvent wheel sign: positive
is fingers right (the WebView then sees `deltaX < 0`), the only committing
direction.

Row delete, the exact requirement "holding must not delete":

1. `ax raise`, then `ax hover <x> <y>` over the row (`ax rect <title>` prints
   its screen geometry; the pointer position decides the target).
2. `ax scroll 40 1 0` then several `ax scroll 40 2 0` until the row is over the
   red strip and shows `松手删除`.
3. `shot` mid-gesture. The job list must still contain the row, `hidden_job`
   must have no row for it, and the list count must be unchanged.
4. `ax scroll 0 4 0` to release. The row slides out (300ms), the item collapses
   (240ms), then `hidden_job` gains the job and the list count drops by one.
5. `ax scroll 0 8 0` (cancelled) instead must spring the row back and leave
   `hidden_job` unchanged.

A hold is a began/changed stream with no terminal phase: nothing deletes until
step 4 for up to 1.8s, then the watchdog springs it back. Delete is a soft
delete; assert on the visible count and `hidden_job`, not `count(*) FROM job`.

### Dropping a browser image, link or text

A browser starts a drag with no file path. `transly://drop/stage` reads the
live drag pasteboard and answers one of three: `path` for a promised image
(staged as a temp PNG under the app cache), `url` for a dragged link, `text`
for a dragged selection. The launcher then runs the same creator a picked
file, a pasted link or a typed sentence would, and raises its own window so the
inactive WebView repaints.

This recipe is macOS only: `ax drag` drives the AppKit pasteboard. Windows
publishes a picture as `CFSTR_FILECONTENTS` instead, which
`src-tauri/src/drop_target_win.rs` reads and stages itself, then emits
`transly:drop` with the same payload shape. The unit tests in that module cover
the parsing and staging on the Windows host (`cargo test -p transly-app`); the
drag itself has to be checked on a Windows desktop, because no macOS host can
start an OLE drag.

Prove the image path with a real drag:

1. Serve an image and open it in Safari:
   `python3 -m http.server 8765 --directory /tmp` and
   `open -a Safari http://127.0.0.1:8765/<image>.html`.
2. Put Safari on the left and the app on the right; `ax rect <title>` and
   `ax window` give the geometry. Activate Safari (`osascript -e 'tell
   application "Safari" to activate'`); the source must be frontmost.
3. `ax drag <image point> <app point>`.
4. Assert a new `屏幕` task appears and `文件类型不支持` does not. The temp PNG
   is under `<data root>/../Caches/com.transly.app/drops/` and disappears after
   two minutes.
5. A following `MODEL_UNAVAILABLE` error is the OCR model install gate, not a
   drop rejection. Install a model or report the gate; do not count it as a
   drop failure.

A dragged link or text follows the same steps. Assert a `链接`/`视频` Job for a
link and a `文本` Job for a dragged sentence, that the composer error row stays
hidden, and that `osascript -e 'tell application "System Events" to get name of
first process whose frontmost is true'` prints `transly-app` after the drop.

`ax drag` is not ownership-guarded because the drag starts in another app.

### Vision OCR validation

The screen/image Job normally runs the local OCR adapter and pauses on missing
weights. For a validation run without downloading them, launch the app binary
with a cloud provider profile and:

```bash
TRANSLY_VISION_OCR=1 /Applications/Transly.app/Contents/MacOS/transly-app
```

The worker sends the page image to the profile's vision model (or its translate
model when no vision model is set), writes the same `ocr-<job>.json`, and the
real segmentation, translation and persistence follow. The translation stage
budgets its reply from the batch size, so a page with two dozen blocks does not
need a raised profile `max_tokens`. The local adapter stays the default; the env
is the explicit operator test seam and sends the image to the configured
provider. A request rejection, empty reply or provider without image input still
fails the Job with a classified OCR error.

### Credentials for validation runs

A dev or smoke build is re-signed on every rebuild, which revokes the Keychain
item's access, so retyping the BYOK key per run is the wrong workflow. Every
target outside macOS has no credential backend at all. The app therefore puts an
operator config file in front of the OS store.

The app reads the first candidate that exists:

1. the path in `TRANSLY_CONFIG`;
2. `<cwd>/.env`;
3. the nearest checkout `.env` above `<cwd>` (walks up to the directory holding
   `.git`);
4. `<data root>/config.env` and `<data root>/.env`
   (`~/Library/Application Support/com.transly.app/transly/`) — the only form
   that also works when the packaged app is opened from Finder.

Only `TRANSLY_*` names are applied, and a value already in the process
environment wins over the file. Put the credentials in the file and launch
without exporting anything:

```bash
# /path/to/checkout/.env  (gitignored)
TRANSLY_PROVIDER_API_KEY=sk-...   # the cloud translation key
TRANSLY_UPDATE_TOKEN=ghp_...      # optional: the release-feed read token
TRANSLY_VISION_OCR=1              # optional: the same seam enables the vision run
```

```bash
/Applications/Transly.app/Contents/MacOS/transly-app
```

Resolution order for a credential is the file, then the process environment,
then the OS store. Where the OS store has no backend (any non-macOS build) a
save from the app writes the same name back to the file, so 保存 or 测试连接 never
report the store as unavailable. `TRANSLY_PROVIDER_API_KEY` is also applied to the
run as the in-memory provider credential, so the provider section's 测试连接 reports
`has_secret: true` without any store. That credential is global to the run: it is
sent for whichever cloud profile the Job selects, so a file with one provider's
key still points at that provider's profile.

The app logs `env_file loaded keys=N` on load (count only; the diagnostics contract forbids paths and values).
The explicit environment form still works and overrides the file:

```bash
TRANSLY_PROVIDER_API_KEY="$TOKENHUB_API_KEY" \
  /Applications/Transly.app/Contents/MacOS/transly-app
```

One journey is scripted end to end:

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs journey home-text-translation
```

It runs `doctor`, types `今日はいい天気ですね。明日は図書館へ行きます。` into the
real composer, presses `开始翻译`, waits for the document view, checks the title,
the `【验证】` translation, `检查器` and `已译 1/1`, returns home, checks the
`已成功` row, then reads the `job`/`document`/`translation` rows and the mock log,
and finally asserts the user's real database was not modified. Every step's
PASS/FAIL, with evidence paths, lands in `runs/<id>/journey.json`; any failing
step exits 1.

## Evidence

Evidence lives in `verification/verify-transly/runs/<id>/` (git-ignored; the
directory's README explains the layout). A run leaves:

- `instance.json`, `doctor.json`, `app.log`, `vite.log`, `provider.json`;
- `01-home.ax.txt`, `01-home.png` — the surface the user lands on;
- `02-composer.ax.txt` — the typed source in the composer;
- `03-document.ax.txt`, `03-document.png` — the result view, with title,
  translation, 检查器 and status;
- `04-home-list.ax.txt`, `04-home-list.png` — the finished row after 返回首页;
- `05-db.json` — the stored `job`, `document` and `translation` rows;
- `06-mock-requests.jsonl` — the outbound model calls the app actually made;
- `journey.json` — steps, verdicts, git head, sample text;
- `stop.json` and `db/transly.sqlite3` — the teardown record and a DB snapshot.

### Publish to GitHub (mandatory for PR/issue proof)

Local run directories are git-ignored. **They are not reviewable proof.** When
this agent is verifying work for a pull request or an issue, posting the run
with `scripts/post-evidence.mjs` is **mandatory** before claiming verified —
on PASS and on FAIL. Other models must be able to open the screenshots (and
video when captured) from the GitHub comment without access to this machine.

```bash
# After a window journey (or any run directory):
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --pr <n>
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --issue <n>

# Wired into the harness (posts after the run, success or failure):
node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip --pr <n>
TRANSLY_VERIFY_GUI=1 node .cursor/skills/verify-transly/scripts/verify.mjs journey home-text-translation --pr <n>
node .cursor/skills/verify-transly/scripts/verify.mjs publish --run <id> --pr <n>

# Preview the comment without posting:
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --pr <n> --dry-run
```

`post-evidence.mjs` pushes a short-lived evidence-only branch `evidence/<run-id>`
(raw.githubusercontent.com links for PNG/video) and posts **one** structured
comment headed `## verify-transly evidence` via `gh pr comment` / `gh issue
comment`. A publish failure exits non-zero — never skip it silently.

Proof standards: exercise the real user path (type into the window, press the
control, read the rendered result); capture the action and the resulting state;
confirm the stored value with a second, read-only view; only mock the external
model boundary — never the app's own IPC, job host or store; when a PR/issue
is in scope, the GitHub comment is part of the proof, not an optional extra.

## Cleanup

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs stop            # keep the isolated data
node .cursor/skills/verify-transly/scripts/verify.mjs stop --purge-data
```

`stop` kills exactly what the run recorded: the process group led by
`cargo tauri dev` (which owns the app), the loopback LLM, and Vite only if this
run started it. It never uses `pkill transly-app` or `quit app "Transly"` —
the user's own instance and its jobs must survive. It then snapshots the
isolated DB into the run directory; evidence is never deleted. `--purge-data`
removes the isolated app-support directory, and only after checking it lives
under `TRANSLY_VERIFY_HOME`.

Run `stop` after every failed attempt as well, so a broken run does not strand a
mock server, a Vite process or a half-built window.

## Helpers

| path | invocation | what it is |
|---|---|---|
| `scripts/cli.mjs` | `node .cursor/skills/verify-transly/scripts/cli.mjs <scenario> [--pr\|--issue <n>]` | headless driver run: mock + profile + `transly-driver`, no window, no focus; optional GitHub publish |
| `scripts/verify.mjs` | `node .cursor/skills/verify-transly/scripts/verify.mjs <command>` | launch, doctor, journey, ax wrapper, `window <title>`, screenshot, db query, status, stop, `publish` |
| `scripts/post-evidence.mjs` | `node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id\|path> --pr\|--issue <n>` | upload run media to `evidence/<run-id>` and post the review comment; exits non-zero on publish failure |
| `scripts/ax-driver.swift` | compiled by `verify.mjs` to `/tmp/transly-verify-ax-driver` | pid-targeted accessibility driver (dump/click/type/window) |
| `scripts/mock-llm.mjs` | `node scripts/mock-llm.mjs --port <p> --log <file> [--translate '<template>']` | loopback `anthropic-messages` stand-in; answers `【验证】<source>`, or the template with `{n}` |

## Refusals and limits

- Two Transly processes can share the bundle id. If the user's instance is open,
  every click and keystroke is ownership-checked; a foreign frontmost window is a
  hard refusal, not a silent mis-drive.
- If `cargo tauri dev` cannot compile the current working tree, the launch fails
  with the compiler tail (the tree of this branch is sometimes mid-edit). That is
  a finding, not a reason to drive the stale binary; rebuild until
  `cargo build --bin transly-app` passes and rerun `launch --fresh`.
- macOS Accessibility must be granted to the process that runs `verify.mjs`. The
  driver reports `accessibility permission is not granted` (exit 3) instead of
  pretending to click.
- A system dialog (SecurityAgent, a permission prompt) is a layer-1000 window and
  keeps every other app from taking the front; actions stay refused until it is
  dismissed by a person.
- The data root follows the checkout's `identifier`, read from
  `src-tauri/tauri.conf.json`. A throwaway copy that changes the identifier for
  activation isolation also moves the isolated database; `instance.json` records
  both, and the real-root check always reads the product identifier
  `com.transly.app`.
- A `click` whose element sits outside the target window is refused (exit 5):
  the point would land on whatever is behind the window. Scroll the control into
  view, or record it as unreachable.
- **Do not claim verified for a PR or issue from a local-only run.** If
  `post-evidence.mjs` was not run (or `--pr`/`--issue` was omitted), the work is
  unverified for review even when `journey.json` says PASS. Publish failures are
  hard failures.
- **Do not pretend the headless CLI covers pixel or Windows overlay bugs.** CLI
  scenarios prove Job/store/engine behaviour only. See
  `features/README.md` → *verified-unreachable* for what still cannot be proven
  today and the concrete recipe that would prove each item when the
  prerequisite exists.
- The `Preferences` window is a second window of this pid and has its own skill
  (`.omp/skills/verify-transly-settings/`); aim at it with
  `verify.mjs window Preferences`. That skill must also publish with
  `post-evidence.mjs` when the settings work is for a PR/issue.
