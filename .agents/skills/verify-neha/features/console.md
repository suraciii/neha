# Console

## Sub-features

- `console-entry`: A Hosted Deployment's Control Plane surface. Single-origin Hosted opens its default Space view at `/` and reaches the Console from the Space Account menu; multi-Space Hosted opens `/console/spaces` at the root domain.
- `your-spaces`: **Your Spaces** (`/console/spaces`) lists the Account's Spaces with **Open** and **Space settings**, **Create Space** while the quota has room, **Leave Space** for a non-owner Member, and **Delete Space** for an owner.
- `console-invitations`: **Invitations** (`/console/invitations`) joins a Space from a pasted invitation link; the received-invitation inbox is not implemented yet and shows an empty state.
- `account-security`: **Account & security** (`/console/account`) owns email, password, passkeys, external sign-in, Authenticator, Sessions, and device connections on Hosted; Local keeps the same panel inline in Settings → Personal.
- `administration`: **Administration** (`/console/admin` and `/console/admin/<tab>`) is visible only to an Operator; every other Account gets **Operator access required** at the direct address, and the Control Plane still authorizes each administrative request.
- `legacy-paths`: `/admin*`, `/account`, and `/your-spaces` replace their address with the Console page while keeping the query and fragment; they are not user entry points.

## How to get to it (user POV)

- **Local**: no Console. `/` opens the Local Space view, and `/console*`, `/admin*`, `/account`, and `/your-spaces` load the Space shell, which rewrites the address to `/`. The Account menu shows **Settings** and **Sign out**; Settings → Personal → **Account & security** holds the account panel inline.
- **Single-origin Hosted** (Standalone or Cluster with one Space): `/` opens the default Space view. Its Account menu lists **Account & security** (`/console/account`), **Your Spaces** (`/console/spaces`), **Invitations** when the Console offers it (`/console/invitations`), and **Administration** for an Operator (`/console/admin`). A bare `/console` opens `/console/account`, and the Console keeps **Back to <Space name>**. Space Settings links to **Account & security** in the Console instead of repeating the forms.
- **Multi-Space Hosted**: the root domain opens `/console/spaces`. The Console navigation lists those same sections; a Space card's **Open** enters the Space view and **Space settings** opens that Space's settings.
- **Non-Operator**: no Administration link appears, and `/console/admin` renders **Operator access required**. Hiding a section is presentation only; the Control Plane refuses the administrative request as well.
- **EN and ZH observation points** at 1440px and 390px:
  - Navigation labels are Console / Your Spaces / Invitations / Account & security / Administration in EN and 控制台 / 你的 Space / 邀请 / 账号与安全 / 部署管理 in ZH.
  - At 1440px the section content sits beside a left navigation column; at 390px navigation becomes a top row, and no Console page scrolls horizontally.
  - The active section stays marked in both viewports, and changing language keeps the current URL and the same section content.
  - Local shows no Console navigation or Console link in either viewport or language; **Account & security** stays inside Settings.
  - A Space card keeps **Open** visible at both viewports; lifecycle actions stay in the card's overflow menu.

## Driving it with control-neha

The Local baseline runs today:

```bash
STATE=/tmp/neha-verify-state.json
EVIDENCE=/tmp/neha-verify-console

node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"
node .agents/skills/verify-neha/control-neha.mjs smoke --state "$STATE" --evidence-dir "$EVIDENCE" --server-only

# Local has no Console: the Control Plane advertises none, and every Console or
# legacy path serves the Space shell rather than console.html.
ORIGIN=$(node -p 'require(process.argv[1]).origin' "$STATE")
curl -fsS "$ORIGIN/api/host/config" | node -e 'let raw="";process.stdin.on("data",(chunk)=>raw+=chunk).on("end",()=>{const config=JSON.parse(raw);if(config.deployment_mode!=="local"||config.console!=null){console.error("Local must not advertise a Console");process.exit(1)}})'
for path in /console /console/spaces /console/invitations /console/account /console/admin /admin /account /your-spaces; do
  curl -fsS "$ORIGIN$path" | grep -q 'name="neha-client" content="space"' || { echo "Local $path did not serve the Space shell"; exit 1; }
done

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Observed success: `proof.json` reports `checks.hostConfig.deploymentMode === "local"`, the config probe exits 0, and every path in the loop serves the Space shell marker.

Hosted walkthrough. `launch --hosted` starts a Standalone Deployment on `localhost` and, unless `NEHA_DATABASE_URL` is set, a disposable PostgreSQL container (Docker required); `setup-owner --username` sends the email a Hosted Account signs in with:

```bash
STATE=/tmp/neha-verify-hosted.json
EVIDENCE=/tmp/neha-verify-console-hosted
BIN=.agents/skills/verify-neha/control-neha.mjs

node "$BIN" launch --state "$STATE" --hosted single --port 7337
node "$BIN" setup-owner --state "$STATE" --username owner@example.test
ORIGIN=http://localhost:7337
COOKIE=$(node -p 'require(process.argv[1]).owner.cookie' "$STATE")

# A single-origin Hosted Console opens on Account, offers link joining to no
# one, and carries Administration for the Operator that setup created.
curl -fsS -H "Cookie: $COOKIE" "$ORIGIN/api/host/config" | node -e '
  let raw = "";
  process.stdin.on("data", (chunk) => (raw += chunk)).on("end", () => {
    const config = JSON.parse(raw);
    const ok =
      config.deployment_mode === "standalone" &&
      config.console?.default_section === "account" &&
      config.console.spaces.can_create === false &&
      config.console.invitations.can_join_by_link === false &&
      config.console.administration != null;
    if (!ok) { console.error("unexpected single-origin Console capabilities"); process.exit(1); }
  });
'
for path in /console /console/spaces /console/account /console/admin /admin /account /your-spaces; do
  curl -fsS "$ORIGIN$path" | grep -q 'class="console-page"' || { echo "$path did not serve the Console shell"; exit 1; }
done
# The Space keeps its own pages: /settings* is the Space shell, not the Console.
curl -fsS "$ORIGIN/settings/general" | grep -q 'name="neha-client" content="space"' || { echo "/settings left the Space"; exit 1; }
node "$BIN" teardown --state "$STATE"
```

Multi-Space walkthrough:

```bash
STATE=/tmp/neha-verify-multi.json
node "$BIN" launch --state "$STATE" --hosted multi --port 7338
node "$BIN" setup-owner --state "$STATE" --username owner@example.test
node "$BIN" create-space --state "$STATE" --name Work --address work
ROOT=http://localhost:7338
SPACE=http://work.localhost:7338
```

The browser run then proves what HTTP cannot: open `$ROOT/`, confirm the address becomes `/console/spaces`; open `$ROOT/console/account` and sign in as the Owner; open the Space at `$SPACE`, and in its Account menu choose **Account & security** (`$ROOT/console/account`), **Your Spaces** (`$ROOT/console/spaces`), and for an Operator **Administration** (`$ROOT/console/admin`). In the Console, the **Work** card's **Space settings** must land on `$SPACE/settings/general`, and the phone's system Back must return to the Space's Chat root. A second Account without an Operator role sees no Administration link, and `$ROOT/console/admin` renders **Operator access required**.

Assert the contract directly too:

- Single-origin Hosted `/api/host/config` returns `console.default_section === "account"`, `console.spaces.can_create === false`, and `console.invitations.can_join_by_link === false`.
- Multi-Space Hosted root `/api/host/config` returns `console.default_section === "spaces"`, `console.spaces.can_create === true`, and `console.administration` only when the caller is an Operator.
- `POST $ROOT/api/host/spaces/<id>/enter` with `{"destination":"settings"}` answers a URL that ends in `/settings/general` on single-origin and carries exactly one extra `to=settings` parameter on the Space's `__auth` handoff.

Pair the live run with UI and Rust contract checks:

```bash
pnpm --dir ui exec vitest run src/pages/console/ui/ConsoleApp.test.tsx src/pages/console/ui/ConsoleApp.deployment.test.tsx
cargo nextest run --locked --all-features -p neha-host console
cargo nextest run --locked --all-features -p neha routing
```

## Gotchas

- Local serves `index.html` for `/console*`, `/console.html`, and `/host.html` by design, so an HTTP 200 proves nothing. Assert the `neha-client="space"` marker and the missing `console` capability in `/api/host/config`; the Space client normalizes those addresses back to `/`.
- `control-neha.mjs` refuses state, homes, and evidence paths inside the repository; keep them under `/tmp/`.
- The Space service worker must treat `/console` and `/console/*` as server-owned; a Console page restored from a Space shell cache is a bug, not a passing offline check.
- `/console` and `/` become a section only after `/api/host/config` answers; the requested section is canonicalized before authentication finishes so a sign-in round trip returns to it.
- Received Space invitations show only the empty state in this PR; do not report an inbox pass until the direct-invitation PR lands.
- Legacy redirects must preserve `?oauth_pending=` and `#` fragments, including the external sign-in callback that used to return to `/account`.
- Browser mode requires `pnpm --dir scripts/e2e install --frozen-lockfile`; missing Playwright exits non-zero rather than degrading to `--server-only`.
