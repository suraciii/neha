# Messaging

[Chat](chat/product.md), [Group](group/product.md), [Message](message/product.md), [Notification](notification/product.md), and [Search](search/product.md) are its parts. This page states the model they share: the state a conversation shows, what makes a Run wait, and the Cards a Message carries.

## Authority

Owned by messaging. Messaging depends on [Space](../space/product.md) for the record a conversation shows and on [Bot](../bot/product.md) for who takes part.

## Laws

1. A Message belongs to one Chat or one Group and stays in its stream's order.
2. A Chat and a Group show the same states.
3. A Question or an Approval Card is answered in the Chat or Group where it landed.

## State

[Space](../space/design.md#chat-state) projects one state for each Chat from its run and Approval Events, `working`, `waiting`, `failed`, or `idle`, with the active run beside it. The projection is a projection of the record, not a second stream of Messages.

| Surface | States | Where they come from | Stated by |
| --- | --- | --- | --- |
| The Chat header | working, waiting, or failed | The projection | [Client](../client/product.md#a-chat) |
| The roster row | Working, Waiting, Unread | Working and Waiting from the projection; Unread from the client's own memory, which the record does not hold | [Chat](chat/product.md#state) |

On the roster row Waiting takes precedence over Working, and Working over Unread. A Group's row shows the same states.

## Waiting

A Run waits for the User when a Question, an Approval, or a Credential request lands, when a Bot asks the User to take control of its screen, or when the User takes control. [Bot](../bot/product.md#asking-before-an-action) states when a Bot asks, and [Bot design](../bot/design.md) records each wait and its reason.

An answer ends the waiting Card: an Allow or a saved value lets the Run continue, and a Deny or a decline ends it. A stop or a new Message ends it as well. [Bot](../bot/product.md#asking-before-an-action) and [Chat](chat/product.md#stopping) state each.

A Run that waited for the screen resumes when the User gives it back, when the User cannot take over, or when no client watches the screen for a while. A request also ends when the User leaves the conversation, the Computer is revoked, or the Run is cancelled.

The roster row and the header name the reason the Bot waits. A client shows only what the User can read, and a Notification for a waiting item points at that item.

## Cards

A Card has a kind. [Message](message/product.md) states how a Message carries a Card and how an Approval Card reads. Neha provides these kinds, and a Plugin can add more.

| Kind | What it holds | What the User does with it | Owner |
| --- | --- | --- | --- |
| Approval | An action and its details | Allows, always allows, or denies | [Bot](../bot/product.md#asking-before-an-action) |
| Question | A question and its options | Answers | [Bot](../bot/product.md) |
| Takeover request | A Bot's ask for the User to take control | Takes control or declines | [Computer](../computer/product.md) |
| Task | A state, an owner, an assignee, tags, and dependencies | Creates, assigns, or cancels by its condition; a Bot claims it | [Board](../board/product.md) |
| Page Card | A Page and the version its Message showed | Opens it | [Library](../library/product.md#page-card) |
| Dashboard | A Page that shows live figures | Reads it | — |
| App | An interactive tool from an MCP server | Uses it | [Plugin](../plugin/product.md) |
| Credential request | A Vault entry a Bot asks for | Saves a value or declines | [Bot](../bot/product.md#credentials) |
