# Plugin

[product.md](product.md) states what a Plugin is for a User. This specification states the boundaries of Plugins, the MCP servers and Skills they bring, and the credentials they use.

## Authority

Owned by plugin. [Bot](../bot/product.md) depends on this topic for Plugin-provided MCP servers and Skills.

## Laws

1. A Plugin contributes MCP servers and Skills to Bots.
2. Neha's built-in loop and other built-in components stay fixed.
3. An installed Plugin is pinned to one content digest and to one commit when it comes from a repository.
4. Installing or updating a Plugin never executes code from its source.
5. Code that is not built in runs in a process of its own, and that process cannot read the Space's files, except a server an Admin allowed on a Windows Space, which has no sandbox.
6. Neha loads no dynamic library and hot-reloads no Plugin.
7. Only an Admin installs, updates, removes, enables, or disables a Plugin.
8. Neha records an installed Plugin's contributions only through the Command surface and only with the kinds the Kernel defines.
9. A Plugin holds no Record of its own.
10. An MCP server's credential lives in the Vault and never reaches a Bot, the Record, a Card, an `app_context` entry, or a Computer. A Vault entry of kind secret follows the [Vault](../vault/design.md) instead, and both share the Vault's [scrubbing](../vault/design.md#scrub) boundary.
11. A tool a Plugin brings meets the same [Approval](../bot/design.md#approvals) as a built-in tool.
12. An update reuses identities only for components whose identity matches and preserves their credentials, Bot bindings, and Approval rules.

## Extension points

Neha's built-in implementation is fixed. The points where a new behavior joins
it are compile-time dispatch over a closed set, not runtime extension: an
exhaustive `match` over a Rust enum or a fixed table in Neha's own source. A
case the enum does not name fails to compile until every arm handles it.

A Plugin adds behavior as data, not code: its MCP servers contribute tools to
the Bots that enable them, and its Skills are records, so neither needs a
Kernel change. The record folds the same way in replay, so no configuration
adds a provider or an event without a change to the Kernel, and an unknown Card
kind stays opaque.

| Extension point | Closed set | The topic that owns it |
| --- | --- | --- |
| Model protocol adapter | `ProviderProtocol`: Chat Completions, Responses, Anthropic Messages | [Model](../model/product.md) |
| Bot tool | the built-in tool table (shell, file, skill, subagent, task, and so on); the MCP tools an installed Plugin contributes are data | [Bot](../bot/product.md) |
| Sign-in method | the methods the Deployment offers: a passkey, a password, an email code, an external identity provider its Operator configured, and an Authenticator | [Identity](../identity/product.md) |
| Record event | `EventData`, matched exhaustively by the state reducer | [Space](../space/design.md#storage) |
| Card kind | the kinds this build renders; an unknown kind stays opaque, so a reader shows a placeholder and still replays the record | [Message](../messaging/message/product.md) |

## What a Plugin brings

| Unit | What it contains | How Neha uses it |
| --- | --- | --- |
| Plugin archive | An Agent Plugins directory: Skills, MCP servers, and Neha's client extension | Read on install; runs no code from the archive |
| Server | A program that speaks the Model Context Protocol to the Space | Runs in a process of its own, or on another machine |

A reference that starts a program on a Computer is code, and Neha treats it as such.

## Plugin archive

An installed Plugin follows version 1.0.0 of the Agent Plugins specification. Neha reads `plugin.json`, `skills/`, `mcp.json`, and its own client extension under `ai.neha`, and ignores every other component.

Neha recognizes only that version: it validates the `$schema` of `plugin.json` and of `mcp.json` against the schemas it ships, and rejects any other version. It never fetches a schema.

Neha reads a Skill as the Agent Skills specification defines it, and an MCP server with the `streamable-http` or the `stdio` transport.

A Plugin MAY declare what this client shows under `extensions["ai.neha"]`: `icon`, `preview`, and `engines.neha`. Each image is a path inside the Plugin directory, of SVG, PNG, JPEG, or WebP bytes that agree with the extension, and at most 256 KiB.

A declaration this client cannot use is reported in the Plugin's skipped parts, and the rest of the Plugin loads.

`engines.neha` is a SemVer range in Cargo's comparator form: a comma-separated list such as `^0.1`, `>=0.1, <1`, or `*`, where a bare version is a caret range. Neha matches it against the Space's Neha version.

A prerelease whose range names no prerelease of the same release matches as its release, so `>=2026.12.0` admits `2026.12.0-beta.1`. A range that names one compares strictly.

Neha versions follow CalVer (`YYYY.M.N`, with `YYYY.M.N-beta.K` for a Beta). A Plugin SHOULD therefore declare a lower bound such as `>=2026.12.0`; a caret range such as `^2026.12.0` excludes `2027.1.0`.

A range this client cannot read, and the npm union and hyphen forms, are reported in the Plugin's skipped parts and ignored.

Neha stores an installed Plugin's verified archive in the Space's File store under `plugins/<digest>.tar.gz`. The digest names the Plugin's file map, not the compressed archive bytes. Neha writes the archive before it records `neha.plugin.installed` or `neha.plugin.updated`.

The detail view of an installed Plugin reads that stored copy, extracts it, and checks the file-map digest before it renders. Upstream changes do not alter the view, and Cluster Space Pods need no local volume.

The archive has a deterministic entry order and fixed metadata. Neha never overwrites or deletes a stored Plugin archive. Removing a Plugin removes its contributions and credentials, not its archive.

Neha bounds a compressed archive read to 64 MiB and refuses a larger object before it reads the object whole.

A start imports an installed Plugin from a legacy `<home>/plugins/<name>@<digest>/` directory when its File store object is absent. New installs create no such directory. Normal reads never import or rewrite an object; a missing object stays missing.

An install and a preview apply the same checks against the Space's current state, so a preview states what an install would bring then. The detail view states the report the install recorded.

The detail view carries its images only while they fit its answer; one that would not fit leaves them out.

Neha enforces a size limit on a Plugin archive and rejects one above it with a report; the help states the limit.

An invalid `plugin.json` rejects the Plugin. An invalid Skill, server entry, or unsupported transport is skipped and reported, and the rest of the Plugin loads.

## Sources

A Plugin comes from the built-in Plugin index, a repository pinned to a commit, a directory on Linux, or an external Plugin index entry.

The built-in official Plugin index is a read-only snapshot embedded in the Neha binary. Its identifier is `builtin://official`, and it is enabled by default.

An Operator MAY disable it with `[plugins] builtin_index = false`. The setting changes discovery only; installed Plugins remain.

The built-in index contains official first-party remote Streamable HTTP MCP servers. Its initial entries are Context7, Excalidraw, Fastmail, Gmail, Linear, Notion, and Sentry.

Built-in entries use the same validation, digest, preview, and installation path as external entries. They need no network request, and external archive rules do not apply.

An external Plugin index is a directory served over HTTPS with an `index.json` at its base. An Operator names the external indexes a Space reads in `[plugins] indexes`, at most eight. The Space MUST refuse a configuration that names the same index base twice.

Plain HTTP is accepted only on a loopback address, for a Space served on this machine. A base names no user name and no password.

The index document states `version` 1 and a `packages` list. Each entry states `name`, optional `version`, `description`, `category`, `keywords`, `archive`, and `sha256`; `archive` is a path under the index's base, and `sha256` is the digest of the archive bytes.

The Space fetches an index with a 30 second timeout and a 5 MiB body limit, and caches it for one hour; a refresh reads it again.

An entry's archive is fetched the same way, with an 8 MiB body limit, and its bytes are checked against `sha256` before extraction applies the Plugin archive limits. Neither an index nor an archive follows a redirect.

The archive path is plain relative segments: letters, digits, and `-_.~+@,` in each segment, never an escape, a dot segment, or an empty segment. A repository address is checked against the allowed sources before a request; an index archive is checked against the configured index.

Only a member of the index's base MAY serve its archives. The install records the archive's address as the Plugin's source. An install names the digest and source the preview showed, and a Plugin that changed either is refused.

## Updates

An update aligns components only when the Plugin source is unchanged.

| Source | Identity required for alignment |
| --- | --- |
| Built-in index | Same `builtin://official` directory |
| External index | Same index base |
| Repository | Same repository source |
| Directory | Same directory source |

A source change removes every old component and adds every new component. No Vault credentials, Bot bindings, or Approval rules migrate.

Within an unchanged source, an update matches components by the identities in this table.

| Component | Identity required to reuse its id |
| --- | --- |
| HTTP server | Same name and URL |
| stdio server | Same name, command, args, `cwd`, `data_cwd`, and `env` |
| Skill | Same name |

A connection identity change removes the old server and adds a new one. The old server's Vault credentials, Bot bindings, and Approval rules do not migrate.

Components that match keep their ids; new components receive new ids; removed components are removed.

An update preserves matching components' Vault credentials, Bot bindings, and Approval rules. It records `neha.plugin.updated` and the component updates in the Record.

## Where server code runs

A `streamable-http` server runs elsewhere; the Space calls it over HTTPS, or over HTTP on loopback.

A `stdio` server runs on the Space's machine in a sandbox. On Linux the bubblewrap sandbox mounts the system read-only and the server's data directory read-write. Only a Local Space or a non-containerized Standalone Space MAY install or run one.

Multi-Space and Cluster deployments MUST refuse both installation and launch. A containerized Standalone deployment MUST refuse both.

On macOS a `Local Space` runs a `stdio` server under Seatbelt (`sandbox-exec`) with a profile built for that server. The profile runs with the host account's ordinary permissions, then denies every private root outright: the Space's own home, a Hosted Deployment's root (`NEHA_HOME`), the Neha configuration directory, and the Computer configuration directory (`computer.json`).

The Neha configuration directory holds the Local ticket and the CLI's session credential. The Computer configuration directory holds `computer.json` with the channel token, so a `stdio` server cannot use either to pair as the Owner or read another Space's credential.

Unlike Linux's bubblewrap, the macOS profile does not make the whole system read-only: the package can still use the host account's files outside those private roots, which keeps `npx`/`uvx` caches working.

The extracted package (`PLUGIN_ROOT`) is read-only, and the only writable places under those roots are the server's data directory (`PLUGIN_DATA`) and the launch's private temporary directory (`TMPDIR`). The Space's `PATH`, `HOME`, and canonical `TMPDIR` win over a package's values.

It denies `process-info*` and `signal` against processes outside the sandbox, so a server cannot read the Space's process environment or credentials through another process. A data directory nested inside the Space's home gets metadata-only rules for each ancestor. The server's `NEHA_MCP_TOKEN` reaches it only through its environment.

macOS process containment is best effort: the launch leads its own process group, a sampler records its descendants, and a stop scans once more before killing. A descendant that leaves the group and is reparented to `launchd` between scans can outlive the stop; Linux's bubblewrap `--die-with-parent` is the stronger kernel guarantee.

An allowed `stdio` launch extracts the stored Plugin archive into a temporary directory before it starts the process. The launch's client owns that directory and removes it after the process exits. `${PLUGIN_ROOT}` names the extraction; `${PLUGIN_DATA}` continues to name the Plugin's persistent data directory.

On Windows an Admin allows an unsandboxed server with `NEHA_ALLOW_UNSANDBOXED_MCP=1`. Without it, Neha skips the server and reports why.

## Tools

The Model sees a server's tool as `mcp__<server>__<tool>`. A server's name holds letters, digits, and `-` only, so the first `__` after the prefix ends it.

A server's name is unique in a Space. A Plugin's server takes a name from the Plugin's name and its key, and a name already taken skips that server with a report.

Neha replaces a character outside letters, digits, `_`, and `-` in a tool's name with `_`. When the replacement or the 64-character limit changes a name, Neha appends a hash of the server and the tool.

Neha forms the names of all a Bot's tools together, and a name that more than one tool would receive gets the hash appended to each.

The Record, an Approval rule, and a call name a tool by its server's id and the tool's original name, never by the name the Model sees. A credential names its server and its scope, never a tool.

A tool's result enters the Record as an Action's result: text as text, an image as a File, and anything else as JSON text.

When a Run discovers at most 20 model-visible MCP tools, the Space includes them directly in the Run's initial tool list. When a Run discovers more than 20 model-visible MCP tools, the Space MUST withhold their schemas initially and offer the built-in `load_mcp_tools` tool.

The Space MUST append a deterministic compact catalog to the system prompt: per-tool one-line summaries up to 120 tools and 8 KiB, or server tool counts above either bound.

`load_mcp_tools` accepts exact catalog names (`tools`, up to 16 per call) or a keyword search (`query`, returning up to 15 matches without loading). It MUST enforce the same `model_visible` and credential-fit filters as direct exposure, and MUST NOT trigger Approval or taint the Run.

It MUST append newly loaded native `mcp__<server>__<tool>` definitions to the Run's tool list without reordering existing tools.

Each `load_mcp_tools` answer is recorded as a `neha.memory.answered` Event carrying the loaded tool names. On replay or resume after an Approval wait or restart, the Space MUST reconstruct the loaded MCP tools from those recorded answers before resuming the step.

## Credentials

An MCP server's credential belongs to the Space or to one User. An Admin connects a server for the Space; a User connects it with their own credential.

A call finds the server's credential by the server's id: the Acting User's when one exists, and otherwise the Space's.

For an HTTP server with neither credential, Neha sends the handshake without one. A successful handshake marks the server connected and needs no Vault entry, unless the package declared that its server's tools need a sign-in or an Admin/Deployment OAuth client is configured for it.

Protected-resource metadata alone MUST NOT make an anonymous server auth-required: a public server MAY publish it only to offer optional sign-in.

A server with a credential MUST also answer the tool list before a listing calls it connected. A credential that the handshake accepts but the tool list refuses, as Gmail's personal endpoint does for a revoked token, takes the same refresh-once path and otherwise reports `auth_required`.

An OAuth credential is one versioned envelope in its own `mcp:{server}:oauth-token-{scope}` row. A static bearer token stays in the row every earlier release reads, so an earlier reader finds no credential for an OAuth server instead of forwarding the envelope as a bearer.

A stored envelope MUST decode as version 1, and a row written for a static token holds no envelope.

Neha reports HTTP 401 or 403 as `auth_required`. Network and protocol failures use fixed safe reasons that omit URLs, headers, and credentials.

A package MAY declare `extensions["ai.neha"].authRequiredServers` as an array of `mcp.json` server keys. A declared server needs a sign-in before its tools are offered, even when its handshake and tool list answer anonymously.

A server that is not declared, has no configured client, and is not marked by a Deployment client stays anonymous. A tool call that still receives 401 names `auth_required` and tells the Model to ask the User to sign in or reconnect the server in Plugins.

A `stdio` server's call launches without the server's credential. A server credential attached to it reaches the process as `NEHA_MCP_TOKEN`.

## OAuth

An MCP OAuth sign-in is a Bot's connection to a tool provider, separate from a User's sign-in to the Control Plane. The two flows share no credential or Vault slot.

An MCP server MAY name an authorization server in its protected resource metadata. The Space runs the authorization code flow with PKCE S256 and binds the code to the server's canonical URL as the RFC 8707 resource.

The Space MUST derive the scope before it registers a client: a preconfigured client's scope, the challenge's scope, then the protected resource's `scopes_supported`. It MUST append `offline_access` when the authorization server advertises it. A Google authorization request MUST carry `access_type=offline` and `prompt=consent`.

A dynamic registration MUST name the derived scope and MUST use no client authentication. The registration cache key MUST include the scope.

A preconfigured client that carries a secret is confidential. It MUST authenticate with `client_secret_basic` or `client_secret_post`, and the secret MUST stay in the `mcp:{server}:oauth-client` Vault slot together with the client identifier and auth method it belongs to. A refresh MUST use that secret only when both match the envelope; otherwise it fails without sending it.

An envelope MUST record where its client came from: the Space, the Deployment, or dynamic registration. A refresh MUST use the credential of that source. Setting a Space client after a dynamic or Deployment sign-in MUST NOT replace the client those existing sessions refresh with.

Replacing or removing a configured Space client MUST delete every stored envelope for that server. Clearing a server that never had a Space client MUST be idempotent and MUST leave dynamic-registration and Deployment-issued credentials alone.

The Space resolves a client in this order: the Space's client, the Deployment's client for the same URL, dynamic registration. A server with no usable client MUST fail with a fixed reason that tells an Admin to configure one.

The protected resource metadata and the authorization server metadata MAY differ by exactly one origin-level trailing slash, the spelling Google publishes. The plan MUST keep the authorization server metadata's issuer as canonical, and a callback's `iss` MUST equal it byte for byte. Any other difference MUST name another issuer.

An authorization endpoint and a token endpoint MUST satisfy the same transport policy as the MCP server.

A refresh MUST be single-flight per server and credential scope. A rotated refresh token MUST replace the stored one only while its row still holds the value the refresh read, so a concurrent sign-in, replacement, or removal wins. An answer without a refresh token MUST keep the previous value.

An envelope MUST record the sign-in it descends from; a rotation keeps that value and a new sign-in mints one. A retry after 401 MAY reuse a rotation of the same sign-in and MUST NOT run the refused call under a different sign-in, a static replacement, or a removed slot.

A pending browser sign-in MUST be bound to the OAuth client configuration write it started under. Clearing or replacing that client MUST make its callback refuse to write a credential, even when a later write restores the same public fields.

`invalid_grant` and `unauthorized_client` MUST mark the credential failed. Later calls MUST report `auth_required` without another token request until a sign-in replaces the credential.

A call that the server refuses with 401 SHOULD refresh once and retry once when a refresh token exists. A 403 MUST NOT retry. A temporary token endpoint failure MAY use an access token that has not expired.

## Record

An installed Plugin holds no Record. Its calls enter the Record as Actions, and each Skill it brings enters as a Skill entry.

| Kind | What it records |
| --- | --- |
| `neha.mcp.server.added`, `neha.mcp.server.updated`, `neha.mcp.server.removed` | An MCP server, its scope, and the Account that connected it |
| `neha.mcp.server.auth_required` | A package's declaration that one of its servers needs a sign-in before its tools are offered |
| `neha.mcp.oauth_client.set`, `neha.mcp.oauth_client.cleared` | The Space's OAuth client for an MCP server, its public metadata, and one generation for the write; never its secret |

| `neha.plugin.installed`, `neha.plugin.updated`, `neha.plugin.removed` | A Plugin, its version, digest, commit, and components |
| `neha.plugin.reported` | The parts one install skipped, one line each |
| `neha.plugin.enabled`, `neha.plugin.disabled` | Whether the Space offers a Plugin |
| `neha.bot.mcp.enabled`, `neha.bot.mcp.disabled` | Whether a Bot can use a server |
| `neha.skill.added`, `neha.skill.updated`, `neha.skill.removed` | A Skill, its content, the Space or Bot it is kept for, and the Plugin that brought it when one did |
| `neha.bot.skill.enabled`, `neha.bot.skill.disabled` | Whether a Bot can use a Skill |

Each is an Authority Event, except the install's report, the two OAuth client kinds, and the lazy-auth declaration, which are Presentation. The lazy-auth declaration is admitted by the `mcp_server_auth_required` capability, so a reader that predates the kind reads on without it. An installed Plugin declares no Event kind.

The report's lines only state what the detail view shows, so a reader that does not know the kind skips it and reads on. The OAuth client kinds are admitted by the `mcp_oauth_client` capability, so a reader that does not name it reads on without the configuration and never stops on an unknown Authority kind.

## Skills

A Skill's name and description enter the Bot's context when the owner enables it; its body enters when the Bot loads it.

A Skill MAY carry `references/` and `assets/` beside `SKILL.md` and `scripts/`. Neha validates both as read-only Plugin files under the same per-file and total size limits.

Reference and asset paths MUST stay inside the Skill directory. Symlinks and escaping paths are rejected.

The Bot's `skill` tool lists reference file names and returns a reference's text by file name. It does not execute reference or asset content.

A script a Skill carries runs as the `run_skill_script` Action on the Computer. [Bot](../bot/design.md#instructions-and-data) states its Approval.

A Skill whose name is unchanged keeps its id, Bot bindings, and script Approval rules.

## Cards

A tool's result MAY carry an interactive Card of kind `app`. The Card records the `server` that made it and, optionally, a bounded `permissions` list. `clipboard-write` is the only permission Neha recognizes, and one Card lists at most eight.

A Card that names either field is written under the newer version of `neha.message.added`, so a reader that predates them refuses the Event as a newer version instead of reporting its payload corrupt. A Card written before the fields stays version 1 and reads as a Card that cannot reach its server.

A command from the Card reaches only the server the Card records, never a server the client names. The Space relays it with the reader's credential, or with the Space's credential when the reader has none. It never uses the credential of the Account that sent the Message.

The App sees only the server's app-visible tools, and it reads only `ui://` resources. The Space asks once in the Card before it calls a tool whose `annotations.destructiveHint` is true.

An App with a server MAY hand the host its latest state through `ui/update-model-context`. The host keeps it while the Card is mounted and attaches it to the next Message sent in that Chat, or in that same Group Thread.

A new top-level Group Thread carries no App state from another Thread. A Group reply MUST name a Card in the same Thread.

The Space records the state on that Message under the newer version of `neha.message.added`, so a reader that predates it takes the upgrade path.

The state is bounded to four entries, 4 KiB each and 16 KiB total. The Model reads it as context for that Run, never as visible Chat text.

Every `ui://` document, Card payload, and relayed App answer passes through the Vault's [scrubbing](../vault/design.md#scrub) boundary, and a Card whose document, policy, or payload still hides a secret is refused.

Each `app_context` entry MUST name an `app` Card with a recorded server and is scrubbed of visible MCP credentials, sender Vault values, and Provider keys. An entry with an unreadable server credential, a residual secret, empty text, or over 4 KiB is dropped without rejecting the Message.

The Card's frame shares no origin with the Space and holds no Session access or credential.

A Card of an unknown kind shows a placeholder and stops no reader.

## Composition

A Space's enabled Plugins contribute MCP servers and Skills. Plugin enablement changes only those contributions.

Neha's built-in loop and other built-in components remain fixed.

## Failures

A Plugin declares its supported versions in `engines.neha`. The Space refuses to install it outside that range and reports the range.

One Plugin's failure does not prevent another Plugin from contributing its valid components.

A server that fails to connect or to answer leaves the other servers and the Skills of its Plugin usable.

A Run MUST receive an enabled server that discovery could not reach as its name and one fixed reason: `auth_required`, `unreachable`, `failed`, or a deployment refusal. It MUST NOT receive an address, header, token, or upstream error text.
