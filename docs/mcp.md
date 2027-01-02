# MCP servers

An MCP server gives a Bot tools that the Space calls for it. The Space speaks
the Streamable HTTP transport of the Model Context Protocol and launches no
`stdio` server of its own. A server reached over the network runs elsewhere; the
Space sends the request, records the answer as the action's result, and keeps
the credential in its own Vault.

Computer MCP servers are separate: a Computer's owner configures them
from that Computer's Settings page or on the machine itself, and a Bot reaches
them over the Computer's channel without any Space Vault credential. [Computers](computer.md#computer-mcp-servers)
covers their configuration, CLI, and ready-to-copy templates.

## Connect a server

```bash
neha mcp preview https://docs.example.com/mcp
neha mcp add docs https://docs.example.com/mcp
NEHA_MCP_TOKEN=… neha mcp add docs https://docs.example.com/mcp
NEHA_MCP_TOKEN=… neha mcp add docs https://docs.example.com/mcp --scope user
neha mcp list
neha mcp disconnect docs
neha mcp disconnect docs --clear-legacy-space
```

`neha mcp preview <url>` probes a remote Streamable HTTP endpoint for its
name, description, public tools, and sign-in requirement without recording
anything; any signed-in member may run it when custom MCP URLs are enabled.

The name is unique in the Space, and holds letters, digits, and `-` only. The
address is required: an HTTP address is `https`, or `http` on the Space's own
loopback.

A server that needs no credential can be connected without one.

The Space offers MCP protocol revision `2025-06-18` in its handshake and
accepts a server's negotiated `2025-03-26`, `2025-06-18`, or `2025-11-25`. Every
request after the handshake names the negotiated revision in
`MCP-Protocol-Version`. A server that names no revision, or a revision outside
that window, is refused.

Only an Admin connects a server for the Space. `--scope user` connects a new
server for the signed-in User alone. The credential is always personal: a
Bot owner may add a personal server, or connect an existing Space server with
their own credential, and an Admin adding a Space server also connects it with
their own credential. There is no shared Space credential slot.

`mcp add` registers an HTTP server directly. In the browser client an Admin
adds a Space server as a standard Plugin from its MCP address instead: **Manual
add → Custom MCP** previews what the server publishes, confirms the synthesized
package, and continues to sign-in. The same URL flow is available from the CLI
as `neha plugin preview-url` and `neha plugin install-url`
([Plugins](plugins.md#install-from-a-url)). A Deployment whose Operator turns
off `allow_custom_mcp_urls` refuses a manual URL at both paths; entries from a
public MCP directory and configured indexes stay available. A directory-sourced
URL must match an entry a fresh directory search returns, with the same address
and fixed headers.

**Connect from Chat.** Ask your Primary Bot to connect an external service. It
checks installed and official Plugins first; an official Plugin follows the
usual install-and-bind request. An Admin can install a remote MCP address
outside the official catalog by asking the Primary Bot: one Approval card names
the exact address, the target Bot, whether sign-in is needed, and the tools the
server published, and approving it adds the Plugin and enables it for that Bot.
The card never becomes a lasting allow rule, and Auto review never skips it.
The request accepts one remote MCP address only, never a repository, package,
custom header, or code. An address already installed and enabled in the Space
is reused, keeping its connection; only the Bot binding changes when needed.
A disabled Plugin must be re-enabled in **Settings → Plugins** first. The Space's custom MCP
URL and hostname policies apply.

**Preview or add personally.** A Member can preview an address from the
Primary Bot in a one-to-one Chat, and any Bot in its owner's one-to-one Chat
can offer the same preview card. The card shows the address and opens the
**Settings → Plugins** preview without adding anything: an Admin can install it for the Space,
and a Member can add it personally when custom MCP URLs are enabled. When the
server needs sign-in, connect it in **Settings → Plugins** and return to the same Chat; the
next message can use the new tools, with no new Chat.

An Operator may also restrict new remote MCP server URLs by hostname with
`[mcp] allowed_domains` in `<root>/host/config.toml` (falling back to
`<root>/config.toml`, or `<home>/config.toml` for a Space opened without a
Control Plane) or `NEHA_ALLOWED_MCP_DOMAINS` (a comma-separated list of exact
hosts such as `mcp.stripe.com` or wildcard subdomains such as
`*.corp.example.com`; an explicit empty `NEHA_ALLOWED_MCP_DOMAINS=""` overrides
a file list to unrestricted, while empty comma segments such as `",,,"` fail
configuration loading). When empty (the default), no extra domain restriction
applies beyond transport and egress rules; when set, previewing, probing,
adding, installing a URL or Plugin package with a new or changed MCP server
address, or starting OAuth sign-in for a new server refuses any host outside
the allowlist, while reconnecting, attaching a credential, or updating an
already-registered Space server at the same address stays available.

`mcp add` requires an address and connects an HTTP server. Naming an existing
Space server again attaches your personal credential to it and leaves the
server Space-owned. A new server belongs to the Space unless `--scope user`
makes it personal; only an Admin adds a new Space server. The credential comes
from `NEHA_MCP_TOKEN` or a sign-in the command opens in the browser; it never
comes from the command line. The Space seals it on the machine that runs the
Space and never puts it in the record or a Computer. A Space whose record still
holds an older `stdio` server lists it as not connected and refuses its
discovery and calls with the fixed migration guidance below.

When the server advertises an OAuth authorization server, `mcp add` opens the
browser and Neha keeps the issued credential in the Vault. Neha refreshes that
credential before it expires, so the connection survives restarts and scheduled
Runs. A revoked authorization shows the server as sign-in required until a new
sign-in replaces the credential.

A User-scope server is offered to a Bot only while the Bot acts for that User.
`neha mcp list` prints each server, its scope, who added it, how the Space
reaches it, and whether it can: an HTTP server's address, or — for a historical
`stdio` row — its recorded command line.

An HTTP server without a credential is connected after a successful handshake,
unless its package declared that the server needs a sign-in or the Space or
Deployment configured an OAuth client for it. Publishing protected-resource
metadata alone does not block an anonymous public server such as Context7. An
HTTP server with a credential is connected only when its tool list also
accepts that credential; a token revoked before its recorded expiry therefore
shows as sign-in required, not connected. A historical `stdio` server is always
listed as not connected with the fixed migration guidance.
`neha mcp disconnect <server>` removes only your personal credential from a
server and keeps the server and its Bot enablement; it succeeds even when you
hold no credential. `neha mcp remove <server>` removes the server itself and
every credential stored for it.

Earlier releases could store one Space-shared credential per server. That slot
is retired: calls and listings read only personal slots, and a server that
still holds a retired Space-shared value reports
`legacy_space_credential: true` only to an Admin. The Admin's Plugin connection
section shows one quiet notice with **Clear legacy shared credential**, which
calls `mcp_disconnect` with `clear_legacy_space: true`; an Admin can run
`neha mcp disconnect <server> --clear-legacy-space` instead. Removing the
server or its Plugin clears every credential slot as before.

## OAuth clients

Most remote MCP servers register Neha's client dynamically, so sign-in needs no
configuration. A provider that refuses dynamic registration may accept a Client
ID Metadata Document (below), or need a preconfigured OAuth client instead.

An official remote MCP server that supports neither dynamic registration nor a
Client ID Metadata Document, such as GitHub's, still connects on a personal or
self-hosted Space with a personal access token: through **Use access token** on
the server's Plugin page (which the web client highlights as the primary action
when OAuth discovery reports that a preconfigured client is required, keeping
**OAuth client settings** folded), or `NEHA_MCP_TOKEN` with `neha mcp add`. A
team Deployment can also use personal access tokens, or its Operator can
preconfigure the OAuth client below.

GitHub's remote MCP server is one such provider. In a deployment you control,
create a GitHub OAuth App (GitHub Settings → Developers → OAuth Apps → New
OAuth App) or a GitHub App once, and configure it as the server's OAuth client.
Enter the Redirect URI that `neha mcp oauth show <server>` prints (or the one
shown in the server's OAuth client settings) as the app's Authorization
callback URL. Request the `repo read:user` scopes, and add `offline_access`
when you need refresh tokens. Either confidential token auth method works: the
default `client_secret_basic` and `client_secret_post` are both accepted by
GitHub's token endpoint. If GitHub rejects the RFC 8707 `resource` parameter,
turn it off with `send_resource = false`.

On a Space server, any signed-in member can configure a personal OAuth client
override for their own sign-in, and an Admin can configure the Space's shared
OAuth app (the client, not a shared connection credential):

```bash
NEHA_MCP_OAUTH_SECRET=… neha mcp oauth set <server> --client-id <id> --scopes "<scope>"
NEHA_MCP_OAUTH_SECRET=… neha mcp oauth set <server> --scope user --client-id <id> --scopes "<scope>"
NEHA_MCP_OAUTH_SECRET=… neha mcp oauth set <server> --scope space --client-id <id> --scopes "<scope>"
neha mcp oauth show <server>
neha mcp oauth clear <server>
neha mcp oauth clear <server> --scope user
neha mcp oauth clear <server> --scope space
```

`mcp oauth set` takes `--auth-method none|client-secret-basic|client-secret-post`
and `--send-resource true|false`. `--scope user` targets your personal override
on a Space server (or a personal server's own client); `--scope space` targets
a Space server's shared client and is Admin-only. Omitting `--scope` keeps the
Admin default of `space`, while a member defaults to `user`. An omitted method uses
`client_secret_basic` when a secret is supplied and `none` otherwise, and
`send_resource` defaults to true. A confidential method requires a non-empty
secret from `NEHA_MCP_OAUTH_SECRET`; an explicit `--auth-method none`
configures a public client without reading `NEHA_MCP_OAUTH_SECRET` or
prompting for a secret, and `none` refuses a supplied one. The same options are
in the OAuth client settings for an HTTP server in the **Settings → Plugins** page, and
`mcp oauth show` reports the chosen method and resource switch. The settings
panel offers every member a **My OAuth app** section, while the shared Space
client sits in the Admin-only **Admin settings (Space OAuth app)** section.

`mcp oauth show` prints the client's public metadata and the exact Redirect URI
to register at the provider. The client secret comes from
`NEHA_MCP_OAUTH_SECRET` or a hidden prompt, never from the command line, and the
Space never shows it again.

Neha resolves the OAuth client for a sign-in in this order:
**personal override > Space OAuth client > Deployment client > dynamic registration > Client ID Metadata Document**.
A member's personal override applies only to that member's own sign-in; it is
never shown to other members or the Admin. Every sign-in on an existing Space
server is personal and follows the same order; there is no separate
Space-shared sign-in that skips a member's override.

A Deployment Operator configures a client once for every Space in the
Deployment: in **Console → Administration → Plugins**, with
`neha operator oauth-client`, or as the startup seed in
`<root>/host/config.toml` (falling back to `<root>/config.toml`) for a
Deployment; a Space opened without a Control Plane reads its own
`<home>/config.toml`:

```toml
[[mcp.oauth_clients]]
url = "https://gmailmcp.googleapis.com/mcp/v1self"
client_id = "…apps.googleusercontent.com"
client_secret_env = "NEHA_OAUTH_GMAIL_CLIENT_SECRET"
scopes = "https://www.googleapis.com/auth/gmail.readonly"
```

The Console or CLI override applies to every Space without reopening it, and
`neha operator oauth-client reset` clears the override back to the startup
seed. Removing the last Console-managed client leaves no Deployment client for
new sign-ins until a reset, and a Space's own client or a member's personal
override still wins. Matching
compares canonical server URLs: the host is lowercased, a default port is
dropped, and trailing slashes are ignored.

```bash
neha operator oauth-client list [--json]
neha operator oauth-client set https://mcp.slack.com/mcp --client-id <id> \
  --auth-method client-secret-basic --client-secret-env SLACK_CLIENT_SECRET
neha operator oauth-client remove <id>
neha operator oauth-client reset [--json]
```

The client secret is write-only. `set` reads it from `--client-secret-env
<VAR>`, `--client-secret-stdin`, or a hidden terminal prompt; no command takes
the value as an argument. The Control Plane seals it with the Deployment key
and a per-client binding, and it never enters a Space database, Vault, Record,
or Space backup, nor a log or API response. `list` shows only whether a secret exists, and
an update that omits the secret keeps the stored one. Switching the
authentication method to `none` clears it. Editing a startup seed client in the
Console or CLI first copies the seed clients into the override, so one edit
does not drop the rest.

Neha uses a member's personal override first, then a Space's client, then the
Operator's client for the same server URL, then dynamic registration, and only
when the server publishes no registration endpoint does it use a Client ID
Metadata Document (below). A
public client needs no
`client_secret_env`; a confidential one presents its secret with
`client_secret_basic` unless `auth_method = "client_secret_post"` says
otherwise. A provider that rejects the RFC 8707 `resource` parameter can turn
it off with `send_resource = false` on its entry. A Space view offers the
same method and resource choices; changing either drops the stored credential
the same way changing the client does.

Changing or clearing a personal override drops only that member's own OAuth
credential, so only that member signs in again; the Space and Deployment
clients stay as they were. Changing or clearing a Space OAuth client drops only the
credentials issued to that Space OAuth client, so members signed in with their own
personal override keep their sessions.

Some providers accept dynamic registration only for loopback redirect URIs.
A Local Space serves the browser callback on a loopback address, so its sign-in
works without configuration. A Space served from a public HTTPS address needs a
preconfigured client whose Redirect URI the provider accepts, unless its
authorization server accepts a Client ID Metadata Document.
A command-line sign-in returns the browser to its own loopback callback, so a
server that only accepts a Client ID Metadata Document needs a configured
client for `neha mcp add`, or a sign-in from the browser client on a public
HTTPS Space.

## Client ID Metadata Documents

An authorization server that advertises
`client_id_metadata_document_supported: true` and publishes no
`registration_endpoint` can sign in without a preconfigured client. Neha uses
its own Client ID Metadata Document as the `client_id`: the authorization server
fetches it to learn the public client's redirect URI.

A Space serves the document without authentication at

```
https://<origin>/.well-known/neha-oauth-client/{issuer_key}.json
```

where `{issuer_key}` is the same public issuer-bound path segment the browser
callback uses. The document names its own URL as `client_id`, the Space origin
as `client_uri`, `Neha` as `client_name`, exactly the issuer-keyed callback
`https://<origin>/api/mcp/signin/{issuer_key}/callback` as `redirect_uris`, and
`token_endpoint_auth_method: "none"` with the authorization-code and refresh
grants. It is built from the request origin the rest of the Space uses, carries
no per-flow state, secret, or query string, and is refused on an HTTP or
non-public origin (loopback, private or special-use address ranges, single-label
hosts, and `.local`, `.internal`, or `.localhost` names): the authorization
server could not fetch it there, so such a Space keeps the existing requirement
for a configured client.

PKCE S256 and the RFC 8707 `resource` behave as in any other sign-in. The stored
credential records the metadata document URL as its `client_id` with no client
secret; a refresh presents that `client_id` with no authentication, so a token
that expires or is refused renews without a registered client or secret.

## Protected resource metadata

Discovery reads the RFC 9728 document for the MCP server at
`/.well-known/oauth-protected-resource{path}`. When that path-scoped address
answers `404 Not Found` and the `401` challenge named no `resource_metadata`
URL, discovery falls back to the origin-root
`/.well-known/oauth-protected-resource`. Any other failure at the path-scoped
address — a timeout, a policy refusal, another status, or a document that does
not describe the server — ends discovery with its own error rather than trying
the root. Both addresses are fetched without following redirects under the
deployment's outbound policy and must name the server as their `resource`. A
metadata URL the challenge names is authoritative: discovery fetches only that
address and never falls back.

## Plugin servers

A Plugin brings Streamable HTTP MCP servers only. An entry in its `mcp.json`
that declares `type: "stdio"`, or a host `.mcp.json` entry shaped with
`command`, is skipped with the fixed migration guidance instead of being
registered. The sentence names the three supported paths: a cloud service
connects through a remote HTTP or OAuth MCP server, a stateless short script
belongs in Skill scripts, and a long-running local tool belongs in Computer MCP.
The report never repeats the entry's command, arguments, environment, or key,
and the rest of the Plugin still loads. [Plugins](plugins.md) covers how a
Plugin brings a server, and
[Computers](computer.md#computer-mcp-servers) covers Computer MCP.

A record written before the retirement still opens: its `stdio` server appears
in `neha mcp list` and the **Settings → Plugins** view as not connected with the same fixed
sentence, and its discovery and calls are refused with that sentence rather than
launching a process. `neha mcp add` requires an HTTP address, so no command
attaches a credential to a `stdio` server any more.

## Give the tools to a Bot

```bash
neha bot mcp enable <bot-id> <server-id>
neha bot mcp disable <bot-id> <server-id>
```

A shared non-Primary Bot in a multi-member Space can also hold its own static
credential for an enabled Space HTTP MCP server. The Bot's owner sets it in the
Bot's **Tools & credentials** page or from the CLI:

```bash
neha bot mcp credential set <bot-id> <server-id> --token-stdin
neha bot mcp credential clear <bot-id> <server-id>
```

The token comes from `--token-stdin`, `--token-file`, `NEHA_MCP_TOKEN`, or a
hidden prompt and is never an argument. That Bot's Runs prefer its own
credential over each acting User's personal credential, so a group member
without a personal sign-in can still trigger the shared Bot. The Bot's Tools
page shows a quiet **Bot identity** badge to the owner and shared readers.
Personal mailbox plugins (`gmail` and `fastmail`) stay on the acting User's own
sign-in, and the credential is cleared when the Bot or its server is removed.
For a team-wide public Bot, have the Space Owner create the Bot: a Bot owned by
an ordinary member is deleted when that member leaves the Space.

The Bot calls a server's tool as `mcp__<server>__<tool>`. A name the Model could
not take is folded to letters, digits, `_`, and `-`, and a folded or too long
name carries a hash of the server and the tool. A tool the server no longer
offers is not offered to the run.

## In the browser client

**Settings → Plugins → Installed** lists the MCP servers the Space and you hold, the installed
Plugins, and the Bots that use each server. Every signed-in User can browse
**Settings → Plugins** and read their details.

A server row shows its connection state and where it comes from: an HTTP
server's address, or — for a historical `stdio` row — its recorded command
line and working directory. Installed also lists custom MCP servers and Skills.

| Reason | Label | Meaning |
| --- | --- | --- |
| `auth_required` | Sign-in required | The server needs authentication |
| `unreachable` | Connection failed | The server cannot be reached |
| `failed` | Connection failed | The connection or protocol failed |

An HTTP server that needs no credential connects after a successful handshake. A
server that needs authentication shows Sign-in required until the User signs in
or supplies an access token. A network or protocol failure shows Connection
failed. The row offers Retry when the reason is `unreachable` or `failed`.

An OAuth connection stays connected while its refresh succeeds. When the
authorization server refuses a refresh, the row shows Sign-in required and
offers Sign in again; the Bot reports the same state instead of claiming the
server is absent.

A connected server with your personal credential always offers **Sign in
again** and **Replace token**, plus **Disconnect**. An unconnected server whose
discovery requires a preconfigured OAuth client shows **Configure OAuth app**
with **Use access token** (or **Replace token** when a credential is already
stored) as the secondary choice; GitHub and custom servers open the
access-token form automatically instead of **Sign in**.
Disconnect confirms inline, removes only your own credential, and keeps the
server and its Bot enablement. Admins and members see the same controls. When a
server still holds a retired Space-shared credential, an Admin also sees one
quiet notice with **Clear legacy shared credential**.

An Admin adds a Space HTTP server from its MCP address: the header's **Add**
action (or **More actions → Manual add → Custom MCP**) asks for the address and
an optional name, previews the server's name, icon, description, public tools,
and sign-in requirement, and adds the synthesized Plugin after confirmation. A
personal Local Deployment keeps the same URL preview and synthesized Plugin
flow. A Member's personal server probes the URL first to show its suggested
name, tools, and sign-in requirement before adding or signing in, opens the new
server in Installed, and enables it once for a single owned Bot (or the Bot
whose settings opened **Settings → Plugins**). When the Deployment's Operator
disables custom MCP URLs, the form is hidden and says directory and index
packages remain available.

When the Deployment enables a public MCP directory, **Settings → Plugins → Discover** offers **Search
public MCP directory**. A search runs only when submitted, needs at least three
characters, and labels each result as an official verified domain, an official
publisher, or a community registry entry. Choosing a result previews the live
server before an Admin confirms the install; every signed-in member may search.
[Plugins](plugins.md#search-the-public-mcp-directory) covers the directory
settings and adapters.

The token goes to the Space in that one command: the page clears the field,
never shows the token again, and says whether the Space can reach the server.

On a Space server, any member opens a server's OAuth client settings to
configure or remove their own OAuth app and to read and copy the Redirect URI;
an Admin also sets or clears the Space's shared OAuth app there. A personal
server's owner configures that server's client the same way. Connections
themselves are always personal; the Space OAuth app is only a fallback client
for sign-in. A submitted secret is cleared from the field and never shown again.

Each server row carries a switch for each Bot the reader owns. Plugin details
use the same personal credential and Bot controls.

The Tools section of Plugin details lists each connected server's tools by name
and description. Before connection, it asks the User to connect the server to
view its tools. The list is read-only.

Only an Admin installs, updates, removes, enables, or disables a Plugin. A Bot
uses a server only when its owner enables it.

## Specialized research servers

Built-in web search covers DeepSeek Search, Tavily, Brave, and SearXNG, and `web_fetch` reads pages. A specialized research API such as Exa or Firecrawl reaches a Bot through that provider's official MCP server, connected like any other MCP server or Plugin. Neha does not bundle or preconfigure third-party search credentials, so the connection uses the same credential, approval, and record paths as any other MCP server. [Web search and page reading](web-search.md#research-with-search-and-page-reading) covers how a Bot searches, reads, and cites pages.

## Approvals

A tool that writes asks the acting User before every call until they Always
allow it. A tool the server declares read-only, whose name the Space also reads
as a read, runs without asking. The card names the server and the tool it
calls, includes up to six scrubbed top-level `key: value` parameter lines when
arguments are present (failing closed to the header alone if any key or value
matches a secret or cannot be verified), and binds the answer to them: a server
whose tool list changes cannot make the answer run another tool. An Always
allow writes a lasting Allow rule for that server's tool, and every Bot the
User owns that has the server enabled uses it.

```bash
neha approval rule add --bot <bot-id> --effect ask --tool search --server docs
```

An Approval rule for a server's tool names the server and the tool's original name, and carries
no prefix. [Approvals](approvals.md#lasting-approval-rules) covers the rest of the Approval rule
commands.

## What reaches the record

An action records the server's id and the tool's original name, never the name
the Model sees, so an Approval rule, a Card, and an Action name one tool the same way.
Text enters the answer as text, an image as a File in the Chat, and anything
else as JSON text. A server that fails to answer leaves its tools out of the
run and the other servers and Skills usable. A public HTTP server can be called
without a credential.

A Bot reads an enabled server that discovery could not reach as its name and
one fixed reason. The Bot asks the user to reconnect it in **Settings → Plugins** and does not
claim it has no such tool.

Each HTTP MCP server accepts up to 512 tools across at most 32 pages; a larger
catalog stops cleanly and marks the server as truncated in the Bot's catalog
and tool listings rather than failing the whole server. Successful Run
discoveries are cached in memory for 30 seconds per server and acting User and
invalidated immediately on any credential, server, or Plugin change. Read-only
discovery probes (`initialize` and `tools/list`) retry at most once on a short
HTTP 429 (`Retry-After <= 2s` or absent) or transient `502`/`503`/`504` within
the call timeout; `tools/call` and `resources/read` never auto-retry. When a
Bot has more than 20 MCP tools, `load_tools` searches across split identifiers
(such as `snake_case` and `camelCase`), descriptions, and up to 32 top-level
input-schema property names, ranking exact all-term matches first and falling
back to partial term coverage when a multi-term query has zero exact hits.

A tool may declare an MCP App: a `ui://` resource that the Space reads when
the tool runs, stores as a File in the Chat, and records as an `app` card on
the Bot's message. The browser renders it in a frame that shares no origin
with the Space, under the server's content-security policy (or a restrictive
default when it declares none), and relays the app's messages into the Chat
and its links through the browser. The app cannot reach the Space's session
or a credential, and the Model still receives the tool's text result.

The Space records an app's policy on its Card up to 6 KiB. A larger policy
falls back to the restrictive default. The default and every declared policy
grant the app three local capabilities: `blob:` workers, `blob:` images and
media, and `'self'` and `data:` fonts. These capabilities add no network
access. A Card's policy admits only the origins the server declares, and
never allows `'unsafe-eval'` or `blob:` scripts, frames, or base URLs.

An app talks only to the server that made its card. It calls that server's
app-visible tools with `tools/call` and reads that server's `ui://` resources
with `resources/read`. The Space relays both with the reader's own credential,
never with the credential of the Account that sent the message.

The card asks for confirmation before the Space calls a tool that declares
`destructiveHint`. A server that needs authentication shows a quiet connect
hint in the card, with a control that opens **Settings → Plugins**. The Space refuses a
resource outside `ui://`.

The card starts inline in the Chat with a quiet expand control. The reader
or the app may expand it to fullscreen and return, with a quiet exit control
or Escape, without losing the app's state.

The host context carries the standardized MCP Apps style variables, resolved
to concrete values for the reader's current light or dark theme, and a theme
change pushes a host-context update to the app. The bundled font files are
never sent: `styles.css` is omitted, and the sans and mono font variables use
system stacks.

An app may also send its latest state to the Model with
`ui/update-model-context`. The host keeps it while the card is mounted and
attaches it to the next Message sent in that Chat — or in that same Thread
inside a Group — so the Bot answers about what the app shows after the
reader's edit. A new top-level Group Thread never inherits another Thread's
app state, and the state never appears as a Chat Message.
