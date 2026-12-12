# Plugin

## Authority

Owned by plugin. [Bot](../bot/product.md) uses the MCP servers and Skills that Plugins provide; [Client](../client/product.md#plugins) presents them in one view.

## Laws

1. A Plugin adds MCP tools and Skills to Bots.
2. Neha's built-in components stay fixed while Plugins extend a Bot's capabilities.
3. The built-in official Plugin index is embedded, read-only, and enabled by default.
4. Installing or updating a Plugin MUST NOT execute code from it.
5. An MCP credential MUST stay in the Vault and MUST NOT enter a Bot's context.
6. A Plugin adds no authority: its tools and Skills follow the same Approval rules as built-in capabilities.
7. An update MUST preserve unchanged component identities and keep their Vault credentials, Bot bindings, and Approval rules.

## Plugin indexes

A **Plugin index** is a read-only directory of Plugins that Users can browse and Admins can install from: either Neha's built-in official index or an external index an Operator configures over HTTPS.

Neha embeds a read-only official Plugin index with the identifier `builtin://official`. It needs no configuration and is enabled by default.

An Operator MAY disable the built-in index with `[plugins] builtin_index = false`. Disabling it hides the built-in entries from discovery and leaves installed Plugins unchanged.

The built-in index contains official first-party remote Streamable HTTP MCP servers. Its initial entries are Context7, Excalidraw, Fastmail, Gmail, Linear, Notion, and Sentry.

A built-in Plugin receives the same preview and validation as any other Plugin.

## What a Bot gets from Plugins

A Bot uses only the MCP servers and Skills its owner enabled for it. A User-scoped server is offered only while the Bot acts for that User.

Neha's built-in loop and other built-in parts stay fixed.

## Roles and control

| Action | Who |
| --- | --- |
| Browse the official Plugin index and configured Plugin indexes | Any signed-in User |
| Read the installed Plugin list and Plugin details | Any signed-in User |
| Install, update, remove, enable, or disable a Plugin | Admin |
| Connect a Space-wide MCP credential | Admin |
| Connect a personal MCP credential | Any signed-in User, for their own Account |
| Configure the Space's OAuth client for an MCP server | Admin |
| Configure an OAuth client for a personal MCP server | The User who connected it |
| Enable or disable Plugin components for a Bot | The Bot's owner |
| Add a Space Skill or edit a custom Space Skill | Admin |
| Add a Bot Skill or edit a custom Bot Skill | The Bot's owner |

## Connecting a server

An MCP server MAY need no credential. A successful handshake connects it without one.

| Result | State |
| --- | --- |
| Successful handshake | Connected |
| HTTP 401 or 403 | Sign-in required |
| Network or protocol failure | Connection failed with a fixed safe reason |

The client offers browser sign-in or an access token. The Space stores either in the Vault and never shows the value again.

A Plugin carries no credential.

A server that cannot connect stays listed, and a Bot that calls its tool receives that result.
An enabled server that cannot be called is named to the Bot with a fixed reason. The Bot asks the User to reconnect it in Plugins.

## OAuth sign-in

An MCP server MAY require an OAuth sign-in instead of a pasted token. Neha runs the authorization code flow with PKCE in the browser and stores the issued credential in the Vault.

Neha refreshes the credential without the person's involvement. A revoked authorization changes the server to sign-in required, and a new sign-in restores it.

An Admin MAY configure the Space's OAuth client for a server. A Deployment Operator MAY configure one for every Space in `config.toml`.

Neha uses the Space's client first, the Operator's client second, and dynamic client registration last. A server that offers none of them shows that an Admin MUST configure a client.

A package MAY declare that one of its servers needs a sign-in before its tools are usable even when the anonymous handshake succeeds. Gmail's personal endpoint is such a server: Plugins shows Sign-in required until the User connects it. A public server that publishes OAuth metadata only for optional sign-in, such as Context7, stays Connected without one.

The Plugins view shows the exact Redirect URI to register at the provider. A stored client secret is never shown again.

Changing or clearing a configured client asks everyone who signed in through it to sign in again.

Setting a Space client for the first time keeps sessions that signed in through a Deployment client or dynamic registration: they keep refreshing with their own client.

## Installing and previewing

An Admin installs a Plugin from the built-in Plugin index, a configured Plugin index, an allowed repository, or an allowed Linux directory.

Before installation, Neha reads the Plugin and reports its servers, Skills, skipped parts, digest, and source. A repository source also names its pinned commit.

A Plugin outside the Space's supported Neha version range is refused. The report names the accepted range.

An install names the digest and source that the preview showed. A Plugin that changed either is refused.

Neha stores the verified Plugin archive in the Space's File store. The installed Plugin needs no local directory, and its details remain readable after a restart or a Cluster node change.

## Updating and removing

Installing a Plugin with an existing name updates it in place. A server keeps its identity only when its connection identity is unchanged; a Skill keeps its identity when its name is unchanged.

[Design](design.md#updates) defines connection identity. An update preserves Vault credentials, Bot enablement, and Approval rules for components that keep their identities.

A server that keeps its identity also keeps its Space OAuth client and every stored refresh credential.

Component alignment also requires the same Plugin source; a source change removes all old components and adds new ones without migrating Vault credentials, Bot bindings, or Approval rules.

A changed server connection identity removes the old server and adds a new one, so the User MUST reconnect, enable it again, and approve its tools again. Components removed by the new version lose their Bot bindings, Approval rules, and any stored credentials.

Removing a Plugin removes the servers and Skills it brought, their Bot bindings, their Approval rules, and their stored credentials. The Record's history stays unchanged.

## Plugins view

The sidebar's Plugins entry opens one view with Discover, Added, and a quiet Manual add action. Discover is the default.

Every signed-in User MAY browse and read this view. Write controls follow the role rules above.

Old Integrations and Skills routes open the unified Plugins view.

### Discover

Discover lists built-in Plugins before configured-index Plugins. It searches names, descriptions, and keywords and groups entries by category.

If a result page leaves entries out, Discover says so. A Plugin index that fails lists its reason while other indexes still show their Plugins.

An Admin sees Add or Update where available. Another User sees a quiet notice that an Admin adds the Plugin.

Selecting an entry opens its preview. Adding a built-in Plugin installs it directly; another source shows its preview before confirmation.

### Added

Added lists installed Plugins and any custom MCP servers or Skills. A Plugin row shows its connection state and how many Bots use it.

### Manual add

Manual add offers a custom MCP server, a custom Skill, and installation from a repository or URL. Repository and URL installation is Admin-only.

### Add, connect, and enable

After an Admin adds a Plugin, the view continues to connection when sign-in is required. A server that needs no credential skips that step.

The Bot's owner then enables the Plugin's components. With one Bot, the flow enables all components for that Bot and offers Undo.

With several Bots, the view shows a switch for each Bot the User owns.

### Plugin details

Every signed-in User MAY read an installed Plugin's details. The view shows its name, version, description, author, homepage, and whether the Space offers it.

For a Plugin with MCP servers, the view shows their connection state. The view shows its icon and preview when they are usable.

Source address, commit, digest, supported Neha versions, whether the Space's version is supported, and skipped parts appear in collapsed technical details.

A homepage link appears only for an HTTP or HTTPS address.

The view shows a switch for each Bot the reader owns. A User MAY connect or replace their own MCP credential there.

An Admin MAY open a server's OAuth client settings to set or clear the Space's client and read the Redirect URI. A personal server's owner MAY do the same for their server. A submitted secret is never shown again.

The view lists connected MCP tools by name and description. It shows each Skill's instructions, reference and asset file names, and scripts as read-only content.

An Admin MAY update, disable, enable, or remove the Plugin there. A custom Skill remains editable by the User who is allowed to change it.

## Code on a Computer

A reference that starts a program on a Computer counts as code. A Skill's script is such a reference, and it runs as one of the Bot's Actions under the Bot's Approvals; a Plugin brings no other.

A Plugin's `stdio` MCP server runs only in a Local Space or a non-containerized Standalone Space. Multi-Space, containerized Standalone, and Cluster Spaces refuse the install and any later launch.

## Cards

A tool MAY answer with an interactive Card in the Chat. The Card records the server that made it and MAY record the sandbox permissions that server declared. It cannot read the User's Session, and it shows the client's current theme and language.

The client frames it in the same raised, hairline card shell as the Chat's other in-chat cards, with the 14px corner those cards carry.

Through the Space, the App calls the server's app-visible tools and reads its `ui://` resources. The Card asks once before it runs a destructive tool. An App whose server needs authentication shows a quiet connect hint.

The reader MAY expand the Card to fullscreen and return without losing the App's state. A declared `clipboard-write` permission reaches the App.

## Skills

A Skill adds instructions and no authority. A Plugin's Skills join the Space's Skills when installed.

An Admin adds a Skill for the Space or edits a custom Skill there. A Bot's owner adds a Skill for that Bot or edits a custom Skill there.

Editing a custom Skill keeps its identity and Bot enablement.

A Skill's name and description enter the Bot's context when the owner enables it. Its body enters when the Bot loads it.

A Skill the Bot wrote itself is not installed; [Bot](../bot/product.md) covers it.

A Skill MAY carry scripts, `references/`, and `assets/`. Scripts run only as Bot actions under Approval.

The first script run for a Bot and Acting User asks before it proceeds.

`references/` and `assets/` are read-only companion files. The Bot's `skill` tool lists reference file names and reads reference text by file name.

An Admin MAY set a Space to treat Skills as instructions only. Then no Skill script reaches a Computer.

## The record

Plugin calls enter the Record as Actions. Removing a Plugin leaves the Record's history unchanged.

[design](design.md#record) states what an installed Plugin can write.
