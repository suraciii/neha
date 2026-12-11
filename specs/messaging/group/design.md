# Group

[product.md](product.md) states what a Group shows and does. This page states the record, authority, and routing boundaries that protect it.

## Authority

Owned by messaging. A Group shares the Message and Approval contracts with [Chat](../chat/product.md) and [Message](../message/product.md). The [Space](../../space/design.md) owns the record and Event visibility.

## Laws

1. Group Grants are a Group's only permission authority.
2. Conversation content and Run diagnostics have different readers.
3. A Message's route is fixed when the Space records it.
4. A Grant change and the work it ends commit together.

## Conversation boundary

Chat, Group, and Board Thread are distinct Conversation kinds. A Conversation reference names one of them; it owns no behavior beyond the stream and access boundary those kinds share.

Chat keeps its one User, one Bot, and Bot Access rules. Group keeps its Group Owner, Roster, per-Bot adder, and Group Grants.

The projection reads a Group from `neha.group.created`, `neha.group.grant_set`, `neha.group.grant_revoked`, and `neha.group.bot_subscription_set`. A replay rebuilds the same authority and never trusts a client-supplied owner or adder.

A Chat has no Thread. A Group top-level Message is its own Root, and a Reply's `thread_id` is its Root's id. A Group Message with no `reply_to` is a Root.

The projection derives `thread_id` from `reply_to`; the record stores no separate field.

## Grants

A Grant names a `GroupPrincipal` and a `GroupRole`. `GroupRole` is one ordered enum: `Manage` includes `Post`, and `Post` includes `Read`.

The Group Owner has implicit `Manage` that cannot be revoked. A Bot Grant is fixed at `Post`; `Everyone` covers only Users and accepts only `Read` or `Post`.

A User's effective role is the greater of their User Grant and `Everyone`. The projection keeps no deny rule and no second membership authority.

Group commands check Group Grants. Chat commands keep Bot Access checks, and revoking global Bot Access writes no Group Grant change and ends no Group Run.

`neha.group.member_added` and `neha.group.member_removed` remain readable historical Events. Replay translates them into Post Grant changes; new writes use Grant Events.

A replayed Bot member starts with the `mentions` Group subscription; the legacy global `response_mode` never becomes a Group subscription.

## Events

| Kind | Class | Data |
| --- | --- | --- |
| `neha.group.created` | Authority | Group, Group Owner, name |
| `neha.group.grant_set` | Authority | Group, principal, role |
| `neha.group.grant_revoked` | Authority | Group, principal |
| `neha.group.bot_subscription_set` | Authority | Group, Bot, subscription |
| `neha.group.member_added` | Authority | Group, User or Bot member, adder |
| `neha.group.member_removed` | Authority | Group, User or Bot member, remover |
| `neha.group.deleted` | Authority | Group, deleting owner, former member ids, `was_public` |
| `neha.group.canvas_saved` | Authority | Group, revision, Markdown content |
| `neha.bot.deleted` | Authority | Bot, deleting owner, affected Group ids |

`neha.message.added` keeps its legacy `run` field for old records and adds `runs`, `mentions`, `all_bots`, and `reply_to` for new records. It also adds `automation` at event version 4: the id and the name the Automation held when the Message was written, so a later rename or deletion changes nothing already recorded.

`neha.run.queued` adds `settles_command`, which defaults true for old records; new Chat sends write false and settle at the Message's append.

## Canvas

The Canvas is one value in the Group projection: revision, Markdown content, the time, and the last writer. The content is inline in the Event and at most 64 KiB; no Blob, table, or HTTP route holds it.

A Group list carries `canvas_present` and no body, so many Groups fit one response; `group_show` reads the body when a reader opens the Canvas.

A save Event carries revision N when the projection holds N - 1, and the first save is 1. The command and the Bot tool take the Group lock, compare `expected_revision` with the projected revision, and append only when they match; the apply refuses any other revision.

A User save is authored by the User; a Bot save is authored by the Bot with the Acting User. Both are Authority Events.

A stale expected revision is a Conflict that names the current revision and last writer. A Bot tool returns that as its result, and the client reloads instead of overwriting.

The Event reaches every Group reader. Search matches the Canvas text under the same `reads_group` rule, so a reader who loses `Read` loses the Canvas with the rest of the Group content.

`group_search` returns a Canvas hit beside its Message matches when every query word appears in it. The hit names the revision, the last writer, and a snippet.

## Address and route

The Space resolves explicit principal ids first. In a public Group, handwritten User names resolve against all Space Users; in a private Group, they resolve against current members. A name MUST be unique in that set.

The structured all-Bots address names only Bots with Group membership. A User named `@all` does not capture it.

Reply is a fallback to the author of the Message it answers, within the same Group and Thread. An explicit address wins. A User address produces a Notification recipient and no Run target.

The route records every target Bot once, in Bot-id order. A target without a Bot Group Grant refuses the whole send before any Message or Run is recorded.

A Handoff is a Bot-authored Message with a `handoff` projection: root Message, hop, Bot path, and send command. The path MAY repeat Bots, and `hop` MUST NOT exceed 32.

The Bot Message endpoint takes the Group lock, then the source and target Bot gates in id order, rechecks Group Grants, and appends the Message and target Run together.

The built-in `handoff_to_bot` tool records the same Handoff and queues the target Run; the `/api/bot/messages` endpoint remains compatible. Its `to` field resolves either a Bot id or a unique exact Group Bot name (stripping an optional leading `@`); an unknown or ambiguous name MUST be refused with the Group's available Bot names and ids.

Once a Run records a Handoff in the current Thread, completion MUST suppress any trailing final reply text and finish silently until a newer User steer joins the Run, preventing duplicate bubbles. A later Handoff MUST restore the suppression.

The Space MUST keep the Handoff suppression as Run hot state, so a cold History eviction and a restart answer the same way.

On a Group Run admitted with `allow_silent: true`, an empty final reply, an exact `NO_REPLY` sentinel (once or repeated), or placeholder-only punctuation (`.` or `…`) MUST end silently. This silence applies only when the Run performed no external side-effect Action.

A User steer that addresses the Bot (`@Bot`, `@all`, or a Reply) MUST revoke the silence permission for the rest of the Run. The Space MUST keep that revocation as Run hot state.

Stray edge `NO_REPLY` tokens around real prose MUST be stripped without dropping the reply. An addressed Run (`allow_silent: false`) MUST NOT suppress its reply via `NO_REPLY`.

An unaddressed new Thread targets Bots subscribed to `new_threads`, unless it names a User. Within a Thread, the route uses an explicit Bot address, then a Reply to a Bot, then a single participating Bot when no User is addressed, then no target.

The target queue never stops another User's or the same User's Run.

The Space writes one `neha.message.added` and the target Run place or steer binding for each target Bot in the same transaction. The command result is a `MessageSendResult` whose `targets` name every queued or resumed Run; Run completion never replaces it.

A silent success records `neha.run.finished` with no reply Message.

The result is settled when the Space confirms it and is bound to the sending Account. Only that Account MAY replay it, including after it leaves the Group.

Commands that change Grants or subscriptions, or send to a Group, take locks in one order: approval decisions when needed, Group locks by Group id, Bot admit locks by Bot id, Bot gates by Bot id, then the projection. The command re-reads Grants and route after waiting and appends once.

## Runs and control

Each Bot keeps its existing serial queue. Each Thread has independent context and work state, and different Bots run in parallel. A Run names its Conversation, optional Thread, Bot, acting User, and source Message.

A new Message follows the Bot's steer or queue rule without stopping active Runs. A steer targets only a working Run in the same Thread and for the same Acting User. A Waiting Run holds no execution place.

The acting User MAY stop an ordinary Run. A Bot's owner MAY stop it only after that User loses Bot Access, as the Bot contract already states. Board Runs follow [Board](../../board/product.md#blocked-work).

Leaving a private Group revokes only the caller's User Grant and ends that User's work in the Group. Deletion is Owner-only and ends every Run in the Group before appending `neha.group.deleted` with the former member ids and `was_public`.

## Visibility

Conversation content, File reads for a Chat, and Search over the caller's own Chats use `owned_chat`. A Chat reader MUST own the Chat. Only a reader with Bot Access MAY send to it or start its work through `reads_chat`.

A Group reader MUST have effective `Read` or higher. A public Group therefore reads for every Space User.

Run diagnostics keep the acting-User boundary. A Group Grant grants no `run_show`, Action output, screenshot, or Action image access.

The Event stream selects Conversation visibility for Messages, Files, and Approval projections, and Run visibility for Run and Action Events. Catch-up and live delivery use the same rule.

For a reader who is not the Acting User, a Run lifecycle Event becomes `neha.group.state_changed` with only the Group and Thread ids. It invalidates that Thread's state without exposing Run diagnostics; the Acting User keeps the original Run Event.

`neha.bot.deleted` reaches every signed-in User because its payload names only ids. The projection captures the Bot's name in each affected Group's deleted-Bot tombstones, so catch-up and restart preserve the marker without replaying a live Event.

A newly authorized reader reads full history through `conversation_read`. A reader who loses the last `Read` Grant receives only the Event that removes it, then no Group content.

`neha.group.deleted` reaches every signed-in User when `was_public` is true; otherwise it reaches exactly the former members named by the Event. File reads and Search use `owned_chat` for Chats and `reads_group` for Groups, so deletion removes Group content without deleting record rows or File bytes.

## Approval projection

The record keeps the complete Approval. Every Group reader receives the same Approval projection, and no projection carries a Vault value.

`approval_list`, live frames, and catch-up use the same projection. Group `Allow` is once-only and writes no lasting Approval rule or first-use consent.

Any User with effective `Post` or `Manage` MAY answer. A Read-only User is refused.

## Question projection

`neha.question.requested` reaches every reader of the Conversation, like the Card Message it accompanies. A Read-only User reads both and cannot answer.

The answer rule is the acting User's in a Chat and any effective `Post` or `Manage` member's in a Group. `question_list`, the attention projection, live frames, and catch-up share that rule.

## Model context

The acting User's Messages enter the Model as instructions. The target Bot's own older Messages remain assistant output. Other Users' and Bots' Messages enter as user-role data blocks labelled with their authors.

A Group Run replays only its Thread's Root and Replies. Compaction is keyed by Group, Thread, and Bot, and the source Message and Acting User remain attached to every Run.

A Group request injects the Bot's instructions, Group memory, skills, and File and Page instructions. It excludes private Chat history and `owner` and `user` Memory.

A Group Run replays only the Messages in its Thread. A compaction with a `thread` replaces that Thread's span, and boundaries are independent for each `(Thread, Bot)` pair.

A Run's snapshot tools read the Group at its start cursor. `group_read` and `group_search` read the same Group at the live cursor and MAY name any Thread the Run could see; each answer is recorded like a Record tool answer and rechecks the Group Grants.

`group_read` and `group_search` add no Event kind, table, or Command. A Chat Run is offered neither.

`canvas_read` and `canvas_edit` are Record operations bound to the Run's Group. The edit takes the Group lock, compares `expected_revision`, and appends `neha.group.canvas_saved` with its answer; a stale revision writes nothing. A Subagent is offered the read only.

The static Group guidance names the Canvas tools and carries no Canvas text or revision, so an edit never changes the prompt prefix.

## Versions

Group Grant and subscription changes authority, so these Events are Authority Events. The record schema and command protocol advance together; an older client is refused at the handshake rather than shown a partial Group.
