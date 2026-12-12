# Messaging

## Why

On Sunday evening a User tells a writer Bot the launch is Friday. By morning the draft sits in the Chat, linked research rests beside it, and one Question waits underneath.

A Bot finishes a deck and posts it. The User replies with one change, and a second Bot reads that same Message as structured data—file, version, and request—without parsing prose.

Messaging is the floor of Neha: one place where a User talks with a teammate and sees what happened while away. Everything exchanged—words, Files, results, and requests—is a Message that serves humans and programs alike.

## Why this way

One Chat per User and Bot keeps memory continuous and the roster honest: each row is one teammate, and the owner decides who else receives that row.

Work in a Chat stays implicit because one teammate working for one User needs no Task Card. State belongs to the Conversation itself, so what needs attention is one glance away without opening another view.

One Message unit lets streams, Threads, and Notifications handle a sentence, a File, and an Approval uniformly. Cards keep schema-checked data beside readable text, so programs read fields and Users read Cards from the same Record.

Single-level Threads carry cleanly to every surface while keeping their Root. Verified identity sets author and acting authority, and Space-held Files read the same from any client.

## Principles

- **One Chat per User and Bot.** Each allowed User has one Chat with a Bot; the owner's Chat lasts as long as the Bot.
- **One kind of unit.** Words, results, Files, and Cards are all Messages handled uniformly across every surface.
- **Readable by users and programs.** Card data is checked on write and exposed as data on read; text is what Users see.
- **Authorship is verified.** Verified identity sets author and acting authority, never the writer's own claim.
- **Edits keep history; deletion leaves a place.** Edits are marked, deletions hide content while keeping stream order and Threads, and both propagate everywhere.
- **Single-level Threads and Space-held Files.** Replies point at one Root; Files live in the Space regardless of which Computer produced them.
- **Calm surface, visible state.** Progress collapses to one line, Working, Waiting, and Unread show at a glance, and asks land in-stream.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S3 · A team in the open](../USER-STORIES.md#s3--a-team-in-the-open)
