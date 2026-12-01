# Page

## Authority

Owned by page. A Page depends on [Space](../space/product.md) for its bytes and identities, on [Bot](../bot/product.md) for the author and its shell, on [Chat](../messaging/chat/product.md) for its source, and on [Message](../messaging/message/product.md) for the Page Card. [Client](../client/product.md) owns how a reader sees it.

## Laws

1. A Page has one owner, one author Bot, and one source Chat; none of them changes.
2. Only its author Bot, acting for its owner, changes a Page's content, and every change appends a Page version.
3. A Page's access is independent of its source Chat and of the Bot's access.
4. A Page Card names a Page and a version; it carries no Page content.
5. Only the owner changes a Page's title, sharing, or existence.

## Creation

A Bot creates a Page in its Chat. It writes an HTML document and a title in its Workspace, then saves the document through its shell CLI. [CLI](../cli/product.md#pages) owns the commands.

The first save creates the Page with version 1, stores the HTML as a blob, and posts one Page Card in the Chat. A later save of the same Page appends a version and posts no new Card.

Every save is authored by the Bot and acts for the User the run acts for; that User is the Page's owner. A later save keeps the Page's title.

A Page's source Chat is the Chat whose run saved it. It records where the Page came from; it grants no access.

A Page's content is UTF-8 HTML. A version is 1 byte to 2 MiB; the Space refuses a larger or empty document before it records the version.

A title is 1 to 200 UTF-8 bytes with no control characters. A Page MAY carry inline CSS and scripts; it loads no network resource and cannot reach the Space, its Files, or another origin.

## Page Card

A Page Card is a Card of kind `page`. Its data names the Page and the version the Message showed; it carries no title, HTML, or other Page content.

The Card opens the Page's current version, never the version its data names. When the current version is newer than the Card's version, the Card says **New updates available**.

A reader without Page access sees a generic Private page Card. It shows no title, version, or content, and it names no Page that the reader cannot already see.

A Page Card is a Message's Card, not a File. Deleting the source Chat removes its Messages and Cards; it does not delete the Page.

## Versions

A Page version is immutable. A Page opens its current version, and the version number increases by one with every save.

The record keeps every version, but the first release offers no browser for an older version. A Page Card's version is provenance for the update notice, not a request for old content.

A title is metadata, not content: renaming a Page appends no version and changes every Card that can open it.

## Reading and sharing

A new Page is private to its owner. The owner shares it in one of three ways:

| Access | Who reads it |
| --- | --- |
| Private | Only the owner |
| People | The owner and the named Users of the Space |
| Space | Every member of the Space |

A Page has no public link and no Group sharing in the first release. A source Chat's readers do not inherit access, and a Bot's Users do not inherit access. Only the Page's owner changes its access; a Space Admin has no special Page right.

Sharing a Page with a User who is not a member of the Space is refused. A People list never names the owner.

A change to sharing takes effect for the next read. A reader whose access is revoked loses the Page and its content immediately, even when a viewer is already open.

## Opening a Page

A reader opens a Page Card or a Page from its Bot's [Library](../library/product.md). The viewer shows the Page's current title and version and its HTML, and a Back control returns to the Chat or Library it came from.

The HTML runs sandboxed: it MAY run inline scripts and styles, but it has no same-origin access, no network, no forms, no popups, no top-level navigation, and no access to the Space. The Space serves the current version only, with a policy that enforces those limits and with the reader's access checked on every request.

A Page that the reader cannot read shows a generic unavailable state. The client does not reveal whether the Page exists.

## Renaming and deleting

The owner renames a Page with `neha page rename <id> <title>` or in the viewer. A rename changes the title on every card, viewer, and Library row that shows the Page; it adds no version.

The owner deletes a Page with `neha page delete <id>` or in the viewer. Deletion revokes every share, removes the Page from its Bot's Library, and makes its Cards show the unavailable state. The record keeps the content blobs; no reader reaches them.

Only the owner deletes a Page. A Space Admin cannot delete another User's Page.

## Lifecycle

A Page survives the deletion of its source Chat. Its Cards go with the Chat; the Page and its Library entry stay, and its Chat link is unavailable.

The first release has no member removal and no Bot deletion. When those exist, a Page follows its Bot and its Space membership:

- deleting a Bot deletes the Pages in its Library and revokes their shares;
- a Page owner who leaves the Space transfers the Page to a Space Admin.

## CLI

[CLI](../cli/product.md#pages) owns the commands. A Bot's shell saves Page content; a User's credential reads and manages a Page but never authors one.

## Gaps

Groups do not share Pages. Public links, old-version browsing, Page search, and pinned Pages are not in this release.

A User cannot author a Page. Deleting a Bot and removing a member are not implemented yet; the lifecycle above states the rule those features MUST follow.
