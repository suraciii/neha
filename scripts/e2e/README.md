# Release smoke

This directory holds the release gate's real-entry browser smoke. It starts the
release `neha` binary with a temporary `NEHA_HOME`, points its first Provider at
an in-process OpenAI-compatible mock, and drives the bundled client with
Playwright:

1. register the Owner on a fresh deployment;
2. show a clear error for a base URL without `/v1`, then connect;
3. create a Bot, check that the phone's Primary Bot and its menu have separate targets, and send a full-width draft to the new Bot to write `smoke.txt`;
4. reveal Copy on hover, then on a narrow screen open the menu beside the reply, read its Run summary, and return to Chat;
5. restart `neha serve` and assert the Chat survived;
6. run `neha deployment backup`, `verify`, and `restore`, then sign in again and
   assert the restored Chat.

The mock lives in `smoke.mjs`; no external model, network, or account is used.

## Run it

```bash
pnpm --dir scripts/e2e install --frozen-lockfile
pnpm --dir scripts/e2e exec playwright install chromium
NEHA_SMOKE_BINARY=target/release/neha NEHA_SMOKE_UI=ui/dist \
  node scripts/e2e/smoke.mjs
```

`--server-only` runs the same binary and HTTP API without a browser: Owner
setup, bundled-UI serving, and deployment backup/verify/restore. It is the
fallback for a machine without Playwright browsers and the quick local check.

`NEHA_SMOKE_CHROMIUM` points Playwright at an already installed Chromium when
the managed download is unavailable.

## Visual acceptance matrix

`visual.mjs` is the visual acceptance matrix. Like the release smoke, it
starts the real `neha serve` binary with a disposable `NEHA_HOME` and an
in-process OpenAI-compatible mock, then drives `ui/dist` through Playwright. It
visits the uninitialized Setup page, registers the Owner, captures the Login
page without a session, connects the mock Provider, creates a Bot, starts a
held Chat Run, and visits the key signed-in surfaces in every combination of
light/dark and desktop (`1440x900`) / phone (`390x800`):

| Surface | What it proves |
| --- | --- |
| Setup | The first-run Setup card (identifier, password, submit) on the uninitialized server, with no document overflow, in both themes at `1440x900` |
| Login | The unauthenticated Login card (`/login`) after the Owner exists, with no document overflow, in both themes at `1440x900` |
| Chat | ChatHeader identity, Bot avatar, working state, Stop, Composer, and a held Run reply |
| Search | Command Palette opens, queries, highlights matches, and shows the bottom Kbd hints on desktop |
| Settings | Settings opens on its first screen (Preferences pane on desktop, section list on a phone) |
| Settings · Models | The Models pane shows its title, default Model card, connected Provider, and an expanded model row; a deployment credit Meter, when present, is checked for its spent-of-grant reading and remaining label |
| Settings · Account | Connect phone opens as an in-place Account subview with the QR and a single `role="dialog"`; Back returns to the Account pane without a second dialog |
| Vault | Vault renders the flat list with a credential added through the Settings → Vault form |
| Plugins | Plugins DialogShell shows the Discover directory (expanded on desktop, the full-height phone sheet on a phone); the root has no back key and exactly one close key |
| Boards | A Board and Task are created; lane layout stays consistent with the Board's own container; the phone Filter button's icon is centered in its 40px round button |
| Docked Thread | The Task Thread docks beside the lanes at 1440px and at the `1280x900` dock boundary, and releases the dock again at 1279px |

The Setup and Login pair brackets the Owner bootstrap: the one-time Setup URL
only exists before the Owner registers, and Login is captured immediately
afterwards in a fresh cookie-less context. Both use the same disposable
`NEHA_HOME`, which is removed when the run ends, so repeating the run never
reuses state.

The visual harness starts `neha serve` with `--domain visual.example.com` so
the deployment can name a public external origin and the Account pane's
Connect phone entry exists (`config.connect_enabled`); the browser still visits
the loopback Local origin, and the pairing QR is drawn client-side. The
`settings-models` surface checks the credit Meter only when the deployment
reports a credit balance, because a fresh Local solo Space has no hosted
deployment credit.

Every screenshot records checks in `proof.json`: no `pageerror`, no document
horizontal overflow, each key container inside the viewport and not wider than
itself, the expected theme (`data-theme` and `color-scheme`), the exact viewport,
and the surface's key elements and text. Screenshots, `proof.json`, and
`run.log` are written under `--out`, which must be outside the repository; the
script refuses a path inside the checkout. The script is repeatable: each run
uses a new temporary `NEHA_HOME` and loopback port, cleans its processes and
temporary directory, and rewrites the evidence directory's `screenshots/`.

```bash
pnpm --dir ui run build
node scripts/e2e/visual.mjs \
  --binary /data/repos/neha/target/debug/neha \
  --ui ui/dist \
  --out /data/workspaces/neha-project-context/evidence/<run-dir>
```

Options: `--binary` (`NEHA_VISUAL_BINARY`, fallback `NEHA_SMOKE_BINARY`),
`--ui` (`NEHA_VISUAL_UI`), `--out` (`NEHA_VISUAL_OUT`, required), `--chromium`
(`NEHA_VISUAL_CHROMIUM`, fallback `NEHA_SMOKE_CHROMIUM`), and `--keep` to keep
the disposable `NEHA_HOME` for debugging. The mock only returns text replies;
the tool-call, hover-menu, restart, and backup/restore paths stay in
`smoke.mjs`. The phone surface intentionally hides the Search keyboard-hint
footer below 560px (`SearchDialog.css`); the matrix records that as
`search.footer-visibility` and still checks the result highlight and Kbd nodes.

## Board lanes layout, scroll, and focus gate

`board-lanes.mjs` is the lightweight PR gate for the stacked Board reader. It
builds the real `BoardView` and `AllTasksView` with a deterministic in-memory
`commands.command` fixture, then drives them in headless Chromium. No `neha`
binary, database, model, account, or external network is used. Unknown commands
are recorded and fail the gate so a future page read cannot silently render an
empty fixture.

```bash
just ui-browser-check
# Or choose one combination/view and keep evidence outside the repository:
node scripts/e2e/board-lanes.mjs \
  --combo 320-zh-light-reduce --view board --scenario mixed \
  --out /data/workspaces/neha-project-context/evidence/<run-dir>
```

The matrix covers `320x720`, `390x844`, and `1440x900` across English/Chinese,
light/dark, and reduced/default motion, plus exact 879px/880px lane-content
boundaries. Both real page views run the mixed fixture; the first stacked
combination also checks a single static group, canceled-only auto-expansion, and
a filtered empty state. Assertions cover sticky-bar frame geometry, wheel and
native smooth-scroll jumps, long canceled lists, menu/focus return, compact-row
inset focus rings, wide four-column state, overflow, page errors, and unknown
commands.

`--combo`, `--view`, `--scenario`, `--workers`, and `--fail-fast` keep local
iterations small. Two contexts run concurrently by default; use `--workers 1`
for a serial diagnostic pass.
`--baseline` overlays `BoardLanes` from `NEHA_BROWSER_GATE_BASELINE_REF`
(default `HEAD`) without changing production files; the proof records the
resolved commit. After this branch is committed or merged, set it to the
pre-PR2 base (for example `715a88eab`) to reproduce the expected-red DOM and
geometry failures. Evidence defaults to an OS temporary directory and `--out`
refuses repository paths.

## Computer Use screen/MCP smoke

`smoke-screen.mjs` is the offline, container-free smoke for the Computer Use
control plane and the local Computer MCP host:

```bash
NEHA_SMOKE_BINARY=target/release-fast/neha NEHA_SMOKE_UI=ui/dist \
  node scripts/e2e/smoke-screen.mjs
```

It checks a loopback fixture page, Owner setup against the real `neha serve`
binary, `/api/host/config`, and the bundled UI, then runs
`neha computer mcp add|list|test` against a generated loopback stdio echo
server in a disposable `NEHA_COMPUTER_HOME`. A Hosted worker's screen frames,
noVNC takeover, browser tools, and frame dedup need a Hosted Deployment with
the Docker worker harness; this script records that path as `SKIPPED` with its
prerequisite instead of claiming it ran (`--require-hosted` turns the skip into
a failure).

## Where it runs

The release smoke still runs only in the release workflow: pull-request CI
does not build the release binary for it. The Board lanes gate is different:
the **UI checks** job installs Playwright Chromium and runs
`just ui-browser-check`, preserving its `proof.json` and screenshots in the
`verification-ui` artifact. The release workflow's `linux` job packages the
Linux tarball, unpacks that artifact, and runs the release smoke against the
unpacked `neha` and `ui/` before `publish`.
