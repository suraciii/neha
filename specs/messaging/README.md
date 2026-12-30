# Messaging

## Why

Messaging is the floor of Neha: one calm place where a User talks with a teammate, collaborates in Groups, and sees what happened while away. Words, Files, verified results, and requests share one uniform Message unit across humans, Bots, and external delivery channels.

## Why this way

- **One Chat per User and Bot**: Keeping a single continuous Chat per User and Bot preserves relationship continuity and lets everyday work start with zero setup or Task overhead.
- **Groups keep multi-Bot coordination in the open**: When work spans multiple Bots or teammates, a Group makes every Handoff visible in one shared Record while single-level Threads isolate parallel topics. A Group stays a pure conversation until it tracks Tasks, surfaces its Board view on demand, and can be archived read-only when finished.
- **One Message unit**: Treating text, Space-held Files, and structured Cards (Approvals, Questions, Credentials, Pages, Apps) uniformly lets streams, Search, Threads, and Notifications work cleanly everywhere.
- **Delivery channels without split history**: Web Push and Chat channels (WeChat and Telegram) extend reach outside the browser as pure delivery layers over the Space Record. They never create a second siloed history.

## Principles

- **One Grant model for Groups**: Reading, posting, and managing share one explicit Grant model across public and private Groups. A single-owner private Group or standalone, unarchived Board follows the Chat rule for its owner, while any `Post` or `Manage` member answers Approvals and Questions in any other Group.
- **Conversation state stays glanceable**: Each Chat or Group surfaces unread, working, and waiting attention directly from the Record. Personal Chats, Vault, and Memory stay strictly excluded from other Users' views and Search.
- **Notifications respect attention**: Push and native notifications are content-free, honor personal Mutes, and stay quiet while the User is actively viewing that conversation on desktop.
- **External channels stay bounded**: Each User MAY bind one WeChat and one Telegram connection independently, following their Primary Bot unless another target is chosen. Both use outbound long polling with strict 1:1 private pairing, zero webhooks, and zero Vault secrets in chat.
- **Channel delivery respects platform limits**: Channels deliver only work and requests the User MAY read or answer. Telegram syncs native interactive buttons across clients, while WeChat skips closed-window traffic and sends one bounded digest when the window reopens.
- **Thin push, on-demand pull blackboard**: Coordination writes only a thin, bounded note; each Bot pulls the Canvas, Task Thread, or Library Page it needs when it acts. [Board](board.md) owns the one-handoff-revisit boundary.
- **Cards are for a glance**: A View Card (`present_card`) summarizes metrics and comparisons with quick actions in the Message stream; an Action Card (`present_action`) only opens a typed page.
- **Pages, Files, and Canvases are for keeping**: A Page or File is the durable deliverable a Library keeps for rereading, versions, export, and sharing; a View Card only summarizes. A Canvas is the shared document a Group or Board writes together.

## Non-goals

- Nested multi-level Threads or external channel silos with separate conversation state.
- Generic multi-tenant webhook gateways or arbitrary third-party bot bridges.

## Gaps

- Native Android push delivery is not yet implemented.
- Group Page sharing controls and cursor-based pagination for older Search results are not yet implemented.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S3 · A team in the open](../USER-STORIES.md#s3--a-team-in-the-open)
