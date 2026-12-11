# Search

## Authority

Owned by [messaging](../product.md). Search depends on [Message](../message/product.md), [File](../message/product.md), [Bot](../../bot/product.md), [Group](../group/product.md), and [Board](../../board/product.md) for what it covers.

## Laws

1. Search covers only what the User can read.
2. A result opens at its place in the record.

## What is searchable

| Kind | Matched by | Opens |
| --- | --- | --- |
| Message | Its text | The Chat, Group, or Board Thread at that Message |
| File | Its name | The Message carrying it |
| Bot | Its name, among the Bots the User can use | Its Chat with the User |
| Group | Its name | The Group |
| Board | Its name, active or archived | The Board |
| Canvas | Its text, in Groups and Boards the User can read | That Group's or Board's Canvas |

A User's own Chats and the Groups and Boards they can read—including archived Boards—are searched. Another User's Chats, deleted content, the Vault, and a Bot's memory are never searched.

## Asking

A User searches from the search box in any app and from the CLI.

Recent results come first. A User can widen a search to older Messages, or narrow it to one Chat, Group, or Board, one Bot, Messages with a File, or a time range.

## Results

Results are grouped by kind, each showing where it is, who wrote it, when, and a snippet. A snippet shows up to 160 characters around the match; a longer match widens the window so the whole match shows. Choosing a result opens it at its place.

## Gaps

- A search answers one bounded page: the newest 20 matches per kind, and up to 100 after a widening. It offers no further page or cursor, so matches beyond the widened page are unreachable from a search.
- Searching standalone Boards, Board Canvases, and archived Boards is not yet implemented.
