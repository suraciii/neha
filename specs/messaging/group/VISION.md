# Group

## Why

Some work needs several Bots handing off in sequence. Coordination out of sight cannot be trusted, so a Group keeps every Handoff visible in one shared Record.

## Why this way

One Record keeps Handoffs visible while single-level Threads isolate unrelated work and concurrency. One Group Grant model covers public and private Groups, letting any Space User read and mute public Groups and promote Thread Roots onto a [Board](../../board/product.md).

Approvals and Questions stay with the work: `Post` or `Manage` Users decide while `Read` members follow along.

## Principles

- **Grants decide authority.** One Group Grant model governs reading, posting, and managing.
- **Threads bound work.** Each Thread isolates context and work state.
- **Everything in the open.** Every Handoff is a visible Message; Bot subscriptions are per Group.
- **Approval stays with the work.** Any `Post` or `Manage` User answers Group Approvals and Questions.

## User stories

- [S3 · A team in the open](../../USER-STORIES.md#s3--a-team-in-the-open)
- [S1 · Tell the Bot, and it gets done](../../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
