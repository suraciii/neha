# Plugin

## Authority

Owned by plugin. Every part of Neha is a Plugin, so every topic depends on this one for what it can be replaced with.

## Laws

1. Every part of Neha outside the Kernel is a Plugin.
2. A built-in Plugin ships with Neha and is available on every Space.
3. A Plugin holds no record.
4. The Kernel is fixed, and a Plugin attaches to it.
5. A Plugin adds no authority: a tool it brings asks like a built-in tool, and a skill it carries grants nothing.

## Built-in Plugins

Neha ships with its own Plugins: the model adapters, the tools, a Bot's loop, and the Group.

Every Bot on every Space can use the built-in Plugins. A built-in Plugin is replaced only by a new version of Neha.

## What a Bot gets from Plugins

A Bot's loop, its tools, and its model adapter each come from a Plugin.

A Bot uses only the MCP servers and skills its owner enabled for it. A server a User added is offered to the Bot only while the Bot acts for that User.

## Integrations

An integration with another service is a Plugin. It connects a tool, mirrors a Group to another surface, or brings an outside agent in.

A bridge carries Messages between Neha and the other surface. The record stays in the Space; the other surface holds a copy. A bridge is built in; a package brings none.

## The record

A Plugin reads and writes the Space's record like a member. Removing a Plugin leaves the record as it was. [design](design.md#record) states what an installed Plugin can write.

## Adding tools directly

An Admin adds an MCP server for the Space under a name, and a User adds one for themselves or connects a Space's server with their own credential. The one who connects it supplies the credential: an access token, or a sign-in the browser completes.

The Bot never sees the credential. A server the Space cannot reach stays listed and shows as not connected; a Bot that calls its tool gets that answer and says so.

## Installing a package

An Admin installs a package from a source an Admin allows. A source is a repository, a directory, or an entry in a package index. The install pins the package's content and, for a repository, one commit.

Before the install, the Space reads the package and shows what it would bring: its servers, its skills, and the parts it would skip. A package that changed after that report is refused, and the report is read again.

A package that supports other Neha versions than the Space's is refused, and the report names the range.

Installing runs no code. Removing a package removes the servers and skills it brought, and leaves the record as it was.

## Package page

Each installed package has a page. The page states the package's name, description, version, author, homepage, source, commit, and digest.

The page shows the package's icon and its preview image, when the package declares usable ones. It lists the servers and skills the package brought, and the parts the install skipped, as the install reported them.

The page states the Neha versions the package supports, when it declares them. It states whether the Space's version is inside that range.

The page states whether the Space offers the package. An Admin changes that state there.

Only an Admin reads a package page.

## Browsing packages

An operator configures the package indexes a Space reads. A package index is an HTTPS directory with an `index.json` at its base that lists packages. An Admin's Browse tab lists the packages those indexes offer.

Browse groups the packages by category and searches names, descriptions, and keywords. It states when a page leaves packages out, so a large index is not mistaken for a short one.

Selecting a package reads it before the install, and its page states what it would bring, as an install report does.

Installing from Browse verifies the archive against the digest the index states, then pins the package's content the page showed. A package that changed after the page, in content or source, is refused. The installed page states the source address the package came from.

An index that answers with an error is listed with the reason, and another index still lists its packages.

Only an Admin browses packages and installs from an index.

## Code on a Computer

A reference that starts a program on a Computer counts as code. A skill's script is such a reference, and it runs as one of the Bot's actions under the Bot's approvals; a package brings no other.

## Cards

A tool MAY answer with an interactive Card in the Chat. The Card cannot read the User's session, and it shows the client's current theme and language. The client frames it in the same raised, hairline card shell as the Chat's other in-chat cards, with the 14px corner those cards carry.

## Skills

A skill adds no authority: its instructions carry only what the Bot was already allowed to do.

A package can carry skills; installing it creates their entries in the Space's library.

An Admin adds a skill to the Space's library; a Bot's owner adds one to that Bot's library and enables skills for the Bot. A skill that a Bot wrote itself is not installed; [Bot](../bot/product.md) covers it.

A script that a skill carries runs only as one of the Bot's actions, and its first run for the Bot and the acting User asks before it proceeds.

An Admin can set a Space to treat skills as instructions only; then the scripts of a skill never reach a Computer.

## Gaps

- A Bot whose loop is an outside harness is not yet specified.
