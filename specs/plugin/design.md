# Plugin

[product.md](product.md) states what a Plugin does for Users. This page states extension boundaries, archive validation, update alignment, sandboxing, lazy tool loading, OAuth mechanics, and Event kinds.

## Authority

Owned by plugin. [Bot](../bot/product.md) depends on this topic for MCP servers and Skills, [Approvals](../bot/approvals/design.md) governs their execution, and [Vault](../vault/design.md) stores and scrubs credentials.

## Laws

1. Every installed Plugin pins one deterministic file-map digest, plus one commit hash for repository sources.
2. Non-built-in server code runs in an isolated process unable to read Space files, except an Admin-allowed unsandboxed server on Windows.
3. Neha loads no dynamic library and hot-reloads no Plugin; built-in extension points are compile-time closed sets.
4. Plugins hold no Record of their own and record contributions only as Kernel-defined Event kinds via the Command surface.
5. Every MCP credential, `ui://` document, Card payload, and `app_context` passes through Vault [scrubbing](../vault/design.md#scrub) and never reaches a Bot, Record, or Computer.
6. Component identity reuse across updates requires an identical Plugin source and exact connection or Skill identity match.

## Extension points

Built-in behaviors join through compile-time exhaustive dispatch over closed enums or fixed tables; Plugins add behavior purely as data (MCP tools and Skills) without changing the Kernel or Record replay.

| Extension point | Closed set | Owner |
| --- | --- | --- |
| Model protocol adapter | `ProviderProtocol`: Chat Completions, Responses, Anthropic Messages | [Model](../model/product.md) |
| Bot tool | Built-in tool table; Plugin MCP tools are data | [Bot](../bot/product.md) |
| Sign-in method | Passkey, password, Email code, External identity provider, Authenticator | [Identity](../identity/product.md) |
| Record Event | `EventData`, matched exhaustively by the state reducer | [Space](../space/design.md#events) |
| Card kind | Built-in kinds; unknown kinds render placeholders and replay opaquely | [Messaging](../messaging/product.md) |

## Plugin archive

- **Schema and manifest**: Installed Plugins MUST follow Agent Plugins v1.0.0 (`plugin.json`, `skills/`, `mcp.json`, and `extensions["ai.neha"]`; other entries are ignored). Neha validates `$schema` strictly against bundled schemas without fetching remote schemas and accepts Agent Skills plus `streamable-http` or `stdio` servers.
- **Client extension**: `extensions["ai.neha"]` supports `icon`, `preview` (in-archive SVG, PNG, JPEG, or WebP matching extension, ≤ 256 KiB), `engines.neha`, and `authRequiredServers`. Invalid `plugin.json` rejects the Plugin; invalid Skills, servers, transports, or extension entries skip with a report.
- **Version ranges**: `engines.neha` uses Cargo SemVer comparators against the Space's CalVer (`YYYY.M.N` or `-beta.K`); lower bounds like `>=2026.12.0` are recommended over carets. Ranges naming no prerelease match prereleases of the same release, while explicit prereleases compare strictly; npm union or hyphen forms skip with a report.
- **File store persistence**: Verified archives store deterministically in the Space File store at `plugins/<digest>.tar.gz` (file-map digest) before emitting `neha.plugin.installed` or `neha.plugin.updated`. Archives are immutable, capped at 64 MiB compressed read, verified on detail extraction, never deleted on Plugin removal, and omit images when answer size limits are tight.
- **Legacy import and parity**: Startup imports missing File store archives from legacy `<home>/plugins/<name>@<digest>/` directories once; normal reads never import or rewrite. Preview and install evaluate identical checks against current Space state, enforcing archive size limits.

## Sources

- **Built-in index**: `builtin://official` is an embedded read-only snapshot enabled by default (disableable for discovery via `[plugins] builtin_index = false`). It ships official first-party Streamable HTTP servers (Context7, Excalidraw, Fastmail, Gmail, Linear, Notion, Sentry) validated through the same digest and preview pipeline without network requests.
- **External indexes**: Operators configure up to eight unique HTTPS index bases in `[plugins] indexes` (plain HTTP on loopback only, no userinfo). Each serves `index.json` (`version: 1`, `packages` with `name`, optional `version`, `description`, `category`, `keywords`, `archive`, `sha256`).
- **Fetch limits**: Index fetches use a 30s timeout, 5 MiB limit, 1-hour cache, and no redirects. Archive fetches use a 30s timeout, 8 MiB limit, `sha256` check before extraction, and no redirects.
- **Path and digest pinning**: Archive paths allow only plain segments matching `[A-Za-z0-9-_.~+@,]` served under the index base. Repository URLs check allowed sources, and installs MUST match previewed digest and source.

## Updates

An update aligns components only when the Plugin source is unchanged. A source change drops all old components and adds new ones without migrating credentials, Bot bindings, or Approval rules.

| Source or component | Identity required to align or reuse id |
| --- | --- |
| Built-in or external index | Same `builtin://official` or same index base |
| Repository or directory | Same repository source or same directory source |
| HTTP server | Same name and URL |
| `stdio` server | Same name, command, args, `cwd`, `data_cwd`, and `env` |
| Skill | Same name |

Matching components keep their ids, Vault credentials, Space OAuth clients, refresh tokens, Bot bindings, and Approval rules; changed or removed components lose them and emit `neha.plugin.updated` with component deltas.

## Where server code runs

`streamable-http` servers run remotely over HTTPS (or loopback HTTP). `stdio` servers are permitted only in Local Spaces or non-containerized Standalone Spaces; Multi-Space, Cluster, and containerized Standalone deployments MUST refuse both install and launch.

| Platform | `stdio` isolation contract |
| --- | --- |
| Linux | Bubblewrap sandbox with read-only system, read-write `PLUGIN_DATA`, and `--die-with-parent` |
| macOS (Local) | Seatbelt (`sandbox-exec`) denying Space home, `NEHA_HOME`, Neha config dir, and Computer config (`computer.json`), keeping host caches usable |
| Windows | Skipped with reason unless Admin sets `NEHA_ALLOW_UNSANDBOXED_MCP=1` |

- **macOS Seatbelt paths**: Denying Neha and Computer config dirs blocks Local ticket, CLI session, and channel token access. `PLUGIN_ROOT` stays read-only while only `PLUGIN_DATA` and `TMPDIR` are writable (nested ancestors metadata-only).
- **macOS Seatbelt process isolation**: Space `PATH`, `HOME`, and canonical `TMPDIR` override Plugin values, while `process-info*` and external `signal` are denied. Stops use best-effort process-group termination plus descendant sampling.
- **Launch extraction**: Each allowed `stdio` launch extracts the stored archive into a launch-owned temporary `${PLUGIN_ROOT}` removed on exit. `${PLUGIN_DATA}` stays persistent, and any attached credential passes solely via `NEHA_MCP_TOKEN`.

## Tools

- **Canonical naming**: Models see `mcp__<server>__<tool>` where `<server>` uses `[A-Za-z0-9-]` and is unique per Space; colliding Plugin servers skip with a report. Non-`[A-Za-z0-9_-]` tool characters become `_`, and sanitization, 64-character truncation, or Bot-wide collisions append a `(server, tool)` hash.
- **Record and results**: Records, Approvals, and calls reference `(server_id, original_tool_name)`, never the Model-visible name; credentials key on `(server_id, scope)`. Tool results record text as text, images as Files, and other payloads as JSON text.
- **Lazy tool loading**: Runs discovering at most 20 model-visible MCP tools include them directly. Above 20, the Space MUST withhold schemas behind `load_mcp_tools` and append a deterministic compact system-prompt catalog (one-line summaries up to 120 tools and 8 KiB, else per-server counts).
- **`load_mcp_tools` contract**: Accepts exact `tools` (≤ 16/call) or keyword `query` (≤ 15 matches, no load), enforces `model_visible` and credential-fit filters, triggers no Approval or taint, and appends loaded definitions without reordering. Answers record as `neha.memory.answered` carrying loaded names so replay or resume reconstructs the exact tool set.

## Credentials

- **Lookup and anonymous connect**: Calls look up `server_id` credentials for the Acting User first, then Space. HTTP servers with no credential send an anonymous handshake unless `extensions["ai.neha"].authRequiredServers` or a Space/Deployment OAuth client requires sign-in.
- **Optional metadata**: Protected-resource metadata alone MUST NOT make an anonymous server auth-required. A public server MAY publish it solely for optional sign-in.
- **Authenticated tool-list verification**: Credentialed servers MUST also succeed tool listing to report connected. When handshake succeeds but tool listing fails (such as a revoked Gmail token), Neha runs the refresh-once path and otherwise reports `auth_required`.
- **Storage separation**: OAuth credentials store version-1 envelopes in `mcp:{server}:oauth-token-{scope}`, separate from legacy static bearer rows so older readers never misread envelopes. Static bearer rows hold no envelope.
- **Safe failure reporting**: HTTP 401/403 report `auth_required`, while network and protocol errors use fixed safe reasons omitting URLs, headers, and credentials. Unauthenticated 401 tool calls tell the Model to ask the User to reconnect in Plugins.

## OAuth

MCP OAuth connects a Bot to a tool provider and shares no credential or Vault slot with Control Plane User sign-in.

- **Flow and transport**: Uses authorization code flow with PKCE S256, RFC 8707 `resource` bound to the canonical server URL, and the MCP server's transport policy for authorization and token endpoints. Protected-resource and authorization-server metadata MAY differ by one origin-level trailing slash (Google), keeping authorization-server `issuer` canonical and matching callback `iss` byte for byte.
- **Scope and Google params**: Scope derives before registration in order: preconfigured client, challenge, then `scopes_supported`, appending `offline_access` when advertised. Google requests MUST include `access_type=offline` and `prompt=consent`.
- **Client resolution**: Resolves Space client, Deployment client (matching URL), then public dynamic registration (carrying derived scope in registration and cache key). Servers without a usable client fail with a fixed reason asking an Admin to configure one.
- **Confidential client secrets**: Preconfigured secrets stay in `mcp:{server}:oauth-client` alongside client id and auth method (`client_secret_basic` or `client_secret_post`). Refreshes send that secret only when both match the stored envelope.
- **Source isolation**: Envelopes record client source (Space, Deployment, DCR) and sign-in descent id. Setting a Space client preserves existing Deployment and DCR refresh sessions.
- **Client replacement and binding**: Replacing or clearing a Space client deletes all stored envelopes for that server; clearing when unset is idempotent. Pending browser sign-ins bind to the client write generation so clears or replacements reject their callbacks.
- **Single-flight refresh**: Refresh is single-flight per `(server, scope)` with compare-and-swap rotation, keeping the prior refresh token if omitted. `invalid_grant` and `unauthorized_client` mark the credential failed (`auth_required`) until re-sign-in.
- **Retry rules**: A 401 SHOULD refresh once and retry once using only a rotation of the same sign-in descent id. A 403 MUST NOT retry, and transient token errors MAY use an unexpired access token.

## Record

| Event kinds | Class and gate | What it records |
| --- | --- | --- |
| `neha.mcp.server.{added,updated,removed}` | Authority | MCP server config, scope, and connecting Account |
| `neha.mcp.server.auth_required` | Presentation (`mcp_server_auth_required`) | Plugin lazy-auth declaration for a server |
| `neha.mcp.oauth_client.{set,cleared}` | Presentation (`mcp_oauth_client`) | Public Space OAuth client metadata and write generation; never secrets |
| `neha.plugin.{installed,updated,removed}` | Authority | Plugin version, digest, commit, and components |
| `neha.plugin.reported` | Presentation | Skipped parts from install, one line each |
| `neha.plugin.{enabled,disabled}` | Authority | Whether the Space offers the Plugin |
| `neha.bot.mcp.{enabled,disabled}` | Authority | Bot server enablement |
| `neha.skill.{added,updated,removed}` | Authority | Skill content, Space or Bot scope, and source Plugin |
| `neha.bot.skill.{enabled,disabled}` | Authority | Bot Skill enablement |

Presentation kinds let readers lacking their capability skip them and continue replay without stopping on unknown Authority kinds.

## Skills

- **Context and companions**: Enabled Skill names and descriptions enter Bot context while bodies load on demand. `references/` and `assets/` validate read-only under per-file and total size limits, rejecting symlinks and escaping paths; the `skill` tool lists and reads reference text without executing it.
- **Scripts and instructions-only gate**: Skill scripts execute as `run_skill_script` Actions under [Approvals](../bot/approvals/design.md). Setting a Space to instructions-only disables all Skill script execution; unchanged Skill names preserve ids, Bot bindings, and script Approval rules across updates.

## Cards

- **Wire version and permissions**: `app` Cards record `server` and optional `permissions` (at most eight; only `clipboard-write` is recognized). Cards carrying those fields or `app_context` write the newer `neha.message.added` version; v1 Cards read as disconnected, and unknown Card kinds render placeholders without halting replay.
- **Relay and isolation**: App commands target only the Card's recorded server using the reader's (else Space's) credential, never the sender's. Apps see only app-visible tools and `ui://` resources with one confirmation on `annotations.destructiveHint`, and frames share no Space origin or Session.
- **Model context**: Mounted Apps MAY attach `ui/update-model-context` to the next Message in that Chat or Group Thread (never across Threads; replies MUST name a same-Thread Card). State caps at 4 entries, 4 KiB each, and 16 KiB total as Model context only.
- **Scrubbing**: Every `ui://` document, Card payload, relayed answer, and `app_context` passes Vault [scrubbing](../vault/design.md#scrub). Tainted Cards are refused; invalid, oversized, or residual-secret `app_context` entries drop without rejecting the Message.

## Failures

- **Version and fault isolation**: Plugins outside `engines.neha` are refused with the accepted range. One Plugin or server failure never blocks other Plugins, sibling servers, or Skills.
- **Safe failure reporting**: Runs receive unreachable enabled servers as name plus one fixed reason (`auth_required`, `unreachable`, `failed`, or deployment refusal), never URLs, headers, tokens, or upstream error text.
