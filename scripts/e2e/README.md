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
