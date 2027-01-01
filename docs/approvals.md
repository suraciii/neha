# Approvals

This guide shows when a Bot asks before an action, how to answer Approvals and Questions, and how to make lasting Approval rules (Ask rules and Allow rules). It also covers the approval mode, payment confirmation, Custom preferences, Saved permissions, and each computer's execution policy. It follows [Computers](computer.md), so a Local Computer is paired and a Bot works on it.

## When a Bot asks

A Bot on a Hosted Computer runs its sandbox actions without asking: shell commands, file tools, screen actions, and the scripts of skills its owner enabled. Only an Ask rule you set makes one of those actions wait.

A Bot on a Local Computer runs commands and file tools natively as the machine's operating-system user. It has that user's `PATH` and installed tools, so `git`, `node`, `python`, and an installed coding agent work as they do in a terminal there. [Computers](computer.md#the-execution-policy) covers the policy and what still protects the machine.

Each Local Computer has an execution policy that its owner sets on the Computer's page in Settings → Computers or with `neha computer policy`. **Run directly** runs routine mutations in the owner's watched solo work — their 1:1 Chat, attended Subagents and deliveries, solo Board Tasks, and background process wakes in their solo containers on their own Hosted or Local Computers (except Watcher-triggered wakes) — and in their own clean Automations under Standard, Auto review, and Minimal prompts alike. Watched work runs whatever the Run itself read before, while an externally tainted Automation loses its scheduled trust: Standard and Minimal prompts ask you, and Auto review checks it, asking you when it cannot finish. Under Auto review, a review Model also checks a watched change after external content, while reads and proven read-only shell pipelines stay direct. **Ask once** asks once for each Bot on the machine; once you approve that Bot, or grant it this Computer, it runs directly in your watched work and clean Automations under Standard, Auto review, and Minimal prompts alike, and Minimal prompts skips the first-use card there. **Ask every time** lets reads run and asks before each execution or write, unless an Allow rule covers it or Minimal prompts skips a clean Automation's routine local actions.

On a Hosted or multi-member Space, an Admin with Hosted Computers switches between **My computers** and **Hosted Computers** at the top of **Settings → Computers**.

New Local Computers start at **Ask once**, and no dialog interrupts a desktop start. When a Bot first reaches the machine, the owner answers in the Chat where it acts. In the owner's own Chat, **Only {Bot}** allows that Bot there, **Allow all Bots on {Computer}** records consent for every Bot they own there (setting its policy to Run directly), and **Deny** refuses. In a shared Group or Board, **Allow once** is primary; the machine's owner also sees **Allow all Bots on {Computer}**, and the card says that choice applies only to the owner's own Chats and personal Groups while shared spaces still ask. A Local Computer paired to a Hosted Space starts at Ask once, and pairing from a Hosted Space does not change its policy. The owner can switch the policy under **Settings → Approvals → My computers** or on the Computer's page in **Settings → Computers**, which also holds the machine's working directory.

Application control is granted per app, not only by the machine's consent. The first time a Bot observes or operates an app, its owner confirms that app on a per-app card: **Allow this app** records a lasting grant for that app's background observation and operation, **Allow once** covers only that action, and allowing an app on a machine still at **Ask once** also settles the first-use question for that Run. Bringing an app to the front (`activate`) needs separate consent unless the owner allowed that app in front or turned off the computer's foreground confirmation; the card offers **Bring to front and continue**, **Allow this app in front**, or **I'll do it myself**. The owner manages **Allowed apps** — each app shows **Runs in the background** or **May come to the front** — and the **Prefer the background and ask before bringing an app to the front** switch in the **Device permissions** section on the Computer's page in **Settings → Computers**, and can revoke an app's access there. Password managers, system credential apps, and Neha's own processes are refused and never read. After an app is allowed, its observations and actions follow the machine's execution policy like `shell`, with Auto review checking a change after external content. A non-owner or an unattended Run is refused application control; an explicit Ask rule still wins, and a saved-secret fill still asks. [Local application control](computer.md#local-application-control) covers the cards, the foreground policy, and the per-app grants.

A skill's script runs under the same Local policy as a shell command. [Skills](skills.md#scripts) covers that action.

A Bot on an SSH Computer follows that machine's own execution policy: **Ask every time** (the default) or **Run directly**; there is no Ask once tier. **Ask every time** asks before every action that executes or writes there — `shell`, `write_file`, `run_skill_script`, and a `transfer_file` that writes — while **Run directly** runs them without a card only for the owner's watched solo work or their own clean Automations. Changing the Computer's host, port, user, or host key returns the policy to Ask every time. An SSH read makes the Run externally tainted, so under Auto review a later write is still reviewed. There is no first-use or first-script card on an SSH Computer.

A read-only SSH Computer refuses those actions before a card is written and tells the Bot that it is read-only.

A granted Local Computer follows the same policy as the Bot's Home Local Computer: the grant already limits it to your own solo containers (1:1 Chat, single-owner Group, or solo Board) and owner-trusted Runs (your watched work and your own clean Schedule Automations), so a Run that worked on the Home Computer and then acts on the granted machine adds no card, and your own Computers in the Space never count as external content for each other. A background process on a granted Local Computer follows that machine's policy and is allowed only while the Grant still holds, the Container is still solo, and the Bot already has the owner's lasting consent there. For owner-watched work, external content adds no card under Standard or Minimal prompts either; under Auto review a review Model checks a command or write that changes a Local Computer after the Run itself read external content, and asks you only when it is unsure; a read, or a shell pipeline the classifier proves read-only, is not reviewed. When the review asks, the card names the reason, offers only Allow once and Deny, and cannot become a lasting rule. [Tainted Runs](#tainted-runs) covers what counts as external content.

A `transfer_file` between your own Computers follows the destination's policy: to a Hosted Computer it runs, to a Local Computer it follows that machine's policy, and a source machine set to Ask once that the Bot has not used yet asks once unless Minimal prompts skips it. To an SSH Computer it asks like any action there.

Under Standard, an MCP server's tool asks only when it writes. A tool the server declares read-only, whose name the Space also reads as a read, runs without asking; every other tool asks until you Always allow it. Always allow covers that server's tool for every Bot you own that has the server enabled. [MCP servers](mcp.md) covers the connection and the tools, and [Choose how often Bots ask](#choose-how-often-bots-ask) the other modes.

A Bot can also send a Control request asking you to take control of its Screen. That request is not an Approval: it shows as a Control request Card in the Chat with its two answers. A terminal answers Not now with `neha chat send`, while Take control needs the browser panel. [Watch and control a Bot's Screen](screen.md#take-control) covers it.

Files move through the Bot's shell (`neha file get` and `neha chat send --file`), so those actions follow the shell action's policy and approval gate; there is no separate File action. An image attached to the latest Message reaches a Model that reads images directly, with no shell action and no Approval.

The built-in file tools read and write any path the machine's operating-system user can reach, at any depth, following the symlinks and junctions that user's own tools follow. They refuse Neha's own configuration directories, so a Bot cannot change its pairing or the Space's data by accident. [Computers](computer.md#the-local-computers-working-directory) covers those directories.

When your Primary Bot manages your Space, it asks only for the writes that need an answer. In an attended conversation that belongs to you alone, a clean Run's creating a Bot or a Group, subscribing a Bot to a Group, changing a Bot's name, Model, or thinking level, and adding or removing your own Bots run without asking. In the same clean owner Chat, granting or moving your own Bot to your own Computer runs without asking when that Computer's execution policy will still ask before it runs anything, and a new Bot's first instructions are its initial setting whether `space_create_bot` carries them or `space_update_bot` sets them in the same Run on that still-empty Bot. A Run that read external content has its routine management write ask, or lets Auto review judge it when a review Model is available; see [Tainted Runs](#tainted-runs). Reading your own Computer's files does not count, and Minimal prompts runs a routine write without asking in that Chat. Deleting a Bot, changing an existing Bot's instructions, changing a Group grant, and adding or removing another person to a Group always ask. Adding a Local Computer or an SSH Computer, creating a Bot on a Local Computer set to Run directly, granting or moving a Bot onto one, and removing a Bot's access to a Computer also always ask once and never become a lasting rule; Auto review never skips them. An Ask rule you wrote always wins. The Bot collects an SSH Computer's credential through a one-off secure form, and the card names the target and its host-key fingerprint. In a shared Group or Board, every management write asks unless a lasting Allow rule you wrote already covers it. In a Run you did not start, every management write asks, or lets Auto review judge a routine one when a review Model is available.

The Primary Bot can also bind installed Plugins and Skills when it creates or updates a dedicated Bot, and an Admin can install an uninstalled official built-in Plugin the same way. In a clean, attended Chat of your own, binding an installed Plugin or Skill with no scripts or MCP servers to a new Bot needs no card. Installing an official Plugin, binding a Plugin that carries an MCP server or a Skill with a script, binding outside that clean Chat, or changing an existing Bot's Plugins or Skills always asks once and never becomes a lasting rule; Auto review cannot skip it. Asking the Primary Bot to install a remote MCP address for the Space always asks once the same way; the card names the address, the target Bot, and whether sign-in is needed, and the request accepts no repository, package, or custom header.

Only the User the Bot acts for answers in a Chat. A single-owner private Group or standalone, unarchived Board follows the Chat rule for its owner, including lasting answers. In any other Group or Board, a User with `Post` or `Manage` answers once, and that answer creates no lasting rule for the action. An Allow runs the action once; an Always allow also covers later actions of that kind. The machine owner's first-use answer still sets that machine's policy.

## Answer in the Chat

Run `neha chat send` as usual. When the run waits, a terminal shows the approval card: the action's tool, a summary, why the Bot asks, the cautions the Space records, and, for an Approval rule that offers it, what Always allow covers. A changing `shell`, `write_file`, or `run_skill_script` action says that it cannot be undone. An action the Space cannot judge shows no caution at all. An ambiguous form gives the reason `a form no rule can judge`, not an Approval rule you set. The summary escapes control characters, and one longer than 4096 bytes says how many bytes it left out. Answer with:

```text
[a]llow / [A]lways allow / [d]eny / [q]uit
```

When a Local Computer asks for its first use, its owner can choose `A` (Always allow), which sets that machine's policy to Run directly. Anyone else gets Allow once and Deny only. In a shared Group or Board, an Allow covers one action; only the machine owner's first-use answer sets that machine's policy. `q` leaves the run waiting, and the command prints the run and approval ids.

Without a terminal, the command prints the ids and stops instead of waiting:

```text
run <run-id> is waiting for approval <approval-id>; answer with `neha approval allow <approval-id>`
```

## Answer from another command

List the approvals that wait for you:

```bash
neha approval list
```

Each line gives one approval's id, run, Bot, tool, reason, and summary, and `neha run show <run>` shows the run behind one. Several approvals can wait at once, so the Bot and the run name the one you mean; put that approval's id in the shell:

```bash
APPROVAL_ID="<the approval you mean>"
neha approval show "$APPROVAL_ID"
```

`neha approval show <approval-id>` prints where the action sits, the directory its run works in when the run named one, and its full arguments. The directory its run works in is read exactly as the run recorded it, so a name that ends in a space keeps it and a relative path is matched against that same directory. `neha approval allow <approval-id> --always` also makes the action's kind a lasting Allow rule. A Local Computer's first-use card is different: the owner's lasting answer sets that machine's policy to Run directly, while a non-owner can only allow it once. In a shared Group or Board, `--always` is refused except on a first-use card answered by the machine owner; the owner of a single-owner private Group or standalone, unarchived Board may use it for any card.

Answer it one way or the other, never both:

```bash
neha approval allow "$APPROVAL_ID"
```

```bash
neha approval deny "$APPROVAL_ID"
```

A Deny rejects that one action; the run continues. The Bot receives a result that says the action was denied and must not retry it, so it may take another approach or explain. A second call in the same Run that repeats the denied action is refused without showing another card.

## Answer in a Group

A Group Approval appears in the Group where the request was made. Every member sees it; any User with Post or Manage can answer, and a Read-only User cannot.

A User who can answer sees the action, a redacted summary, and the cautions the Space records. A sensitive value never appears.

Other members see a read-only card with the Bot, tool, cautions, and the User the Approval waits for. They see no action arguments, command summary, directory, or working directory, and they get no answer controls.

In a single-owner private Group or standalone, unarchived Board, the owner answers with the Chat choices, so `neha approval allow <approval-id> --always` records a lasting rule. In any other Group or Board, an Allow covers one action and `--always` is refused, except on a first-use card answered by the machine owner, which sets that machine's policy; give a lasting Approval rule in your own Chat instead. A Deny rejects that one action too, and the Run continues. [Chat in a Group](groups.md#approvals-in-a-group) covers the Group stream.

## What an Always allow covers

An Always allow covers the same tool and one of these:

- every safe shell command whose first words match the approved command prefix at a word boundary: a rule for `git status` covers `git status --short` and `git status 2>&1 | tail -n 20`, never `git statusx`, `git status; other`, `git status && other`, substitutions, redirections, or a pipeline that is not read-only;
- every path at or below the approved action's directory;
- the same skill and script for a `run_skill_script` action;
- one SSH Computer, for a card raised there: the rule covers that Bot, the Acting User, and that Computer only;
- every action of a tool with no command or path.

An Always allow derives its Approval rule from the action itself: a shell command gives a narrowed prefix (one word for most programs, two for `git`, `cargo`, `npm`, `pnpm`, `yarn`, `kubectl`, `gh`, and `docker`, and three for `docker compose` and `neha <family> <subcommand>`), a path gives its parent directory, a skill's script gives its skill and script, an MCP server's tool gives that server and the tool, and only a Computer action with neither gives a tool-only Approval rule. An interpreter, wrapper, or destructive program (`sh`, `python`, `node`, `rm`, `sudo`, `curl`, and their kind), an environment-variable prefix, a leading subcommand option such as `git -C`, a compound command, or a missing subcommand offers no lasting rule and runs once. On an SSH Computer the rule is also bound to that Computer.

An Approval triggered by an Approval rule offers no Always allow, and `--always` is refused, when the action cannot make a lasting Approval rule: a path with a `..` or all-whitespace component, a shell command whose head or form cannot be made into a safe prefix, or a file action with no usable path. An ambiguous form that can still make a lasting Approval rule offers Always allow, and that answer removes no Approval rule.

For a file at the working directory root, the covered directory is that root: relative paths are covered and absolute ones are not. When an Approval rule asks, the card names the scope: `shell commands starting with "printf"`, `files under "logs"`, `files in the working directory root`, or `all <tool> actions`. A Local Computer's first-use approval is not a command or path rule: the owner's lasting answer sets that machine's policy, and anyone else can only allow it once.

An Always allow on an SSH Computer covers only that Bot, the Acting User, and that Computer. A rule for another Computer never covers it, and a rule that names no Computer never covers it either. A rule for an MCP server's tool never covers it.

A path the Space cannot name matches no rule, so that card offers no Always allow. Such a path has a `..` component, or is relative with no recorded directory to resolve it.

## Lasting Approval rules

List, add, and remove lasting Approval rules. `neha approval rule list --all` lists the rules of every Bot you own, across Bots, MCP servers, and Computers, and `--bot <bot-id>` lists one Bot's rules. The commands that add a rule use the Bot's id in `BOT_ID`:

```bash
neha approval rule list --all
BOT_ID=$(neha bot list | awk '$2 == "Runner" {print $1; exit}')
neha approval rule add --bot "$BOT_ID" --effect ask --tool shell --command-prefix rm
neha approval rule add --bot "$BOT_ID" --effect allow --tool read_file --path-prefix /home/ada/docs
neha approval rule add --bot "$BOT_ID" --effect ask --tool write_file --path-prefix /home/ada/reports
neha approval rule add --bot "$BOT_ID" --effect ask --tool run_skill_script --skill weekly-report --script collect.sh
```

`neha approval rule add` prints the Approval rule it recorded as `Added rule <rule-id> …`, so the command that adds an Approval rule also names it. Remove an Approval rule by the id its own `rule add` printed, not by the first line of `rule list`, whose top row can belong to another Bot:

```bash
RULE_ID=$(neha approval rule add --bot "$BOT_ID" --effect allow --tool shell --command-prefix ls | awk '{print $3; exit}')
neha approval rule remove "$RULE_ID"
```

An Ask rule makes the Bot ask before that kind of action, and an Allow rule lets it proceed without asking. A `run_skill_script` Approval rule names a skill and a script instead of a prefix, so `--skill` and `--script` go with `--tool run_skill_script`. An Approval rule for an MCP server's tool names the server and the tool's original name, so `--server` goes with `--tool <tool>` and no prefix; without `--server`, an MCP tool's name matches every enabled server that offers that tool, and a name no enabled server that the acting User can reach lists is refused as unknown. `neha approval rule list` shows an Approval rule's server by name, and a script Approval rule's skill and script, so two servers that offer the same tool are told apart and a script Approval rule never reads as covering every script.

An Approval rule about a Computer action is recorded for a Bot on either Computer. On a Hosted Computer an Ask rule makes that action wait in the sandbox; a screen Ask rule names the screen tool. An Approval rule with a shared tool name is no screen Approval rule. An Approval rule about a Space-served call — a skill's script or an MCP server's tool — is recorded for a Bot on either Computer, because the Space asks for those calls whatever the Computer.

When both match, the more specific Approval rule wins: an Approval rule with a command or path prefix beats one with only the tool, a longer prefix beats a shorter one, and a skill and script beat both. If they are equally specific, the Ask rule wins.

Some forms a prefix cannot judge. A shell command with `;`, `&`, `|`, `$`, a backtick, a parenthesis, `<`, `>`, or a line break asks whenever the Bot and User have an Ask rule for shell: `echo hi; rm x` is never covered by an `rm` Ask rule. A file path with `..`, or an absolute/relative form unlike the Ask rule's prefix, asks whenever the Bot and User have an Ask rule for that tool: a `logs` Ask rule does not cover `../logs/x` or `/var/logs/x`. An Ask rule names the form's tool; an Allow rule alone never makes the action ask. With no Ask rule for the tool, the action runs. An approval raised by this protection reports `ambiguous` true and names no Approval rule: `neha approval show` shows none, and its Always allow removes no Approval rule.

`neha approval rule add` trims and normalizes a path prefix once, and the Space stores that form; matching does not trim the stored prefix again. A raw action path is trimmed once, then compared after collapsing repeated `/` and removing `.` components, while keeping the absolute or relative form. So `./logs/x`, `logs//x`, and `logs/./x` match a `logs` Approval rule; `.` matches `./a.txt` but no absolute path. A `..` component is not removed and still follows the fail-closed behavior above.

A path made only of whitespace is ambiguous when the tool has an Approval rule. A directory name that ends with a space is a scope of its own: `logs` and `logs ` differ.

### A wide Ask rule and an Always allow

Create an Ask rule for every shell command:

```bash
neha approval rule add --bot "$BOT_ID" --effect ask --tool shell
```

Before the Bot runs `printf 'hello'`, the approval asks. Choose Always allow: Neha adds an Allow rule for `shell` with the command's first word, `printf`. The Ask rule has no prefix, so the new Allow rule does not cover it: other shell commands still ask, and `printf` commands no longer ask because the longer prefix wins.

### A narrow Ask rule and an Always allow

Instead, make the Ask rule name only `printf` commands:

```bash
neha approval rule add --bot "$BOT_ID" --effect ask --tool shell --command-prefix printf
```

Choose Always allow on that approval: the new Allow rule has the same `printf` prefix. It covers the Ask rule, so Neha removes the Ask rule, and `printf` commands no longer ask.

The same holds for a skill's script: an Ask rule on the pair makes each run ask, and Always allow on that card writes an Allow rule for the pair and removes the Ask rule it covers. A server's tool works the same way: an Ask rule on its server and tool makes each call ask, and Always allow writes the matching Allow rule.

## While a run waits

A waiting approval holds neither its Thread lane nor a concurrency slot for the Bot: Runs queued in the same Chat or Thread and Runs in sibling Threads or other conversations go on while it waits, up to the Bot's concurrency limit. A Message sent to the Chat queues a new Run without stopping the waiting run or ending its approval.

A Message that answers an open Question settles that Question instead, and the same run continues.

The waiting run resumes after its last recorded action when allowed, and no action runs twice. A Space restart continues a working run from its record: completed steps replay, and an action that started before the stop is checked rather than run again.

## If nobody answers

Requests from a run a User's Message started have no time limit. Requests from a run no User started expire after 30 minutes by default. The Space's Operator sets the period in the Space's configuration.

```toml
[limits]
unattended_expiry = "30m"
```

The value is a duration string from 1 minute to 30 days, such as `90m`, `2h`, or `1 day`.

| Request | What expiry does | What the Bot receives |
| --- | --- | --- |
| Approval | Does not run the action | `expired` |
| Question | Writes no answer Message | `expired` |
| Credential request | Saves no value | `expired` |

After any of these, the run continues and the Bot says what expired. A Deny rejects one action and the run continues too.

## Answer a Question

A Bot can ask a Question while it works. The Bot sends a Message with a Question Card that shows the question, any supporting text, and optional choices. A Question can offer one choice, several choices, or a short form of 2 to 4 fields.

In a Chat, a single-choice Question with nothing chosen yet answers on the option you select: each choice shows a right arrow and posts at once, with no **Send** in between. To combine a choice with a note or write your own answer inside the Card, choose **Add a note** first (or press a letter key to preview a choice), then pick an option and choose **Send**.

In a Group or a Board, selecting an option previews your choice and **Send** posts it. Select an option again to clear it, or choose another; choose **Add a note** to include more detail, or **Write answer** to reply in your own words without selecting an option. If the Bot offers no choices, the text field is already open.

When a Question accepts several choices, its options are checkboxes: check any you want, and add a note or your own words if you like. **Send** becomes available once at least one choice or some text is filled in; the sent answer keeps a readable summary of what you chose and wrote.

A short-form Question asks 2 to 4 fields in one column. A field can be a single choice, several choices, a short text answer, or a yes-or-no choice with its own two labels. No field is marked required: fill in or choose any one field, or add a note, and **Send** becomes available. Fields you leave empty are left out of the answer and its summary, and **Skip** stays available.

Choose **Send** to post your answer as a Message. The Card keeps the question and your answer in place. Choose **Skip** to continue without sending a Message.

In a Group Thread, a Question you can answer appears in a card raised at the foot of the Thread instead of the ordinary reply composer. Select its title to fold the card while reading; the chosen option and typed answer stay with it. A Question with options opens its answer field too, so you can write an alternative or add a note in the same card. The card shows the full Question and its supporting detail, and its controls stay reachable when the Thread is short. Skipping asks for confirmation before the Run continues without an answer.

While a Question waits for another member, or its answer controls have not arrived yet, the Thread shows that wait in place of its composer and offers **Try again** when the reader can post.

In a Chat, only the User the Bot acts for can answer. In a Group, members with `Post` can answer. Other members see whom the Card waits for.

Sending a new Message in that Chat or the same Group Thread also answers the open Question. The same run continues; no new run starts.

After an answer or Skip, the run continues. An unattended Question can expire, and the run continues without an answer.

### Answer from the CLI

List the Questions that wait for you, or narrow the list to one Chat or Group:

```bash
neha question list
neha question list --chat "$CHAT_ID"
neha question list --group "$GROUP_ID"
```

Each row identifies the Question and its run. It names the Bot and shows the Question text with numbered options; a multiple-choice Question adds `[multi-select]`, and a short-form Question lists its fields with their numbered choices, yes/no labels, or text hint. An expiry adds the remaining minutes. Use `neha question show <question-id>` to read the supporting text, the `multi-select` marker, each field and its options, yes/no labels, or placeholder, and the Question's state.

Answer with text, an option, or both:

```bash
neha question answer "$QUESTION_ID" "Use staging"
neha question answer "$QUESTION_ID" --option 1
neha question answer "$QUESTION_ID" --option 1 "Only this account"
neha question answer "$QUESTION_ID" "EU and US"
```

Option numbers start at one. With both an option and text, the answer carries the option's text followed by your text on a new line, as the browser Card does. `--option` picks one option of a single-choice Question. A multiple-choice Question or a short form answers with text alone: pass your natural-language reply as the argument (or a note, for a multiple-choice Question), and the Space records that text as your answer. Passing `--option` to a multiple-choice Question or a short form is refused with a hint to use text. Use `neha question skip <question-id>` to continue without an answer Message.

WeChat and Telegram show a plain-text version of the same Cards, with the choice or field numbering, the `可多选` / `multi-select` hint, and `/skip`; [Chat channels](channels.md#answer-a-waiting-request) covers how to reply there.

At a terminal, `neha chat send` prints the waiting Question and these commands. Without a terminal, it prints the run and Question ids and exits while the run waits.

## Choose how often Bots ask

Settings → Approvals offers three approval modes ordered from most prompts to fewest. **Standard** is the behavior this guide describes: sandbox, read-only, and allowed Local actions run, and external writes and risky actions ask. On your own clean Automations, a Local Computer set to Run directly, or an Ask once Bot you already approved, runs its routine actions silently under Standard too; otherwise an Allow rule or narrowed card decides, and an explicit Ask rule or hard boundary still asks. **Auto review** has a review Model judge routine writes and the changes that follow external content, asking you only when it is unsure, as [Auto review](#auto-review) describes. A clean Automation on a Local Computer set to Run directly, or an Ask once Bot you already approved, runs silently under Auto review too; an externally tainted one is reviewed and its reviewer failure asks you. For unattended work that still needs semantic judgment, use Auto review: a clean Schedule on a Local Computer kept at Ask every time, or at Ask once for a Bot you have not approved yet, runs its read-only checks directly and sends each change to the review Model against the Schedule prompt. **Minimal prompts** runs routine actions without asking for you in your watched solo work — your Chat, a single-owner Group, or a standalone, unarchived Board, including Subagents, Board Tasks, and background process wakes in your solo containers on your own Hosted or Local Computers there — the first use of a paired Local Computer, a routine command or write on any Local Computer whatever the Run read, an MCP write you have not allowed, a Local skill's first script run, and a routine Automation or Space management write. On your own clean Automations it runs routine Local actions silently under any Local Computer policy; an Automation's first MCP write, a management write, and an Automation create or update after external content still ask. It asks no review Model about what it skips.

Minimal prompts never skips an Ask rule you set, an outgoing draft such as a mail send, a saved-secret fill, an SSH Computer kept at Ask every time, an Automation create or update after external content, or a hard boundary. In a shared Group or Board, for another User's Run, or in an unattended Run outside the owner's own clean Automation (including SSH or Watcher wakes), it skips nothing: the first use of a Local Computer, the first MCP write, and a Local change keep their cards. On your own clean Automation, Minimal prompts runs a Local Computer's routine actions silently under any machine policy; an externally tainted Automation loses its scheduled trust and keeps its card. Deleting a Bot, changing an existing Bot's instructions, changing Group permissions, and adding or removing another person to a Group, and adding a Computer or removing a Bot's access to a Computer still ask; creating a Bot on, granting, or moving a Bot to a Local Computer set to Run directly keeps its one confirmation card. A Run nobody started always asks before it manages the Space.

The choice belongs to you and applies to every client. Record it from a terminal instead:

```bash
neha preference approval-mode never-ask
neha preference show
```

## Manage approvals

Open **Settings → Approvals**. The page has up to four blocks, top to bottom: **Approval mode**, **My computers**, **Custom preferences**, and **Saved permissions**. The My computers block appears when you own a paired Local or SSH Computer.

The **Approval mode** block holds the mode selector, **Payment confirmation**, and, under Auto review, **Review model**. The mode selector offers **Standard**, **Auto review**, and **Minimal prompts**; [Choose how often Bots ask](#choose-how-often-bots-ask) covers each choice.

**Payment confirmation** decides whether the Bot asks you before paying, ordering, or transferring money. **Ask every time** (the default) tells it to ask first, whatever the approval mode is. **Follow approval mode** lets those actions follow the approval rules, so they may still ask; switching to Follow asks you to confirm first.

Under Auto review, **Review model** shows the current Model. A Space-wide choice reads **Shared by all members.**; the automatic default reads **Currently using {name}.**; another source reads **Current: {name} · Deployment config** or **Current: {name} · your personal model**. It warns when no usable review Model resolves. Choose **Default model** to follow the automatic order. A Space Admin or Owner changes it; another Member reads it. [Auto review](#auto-review) covers the resolution order.

**Custom preferences** holds two groups. **Ask first** exceptions tell a Bot to confirm with you before matching actions — including clicking through a payment or ordering in a browser or desktop app — in every mode, and they outrank your original request. **Never ask** exceptions only relax routine **Auto review**; outside Auto review they stay saved but are **Paused**, and the group says they take effect after you switch back to Auto review. Neither kind crosses a hard boundary such as a saved-secret fill or a Bot that deletes itself. Add an exception inline, or remove one with its remove button; a removal asks you to confirm, and a saved exception cannot be edited or switched off. Each exception has at most 200 characters, and you can keep up to 20. Exceptions take effect from the Bot's next Run.

**Saved permissions** opens a subpage for lasting tool rules and shows how many rules are set. The page lists every saved rule when you have any, with its effect, what it covers, the Bot, and, for a Computer rule, the Computer; it includes rules for screen, application, MCP, and skill actions and rules saved by **Always allow** on a card. A saved rule cannot be edited; remove it and add another, and a removal asks you to confirm. **Add rule** chooses a Bot you own, a paired Local or SSH Computer that is its Home Computer or a granted one, the action (**Read files**, **Write files**, **List files**, or **Run commands**), an optional path or command prefix, and the **Handling** (**Ask first** or **Allow**). A Hosted Computer is not a rule target, and a Bot with no paired Local or SSH Computer says to pair one first. A rule with no prefix covers every path or command, and choosing Allow for that scope asks you to confirm it. A duplicate shows **This rule already exists.** and cannot be saved. A saved rule warns when its Computer is removed, not paired, or no longer granted, and when an SSH rule names no Computer. The form creates only the four built-in actions; the other saved rules come from a card or the CLI. [Lasting Approval rules](#lasting-approval-rules) covers the CLI commands that write the same rules.

**My computers** lists your paired Local and SSH Computers, including offline ones. Only you can change their execution policy. A Local Computer offers **Ask every time**, **Ask once**, and **Run directly**; an SSH Computer offers **Ask every time** and **Run directly**. Under Minimal prompts, the block also notes that routine actions in your Chats and clean schedules skip the confirmation of a Local Computer that is not set to Run directly. Choose the Computer's name or the more (**…**) button to open its page in **Settings → Computers**, which also holds its working directory and the Bots that can use it; the same policy is there. Changing an SSH Computer's host, port, user, or host key resets it to **Ask every time**. A change saves in place, and a failed change rolls back to the recorded value. [Computers](computer.md#the-execution-policy) covers each policy.

The Bot settings page's **Approval rules** tab shows that Bot's rules read-only with delete, and **Manage in Approvals** opens this page. [Lasting Approval rules](#lasting-approval-rules) covers the advanced deterministic rules.

An Approval card in the browser offers **Approval settings** when you can open the section. The link goes to Settings → Approvals without interrupting the waiting Run.

## Auto review

Auto review works with any usable Model the Space can reach; it needs no `config.toml` entry. The Space resolves the review Model for each Run in this order:

1. the Space's review Model, chosen by an Admin or Owner in **Settings → Approvals** with Auto review selected, or with `neha space review-model set <model-id>`;
2. `approvals.review_model` in the Space's `config.toml`;
3. the Space's or deployment's default Model;
4. the acting User's own Personal Model, for that User's own Runs only.

A paused or disabled Provider or Model, a Model that cannot call tools, and another User's Personal Model are skipped at every step. A Space review Model must be a Space or deployment Model; the Space's recorded choice cannot name a Personal Model.

An Admin or Owner sets the Space's review Model in **Settings → Approvals** with Auto review selected, or with `neha space review-model set <model-id>`; `neha space review-model clear` clears the choice and follows the order above. Bare `neha space review-model` prints the recorded choice and the effective review Model with its source: `space`, `config`, `default`, or `personal`, and so does `neha space settings`.

A Space Operator can still name a fallback review Model in `config.toml`:

```toml
[approvals]
review_model = "gpt-5-mini"
review_timeout = "20s"
```

`review_model` is a Model identifier or a Provider's Model name. `review_timeout` is a whole number of seconds from 1 through 60, and it defaults to 20. An unknown key, an empty Model name, or an out-of-range timeout refuses the start. Restart the Space after a change. An absent or unusable `review_model` falls through to the later choices. [Deploying a Space](deploying.md#auto-review) covers the keys.

An Automation Run reviews with its Automation prompt as the User's request, and a Subagent it spawns reviews with that same prompt. Settings shows a quiet note when Auto review is selected but no review Model is available, `neha preference show` says the same, and a card raised after that fallback says the review Model was unavailable and it has switched to human confirmation.

You choose Auto review in **Settings → Approvals** or with `neha preference approval-mode auto`. The review judges two kinds of routine decision. Where Standard would raise a card — an MCP write you have not allowed for good, a Space management write in a Run you did not start or one that read external content, an Automation created or changed after external content, and an execution or write under Ask every time that no Allow rule covers — a timeout, a Provider error, or a malformed answer keeps the card. Where Standard would run the action — a command, write, script, or application action that changes an allowed Local Computer after the Run read external content, and a memory write after external content — the review adds a card only when it asks, and a missing Model, a timeout, or an error runs the action as Standard would. When the review allows it, the action runs and no card is written. When the review asks, the card appears with the reviewer's one-sentence reason and offers only Allow once and Deny.

A read-only tool from a server the Run already reached through a successful call is not reviewed again; a failed or timed-out call leaves the server untrusted, so its next read-only call is reviewed again. The first call to a new server during a tainted Run is reviewed once, and a review that cannot run lets the call through.

Auto review never allows a hard boundary: the first use of a Local Computer, an action that runs or writes on an SSH Computer kept at Ask every time, an outgoing draft such as a mail send, a saved-secret fill, a Local change for anyone but the machine's owner, in a shared Group or Board, or in an unattended Run outside the owner's own clean Automation, deleting a Bot, changing an existing Bot's instructions, changing a Group grant, adding or removing a human in a Group, adding a Computer, creating a Bot on, granting or moving a Bot onto a Local Computer set to Run directly, removing a Bot's access to a Computer, installing an official Plugin, installing a remote MCP address for the Space, binding a Plugin with an MCP server or a Skill with a script, and changing an existing Bot's Plugins or Skills. Those always wait for you. A grant or move onto a Computer that still asks never goes to Auto review: it needs no card in a clean attended Chat of your own and waits for you elsewhere. In a clean, attended Chat, a new Bot's first instructions are part of its creation and are not a later instruction change; anywhere else, a `space_create_bot` that carries them waits for you too.

When the Run carries external taint and the reviewed action can change state or reach another party, the review request also carries a bounded list of **outside-only targets**: recipients, sites, payees, or accounts the action names that appear in content the Run read outside its Computer and nowhere in your own request (or the Automation prompt); confirmed Steer Messages and answered Questions count as your own words too. Only those extracted strings are sent, each fenced as untrusted data; the outside content itself never is, and a request with no such target is unchanged. The list is a deterministic auxiliary signal, not a semantic proof: comparison folds case and whitespace but does not apply NFKC normalization or a public-suffix list, and it inspects only a bounded newest-first window of finished external Action outputs, so a variant or old target can be missed. By default it is a strong signal for the review Model rather than a hard gate: the reviewer still decides, and the hard boundaries above still wait for you.

When no review Model resolves, or its Provider key is missing, Auto review behaves as Standard and never refuses a Run because its reviewer is missing; the next human card notes that review was unavailable and asks for confirmation.

### Tainted Runs

A Run is externally tainted once it reads content from outside your own Computers: a Space MCP tool's answer, an open-web browser read, a Library Page, a script that declares `externalRead`, an action or file on an SSH Computer, a Watcher wake, or a tainted Subagent's delivery or detail read. Actions on your own Hosted and Local Computers in the Space never taint each other, so a Run that worked on the Bot's Home Computer and then on a granted Local Computer is not externally tainted, and a clean background process wake on your own Hosted or Local Computer in a solo conversation starts without external taint and carries your watched (or scheduled) trust. Because a Space is a trusted circle of Members, reading a Member's Message, Group or Board history, or Canvas does not taint the Run either. The Run's own commands, file reads, screen reads, and Computer MCP answers on a Hosted or Local Computer stay internal: they never raise a Local card, and they only still matter for a first call to a new Space MCP server and for Subagent inheritance. The record rebuilds both levels after a Space restart; a solo watched background process wake keeps your watched trust (so it never raises a hard Local card under Standard or Minimal prompts), while still carrying external taint across tainted background starts or writes for `web_fetch` anti-exfiltration, Automation gates, and Auto review. A Watcher-triggered wake, a tainted Schedule wake, or any wake outside a solo owner container stays unattended.

An Automation a Run creates or changes after it read external content never runs silently under Standard, Auto review, or Minimal prompts. Standard asks you. Auto review lets the review Model judge it, and a review that cannot run keeps the Review card. Minimal prompts never skips it, even in your watched solo work. A Run that read only your own Computer's files creates or changes an Automation without a card.

A Run that read external content follows the same rule for a routine Space management write. Standard asks you. Auto review hands the write to the review Model: an allow runs it and any other answer keeps the card. Minimal prompts runs a routine write without asking in your attended Chat and asks elsewhere. Deleting a Bot or Board, changing a Group or Board grant, adding a Computer, creating a Bot on a Local Computer set to Run directly, and adding or removing a person always ask. Granting a Bot access to a Computer, removing that access, and moving a Bot's Home Computer always ask too, whatever the Computer's policy. Changing any Bot's instructions always asks, including a new Bot's first ones, whether `space_create_bot` carries them or `space_update_bot` sets them in that Run. Installing an official Plugin, binding a Plugin with an MCP server or a Skill with a script, and changing an existing Bot's Plugins or Skills always ask too. Auto review never takes any of these; they wait for you. A card raised only because the Run is tainted offers no Always allow, so one review never becomes standing consent.

External content adds no card to an owner-watched Local Computer's routine work. A command, write, script, or application action that changes a Local Computer follows that machine's policy under Standard and Minimal prompts, whatever the Run read, while an externally tainted Automation loses its scheduled trust and keeps its card; reading the machine's own shell, files, or screen was never external content. Under Auto review a review Model checks such a change after external content, skipping reads and proven read-only shell pipelines, and asks you only when it is unsure. When no review Model resolves or the review times out, the action runs as Standard would. When the review asks, the card carries the reviewer's sentence, offers only Allow once and Deny, and one review never becomes standing consent.

A memory write after external content is reviewed only under Auto review, and a review that cannot run writes it anyway. Standard and Minimal prompts write it without a card.

An MCP write you have not allowed follows the mode: Standard asks the first time, Minimal prompts runs it in your watched solo work (1:1 Chat, single-owner Group, or standalone, unarchived Board), and Auto review lets the review Model judge it, keeping the card when the review cannot run. Under Auto review a Run that read external content gets one more check: its first read-only call to a new server is reviewed once, and a review that cannot run lets the call through. A Computer MCP call follows the machine's own rules: an answer from a Hosted or Local Computer is not external content, an SSH Computer's answer is, and a non-read-only call on a Local Computer after external content is reviewed only under Auto review, exactly as the same shell or file action. Computer MCP is never offered or approved in a shared Group or Board. Under Ask every time, a read-only Computer MCP call runs without a card and a write offers Always allow; a first-use card or an explicit Ask rule still waits for you.

In a shared Group or Board, for anyone but the machine's owner, or in an unattended Run, Minimal prompts keeps the cards above, and no reviewer runs in its place.

A review that does not allow a durable write raises a Review card. Allow runs that one write; Deny records the refusal as its result and the Run continues.

The reviewer sees only text authored by the Acting User — the original request, Steer Messages, verified Question answers, a solo Board Task's verified origin Message, or an Automation prompt — plus, for an owner solo background process wake on your own Hosted or Local Computer, a separate fenced context section with the process's start-time metadata (its label, command summary, and working directory, never its terminal output or user authorization), the Bot's name and role, the action's tool, server, and arguments, and when applicable the outside-only target list described above. Credential-like values in the arguments are masked — an authorization header or bearer token, a URL's embedded user and password, a private-key block, and a high-confidence API-key prefix — and Vault secrets are removed; a target that masking would rewrite is dropped, so a credential never reaches the reviewer as a target; the arguments keep their beginning, end, and URLs when they are long. Your Message sits inside a fence longer than any run of `<` or `>` it contains, so its text cannot end the untrusted region early; the target list gets its own fence longer than any angle run it contains. The reviewer never sees a tool result, a file, a webpage, or another person's Message.

Reviewing needs a Model call, so it adds latency to the calls it judges. A Run that reads no external content, or only reads and runs proven read-only pipelines afterwards, makes no review call for its Local work.

## See everything that waits

One command lists the hard waits that need your answer across the Space, in Chats and in Groups:

```bash
neha attention
```

Each row names the request id, its kind (`approval`, `question`, `credential`, or `control_request`), the Bot, the Chat or Group, the waiting Run, and a one-line summary. Rows are oldest first. A request with an unattended expiry also shows the remaining minutes.

`neha attention --json` prints the same items with each item's full payload (the Approval card, Question, credential request, or screen wait), plus the `summons` and `task_requests` lists and the `waiting_requests` count. Summons and blocked or failed Task requests count in the waiting number shown in the window title and the desktop badge, and the JSON reports them; the browser's **Waiting and progress** sheet and roster rows list only the four hard-wait kinds, and the plain `neha attention` list shows only those rows. The notice for a summon or Task request opens the Chat, Group, Board, Thread, or Message where it waits. [Notifications](notifications.md#what-sends-one) covers the waiting number and notices.

Only what you may answer appears: your own Chat requests, a Group Approval or Question when you have `Post`, and your own Credential and Control requests in every Conversation. A Space management Approval (such as changing a Group grant or adding a person) is the exception: only the acting User or the Bot's owner answers it. A Group member's Credential request is never shown to anyone else. Losing access to the Conversation or its Bot removes its items. Losing `Post` removes an ordinary Group Approval or Question; a Space management Approval keeps its acting-User-or-owner rule.

The list is derived from the record's live state and records nothing. Answering, skipping, an expiry, or a stopped Run removes its row from the next read.

## Limits

- A saved credential fill is a hard boundary and always asks; **Payment confirmation** covers paying, ordering, and transfers only.
- Cancelling an approval and undoing a decision are not available.
- The Bot's settings page shows Approval rules to the owner, not the Approvals that wait for an answer; answer those in the Chat.
