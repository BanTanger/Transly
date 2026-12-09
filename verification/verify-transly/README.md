# verify-transly run evidence

Runtime proof for `.cursor/skills/verify-transly`. Nothing under `runs/` or
`cli/` is committed; each `verify.mjs launch` creates `runs/<id>/` and
`verify.mjs stop` snapshots the isolated database into it. Headless
`cli.mjs <scenario>` writes `cli/<run>/`.

**Local directories alone are not review proof.** When verifying a PR or issue,
publish the run with:

```bash
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --pr <n>
# or --issue <n>
```

That script pushes a short-lived evidence-only branch `evidence/<run-id>` and
posts one GitHub comment headed `## verify-transly evidence` (screenshots
embedded via raw.githubusercontent.com, video linked, journey/doctor JSON
linked). `cli.mjs` / `verify.mjs journey` / `verify.mjs publish` accept
`--pr` / `--issue` and call the same helper after the run (PASS and FAIL).

Layout of one window run (`runs/<id>/`):

| file | what it proves |
|---|---|
| `instance.json` | pid, process group, isolated home, db path, loopback LLM port, git head |
| `doctor.json` | the pre-drive health checks, with their verdicts |
| `app.log`, `vite.log` | the app's own `engine_ready` / `job_host_ready` lines and the dev server |
| `provider.json` | the smoke provider profile the launch injected (loopback base URL, no key) |
| `01-home.*` | the home surface the user lands on (AX dump + window screenshot) |
| `02-composer.ax.txt` | the typed source in the real composer |
| `03-document.*` | the result document: title, translated line, 检查器, `已译 n/n` |
| `04-home-list.*` | the finished row after 返回首页 |
| `05-db.json` | the stored `job`, `document` and `translation` rows, read read-only |
| `06-mock-requests.jsonl` | the model calls the app actually made to the loopback boundary |
| `journey.json` | steps, verdicts, git head, sample text, evidence paths |
| `stop.json`, `db/transly.sqlite3` | teardown record and the DB snapshot taken after the app stopped |
| `*.mp4` / `*.webm` | optional screen recordings when the agent captured video |

Layout of one CLI run (`cli/<run>/`):

| file | what it proves |
|---|---|
| `summary.json` | scenario, exit code, PASS/FAIL verdict, git head (written by `cli.mjs`) |
| `provider-profile.json` | the loopback profile passed to `transly-driver` |
| `mock-requests.jsonl` | outbound model calls from the mock boundary |

The app under test runs with `HOME=/tmp/transly-verify-home`, so the operator's
own `~/Library/Application Support/com.transly.app/transly/transly.sqlite3` is
never written. `journey home-text-translation` asserts that too by comparing the
real database's size and mtime before and after.

The screenshots are window-only captures (`screencapture -l`), so they show the
Transly window and not the rest of the desktop. They only exist on a GUI host
with Accessibility granted; headless Linux agents publish CLI evidence instead
and must mark pixel/Windows-overlay claims `verified-unreachable`.
