# Host many Spaces on one deployment

One Neha deployment can host several Spaces for the same people. The root
domain signs an Account in to its **Console** and opens **Your Spaces**; every
Space answers on its own address, such as `work.example.com`.

Each Space keeps its own record, files, keys, Bots, and settings. One Space never
reads another's data.

A deployment can keep every Space's File bytes in one S3-compatible bucket. The
deployment resolves one File store and gives each Space the prefix
`<prefix>/spaces/<space-id>/` inside it; [Storage](storage.md#store-a-whole-deployment)
covers the variables and the precedence.

Each Space also has its own master key. `NEHA_MASTER_KEY` is not read: a key
must never unlock two Spaces. Without a KEK, each Space keeps its own
`secrets/master.key`; a Standalone or Cluster Deployment can seal that key under
its deployment KEK.

A Hosted Computer runs in a Worker owned by its Space. The Supervisor
checks the `space_id` and mounts only that Space's working directories; a worker never
sees another Space's home. Production deployments must set
`NEHA_WORKER_SUPERVISOR_URL`; without it Hosted Computers run inside the Neha
process and are not a tenant security boundary.

Hosted Spaces allow only remote HTTP MCP servers. A tenant cannot start a local
subprocess MCP server on the Neha host. In multi-Space mode, tenant-configured
Space Provider, Personal Provider, MCP, and Plugin-index addresses resolve to
public addresses only; loopback, private ranges, cloud metadata, environment
proxies, and redirects are refused by default. Operator-configured Deployment
Providers are trusted infrastructure and may reach private or loopback gateways
such as an internal Ollama, vLLM, or LiteLLM service.

An operator has three ways to configure tenant outbound egress:

- Set `NEHA_OUTBOUND_PROXY` to an `http://` or `https://` forward proxy (such as
  Smokescreen or Squid) to route only tenant outbound traffic through that proxy
  and delegate egress filtering to it. System-internal calls (Supervisor,
  database, S3, and Deployment Providers) stay direct.
- Set `NEHA_OUTBOUND_ALLOWLIST` to a comma-separated list of CIDRs, IPs,
  hostnames, or `*.suffix` patterns (for example
  `10.20.0.0/16,mcp.corp.internal,198.18.0.0/15`) to admit specific intranet
  services or a fake-IP proxy range while keeping other private ranges and cloud
  metadata blocked (in single-Space mode, a non-empty allowlist also switches
  private-endpoint checks on unless `NEHA_ALLOW_PRIVATE_ENDPOINTS=1` is
  explicitly set).
- Set `NEHA_ALLOW_PRIVATE_ENDPOINTS=1` on a trusted internal network or
  self-hosted machine behind a fake-IP proxy. A single-Space deployment allows
  private endpoints by default unless `NEHA_ALLOW_PRIVATE_ENDPOINTS=0` or a
  non-empty `NEHA_OUTBOUND_ALLOWLIST` is set.
- Optionally set `[mcp] allowed_domains` in `<root>/host/config.toml` or
  `NEHA_ALLOWED_MCP_DOMAINS` to restrict which remote MCP server hostnames
  Spaces may connect ([MCP servers](mcp.md#connect-a-server)).

## Turn it on

The default is the unified single-Space runtime on one origin. Multi-Space is
the explicit opt-in; it keeps subdomain isolation and the `/__auth` handoff. A
single-Space Cluster is the same Control Plane and Space runtime with one
default Space at the root origin; its root opens that Space view directly, and
**Your Spaces** in the Account menu lists it. A Local Deployment has no
Console.

```bash
NEHA_HOME=/srv/neha \
NEHA_DOMAIN=neha.example.com \
NEHA_MULTI_SPACE=1 \
neha serve --port 7337
```

`--multi-space` does the same thing without the environment variable.
`NEHA_DOMAIN` names the base domain; the root domain is
`https://<domain>` and a Space is `https://<address>.<domain>`.

Behind the TLS proxy, set `NEHA_TRUSTED_PROXIES` to the proxy's address, CIDR,
or hostname. The deployment then reads `X-Forwarded-For` for sign-in
throttling; without it every visitor shares the proxy's address.

Public read-only Page links use a separate origin outside the deployment
domain and its Space wildcard; set `NEHA_PUBLIC_PAGES_ORIGIN` on the
deployment and point that host's TLS proxy at the same listener. The link is
`/p/<space_id>/<token>`. A public Bot template link uses the same origin under
`/t/<space_id>/<token>`; [Pages](pages.md#public-read-only-link),
[Bot templates](bot-templates.md), and [Storage](storage.md#public-page-origin)
cover the setup.

For local development, an HTTP origin works:

```bash
NEHA_HOME=/tmp/neha-dev \
NEHA_DOMAIN=localhost \
NEHA_PUBLIC_URL=http://localhost:7337 \
NEHA_MULTI_SPACE=1 \
neha serve --port 7337
```

`work.localhost` resolves to the machine, so a Space opens at
`http://work.localhost:7337`.

### Single-Space Cluster

For Kubernetes, use
[`deploy/k8s/overlays/cluster-single/`](../deploy/k8s/overlays/cluster-single/)
with the same Host, Gateway, Space, and Supervisor images. Run the expand Job
first, apply the overlay, then open `https://<domain>/setup#<token>` and sign
in at the root. One-step email setup creates the Operator and default Space;
the next page is the Space itself, whose Account menu opens the Console.
`/api/host/config` reports
`address_mode: "single_origin"` and its `default_space_id`.

The overlay starts the Host and Space roles without a mode flag and must not set
`NEHA_MULTI_SPACE=1`; SingleOrigin is the default `neha serve` path. See
[Cluster operations](cluster.md#single-space-cluster) for the rollout,
verification, and root WebSocket chaos commands.

## The first Account

The first start prints the path of a one-time operator token:

```text
Operator setup: open https://neha.example.com/setup and use the one-time token in /srv/neha/host/operator-token
```

Open the root domain, paste the token, and choose the first Operator's email,
display name, and password. The token admits one Account once and expires after
a day. The file is created with mode `0600` and is removed when the Account is
made.

Later visits use the email and password at the root domain.

## Your Spaces

Every Account on a Hosted Deployment has a Console. A multi-Space Deployment
opens it at the root domain; on a single-origin Hosted Deployment, open it from
the Account menu inside the default Space. The Console's **Your Spaces** page
(`/console/spaces`) lists the Spaces the Account owns or belongs to;
**Invitations** (`/console/invitations`) lists received Space invitations on a
Hosted Deployment that sends email or offers external sign-in; on a multi-Space
Deployment it also joins a Space from an invitation link;
**Account & security** (`/console/account`) holds the Account's sign-in
settings; **Credits** (`/console/billing`) appears on multi-Space Deployments
with hosted billing to show the Account's Credits balance, grant
history, and cross-Space hosted usage; and **Administration** (`/console/admin`)
appears only to an Operator. A Hosted Deployment that sends no email and offers no external
sign-in offers link invitations only; its Console shows no received-invitation
inbox or email-verification prompt, and omits **Invitations** when it also has
no link form. The old `/admin`, `/your-spaces`, and `/account` addresses
redirect to these pages. Space Settings on Hosted keeps Space administration
and links to the Console's **Account & security** at the bottom instead of
repeating the forms; a Local Deployment has no Console and keeps the account
panel inside **Settings → Account & security**.

**Create Space** asks for a name and, optionally, the address:

- an address is 3 to 48 lowercase letters, digits, and hyphens;
- it starts and ends with a letter or digit and has no `--`;
- it never changes after the Space is made;
- a name with only non-ASCII characters gets a generated address.

Each Space card offers **Open** for the Space view and **Space settings** for
that Space's settings. Renaming happens in the Space's **Settings → Members**,
or in **Settings → Preferences** for a single-person Local Space, or with
`neha space rename`; it changes the name the list shows, not the address.

**Received invitations** on the Console's **Invitations** page
(`/console/invitations`) are the Space invitations addressed to the signed-in
Account on a Hosted Deployment that sends email or offers external sign-in.
Each shows the Space name, inviter, Member role, and expiry, with **Accept**
and **Decline**. Accept joins that Space and opens it; Decline removes the
invitation. The Console navigation and a Space's Account menu show the pending
count, and accepting or declining updates it. An Account whose email is
unverified sees a prompt to verify it in **Account & security** instead of the
list; nothing is shown or accepted until then.

**Join a Space** is on the same page. On a multi-Space Hosted Deployment, paste
a Space invitation link (`/space-invite#<token>`) or an Account invitation link
(`/invite#<token>`) from this deployment; the relative path alone works too.
The page opens that invitation in place. Any other address is refused with one
line that says where an invitation comes from. A single-Space Hosted Deployment
does not show this form; its invitation links open at the root origin.

**Create Space** appears only while the Account's Space quota has room. With no
quota the page says so and points at **Invitations**; with the whole quota
used it states the count and offers deletion instead of a form the Space would
refuse.

Inside a Space, the roster's Space chip leads the same way forward: the Space's
name, host, and the User's role, then **Your Spaces**, **Join a Space**, and
**Space settings**. A browser, an installed window, and the Android app show
the same chip with the name the deployment directory gives the Space; a Space
that cannot read the name shows its host.

The desktop app's **Spaces** picker also lists hosted Spaces saved on this
computer. Opening it asks each deployment origin the Account has visited for
the active Spaces it can open. **Sync deployments** repeats that read and
reports whether the Space list changed; a root with no session leaves the
saved list alone. A Space added by address does not record a root origin,
because cookies ignore the port and an inferred origin could receive another
origin's Session.

**Add a Space** in that picker takes a Space address, or an invitation link
that Space itself serves. An invitation from a deployment origin — the
`/space-invite#<token>` or `/invite#<token>` page — belongs in the Console's
**Invitations** page on a multi-Space Deployment, or opens at the root origin
on a single-Space Deployment. The picker's foot opens the Console once
this app knows a root origin, and that invitation page keeps the one-time
handoff in the Console view, where the shell can follow it.

## Use it from the CLI

The CLI signs in once to the Control Plane and keeps one unified Host credential:

```bash
neha login --url https://neha.example.com --name you@example.com
neha space list
neha space create "Home" --address home
neha space use home
```

`neha space list` marks the selected Space. `neha space use <address>` opens a
Space and makes it the one later commands use; `neha --target <address>` or
`NEHA_TARGET=<address>` uses another saved Space for one command.

`neha space rename <address> <name>` changes the name; the address stays.
`neha invitation create [--for <label>] [--max-uses <n>]` makes a link
invitation for the selected Space, and `neha invitation create --to <email>`
with an optional `--for <label>` makes a direct invitation on a Hosted
Deployment that sends email or offers external sign-in; a direct invitation
admits one Account, so `--to` cannot be combined with `--max-uses`, and a Local
Deployment refuses `--to`. `neha invitation list`,
`neha invitation link <id>` (a pending link invitation's link again, for its
creator or a Space Owner or Admin), and `neha invitation revoke <id>` cover
both kinds through `/api/space/*`; `list` reports each invitation's kind,
recipient, and status. On a Hosted Deployment,
`neha invitation received [--json]`, `neha invitation accept <id>` (with
optional `--display-name <name>`), and `neha invitation decline <id>` read and
answer the signed-in Account's received invitations; accepting selects the
joined Space. `neha invitation create --json` includes the one-time link in
link mode. `neha invitation create [--board <id> | --group <id>] [--max-uses <n>]
[--label <text>]` makes a link invitation for the selected Space that lands the
new Member on the Board or Group it names, which you must manage; `--max-uses`
is 1 to 10 and the link prints once. `neha user list|role|transfer|remove`
manages its Members.
`neha space settings` shows the Space's policy: whether Members may connect
Personal Models, whether all Automations are paused, and the review Model.
`neha space settings set [--allow-personal-providers true|false]
[--pause-automations true|false]` changes only the policies it names; the
Space Owner or an Admin may. `neha space quotas` shows the Hosted Computer
limits and `neha space quotas set --per-user <n> --per-space <n>` changes
both. `neha space limits [--json]` shows the Space's concurrency limits with
their bounds, provenance, and live occupancy for an Admin;
`neha space limits set [--max-concurrent-runs <n|default>]
[--max-concurrent-subagents <n|default>] [--automations-concurrent <n|default>]`
changes only the named limits, with `default` clearing a Space override, and
takes effect without restarting the Space.
`neha space review-model [set <model-id> | clear]` shows, chooses, or
clears the Model the Space's Auto review calls.
`neha logout [--all]` ends the Host Session and removes the unified credential;
every Space it admitted loses access. The retired `neha space members`,
`member`, `accept`, `register`, and `logout` commands are not offered.

## Data layout

```text
NEHA_HOME/
├── host/
│   ├── host.db        Accounts, Sessions, passkeys, Authenticators, device
│   │                  logins, invitations, and the Space directory
│   ├── host.key       The pairwise subject key
│   ├── config.toml    The optional deployment File store and [auth] tables
│   └── operator-token The one-time setup token, until used
└── spaces/
    └── <space-id>/    One Space home: record, secrets, and workspaces
```

A Hosted deployment reads `host/config.toml` for its `[storage]` table and its
external sign-in `[auth]` table. A Cluster deployment can keep both tables in
the root `config.toml` instead. Set `NEHA_STORAGE_*` to override the storage
table.

In the Cluster overlays, `neha-host` and `neha-space` mount the same
`neha-space-config` ConfigMap at `/data/config.toml`. The Host reads the
deployment-wide sections and ignores Space-level sections such as `[limits]`.
Each time a Cluster Space opens, the deployment copies that root file into the
Space home before loading it, so the Space applies `[limits]` and its other
configuration sections. A shared file containing `[storage]`, `[auth]`, and
`[limits]` is valid for both roles. Local and Standalone deployments keep their
existing per-Space configuration behavior. See
[Cluster operations](cluster.md#external-sign-in) for the ConfigMap example.

A hosted Space's File objects live in the deployment store under
`<prefix>/spaces/<space-id>/`, not in its home. The Space home still holds the
record, secrets, workspaces, and any local File bytes when the deployment uses
the local store.

A deployment migrates `host.db` in place to the current schema (version 24); an
older binary refuses the newer database by design. The old flat single-Space
home is not migrated: archive it and start with an empty root.
Back up `host/` and every `spaces/<space-id>/` together. Each Space home is the
same home a single-Space deployment has.

When the deployment uses S3, its backup also includes the objects under the
deployment prefix. Move a Multi-Space deployment that configured storage in
individual Space homes to the deployment table before upgrading: the per-Space
`[storage]` no longer selects the File store, and copying the objects to the
derived keys keeps existing Files readable.

## TLS

A reverse proxy terminates TLS for the root domain and every Space. The proxy
must preserve the public `Host` and send requests to the Space listener.

Caddy needs a wildcard certificate for `*.<domain>`, which means a DNS
challenge:

`deploy/Caddyfile.multi` serves the root and every Space. A wildcard
certificate requires a DNS-01 challenge, and the stock `caddy:2.10-alpine`
image has no DNS provider module. Copy it to a local file (for example
`./Caddyfile.wildcard`) and add the challenge:

```caddyfile
neha.example.com, *.neha.example.com {
	tls {
		dns cloudflare {env.CLOUDFLARE_API_TOKEN}
	}
	reverse_proxy space:7337
}
```

Build the Caddy image with that provider
(`xcaddy build --with github.com/caddy-dns/cloudflare`), or mount an
externally issued wildcard certificate and replace the `tls` block with its
certificate and key. Point `NEHA_CADDYFILE` at the local file and inject the
provider credential through a Compose override. A single-Space deployment keeps the default `deploy/Caddyfile`. Without the
wildcard certificate, browsers cannot reach individual built-in subdomains.

### Serve a custom homepage at `/`

By default, Neha serves the Console at `/` on the root domain, so self-hosted
deployments work with no extra routing rules.

If you want your reverse proxy to serve a custom homepage or portal at
`https://example.com/` while keeping one-level Space subdomains
(`https://<address>.example.com`), forward these root-domain paths to the Neha
listener and keep `*.example.com` proxied in full:

- Console and entry routes: `/console`, `/console/*`, `/console.html`,
  `/host.html`, `/admin`, `/admin/*`, `/account`, `/your-spaces`, `/login`,
  `/register`, `/invite`, `/space-invite`, `/setup`, `/reset`, `/device`
- API, downloads, and probes: `/api/*`, `/downloads/*`, `/healthz`, `/readyz`
- Console browser assets: `/assets/*`, `/fonts/*`, `/icons/*`, `/theme-boot.js`,
  `/sprite.svg`, `/favicon.ico`

Place the custom homepage's own static assets under a distinct prefix (such as
`/site/*`) so they do not collide with Neha's `/assets/*`, `/fonts/*`,
`/icons/*`, or root files, and keep `NEHA_PUBLIC_PAGES_ORIGIN` on a separate
origin outside `example.com` and `*.example.com`.

```caddyfile
example.com {
	@neha path /console /console/* /console.html /host.html /admin /admin/* /account /your-spaces /login /register /invite /space-invite /setup /reset /device /api/* /downloads/* /healthz /readyz /assets/* /fonts/* /icons/* /theme-boot.js /sprite.svg /favicon.ico
	handle @neha {
		reverse_proxy space:7337
	}
	handle {
		root * /srv/homepage
		file_server
	}
}
```

## Custom Space domains

When wildcard certificates are unavailable or a team needs its own hostname, a
multi-Space Deployment can opt in to per-Space custom HTTPS domains with
`NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1` (off by default). In a Cluster Deployment,
set the same variable on `neha-host`, `neha-space`, and `neha-gateway`.

Built-in subdomains (`<address>.<NEHA_DOMAIN>`) remain available for every
Space without a custom domain. Once an Operator binds a custom domain to a
Space, that custom hostname becomes the Space's single authoritative origin:
links, invitations, and `/__auth` handoffs target it, and requests to the old
`<address>.<NEHA_DOMAIN>` return `404`. Clearing the custom domain returns the
Space to `<address>.<NEHA_DOMAIN>`.

Rules and safeguards:

- Only an Operator may bind, change, or clear a Space's custom domain—either
  when creating a Space (`neha space create "Team" --address team --domain
  team.corp.example`, or in the Console's **Create Space** form), or later from
  **Administration → Spaces** or with
  `neha operator space domain set <address-or-id> <host>` /
  `neha operator space domain clear <address-or-id>`.
- A custom domain must be a bare DNS hostname outside `NEHA_DOMAIN` and its
  `*.<NEHA_DOMAIN>` namespace, distinct from `NEHA_PUBLIC_PAGES_ORIGIN`, and
  unique across the deployment. IP literals, `localhost`, ports, and paths are
  refused.
- Your reverse proxy or Ingress must terminate TLS for each custom hostname and
  forward the original `Host` header to the Space or Gateway listener.
- If a multi-Space Deployment starts with `NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=0`
  while non-deleted Spaces still have a custom domain configured, startup fails
  fast instead of silently blackholing those Spaces. Clear the custom domains
  first or re-enable `NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1`.

### Migrating from a single-Space Deployment to multi-Space

A deployment that starts as a single-Space Deployment on one hostname (for
example `team.corp.example`) can migrate in place to multi-Space without
changing that team's URL or data:

1. Provision the new multi-Space root domain (for example `neha.corp.example`)
   and configure TLS in your reverse proxy for both `neha.corp.example` and
   `team.corp.example` (plus any additional Space domains or `*.neha.corp.example`).
2. Keep the same `NEHA_HOME` / PostgreSQL database, switch `NEHA_DOMAIN` to the
   new root domain (`neha.corp.example`), and set `NEHA_MULTI_SPACE=1` and
   `NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1`.
3. Sign in at `https://neha.corp.example` as the Operator and bind the existing
   `default` Space back to its original hostname:

```bash
neha operator space domain set default team.corp.example
```

4. Because a single-Space Operator starts with a Space quota of `1`, raise the
   Operator's quota in **Administration → Accounts** before creating additional
   Spaces.

Existing Members continue opening `https://team.corp.example`, while new Spaces
can use either `<address>.neha.corp.example` or their own custom domains.

The deployment's `NEHA_MAX_SPACES` caps how many active Spaces the whole
deployment holds, separately from each Account's Space quota. `neha-host`
enforces it for Space creation and Space import alike, while the shared config
parses it for every role; `0` or unset means no deployment-wide cap, so a
hosted production deployment should set a concrete value such as `100`. The Supervisor
must mount `data/spaces` at `/spaces` read-only and set
`NEHA_CONTAINER_SPACES_DIR=/spaces`; `deploy/compose.yml` does both. The
Supervisor is trusted deployment infrastructure: its read-only mount can see
each Space home, and it mounts exactly one verified working directory into a worker.

Hosting reads its pairwise subject key from `host/host.key` by default. Set
`NEHA_HOST_KEY` to 64 hexadecimal characters to inject the same 32-byte key from
a Secret instead; Hosting then neither reads nor writes that file.

Set `NEHA_DEPLOYMENT_MODE=standalone` for multi-Space hosting. Standalone keeps
the model catalog cache in memory; only Local uses a cache file under the Space
home.

## Email

Set `NEHA_MAIL_URL` to an HTTPS endpoint that accepts
`{"from","to","subject","text","html"}` and delivers the message. Set
`NEHA_MAIL_TOKEN` when the endpoint wants a Bearer token, and
`NEHA_MAIL_FROM` for the sender; it defaults to `no-reply@<domain>`. The
deployment follows no redirect and times out after ten seconds.

Set exactly one of `NEHA_MAIL_URL` or `NEHA_SMTP_URL`; a deployment that sets
both refuses to start.

For Resend, configure:

```bash
NEHA_MAIL_URL=https://api.resend.com/emails
NEHA_MAIL_TOKEN=re_...
NEHA_MAIL_FROM="Neha <no-reply@mail.example.com>"
```

Resend delivers a message only after the sending domain passes its SPF, DKIM,
and DMARC checks. Publish those DNS records for the domain in
`NEHA_MAIL_FROM` before you expect delivery. The deployment reaches the
provider over HTTPS.

The JSON request carries `text` and `html` bodies; a gateway that reads only
`text` ignores `html`. Every request sends `User-Agent: neha/<version>`,
because a provider behind a CDN refuses a request without a User-Agent.

`NEHA_SMTP_URL` delivers through a standard SMTP relay, such as a self-hosted
relay, AWS SES SMTP, or Aliyun DirectMail:

- `smtps://user:pass@smtp.example.com:465` uses implicit TLS; port 465 is the
  default when the URL names none.
- `smtp://user:pass@smtp.example.com:587` starts in plaintext and requires a
  STARTTLS upgrade; port 587 is the default. A relay that does not upgrade is
  refused before any credential or message is sent.
- `smtp://127.0.0.1:1025` may stay plaintext only when the host is loopback
  (`127.0.0.1`, `::1`, or `localhost`), for a local test relay; every other
  host requires TLS.

SMTP credentials live in the URL userinfo and are percent-decoded.
`NEHA_MAIL_TOKEN` is used by the HTTP gateway only. A relay URL that carries a
password never appears in an error message or a log line. An SMTP diagnostic
keeps only the relay's numeric reply code and a locally generated sentence: a
rejected reply and a deferred reply name their code, and a failure without a
reply names one class, `dns`, `connection`, `tls`, `timeout`, or `other`. The
relay's own reply text is never kept, because it may echo the recipient, the
code, or a credential. The templates, the `hosting.email.failed` diagnostics,
and `neha operator mail test` are identical for both transports; a failure
detail names an SMTP reply code such as `550` where the HTTP gateway names a
status such as `403`. On retry, each transport follows its own protocol: HTTP
retries once on a transport error or 5xx (4xx is terminal), while SMTP retries
once on a transport error or transient 4xx deferral (permanent 5xx rejection is
terminal).

With a mailer configured, redeeming an Account invitation asks for a six-digit
code that the page sends to the chosen email. Password reset and passwordless
Email OTP sign-in (`/api/host/login/code/request` and `/api/host/login/code/verify`)
use the same six-digit code mechanism. Each code lives ten minutes, may be tried
five times, and is used once. Without a configured mail transport, a deployment
is in self-test mode: Account invitations need no email code, Email OTP is off,
and password reset reports that email delivery is not configured.

An email address proves ownership only after an Account verifies it. Accounts
made in self-test mode, and the first Operator, start unverified; they can
verify from their signed-in root session (or `neha account email verify`) before using
password reset. An invitation redemption or Email OTP sign-up that required a code
marks the new Account verified. When a mail transport is configured, automatic
initial Account Credits are granted only after email verification.

An Operator proves delivery with `neha operator mail test <address>`. The
command sends one test message and reports `{"sent": true}` with `--json`, or
prints `Sent a test email to <address>.` without it. When delivery fails, the
command reports the HTTP status and a short response fragment, or the transport
error when no answer arrived; a rejected key or an unverified sending domain
therefore reads differently from a network problem. The failure output adds neither the
recipient address nor a token.

When a code or invitation email fails, the deployment logs one structured
`hosting.email.failed` event. `purpose` names the kind of message, `status` is
the gateway's HTTP status (`0` when no answer arrived), `detail` is the
gateway's own JSON error fields (`name`, `code`, `type`, `message`, and
`error.code`/`error.type`/`error.message`) or the transport error, and
`recipient_domain` is the part after the `@`, never the full address. An answer
that is not JSON contributes no text, and the request's recipient, token, and
code are removed from the detail. The deployment retries once after 300 ms on a
transport error or a transient reply (HTTP 5xx or SMTP 4xx); terminal replies
(HTTP 4xx or SMTP 5xx) are not retried.

In a Cluster deployment, these variables live on the `neha-host` Deployment,
which owns registration and email delivery. The overlay leaves the mail values
empty; [Cluster operations](cluster.md#prerequisites) covers the mail egress
rules. Use the optional
[`saas-host-egress` component](../deploy/k8s/overlays/cluster/saas-host-egress/)
for public HTTPS 443; its README has a separate opt-in SMTP 465/587 example.
Neither the component nor SMTP is part of the default Cluster render.

## Admission policy (invite-only vs. open registration)

Both single-Space and multi-Space Deployments share one Control Plane admission
policy controlled by `registration_mode` (`invite_only` by default, or `open`)
and `default_space_quota` (`1` by default in multi-Space mode).

- Set startup defaults with `NEHA_REGISTRATION_MODE=open` (or `invite_only`) and
  `NEHA_DEFAULT_SPACE_QUOTA=<n>`.
- Change the live policy without restarting from the Console's
  **Administration** (**Account invitations** → **Registration** on
  multi-Space, **Access** → **Registration** on single-Space), or run
  `neha operator admission --mode open --default-space-quota 1`.
- In `invite_only` mode, new people join through an Account invitation or a
  Space invitation; open registration returns `403 registration_closed` and
  Email OTP requests never reveal whether an email has an Account.
- In `open` mode, new people can create an Account directly with a password or
  with a one-time Email OTP code (when a mail transport is configured). A
  single-Space Deployment adds the new Account to the default Space as a Member;
  a multi-Space Deployment with `default_space_quota >= 1` lands the new Account
  on the Console's first-Space creation card with a prefilled name and a
  suggested available subdomain, so the User can start in one click or customize
  the name and address before creating the Space. Passwordless Accounts can set
  a password later in the Console's **Account & security** without entering a
  current password.
- To run a Hosted Deployment without requiring email addresses, set
  `require_email = false` under `[auth]` (or `NEHA_AUTH_REQUIRE_EMAIL=false`).
  Accounts then sign up and redeem invitations with a username instead of an
  email address, and external providers such as GitHub or OIDC can create
  username-backed Accounts even when they return no verified email. On a Cluster
  Deployment, set `NEHA_AUTH_REQUIRE_EMAIL=false` on Space pods as well so Space
  bootstrap matches the Control Plane.
- On a multi-Space Deployment that grants automatic initial Account Credits,
  set `initial_credit_invited_only = true` under `[auth]` (or
  `NEHA_INITIAL_CREDIT_INVITED_ONLY=true`) so only Operator and
  Account-invited Accounts receive automatic initial Credits while openly
  registered Accounts start with zero free Credits.

A reset request says `sent` even when delivery fails, so it never reveals
whether an email belongs to an Account; an Operator reads the
`hosting.email.failed` event. An invitation code is consumed in the same
transaction that creates the Account, so a failed redemption does not spend
it. Sending more than three codes to one address, or ten from one source, in
fifteen minutes is refused. A sender that is unreachable may delay a code.

## External sign-in

A Hosted Deployment can sign Users in with an external identity provider
instead of, or beside, a password. The Operator configures each provider in the
deployment's `host/config.toml`, and a Local Deployment refuses that
configuration.

Register this exact callback address at the provider:

```text
https://<deployment-domain>/api/host/oauth/<id>/callback
```

`<id>` is the provider's configured `id`. The address uses the public HTTPS
origin, and two providers need two ids. An `id` holds 1 to 32 lowercase
letters, digits, or hyphens, starts and ends with a letter or digit, and is
unique in the deployment.

The `[auth]` table configures the deployment's sign-in options along with the
built-in Google, GitHub, and Microsoft providers and any standard OIDC
provider:

```toml
[auth]
password_login = true
# Set to false to allow username-based Hosted Accounts without email delivery:
require_email = true
# Set to true so only Operator and Account-invited Accounts receive automatic initial credits:
initial_credit_invited_only = false

[[auth.providers]]
id = "google"
kind = "google"
client_id = "1234567890-abc.apps.googleusercontent.com"
client_secret_env = "NEHA_AUTH_GOOGLE_SECRET"

[[auth.providers]]
id = "github"
kind = "github"
client_id = "Ov23li..."
client_secret_env = "NEHA_AUTH_GITHUB_SECRET"
# Optional: allow sign-in even if GitHub returns no verified primary email:
# require_email = false

[[auth.providers]]
id = "microsoft"
kind = "microsoft"
tenant = "common"
client_id = "..."
client_secret_env = "NEHA_AUTH_MICROSOFT_SECRET"

[[auth.providers]]
id = "corp-okta"
kind = "oidc"
display_name = "Acme SSO"
issuer = "https://acme.okta.com/oauth2/default"
client_id = "..."
client_secret_env = "NEHA_AUTH_OKTA_SECRET"
scopes = ["openid", "email", "profile"]
allowed_email_domains = ["acme.com"]
allow_sign_up = true
trust_unverified_email = false
```

`client_secret_env` names the environment variable that holds the client
secret. Keep the secret out of the TOML file: set it in the deployment
environment, in the Compose `.env` file, or from a Kubernetes Secret. The
deployment never writes a secret to a log or to `host.db`.

The Compose stack passes the variable from `.env` to the Space service:

```yaml
services:
  space:
    environment:
      NEHA_AUTH_GOOGLE_SECRET: ${NEHA_AUTH_GOOGLE_SECRET:?set NEHA_AUTH_GOOGLE_SECRET in .env}
```

Restart the deployment after changing the file, because it reads `[auth]` at
start.

### Provider setup

| Kind | Provider | What to configure |
| --- | --- | --- |
| `google` | Google | An OAuth client of type Web application whose authorized redirect URI is the callback |
| `github` | GitHub | An OAuth App whose authorization callback URL is the callback |
| `microsoft` | Microsoft Entra ID | An App registration with a Web redirect URI; `tenant` is `common`, `organizations`, `consumers`, or a tenant UUID |

Google and Microsoft return an OpenID Connect `id_token`, and GitHub reports the
account's primary verified email (including `users.noreply.github.com`) along
with its `login`. By default a provider follows the deployment's `require_email`
policy and requires a verified email; set `require_email = false` on `[auth]` or
on an individual provider (without `allowed_email_domains`) to allow GitHub or
OIDC sign-ins to create username-backed Accounts when no verified email is
returned. Console **Administration → System** lists the exact callback URL for
each configured provider.

### Self-hosted OIDC

Use `kind = "oidc"` for any other provider, and name the issuer that begins its
discovery document. The issuer is an HTTPS URL with no query or fragment, and
`display_name` is required for this kind. Only a loopback test provider may use
a plain HTTP issuer.

| Provider | `issuer` |
| --- | --- |
| Okta | `https://<organization>.okta.com/oauth2/default`, or `https://<organization>.okta.com` for the organization authorization server |
| Keycloak | `https://<host>/realms/<realm>` |
| Authentik | `https://<host>/application/o/<application-slug>/` |
| Another OIDC provider | The URL that serves `/.well-known/openid-configuration` |

Microsoft Entra ID uses the `microsoft` kind, so it names a `tenant` instead of
an `issuer`: `common`, `organizations`, `consumers`, or the tenant UUID. Use the
tenant UUID to accept one tenant only. Entra ID signs its issuers with that
GUID, so the tenant's domain name is not accepted.

Entra ID reports a verified address through `email_verified`, through the
consumer tenant of a personal Microsoft account, or through the `xms_edov`
claim. That claim is an optional token declaration: add `xms_edov` in the App
Registration's token configuration to accept organization accounts without
trusting an unverified address. Personal Microsoft accounts work without it.

An identity provider that never reports whether it verified an address is
refused by default. Set `trust_unverified_email = true` only for an internal
OIDC provider whose accounts are known to have verified addresses. A
`microsoft` provider accepts that setting only with one tenant UUID; on
`common`, `organizations`, or `consumers` the deployment refuses to start,
because any tenant could then assert another's address.

### Admission through a provider

`allowed_email_domains` accepts only addresses in the listed domains.
`allow_sign_up = true` creates an Account for a new user even while
registration is `invite_only`; without it, a new user needs `open` registration
or an invitation. [Admission policy](#admission-policy-invite-only-vs-open-registration)
covers the registration modes.

### Require single sign-on

Set `password_login = false` to require external sign-in:

```toml
[auth]
password_login = false

[[auth.providers]]
id = "corp-okta"
kind = "oidc"
display_name = "Acme SSO"
issuer = "https://acme.okta.com/oauth2/default"
client_id = "..."
client_secret_env = "NEHA_AUTH_OKTA_SECRET"
```

The deployment refuses to start unless at least one provider is configured.
Every password flow then answers `403 password_login_disabled`, while Passkeys,
external providers, and device sign-in stay available. Setup still creates the
first Operator while the deployment has no Account.

Keep an offline recovery path. Stop the deployment and run
`neha deployment reset-password --account <username-or-email>` when an Operator
loses access to the provider; [Users](users.md#sessions-and-passwords) covers
the command and the PostgreSQL variant.

That new password signs in only while password sign-in is on. After resetting
it, set `password_login = true`, start the deployment, sign in, repair the
Account's sign-in methods, and turn password sign-in off again.

## Account invitations

An Operator makes an Account invitation from the Console's **Administration** →
**Account invitations** (`/console/admin/invitations`) or with
`neha operator invite`. The invitation carries a Space quota and opens at
`/invite#<token>`. It lasts seven days and may be revoked until used.

A new Account redeems the invitation at that page: it chooses an email,
display name, and password, and the Account, its quota, the invitation use, and
its first root Session commit together. An existing Account signs in at the
same page and accepts the invitation to raise its quota; if its quota already
meets the invitation, the invitation is not used and remains valid.

The page stores only a hash of the token, and the link is shown once. An
Account invitation does not make its holder an Operator.

## Space invitations

A Space Owner or Admin may invite another Account to a Space from the Space's
**Settings → Members** when that section is available, or with
`neha invitation create` for the selected Space.
A Space invitation is a link at `/space-invite#<token>` or,
on a Hosted Deployment that sends email or offers external sign-in, a direct
invitation naming one Account by email. Both last seven days. A Local
Deployment, and a Hosted Deployment that sends no email and offers no external
sign-in, offer link invitations only. A Space invitation is not an Account
invitation: it grants no Space quota and admits its recipient as a Member only.

That view lists pending link invitations with their use limits and expiry, and
direct invitations with their recipient and whether they are pending or
declined. The list never shows the token. An Admin can revoke a pending
invitation; a link stops working immediately, and a direct invitation stops
being offered. `neha invitation list` reports each invitation's kind,
recipient, and status, `neha invitation link <id>` prints a pending link
invitation's link again, and `neha invitation revoke <id>` withdraws a pending
one. An expired but unused invitation can also be marked revoked; a used or
already revoked invitation is refused, and a declined invitation stays
declined.

The deployment serves this page at its root rather than at the Space subdomain:
the subdomain redirects a browser without a Space session to the root, so the
invitation has to be reachable there first. The root page keeps the secret in
the fragment and hands the browser to the Space only after acceptance.

The invited person opens the link. A new person may create an Account right
there: when email delivery is configured, the page sends a code to the address,
and the Account starts with no Space quota. An existing Account signs in
instead and chooses **Join Space**. A new Account joins as soon as registration
completes. The deployment creates the Membership, consumes the Space invitation,
creates the Member in the Space, and hands the browser to the Space. If the Space already has a Member with that display name, the
person chooses another name for this Space; the deployment Account keeps its
own name. A person who already belongs to the Space joins without using
the invitation. The link does not grant a Space quota.

A direct invitation has no link or QR code and sends no email; it is for an
existing Account on this Deployment (to invite someone without an Account, use
a link invitation instead). On a Hosted Deployment that sends email or offers
external sign-in, the invited Account signs in and opens the Console's
**Invitations** page (`/console/invitations`), or runs `neha invitation received`
from a terminal. The received list shows the Space name, inviter, Member role,
and expiry. The Account must verify its email
address before anything appears: the Console points to **Account & security**,
and the CLI asks to verify the email first. Accepting joins the Space—in the
Console it opens the Space, and `neha invitation accept <id>` selects it—while
declining records the decline and removes the invitation from the received
list. Only the named Account accepts or declines it. If the Space already has a
Member with the Account's display name, accepting answers `409` with code
`name_taken`; choose another name for this Space in the Console, or pass
`--display-name <name>` to `neha invitation accept` and retry. On a Hosted
Deployment, the Console navigation and a Space's Account menu show the pending
count. A revoked, declined, expired, or used invitation cannot be accepted.

From the selected Space, the Owner or an Admin creates a direct invitation on a
Hosted Deployment that sends email or offers external sign-in:

```bash
neha invitation create --to member@example.com --for "Member"
```

The invited Account answers from its own Hosted sign-in:

```bash
neha invitation received
neha invitation accept <id>
neha invitation accept <id> --display-name "Another name"
# or
neha invitation decline <id>
```

On a multi-Space Hosted Deployment, an Account already signed in can paste a
link invitation into **Join a Space** on the Console's **Invitations** page
(`/console/invitations`), or into the Space chip's menu while inside another
Space. Both read it with the same rule and open its invitation page at the
root origin. A single-Space Hosted Deployment has no link form on that page;
the link opens at the root origin. A Hosted Deployment that sends no email and
offers no external sign-in shows no received invitations and no verification
prompt.

The link admits up to its configured `max_uses` Accounts (default `1`, `0` for
unlimited until revoked or expired), existing or new. A new Account starts with no
Space quota; the deployment's Space limit still applies to every Member.
`neha join <link>` handles the invitation without asking which kind it is: a
new Hosted Account supplies email, display name, password, and an email code
when delivery is configured; an existing Account signs in and accepts it. The
CLI saves the Host Session and selects the invited Space.
For a scripted Hosted setup or invitation, pass the two identities separately:
`neha join '<link>' --email owner@example.com --name 'Hosted Owner'`.

## Exporting and importing a Space

A single Space can move between deployments as a verified archive. This carries
the Space's business record and the Files and installed Plugin archives those
rows reference; it never carries signing keys, Provider or MCP credentials,
Vault values, Channel credentials, Host Sessions, or password hashes. Local
Computer Workspaces, derived caches, staging bytes, and archived Workspaces are
left behind as well.

The archive format is `neha-space-export/1`: a gzip-compressed tar stream with
one JSONL entry per whitelisted business table, content-addressed File and
Plugin blobs, and a trailing manifest that records each entry's SHA-256 and
size. Export validates every referenced blob, and import rejects a truncated,
tampered, reordered, or path-escaping archive before it is visible. The archive
records the source Space's reader floor, and export and import both require it
to be at the current supported reader floor or newer: an archive from an older
rolling reader is refused because current readers no longer maintain that
reader's compatibility fallbacks.

On a Local deployment, export from the desktop app under **Settings → Account & security**,
titled **Devices & security** in a personal Local Space or **Account & security**
in a multi-member Local Space, with the quiet **Export local data** button. The
desktop app asks where to save the archive, proposes
`neha-space-export.tar.gz`, streams the Space's own export route into a temporary
file, and reports the chosen path. A
browser or a Hosted Space shows no such button. From the CLI, export a running
Space online over HTTP or a stopped Local Space offline from disk:

```bash
# Online export via GET /api/space/export (default)
neha space export --to /path/neha-space-export.tar.gz

# Offline export from a stopped Local Space on disk
neha space export --offline --to /path/neha-space-export.tar.gz \
  [--space <space-id>] [--data <deployment-root>]
```

Online mode is the default even when `NEHA_HOME` is set in the environment.
Pass `--offline` (which defaults `--data` to `NEHA_HOME`) or `--data <dir>` to
read a stopped Local Space directly from disk. A Local Deployment data directory holds
`spaces/<id>/` for each Space; a single Space is chosen automatically, while
several Spaces need `--space <id>`. A legacy single-Space root with
`db/neha.sqlite3` directly under it also works. Stop the Space before running
an offline CLI export; a running Space is refused with a clear message, while
online export (`neha space export --to ...`, the desktop button, and the
Space's HTTP export) uses a read-only database snapshot beside the running
Space. The offline stopped-Space check runs before the snapshot; if a Space
starts between that check and the read, the snapshot still reads one
consistent point in time, so the race cannot corrupt the archive.

An Operator imports an archive as a brand-new Space owned by one deployment
Account (never as a merge into an existing Space):

```bash
neha operator space import /path/neha-space-export.tar.gz \
  --owner <account-id-or-email> [--name <name>] [--address <slug>]
```

`--owner` names an existing deployment Account by id, username, or email. When
`--name` is omitted the new Space is named **Imported Space**; when `--address`
is omitted the deployment suggests a free address from that name. The import
assigns a new Space id, records the owner's Membership, and keeps the
Space's historical Messages, Pages, Boards, Memories, and Plugin metadata
readable under the new id. Historical members other than the source Owner are
kept only as read-only authors of past Messages and Boards; they receive no
login, no Membership, and no identity on the target deployment. Every imported
Automation starts paused. Source Computers and their grants are not kept:
on a Hosted target the Owner gets the default Hosted Computer and imported Bots
are rebound to it; on a Local target Bots are rebound to the Local default
Computer. Provider keys, Vault values, MCP credentials, and SSH credentials
must be entered again on the target Space.

The target must be able to hold more than one Space; a single-Space deployment
refuses the import with a conflict and explains why. An import that fails at
any point removes the new Space's rows, its Home directory, and any uploaded
blobs, so no partial Space appears. The command prints only the new Space's
name, id, and address.

## Backing up and restoring a deployment

An Operator stops the deployment, then runs
`neha deployment backup --data <root> --to <snapshot>`. The snapshot is a
verified directory copy of the Hosting root: the host database, every Space
Home (including each Space's `config.toml`), and a manifest of file sizes,
modes, and SHA-256 digests. Backup probes each Space's lock and refuses a
running deployment; a deployment with no Spaces cannot be detected, so the
Operator must also confirm the service is stopped. `--allow-running` is an
explicit override and may capture an inconsistent database.

The snapshot covers `NEHA_HOME` only. Deployment environment variables
(`NEHA_DOMAIN`, mail, Supervisor token), the compose `.env`, TLS, and Caddy
configuration live outside it and must be backed up separately. External File
stores (S3) are snapshotted by the provider's own tooling; the snapshot records
their configuration but does not copy object bytes. Workers are not
copied; rebuild them after a restore.

Restore with `neha deployment restore --from <snapshot> --data <root>`. The
target must be empty, or `--force` moves the old tree aside first. Restore
verifies every digest before replacing anything. It then ends every Host and
Space Session, account and Space invitation, handoff, Operator token, email
code, Worker token, and Local Computer pairing token. Every Local Computer must
pair again. Accounts, Spaces, Records, Workspaces, passwords, and passkeys
remain.

In a container deployment, run the command on the host while the stack is
stopped, then restore ownership to UID 10001 before starting:

```bash
sudo chown -R 10001:10001 data
docker compose start supervisor space
```

A `--force` restore renames the old tree, so it needs a real host filesystem,
not a bind mount inside a container. Before starting, remove the old Worker
containers that belong to the restored Spaces, filtered by their
`neha.space_id` labels; never remove every `neha.worker=1` container on a host
that runs more than one deployment. Let the Supervisor recreate them after
the deployment starts, following
[container.md](container.md#clean-up-orphan-workers).

## Leaving a Space

A non-Owner Member may leave a joined Space from the Console's **Your Spaces** or with
`neha space leave <address>`. Access and every Session in that Space end
immediately. The root Account, its quota, and the Account's other Spaces and
Sessions stay unchanged. The Space disappears from Your Spaces even when
cleanup is still pending. The Owner cannot leave. Returning requires a new
Space invitation.

Space-side cleanup deletes the Member's Bots, Automations, Vault entries,
personal MCP server and credential slots, and Computers. Shared Pages move to
the Space Owner as read-only while keeping their People, Space, or Group
audience; private Pages are deleted. Pages another Member owns through a shared
Bot are archived read-only instead of disappearing with the Bot. Groups remove
the Member, choose the earliest remaining User manager (or earliest remaining
User) when their Owner leaves, and delete an Ownerless Group without erasing its
message history.

Active and queued Runs stop before that cleanup starts, including Runs another
Member started on a Bot the departing Member owns.

Cleanup is idempotent and retried when the Space opens and in the background.
If it cannot finish immediately, the leave endpoint answers `503` with code
`cleanup_pending` while cleanup continues in the background; a client treats
that as a successful leave. Until cleanup finishes, accepting a new invitation answers
`409` with code `membership_cleanup_pending`. A disabled Space is not opened
just to clean up a departing Member; its cleanup waits for restore or deletion.

## Removing a Member

The Space Owner or an Admin sees every active Member in **Members**. An Admin
removes a Member; the Owner removes a Member or Admin, or runs
`neha user remove <name-or-id> [--yes]` for the selected Space. Removal ends that
person's access and sessions in this Space at once and cleans up their
personal Space resources the same way leaving does. It does not affect their
Account or their other Spaces. The Owner cannot be removed. A removed Member
needs a new Space invitation to return.

If cleanup cannot finish immediately, the deployment answers
`cleanup_pending`: the Member is already removed, access is gone, and cleanup
continues in the background.

## Deleting a Space

A Space Owner may delete an owned Space from the Console's **Your Spaces** or with
`neha space delete <address> --name <name>`. The Owner types the exact Space
name; the deployment then stops serving it, removes it from every Space listing,
and releases the Owner's Space quota at once. Its address stays sealed, so a
new Space cannot reuse it.

The data stays on disk and in the deployment's File store for seven days and is
then removed: the purge stops the Space's Workers, removes its database, deletes
every object under its File store prefix, removes its home, and removes its
Hosting row. A File store that is unreachable keeps the row for the next
maintenance round to retry. Within those seven days
an Operator may restore it with `neha operator space restore <address-or-id>`
or the Restore button in the Console's **Administration** → **Spaces**.
Restoration returns the Space to its Owner,
keeps the address sealed, and ends every old Session, invitation, handoff, and
Worker token, and every Local Computer must pair again; everyone signs in
again, and hosted Workers are recreated when the Space runs.

A Space that was paused when it was deleted comes back active; pause it again
if needed. After the seven days the row, directory, and File store prefix are
gone and restore answers 404. An Operator may release a sealed address with
`neha operator address release <address>`. While a retained Space still holds
the address, release does not make it reusable; after purge it does. Releasing
an address does not restore anything.

## Operator administration

An Operator opens the Console's **Administration** (`/console/admin`). Its tabs
follow the capabilities the Control Plane reports: **Account invitations**,
**Accounts**, **Spaces**, **Models**, **Credits**, and **System**. **Account
invitations** holds the Registration settings and the Account invitation list.
On a single-Space Deployment, **Access** replaces **Account invitations** and
holds the Registration settings; **Spaces**, **Models**, and **Credits** are
not shown. The administration views never show a Space's Record, Files, Vault,
Bots, or Provider keys.

An Operator may disable an Account that is not an Operator. Disabling ends its
root Sessions immediately, cancels its queued and running Runs in every open
Space, and refuses its next sign-in; its Memberships and data stay. Automations
the disabled Account created are skipped with reason `account_disabled` while
it stays disabled. Resuming allows sign-in again and future Schedules run
normally. A trigger missed while a Space stayed open is skipped; if the Space
was not open while disabled, its first open after Resume may run the most
recent due occurrence once.

An Operator may disable a Space. It stops answering and cannot be entered; its
data, address, and Space Owner's Space quota stay. Resuming serves it again. On
a multi-Space Deployment, the **Account invitations** tab lists Account
invitations and creates or revokes one.

The commands are also available as `neha operator admission`, `neha operator accounts`,
`neha operator account disable|resume`, `neha operator spaces`,
`neha operator space disable|resume`, `neha operator space domain set|clear`,
`neha operator space restore`, `neha operator space import`, and
`neha operator address release`.

## What is not here yet

- A disabled Space stays in Your Spaces and cannot be opened. It
  still counts against its Space Owner's Space quota.
- An Account made without email verification cannot use password reset until
  it verifies from a signed-in root session.
- Disabling a Space guarantees it stops serving. Stopping its Workers is
  best-effort; an unreachable Supervisor may leave a container until the next
  cleanup.
- Self-service restore during the seven-day retention is not here yet; an
  Operator restores it from the Console's **Administration** or the CLI.
- Departure does not yet reassign or close the Member's Tasks, Threads, or
  Board cards.
- Deployment-level metrics aggregation, total concurrent Worker caps, and
  per-deployment disk budgets beyond `NEHA_MAX_SPACES` are not here yet.
