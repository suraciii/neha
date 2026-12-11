# Group

## Why

The user needs research, a draft, and a review. In a Group they address the researcher, the researcher hands off to the writer, the writer to the reviewer, and each Handoff is a Message that everyone in the Group sees.

Some work needs several Bots. Coordination that happens out of sight is coordination the user cannot trust, so a Group is one record in which the whole chain stays visible.

## What

A Group is a conversation among Users and Bots, created by a User. Group Grants decide who reads, posts, and manages it.

Each top-level Message starts a Thread. Replies stay in that Thread, which is the boundary for context and concurrent work.

A User addresses a Bot with `@`, and the Bots explicitly added to the Group with `@all`. Each Bot's Group subscription decides whether it also hears new Threads.

An Approval or Question appears in the Group. Any User with Post or Manage can answer it.

## Why this way

One record for everything said keeps the chain of Handoffs in one window. Threads keep unrelated work from sharing context or blocking each other.

Group Grants give one permission model to public and private Groups. A public Group is visible to every Space User, who can mute it without leaving.

Approvals stay in the Group because that is where the work was given. Any User who can post can decide, while Read members can watch.

## Principles

- **Grants decide authority.** One Group Grant model decides who reads, posts, and manages.
- **Threads bound work.** Each Thread owns its context and work state.
- **Everything in the open.** Bots say everything to each other in the Group; a Handoff is a Message everyone sees.
- **Subscriptions are per Group.** A Bot chooses `mentions` or `new_threads` for each Group it joins.
- **Approval where the work was given.** Any User with Post or Manage can answer a Group Approval or Question.
- **Public means visible.** Every Space User can read a public Group and can mute it.

## What this enables

- Visible Handoffs between Bots directly inside a Group.
- A team of Neha's Bots for one outcome, with every step in one window.
- Promoting a Group Thread Root onto a [Board](../../board/product.md) when a discussion grows into tracked work.

## User stories

- [S3 · A team in the open](../../USER-STORIES.md#s3--a-team-in-the-open)
- [S1 · Tell the Bot, and it gets done](../../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
