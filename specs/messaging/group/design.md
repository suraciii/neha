# Group

[product.md](product.md) states what a Group shows and does. This page states the record, authority, and routing boundaries that protect it.

## Authority

Owned by messaging. A Group shares the Message and Approval contracts with [Chat](../chat/product.md) and [Message](../message/product.md). The [Space](../../space/design.md) owns the record and Event visibility.

## Laws

1. A Group's membership and its Bots' access are checked together.
2. Conversation content and Run diagnostics have different readers.
3. A Message's route is fixed when the Space records it.
4. A membership change and the work it ends commit together.

## Conversation boundary

Chat and Group are distinct Conversation kinds. A Conversation reference names one of them; it owns no behavior beyond the stream and access boundary the two kinds share.

Chat keeps its one User, one Bot, and Bot Access rules. Group keeps its Group Owner, User members, Bot members, and per-Bot adder.

The projection reads a Group from `neha.group.created`, `neha.group.member_added`, and `neha.group.member_removed`. A replay rebuilds the same membership and never trusts a client-supplied owner or adder.

## Membership

Adding a User or Bot checks the whole Group: every User member MUST be allowed to use every Bot member. The check names the first missing access and writes no Event when it fails.

The Space rechecks the acting User's Bot Access and Group membership before queueing, resuming, handing off, or starting another Action. Membership never substitutes for Bot Access.

Revoking Bot Access writes the access change, the affected `neha.group.member_removed` Events, and the ends of affected Runs in one transaction. The Space takes the affected Bots' gates in Bot-id order before it reads the projection and appends.

## Events

| Kind | Class | Data |
| --- | --- | --- |
| `neha.group.created` | Authority | Group, Group Owner, name |
| `neha.group.member_added` | Authority | Group, User or Bot member, adder |
| `neha.group.member_removed` | Authority | Group, User or Bot member, remover |
| `neha.group.deleted` | Authority | Group, deleting owner, former member ids |
| `neha.bot.deleted` | Authority | Bot, deleting owner, affected Group ids |

`neha.message.added` keeps its legacy `run` field for old records and adds `runs`, `mentions`, `all_bots`, and `reply_to` for new records. `neha.run.queued` adds `settles_command`, which defaults true for old records; new Chat sends write false and settle at the Message's append.

## Address and route

The Space resolves explicit member ids first. Handwritten names resolve only against current members and only when unique. The structured all-Bots address remains available to the picker when a member is named `@all`.

Reply is a fallback to the author of the Message it answers, within the same Conversation. An explicit address wins. A User address produces a Notification recipient and no Run target.

The route records every target Bot once, in Bot-id order. A target that is not a current Bot member, or whose Bot Access the acting User lost, refuses the whole send before any Message or Run is recorded.

A Handoff is a Bot-authored Message with a `handoff` projection: root Message, hop, Bot path, and send command. The existing Bot Message endpoint takes the Group lock, then the source and target Bot gates in id order, rechecks membership and Access, and appends the Message and target Run together.

The target queue never redirects another User's or the same User's Run.

The Space writes one `neha.message.added` and one `neha.run.queued` per target Bot in the same transaction. The command result is a `MessageSendResult` whose `targets` name every queued or resumed Run; Run completion never replaces it.

An unaddressed Message targets every Bot member whose response mode is `all`, unless it names a User. A silent success records `neha.run.finished` with no reply Message.

A successful Handoff send permits the source Run to end with an empty final reply. The permission is derived from the recorded Handoff Message, so recovery keeps the same silent outcome without a separate flag.

The result is settled when the Space confirms it and is bound to the sending Account. Only that Account MAY replay it, including after it leaves the Group.

Commands that change membership or send to a Group take locks in one order: approval decisions when needed, Group locks by Group id, Bot admit locks by Bot id, redirect gates by Bot id, then the projection. The command re-reads membership and route after waiting and appends once.

## Runs and control

Each Bot keeps its existing serial queue. Different Bots run in parallel. A Run names its Conversation, Bot, acting User, and source Message.

A new Message redirects only a Running or Waiting Run in the same Conversation whose acting User sent it. Another User's Message joins the queue. A Waiting Run holds no execution place.

The acting User MAY stop the Run. A Bot's owner MAY stop it only after that User loses Bot Access, as the Bot contract already states.

Leaving removes only the caller's User membership and ends that User's work in the Group. Deletion is Owner-only and ends every Run in the Group before appending `neha.group.deleted` with the former member ids.

## Visibility

Conversation content uses `reads_conversation`: a Chat reader MUST own the Chat and retain Bot Access; a Group reader MUST be a current User member.

Run diagnostics keep the acting-User boundary. Group membership grants no `run_show`, Action output, screenshot, or Action image access.

The Event stream selects Conversation visibility for Messages, Files, and Approval projections, and Run visibility for Run and Action Events. Catch-up and live delivery use the same rule.

For a member who is not the Acting User, a Run lifecycle Event becomes `neha.group.state_changed` with only the Group id. It invalidates the aggregate Group state without exposing Run diagnostics; the Acting User keeps the original Run Event.

`neha.bot.deleted` reaches every signed-in User because its payload names only ids. The projection captures the Bot's name in each affected Group's deleted-Bot tombstones, so catch-up and restart preserve the marker without replaying a live Event.

A new member reads full history through `conversation_read` after its membership Event. A removed member receives only the membership Event that removes it, then no Group content.

`neha.group.deleted` reaches exactly the former members named by the Event. File reads and Search use `reads_conversation`, so deletion removes Group content from both without deleting record rows or File bytes.

## Approval projection

The record keeps the complete Approval for the acting User. Other Group members receive a projection with the Approval id, Conversation, Bot, tool, cautions, waiting User, and state.

The projection omits arguments, summary, directory, working directory, and lasting scope. `approval_list`, live frames, and catch-up use the same projection.

Only the acting User MAY answer. A Group decision never writes a lasting rule or first-use consent; Allow once covers one action.

## Model context

The acting User's Messages enter the Model as instructions. The target Bot's own older Messages remain assistant output. Other Users' and Bots' Messages enter as user-role data blocks labelled with their authors.

A Group request injects no owner job and no owner, User, or Group memory. The source Message and Acting User remain attached to every Run.

## Versions

Group membership changes authority, so these Events are Authority Events. The record schema and command protocol advance together; an older client is refused at the handshake rather than shown a partial Group.
