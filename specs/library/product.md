# Library

A Bot's Library groups readable Pages it authored and Files it delivered. A Board's Outputs view groups Pages authored and Files delivered inside that Board. This page states both views and their shared Page contract.

## Authority

Owned by library. Library depends on [Space](../space/product.md) for bytes and identities, on [Bot](../bot/product.md) for authors, on [Messaging](../messaging/product.md#chat), [Group](../messaging/group/product.md), and [Board](../board/product.md) for sources and Page Cards, and on [Client](../client/product.md) for presentation.

## Laws

1. A Page has one owner, one author Bot, and one immutable source Chat, Group, or Board; a shared Page's owner MAY transfer to the Space Owner when its owner leaves.
2. Only its author Bot, acting for its owner, changes a Page's content, and every change appends a Page version.
3. Page access is independent of Bot access; Group access follows the named Group's Grants, and Board access follows the named Board's Grants.
4. A Page Card names a Page and a version and carries no Page content.
5. A read-only archived Page keeps its content immutable while its owner MAY still rename, reshare, or delete it.
6. Only the Page's owner changes its title, sharing, or existence.
7. Neither a Bot's Library nor a Board's Outputs view holds a record of its own.

## Library view

A reader opens a Bot's Library from the Library tab of the Bot's details panel ([Client](../client/product.md#bots)). It lists readable Pages the Bot authored and Files the Bot delivered in readable Chats, Groups, and Boards without holding separate Record state.

- **Exclusions and filtering**: User-uploaded Files, Workspace files, Memory entries, Vault entries, Skills, and Plugins never appear. The Space filters server-side so unreadable names or titles never leak, and readable Pages remain listed even after their source Chat, Group, or Board is deleted.
- **Rows**: A Page row shows current title, `Page`, current version, and non-owner marker, opening the current version in the [Page viewer](#opening-a-page) (never a Card's version). A File row shows name, size, and time, downloading directly with no preview or editor; deletions or access revocations remove rows on Space events.
- **Filters and grouping**: Filters cover `All`, `Pages`, `Files`, and `Shared` (non-owned Pages only, no Files); an empty filtered list says so distinctly from an empty Library. Viewer-local pins sort first without repeating in local-time groups (`Today`, `This week` starting Monday, `Older`), each ordered newest first.
- **States and boundaries**: Empty, loading, and retryable error states stay distinct, and open views update live from the Record without polling. A Library is not a file manager, Workspace, or knowledge base: it offers no upload, rename, move, delete, preview, edit, old-version list, or search.

## Board outputs

A Board's Outputs view is a read-only projection over the Record listing Pages authored and Files delivered across that Board's Tasks and Threads, regardless of author Bot.

A Page created in a Board defaults to `PageAccess::Board`, following that Board's Grants. Readers see only readable Pages and Files, and outputs remain readable after the Board is archived.

## Pages

### Creation

A Bot authors a Page in its Chat, Group, or Board Thread by writing UTF-8 HTML and a title in its Workspace and saving via [CLI](../cli/product.md#pages).

- **Versioning and Cards**: The first save creates version 1, stores the HTML blob, and posts one Page Card in the source Thread or Chat. Later saves append versions keeping the title and post no new Card.
- **Ownership and source**: Every save acts for the Run's Acting User, who owns the Page. The source Chat, Group, or Board records provenance only and grants no access by itself.
- **Bounds**: Content MUST be 1 byte to 2 MiB of UTF-8 HTML, and titles MUST be 1 to 200 UTF-8 bytes without control characters; invalid saves fail before recording. Inline CSS and scripts work, while network requests and Space, File, or other-origin access are blocked.

### Page Card

A Page Card (`page` kind) carries only the Page id and the version shown when posted—never title, HTML, or content—and is not a File.

It always opens the current version and displays **New updates available** when the current version is newer. Readers without access see a generic **Private page** Card with no title, version, or leak; deleting the source Chat, Group, or Board removes its Cards without deleting the Page.

### Versions

Every Page version is immutable and increments by one per save, and a Page always opens its current version. The Record retains older versions without exposing an old-version browser; a Page Card's version serves only for the update notice.

Title is metadata rather than content: renaming appends no version and updates every openable Card, viewer, Library row, and Board Outputs row.

### Reading and sharing

New Chat Pages default to `Private`, new Group Pages default to `PageAccess::Group`, and new Board Pages default to `PageAccess::Board`.

| Access | Readers |
| --- | --- |
| Private | Owner only |
| People | Owner and named Space Members (non-members refused; list never names owner) |
| Space | Every Member of the Space |
| Group (`PageAccess::Group`) | Readers under the named Group's Grants |
| Board (`PageAccess::Board`) | Readers under the named Board's Grants |

- **Controls**: The viewer offers Private, People, and Space while preserving unchanged Group or Board access; the CLI also offers `--group` and `--board`.
- **Boundaries and revocation**: Pages have no public links, never inherit access from source Chats or Bot access, and allow sharing edits only by the owner (not Space Admins). Revocations and Group or Board Grant changes take effect immediately, including inside an already open viewer.

### Opening a Page

Readers open a Page from a Page Card, a Bot's [Library view](#library-view), or a [Board outputs](#board-outputs) view. The viewer displays current title, version, sandboxed HTML, and a Back control.

Sandboxed HTML MAY run inline scripts and styles but has no same-origin access, network, forms, popups, top-level navigation, or Space access. The Space serves the current version only, checks access on every request, and renders unreadable Pages as a generic unavailable state without revealing existence.

### Renaming and deleting

Only the owner MAY rename (`neha page rename <id> <title>` or viewer) or delete (`neha page delete <id>` or viewer) a Page. Space Admins cannot delete another User's Page.

Deletion revokes all shares, removes the Page from Library and Board Outputs views, and makes its Cards show the unavailable state. Content blobs stay in the Record unreachably.

### Lifecycle

A Page survives deletion of its source Chat, Group, or Board: its Cards disappear while the Page and Library row stay with an unavailable source link.

- **Deleting the author Bot**: Deletes Pages whose owner also owned the Bot and revokes their shares. Pages another User owns through that shared Bot archive read-only while keeping their access.
- **Owner leaving the Space**: Transfers shared Pages read-only to the Space Owner while preserving People, Space, Group, or Board access, and deletes private Pages.

### CLI

[CLI](../cli/product.md#pages) owns Page commands. A Bot's shell saves Page content; a User's credential reads and manages Pages without authoring them.

## Gaps

- Board Outputs views and `PageAccess::Board` are not yet implemented.
- The viewer cannot select or restore Group or Board access for a Page.
- Library pins stay per browser profile instead of syncing across devices, and opening a Page from a Bot's Library requires Bot access.
