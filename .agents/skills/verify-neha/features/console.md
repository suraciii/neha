# Console

## Sub-features

- `console-entry`: A Hosted Deployment's Control Plane surface. Single-origin Hosted opens its default Space view at `/` and reaches the Console from the Space Account menu; multi-Space Hosted opens `/console/spaces` at the root domain.
- `your-spaces`: **Your Spaces** (`/console/spaces`) lists the Account's Spaces with **Open** and **Space settings**, **Create Space** while the quota has room, **Leave Space** for a non-owner Member, and **Delete Space** for an owner.
- `console-invitations`: **Invitations** (`/console/invitations`) lists **Received invitations** with Space name, inviter, Member role, expiry, **Accept**, and **Decline** on a Hosted Deployment that sends email or offers external sign-in; on a multi-Space Deployment it also joins a Space from a pasted invitation link. Console navigation and the Space Account menu show the pending count, and an unverified Account is asked to verify its email before received invitations appear. A Hosted Deployment without email delivery or external sign-in offers link invitations only and shows no received-invitation inbox or verification prompt.
- `account-security`: **Account & security** (`/console/account`) owns email, password, passkeys, external sign-in, Authenticator, Sessions, and device connections on Hosted; Local keeps the same panel inline under **Settings → Account & security**, titled **Devices & security** in a personal Local Space. Its **Sessions** group is the shared `AccountSection` group: **Current session** leads with its status and sign-in time and no row menu, **Other sessions** shows the total with three rows shown and **Show more ({count})** for the rest, identically named clients are numbered in sign-in order, and each other row's menu shows its sign-in time and signs out only that session (its id) with no second confirmation. **Sign out other sessions** appears below the list only when a current session and more than one other session exist; its confirmation names the count and keeps the current session. **Sign out this client** and **Sign out everywhere** are separate footer actions; a Space subdomain sends **Sign out everywhere** to the root Account page. A failed list read shows **Sessions could not be read.** with **Try again** and never renders an empty list or an invented current row.
- `administration`: **Administration** (`/console/admin` and `/console/admin/<tab>`) is visible only to an Operator; every other Account gets **Operator access required** at the direct address, and the Control Plane still authorizes each administrative request. **Models** includes **Deployment Web search** (`AdminWebSearchSection`): backend Automatic / DeepSeek Search / Tavily / Brave / SearXNG, SearXNG base URL, price per 1,000 searches (`0` is Free), sealed key set/clear, **Save**, and **Test**; see [web-search.md](web-search.md). An Operator imports a `neha-space-export/1` archive from the CLI with `neha operator space import <archive> --owner <account> [--name <name>] [--address <slug>]`; the new Space appears in **Spaces** as a fresh Space. Local's **Export local data** button lives only in Local Settings, not in the Hosted Console.
- `legacy-paths`: `/admin*`, `/account`, and `/your-spaces` replace their address with the Console page while keeping the query and fragment; they are not user entry points.

## How to get to it (user POV)

- **Local**: no Console. `/` opens the Local Space view, and `/console*`, `/admin*`, `/account`, and `/your-spaces` load the Space shell, which rewrites the address to `/`. The Account menu shows **Settings** and **Sign out**; **Settings → Account & security** holds the account panel inline, titled **Devices & security** in a personal Local Space. When Members is available, **Settings → Members** (labeled **Members & invitations** for an Owner or Admin) offers **Shareable link** only; Local has no direct invitations.
- **Single-origin Hosted** (Standalone or Cluster with one Space): `/` opens the default Space view. Its Account menu lists **Account & security** (`/console/account`), **Your Spaces** (`/console/spaces`), **Invitations** (`/console/invitations`, with the pending count) when the Deployment offers an inbox or link joining, and **Administration** for an Operator (`/console/admin`). A bare `/console` opens `/console/account`, and the Console keeps **Back to <Space name>**. Space Settings links to **Account & security** in the Console instead of repeating the forms.
- **Multi-Space Hosted**: the root domain opens `/console/spaces`. The Console navigation lists those same sections; a Space card's **Open** enters the Space view and **Space settings** opens that Space's settings. A Hosted Deployment without email delivery or external sign-in keeps only the link form on **Invitations** and shows no received rows or verification prompt.
- **Invitations**: the page opens on **Received invitations** (Space name, "From {inviter} · {role} · Expires {time}", **Accept** and **Decline**) only when the Deployment offers direct invitations; otherwise no inbox renders. **Join with an invitation link** follows only when the deployment allows link joining. Single-origin Hosted shows the inbox without the link form when direct invitations are available; a Local Deployment has neither.
- A link invitation may name a Board or Group landing: the invite page shows that target title, and accepting (or registering) signs the new Member in with a `landing=<kind>:<id>` handoff so the Space opens directly on that Board or Group; a deleted target falls back to the Space root.
- **Pending count**: Console navigation and the Space Account menu show a count beside **Invitations** while invitations wait; the badge stays hidden when the Deployment offers no inbox and no link form. Accepting or declining updates the count at once; a subdomain Space reads it from its own origin, while single-origin Hosted uses the Console configuration.
- **Unverified email**: on a Hosted Deployment with a received-invitation inbox, any Account with an unverified email—whether or not email delivery is configured—sees **Verify your email address before accepting Space invitations. Invitations stay hidden until then.** with a link to **Account & security**, and no rows. The API answers `403 email_unverified`; no invitation detail is leaked. A Hosted Deployment without email delivery or external sign-in offers no inbox, so it shows neither rows nor this prompt.
- **Non-Operator**: no Administration link appears, and `/console/admin` renders **Operator access required**. Hiding a section is presentation only; the Control Plane refuses the administrative request as well.
- **EN and ZH observation points** at 1440px and 390px:
  - Navigation labels are Console / Your Spaces / Invitations / Account & security / Administration in EN and 控制台 / 你的 Space / 邀请 / 账号与安全 / 部署管理 in ZH.
  - The Invitations count badge is named **Invitations, {count} pending** in EN and **邀请，{count} 个待处理** in ZH; the inbox heading is **Received invitations** in EN and **收到的邀请** in ZH.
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
curl -fsS "$ORIGIN/api/host/config" | node -e 'let raw="";process.stdin.on("data",(chunk)=>raw+=chunk).on("end",()=>{const config=JSON.parse(raw);if(config.deployment_mode!=="local"||config.console!=null||config.direct_invitations!==false){console.error("Local must not advertise a Console or direct invitations");process.exit(1)}})'
for path in /console /console/spaces /console/invitations /console/account /console/admin /admin /account /your-spaces; do
  curl -fsS "$ORIGIN$path" | grep -q 'name="neha-client" content="space"' || { echo "Local $path did not serve the Space shell"; exit 1; }
done

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Observed success: `proof.json` reports `checks.hostConfig.deploymentMode === "local"`, the config probe exits 0, and every path in the loop serves the Space shell marker. Local also has `direct_invitations: false`, and its Space Settings invite form offers **Shareable link** only.

Hosted walkthrough. `launch --hosted` starts a Standalone Deployment on `localhost` and, unless `NEHA_DATABASE_URL` is set, a disposable PostgreSQL container (Docker required); `setup-owner --username` sends the email a Hosted Account signs in with:

```bash
STATE=/tmp/neha-verify-hosted.json
EVIDENCE=/tmp/neha-verify-console-hosted
BIN=.agents/skills/verify-neha/control-neha.mjs

node "$BIN" launch --state "$STATE" --hosted single --port 7337
node "$BIN" setup-owner --state "$STATE" --username owner@example.test
ORIGIN=http://localhost:7337
COOKIE=$(node -p 'require(process.argv[1]).owner.cookie' "$STATE")

# A single-origin Hosted Console opens on Account, offers no link joining, and
# carries Administration for the Operator that setup created. The default
# launch configures no mail transport or external sign-in, so the Deployment
# offers no direct invitations and advertises no received-invitation inbox.
curl -fsS -H "Cookie: $COOKIE" "$ORIGIN/api/host/config" | node -e '
  let raw = "";
  process.stdin.on("data", (chunk) => (raw += chunk)).on("end", () => {
    const config = JSON.parse(raw);
    const ok =
      config.deployment_mode === "standalone" &&
      config.console?.default_section === "account" &&
      config.console.spaces.can_create === false &&
      config.console.invitations.can_join_by_link === false &&
      config.console.invitations.received === false &&
      config.console.invitations.pending_count === 0 &&
      config.direct_invitations === false &&
      config.console.administration != null;
    if (!ok) { console.error("unexpected single-origin Console capabilities"); process.exit(1); }
  });
'
for path in /console /console/invitations /console/spaces /console/account /console/admin /admin /account /your-spaces; do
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

- Single-origin Hosted `/api/host/config` returns `console.default_section === "account"`, `console.spaces.can_create === false`, `console.invitations.can_join_by_link === false`, and `console.invitations.received === false` plus `direct_invitations === false` when neither mail delivery nor external sign-in is configured.
- Multi-Space Hosted root `/api/host/config` returns `console.default_section === "spaces"`, `console.spaces.can_create === true`, `console.invitations.can_join_by_link === true`, and `console.administration` only when the caller is an Operator. Without mail delivery or external sign-in it also returns `direct_invitations === false` and `console.invitations.received === false`; the **Invitations** page keeps only the **Join with an invitation link** form.
- `POST $ROOT/api/host/spaces/<id>/enter` with `{"destination":"settings"}` answers a URL that ends in `/settings/general` on single-origin and carries exactly one extra `to=settings` parameter on the Space's `__auth` handoff. That General address is legacy: the pane is retired, and the client opens it as **Members**, or as **Preferences** in a personal Local Space.

Direct invitations need a Hosted Deployment that sends email or offers external sign-in: the default `launch --hosted` configures neither, so the checks above cover the link-only capability and the absence of a received-inbox capability. On a Deployment with a mail transport or external sign-in configured, `/api/host/config` reports `direct_invitations === true` and `console.invitations.received === true`; on a multi-Space Deployment `console.invitations.can_join_by_link` stays true. Create the second Account through an Account invitation or open registration, and verify its email before continuing: an unverified Account's received GET answers `403 email_unverified`, and the Console shows the verification prompt instead of rows. Then sign in as the Owner at `$ROOT`, open `$SPACE`'s **Settings → Members** (labeled **Members & invitations** for the Owner), choose **By email**, and create a direct invitation for `member@example.test` (or use the Space API with the Space's own cookie). Sign in as `member@example.test` and keep its Control Plane cookie apart from the Owner's:

```bash
# Space side: the direct row names its recipient and has no link or token.
curl -fsS -H "Cookie: $SPACE_COOKIE" "$SPACE/api/space/invitations"

# Recipient side: Control Plane cookie, not a Space cookie. Cookies ignore
# ports, so keep each origin's session separate and never reuse the Owner's.
curl -fsS -H "Cookie: $MEMBER_ROOT_COOKIE" "$ROOT/api/host/space-invitations/received"
# -> {"invitations":[{"id":"...","space_name":"Work","space_address":"work","inviter":"...","role":"...","created_at":...,"expires_at":...}]}
curl -fsS -X POST -H "Cookie: $MEMBER_ROOT_COOKIE" -H 'Content-Type: application/json' -d '{}' "$ROOT/api/host/space-invitations/received/<id>/accept"
# -> {"space":{...},"url":"..."}; the page assigns url to enter the Space.
# If the Space already has a Member with that display name, accept answers
# 409 with code "name_taken" and leaves the invitation pending; retry with
# another display name for this Space:
curl -fsS -X POST -H "Cookie: $MEMBER_ROOT_COOKIE" -H 'Content-Type: application/json' \
  -d '{"display_name":"Member Two"}' "$ROOT/api/host/space-invitations/received/<id>/accept"
# or, on another invitation:
curl -fsS -X POST -H "Cookie: $MEMBER_ROOT_COOKIE" -H 'Content-Type: application/json' -d '{}' "$ROOT/api/host/space-invitations/received/<id>/decline"
# -> 204 No Content; the row disappears and the count drops.
```

With a Space cookie for an Account that already belongs to a Space, the Account menu count is read from that Space's origin; it is `1` while an invitation to another Space waits and `0` once answered:

```bash
curl -fsS -H "Cookie: $MEMBER_SPACE_COOKIE" "$SPACE/api/space/invitations/received-count"
# -> {"pending_count":1} while a direct invitation to another Space waits
```

In the browser, an Account that already belongs to a Space sees the **Invitations** count in that Space's Account menu, and the Console navigation shows the same badge; after **Accept** the Space opens and the pending count clears. On a `409 name_taken`, the row shows **Choose another display name** with **Display name in this Space**, **Join Space**, and **Cancel**, and the invitation stays pending until the retry succeeds. The CLI reads the same inbox from a Control Plane sign-in; `NEHA_CREDENTIAL` keeps that sign-in apart from other terminals:

```bash
NEHA_CREDENTIAL=/tmp/neha-recipient-cred.json neha login --url "$ROOT" --name member@example.test
NEHA_CREDENTIAL=/tmp/neha-recipient-cred.json neha invitation received --json
NEHA_CREDENTIAL=/tmp/neha-recipient-cred.json neha invitation accept <id> --display-name "Member Two"
```

`neha invitation accept` prints the Space name and address followed by its public `URL:`—the public Space address, never the one-time handoff URL with `/__auth` or `code=`—and its `--json` answer carries `space` and the same public `url`. `neha invitation create --json` includes `url` only for a link invitation, and `neha invitation list` shows each invitation's kind and recipient. `neha invitation link <id>` prints a pending link invitation's link again as `Invitation: <url>` for its creator or a Space Owner or Admin (`GET /api/space/invitations/{id}/url`, `Cache-Control: no-store`); a direct invitation answers `409 invitation_not_link`, a used or revoked one `409 invitation_not_pending`, another Member's link `403`, and an unknown id `404`, each with the code and a recovery hint on stderr and nothing on stdout.

Pair the live run with UI and Rust contract checks:

```bash
pnpm --dir ui exec vitest run src/pages/console/ui/ConsoleApp.test.tsx src/pages/console/ui/ConsoleApp.admin.test.tsx src/pages/console/ui/ConsoleApp.spaces.test.tsx src/pages/console/ui/ConsoleApp.invitations.test.tsx src/pages/console/ui/ConsoleApp.navigation.test.tsx
cargo nextest run --locked --all-features -p neha-host console
cargo nextest run --locked --all-features -p neha routing
```

## Gotchas

- Local serves `index.html` for `/console*`, `/console.html`, and `/host.html` by design, so an HTTP 200 proves nothing. Assert the `neha-client="space"` marker and the missing `console` capability in `/api/host/config`; the Space view normalizes those addresses back to `/`.
- `control-neha.mjs` refuses state, homes, and evidence paths inside the repository; keep them under `/tmp/`.
- The Space service worker must treat `/console` and `/console/*` as server-owned; a Console page restored from a Space shell cache is a bug, not a passing offline check.
- `/console` and `/` become a section only after `/api/host/config` answers; the requested section is canonicalized before authentication finishes so a sign-in round trip returns to it.
- The Console inbox reads the Control Plane session cookie; a subdomain Space cookie does not authenticate `/api/host/space-invitations/received`. Cookies ignore ports, so keep the Control Plane and Space sessions on their own origins.
- `can_join_by_link: false` on single-origin Hosted hides only the paste-link form; when the Deployment offers direct invitations the received inbox renders and the Account menu still shows its count. Without mail delivery or external sign-in, `direct_invitations: false` and `console.invitations.received: false`: Space Settings offers **Shareable link** only, the Console shows no inbox or verification prompt, and single-origin Hosted omits **Invitations** entirely.
- An unverified Account's received GET is `403 email_unverified`, not an empty list, on every Hosted Deployment with an inbox—whether or not email delivery is configured. Never report an empty inbox without checking email verification.
- A direct invitation has no token and no link; revoking a pending one stops it from being offered, and a declined one cannot be revoked. A `409 name_taken` accept keeps the invitation pending; retry with another Space display name in the Console or with `neha invitation accept <id> --display-name <name>`. The CLI never prints the one-time handoff URL from `accept`, in text or `--json`.
- Legacy redirects must preserve `?oauth_pending=` and `#` fragments, including the external sign-in callback that used to return to `/account`.
- Browser mode requires `pnpm --dir scripts/e2e install --frozen-lockfile`; missing Playwright exits non-zero rather than degrading to `--server-only`.
