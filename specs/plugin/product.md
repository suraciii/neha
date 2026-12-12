# Plugin

## Authority

Owned by plugin; [design.md](design.md) states technical boundaries. [Bot](../bot/product.md) uses MCP servers and Skills, [Approvals](../bot/approvals/product.md) governs execution, and [Client](../client/product.md#plugins) owns Plugins chrome.

## Laws

1. A Plugin adds MCP tools and Skills to Bots while Neha's built-in components stay fixed.
2. The built-in official Plugin index (`builtin://official`) is embedded, read-only, and enabled by default.
3. Installing or updating a Plugin MUST NOT execute code from its archive.
4. MCP credentials MUST stay in the Vault and MUST NOT enter a Bot's context.
5. A Plugin adds no authority: its tools and Skills follow the same [Approval rules](../bot/approvals/product.md) as built-in capabilities.
6. A same-source update MUST preserve matching component identities along with their Vault credentials, Bot bindings, and Approval rules.

## Indexes and roles

A **Plugin index** is a read-only directory (`builtin://official` or an Operator HTTPS index). Operators MAY disable built-in discovery (`[plugins] builtin_index = false`) without affecting installed Plugins; failing indexes never block others, and official names and icons belong to `builtin://official` alone.

The built-in index ships first-party Streamable HTTP servers and the Skill-only coding-agent packages `codex` and `pi`, which carry one Skill and no MCP server.

Bots use only owner-enabled servers and Skills; User-scoped servers appear only for that User.

| Action | Permitted actor |
| --- | --- |
| Browse indexes and read installed details | Any signed-in User |
| Install, update, remove, toggle Plugins; Space credentials, OAuth, or Skills | Admin |
| Connect personal MCP credential or OAuth client | Any signed-in User (own Account) |
| Enable Bot components or edit custom Bot Skills | Bot owner |

## Connecting servers and OAuth

- **States & auth**: Successful handshake (plus tool list if credentialed) is Connected; 401/403, revoked token, or auth-required is Sign-in required; transport errors report Connection failed. Public servers connect unauthenticated (optional OAuth metadata keeps them Connected); unavailable servers report only name and safe reason to Runs.
- **OAuth**: Uses browser PKCE with silent refresh and client precedence: Space client, Deployment client, then dynamic registration (showing exact Redirect URI when absent; secrets never re-display). Replacing or clearing a client forces re-sign-in; adding a Space client preserves existing Deployment or dynamic sessions.

## Installing, updating, and execution

- **Install & update**: Admins preview components, skipped parts, file-map digest, source, and pinned commit before installing (version mismatches refuse with accepted range; archives store in Space File store). Same-source updates align matching servers ([Updates](design.md#updates)) and Skill names; mismatches or removals drop old components keeping Record history ([design.md](design.md#record)).
- **Code, Cards, & Skills**: Skill scripts are the only Computer code a Plugin brings ([Approvals](../bot/approvals/product.md#action-approval-matrix); Admin instructions-only mode blocks them); `stdio` servers run only in Local or non-containerized Standalone Spaces. Sandboxed `app` Cards relay tools and `ui://` resources without Session access (confirming destructive tools once), and enabled Skills load bodies and read-only companions on demand ([Bot](../bot/product.md#skills)).
