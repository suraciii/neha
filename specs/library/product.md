# Library

Owned by [Bot](../bot/product.md) and shown by [Client](../client/product.md). A Bot's Library is the fifth tab of the Bot's page, beside Activity, Computer, Info, and Rules & memory. It lists the Pages a caller can read and the Files the Bot delivered in Chats the caller can read.

A Library is a view. It holds no record of its own, and pinning an item changes no Page, File, Message, or Space state.

## What it holds

The Pages belong to the Bot: the caller sees the Pages of this Bot that the caller can read. The Files belong to the Bot: the caller sees the Files this Bot delivered in Chats the caller can read.

A File another User uploaded, a Workspace document, a Memory, a Vault entry, a Skill, and a Plugin are not Library items.

The Space filters both kinds before it answers. The Library never lists a Page, a File name, or a Page title the caller cannot read. A Page the caller can read through its owner, People, or Space access appears even when its source Chat is gone.

## Rows

A Page row carries the Page's current title, the word `Page`, its current version, and whether the caller is not its owner. Activating the row opens the Page's current version in the [Page viewer](../page/product.md#opening-a-page). The row never opens the version a Card showed.

A File row carries the File's name, size, and time. Activating the row downloads the File. The File row carries no preview and no editor.

A row names only an item the caller can read. A removal, a Page deletion, or an access change removes the row when the Space reports it; the Library does not keep a stale row.

## Narrowing and grouping

Four filters narrow the list: All, Pages, Files, and Shared. Shared shows the Pages the caller reads as someone other than their owner; it shows no File. A narrowed list with no item states that it is empty rather than that the Library is empty.

A pin is a preference of the caller's viewer, held outside the record. A pinned item appears first and does not repeat in a time group. Pinning a File and pinning a Page use the same control.

The remaining rows fall into Today, This week, and Older by the time the Space reports. Each group orders its rows newest first.

The Library uses the viewer's local time for the boundaries, and the week starts on Monday.

## States

A Library with no item says so. A Library still loading says it is loading rather than empty. A failed read names the failure and offers a retry.

A Page event or a File arrival refreshes the open Library. The Library follows the record; it does not poll, and it does not keep a removed item visible.

## Boundaries

A Library is not a file manager. It does not upload, rename, move, delete, preview, or edit a File, and it does not show older Page versions. It offers no search.

A Library is not a folder tree, a Workspace, or a knowledge base. A Bot's Library holds only what the Bot made and what the caller can read.

The fifth tab is the only Library surface in this release. The Bot page's other tabs own the Bot's settings, rules, memory, and Computer.

## Gaps

Pins are per viewer and do not follow the caller to another browser profile. Search, sort controls, pagination, File previews, and a Page version browser are not in this release. A caller can open a Page from the Library only when the caller can use the Bot.
