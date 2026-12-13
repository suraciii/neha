# Plugin

[product.md](product.md) states observable behavior. This page states extension points, archive safety, updates, server isolation, lazy loading, OAuth, and Record boundaries.

## Authority

Owned by plugin. [Bot](../bot/product.md) uses Plugin MCP servers and Skills, [Approvals](../bot/approvals/design.md) governs execution, and [Vault](../vault/design.md) stores and scrubs credentials.

## Laws

1. Every installed Plugin pins one deterministic file-map digest, plus one commit hash for repository sources.
2. Non-built-in server code runs in an isolated process unable to read Space files, except an Admin-allowed unsandboxed server on Windows.
3. Neha loads no dynamic library and hot-reloads no Plugin; built-in extension points are compile-time closed sets.
4. Plugins hold no Record of their own and record contributions only as Kernel-defined Event kinds via the Command surface.
5. Every MCP credential, `ui://` document, Card payload, and `app_context` passes through Vault [scrubbing](../vault/design.md#scrub) and never reaches a Bot, Record, or Computer.
6. Component identity reuse across updates requires an identical Plugin source and exact connection or Skill identity match.

## Extension points

Built-in behaviors dispatch exhaustively over compile-time closed sets; Plugins add data-only MCP tools and Skills without changing Kernel or replay.

| Extension point | Closed set | Owner |
| --- | --- | --- |
| Model adapter | `ProviderProtocol`: Chat Completions, Responses, Anthropic Messages | [Model](../model/product.md) |
| Bot tool | Built-in tool table; Plugin MCP tools are data | [Bot](../bot/product.md) |
| Sign-in method | Passkey, password, Email code, External identity provider, Authenticator | [Identity](../identity/product.md) |
| Record Event | `EventData`, exhaustively reduced | [Space](../space/design.md#events) |
| Card kind | Built-in kinds; unknown kinds render placeholders and replay opaquely | [Messaging](../messaging/product.md) |

## Archive and source safety

- **Validation**: Archives follow Agent Plugins layout (`plugin.json`, `skills/`, `mcp.json`, `extensions["ai.neha"]`) and validate against bundled schemas with zero remote fetches or code execution. Invalid manifests reject; invalid components skip with a report, and `engines.neha` gates Space CalVer via Cargo SemVer comparators.
- **Storage & guards**: Verified archives store in Space File store by digest (≤ 64 MiB read cap, retained after removal) before emitting Events; preview and install pin identical checks. `builtin://official` validates offline; external HTTPS indexes (≤ 8 bases; loopback HTTP, no userinfo) enforce 30s timeouts, no redirects, 5 MiB/8 MiB caps, `sha256`, and safe paths.
- **Skill-only partners**: `builtin://official` also ships `codex` and `pi`, each `plugin.json` and one `skills/<name>/SKILL.md` with no `mcp.json`. They validate through the same digest and preview pipeline without network requests.

## Updates

| Source or component | Identity required to align or reuse ID |
| --- | --- |
| Source | Same `builtin://official`, index base, repository source, or directory source |
| HTTP server | Same name and URL |
| `stdio` server | Same name, command, args, `cwd`, `data_cwd`, and `env` |
| Skill | Same name |

Source changes drop all old components without migrating credentials, bindings, or Approval rules.

## Server isolation and tools

- **Placement & sandboxing**: `streamable-http` runs over HTTPS or loopback HTTP; `stdio` runs only in Local or non-containerized Standalone Spaces (others MUST refuse install and launch). Sandboxed `stdio` MUST block Space home, Neha config, and Computer credentials, extract read-only roots with persistent data, pass one credential env var, and skip unsandboxed Windows unless Admin-permitted.
- **Namespace**: Models see `mcp__<server>__<tool>` (unique `[A-Za-z0-9-]` server name; sanitized, truncated, or colliding tools append a `(server, tool)` hash). Records and Approvals bind `(server_id, original_tool_name)`, and credentials key on `(server_id, scope)`.
- **Lazy loading**: Runs with ≤ 20 model-visible tools load inline; above 20, Space MUST withhold schemas behind `load_mcp_tools` with a deterministic catalog (≤ 120 tools / 8 KiB, else counts). Loaded tools append without reordering, enforce visibility/credential filters, trigger no Approval or taint, and replay from recorded answers.

## Credentials

- **Lookup**: Calls check Acting User credentials first, then Space; uncredentialed HTTP servers connect anonymously unless declared auth-required or paired with a preconfigured OAuth client. Credentialed servers MUST pass tool listing (refresh-once on failure, else `auth_required`).
- **Isolation & errors**: OAuth envelopes store separately from static bearer rows so legacy readers never misread envelopes. HTTP 401/403 report `auth_required`, errors emit fixed safe reasons without URLs or secrets, and failures isolate per Plugin or server.

## OAuth

MCP OAuth connects a Bot to a tool provider and shares no credential or Vault slot with Control Plane User sign-in.

- **Protocol & scopes**: Uses PKCE S256, RFC 8707 `resource` bound to canonical server URL, server transport policy, and byte-exact callback `iss` matching canonical `issuer` (allowing origin trailing-slash variance). Scope derives from preconfigured client, challenge, then `scopes_supported`, adding offline consent where required.
- **Clients & isolation**: Resolves Space, Deployment, then dynamic client registration; confidential secrets send only when client ID and auth method match. Adding a Space client keeps Deployment/DCR sessions; replacing or clearing drops all server envelopes and invalidates pending callbacks via write generation.
- **Refresh & retries**: Refresh is single-flight per `(server, scope)` with CAS rotation (`invalid_grant`/`unauthorized_client` mark `auth_required`). A 401 SHOULD refresh once and retry once within the same descent ID; a 403 MUST NOT retry.

## Skills, Cards, and Record

- **Skills**: Companion `references/` and `assets/` validate read-only within size limits without symlinks or escaping paths.
- **App Cards**: Relay targets only the Card's server using reader's (else Space's) credential with zero Space origin or Session access. Same-Thread `app_context` (≤ 4 entries, 4 KiB each, 16 KiB total) and payloads pass Vault [scrubbing](../vault/design.md#scrub), dropping invalid entries.

### Record

Plugin, MCP server, and Skill lifecycle mutations commit as Kernel-defined Authority Events. Optional metadata uses Presentation Events so older readers skip without halting replay ([Space](../space/design.md#events)).
