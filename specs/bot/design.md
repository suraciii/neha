# Bot

[product.md](product.md) states what a Bot does for a User. This page states where a Bot's work runs, what a Bot can do, and what holds its state.

## Authority

Owned by bot. A Bot's work depends on [Computer](../computer/product.md) for where its actions execute, on [CLI](../cli/product.md) for how its loop reaches the Space, and on [Identity](../identity/product.md) for the run credential its loop uses.

## Laws

1. A Bot's loop acts as the Bot and holds no record.
2. Every action a Bot takes runs on its Computer or through an MCP server; a memory, history, Group- or Board-context, or `plan` tool is a Record operation.
3. What a Bot has seen is reconstructible from the record.
4. A Bot does only what Neha can enforce on its Computer, at an MCP server, or in the record.
5. A run stops between two of its actions and never inside one.
6. A Question or an Approval of one run does not affect a pending card of another run. Each card keeps its own decision.
7. The Space alone expires an unattended Run's Approval, Question, or Credential request. The expiry is an Event in the Record, and replay gives the same result.
8. The Space derives an unattended Run from the author of its initiating Message or other start Event, never from who is present.
9. The Record alone holds Automation scheduling state. Each Firing is keyed by `(Automation, original due time)`, and replay returns its recorded outcome.
10. A Watcher check runs one command on the Bot's Computer and compares its recorded fingerprint. An unchanged fingerprint starts no Bot work, Model request, Message, or Working state.
11. An Automation starts no second Run while its earlier Run is active. The later Firing is recorded as skipped.

## Where work runs

The built-in loop runs inside the Space process. It does not open a Command
surface connection or authenticate with a run token. The Space's `Recorder` and
run `Runtime` hand its Model calls, tool calls, and Record writes to the same
domain code a client reaches over the Command surface.

The run token exists for the Bot's Computer side. A Bot's shell command such as
`neha file get` or `neha page save` reads the token from its environment and
reaches the Space's `/api/bot/*` endpoints over HTTP; only those computer-side
calls present a run token. [CLI](../cli/product.md) states the commands and
[Space](../space/design.md#the-command-surface) states the endpoints.

The built-in loop sends a Bot's actions to the Computer: commands, file reads and writes, and screen actions. The Model, the Bot's memory, and its conversation live in the Space.

A Hosted Computer with a Screen exposes two built-in screen tools: `screenshot` and `screen_act`. `screen_act` runs an ordered batch of 1 to 16 screen actions as one Action. It checks cancellation and screen control before each step, and stops on the first failure or handoff.

A tool of an MCP server is an action the Space runs: it calls the server and records the answer. [Plugin](../plugin/design.md#tools) states how the Model sees such a tool.

A Bot moves Files with its CLI, not with a tool: its shell can run `neha file get` and `neha chat send --file` with the run token in its environment. The system prompt carries this built-in skill and tells the Bot never to print the run token.

A Bot sends Group or Board Handoffs through the built-in `handoff_to_bot` tool. It uses the same Message endpoint boundary, Group or Board lock, source and target gates, and routing rules in [Group](../messaging/group/design.md#address-and-route).

The built-in loop offers `task_create`, `task_list`, `task_release`, and `task_fail`. They are Record operations governed by [Board](../board/design.md), and they expose no claim or renew operation.

A Bot authors Pages with its CLI too: `neha page save` reads the run token, records the Page and its Card, and needs no loop tool.

A run token answers for one run, its Chat, Group, or Board, its Thread when present, and the User it acts for. Each attempt of the run holds one, and a run token lapses an hour after the last request it authenticated, so an attempt that keeps reaching the Space keeps its run credential.

Every Bot runs Neha's built-in loop. Board dispatch admits only Bots on that loop.

The Bot's Computer can change, and a move changes only where its actions run.

A Run MAY act on more than its Home Computer. A Computer Grant adds one target the owner allows. The Run resolves the target from the call's optional `computer` argument, checks the five grant conditions, and binds that Computer's runtime on first use.

The Home Computer binds on the first Computer tool, not at Run start, and a granted Local Computer binds the same way. The Local Computer is used only while its channel is up, and a granted SSH Computer is dialed when an action names it. A Hosted Computer is never granted, so it is never woken for a granted target.

The target is resolved before approval and re-checked after it, so a revoked grant cannot run.

Every Computer keeps its own file access and Approval rules, and a Computer with a Screen keeps its own screen generation. The record names the Computer on `BotUpdated`, on each `RunAccess` entry, and on `ActionStarted`. A lasting rule without a Computer covers the Home Computer only.

## Built-in tools

A capability enters the built-in tool table only when it changes Run state, reads or writes Space-authoritative Record state without requiring a live Computer, handles secrets that MUST NOT enter a Computer's shell environment, or provides a high-frequency Computer primitive. External SaaS integrations SHOULD use MCP servers; domain workflows and CLI-backed tools SHOULD use Skills with `shell`.

Built-in tool names MUST use lowercase `snake_case` and MUST NOT start with single-underscore `mcp_`.

Multi-tool resource families use `<resource>_<action>` when the prefix names the acted-on entity (`automation_*`, `task_*`, `subagent_*`, `canvas_*`, `group_*`, `board_*`, `app_*`). They use `<domain>_<verb>_<object>` when one domain holds several resource kinds (`space_*`).

High-frequency primitives, turn-control verbs, and actions whose container prefix would misname the target use `<verb>_<target>` (`read_file`, `ask_user`, `request_takeover`, `handoff_to_bot`, `request_credential`, `list_credentials`, `delete_credential`, `load_mcp_tools`).

High-frequency multi-step operations SHOULD consolidate into a bounded batch tool rather than mirroring thin single-step endpoints. Tool inputs SHOULD accept human-readable unique names alongside ids where the Model sees names, and every refusal MUST name the violated bound or valid candidates so the Model can fix the call on the next step.

`list_computers` is a read-only Space tool: it reads the projection and live state, asks nothing, and taints nothing. `transfer_file` is a bounded write: it copies at most 16 MiB, both paths are checked against the target Computers' access, and the copy asks once for the cross-Computer move.

`list_computers` reports an SSH Computer's status as `online` while a connection is open, `ready` when the next action will dial it, or `unreachable` after an attempt failed, and names whether each Computer is read-only.

The SSH end of a `transfer_file` checks no folder fence, so the approval card is the boundary there; the other Computer's access still applies. A read-only SSH Computer refuses a file written to it.

`process_start`, `process_read`, `process_write`, `process_stop`, and `process_list` run and steer a long-running process or PTY terminal session on a Computer. A start is approved as the `shell` command it runs, and the other four ask no second card of their own.

A `process_write` that delivers text still asks the one-time cross-Computer pivot card on a granted Computer, as a shell write does; a signal-only write asks nothing. A Subagent MAY use all five.

A tool that takes the optional `computer` argument MUST resolve an exact id first, then a name that names exactly one Computer the Run MAY use. An ambiguous name MUST fail with the candidates named.

A tool the target Computer cannot serve MUST refuse with that reason instead of asking for an approval. A pixel screen tool on a Local Computer and app control on a Hosted one are such tools.

A Run's declared tool list MUST be append-only across steps: dynamically loaded tools MUST append without reordering or removing earlier declarations, preserving prompt-prefix cache stability. Tool outputs returned to the Model MUST carry concise, Model-readable facts without UI-only formatting.

## State

The record holds a run: its requests, its steps, the actions the Bot took, and what the Bot saw. A demonstration holds what the User did and saw while in control, and never holds a credential.

`BotView` keeps `computer_access` per Computer, `RunAccess` keeps one entry per Computer a Run MAY use, and `RuleView` names the Computer a rule covers. A record written before these fields existed replays onto the Run's one Computer: the top-level access and a rule with no Computer cover the Home Computer only.

The record stores one subscription per `(Group, Bot)` as `mentions` or `new_threads`, defaulting to `mentions`. A User with Group `Manage` changes it, and the update is idempotent like the Bot's other settings.

Group routing reads the subscription after Group Grant rechecks. Old `BotResponseMode` values remain readable for replay and never drive routing. A silent success is a succeeded Run with no reply; it writes no Message and therefore no unread or Notification projection.

The record holds a User's Primary Bot as `neha.user.primary_bot_set` Events with `{user, bot}`, authored by that User; a legacy client's clear writes the Event with no `bot`, so the record then holds no pointer for that User.

The projection keeps the newest Event and drops the pointer when its Bot is deleted, so a replay never points at a gone Bot.

The pointer counts only while it names an existing Bot the User owns. A User's Primary Bot is that Bot or, otherwise, the first Bot the User owns in Bot id order, and the fallback writes no Event. The slot is therefore never empty while the User owns a Bot.

The initial Bot is one command per User: its create, its Chat, and its pointer are written together, and the command is deterministic. The Store answers every later offer with that recorded command, so a User who deletes the Bot gets no second one.

The slot changes no Grant and starts no Run. It is the User's pointer, not a Bot property, so no other User reads it.

`neha.bot.created` carries `manage_bots`, defaulting to `false` when an old Record omits it. `neha.bot.updated` carries an optional `manage_bots`; an absent value leaves the capability unchanged. The initial Bot's create sets it to `true`, an ordinary owner create sets it to `false`, and a management-tool create sets it to `false`.

The projection's `manages_space(bot, acting)` predicate is the sole authority for the capability: the Bot exists, its flag is on, and its owner is the Acting User. Tool offer, Approval, and execution all read that predicate. Execution rechecks it after the Model asks, so a flag or owner change while the Run waits cannot widen authority.

A picture an action makes is a Blob in the record, named by the action that made it. The loop sends that picture to the Model as an image beside the action's result.

## Steps and actions

A step holds one Model call and the actions that call requests. A completed step never runs again; the record gives its result back to the context. A step interrupted before it completes runs again from its start.

A run has no fixed step limit. It continues until it answers, the User stops it, or it fails.

The resumed step replays the results of the actions it already recorded, then continues from the first action it did not record. A replayed result carries the picture its action recorded.

An action is recorded before it runs and after it returns. A started action never runs twice.

A step names a call's result by its position: the position is the record's ordinal, never an identifier the Model chose.

A step that skips a call before it runs a later call records the skip with that call's start, so a restart before the step completes reads every call's result at its position.

An action whose result never returns is unknown. The loop checks its effect on the Computer, or asks the User, and does not run that started action again. A stopped Run records the end of an action still in flight as unknown before its stopped end, so no started action is left without one.

## Plan

The record holds a Plan as `neha.run.planned` Events. Each Event names the run, the step, and the call, and holds the whole `entries` list, where each entry is `{title, state}`.

Every write replaces the whole list, so the last write wins and entries have no identity. An empty list clears the Plan.

The projection keeps the newest Event of one Run. A plan write answers one unrefused call of the run's recorded reply with the list that call asked for, and a finished run takes no write. A Plan is not a Message, and a compaction removes no Plan: it is the current state of the Run, not history.

The Event is a Presentation Event: a reader that does not know it skips it. A Bot writes it acting for the User it acts for, as it writes a memory answer.

The built-in loop offers a `plan` tool that takes `{ entries: [{ title, state }] }`. A `plan` call is a Record operation, not an Action: it runs no Computer action, asks no approval, and no Ask or Allow rule covers it.

Each entry names only `title` and `state`, using `pending`, `doing`, or `done`. A `plan` call with another state or field is refused and records no Plan.

The refusal is the tool result the Model reads, and a replay returns it.

The bounds of a Plan and the no-change rule for a write that passes one follow [product](product.md#plan).

The `plan` tool's description tells the Model to update an entry when it finishes, and that not every action needs an entry.

A Run's system prompt is built once when the Run starts, and every ordinary step request of that Run sends it byte for byte. The Plan the Run started with enters the prompt; a `plan` call's arguments and its recorded result stay in the history, so the Model reads every later state without the prompt changing.

A compaction rebuilds the prompt from the record, and the request after it reads the newest memory and Plan.

## Waiting and resuming

A purely textual Run continues while its Computer is offline. A Computer tool on an offline Local Computer answers with that reason, and a Run resumes an already approved Local Computer action only after the machine is back. A Hosted Run wakes its Worker on the first Computer tool.

A run stops between two actions when it waits for an Approval, a Question, or a Credential request, or when a User takes control of its screen. A Computer action interrupted by a lost channel is unknown, and a recorded action never runs again.

A Run MUST wait on at most one request at a time, and one rule decides when a waiting Run expires or resumes.

A run resumes after the User answers a Credential request with a saved or granted entry, or declines it, replaying recorded answers and never running an action twice.

A run that yields to a User's control records `neha.run.waiting` with reason `control`. A Control request records it with reason `takeover`, the sentence the User reads, and a request identity. Neither records a start for the action the run stood before, so the resumed step meets that action as new work.

The end of a wait is recorded as `neha.run.resumed` with reason `control`, `takeover_accepted`, or `takeover_declined`, and the sentence its first request reads. A run whose wait has a resume after it is not waiting: a later approval or a later wait replays as the run's own Event.

A resumed run reads one sentence in its first request: the User has finished using the screen and it takes a fresh screenshot, or the User declined to take control and it continues another way. The sentence rides that request's projection only: it never enters the system prompt, and a later request does not read it again.

A `screen_act` batch with `observe` true, the default, captures a trailing screenshot after its last action. A `screen_act` call that returns that screenshot updates the Run's observed screen generation. When `observe_before_input` is set, the Space MUST refuse `screen_act` before its first step until a built-in `screenshot` succeeds.

A run that resumes after a User held its screen does not run the Computer calls its reply made before the control change, a skill's script included. The step completes with those calls recorded as not run, and the Model reads that result. The run's first input action then waits for a fresh screenshot.

A run that was working while the screen changed hands stands aside before its next input action, even with no wait recorded for it: its resume reads the same sentence.

A reply is bound to the picture the run held when its request began: a screenshot the same reply takes does not count as its look.

A reply whose run holds no picture binds the generation the screen had when its request began. A control change during that request makes the reply stale like one made from an older picture.

A run that never took a picture keeps that generation across requests: asking the Model again is not a look at the screen.

A screen-input action carries the generation its reply was decided from. The Space checks it under the screen's guard before dispatch, and the Computer refuses one the screen moved past: the action reports that the screen changed while it was ready.

A screen input the dispatch refuses for a screen that changed hands leaves the run owing a fresh screenshot. The action's result records the requirement, so a restart refuses the same inputs.

Only a new decision that binds a successful built-in screenshot at the screen's current generation ends the requirement. A failed screenshot clears nothing.

An answer the User gave while holding the screen is no approval to run: the wait records the approved call as not run, and a restart reads the same.

A wait names the Computer the run pinned, so the release of that screen resumes the run after the Bot moved away.

A copy the record holds of the step: a step that skips a call before it waits records the skip with the wait, and the resumed step reads every call's result at its position.

A screenshot clears that wait for the Model's next decision, and only once the built-in screenshot succeeded and its picture is recorded. A failed screenshot, and a server's tool that shares the name, clear nothing, and input the same reply asks for is refused.

The wait lasts the whole step: a restart after the picture and before the step's own record keeps refusing the calls the reply made without it.

The built-in loop offers `request_takeover` with one required `reason` of at most 1000 bytes. Its call is served by the Space and recorded as an answered action, in one append with the wait it makes; the run stands aside after it, and a replay returns the recorded answer instead of asking the User twice.

An answer names the request it answers. An accepted request stays answerable and visible until a claim for that User takes the screen; the claim records a wait for control, and a release resumes the run. Declining answers the request, before or after an acceptance, and continues the run without the User.

The record keeps each change of a screen's control as `neha.computer.control`, and the Chat shows who holds it.
Resetting a Hosted Computer runs only when its Bot has no queued, running, or waiting run.

A run records the access it starts with, so a resumed run keeps the access it began with even after the owner changes the Bot's access.

A run recorded before the Space kept that snapshot resumes with conservative granted access: no full access and no grants.

A run whose record names a working directory the Space never marked writable does not resume; it fails and asks the User to send the message again, and that directory is not made a write root.

A failed run does not resume; the Bot says so as a Message. A run never resumes a Model stream; [Model](../model/design.md) covers that.

## Questions

A Question is a Bot Message with a `question` Card. The Record holds the Question, its state, and its outcome.

An answered Question names the User Message that answered it. A skipped or expired Question names no answer Message.

A replay returns the Question's recorded outcome and writes no second Card or answer Message.

The Space refuses a second pending Question for the same Run.

## Stopping

A User's Message never stops a Run. Its in-flight mode decides what it does:

- `steer`, the default, joins the Bot's one working Run for the same Chat or Group and Acting User.
- The Run records a `neha.run.steered` Event for the Message and reads it at its next step.
- A Message that arrives while the Run waits queues instead, because only the working Run is a steer target.
- `queue` starts a new Run behind the Bot's active Runs.

The mode is the User's recorded preference; a send MAY name `steer` or `queue` for itself alone. A Running Run whose approval was allowed while another Run works is not the working Run, so the pump's working-Run marker names the target.

A Message that finds no unique working Run, names a Working Directory, or comes from another Chat or Group or Acting User queues. A stop command records the stopped end.

A Message that answers the Bot's open Question settles it instead: the Run resumes with the answer, and no new Run starts for that Bot.

The Message and the Runs or steer it records commit in one transaction. A Waiting Run holds no execution place, so a working sibling still runs before a new Run.

The stopped end is one Event. A historical command that still settles with its Run, a record written before Chat sends settled at append, settles with it; a new Chat send keeps its recorded snapshot. An action still in flight gets an unknown end before it.

The loop checks for a stop before each step and before each Model request. A Model request already in flight MAY answer, but the loop records no reply, step, or action after the end, and a write for the ended run is refused.

A stopped run's waiting request stops waiting: a client listing requests omits it, and a client answering it is refused. The Record keeps the request and any answer it already carries.

A run that only waits in the queue has no work to stop, so a Message sent to the Chat joins the queue and the Chat offers no Stop control for it. A stop for a run that already ended is refused. Sending the same stop again answers the run's stopped end, so the command runs once.

## Steers

A steer is a User Message bound to one Run by `neha.run.steered`. The Run MUST exist, still work, act for the Message's author, and work in the Message's Chat or Group; any other Event is refused by the projection.

A step's `neha.run.reply` names the steered Messages its request read in `consumed_steers`. A request interrupted before its reply is recorded consumes nothing, so a restart reads every unconsumed steer again; a request whose reply is recorded keeps the input it read, and a later steer waits for the next step.

A successful answer MAY end a Run only when it has no unconsumed steer. Live completion and startup recovery both check that one guard under the Bot's gate: a steer that raced the final answer keeps the Run working and is read at the next step instead of being lost.

A Run that fails or stops, including one stopped at its Action or wall-clock limit, ends without reading any steer it still holds. The Messages stay in the Chat or Group, and a later Message queues a new Run.

## Approvals

Before an action, the loop asks whether to proceed. A File action asks like any other. The first use of a Local Computer is never covered by an Approval rule.

The Space allows by default. It waits for the first action on a Local Computer for the Bot and Acting User on that machine. It waits for the first run of a skill's script for the Acting User there.

It also waits when an MCP server's tool writes, when a Space management write needs the Acting User's answer, or when a lasting Ask rule matches without a more specific Allow rule.

A Hosted Computer is the Space's own sandbox. Its shell, file, screen, and enabled skill-script actions run without asking, and a lasting Ask rule is the only thing that makes one wait. A Local Computer keeps its machine-owner gate: the first use of the machine for the Bot and Acting User asks, and an app-control action asks its owner.

An SSH Computer's shell, file, and skill-script actions go to a remote account the Space does not fence. A read-only SSH Computer refuses `shell`, `write_file`, `run_skill_script`, and a write by `transfer_file` before a card is written, and the refusal tells the Model that the Computer is read-only. Otherwise each of those actions asks with `ApprovalReason::SshAction`.

Minimal prompts and Auto review MUST NOT skip that card. An Always allow writes an Allow rule bound to that Bot, Acting User, and SSH Computer, and no rule without that Computer covers it. An SSH Computer raises no first-use or first-script card, because each action already asks.

A tainted Run on a granted SSH Computer asks the `cross_computer_pivot` card first, and that card cannot last.

A read-only tool an MCP server gives the Bot runs without asking. The declaration's `readOnlyHint` and a conservative reading of the tool's name decide that together. A name that claims a write, or one the Space does not understand, is a write.

A write asks until the Acting User gives a lasting answer. An Always allow writes an Allow rule for that server's tool, and every Bot the User owns that has the server enabled reuses it. An Ask rule for the current Bot still asks first.

A skill's script asks before its first run for the Acting User and that script on a Local Computer, whatever Bot runs it. A Hosted Computer asks only for an Ask rule. An Always allow there writes an Allow rule for that script alone.

Space management writes use `ApprovalReason::SpaceManagement`. Read calls bypass the Approval gate after the same authority check. A write records its ordinary Action and Approval before any command handler runs.

In an attended private Chat, a clean Run's reversible management write runs without asking. That covers creating a Bot, Group, or solo Board, subscribing a Bot, changing a Bot's name, Model, or thinking level, adding or removing the User's own Bots, archiving an owned Board, and routing a note or Task to a Board.

An attended Group or Board asks for every management write a lasting Allow rule does not already cover, whatever the approval mode. A destructive write (deleting a Bot or Board), changing instructions, changing a Group or Board Grant, or adding or removing another User on a Group or Board always asks.

An unattended Run or a tainted Run asks for every management write, or lets a configured Auto review judge a routine one. The boundary actions above always ask.

The management tools are conditional built-ins: `tools::specs()` keeps its ordinary default set, and an authorized Run extends that set once with the management schemas and the matching prompt guide. A Model call to an unoffered management tool is refused before dispatch.

Each management Action has a deterministic command id and a parameter fingerprint derived from the Action id and the call. The handler's own replay returns the recorded result instead of executing the write again.

A restart that lost `ActionFinished` records the committed result as the Action's answer. Handler events are broadcast in Record order, and the Action result is the handler's recorded result.

The tools construct a `CommandContext` through the shared `CommandPlane` and call the same Bot, Group, and Board handlers as the command surface. They do not duplicate ownership checks, event validation, or lock ordering.

A management Approval has no lasting scope for deleting a Bot or Board, a Model or thinking change, an instructions change, a Group or Board Grant change, or adding or removing another User. The command handler and projection both refuse `lasting=true` for those cards.

A card an Ask rule raises MAY derive a tool-only Allow rule. A User MAY add an Ask or Allow rule for a management tool, and an Allow rule never covers deletion, a Group or Board Grant change, an instructions change, a Model or thinking change, or a Run no User started.

In a Group or Board, only the Acting User or the Bot's owner MAY answer a management Approval. The projection enforces the same audience. Other Group or Board writers retain the ordinary Approval rules for non-management actions.

The management read models select permitted fields explicitly: Bot and Group metadata, Bot instructions, and readable Board overviews (Canvas summary, Tasks, and recent Outputs). They omit private Chat Messages, private `note` and `user` Memory, Vault values, and MCP launch secrets.

Old Records without `manage_bots` replay with the capability off.

Bot event payloads carry `manage_bots` only for a reader that names `bot_management`. The Record and the current `BotView` keep the flag either way.

A `write_file` that would write outside the Bot's write range also waits for the owner. [Computer](../computer/design.md#isolation) states that range, and the run's own working directory is part of it.

Only a `write_file` of a Bot with granted folders raises that approval, and only when the Space can locate its target: an absolute path, or a relative one resolved against the run's own working directory. Full access raises none.

Full access is turned on by the owner's answer at the consent version the Space states. A request without that version is refused, and nothing is recorded.

A shell that writes outside the range is refused by the Computer's fence instead of being asked about.

An Always allow on that approval grants the action's folder for later runs. The first action of a Local Computer can ask with that reason; when its Acting User is the machine's owner, it offers Always allow. That answer grants the folder and records the first use together.

That grant needs the Bot's Computer to serve granted folders. A Computer that serves none, or that has not answered yet, refuses the answer and records no decision.

The first use of a Local Computer asks the machine's owner for the Bot and Acting User. Its Allow runs the action once and covers that Bot on that machine. When the Acting User owns the machine, an Always allow covers every Bot the User owns on that machine, so a later Bot does not ask again.

A card whose folder no grant can store — a `..` climb, a relative form, or a NUL — also shows no Always allow, and the Space refuses `--always` for it; the action itself still runs once when allowed.

An Ask or Allow rule names one tool. On a Computer it names `shell`, `read_file`, `write_file`, or `list_files`, with a command prefix for a shell and a path prefix for a file tool. A command prefix matches a command when its text, after leading whitespace, starts with the prefix.

An Approval rule for a screen tool names `screenshot` or `screen_act` and carries no prefix. On a Hosted Computer only an Ask rule for that tool makes a screen action wait; an Allow rule for the tool, or a lasting screen consent a record written before this policy kept, lets it run.

An MCP server's tool that shares a screen tool's name is the server's action, and no Approval rule for the built-in screen tool covers it.

An Approval rule for `run_skill_script` names a skill and a script, and one for a server's tool names the server and the tool; neither carries a prefix.

`RuleAdd` trims and normalizes a path prefix once and stores it; matching does not trim the stored prefix again. A raw action path is trimmed once, then compared after collapsing repeated `/` and removing `.` components, while keeping the absolute or relative form; `./logs/x`, `logs//x`, and `logs/./x` match a `logs` Approval rule.

`.` is the Workspace root: it matches `./a.txt` but no absolute path. A `..` component is never removed and still follows the fail-closed rule. A path made only of whitespace is ambiguous when the tool has an Approval rule.

A directory name that ends with a space is a scope of its own: `logs` and `logs ` differ.

When an Ask rule and an Allow rule both match, the longer prefix wins, and an Approval rule without a prefix is the shortest. A tie goes to the Ask rule.

A shell command with `;`, `&`, `|`, `$`, a backtick, a parenthesis, `<`, `>`, or a line break is a form a prefix cannot judge. A file path with a `..` component, or an absolute/relative form unlike an Approval rule's prefix, is another.

A form a prefix cannot judge asks when the Bot and User have an Ask rule for that tool. An Allow rule alone never makes the action ask. With no Ask rule for that tool, the action runs.

Such an Approval names no rule: its `rule` field is empty, its `ambiguous` field is true, and its Always allow removes no Ask rule.

On a Computer, an Always allow writes an Allow rule from the action itself: the command's first word when the action has a command, or the path's parent directory when it has a path. A relative path at the Workspace root writes `.`.

On a Computer, only an action with neither a command nor a path writes a tool-only Allow rule. `run_skill_script` writes an Allow rule for its skill and script, never one for the whole tool or a directory.

When an action on a Computer cannot make an Allow rule, its approval offers no Always allow: a path with a `..` or all-whitespace component, a shell command with no first word, or a file action with no usable path.

An ambiguous form with a derivable scope still offers Always allow, and that answer removes no Ask rule. The Space refuses a lasting answer when no Allow rule can be derived.

The new Allow rule covers the Ask rule when the Ask rule's command prefix starts with the Allow rule's prefix, or when the Ask rule's path equals the Allow rule's path or sits below it. A tool-only Ask rule is not covered by a prefixed Allow rule.

An Allow rule for a server's tool covers a tool-only Ask rule for the same server and tool. An Allow rule for a skill's script covers an Ask rule for the same skill and script.

Neha removes the Ask rule the approval named when the new Allow rule covers it. An approval with an empty `rule` removes none, and an uncovered named Ask rule stays.

The approval records the Computer when the action runs on one, otherwise the MCP server, and the call's index. An Allow resumes the run from the record: the step's reply and finished actions replay, the waiting action keeps its recorded id, and no action runs twice. The resumed step binds the answer to that call by index.

A Deny rejects that one action and does not end the Run. The resumed step records the call as not run with the result "The user denied this action. Do not retry the exact same action; continue without it or explain to the user.", and the Model continues.

A later call in the same Run that repeats the denied action is refused before a card is written. A denied Watcher check ends that check without a Message.

A Run that waits for an approval keeps no place in the Bot's queue, so Runs already queued behind it go on. A Message sent while it waits queues a new Run without ending the waiting Run, unless an authorized Group or Board User answers it.

A Space restart keeps an undecided approval waiting, and resumes an allowed or denied one from the recorded answer.

An unattended Approval's expiry is recorded with `expired` as the call's result. A replay returns that result, and the Run continues.

## Instructions and data

An instruction to the Bot carries the authority of the User who gave it.

Everything else a Bot reads is data: tool results, a server's tool descriptions, files, web pages, messages, and what the Bot noticed itself. Data enters the context with a label that names where it came from.

A message from another surface or another agent carries no authority, whoever it claims to come from.

In a Group or Board, the Acting User's Messages are instructions. The target Bot's own older Messages remain assistant output; every other User's and Bot's Message enters as data labelled with its author.

A skill that the Bot's owner enabled is an instruction. A skill adds no authority, and a script it carries runs only as one of the Bot's actions. A skill the Bot wrote itself becomes an instruction only when its owner approves it.

A skill's script runs as the `run_skill_script` action, whose approval names the skill and the script. On a Local Computer its first run for the Acting User and that script waits for an Allow; a Hosted Computer asks only for an Ask rule. An Always allow covers that script alone.

## Memory and context

Neha organizes Bot context as three layers over the immutable record. Compression is deferred to query time instead of running per-turn extraction or offline dreaming.

| Layer | Carrier | Cost | Role |
| --- | --- | --- | --- |
| L0 (Hot Cache) | Bot instructions, Guidelines (`rule`), Notes (`note`) | Zero hops | Standing behavior, User rules, and cross-conversation facts frozen per Run for prompt cache stability |
| L1 (Index) | Entry provenance (`id`, date, `seq`), near-full capacity cues, compaction headers, pruned `call_id` pointers, Thread and Message previews | One hop | High-scent pointers that direct the Bot into exact positions in the record |
| L2 (Record) | Immutable `Messages`, `Files`, `Threads`, and recorded tool results | On demand | Lossless source of truth read through `search_history` and `read_history` |

Memory principles:

- **Cache, not archive**: L0 keeps only standing behavior, User Guidelines, and facts reused across conversations; one-off details stay in L2.
- **No hidden background passes**: Neha runs no per-turn extraction and no offline dreaming; L0 updates only via explicit calls, client saves, or a clean pre-compaction flush.
- **Authority separation**: Guidelines (`rule`) carry the authoring User's instruction authority; Notes (`note`) are Bot data and MUST NOT supersede a Guideline.
- **Prefix stability**: The system prompt is frozen at Run start and refreshed only on compaction, so mid-run memory or plan writes keep the cached prefix intact.
- **Anti-poisoning**: A Run that read external tool output or a tainted Subagent delivery MUST skip silent compaction Note flush, because silent flush runs without review.

A Bot's memory is a set of entries in the record. An entry has an id, its Bot, its kind, its scope, its author, its source, its text, its creation, its record sequence, and whether it is superseded. Its source names the Message, run, or command that wrote it.

An entry is a Guideline (kind `rule`) or a Note (kind `note`). A Guideline is a lasting instruction, and only a User's words start one. A Note is data the Bot noticed and wrote for itself; the Bot extracts no Note in the background.

A `rule` entry's author is the User whose words gave it, and a `note` entry's author is the Bot. An entry applies only in its scope: `owner` in the owner's Chat, `user` in that User's Chat, `group` in that Group, and `board` in that Board.

A `group` or `board` entry names an existing Group or Board. The projection refuses an entry whose Group or Board the record does not hold.

Deleting a Group or Board or removing a User leaves its entries in the record so a later removal or replacement still replays; they apply to nothing, enter no prompt, and take no capacity.

The owner MAY give the Bot instructions, a separate field from its Memory. The instructions apply in every Chat, Group, and Board, they carry no Memory capacity, and only the owner changes them. A management tool that changes them needs a fresh Approval, not a lasting one.

The same trimmed text written again in the same Bot, kind, scope, and Acting User changes nothing, so a replay adds no entry. For a Group or Board `note`, deduplication applies across all members of that Group or Board; two Users who write the same `rule` keep one entry each.

An entry that a write replaces is superseded: it applies to nothing and enters no prompt. A `remember` MAY replace several entries, and its replacement and write commit together. A `note` write MUST NOT replace a `rule` entry; a `rule` write MAY replace a `note`.

The built-in loop offers `remember`, `forget`, `list_memories`, `search_history`, and `read_history`. `remember` writes one entry from `kind` and `text`; the conversation decides its scope, and a recorded call MAY name that scope. `remember` MAY name one or more entries it replaces.

`remember` refuses a private-key block or a high-confidence API-key prefix and answers with a refusal that names the Vault. `memory_save` does not refuse it: a User's own save is not a Model tool call.

The memory prompt names the history tools and tells the Model that a `note` keeps only a lasting fact across conversations.

`forget` removes the entries an id or a text names, and `list_memories` reads the entries that apply to the request. A call that names another scope changes no entry.

`forget` by text matches only an entry the caller reads and MAY remove; the owner removes another User's entry by the id its metadata names. A Group or Board call touches only entries of its own Group or Board, and another User's Chat touches only that Chat's entries.

`remember` names its targets by id, and each target is an entry of the same Bot that still applies and that the Acting User can remove. A call with a target that is absent, superseded, or not removable changes no Memory entry.

A memory write is a record Event. A clean Run's write needs no approval, and a tainted Run's write MAY go to Auto review. It records `neha.memory.added`, a removal records `neha.memory.removed`, and [Space](../space/design.md#memory-events) owns those kinds.

A memory read records no entry change; its answer is still a record Event.

A memory tool is a Record operation and not an Action: it never reaches the Computer, no unknown-action recovery applies to it, and no approval or Ask or Allow rule covers it.

A memory tool call's answer is a record Event: it is appended with the entry changes the call makes, or alone when the call changes no Memory entry. It covers a no-op, a refusal, and an error alike. A replay returns the recorded answer and does not run the call again; [Space](../space/design.md#memory-events) owns its kind `neha.memory.answered`.

`memory_save` is a client command: it names the Bot, kind, scope, scope_id, text, and entry it replaces. It plans against the same projection as `remember`, and requires the writing User to MAY clear that entry.

A `rule` names the writing User as its author; a `note` names the Bot, acting for that User. It writes one `neha.memory.added` with source kind `command` and needs no approval.

For one Bot, a memory read, a tool write, and a management removal form one serial order: each is planned and recorded without another of them in flight, and a second removal of one id sees the first one committed. A write and its answer commit together or not at all.

The Bot merges or removes its own `note` entries. A Bot never removes a `rule` on its own. The owner removes any entry.

A User removes the `rule` entries that User's words gave and the `note` entries the Bot wrote while acting for that User. The Bot acting for a User with Group or Board `Post` consolidates a Group or Board `note` another member's turn wrote.

The byte limit of each kind, the refusal of a write that passes it, and the all-or-nothing write follow [product](product.md#memory).

A `remember` result names the entry's id, kind, and scope, and the capacity left for that kind. A `forget` result names the entries it removed.

The system prompt is built when the Run starts from the entries that apply to the Acting User and the conversation, and the same record and request give the same prompt. A later Run in the same conversation reads the same prefix. The prompt stays byte-identical across the Run's steps, and a compaction rebuilds it from the record.

A Group or Board request injects the Bot's instructions, Group or Board memory, skills, and File and Page instructions. It excludes private Chat history and `owner` and `user` Memory.

The prompt states the Bot's identity, its instructions, then the skills and the File, Page, memory-tool, Group- or Board-context, token, and shared-folder instructions, then the memory entries, and then the Plan the Run started with.

The memory entries are the Guidelines (`rule`) and the Notes (`note`) under a label that marks them as data. Each entry names its id, date, and record `seq` so the Bot can inspect surrounding context with `read_history`.

When a scope's `rule` or `note` usage leaves at most 1 KiB free, the section heading states the used and total bytes and prompts consolidation in the same `remember` call. A Chat receives only entries scoped to that Chat.

A Group or Board Run replays only its Thread's Root and Replies. Its context tools read the same Group's or Board's other Threads, and private Chat history enters no Group or Board context.

A Board Task Run with completed needs reads one pointer line per completed prerequisite: its Task id, Thread id, and the Thread root's preview. The list travels in the Run's triggering User Message, not its system prompt, so consecutive Runs in one conversation share one prompt prefix.

The pointer line carries no reply text. The Bot reads prerequisite Thread details with its Board context tool (`board_read`, or `group_read` on legacy Group-attached Boards).

The prompt names `../shared/` as the shared folder when the Run's Computer is a shared Hosted Computer.

### Prompt cache

Every Model request keeps its stable prefix cacheable. An Anthropic Messages request carries at most two cache breakpoints: one on the system instruction, which also covers the tool table before it, and one on the last message content block that can carry a marker. A request whose messages hold no such block carries the system breakpoint alone.

An OpenAI-family request carries one deterministic cache key per Bot, Conversation, and Thread. The key is a truncated SHA-256 digest of those identifiers and contains no User text.

A Chat Completions request carries it only when its base address is the public OpenAI endpoint: another compatible server MAY refuse an unknown top-level field. A Responses request carries it to every base address and removes it when the endpoint rejects it.

A private note-flush request reuses the Run's cache key and tool table with the Model's tool choice disabled. An endpoint that refuses the tool choice gets one retry without tools, so a cache optimization never blocks a compaction.

### History tools

`search_history` and `read_history` are Record operations and not Actions: no call reaches the Computer, asks an Approval, or matches an Ask or Allow rule. They add no HTTP endpoint, Event kind, or table.

| Tool | Arguments | What it reads |
| --- | --- | --- |
| `search_history` | `query`, `thread`, `author`, `since`, `until`, `before_seq`, `limit` | Messages of the Run's Chat, Group, or Board that hold every query word |
| `read_history` | `around_seq`, `after_seq`, `before_seq`, `thread`, `limit` | A window of the Run's Chat, Group, or Board Messages |
| `read_history` | `call_id`, `offset`, `limit` | The recorded bytes of one tool result |

A query splits on whitespace, and every word MUST appear in a matched Message, or in the name of the File it carried. The word rule belongs to this tool: a User's Search keeps its phrase rule, and the CLI keeps its commands.

A Group or Board call with no query, no Thread, and no author lists that container's `proj_threads` by `last_activity_seq`, newest activity first. A Chat lists its latest Messages instead.

A `call_id` read returns one recorded tool result, and `offset` and `limit` name a byte range of its text. The slice never splits a character. A picture the result carried stays out, and the answer says so.

A history call MUST read only Messages at or below the sequence the Run started at, so a later Message stays out of its window and its matches.

A `search_history` call with no query lists the Group's or Board's Threads at that cursor too. Every Thread the Run could see is listed with the activity it held then, so a later reply neither removes it nor changes that activity.

A call rechecks its conversation boundary. A Chat call reads only the Run's Chat. A Group or Board call rechecks `reads_group` or `reads_board` for the Acting User and the Bot's role, and reads only that Group or Board, so a removed Acting User or Bot reads nothing.

Because a Space is a trusted circle of Members, reading Space-internal Group or Board Messages via `search_history` or `read_history` does not taint the Run. Reading an external tool result (`call_id`) taints the Run live and on replay, derived from recorded tool calls.

When `around_seq` names a Group or Board Memory entry's `seq` without an explicit `thread`, the read resolves that entry's originating Message or Run Thread. If the entry came from a client command, it falls back to the nearest Message at or before `seq`. An anchor that names neither a Message nor a Memory entry answers an empty window.

A call's answer is one `neha.memory.answered` Event that changes no Memory entry; [Space](../space/design.md#memory-events) owns that kind. A replay returns the recorded answer and runs no read again.

A Subagent reads the parent's Chat, Group, or Board under the same boundary and is offered both tools.

### Group and Board context tools

`group_read`, `group_search`, `board_read`, `board_search`, `canvas_read`, and `canvas_edit` are Record operations and not Actions: no call reaches the Computer, asks an Approval, or matches an Ask or Allow rule. They add no HTTP endpoint, Event kind, or table.

| Tool | Arguments | What it reads or changes |
| --- | --- | --- |
| `group_read` / `board_read` | `limit`, `before` | The Group's or Board's Threads, newest activity first, with author, time, preview, reply count, and Task when one exists |
| `group_read` / `board_read` | `thread`, `limit`, `before` | One Thread's Messages oldest first, including a Board Task's work log |
| `group_search` / `board_search` | `query`, `limit` | Message text, a File name, or Canvas text of the Run's Group or Board that holds every query word |
| `canvas_read` | optional `doc` (on Boards) | The Canvas revision, last writer, time, and Markdown (default document when `doc` is omitted; lists Board documents when requested) |
| `canvas_edit` | optional `doc` (on Boards), `expected_revision`, `old_text`, `new_text` | The Canvas document, with one exact unique occurrence replaced or the whole text written |

A Group or Board context tool reads the live cursor: a Message recorded while the Run works is readable. The call rechecks `reads_group` or `reads_board` for the Acting User and the Bot's role, so a removed member reads nothing.

A call's answer is one `neha.memory.answered` Event that changes no Memory entry. A replay returns the recorded answer and runs no read again.

A Chat Run is offered none of these tools. A Subagent reads the parent's Group or Board under the same boundary and is offered the read and search tools.

`group_search` and `board_search` report Canvas hits beside Message matches when every query word appears there. A hit names the document (on a Board), revision, and snippet; the Bot reads or edits it with the Canvas tools.

`canvas_read` and `canvas_edit` follow the same boundary. An edit MUST name `expected_revision`; a stale revision, an `old_text` that does not appear exactly once, or content over 64 KiB (or over 16 documents on a Board) is a tool result and changes nothing. A Subagent is offered `canvas_read` only.

The static Group guidance names the Group context and Canvas tools and states the one silence rule every Group Run reads: a Run MAY answer `NO_REPLY` only when the Message did not address it and it produced no visible action.

The guidance carries no Group text, revision, or per-Run silence state, so a Group change and an unaddressed Run leave the prompt prefix stable.

### Pruning and compaction

Before each ordinary run step request, the loop prunes a copy of the request, including its current and replayed tool results. Compaction changes only the projection the Model sees, and the record keeps every original Message. The projection prunes and compacts, and neither writes a Message.

Pruning is a projection step separate from compaction. It treats a tool result as one unit and removes the oldest results from the context first, but the three most recent always stay.

A result beyond the budget becomes a placeholder that names the tool call's id and the `read_history` call that reads it back. The body stays in the record, and no File is created for it. The placeholder reads `[tool result removed from context; call <id> — use read_history(call_id="<id>") if you need it again]`.

The budget is the input budget of the Model, and the threshold is the estimate that triggers a summary. After pruning, the run checks the threshold; if the post-pruning estimate is below the threshold, the run skips threshold-triggered compaction.

Neha compacts a conversation on one path of its own and does not use a Provider's native compaction. A conversation compacts when its estimate reaches its threshold.

When `window <= max_output + 65536`, the window holds no headroom and the threshold is `window − max_output`, at least 0. A window that cannot hold its own maximum output leaves no room to compact.

Otherwise, the threshold is the smaller of 0.8 × the Model's context window and the window minus its maximum output minus 65536 tokens. A Model MAY carry its own threshold.

The estimate starts at the normalized usage of the last ordinary run step request, or at 0 when none applies, plus one token for every four characters added since. Only uncached input, cache reads, and cache writes count, never output.

When pruning or a summary replaces text that usage covered, the estimate starts over at 0 and counts the whole projection. A flush or a summary request reports usage that never becomes the base.

A Provider error that says the input is too long compacts the conversation only when a cut is eligible, and at most once. It retries the request at most once, and only when the compaction shortened the input; if the retry reports the same error, the run ends with that error and makes no further attempt.

The flush and the summary request never take this recovery path.

One silent turn comes before a compaction when a cut is eligible and writes what the Bot has not written down as `note` entries. The turn uses a private copy of the conversation and its system prompt, writes only `note` entries, posts nothing in the conversation, and is skipped when it fails. A compaction makes at most one such turn.

The turn reads the memory section, so it MAY name existing `note` ids in a `replaces` list and merge a stale note instead of adding another. The conversation decides a flush `note`'s scope: an owner Chat writes `owner`, another User's Chat `user`, a Group `group`, and a Board `board`.

The flush prompt states that the conversation remains searchable and that a `note` keeps no one-off task process, temporary debugging output, temporary path, or searchable conversation detail. It writes `[]` when no lasting fact is new.

A `note` the flush writes follows the byte limits in [product](product.md#memory) and the same no-change rule for identical text. A capacity refusal to a flush `note` stays in the private turn, adds no Message to the Chat, and consumes the one flush turn; the compaction continues.

The cut falls on the oldest balanced span that keeps the most recent 16% of the original text raw, and every tool call stays paired with its result.

A conversation with no such cut, or one whose Bot has not replied since the previous summary, has no eligible cut. It skips the flush and the summary, and it does not compact.

Before its first ordinary run step request, a run checks the threshold, and the threshold check and the recovery from a too-long error use the same eligible cut.

A run compacts its starting history before that request when the estimate reaches the threshold. The compaction state belongs to one Chat, one Group Thread, or one Board Thread, and one Bot.

The summary is one separate request to the same Model, with a prompt that asks for the facts the next Model needs to continue the work and adds no instruction to it, and an output cap of 8192 tokens.

The summary prompt asks the Model to keep proper nouns, file names, decision keywords, and dates.

The summary becomes the record Event `neha.chat.compacted`, whose data [Space](../space/design.md#chat-events) owns. Its optional `thread` is absent for a Chat and names the Root for a Group or Board. It is no Message in the conversation, and the Model sees it and the original text after the cut.

The summary carries a header with the last Message it covers, and that Message's date when the record holds one. The header reads `Summary of earlier messages (data, through seq <n>, up to <YYYY-MM-DD>). Original messages remain in the record; use search_history or read_history for exact wording or omitted details:`

## Credentials

A Bot asks the Acting User for a credential, reads the metadata of the Vault entries it MAY use, and removes one. The three tools are Record operations and not Actions: a credential call reaches no Computer, asks no approval, and no Ask or Allow rule covers it.

| Tool | Arguments | What it does |
| --- | --- | --- |
| `request_credential` | `label`, `purpose`, `kind`, `name`, `template`, `schema`, `defaults`, `replace` | Asks the User for an entry shaped by a template or a custom schema; the run waits for the answer |
| `list_credentials` | None | Answers with each entry the Bot MAY use: name, template, label, hint, non-secret values, and the variables its secret values arrive under |
| `delete_credential` | `name` | Removes one such entry |

Only `request_credential` makes the run wait; `list_credentials` and `delete_credential` answer at once. No tool returns a value, and a refusal is the tool result the Model reads. [Vault](../vault/design.md) states the entry a tool names, the names a Bot can ask for, and every refusal.

The request names a built-in `template` of `secret`, `ssh`, `login`, or `database`, or a custom `schema`; a built-in template given a schema is refused. `defaults` starts the Card's non-secret fields, and a default on a secret field is refused.

A `request_credential` call stops the run in Waiting. The Chat shows a Credential request Card with the entry's label, the Bot's purpose, and the fields the schema declares; the User fills them, grants an entry they already hold, or declines.

On a save, the Space records the entry and the run resumes from the record. The call's answer says that the entry is saved and that its secret values never enter the conversation. A save that keeps the entry for one Run records `ephemeral_run`, and the Run's end removes it.

On a reuse, the Space records `neha.vault.request_granted` with the request, Run, entry, Bot, and whether the grant persists, then answers the call with the entry's delivery. A persistent grant adds the Bot to the entry's Bots; a one-Run grant ends with the Run.

On a decline, the Run continues and the call's answer is `The user declined to provide the credential "<name>".` The Bot says what it will do instead.

An expired Credential request records `expired` as the call's result. The Run resumes without saving a value, and a replay returns the same result.

Saving an entry, granting one, or changing or replacing it, is the User's approval for its delivery; the Space asks no separate approval before an action carries the value. [Vault](../vault/design.md#delivery) states how an action carries a value, what happens to one the Space cannot read, and how the Space scrubs what the Bot reads.

The loop writes `neha.vault.requested` to ask and `neha.vault.answered` with a tool's answer, and an action records one `neha.vault.used` for each entry it carries; an action that never runs records no use.

## Authority for an action

On a Computer, a Bot does what that Computer's owner granted. In a Chat, the User a Bot acts for approves each action that needs an approval. In a Group or Board, any User with `Post` or `Manage` can approve.

An approval covers one action of one run, and Neha checks it again when the action runs. It ends when that User leaves the conversation, when the Computer is revoked, or when the run is cancelled. An unattended Approval also ends at its recorded expiry.

An Approval rule from a User does not cover an action the Computer's owner requires asking for.

## Subagents

A Subagent is a Run whose `origin` is `subagent` and whose `neha.run.queued` names a `subagent`, `subagent_title`, `subagent_parent`, and the delegated `input`. It carries the parent's Chat, anchor Message, Bot, and Acting User; it has no separate Chat, Message, or Memory. `neha.run.started` repeats the `subagent`.

The parent's Subagent tool call records the child's `neha.run.queued` in the same append as its answer. The child Run identifier is derived from the parent Run, step, and call, so a replay of that call finds the existing child instead of spawning another. No creation event or parallel history table exists.

A Subagent Run starts with only its `input`. The prompt builder returns that text as its history and writes a Subagent instruction that reports to the parent. Its history tools read the parent's Chat, Group, or Board under the parent Run's boundary.

The child's completion is silent: it writes no reply Message. Its final text stays in `neha.run.reply` and the parent's delivery data.

`subagent_send` records another `neha.run.queued` for the same Subagent with the follow-up as its `input`. The child lane runs it after the current Run. Its prompt rebuilds the private history from the earlier Runs' `input` and `result`, so it continues the work without reading the Chat.

The queue has one main lane per Bot and one lane per Subagent. `active_run`, `ChatRuns`, `ChatView.active_run`, `ChatView.plan`, and `admission::queue_position` follow the main lane; Board scheduling binds `active_run` on the main lane while holding Task settlement until all child Subagents of `active_run` complete and deliver.

A child Run writes under the Bot's gate with its own lane marker. In a Chat or Group, the main Stop never targets child lanes; stopping or canceling a Board Task stops its `active_run` and every active child Subagent spawned by `active_run`.

`neha.subagent.answered` is an `EventClass::Authority` event: a reader that does not know it MUST stop, because it decides whether a replayed tool call could run again.

Unlike a Memory answer, it names the exact answer a parent tool call returned, including a refusal or a list.

The parent's `Recorder::deliveries` returns every finished child Run that no main Run has read, taken from the projection. Each finished child Run persists a durable `tainted` boolean on its completion/delivery record before Hot eviction, and `neha.run.reply.consumed_deliveries` records the child Run identifiers the parent read.

Reading a delivery whose durable `tainted` flag is true taints the parent Run. `run_tainted` rebuilds that flag from `consumed_deliveries` and each child's persisted `tainted` bit, so a restart or Hot eviction cannot launder conditional taint.

When a Chat or Group Subagent finishes with no main Run working, one `subagent_delivery` Run is queued, and another finished child joins it. When a Board Task Subagent finishes, its delivery resumes the Task's bound `active_run` in the same Task binding instead of starting an unbound Run.

The parent Run—including a Board Task Run—offers `subagent_spawn`, `subagent_list`, and `subagent_stop`. When a Board Task Run spawns Subagents, Task settlement waits until every child Subagent completes and delivers, and stopping or canceling the Task stops those child lanes.

A Subagent Run keeps the ordinary work tools but loses `ask_user`, `handoff_to_bot`, `request_takeover`, the screen and app tools, `remember`, `forget`, `request_credential`, `delete_credential`, the `automation_*` tools, and the Space management tools. It keeps `list_memories`, `search_history`, `read_history`, `list_credentials`, `load_mcp_tools`, `plan`, `skill`, and `run_skill_script`.

A Subagent's `BotToken` carries its identifier. The token MAY `GET /api/bot/files/{id}`; `POST /api/bot/messages`, `POST /api/bot/files`, `POST /api/bot/pages`, and `POST /api/bot/pages/{page}` answer `403`. The parent therefore remains the only writer to the Chat's Messages, Files, and Pages.

`[limits].max_concurrent_subagents`, `max_subagent_deliveries`, `subagent_wall_clock`, and `subagent_max_actions` bound the lanes. `max_subagent_depth` is accepted only as 1: a Subagent never nests another.

A Subagent Run uses the stricter of the global and Subagent limits. A finished Subagent's Notification is suppressed; the parent's later reply sends the Notification.

## Runs

A Bot executes one main Run at a time. A Subagent Run executes in its own lane beside it.

A Message sent while its Run works joins it as a steer, unless the User's mode or the send's override is `queue`; a Message sent while the Run waits queues. Either way the Message MUST NOT stop an existing Run. Runs start in the order the Space recorded them.

A Message from the User the Bot acts for that answers the Run's open Question answers it instead of queuing a new Run. In a Group or Board, a Message from any User with `Post` or `Manage` also answers it.

Runs of different Bots run in parallel.

A Handoff from one Bot to another carries the authority of the User the first Bot acted for, and never more.

- Run list, trace, and item-detail reads MUST be limited to the Acting User. That User MUST still read the Conversation; otherwise the Space MUST return `NotFound`.
- A trace MUST paginate by Step and merge each call with its result into one record. Default GUI and CLI views MUST show only Computer, MCP, and Skill tools; raw views MAY read internal records.
- Run lists MUST carry metadata only, and trace pages MUST stay below the 1 MiB Command frame limit. Trace pages MUST inline small fields within the 2 KiB per-field and 128 KiB per-page limits; larger fields MUST load by item on demand.
- A page that cannot hold every call of a Step MUST continue the same Step from its next call.
- A trace's one-line summary MUST use deterministic rules. Summary generation MUST NOT call a Model or create Token usage.
- A Run's reasoning text MUST be stored outside the projection State, keyed by Run and Step, and MUST NOT be reconstructed from Events.
- Reasoning text MUST pass the Vault redaction pipeline before it is stored, and MUST be limited to 64 KiB with the omitted byte count recorded.
- A Run snapshot MUST record the Model and resolved thinking level that served it. A Run without a snapshot shows no Model or thinking level.

## Gaps

- The Model does not ask for an approval on its own; only a built-in trigger or a lasting Ask rule asks.
- Cancelling an approval is not yet available.
- An independent reviewer of approvals is not yet specified.
- Board Task Subagents (and deferring Board Task settlement until Subagents finish) are not yet implemented; Board Task Runs currently omit Subagent tools.
- Board management and cross-Board routing tools, Board context tools (`board_read`, `board_search`), multi-document Canvas selectors, and `board` Memory scope are not yet implemented.
