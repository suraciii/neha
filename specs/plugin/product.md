# Plugin

## Authority

Owned by plugin. [Bot](../bot/product.md) uses Plugin-provided MCP servers and Skills, [Approvals](../bot/approvals/product.md) governs their execution, and [Client](../client/product.md#plugins) owns the unified Plugins view.

## Laws

1. A Plugin adds MCP tools and Skills to Bots while Neha's built-in components stay fixed.
2. The built-in official Plugin index (`builtin://official`) is embedded, read-only, and enabled by default.
3. Installing or updating a Plugin MUST NOT execute code from its archive.
4. MCP credentials MUST stay in the Vault and MUST NOT enter a Bot's context.
5. A Plugin adds no authority: its tools and Skills follow the same [Approval rules](../bot/approvals/product.md) as built-in capabilities.
6. A same-source update MUST preserve matching component identities along with their Vault credentials, Bot bindings, and Approval rules.

## Plugin indexes

A **Plugin index** is a read-only directory of Plugins browsable by Users and installable by Admins: Neha's embedded official index or an Operator-configured HTTPS index.

- **Official bundled index**: Neha embeds `builtin://official` enabled by default with zero configuration. Its initial entries are official first-party Streamable HTTP servers: Context7, Excalidraw, Fastmail, Gmail, Linear, Notion, and Sentry.
- **Disabling built-in discovery**: An Operator MAY disable the built-in index with `[plugins] builtin_index = false`. Disabling hides built-in entries from discovery while leaving installed Plugins intact.
- **Validation parity and resilience**: Built-in entries undergo the same preview and validation as external Plugins. Failing indexes report their reason without blocking other indexes, and truncated pages indicate omitted entries.
- **Official identity**: Official names, descriptions, and icons belong to `builtin://official` alone; a package from another source keeps its manifest identity.

## Roles and control

A Bot uses only the MCP servers and Skills its owner enabled; a User-scoped server is offered only while the Bot acts for that User.

| Action | Permitted actor |
| --- | --- |
| Browse indexes and read installed Plugin details | Any signed-in User |
| Install, update, remove, enable, or disable a Plugin | Admin |
| Connect a Space-wide MCP credential or Space OAuth client | Admin |
| Connect a personal MCP credential or personal OAuth client | Any signed-in User, for their Account |
| Enable or disable Plugin components for a Bot | The Bot's owner |
| Add or edit a custom Space Skill | Admin |
| Add or edit a custom Bot Skill | The Bot's owner |

[Client](../client/product.md#plugins) specifies the Discover, Added, Manual add, Add/Connect/Enable, and Plugin details flows.

## Connecting a server

| Probe outcome | Server state |
| --- | --- |
| Successful handshake (and tool list when credentialed) | Connected |
| HTTP 401/403, revoked token, or declared lazy-auth server | Sign-in required |
| Network or protocol error | Connection failed with a fixed safe reason |

- **Credentials and Vault storage**: A Plugin carries no credentials; servers requiring auth accept browser OAuth or a pasted access token stored write-only in the Vault. A public server MAY connect with no credential.
- **Optional vs required auth**: A Plugin MAY declare that a server requires sign-in before its tools become usable even if its anonymous handshake succeeds (such as Gmail's personal endpoint). Public servers publishing OAuth metadata only for optional sign-in (such as Context7) stay Connected without sign-in.
- **Unavailable servers**: Unreachable or unauthenticated servers remain listed. When enabled for a Bot, Runs receive the server name and a fixed safe reason so the Bot asks the User to reconnect.

## OAuth sign-in

- **Browser flow and refresh**: OAuth servers use browser authorization code flow with PKCE and store issued credentials in the Vault. Neha refreshes tokens silently; a revoked authorization transitions to Sign-in required until reconnected.
- **Client precedence**: Neha resolves OAuth clients in order: Space client (Admin-configured), Deployment client (Operator-configured in `config.toml`), then dynamic client registration. When none is available, Plugins informs Admins to configure a client and displays the exact Redirect URI; stored client secrets are never shown again.
- **Client changes**: Changing or clearing a configured client requires affected Users to sign in again. Adding a Space client for the first time preserves existing sessions signed in via a Deployment client or dynamic registration.

## Installing, updating, and removing

- **Sources and preview**: Admins install Plugins from `builtin://official`, a configured index, an allowed repository, or an allowed Linux directory. Preview reports servers, Skills, skipped parts, file-map digest, source, and pinned repository commit before install.
- **Version and digest checks**: Plugins outside the Space's supported Neha version range are refused with the accepted range. Install pins the previewed digest and source and stores the verified archive in the Space's File store so details survive restarts and Cluster moves.
- **In-place updates**: Re-installing an existing Plugin name from the same source updates in place, reusing identities for matching servers (per [Updates](design.md#updates)) and matching Skill names. Matching components keep their Vault credentials, Space OAuth client, refresh tokens, Bot bindings, and Approval rules.
- **Identity mismatch and removal**: A source change, changed server connection identity, removed component, or Plugin removal deletes old components along with their credentials, Bot bindings, and Approval rules. Record history remains intact.

## Code on a Computer

- **Skill scripts**: Any reference launching a program on a Computer counts as code; Skill scripts are the only such code a Plugin can bring, running as Bot Actions under Approval.
- **Server placement**: `stdio` MCP servers run only in Local Spaces or non-containerized Standalone Spaces. Multi-Space, containerized Standalone, and Cluster Spaces refuse both install and launch.

## Cards

- **Interactive App Cards**: An MCP tool MAY return an interactive `app` Card recording its owning server and optional sandbox permissions (`clipboard-write`). The Card has no Session access and inherits client theme and language; [Client](../client/product.md#a-chat) owns card shell framing.
- **Relay and fullscreen**: Through the Space, the App calls app-visible tools, reads `ui://` resources, confirms once before destructive tools, and shows a quiet connect hint when auth is needed. Users MAY expand to fullscreen and return without losing App state.

## Skills

- **Ownership and loading**: Installing a Plugin adds its Skills to the Space; custom Skills MAY be edited in place without losing identity or Bot bindings. Enabled Skill names and descriptions enter Bot context, while bodies load on demand; Bot-authored Skills are covered by [Bot](../bot/product.md#skills).
- **Scripts and companions**: A Skill MAY bundle scripts plus read-only `references/` and `assets/` listed and read through the `skill` tool. Scripts run as Bot Actions under [Approvals](../bot/approvals/product.md#action-approval-matrix): Hosted unasked (unless Ask rule), Local once per `(Acting User, script)` across Bots, SSH via `ssh_action` (read-only refuses).
- **Instructions-only mode**: An Admin MAY set a Space to treat Skills as instructions only. While enabled, no Skill script executes or reaches a Computer.

## The record

Plugin tool calls enter the Record as Actions, and removing a Plugin leaves Record history intact; [design.md](design.md#record) specifies the Event kinds.
