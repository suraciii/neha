# Plugins

A Plugin adds MCP tools, Skills, or both to Bots. It is a directory that
follows version 1.0.0 or 1.1.0 of the Agent Plugins specification: a
`plugin.json` manifest, Skills under `skills/`, and, when it has MCP servers,
`mcp.json`. A Plugin with no root `plugin.json` may name its manifest in
`.claude-plugin/plugin.json` or `.cursor-plugin/plugin.json`; those manifests
are read as data only.

Installing one is reading it. Nothing in a Plugin runs while it is installed,
and removing it leaves the record's history as it was.

## Built-in official index

Neha embeds a read-only official index with the identifier `builtin://official`.
It needs no configuration and is enabled by default. Its initial entries are
Coding, Context7, draw.io, Email, Excalidraw, Fastmail, GitHub, Gmail, Linear,
Notion, Office, and Sentry.

Each entry is an official first-party Plugin: a remote Streamable HTTP MCP
server, or a pure Skill Plugin with no server. Coding, Email, and Office are
pure Skill Plugins. Coding is in the Development category and adds the
`coding` Skill for installing, configuring, and running local coding-agent
CLIs. Email is in the Communication category and adds the `email` Skill with
`mail-read` and `mail-send` scripts for any IMAP/SMTP mailbox through
`himalaya`; its `mail-send` calls always ask and use the editable outgoing
draft card. Office is in the Productivity category and adds the `office` Skill
with `pptx.md`, `docx.md`, `xlsx.md`, and `pdf.md` references for creating,
editing, and validating Word, PowerPoint, Excel, and PDF files with Python.
Before the Office Plugin is installed, a Bot still sees the read-only
`office` Skill on demand unless an enabled Skill has the same name; installing
the Plugin records its own `office` Skill, while the embedded fallback stays
available until that recorded Skill is enabled for the Bot. The Plugin's
ordinary Bot enablement then decides which Bots use the recorded Skill;
disabling the Plugin hides the fallback for the Space so the explicit choice
stands. Removing the Plugin restores the built-in fallback. draw.io and
Excalidraw are in the Design category. Built-in entries use the same
validation, digest, preview, and installation path as external entries. They
need no network request, and external archive rules do not apply to them.

GitHub is in the Development category and brings the official GitHub remote MCP
server at `https://api.githubcopilot.com/mcp/` for issues, pull requests,
reviews, checks, and repositories, plus the `github` Skill for reading,
triaging, and summarizing them. The Plugin pins the server to the
`context`, `repos`, `issues`, `pull_requests`, and `users` toolsets, and the
Skill forbids the file-editing, pull-request creation, and Copilot delegation
tools: code work —
reading, editing, pushing branches, and opening pull requests — goes through
the `coding` Skill and a coding agent on a Computer
([Computers](computer.md#use-an-installed-coding-agent-cli) covers GitHub
access there). GitHub's authorization server supports neither dynamic
registration nor a Client ID Metadata Document, so browser sign-in needs a
configured client. A personal or self-hosted Space can connect the server with
a fine-grained GitHub personal access token through **Use access token**, and
an Operator can preconfigure a GitHub OAuth App client for a team
([MCP servers](mcp.md#oauth-clients) covers both paths).

An Operator manages a Deployment's catalog in **Console → Administration →
Plugins** or with `neha operator plugins`. The same settings can seed a
Deployment in `<root>/host/config.toml` (falling back to `<root>/config.toml`):

```toml
[plugins]
builtin_index = true
hidden_builtins = ["linear"]
indexes = ["https://plugins.example.com/neha"]
trusted_indexes = ["https://plugins.example.com/neha"]
sources = ["https://github.com/acme/"]
```

`hidden_builtins` keeps named built-in Plugins out of Discover and out of
installation from the built-in directory without disabling the rest.
Disabling `builtin_index` hides the whole built-in directory. Either setting
leaves already installed Plugins unchanged.

A Console or `neha operator plugins set` change applies to every Space in the
Deployment on its next command without a restart.
`neha operator plugins reset` clears the Console override and returns to the
start-up configuration. A Space opened without a Control Plane reads its own
`<home>/config.toml`.

An installed official built-in Plugin follows Neha releases. After a Neha
upgrade, each one takes the built-in content of the running release when the
Space opens, as long as that content removes no Skill or MCP server and
changes no server address. The sync keeps the Plugin's enabled or disabled
state, its Bot bindings, its Vault credentials, and its Approval rules, and
its version is the Neha release version; the embedded manifests omit the
optional manifest `version` field. When the new content removes a Skill or a
server, changes a server address, or cannot be applied, the Plugin keeps its
current content and an Admin sees **Update** for a manual decision. Setting
`builtin_index = false` skips the sync for every built-in Plugin, and a
`hidden_builtins` entry skips it for that Plugin. The sync installs no
built-in Plugin that is not installed and leaves an external Plugin with
the same name alone.

## Allow a source

A Space installs an external Plugin only from a source the Deployment allows
in its `[plugins]` settings: the startup seed, Console, or
`neha operator plugins set --add-source <prefix>`:

```toml
[plugins]
sources = [
  "https://github.com/acme/",
  "https://codeload.github.com/acme/",
  "/srv/neha-plugins/",
]
```

Each entry names a repository URL or a directory the Space may install from,
and covers that source and what is below it: `https://github.com/acme/` allows
any repository under that URL, and `/srv/neha-plugins/` allows any Plugin
directory under that path. A GitHub archive redirects to `codeload.github.com`,
so a GitHub source needs both entries; every redirect is checked against the
list.

A directory source is a plain path: `file://` is not a repository scheme, and a
`file://` source is refused. A directory is resolved before it is matched and
then read through its opened handle, so a swapped symlink cannot lead outside
an allowed directory. Directory sources are supported on Linux only; on any
other platform, macOS among them, the Space refuses one with an error, and a
Plugin must come from a repository there.

With no `[plugins]` section, no external source is allowed. The built-in index
remains available. A source list change takes effect on the next command; a
configuration-file change applies at the next start.

An archive fetch obeys the Deployment's outbound policy: it refuses private or
loopback destinations where the policy admits public endpoints only, ignores
ambient proxy variables, and uses any configured Deployment outbound proxy.

## Install

```bash
neha plugin install \
  https://github.com/acme/reports@3f2a1c9d8e4b5a6f7c8d9e0f1a2b3c4d5e6f7a8b
neha plugin install ./reports-plugin
```

A repository source is `<url>@<commit>[#<subdir>]`: the commit is required,
and names the immutable object id of the commit to read, 40 or 64 lowercase
hexadecimal characters. A branch or tag is not a commit, and is refused. The
Space downloads `{url}/archive/{commit}.tar.gz`. The commit and the Plugin's
digest are what the record keeps.

`#<subdir>` optionally names a Plugin directory inside the repository, as in
`https://github.com/acme/repo@<commit>#plugins/weekly`. The subdirectory is a
non-empty relative path of `/`-separated components of letters, digits, `.`,
`_`, and `-`, with no empty, `.`, or `..` component and no backslash;
components may repeat, so `plugins/github/github` names a Plugin. Anything
else is refused. The Space streams the archive, strips the one wrapper
directory the archive shares, and then reads only the files under the
subdirectory, re-rooted at the Plugin root. Entries outside the subdirectory
are neither buffered in memory nor reported in the skipped list; only entries
under it count toward the Plugin limits (200 files, 256 KiB per file, 1024
entries, and 4 MiB in total). The whole archive stream is bounded at 32 MiB
and 10,000 entries, so a large monorepo does not fail or exhaust memory
because of its siblings. A subdirectory the archive does not hold is refused
whole, with no partial Plugin. A root source keeps the identity
`repository:<url>`, while a subdirectory source has its own identity
`repository:<url>#<subdir>`, so the root Plugin and a Plugin in a subdirectory
of the same repository never collide or update each other. The allow list
still covers the repository URL: the subdirectory lives inside the archive
that URL names.

A directory source is read where it is and gets no commit: use it for a Plugin
you built yourself, not for one to distribute.

The install first prints what the Plugin would bring now: its name, version,
digest, source, servers, skills, and every part it would skip and why. It then
installs the Plugin and prints its id. A source that changes between the report
and the install is refused, and an install that brings a different set than the
report showed prints that difference. An invalid `plugin.json` rejects the
whole Plugin. An invalid skill, an invalid server entry, an unsupported
transport, or a name already taken is skipped and the rest of the Plugin
loads.

A Plugin can declare the Neha versions it supports. The Space refuses to
install a Plugin outside that range and prints the range.

## Manifest versions and host manifests

The Space reads Agent Plugins 1.0.0 and 1.1.0. Version 1.1.0 adds the optional
`displayName`, `privacyPolicyUrl`, and `termsOfServiceUrl` manifest fields;
each is validated as text. The `$schema` of `mcp.json` must name the same
version as the `plugin.json` manifest: a 1.0.0 manifest pairs with 1.0.0
`mcp.json`, and a 1.1.0 manifest with 1.1.0. A mismatched `mcp.json` disables
only MCP and is reported as skipped. Fields outside the manifest's version are
reported and ignored, as before.

When the Plugin has no root `plugin.json`, the Space reads
`.claude-plugin/plugin.json` or `.cursor-plugin/plugin.json` as read-only data
compatibility. When both exist, Claude comes first and Cursor is reported as
skipped. Their conventional `name`, `version`, `description`, `author` (a
string, or an object whose `name` is the author), `homepage`, and `keywords`
fields become the same manifest, keeping the same name, version, and text
validation rules. Every other manifest field is reported as an unknown field,
and every file outside the Neha Plugin shape — `skills/` and `mcp.json` — is
reported in skipped. That includes host-only `hooks/`, `rules/`, `.lsp.json`,
`commands/`, `agents/`, and other data: none of it is executed or registered.
The Plugin still loads Skills from `skills/` and MCP servers from `mcp.json`;
either supported `mcp.json` version is accepted for a host manifest. When a host
manifest is used and the Plugin has no root `mcp.json`, a root `.mcp.json` in
the Claude/Cursor style is read as data: its `mcpServers` entries use the same
safe URL and header rules and need no `$schema`; unknown fields and invalid
entries are reported in skipped, and a `stdio` entry is skipped with the fixed
migration guidance below. Host hooks and commands remain reported and are never
read or executed. When a
root `plugin.json` exists, it wins and a host manifest beside it is reported
and ignored. A Plugin with no manifest at any of those locations is refused.

`neha plugin show <source>` prints the same report without installing anything;
only an Admin may read a source. `neha plugin show <plugin-id>` prints the page
of an installed Plugin.

The Space stores each installed Plugin's archive in its File store as
`plugins/<digest>.tar.gz` and pins that digest in the record. The limits
are 200 files, 256 KiB per file, 1024 entries in all (files and directories),
and 4 MiB for the Plugin; a Plugin above any of them is refused with a
report.

Installing a Plugin with an existing name updates it in place. The update
aligns components only when the Plugin source is unchanged: the same built-in
directory, external index base, repository source, or directory source.

| Component | Identity required to keep its id |
| --- | --- |
| HTTP server | Same name and URL |
| Skill | Same name |

Matching components keep their Vault credentials, Bot bindings, and Approval
rules. A source change removes every old component and adds every new component.
A server whose connection identity changes is also removed and added again. A
historical `stdio` server is never matched by a new Plugin: the new HTTP
server is a different server and takes a new id.

The old credentials, Bot bindings, and Approval rules do not migrate to
replacement components. Reconnect the server, enable it for Bots again, and
approve its tools again. Components removed by the new version lose their
Bot bindings, Approval rules, and any stored credentials.

## Install from a URL

An Admin can install one remote Streamable HTTP MCP server by its address,
with no index or repository:

```bash
neha plugin preview-url https://mcp.example.com/mcp
neha plugin install-url https://mcp.example.com/mcp \
  --name drawio --yes
```

`--from-public-directory` marks a preview or install as claimed by an enabled
public directory entry; the Space still re-runs the directory search and
verifies that the directory offers the exact address and its fixed headers
before accepting the claim. The CLI reads the matching entry's published
metadata and safe fixed headers from the directory itself; `--directory-query`
(requires `--from-public-directory`) supplies the search hint when the
endpoint's host or the plugin name would not find the entry. `--header 'Name:
value'` (repeatable) may pin or override those headers explicitly while keeping
the directory's metadata, and the preview reports which headers it will send
without printing their values.

The preview reads what the server says about itself: an MCP handshake for its
name, version, description, website, icon, and public tool list; a server card
at `/.well-known/mcp/server-card.json` when it publishes one; the protected
resource metadata when it refuses the anonymous handshake with 401 or 403; and
the homepage of the endpoint's registrable domain when its name, description,
or icon is still missing. An unreachable server does not block the install:
the preview answers a clean name derived from the host. Every probe request
obeys the Deployment's outbound policy and has a four second budget; MCP and
server-card probes follow no redirect, while a homepage fetch may follow at
most two redirects on the same registrable domain. Server cards and metadata
are read up to 64 KiB, homepages up to 256 KiB, and icons up to 128 KiB. An
icon is validated as an image; a hostile SVG is refused.

The preview synthesizes the Plugin the install would add and states it: the
name, version, description, homepage, icon, digest, target address, the fixed
headers (never their values), the tool summaries, the sign-in requirement, and
the protected resource's name and documentation link. `--name` overrides the
discovered name with a name the Plugin rules accept. Nothing is recorded until
you install.

`plugin install-url` reads the preview, prints the same facts, asks a terminal
to confirm, and installs the exact inputs and digest the preview stated. For a
script, `--yes` is the explicit answer; with no terminal and no `--yes` the
command refuses before anything is recorded. The installed Plugin is the same
standard Agent Plugin an index or archive yields, so the Admin sees it in
Plugin details, connects its sign-in, and enables it for Bots as usual. Its
source is the MCP address and its identity is `url:<normalized address>`, so a
newer version from the same address updates it in place and a same-name
Plugin from another source replaces its components. `plugin preview-url`
prints the same preview without installing anything. Only an Admin may preview
or install a URL Plugin for the Space. An Admin can also install one remote
MCP address by asking the Primary Bot in Chat; the one-time Approval card
installs the Plugin and enables it for the chosen Bot, and a one-to-one
preview card opens a URL preview without adding anything. [MCP servers](mcp.md#connect-a-server)
covers the Chat flow.

The Deployment's `allow_custom_mcp_urls` policy (default on) gates this flow,
and `[mcp] allowed_domains` / `NEHA_ALLOWED_MCP_DOMAINS` can additionally
restrict which MCP server hostnames URL flows and package installs may target
([MCP servers](mcp.md#connect-a-server)).
When an Operator turns it off, a manual URL preview or install is refused with
`Forbidden`. A URL claimed as directory-sourced is accepted only after the
Space re-runs the enabled public directory's search — for at most three
candidate queries: the search hint the browser carried, the address's host,
and the plugin name — and finds an entry with the same normalized address and
the same fixed headers. A URL or other headers the directory did not return
are refused. Plugins from configured indexes stay available, and the browser
client hides the custom URL form. Members can still click any public directory
result to preview its published tools and sign-in requirements; when
`allow_custom_mcp_urls` is on they may add it personally, and when it is off
the preview explains that an Admin installs directory plugins for the Space.
Once a plugin or personal MCP server is connected and enabled for a Bot, its
detail panel offers **Try with {Bot}** to open that Bot's Chat with a starter
draft.

## Search the public MCP directory

An Operator may let a Space search a public MCP directory on demand:

```toml
[plugins]
public_directory_kind = "integrations_sh"
public_directory_url = "https://integrations.example.com"
```

`neha operator plugins set --public-directory integrations-sh
--public-directory-url https://integrations.example.com` sets the same values.
A public directory is off by default: opening Plugins, browsing indexes, or
starting a Space never contacts one. The directory's kind and address come
from the same Deployment snapshot as the rest of the plugin catalog, so a
Console change applies on the next command without a restart.

When enabled, Discover shows **Search public MCP directory**. A search runs
only when the reader submits a query of at least three characters; typing does
not send one. The two adapters read:

- `integrations_sh` calls `GET <base>/api/search?q=<query>&limit=8`, keeping
  only `mcp` surfaces whose URL is served by the entry's own domain over
  HTTPS.
- `mcp_registry` calls `GET <base>/v0.1/servers?search=<query>&limit=10`,
  keeping active, latest servers with a `streamable-http` HTTPS remote.

The search obeys the Deployment's outbound policy with a four second timeout
and a 256 KiB body limit. Results state their verification: **Official domain
verified** when the MCP address is on the entry's own verified domain,
**Official publisher** for an official namespace whose address is elsewhere,
and **Community registry** for a community publication such as `io.github.*`.
The Space clips the entries it returns and drops any whose configured headers
could carry a credential or that the client itself supplies.

Every signed-in member may search the public directory and preview a result.
An Admin previews a result through the URL plugin flow with the directory's
published version, description, homepage, headers, and sign-in flag as hints,
states the live probe's facts, and installs only the pinned digest the Admin
confirmed; the installed Plugin's source is the MCP address and its identity
is `url:<normalized address>`. A Member previews a result through
`mcp_preview_url` and may add it personally when `allow_custom_mcp_urls` is on,
or reads an Admin-required notice when `allow_custom_mcp_urls` is off. A
directory entry stays installable for an Admin while `allow_custom_mcp_urls` is
off because the Space confirms it against a fresh directory search; a manual
URL does not.

## What a Plugin brings

Each `streamable-http` server in `mcp.json` joins the Space's servers under the
name `<plugin-name>-<key>` with the fixed headers the Plugin configures. Space
no longer launches `stdio` servers, so an entry that declares `type: "stdio"`
(or a host `.mcp.json` entry shaped with `command`) is skipped as one server
and reported with the fixed migration guidance. A Plugin carries no credential:
an HTTP server that configures a header
that could carry one (`Authorization`, `Cookie`, `Set-Cookie`, or a name
holding `auth`, `token`, `key`, `secret`, `password`, or `credential`) is
skipped with a report, and the rest of the Plugin loads. A header the Space
generates (`Accept`, `Content-Type`, `MCP-Session-Id`, the protocol version,
`Host`, `Content-Length`, `Transfer-Encoding`, `Connection`, `Accept-Encoding`,
`User-Agent`, and every other `Proxy-*` header) is dropped with a report so
the Space's value always wins. The rest of the headers are sent with every
request, including discovery.

An HTTP server without a credential is discovered with a handshake. A successful
handshake connects it and offers its tools. Otherwise it remains listed as not
connected.

Any member attaches their own personal credential with
`NEHA_MCP_TOKEN=… neha mcp add <server-name> <server-url>`, or signs in or
supplies an access token from the Plugins view in the browser. An Admin adding
a Space server also connects it with their own credential; other members
connect their own. Once attached, the token reaches the server with the
configured headers and never comes from the Plugin.

A skipped `stdio` entry is never registered, and its report names none of the
Plugin's command, arguments, environment, or entry key. The report carries the
same fixed sentence the Space shows for a historical `stdio` server: connect a
cloud service with a remote HTTP or OAuth MCP server, use Skill scripts for a
stateless short script, or use Computer MCP for a long-running local tool. A
Plugin whose `mcp.json` holds only `stdio` entries therefore installs its Skills
(if any) and no servers. A record that already holds a `stdio` server still
opens: the server is listed as not connected, its discovery and calls are
refused with that sentence, and `neha mcp add` requires an HTTP address.
[Computers](computer.md#computer-mcp-servers) covers Computer MCP tools.

Each Skill in `skills/` is added for the Space. Its name, its description,
its body, and its scripts are recorded; its scripts run only as a Bot's
action, after the same approvals a Skill you add yourself gets.

A Plugin can declare safety metadata for those scripts under
`extensions["ai.neha"].scripts` in `plugin.json`. Keys name a script as
`<skill-directory>/<file>`, such as `email/mail-send.sh`; each value is an
object whose fields are optional:

```json
{
  "extensions": {
    "ai.neha": {
      "scripts": {
        "email/mail-read.sh": { "externalRead": true, "readOnly": true },
        "email/mail-send.sh": {
          "alwaysAsk": true,
          "outgoingDraft": {
            "source": "email",
            "kind": "email",
            "flags": { "to": "--to", "subject": "--subject", "body": "--body" }
          }
        }
      }
    }
  }
}
```

- `externalRead: true` marks the Run as exposed to external content after the
  script runs, as if it had read remote mail, so later writes cannot run on
  that taint alone.
- `readOnly: true` declares that every run of the script only reads and changes
  nothing. Its Approval card drops the irreversible warning, and external
  content the Run read earlier does not raise an extra review card for it
  alone. It is not a way around approval: the script still follows the
  machine's own policy, the first-use and first-run rules, and every lasting
  rule, so an explicit `Ask` rule still asks, and an unattended Run, or a
  scheduled Run under Auto review, still skips its external-taint card while
  the machine's `Ask every time` policy and the script's first run keep
  theirs. The
  declaration covers the
  exact script bytes the manifest described, so a changed script needs a new
  declaration. It may be combined with `externalRead: true`. It cannot be
  combined with `alwaysAsk: true` or `outgoingDraft`: such a declaration is
  reported in the install's skipped list, forces an ordinary Approval card,
  and ignores `readOnly`.
- `alwaysAsk: true` makes every run wait for an Approval card, with no lasting
  allow and no Auto review shortcut, on both Hosted and Local Computers.
- `outgoingDraft` declares that the script sends an outgoing message and maps
  the canonical fields (`to`, `subject`, `body`) to the script's `--flag`
  names. Every call then waits on the editable outgoing draft card, where the
  User edits those fields before choosing **Send**; a script with
  `outgoingDraft` always asks. `kind` is `email`, `message`, or `post`. A
  `post` draft may omit the `to` mapping: its card then hides the recipient
  field, edits the body and a mapped `subject`, and offers **Publish** without
  a recipient. A `message` or `post` draft must map and fill a non-empty `body`;
  an `email` or `message` draft, and a mapped-`to` `post`, still needs a recipient.
- A declaration that is malformed, names an unknown field, or carries an
  unparseable `outgoingDraft` is reported in the install's skipped list and
  forces an ordinary Approval card instead of silently allowing the script. A
  non-boolean `readOnly`, or `readOnly` beside `alwaysAsk` or `outgoingDraft`,
  is treated the same way: `readOnly` is ignored and the stronger gate stays.
- `extensions["ai.neha"].mcpOutgoingDrafts` maps an MCP server's tool name to
  the same draft shape with `keys` naming its JSON argument fields, so an
  editable draft card can cover an MCP tool whose call carries the mapped
  fields. The same `kind` and recipient rules apply.

A Bot uses a Plugin's servers and Skills only when its owner enables them:

```bash
neha bot mcp enable <bot-id> <server-id>
neha bot skill enable <bot-id> <skill-id>
```

The owner of a shared non-Primary Bot in a multi-member Space can also give it
its own static credential for one enabled Space HTTP MCP server from the Bot's
**Tools & credentials** page, or with
`neha bot mcp credential set <bot-id> <server-id>` and
`neha bot mcp credential clear <bot-id> <server-id>`. That Bot's Runs then call
the server with the Bot identity instead of the acting User's personal
credential; personal mailbox plugins (`gmail` and `fastmail`) stay with each
acting User's own sign-in.
For a team-wide public Bot, have the Space Owner create the Bot: a Bot owned by
an ordinary member is deleted when that member leaves the Space.

The Primary Bot can bind installed Plugins and Skills to a Bot it creates or
updates, so a dedicated Bot can start with the capabilities the User asks for.
An Admin's same request can also install an uninstalled official built-in
Plugin; one Approval card covers the install and the binding, without a trip
to the Plugins page. An Admin can also install one remote MCP address from
Chat through the Primary Bot: the one-time card adds the Plugin and enables it
for the target Bot; the request accepts no repository, package, or custom
header, and reuses an address already installed and enabled in the Space.
[MCP servers](mcp.md#connect-a-server)
covers the address flow, the one-to-one preview card, and sign-in.

## What a Plugin shows

A Plugin can declare what the client shows under `extensions["ai.neha"]` in
`plugin.json`:

```json
{
  "extensions": {
    "ai.neha": {
      "icon": "assets/icon.png",
      "preview": "assets/preview.webp",
      "engines": { "neha": ">=2026.12.0" },
      "setup": {
        "credential": "himalaya-password",
        "prompt": "Connect my mailbox for the email plugin: run mail-read init, then ask me for the password in a secure credential card."
      }
    }
  }
}
```

`icon` and `preview` name files inside the Plugin. Each is an SVG, PNG, JPEG,
or WebP image whose bytes agree with the extension, and is at most 256 KiB. The
icon and the preview image are optional. A declaration the Space cannot use is
reported as a skipped part and the rest of the Plugin loads.

`homepage`, when the manifest declares one, is shown as a link only when it is
at most 2048 bytes and an HTTPS address with a host, or an HTTP address on a
loopback host; otherwise it is reported and left out rather than clipped into
an address the Plugin never declared.

`engines.neha` is a SemVer range in Cargo's comparator form: a comma-separated
list such as `>=2026.12.0`, `^0.1`, or `*`, and a bare version is a caret range.
Neha uses CalVer, so declare a lower bound such as `>=2026.12.0`; a caret range
would exclude `2027.1.0`. The npm `||` and hyphen forms are not accepted; a range
the Space cannot read is ignored and reported.

The Space compares the range with its own version and refuses to install a
Plugin outside it. A Beta release matches as its Stable release when the range
names no prerelease: `>=2026.12.0` accepts `2026.12.0-beta.1` and
`2027.1.0-beta.1`, while `>=2026.12.1` rejects `2026.12.0-beta.1`. A range that
names a prerelease of the same release compares strictly, so
`>=2026.12.0-beta.2` rejects `2026.12.0-beta.1`.

The built-in official Plugins declare `>=2026.12.0`, so they install on the
first Stable release and on the Betas of that release.

`setup` lets a pure-Skill Plugin tell the client how to connect its credential.
It requires both `credential` and `prompt` and accepts no other field:

- `credential` is the Vault entry name the Bot creates or uses: 1 to 64 bytes
  of lowercase letters, digits, and hyphens, starting and ending with a letter
  or a digit.
- `prompt` is the sentence the Bot receives in its Chat to start the setup: at
  most 1024 bytes after trimming, non-empty, with no control characters.

The client uses the declaration to show whether the credential is configured
and to offer an action that opens the prompt in the User's Primary Bot Chat. A
`setup` on a Plugin that carries MCP servers is reported as a skipped part and
ignored, since those connections use their own settings. A
`setup` that is not an object, misses a field, has an unknown field, or carries
an invalid value is reported as a skipped part and ignored; the Plugin still
installs.

`neha plugin show <plugin-id>` prints an installed Plugin's page: its name,
description, version, author, homepage, source, commit, digest, the Neha
versions it supports, and what it brought and skipped. A target with a path
shape is always a source, so `neha plugin show ./reports` reads a directory even
when its name looks like an identifier.

## Publish an index

An Operator may let Users browse Plugins without naming an install source. A
Plugin index is a directory served over HTTPS with an `index.json` at its base:

```json
{
  "version": 1,
  "packages": [
    {
      "name": "reports",
      "version": "1.2.0",
      "description": "Writes the weekly status report from the record.",
      "category": "productivity",
      "keywords": ["reports", "weekly"],
      "archive": "packages/reports-1.2.0.tar.gz",
      "sha256": "<sha256 of the archive bytes>"
    }
  ]
}
```

An Operator names the indexes a Space reads in Console or with
`neha operator plugins set --add-index <url> [--trusted] [--label <label>]`,
or seeds the Deployment from its start-up configuration:

```toml
[plugins]
indexes = ["https://plugins.example.com/neha"]
```

The Space reads the index with a 30 second timeout and a 5 MiB body limit, and
keeps it for one hour. An `archive` is a path under the index's base of plain
relative segments, and the Space verifies its bytes against `sha256` before it
reads the Plugin. An index is served over HTTPS; a Space on this machine may
read a loopback index over plain HTTP. At most eight indexes are read, and each
base is named once.

The Console records an optional label and a trusted mark for each index; a
trusted index is an Operator-approved directory. `neha operator plugins set
--trust-index <url>` and `--untrust-index <url>` change the mark, and removing
an index takes the same normalized base spelling the list shows.

An index may declare `"version": 2`. Its entries keep the version 1 archive
form and may instead carry one inline MCP server, and every entry may add an
`icon` and a `homepage`:

```json
{
  "version": 2,
  "packages": [
    {
      "name": "drawio",
      "version": "1.0.0",
      "description": "Create and edit interactive diagrams and flowcharts.",
      "category": "design",
      "keywords": ["diagram", "flowchart"],
      "homepage": "https://www.drawio.com/",
      "icon": "icons/drawio.svg",
      "mcp": {
        "url": "https://mcp.draw.io/mcp",
        "headers": {},
        "auth_required": false
      }
    },
    {
      "name": "reports",
      "version": "1.2.0",
      "description": "Writes the weekly status report from the record.",
      "archive": "packages/reports-1.2.0.tar.gz",
      "sha256": "<sha256 of the archive bytes>",
      "icon": "data:image/png;base64,<base64 png>"
    }
  ]
}
```

An entry names exactly one payload: `archive` with `sha256`, or `mcp` with its
`url` and optional `headers` and `auth_required`. An entry that names both or
neither is refused when the index is read. A version 1 index is read
unchanged.

An inline `mcp` entry is synthesized into the same standard Agent Plugin an
archive yields: a `plugin.json` manifest, an `mcp.json` with one server named
`mcp`, and the icon as `assets/icon.<ext>` when it has one. Its URL and
headers follow the same server rules as a Plugin's `mcp.json`: HTTPS (or
loopback HTTP), no credentials, query, or fragment, and no credential-bearing
or Space-generated headers. `auth_required` declares a server whose tools need
a sign-in. The preview computes the Plugin's content digest from the entry's
fields; the install pins that digest and the entry's URL, so an index that
changes the URL, headers, icon, or any other field between the two reads is
refused rather than installed.

`icon` is a base64 `data:image/(svg+xml|png|jpeg|webp)` URL or a path below the
index base naming an SVG, PNG, JPEG, or WebP file. An icon is at most 256 KiB,
its bytes must agree with its declared type, and an SVG must pass the same
safety check as every remote icon: no script, no embedded foreign object, no
event attribute, and no `javascript:` or `data:` reference inside it. An icon
that breaks a rule, or a path that leaves the index base, is refused with a
report for the entry. One index read fetches at most 32 relative icon paths
and retains at most 2 MiB of icon bytes in all, fetching at most four at once;
entries past either budget keep their Plugin and lose only the icon.
`homepage` is shown as a link only when it is an HTTPS address with a host, or
an HTTP address on a loopback host, with no credentials or whitespace, and at
most 2048 bytes.

A browse entry and index install show the icon the entry resolved; the
installed Plugin keeps the same synthesized bytes.

## Manage the Deployment catalog

```bash
neha operator plugins show [--json]
neha operator plugins set --builtin-index false --hide-builtin linear \
  --add-index https://plugins.example.com/neha --trusted --label Team \
  --add-source https://github.com/acme/
neha operator plugins set --remove-index https://plugins.example.com/neha
neha operator plugins set --show-builtin linear \
  --add-source https://codeload.github.com/acme/
neha operator plugins set --public-directory integrations-sh \
  --public-directory-url https://integrations.example.com \
  --allow-custom-mcp-urls false
neha operator plugins reset
```

Only the flags passed change a value. `--public-directory` takes `off`,
`integrations-sh`, or `mcp-registry`; `off` is the default, so a Deployment
never contacts a public directory unless its Operator enables one. `reset`
clears the Console plugin override without touching the separate Deployment
OAuth client override. [MCP servers](mcp.md#oauth-clients) covers the OAuth
client commands.

## In the browser client

Choose **Settings → Plugins** from the gear in the roster footer.
On a computer it opens in the Settings dialog over the Chat; on a phone it
fills the screen. The page keeps your place as you open a Plugin's details and
step back.

The page opens on **Discover**. A full-width search covers Plugin names,
descriptions, keywords, and categories. Below it, the **Discover** and
**Installed** tabs share one row with that tab's filter: categories on
Discover, and **All Bots** on Installed, which also offers **Not enabled**.
Press `/` to focus the search field. Built-in category names follow the
interface language. The **More actions** menu holds **Manual add** and
**Refresh list**; Refresh list reads the directory and installed lists again.

Discover lists the Plugins the Space can add, with an **Install** action on
each row. A Plugin already installed without an update leaves Discover. One
with an update stays so an Admin can update it, and a filter or search also
shows matching installed entries under an **Installed** heading in Discover.
Those rows open their installed details and carry no second Install action.
When the Space reads an external index, a source filter narrows the list by
source.

Installed lists installed Plugins and any custom MCP servers or Skills. The
search and Bot filter narrow that whole list. A Plugin row opens its details;
a custom server or Skill opens its management controls in place, with its
connection and removal and, for a Space Skill or the owner's Bot Skill,
**Edit Skill**. Back returns to the Installed list you came from.

An icon beside an installed Plugin is read back from its stored archive. One
list reads at most 32 Plugins' archives and 2 MiB of icon bytes; rows past
either budget keep their facts and show the placeholder glyph instead.

Every signed-in User can browse Discover and read installed Plugin details. An
Admin sees **Install** and **Update**; another User sees no install action.
Only an Admin installs, updates, removes, or enables a Plugin. In a preview,
another User sees “Added by an Admin.”

Installing a Plugin asks for confirmation in place, whether it starts from a
row or from the Plugin's preview page: **Install “Name” in this Space?** states
that installing does not run the Plugin's code; if it needs an account, connect
it first, then choose which Bots can use it; with one Bot it is enabled once
automatically and that can be undone. **Cancel** writes nothing; confirming
once installs once. Built-in and trusted index Plugins go straight to this
confirmation. An untrusted index, a repository, a manual URL, or a public
directory result previews first: the preview states the Plugin's real source
and content digest before you confirm, and the install pins them. When the
installed-Plugin list could not be read, install is blocked: the list carries
the error and a **Try again** action, and a preview says the installed Plugins
could not be confirmed instead of offering **Install**.

A Plugin's page is the same before and after installation. The top of the page
shows the Plugin icon and name, the author Neha alone for an official
built-in Plugin or author · version for any other Plugin, and either
**Install** or **✓ Installed**. **Features** lists what the Plugin does as a
flat set of icon, short title, and one sentence; built-in Plugins use Neha's
own copy for those features, and another Plugin falls back to the Skills,
servers, or description it really carries. The homepage is one line. Source,
version, identifier, servers, Skills, skipped lines, and content digest sit in
the collapsed **Technical details**; the Skills inside stay read-only. A
preview keeps the real source and digest visible above that fold.

An installed Plugin's page lists its connections, including OAuth client
settings (a personal OAuth app for every member and a Space OAuth app in the
Admin's folded section), and the Tools of each connected server by name and
description. Connections are always personal: a connected server always offers
**Sign in again** and **Replace token**, plus **Disconnect**, which confirms
inline and keeps the server and its Bot enablement. An unconnected server whose
discovery requires a preconfigured OAuth client shows **Configure OAuth app**
with **Use access token** (or **Replace token** when a credential is already
stored) as the secondary choice; GitHub and custom servers open the
access-token form automatically instead of **Sign in**.
Tools read from a server stay separate from the static Features. A long tool
description shows two lines and expands in place. Before connection, the view
asks you to connect the server to view its tools.

Installing a Plugin in the Space does not connect it or enable it for a Bot.
When the Plugin needs a connection, the page offers the connection entry below
Features. Once every Plugin server is connected, or at once when it brings no
server, the page shows one **Available Bots** row: its summary names one or two
Bots, shows up to three stacked pictures and a count for more, says **All N**
when every owned Bot already has it, or says **Choose Bots** when none does.
With no Bot of your own, the row leads to the next step. Choosing the row opens
the same-level **Available Bots** page, which lists only your own Bots; each
switch enables or disables the whole Plugin for that Bot immediately, with no
separate save. **Enable all** appears only when you own more than one Bot and
some Bot is still missing the Plugin; it hides once all are on or while a
search filters the list. Search appears past seven Bots. A fresh install that
becomes ready while you own exactly one Bot enables it once and offers
**Undo**; undoing does not turn it back on. When a write fails or only part
succeeds, the page rereads the Space state, keeps the components that
succeeded, and offers **Try again**.

In Installed, a custom Skill offers Edit Skill to an Admin for a Space Skill or
to the Bot's owner for a Bot Skill. Editing keeps the Skill's identity and Bot
enablement.

Manual add is available directly from the header's **Add** button as well as
the **More actions** menu, and offers a custom MCP server and a custom Skill.
An Admin adds a Space server or Space Skill; a Bot's owner adds a personal
server or Bot Skill. An Admin's Space MCP entry (including a personal Local
Deployment) asks only for the server's address and an optional name: **Preview
& Add** reads the server's published facts, shows the name, icon, description,
public tools, and sign-in requirement, and adds the synthesized Plugin after
confirmation. A Member's personal server also probes the URL first to show its
suggested name, public tools, and sign-in requirement before choosing anonymous
add, browser sign-in, or an access token. The server's scope choice only
decides who owns the server record; the credential you connect is always your
own. When the Deployment disables custom MCP URLs, the form is hidden with a
note that directory and index Plugins remain available.

Only an Admin sees installation from a repository or URL. Members can connect
their own credentials and enable components for Bots they own from Installed
or Plugin details.

When the Deployment enables a public MCP directory, Discover shows **Search
public MCP directory**. The search asks for at least three characters and runs
only when submitted. Results carry their verification label; choosing one
previews the live server and, for an Admin, adds the Plugin after
confirmation.

A public server skips sign-in. Removing an installed Plugin from the More
actions menu names the Plugin and asks for confirmation; when it brought
servers, the confirmation says that its saved credentials are cleared.

An OAuth server opens the browser once and then refreshes its credential in the
background. If the provider refuses the refresh, the row shows Sign-in required
and the Bot asks the user to reconnect it.

A member opens the server's OAuth client settings when the provider refuses
dynamic registration, to configure a personal OAuth app; an Admin can also
configure the Space's shared OAuth app there. [MCP servers](mcp.md#oauth-clients)
covers the client configuration and the Redirect URI.

## Manage

```bash
neha plugin list
neha plugin enable <plugin-id>
neha plugin disable <plugin-id>
neha plugin remove <plugin-id>
```

`plugin list` prints each Plugin, its digest, its commit, whether the Space
offers it, and the servers and Skills it brought. A disabled Plugin's servers
and Skills are offered to no run; the record keeps them until the Plugin is
removed. `plugin remove` removes the Plugin, its servers, its Skills, and the
credentials stored for those servers, and leaves the record's history as it
was.

Any signed-in User can list and show installed Plugins. Only an Admin changes
a Plugin's installation or enabled state.

The main `neha` CLI is for operating a Space. Its Plugin commands install,
show, list, enable, disable, and remove Plugins, browse the configured indexes
with `plugin browse`, search the enabled public directory with `plugin search`,
install a directory entry with `plugin install-index`, and preview or install
one MCP address with `plugin preview-url` and `plugin install-url`
(`--from-public-directory` accepts a directory-claimed address). `plugin
search <query>` prints bounded results with verification labels and sign-in
facts; only signed-in members may search, and the server enforces custom-URL
policy. It has no Plugin developer scaffolding.

`plugin remove` deletes the Plugin and its MCP server credentials atomically in
one transaction, leaving the immutable archive in the File store. A failed
removal leaves both the Record and the stored credentials unchanged for retry,
and a completed removal leaves no pending credential cleanup.

## Feishu and Lark through the official MCP tool

There is no built-in Feishu Plugin. Feishu/Lark is served by its official
[`@larksuiteoapi/lark-mcp`](https://github.com/larksuite/lark-openapi-mcp)
OpenAPI MCP tool, which authenticates with your own Feishu/Lark application's
App ID and App Secret (or a user access token). A public one-click OAuth entry
would need a hosted app or credentials this repository does not ship, so use
one of these paths instead:

### On a Computer (recommended)

1. Create a self-built application in the
   [Feishu Open Platform](https://open.feishu.cn/) or
   [Lark Open Platform](https://open.larksuite.com/), add permissions for the
   APIs the Bot will call, and copy its App ID and App Secret. For user
   identity, also add `http://localhost:3000/callback` as the OAuth 2.0
   redirect URL.
2. Make sure Node.js and `npx` are installed on the Computer. A Hosted Worker
   already includes Node; a Local Computer needs Node installed.
3. Configure a Computer MCP server on the machine's `mcp.json` (mode
   `0600` on Unix, owned by the daemon's user). Keep the App Secret in `env`,
   not in `args`, so it does not appear in a process list:

   ```json
   {
     "servers": {
       "lark-mcp": {
         "command": "npx",
         "args": ["-y", "@larksuiteoapi/lark-mcp@0.5.1", "mcp"],
         "env": {
           "APP_ID": "cli_xxxxxxxxx",
           "APP_SECRET": "<app-secret>",
           "LARK_TOOLS": "im.v1.message.create,calendar.v4.calendar.list",
           "LARK_DOMAIN": "https://open.feishu.cn"
         }
       }
     }
   }
   ```

   Use `https://open.larksuite.com` as `LARK_DOMAIN` for Lark international,
   and narrow `LARK_TOOLS` to the APIs the Bot needs (the tool supports
   presets and `-t` tool lists in its documentation). `neha computer mcp add`
   writes the command and args for you; add `env` entries on the
   Computer's Settings page or by editing `mcp.json` directly, because no CLI
   flag accepts environment values.
   [Computers](computer.md#computer-mcp-servers) covers the file path,
   CLI, and timeouts. Only the Computer's owner can see and call its
   Computer MCP servers, and they never receive a Space Vault credential.
4. For user-identity access to personal documents, calendars, or messages,
   run the tool's login on that Computer once, then add
   `"--oauth", "--token-mode", "user_access_token"` to `args`:

   ```bash
   read -rsp 'Lark app secret: ' LARK_APP_SECRET; echo
   npx -y @larksuiteoapi/lark-mcp login \
     -a cli_xxxxxxxxx -s "$LARK_APP_SECRET"
   unset LARK_APP_SECRET
   ```

   The official tool takes the secret as an argument, so while this one-time
   login runs, another process owned by the same machine user can see it in
   the command line. Run the login only on a trusted Local Computer (not a
   shared machine), do not put the secret in shell history or scripts, and use
   the self-hosted server below with `APP_SECRET` in the environment for shared
   deployments. Without a user login, the server calls APIs with the
   application identity.

### Self-hosted HTTPS server

To share one Feishu/Lark integration across a Space and its Bots, run the
official tool on a host you control and point Neha at its Streamable HTTP
endpoint:

```bash
APP_ID=cli_xxxxxxxxx APP_SECRET='<app-secret>' \
  npx -y @larksuiteoapi/lark-mcp@0.5.1 mcp \
  -m streamable --host 127.0.0.1 --port 3000
```

Put the endpoint behind HTTPS (for example Caddy or a reverse proxy), then
add it in **Plugins → Manual add → Custom MCP** or with
`neha plugin install-url https://lark-mcp.example.com/mcp --name lark-mcp`.
Keep the App Secret in the server's environment (the command reads `APP_ID`
and `APP_SECRET`), not in a plugin manifest, process arguments, or a Chat. If
the endpoint requires Neha sign-in, configure the Deployment's OAuth client for
it in **Console → Administration → Plugins** (the `host_mcp_oauth_clients`
Deployment OAuth clients, or `[[mcp.oauth_clients]]` in a startup config) or with
`neha operator oauth-client set <url> --client-id <id> --scopes "<scope>"`
from [MCP servers](mcp.md#oauth-clients). The tool's own `--oauth` Streamable
mode is alpha and, per its documentation, supports localhost only; use
Computer MCP or an application-identity HTTPS server rather than
exposing that mode to a shared Space.
