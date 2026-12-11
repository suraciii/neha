# Library

A Bot's Library groups the Pages it authored, which a reader opens, and the Files it delivered, which a reader downloads. A Board's Outputs view groups the Pages authored and Files delivered inside that Board. This page states both views and the Page model they share.

## Authority

Owned by library. A Library depends on [Space](../space/product.md) for its bytes and identities, on [Bot](../bot/product.md) for the author and its shell, on [Chat](../messaging/chat/product.md), [Group](../messaging/group/product.md), and [Board](../board/product.md) for a Page's source, and on [Message](../messaging/message/product.md) for the Page Card. [Client](../client/product.md) owns how a reader sees them.

## Laws

1. A Page has one owner, one author Bot, and one source Chat, Group, or Board. The Bot and source do not change; a shared Page's owner MAY move to the Space Owner when its owner leaves the Space.
2. Only its author Bot, acting for its owner, changes a Page's content, and every change appends a Page version.
3. A Page's access is independent of the Bot's access. Group access follows the named Group's Grants, and Board access follows the named Board's Grants.
4. A Page Card names a Page and a version; it carries no Page content.
5. A read-only archive keeps its content immutable. Its owner MAY still rename it, change its sharing, or delete it.
6. Only the owner changes a Page's title, sharing, or existence.
7. A Library holds no record of its own.

## Library view

A reader reaches a Bot's Library only through the Library tab of the Bot's details panel, beside Activity, Computer, Vault, Info, Rules & memory, and Automations, which [Client](../client/product.md#bots) shows. It lists the Pages the reader can read and the Files the Bot delivered in Chats, Groups, and Boards the reader can read.

A Library is a view: pinning an item changes no Page, File, Message, or Space state.

### What it holds

The Pages belong to the Bot: the reader sees the Pages of this Bot that the reader can read. The Files belong to the Bot: the reader sees the Files this Bot delivered in Chats, Groups, and Boards the reader can read.

A File another User uploaded, a Workspace file, a Memory entry, a Vault entry, a Skill, and a Plugin do not appear in a Library.

The Space filters both kinds before it answers. The Library never lists a Page, a File name, or a Page title the reader cannot read. A Page the reader can read through its owner, People, Space, Group, or Board access appears even when its source Chat, Group, or Board is gone.

### Rows

A Page row carries the Page's current title, the word `Page`, its current version, and whether the reader is not its owner. Activating the row opens the Page's current version in the [Page viewer](#opening-a-page). The row never opens the version a Card showed.

A File row carries the File's name, size, and time. Activating the row downloads the File. The File row carries no preview and no editor.

A row names only an item the reader can read. A removal, a Page deletion, or an access change removes the row when the Space reports it; the Library does not keep a stale row.

### Narrowing and grouping

Four filters narrow the list: All, Pages, Files, and Shared. Shared shows the Pages the reader reads as someone other than their owner; it shows no File. A narrowed list with no item states that it is empty rather than that the Library is empty.

A pin is a preference of the reader's viewer, held outside the record. A pinned item appears first and does not repeat in a time group. Pinning a File and pinning a Page use the same control.

The remaining rows fall into Today, This week, and Older by the time the Space reports. Each group orders its rows newest first.

The Library uses the viewer's local time for the boundaries, and the week starts on Monday.

### States

A Library with no item says so. A Library still loading says it is loading rather than empty. A failed read names the failure and offers a retry.

A Page Event or a File arrival refreshes the open Library. The Library follows the record; it does not poll, and it does not keep a removed item visible.

### Boundaries

A Library is not a file manager. It does not upload, rename, move, delete, preview, or edit a File, and it does not show older Page versions. It offers no search.

A Library is not a folder tree, a Workspace, or a knowledge base. A Bot's Library holds only what the Bot made and what the reader can read.

## Board outputs

A Board's Outputs view lists the Pages authored and Files delivered across that Board's Tasks and Threads, regardless of which Bot produced them. Like a Bot's Library, it is a read-only projection over the Record and holds no separate record of its own.

A Page created inside a Board defaults to Board access (`PageAccess::Board`), which follows that Board's Grants. A reader sees only Pages and Files they MAY read, and outputs remain readable after a Board is archived.

## Pages

### Creation

A Bot creates a Page in its Chat, Group, or Board Thread. It writes an HTML document and a title in its Workspace, then saves the document through its shell CLI. [CLI](../cli/product.md#pages) owns the commands.

The first save creates the Page with version 1, stores the HTML as a blob, and posts one Page Card in the source Chat, Group, or Board Thread. A later save of the same Page appends a version and posts no new Card.

Every save is authored by the Bot and acts for the User the run acts for; that User is the Page's owner. A later save keeps the Page's title.

A Page's source is the Chat, Group, or Board whose Run saved it. It records where the Page came from; it grants no access by itself.

A Page's content is UTF-8 HTML. A version is 1 byte to 2 MiB; the Space refuses a larger or empty document before it records the version.

A title is 1 to 200 UTF-8 bytes with no control characters. A Page MAY carry inline CSS and scripts; it loads no network resource and cannot reach the Space, its Files, or another origin.

### Page Card

A Page Card is a Card of kind `page`. Its data names the Page and the version the Message showed; it carries no title, HTML, or other Page content.

The Card opens the Page's current version, never the version its data names. When the current version is newer than the Card's version, the Card says **New updates available**.

A reader without Page access sees a generic Private page Card. It shows no title, version, or content, and it names no Page that the reader cannot already see.

A Page Card is a Message's Card, not a File. Deleting the source Chat, Group, or Board removes its Messages and Cards; it does not delete the Page.

### Versions

A Page version is immutable. A Page opens its current version, and the version number increases by one with every save.

The record keeps every version, but Neha offers no browser for an older version. A Page Card's version is provenance for the update notice, not a request for old content.

A title is metadata, not content: renaming a Page appends no version and changes every Card that can open it.

### Reading and sharing

A new Chat Page is private to its owner. A new Group Page defaults to Group access, and a new Board Page defaults to Board access. The owner shares it in one of three ways:

| Access | Who reads it |
| --- | --- |
| Private | Only the owner |
| People | The owner and the named Users of the Space |
| Space | Every member of the Space |

The record also carries Group access (`PageAccess::Group`) and Board access (`PageAccess::Board`), following the named Group's or Board's Grants. The viewer offers Private, People, and Space while the CLI also offers `--group` and `--board`; saving unchanged preserves Group or Board access, and choosing another audience moves off it.

A Page has no public link. Readers of the source Chat, Group, or Board do not inherit access except through Group or Board access, and a Bot's Users do not inherit access. Only the Page's owner changes its access; a Space Admin has no special Page right.

Sharing a Page with a User who is not a member of the Space is refused. A People list never names the owner.

A change to sharing takes effect for the next read. A reader whose access is revoked loses the Page and its content immediately, even when a viewer is already open. Group access follows Group Grant changes immediately, and Board access follows Board Grant changes immediately.

### Opening a Page

A reader opens a Page Card, a Page from its Bot's [Library view](#library-view), or a Page from a [Board Outputs](#board-outputs) view. The viewer shows the Page's current title and version and its HTML, and a Back control returns to the Chat, Group, Board, or Library it came from.

The HTML runs sandboxed: it MAY run inline scripts and styles, but it has no same-origin access, no network, no forms, no popups, no top-level navigation, and no access to the Space. The Space serves the current version only, with a policy that enforces those limits and with the reader's access checked on every request.

A Page that the reader cannot read shows a generic unavailable state. The client does not reveal whether the Page exists.

### Renaming and deleting

The owner renames a Page with `neha page rename <id> <title>` or in the viewer. A rename changes the title on every card, viewer, Library row, and Board Outputs row that shows the Page; it adds no version.

The owner deletes a Page with `neha page delete <id>` or in the viewer. Deletion revokes every share, removes the Page from its Bot's Library and Board Outputs, and makes its Cards show the unavailable state. The record keeps the content blobs; no reader reaches them.

Only the owner deletes a Page. A Space Admin cannot delete another User's Page.

### Lifecycle

A Page survives the deletion of its source Chat, Group, or Board. Its Cards go with that Chat, Group, or Board; the Page and its Library row stay, and its source link is unavailable.

A Page follows its Bot and its Space membership:

- deleting a Bot deletes the Pages whose owner also owned the Bot and revokes their shares; a Page another User owns through that shared Bot is archived read-only and keeps its access;
- a Page owner who leaves the Space transfers a shared Page to the Space Owner as read-only, preserves its People, Space, Group, or Board audience, and deletes a private Page.

### CLI

[CLI](../cli/product.md#pages) owns the commands. A Bot's shell saves Page content; a User's credential reads and manages a Page but never authors one.

## Gaps

Public links, old-version browsing, Page search, pin synchronization, sort controls, pagination, and File previews are not planned for the current product line.

Board Outputs views and `PageAccess::Board` are not yet implemented.

The viewer cannot select or restore Group or Board access for a Page.

Pins are per viewer and do not follow the caller to another browser profile. A caller can open a Page from the Library only when the caller can use the Bot.

A User cannot author a Page. Deleting a Bot follows the lifecycle above.
