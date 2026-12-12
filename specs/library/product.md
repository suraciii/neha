# Library

A Bot's Library groups readable Pages it authored and Files it delivered; a Board's Outputs view groups Pages and Files inside that Board.

## Authority

Owned by library. Depends on [Space](../space/product.md) for bytes and identities, [Bot](../bot/product.md) for authors, [Messaging](../messaging/product.md#chat), [Group](../messaging/group/product.md), and [Board](../board/product.md) for sources and Cards, and [Client](../client/product.md) for presentation.

## Laws

1. A Page has one owner, one author Bot, and one immutable source Chat, Group, or Board; a shared Page's owner MAY transfer to the Space Owner when its owner leaves.
2. Only its author Bot, acting for its owner, changes a Page's content, and every change appends a Page version.
3. Page access is independent of Bot access; Group access follows the named Group's Grants, and Board access follows the named Board's Grants.
4. A Page Card names a Page and a version and carries no Page content.
5. A read-only archived Page keeps its content immutable while its owner MAY still rename, reshare, or delete it.
6. Only the Page's owner changes its title, sharing, or existence.
7. Neither a Bot's Library nor a Board's Outputs view holds a record of its own.

## Library view

A Bot's Library projects readable Pages authored and Files delivered by that Bot across readable Chats, Groups, and Boards without holding separate Record state.

- **Exclusions and view**: User uploads, Workspace files, Memory, Vault, Skills, and Plugins never appear; server-side filtering prevents title leaks, readable Pages survive deleted sources, and deletions remove rows live. Page rows open the current version, File rows download without preview/edit, filters cover `All`/`Pages`/`Files`/`Shared`, and local pins sort first.

## Board outputs

A Board's Outputs view is a read-only projection listing Pages authored and Files delivered across that Board's Tasks and Threads regardless of author Bot. Board Pages default to `PageAccess::Board`, and outputs remain readable after archiving.

## Pages

- **Creation and bounds**: Bots author Pages via [CLI](../cli/product.md#pages) for the Acting User (Page owner); Users read and manage Pages without authoring them. Content MUST be 1 byte to 2 MiB of UTF-8 HTML and titles 1 to 200 UTF-8 bytes without controls; invalid saves fail unrecorded.
- **Versions**: First save creates version 1 and posts one Page Card; later saves append immutable versions keeping the title and post no new Card. Renaming appends no version and updates all openable views; older versions remain in the Record without an old-version browser.

### Page Card

A Page Card carries only Page id and posted version—never title or HTML—and is not a File. It opens the current version and shows **New updates available** when newer. Unreadable Pages show generic **Private page** with no leak; deleting the source removes Cards without deleting the Page.

### Reading and sharing

New Chat Pages default to `Private`, Group Pages to `PageAccess::Group`, and Board Pages to `PageAccess::Board`.

| Access | Readers |
| --- | --- |
| `Private` | Owner only |
| `People` | Owner and named Space Members (non-members refused; list omits owner) |
| `Space` | Every Space Member |
| `PageAccess::Group` / `Board` | Readers under the named Group's or Board's Grants |

- **ACL boundaries**: Pages have no public links, never inherit Chat or Bot access, and allow sharing, rename, or delete only by the owner (never Space Admins). Revocations apply immediately even in open viewers; the viewer edits `Private`, `People`, and `Space` while preserving unchanged Group or Board access.
- **Sandbox**: The viewer serves the current version only and renders unreadable Pages as generic unavailable without leaking existence. Sandboxed HTML allows inline CSS/JS while blocking same-origin, network, forms, popups, top-level navigation, and Space access.
- **Lifecycle**: Deletion revokes shares, hides Cards and rows, and keeps blobs unreachable; Pages survive source deletion. Deleting the author Bot deletes owner Pages and archives others read-only; a departing owner's shared Pages transfer read-only to Space Owner while private Pages delete.

## Gaps

- Board Outputs views and `PageAccess::Board` are not yet implemented.
- The viewer cannot select or restore Group or Board access for a Page.
- Library pins stay per browser profile instead of syncing across devices, and opening a Page from a Bot's Library requires Bot access.
