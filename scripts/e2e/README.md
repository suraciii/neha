# Release smoke

This directory holds the release gate's real-entry browser smoke. It starts the
release `neha` binary with a temporary `NEHA_HOME`, points its first Provider at
an in-process OpenAI-compatible mock, and drives the bundled client with
Playwright:

1. register the Owner on a fresh deployment;
2. show a clear error for a base URL without `/v1`, then connect;
3. create the first Bot and finish a Chat whose model writes `smoke.txt`;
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

`visual.mjs` is the PR 6 visual acceptance matrix. Like the release smoke, it
starts the real `neha serve` binary with a disposable `NEHA_HOME` and an
in-process OpenAI-compatible mock, then drives `ui/dist` through Playwright. It
registers the Owner, connects the mock Provider, creates a Bot, starts a held
Chat Run, and visits the key surfaces in every combination of light/dark and
desktop (`1440x900`) / phone (`390x800`):

| Surface | What it proves |
| --- | --- |
| Chat | ChatHeader identity, Bot avatar, working state, Stop, Composer, and a held Run reply |
| Search | Command Palette opens, queries, highlights matches, and shows the bottom Kbd hints on desktop |
| Settings | Settings opens on its first screen (Preferences pane on desktop, section list on a phone) |
| Vault | Vault renders the flat list with a credential added through the Settings → Vault form |
| Plugins | Plugins DialogShell shows the Discover directory (expanded on desktop, the full-height phone sheet on a phone) |
| Boards | A Board and Task are created; lane layout stays consistent with the Board's own container |
| Docked Thread | The Task Thread docks beside the lanes at 1440px and at the 1340px dock boundary above a 900px window |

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
  --out /data/workspaces/neha-project-context/evidence/2026-12-17-frontend-ui-systematization-pr6
```

Options: `--binary` (`NEHA_VISUAL_BINARY`, fallback `NEHA_SMOKE_BINARY`),
`--ui` (`NEHA_VISUAL_UI`), `--out` (`NEHA_VISUAL_OUT`, required), `--chromium`
(`NEHA_VISUAL_CHROMIUM`, fallback `NEHA_SMOKE_CHROMIUM`), and `--keep` to keep
the disposable `NEHA_HOME` for debugging. The mock only returns text replies;
the tool-call, hover-menu, restart, and backup/restore paths stay in
`smoke.mjs`. The phone surface intentionally hides the Search keyboard-hint
footer below 560px (`SearchDialog.css`); the matrix records that as
`search.footer-visibility` and still checks the result highlight and Kbd nodes.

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

Pull-request CI (`ci.yml`) does not install Playwright or build the release
binary; the unit and static gates cover the same code there. The release
workflow's `linux` job packages the Linux tarball, unpacks that artifact, and
runs this smoke against the unpacked `neha` and `ui/` before `publish`, so a
tag or a `workflow_dispatch` rehearsal on a temporary tag covers the browser
path end to end.
