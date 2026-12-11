# Messaging

[Chat](chat/product.md), [Group](group/product.md), [Message](message/product.md), [Notification](notification/product.md), and [Search](search/product.md) are its parts. This page states the model they share: the state a conversation shows, what makes a Run wait, and the Cards a Message carries.

## Authority

Owned by messaging. Messaging depends on [Space](../space/product.md) for the record a conversation shows and on [Bot](../bot/product.md) for who takes part.

## Laws

1. A Message belongs to one Chat, one Group, or one Board Thread and stays in its stream's order.
2. A Chat, a Group, and a Board show the same waiting and working states.
3. A Question or an Approval Card is answered in the Chat, Group, or Board Thread where it landed.

## State

[Space](../space/design.md#chat-state) projects one state for each Chat from its run and Approval Events, `working`, `waiting`, `failed`, or `idle`, with the active run beside it. The projection is a projection of the record, not a second stream of Messages.

| Surface | States | Where they come from | Stated by |
| --- | --- | --- | --- |
| The Chat header | working, waiting, or failed | The projection | [Client](../client/product.md#a-chat) |
| The roster row | Working, Waiting, Unread | Working and Waiting from the projection; Unread from the client's own memory, which the record does not hold | [Chat](chat/product.md#state) |

On the roster row Waiting takes precedence over Working, and Working over Unread. A Group's and a Board's row show the same states.

## Waiting

A Run waits for the User when a Question, an Approval, or a Credential request lands, when a Bot asks the User to take control of its screen, or when the User takes control. [Bot Questions](../bot/product.md#questions) owns Questions, [Bot asking](../bot/product.md#asking-before-an-action) owns Approvals, and [Bot design](../bot/design.md) records each wait and its reason.

An answer ends the waiting Card: an Allow, a saved entry, or a granted entry lets the Run continue. A Deny rejects that one action and the Run continues without it. A declined Credential request lets the Run continue without the entry.

An expired Approval, Question, or Credential request takes no answer, and the Run continues.

A new Message queues a Run behind the Bot's active Runs unless it answers an open Question. [Bot Questions](../bot/product.md#questions) states the exception.

A Run that waited for the screen resumes when the User gives it back, when the User cannot take control, or when no client watches the screen for a while. A request also ends when the User leaves the conversation, the Computer is revoked, or the Run is cancelled.

The roster row and the header name the reason the Bot waits. A client shows only what the User can read, and a Notification for a waiting item points at that item.

## Cards

A Card has a kind. [Message](message/product.md) states how a Message carries a Card and how an Approval Card reads. Neha provides these kinds, and a Plugin can add more.

| Kind | What it holds | What the User does with it | Owner |
| --- | --- | --- | --- |
| Approval | An action and its details | Allows or denies; a Chat can always allow; Groups and Boards allow once or deny | [Bot](../bot/product.md#asking-before-an-action) |
| `question` | A question, optional options, and optional supporting text | Answers or skips | [Bot](../bot/product.md#questions) |
| Control request | A Bot's ask for the User to take control of a Screen | Takes control or declines | [Computer](../computer/product.md) |
| Task | A state, an owner, an assignee, tags, and dependencies | Creates, assigns, cancels, or reopens; the Board schedules it | [Board](../board/product.md) |
| Page Card | A Page and the version its Message showed | Opens it | [Library](../library/product.md#page-card) |
| Dashboard | A Page that shows live figures | Reads it | — |
| App | An interactive tool from an MCP server | Uses it | [Plugin](../plugin/product.md) |
| Credential request | A Vault entry a Bot asks for | Fills an entry, grants one, or declines | [Bot](../bot/product.md#credentials) |
