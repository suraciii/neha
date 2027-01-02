# Neha

This file states Neha's domain: the subdomains the problem divides into, the bounded contexts that solve them, and the language they share. [specs/VISION.md](specs/VISION.md) states why the product exists; the specifications state what each context does.

## Domain

A subdomain is one class of problem: the same actor wanting the same outcome, failing the same way without it. A bounded context owns one model and one language and solves one subdomain; it takes the subdomain's name unless its aggregate already has one, as Space / Record does. Subdomains are core when they are why a User chooses Neha, supporting when the core cannot stand without them, and generic when any mature solution would do.

| Subdomain | Kind | Problem | Context and what it owns |
| --- | --- | --- | --- |
| Bot | Core | Handing work to an intimate teammate that remembers how you work, keeps working while you are away, and drives specialist tools on your behalf | Bot: Bot (Bot Conversation, Approval rule, Approval exception, Memory entry, the Bot's own Skills, Automation), Run (Step, Action), Plan, Approval |
| Computer | Core | Letting a Bot act on a machine its owner controls—running commands, software, long-running processes, and specialist tools—under the owner's permission | Computer: Computer (Working directory, credential, Local and SSH execution policy, Computer MCP servers), Screen |
| Messaging | Core | Getting words, Files, and Cards to the other side, and seeing what happened while away | Messaging: Chat, Group, Message (File, Card), Notification |
| Board | Core | Organizing a multi-track or long-horizon undertaking in one solo or shared place, opened only when conversation is not enough | Board: Board (Grants, Canvas, Tasks, Library, archive state, claimants), Task (state, active run, dependencies), Handoff; the Board context schedules every Task, including Tasks on Group Threads |
| Space | Supporting | The product is the User's, runs where they choose, forms a trusted circle among its Members, and keeps its Record | Space / Record: Space, Record (durable state and Event stream), File bytes |
| Identity | Supporting | Who may enter a Deployment and what they may do in each Space | Identity: Account (Authenticator), Account invitation, Space invitation, Session, Membership, Local ticket, Pairing code |
| Library | Supporting | Keeping and reading reference Files and produced Pages for a Bot or Board | Library: Page (versions); a Bot's Library and a Board's Library list Pages and Space-held Files |
| Vault | Supporting | Letting a Bot use a credential without seeing it | Vault: Vault entry; MCP server credentials are held the same way |
| Plugin | Supporting | Adding MCP tools and Skills to Bots, and distributing them | Plugin: Plugin, the Space's Skills, MCP server |
| Model access | Generic | Choosing what a Bot thinks with | Model access: Provider (Personal, Space, Deployment), Model |
| Billing | Supporting | Metering what a Space and its Members consume, and settling who pays | Billing: Model and Compute usage ledgers, Compute session, Credit, Space Member quota, Hourly rate |
| Client, CLI | Generic | Reaching Spaces and Deployments from anywhere | Delivery layer, not a context: no aggregates; conforms to the Command surface |

A Grant is not one context's aggregate: each resource owns the Grants over it, and Identity supplies the Accounts and roles they name.

### Relationships

Each row reads from the downstream context to the one it depends on. Every cross-context relationship is unidirectional; where two contexts work together on one User flow, an application-layer coordinator (`Dispatch`, the commit-time Board policy reactor, or Screen coordination) owns the orchestration instead of a mutual partnership.

| Downstream | Upstream | Relationship |
| --- | --- | --- |
| Every context | Space / Record | Depends on it for the Record |
| Client and CLI | Space / Record | Reach it through the Command surface; File bytes travel over HTTP, a Bot's loop runs in-process inside the Space, and a Computer uses its own channel |
| Bot | Computer | Depends: a Bot runs its Computer Actions and Watchers on its Home Computer or a granted Local or SSH Computer, and calls the Computer MCP servers configured there; Computer does not depend on Bot |
| Bot | Messaging | Depends: a Run reads a Chat or Group stream and writes replies and Cards; Messaging owns Chats, Groups, and Messages without depending on Bot (User sends enter Bot Runs through Dispatch) |
| Bot | Model access | Depends: a Bot chooses a Model |
| Bot | Billing | Depends: a Run's Model usage and its Computer's Hosted Compute settle there |
| Bot | Vault | Depends: asks for and uses Vault entries, and reuses one the User grants for a Run |
| Bot | Plugin | Depends: enabled Plugins provide MCP servers and Skills |
| Library | Bot, Space / Record, Messaging, Board | Depends: the author, the bytes, the Page Card in a Message, and Board access for a Board's Library |
| Computer | Identity | Depends: a Local Computer pairs with a local ticket or a pairing code |
| Computer | Billing | Depends: a worker-backed Hosted Computer opens a Compute session, and Billing stops one that may not run |
| Messaging | Space / Record | Depends: Record and File bytes |
| Board | Messaging, Bot | Depends: Board reuses Group's Thread, Grant, and Canvas primitives for standalone Boards and promoted Group Roots, schedules ready Tasks, and derives Task lifecycle transitions from Run Events at commit time; neither Bot nor Computer depends on Board (Space management reaches Boards through the application layer) |
| Vault | Space / Record, Identity | Depends: storage and the master key; the owner's Account |
| Model access | Space / Record, Control Plane | Depends: the Space holds Space and Personal Providers; the Control Plane holds Deployment Providers and published Model prices |
| Model access | Billing | Depends: a Model call records its Usage and settles its charge there |
| Billing | Space / Record, Control Plane | Depends: the Space holds the Model and Compute ledgers and Member quotas; the Control Plane holds Account Credit balances and the Deployment ledgers |
| Plugin | Space / Record, Vault | Depends: Plugin installation writes to the Record; MCP credentials live in the Vault |
| Plugin | Messaging | Depends: an MCP tool stages an `app` Card on a Message and receives `app_context` from the next Message through the application layer; Messaging carries `app` Cards and `app_context` as opaque payloads without depending on Plugin |
| Client, CLI | Identity | Holds a User's Session; a Bot's shell holds a Run token |
| Client | Messaging | Depends: the Chat view |
| Client | Plugin | Depends: the Plugins view reads Plugins, MCP servers, and Skills |
| Client, CLI | Billing | Depends: usage views read the ledgers, the rate, and the balance |

A Computer never depends on Model access: the Model a Bot uses belongs to the Bot and its Space, while Billing prices the Computer's runtime without naming a Model.

### Shared kernel

Each domain type in the `neha` crate has one owning context and is used by the others: event, record, and surface belong to Space / Record; file to Messaging, which owns a File in a Chat, Group, or Board, while Space / Record stores its bytes and Library shows the delivered ones; folder to Computer for the Working directory write paths; memory to Bot; vault to Vault; role to Identity; usage to Billing. A term in the Language section is shared when several contexts use it; a term one context uses alone lives in that context's specification.

## Language

Real operations own the unqualified vocabulary: Watch and Take control name what the interface offers. A modeled convention carries a distinguishing qualifier and does not occupy an unqualified term of a real operation: Approval rule and Default Computer name what the model introduces.

A term enters this file when a specification needs it. Each entry is one paragraph: the term in bold, a colon, the definition, then an `_Avoid_:` line naming the words it replaces.

A word that names many things is qualified: a token, a credential, a session, a ticket, and a channel say what they belong to, as in session token or Computer channel. Owner is lowercase when it means the User who owns a thing; Space Owner is the role.

**User**:
A human actor who owns Bots and Computers and grants authority. An OS account is never a User.
_Avoid_: person, principal

**Deployment**:
One Control Plane and one or more Spaces, run either locally on a User's machine or hosted on a server. A single-Space Deployment is the one-Space case of the same model, and its Space has address `default`.
_Avoid_: installation, instance, site

**Control Plane**:
The authority that owns a Deployment's Accounts, credentials, Sessions, invitations, admission policy, Space directory, Deployment Providers, Account credit balances, and Deployment usage ledger. Each Space owns its business data and delegates identity, Membership changes, and Deployment Model execution and debits to the Control Plane.
_Avoid_: host server, identity service, deployment root

**Console**:
The Control Plane's browser surface for every Account on a Hosted Deployment: its Spaces, received Space invitations, Account and security settings, Account Credits when hosted billing is active, and—for an Operator—Deployment administration.
_Avoid_: admin console, host app, host pages, deployment root, root view, account portal, space client (use Space view)

**Account**:
A User's sign-in identity in a Deployment's Control Plane. One Account signs in to every Space the User belongs to, and Hosted Deployments identify it by email while Local Deployments identify it by username.
_Avoid_: login, profile, credential

**External identity provider**:
An identity service a Deployment's Operator configures so a User signs in with an account it already holds. It belongs to the Deployment's Control Plane and never to a Space; see [Identity](specs/identity.md).
_Avoid_: social login, SSO provider, sign-in Plugin

**Username**:
The case-insensitive sign-in identifier of a Local Account. Its ASCII letters are folded for uniqueness, and it supplies the Account's initial display name by default.
_Avoid_: login, nickname, handle

**Membership**:
One Account's place in one Space: the display name, picture, and role it holds there. Every Space Membership maps that Account to the Space, and changing one Membership changes no other.
_Avoid_: Space Account, seat, participant

**Session**:
A signed-in client's hold on an Account, issued by the Control Plane as a Host Session. It is named by the client and admits each Space the Account belongs to; ending it ends that client's access everywhere. Every client and the CLI acts through one; a Bot's shell holds a Run token instead.
_Avoid_: login (as the term), connection (as the term)

**Space**:
What Users belong to and what holds what they share there: the Record, the Users, the Bots, and their memory. A Space is a private circle of trust among its Members. Every Space keeps its own Record, Files, keys, Bots, and address inside a Deployment.
_Avoid_: instance, workspace (as a Space), server, community, tenant, organization, delegated Space

**Space address**:
The immutable routing name of a Space. A single-Space Deployment uses `default`; a multi-Space Deployment uses a subdomain prefix, as in `<address>.<domain>`. A Space may change its name; its address stays.
_Avoid_: slug, handle, subdomain

**Local Space**:
The sole Space of a Local Deployment, started from the desktop app or with `neha serve`. Its Accounts use usernames, and another client reaches it only through an origin that computer exposes.
_Avoid_: built-in Space, desktop Space, local server

**Hosted Space**:
A Space in a Hosted Deployment on a server or cluster. Its Accounts use email, whether the Deployment hosts one Space or many. It runs as a Standalone single-host deployment or a Cluster deployment on Kubernetes.
_Avoid_: remote Space, cloud Space, hosted server

**Worker**:
The isolated process that runs one worker-backed Hosted Computer's operations inside a container, Pod, or microVM. It connects out to the Space and listens on no network port.
_Avoid_: sandbox, pod, container Computer, worker container (as the Worker), Hosted Computer worker, VM Computer

**Supervisor**:
The internal control process that creates, starts, stops, resets, and removes a Space's Workers. It publishes no public port.
_Avoid_: agent, orchestrator, daemon, manager (as the Supervisor), Worker Provider

**Record**:
The durable business state and ordered Event stream a Space keeps. The Space's durable state is authoritative, while committed Events drive real-time delivery and bounded catch-up. A File's bytes, a Vault's values, and a Computer's Working directory live outside it.
_Avoid_: database, state, storage

**Event**:
A committed change recorded in the Space's ordered Event stream: a kind belonging to the Kernel, its version, an author, and data. While retained, an Event does not change and a caller receives only the Events its Account may read; older Events may be pruned without affecting authoritative state.
_Avoid_: log line, record (as the unit)

**Command surface**:
The set of commands a Space accepts and the Events it sends. Every client and the CLI talk to the Space through it; a Bot's built-in loop runs in-process inside the Space.
_Avoid_: API, protocol (as the term), endpoint (as the term)

**Space Owner**:
The User who owns a Space: makes Admins, changes any other User's role, and transfers the Space. A Space has one Space Owner.
_Avoid_: owner (of a Space), creator, founder

**Admin**:
A User who administers a Space: invites Users, connects its Providers, manages Plugins, and changes its Settings. The Space Owner is an Admin, and a Space has any number of Admins.
_Avoid_: manager

**Member**:
A User who belongs to a Space without administering it: uses the Space, reads its Settings and Plugins, and owns their own Bots, Chats, and Computers.
_Avoid_: regular user, participant, non-admin

**Operator**:
The party that runs a Deployment: supplies its infrastructure and origin, configures its admission policy, disables or resumes Accounts and Spaces, manages Accounts and Space lifecycle, and administers Deployment Providers, published Models, and Account credit balances. A single-Space Deployment's Space Owner is its Operator, and ownership transfer transfers Operator; a multi-Space Deployment's Operator is separate from Space ownership. Only an Operator may reset another User's Authenticator, never their own.
_Avoid_: sysadmin, system administrator, deployment owner

**Space quota**:
How many Spaces one Account may own at once on a multi-Space deployment. Zero means the Account may only join Spaces it is invited to. Receiving a transferred Space does not consume a new Space.
_Avoid_: max Spaces, plan limit

**Grant**:
A lasting permission a User gives over something the User owns, to a Bot, to a User, to every Bot acting for a User, or to every User in the Space: to use a Bot, to use a Computer, to read a Page, or to use a Vault entry. The owner may revoke it. Each resource owns its Grants. An Approval rule decides whether the Actions it covers ask for an Approval; a Grant decides whether a Bot or a User may touch something.
_Avoid_: access (as the term), share (as the term)

**Account invitation**:
A one-time link an Operator makes on a multi-Space Deployment to admit one Account with a Space quota, or to raise an existing Account's Space quota. It never makes its holder an Operator.
_Avoid_: quota invitation, quota link, deployment invitation, invite, invite link, referral

**Space invitation**:
An invitation a Space Owner or Admin makes to admit one Account as a Member of that Space, held either by a link or, on a Hosted Deployment with email delivery or external sign-in, by a specific Account identifier. A link admits one Account by default, or up to a configured use limit including unlimited until expiry or revocation; a Local Deployment and a Hosted Deployment without email delivery or external sign-in offer links only. A direct invitation admits only the Account it names and appears in that Account's received invitations, which require a verified email address. Neither kind grants a Space quota or makes its recipient an Operator or Admin.
_Avoid_: invitation (unqualified), member invite, join link, invite, invite link, directed invitation, targeted invitation, referral

**Local ticket**:
The short-lived, one-use ticket that binds one User, one host-native Space, and one Space start, so a Local Computer sharing direct loopback and host configuration pairs without a code. The Space offers it only to a signed-in User's direct loopback request or as a file for the Space Owner, keeps only its digest, and grants ownership to the named User.
_Avoid_: pairing ticket (as the term)

**Pairing code**:
The eight-letter code a Local Computer prints to join a Space reached over its origin, whether on another machine or in a containerized deployment on the same machine. A signed-in User enters it in an app or browser to approve the machine and own the Computer. It admits one machine once, limits tries, and expires after fifteen minutes.
_Avoid_: device code (as the term)

**Authenticator**:
An app a User carries that shows a one-time code from a seed sealed with the Control Plane's key for the User's Account. A User who adds one enters the code after the password, and only an Operator can remove another User's Authenticator.
_Avoid_: TOTP, MFA, second factor, 2FA, one-time password

**Bot**:
Neha's own agent: a persistent identity with memory and a Computer that takes work and returns results. The vision calls it a teammate. A Bot keeps one Bot Conversation in each Chat and in each Thread it takes part in.
_Avoid_: teammate (as a term), agent (when meaning Neha's own), assistant

**Bot Conversation**:
The long conversation a Bot keeps in one Chat or Thread. A Bot has one Bot Conversation in each Chat and in each Thread it takes part in; N Bots in one Thread have N Bot Conversations. It holds that Bot's conversation there — its Messages, Steps, and Actions; the Acting Users of its Runs share that conversation and its context, while each Run still acts for one Acting User. A Run's end never ends it. A Bot Conversation is not a Bot, a Subagent, a Thread, a Task, or the Bot's Memory.
_Avoid_: Bot session, per-Thread session, chat session

**Space management**:
The capability of a User's single Primary Bot to inspect metadata and organize that User's Bots, Computers, Groups, and Boards, including cross-Board overviews, routing notes or Tasks to a readable Board, and reading the Member list. Under the Approval gate it extends to admitting new Members: a Space Owner's or Admin's Primary Bot may create a Space invitation that admits an Account as a Member only, by default once within seven days, and that may land the new Member on a Board or Group the inviting User manages; that invitation always asks once, never becomes a lasting Allow rule, and its link never enters the Bot's context or the Record, so the inviting User copies it from the Invitation Card or receives it once through a Chat channel. A step that needs the User's own hands, such as entering a credential, authorizing a Plugin, pairing a Computer, or changing account security, comes back as a Card that only opens the page or dialog and never submits anything. A Space's ultimate authority is never delegated to a Bot: deleting the Space, transferring it, making an Admin, changing another User's password or resetting their Authenticator, and reading another User's Chat or Vault entries stay with a User's own hands in an app, a browser, or the CLI, or with the Operator on the Control Plane, and the Primary Bot may only explain the rule or open the way. It belongs only to that one built-in Primary Bot. Its owner never changes it for another Bot, so Space management never moves. Sharing a Bot never shares Space management, a Subagent never has it, and a Skill adds none of this authority.
_Avoid_: admin Bot, chief Bot, autonomous Bot

**Primary Bot**:
The built-in Bot every User in a Space has exactly one of. The Space offers it with the name Neha when the User joins, before any Provider exists. Its owner may customize all of it: name, picture, description, instructions, Model and thinking level, Home Computer and Computer Grants, Memory entries, Skills and MCP servers, Credential grants, and Automations. It cannot be deleted while its owner stays in the Space and cannot be switched for another Bot. It cannot be shared with another User or the whole Space and stays `OwnerOnly`; it may still join Groups and Boards. It pins first in the roster, opens its Chat, supplies `--bot` when omitted, and carries the owner's Space management.
_Avoid_: main bot, default bot

**Bot template**:
A static, stripped snapshot of a Bot's name, description, picture, instructions, Guidelines, Skills, recommended Plugins, setup notes, and starter prompts that another User can import as a new Bot. It carries no Notes, Chats, Files, Pages, Vault entries, Grants, Approval rules, or Automations, and importing one never runs scripts or grants authority.
_Avoid_: template copy, Bot copy, Bot backup, shared Bot

**Computer**:
Where a Bot's computer operations run, Hosted, Local, or SSH. A Bot's Record remains in its Space; only its computer operations run on its Computer. Every Bot has exactly one Home Computer, chosen by its owner. A Computer is either shared by several Bots or exclusive to one; a Computer's owner may also grant one of their Bots use of it beside that Bot's Home Computer.
_Avoid_: host, sandbox (as the umbrella), VM, device

**Home Computer**:
The one Computer a Bot lives on: its default Working directory, default computer actions, and Watchers run there. Moving a Bot changes its Home Computer.
_Avoid_: primary computer, main computer, resident computer, host computer

**Computer Grant**:
A lasting permission a Local or SSH Computer's owner gives one of their Bots to run actions on it, in addition to the Bot's Home Computer. This version grants Local Computers and SSH Computers. Each Computer owns its Grants, and its owner may revoke one at any time. A Computer Grant applies only when the Bot acts for that owner in the owner's 1:1 Chat, a single-owner Group, or a standalone, unarchived Board, and only on an owner-watched Run, the owner's own clean Schedule Automation, or a background-process wake.
_Avoid_: attached device, remote node, linked computer, secondary computer, paired bot

**Local Computer**:
A shared Computer provided by a machine a User controls. It runs Neha's Computer process and connects out to a Space; the machine may be the one running the Space or another machine the User controls. One machine may serve several Spaces, holding a separate Local Computer in each.
_Avoid_: real Computer, user Computer, local machine

**Computer update policy**:
A Local Computer owner's standing choice to start each update themselves (`Ask`) or let the Space update an idle Computer (`Auto`). It belongs to the machine's owner and applies only while a verified update source can serve that Computer.
_Avoid_: update mode, automatic updates (as the policy)

**Trusted Space build**:
A Local Computer owner's explicit decision to accept the paired Space's own unsigned build, pinned by its digest. It trusts no other unsigned source.
_Avoid_: self_binary, development build

**Hosted Computer**:
A Computer provided by the Space's deployment, kept apart from the Record and from other Computers by a fence. A User owns the Hosted Computers they create or receive; a new one is exclusive by default and may be made shared. When the deployment supplies a Supervisor, it runs in a Worker with a Screen, start/stop lifecycle, and quotas; otherwise, where the host offers an in-process sandbox, it runs in the Space process without a Screen.
_Avoid_: desktop (as a Computer), managed Computer, sandbox Computer, cloud Computer, virtual machine, remote desktop

**SSH Computer**:
A Computer reached by the Space over SSH and SFTP using a credential sealed in the Space, with no Neha process installed on the remote host. It offers shell and file operations without a Neha file fence or Screen, follows the Deployment's outbound address policy, and chooses only `Ask every time` or `Run directly` as its execution policy.
_Avoid_: remote host (as the term), SSH workspace, bastion, jump host

**Default Computer**:
The Computer a User's new Bots start on by default. It is the shared Hosted Computer a Space provides, or, when a Local Deployment can provide none, the Local Computer for the machine running the Space.
_Avoid_: Space Computer, personal Computer, team Computer, built-in Computer

**Screen**:
What a Computer shows: a Hosted Computer gives each Bot one, while a Local Computer has one Screen, the machine's. A Screen holds what a Bot operates with a keyboard and a mouse, and its browser profile on a Hosted Computer belongs to that Bot. At most one actor holds a Screen's keyboard and mouse at a time: a User who took control, or otherwise the Bot.
_Avoid_: desktop, display, monitor, view

**Watch**:
To see a Screen without its keyboard and mouse. The Automation trigger that starts work when a command changes is a Watcher, a different thing.
_Avoid_: view, monitor, peek

**Take control**:
A User's action that claims a Screen's keyboard and mouse and pauses the Bots on it until the User gives control back.
_Avoid_: takeover, seize, grab, hijack

**Control request**:
A Bot's ask for a User to take control of a Screen. The User may take control or decline, and the Bot continues either way.
_Avoid_: takeover request, escalation, interrupt, help request

**Working directory**:
The durable file tree one Computer works in, and the only working directory it has. A Local Computer's owner sets its root; a Hosted Computer keeps it in the deployment's storage; an SSH Computer works in the remote account's own tree, where the Space creates no Working directory, no Bot folder, and no shared folder. A Local or Hosted Working directory has the same shape: each Bot works in a folder named from its name when the Bot is created and locked against renaming and moving, with a four-character short ID on conflict, while Bots recorded before that naming keep `<bot-id>/`; a `shared/` folder beside them appears on demand: for a Hosted Computer that is shared, and for a Local Computer that holds more than one Bot. A Computer has one working directory: no Bot names its own, and the Computer has no separate default. Changing a Local Computer's root moves no files and applies to later Runs; a Run may name one directory for itself with `--cwd`. A deleted folder is recreated before a Run starts, while an unreachable disk or mount point fails the Run with a clear error and never falls back to another directory. All clients default a Local Space's root to `~/.neha/local` and an additional Space's root to `~/.neha/<space-slug>`, while a saved pairing keeps its recorded path. A Bot delivers finished work as a File or Page rather than pointing the User into its Working directory.
_Avoid_: Workspace (as the Computer's file tree), home, volume, sandbox disk, working folder, default working folder

**Run**:
One pass of a Bot's loop, from a request to a reply or a failure. A Run belongs to one Bot Conversation and acts for one Acting User; its end never ends the Bot Conversation. A Run holds Steps and the Actions the Bot took. Every Run has a wall-clock limit and an Action limit, and reaching either stops it before its next Action. A Bot runs at most one active Run in each Chat and in each Thread of a Group or Board, while different Chats and Threads may run in parallel up to the Bot's concurrency limit; a waiting Run holds neither its lane nor a concurrency slot, and a Screen is exclusively leased to one Run at a time.
_Avoid_: turn, job, execution

**User Stop**:
A User ending an active Run by stopping it. It ends the Run, not the Bot Conversation; a Task-bound Run stopped by a User leaves the Task `paused` for the User to continue.
_Avoid_: cancel (as the User action), abort, kill

**Unattended Run**:
A Run that no User's Message started, including a Run started by a Bot's Message or another non-User source.
_Avoid_: background Run, headless Run

**Background process**:
A managed process or terminal session that outlives the Run that started it and the Computer channel that started it. It belongs to its Conversation, Thread, and Acting User; only they, the Computer's owner, and the Bot's owner after the User's Bot access was withdrawn may stop it. The Computer wakes the Bot when it exits or stays silent, and a Hosted Computer bounds how long it may run and bill.
_Avoid_: background session (a Session signs a client in), daemon, job, task

**Subagent**:
An ephemeral child session a Bot spawns inside a Chat, Group Thread, or Board Task Thread to carry out delegated work concurrently in an isolated context and return its result to the parent Bot. A Subagent has no identity of its own, no separate Chat or Memory, and does not appear in the roster.
_Avoid_: background task, helper bot, child bot, sub-run

**Acting User**:
The User a Run acts for and whose authority it holds. In a Chat, that User answers its Approvals and Questions; in a Group or Board, any User with Post or Manage can answer. A Page the Bot authors in the Run belongs to them.
_Avoid_: requester, initiator

**Step**:
A checkpoint in a Run: one Model call and the Actions it requested. A Run resumes from a completed Step.
_Avoid_: iteration, cycle, phase

**Plan**:
The flat list of steps a Bot keeps for one work surface (a Chat or a Thread, including a Board Task Thread), each with a title, a state (`pending`, `doing`, or `done`), and an optional short `note` recording its result or current clue. A Plan persists across Runs and is visible to every reader of that surface; a Subagent does not keep one. A Plan is not a Task, and a Task-bound Thread shares the Task's single Plan.
_Avoid_: todo, task list, checklist, roadmap

**Action**:
One thing a Bot does outside its own loop: a command, file, or screen operation on its Computer, or a call to an MCP server, which the Space runs. The Record holds an Action before it runs and after it returns.
_Avoid_: call, command, tool call

**Record operation**:
A call on the built-in loop's memory, history (`search_history`, `read_history`), Group- or Board-context, `plan`, `present_card`, `present_action`, `schedule_wake`, Vault, `handoff_to_bot`, or `task_*` tools. It reaches no Computer or MCP server, asks no Approval, and no Approval rule covers it.
_Avoid_: internal action, loop action

**Approval**:
A request from a Bot's loop asking whether one Action may run. In a Chat, the Acting User answers Allow, Always allow, or Deny; a single-owner private Group or standalone, unarchived Board follows that same rule for its owner. Any other Group or Board offers one-time Allow or Deny answers from a User with Post or Manage, except that only the machine owner may answer a Local Computer's Actions.
_Avoid_: permission, consent, confirmation (as the term)

**Question**:
A Bot's single question within a Run, shown as one Question Card. An answer becomes a User Message; Skip produces none. A Notification for it opens that Card.
_Avoid_: prompt, survey

**Approval rule**:
A lasting choice by a User that a kind of Action always asks (Ask rule) or allows (Allow rule). A User-wide plain-language exception is an Approval exception.
_Avoid_: rule (unqualified), policy, permission, setting, mode

**Approval exception**:
A User's own lasting plain-language rule, spanning every Bot, that matching Actions must first be confirmed (`Ask first`) or that routine review need not ask (`Never ask`). An `Ask first` exception applies in every approval mode and outranks the User's original request; `Never ask` only relaxes routine `Auto review`. Neither crosses a hard boundary or an `Ask first` rule. The built-in payment confirmation is on unless the User turns it off.
_Avoid_: approval rule (when meaning an exception), preference, permission, allowlist

**Memory entry**:
What a Bot keeps from a Chat, Group, or Board: a Guideline or a Note.
_Avoid_: memory item, fact, memory

**Guideline**:
A lasting instruction a User gave a Bot in a Chat, Group, or Board, kept in its memory and read as behavior to follow.
_Avoid_: memory rule, rule, preference, instruction (unqualified)

**Note**:
Data a Bot wrote for itself in its memory.
_Avoid_: memory, fact, snippet

**Vault**:
The Space's store of what a Bot needs to act: API keys, SSH access, logins, payment cards, database accounts, contact details, and custom entries. A secret value in it never enters a Bot's context: it is written once, read back only as metadata, and scrubbed from every result the Bot reads.
_Avoid_: wallet, safe, secret store

**Vault schema**:
The shape of a Vault entry's fields: a flat JSON Schema object whose ordered `fields` array keeps the declared order, each field carrying a key, a type, and a title, and marking a write-only value with `x-secret`. A schema declares one to twelve fields and may declare no secret field; a schema without one holds public values alone.
_Avoid_: field list, form, credential shape

**Vault template**:
The schema a new Vault entry starts from: one of the built-in `secret`, `ssh`, `login`, `database`, `contact`, or `card`, or `custom` for a schema a Bot or the User declares. `secret` is the single-value shape every entry written before schemas existed holds.
_Avoid_: entry type, credential type

**Vault entry**:
One item in the Vault: its kind, the User it belongs to, its name, its template or custom schema, a label, a hint on when to use it, its readable non-secret fields, and the Bots that may use it. Its User may change its label, hint, non-secret values, and Bots, replace its secret fields, or remove it. Its name, kind, and schema never change, and a secret value is never read back.
_Avoid_: secret, credential item, key (as the entry)

**Credential grant**:
A Grant a User gives a Bot to use one Vault entry, either for one Run or until the User revokes it. A persistent grant adds the Bot to the entry's Bots; a one-Run grant admits the Bot only while the Run that asked works and leaves the entry's Bots unchanged.
_Avoid_: access (as the term), sharing, authorization

**One-off credential**:
A Vault entry saved for the Run that asked for it alone: its secret values and its Credential grant end when that Run finishes, and no Vault listing shows it. It answers the Credential request that created it.
_Avoid_: temporary secret, ephemeral secret

**Ephemeral Run**:
The Run a one-off credential or a one-Run Credential grant is tied to, recorded as its `ephemeral_run`. The credential and its grant end when that Run finishes.
_Avoid_: temporary run, throwaway run

**Credential request**:
A Card with which a Bot asks the Acting User for a Vault entry. The User may fill a new entry, keep it for that Run alone, or grant an entry they already hold, and a secret value goes to the Vault and never enters the Bot's context.
_Avoid_: secret prompt, credential card

**Provider**:
A source of Models reachable by a Deployment, a Space, or a User: a known vendor reached with an API key, or an OpenAI-compatible server reached with its address. A Provider has one scope: Personal (owned by one User inside a Space), Space (owned by a Space and administered by its Admins), or Deployment (owned by the Operator on the Control Plane and metered to Accounts in Credits).
_Avoid_: vendor, backend, adapter, service

**Model**:
What a Bot thinks with, offered by a Provider. A Model states whether it reads images, its thinking levels with the value, if any, its Provider receives for each one, and its context limit.
_Avoid_: LLM, engine, model name

**Usage**:
The recorded consumption of Neha's paid resources: the token counts a Provider reports for Model calls, normalized as uncached input, cache read, cache write, output, and reasoning, and the runtime a Hosted Computer consumes while awake, with their recorded charge (in Credits for multi-Space Deployment resources, or micro-USD estimates for Space, Personal, and single-Space resources). Each is attributed to a User and kept in its own immutable ledger.
_Avoid_: raw billing log, unnormalized tokens, metering record

**Compute session**:
One continuous period in which a worker-backed Hosted Computer is awake and connected, from its channel registration to its stop or disconnect. Billing settles it in slices and closes it when the connection ends.
_Avoid_: uptime window, instance, container session

**Hosted Compute**:
The runtime a worker-backed Hosted Computer consumes while it is awake, priced per hour and charged per second. A Local Computer and a process-local Hosted Computer never consume it.
_Avoid_: cloud compute, CPU time, pod time, instance hours

**Hourly rate**:
The price of one hour of Hosted Compute for a Deployment, stored in Credits per hour on multi-Space Deployments or integer micro-USD on single-Space Hosted Deployments. A rate of zero is Free.
_Avoid_: compute price, tariff, per-hour cost

**Credit**:
The currency-free usage unit an Account spends on Deployment Models, Deployment hosted web search, and Hosted Compute across every Space the Account uses on a multi-Space Deployment. The Control Plane holds each Account's Credit balance, the Operator grants or revokes it (or an external storefront issues Credits upon purchase), and each call or Compute session debits the paying User's Account. Real-money currency lives strictly outside the ledger in external purchase or subscription flows.
_Avoid_: deployment credit, account deployment credit, wallet, balance (unqualified), credit line, dollar credit

**Space Member quota**:
A Space Member's monthly spending limit, covering Space Providers—and Hosted Compute on single-Space Hosted Deployments that carry no Credits. Personal Models and Account Credit-funded Deployment resources never count against it.
_Avoid_: user limit, seat budget, plan quota

**MCP server**:
A source of tools a Bot can call over the Model Context Protocol. On the Space side it is a remote server reached over HTTP, signed in with OAuth or a credential kept in the Vault when it needs one; a public server needs none. A server its owner configures on a Computer is a Computer MCP server.
_Avoid_: connector, integration, tool server

**Computer MCP**:
An MCP server its owner configures on a Computer, as opposed to a Space MCP server that a Plugin or User connects on the Space side. It is the owner's local software: it runs natively on a Local Computer or inside a worker-backed Hosted Computer's container with the machine's own environment and trust boundary, never on an SSH Computer or a process-local Hosted Computer, and only in the owner's solo containers. It never receives a Space Vault credential or Space token. Its configuration is a file on that Computer, which stays the authority: the owner adds, edits, or removes servers from the Computer's page in Settings, the Space carries the change over the Computer channel, and the daemon writes the file and reloads the servers without a restart. The Space keeps only each server's name, state, and tool count, never its command, arguments, or environment; an older daemon is asked to upgrade, and a non-owner neither sees nor changes it.
_Avoid_: local MCP, machine MCP, Computer plugin, Space MCP (as the same thing)

**Deployment OAuth client**:
An OAuth client an Operator registers in the Control Plane for one MCP server address, so every Space in the Deployment can sign in when the provider does not support dynamic registration. Its secret stays in the Control Plane and never enters a Space Record, Vault, or Space backup.
_Avoid_: official connector, OAuth app preset, shared client secret

**Chat**:
The conversation between one User and one Bot. Each User allowed to use a Bot has one Chat with it; the owner's is created and removed with the Bot.
_Avoid_: home, DM, 1:1, main chat, private chat

**Conversation**:
A Chat, a Group, or a Board Thread context, named together when a rule applies to any of them: a Message is written into one, and a client follows one at a time. Each kind remains distinct; a Conversation reference names one and owns only the stream and access boundary they share. A Bot's own conversation in one of them is a Bot Conversation.
_Avoid_: thread, channel, room, chat (as the term for both), context window

**Chat channel**:
A delivery layer that carries one User's Chat and answerable waiting requests to an external messaging account (such as WeChat or Telegram, which may coexist independently per User), beside the browser Client, the CLI, and Web Push. It holds no conversation or Record of its own; a Computer channel is a different thing.
_Avoid_: IM integration, WeChat bridge, connector

**Group**:
A conversation among Users and Bots in one Space. Group Grants decide who reads and posts; a public Group is visible to every Space User. A Group keeps an active or archived lifecycle, works as pure group conversation with no Board overhead when it has no Tasks, surfaces its Board view on demand once it tracks Tasks, and runs Handoffs and Approvals in the open there.
_Avoid_: channel, room, chat (unqualified), thread (as a container)

**Group Owner**:
The User who owns a Group and holds implicit Manage authority that cannot be revoked. A Group has one Group Owner.
_Avoid_: owner (of a Group), Group creator

**Group Member**:
A User or Bot recorded as belonging to a Group. Membership supplies the Roster; Group Grants alone decide authority.
_Avoid_: channel member, participant

**Group Grant**:
A lasting Group authority for one User, one Bot, or Everyone. Group Grants are the Group's only permission authority.
_Avoid_: membership (as authority), Group access

**Canvas**:
The shared Markdown document that a Group or Board keeps for goals, specifications, links, and live notes. Users with `Post` or `Manage` and its Bots edit it, every reader reads it, and a revision guard stops a stale edit from overwriting a newer one.
_Avoid_: Group Page, shared document, wiki, Board Note

**Group Role**:
One of Read, Post, or Manage, used by both Group Grants and Board Grants. Manage includes Post, and Post includes Read.
_Avoid_: bitmask, permission level

**Message**:
A unit of a Chat's, Group's, or Board Thread's stream, written by a User or a Bot. Its content is text, and it can carry a File or a Card. A Group or Board top-level Message starts a Thread; a Reply belongs to that Thread.
_Avoid_: post, event, reply (as the unit)

**Thread**:
The shared room and the steer and concurrency boundary inside a Group or Board: one top-level Root Message and its single-level Replies. Under a Task, it is the work log; it is not itself a Bot Conversation, and each Bot in a Thread has its own Bot Conversation there. A Bot's Runs in the same Thread stay serial while sibling Threads may run in parallel up to the Bot's concurrency limit. A Chat has no Threads.
_Avoid_: nested thread, thread (as a Chat or Group)

**Mute**:
A User's setting that silences Notifications for one Bot, one Group, one Board, or the whole Space across all that User's devices. It changes no unread or waiting state.
_Avoid_: global mute, Space mute, notification level

**Notification**:
A notice the Space sends a User about a Chat, Group, or Board; opening it opens that destination at the source Message or request Card. A Notification carries nothing the User cannot read.
_Avoid_: push (as the term), alert, toast, banner

**File**:
An image, document, or other artifact the Space holds for a Chat, Group, or Board. A File lives in the Space, whatever Computer produced it. A Message can carry a File, and a File belongs to the Chat, Group, or Board it was sent in.
_Avoid_: attachment, artifact, upload, block

**Page**:
A durable item a Bot authors for one User in a Chat, Group, or Board: a report, memo, dashboard, or tracker with an id and title. The User owns it and controls its sharing; only the Bot changes its content, and each change appends a Page version. A Page is not a File.
_Avoid_: document, canvas, library item, client page (use view)

**Page version**:
One immutable copy of a Page's content, numbered from one and written only by the Page's Bot acting for its owner. A Page opens its current version; older versions are kept in the Record.
_Avoid_: revision, snapshot, draft

**Page Card**:
A Card that names a Page and the version its Message showed. The Card opens the Page's current version; it carries no Page content, and it is not a File.
_Avoid_: page link, document card, preview

**Public Page**:
A read-only snapshot of one Page version that its owner publishes behind an unguessable link and can revoke; it is served from a separate public origin with no session or Space API, and it never exposes the Space.
_Avoid_: public document, public site, shared link

**Public Bot template link**:
A read-only link on the separate public origin of a Public Page that serves one published Bot template snapshot without signing in or exposing the source Space. Its owner may replace the snapshot in place, revoke the link, or end it by deleting the Bot, and anyone with the link may read the page or download the Bot template file.
_Avoid_: public template share, shared template link, template share link

**Temporary chat link**:
A revocable 24-hour link on the separate public origin of a Public Page that lets someone outside the Space hold a text-only conversation with one non-Primary Bot without signing in, running tools, reading Files or Notes, or exposing the source Space. At most one active link exists per Bot, conversation history stays only in the visitor's browser tab, usage bills to the Bot's owner under a Space or Deployment Model, and deleting the Bot or switching it to a Personal Model revokes the link immediately.
_Avoid_: anonymous bot link, public bot URL, guest chat link

**Library**:
A Bot's Library groups the Pages a reader can open and the Files they can download from that Bot; a Board's Library groups the reference Files uploaded to that Board alongside the Pages authored and Files delivered in it. Neither holds a second record of its own; a pin belongs to the viewer's Library.
_Avoid_: library item, file manager, knowledge base, Space library, Board Outputs

**Card**:
Structured content in a Message that is more than text, such as an Approval, a Question, a Control request, a Page Card, a Credential request, an Invitation Card, an Action Card, a View Card, or an App. It is the first of three shapes a Bot's output takes: a Card sits in the Message stream for a glance, a Page or File is the durable deliverable a Library keeps, and a Canvas is the shared document a Group or Board writes together.
_Avoid_: block, widget, embed, canvas, Dashboard

**View Card**:
A data-only Card a Bot shows with `present_card` for a glance: key metrics, comparisons, tabs, and collapsible details, with up to three copy or composer follow-up actions. It suits a quick summary; a Page is the complete deliverable a User reads again, versions, exports, and shares.
_Avoid_: dashboard, widget, rich card, inline report

**Action Card**:
A Card a Bot shows with `present_action`: one action bar whose button only opens a typed Settings, Plugins, Automations, Board, Group, or remote-access page, and never submits a write. It serves a step the User must finish in the app themselves.
_Avoid_: deep link, button card, navigation card

**Task**:
Work state bound 1:1 to a Board or Group Thread Root: a state (`draft`, `waiting`, `ready`, `claimed`, `in_progress`, `blocked`, `paused`, `completed`, `failed`, or `canceled`), an optional readable title, an owner, an optional assignee Bot, and optional tags and dependencies. The Thread is the work log. A `draft` Task sits in Backlog for parked ideas or interactive shaping and is never auto-claimed or auto-completed until moved to `ready`. A `paused` Task was stopped by a User and waits for the User to continue; it is never auto-claimed or auto-completed until the User resumes it. Promoting or attaching a Group Thread Root makes that Root a Task in place (preserving its replies and Files) or seeds a linked Task on a standalone Board; a Task in place must name an assignee Bot. A Task tracks work that runs in parallel, hands off, or waits.
_Avoid_: ticket, issue, work item, job

**Handoff**:
A Bot giving work to another Bot in the open: a Message in a Group or Board Thread that addresses the next Bot. The next Bot acts under the first Bot's Acting User's authority, and never more; see [Board](specs/messaging/board.md).
_Avoid_: pass, relay, delegation (as the term)

**Board**:
An on-demand solo or shared workboard for a multi-track or long-horizon undertaking, opened when conversation alone is not enough. A Board owns its Grants, Canvas, Tasks, Library view, claimant Bots, and active or archived lifecycle. The Board context schedules every Task, including Tasks on Group Threads.
_Avoid_: project, kanban, workspace (as a board)

**Board Owner**:
The User who owns a Board and holds implicit Manage authority that cannot be revoked. A Board has one Board Owner, who alone may delete it.
_Avoid_: owner (of a Board), Board creator

**Board Grant**:
A lasting Board authority for one User, one Bot, or Everyone using a Group Role (`Read`, `Post`, or `Manage`). Board Grants are the Board's only permission authority.
_Avoid_: Board access, Board membership (as authority)

**Automation**:
Work a User gives a Bot once, to run when a Schedule comes due, a Watcher's command output or exit code changes, or a Webhook trigger receives an authenticated external event. Each started Firing is the creator's Unattended Run in the source Chat or Group.
_Avoid_: standing work, scheduled job, scheduled task, routine, background task

**Schedule**:
An Automation trigger for one time or a repeating time, evaluated in the time zone saved when the Automation was created.
_Avoid_: cron, routine, trigger, job

**Watcher**:
An Automation trigger that checks one command on the Bot's Computer at an interval and starts work when its output or exit code changes. It is not the Watch of a Screen.
_Avoid_: monitor, sensor, event trigger, routine, job

**Webhook trigger**:
An Automation trigger that starts one Automation's work when an authenticated external HTTP request arrives or when a User fires it from the CLI. Its single-rule least-privilege secret is generated by the client on demand and never enters the Bot's context or the Record. Every Firing it starts is an `UnattendedExternal` Run with external taint.
_Avoid_: webhook gateway, incoming bridge, event endpoint

**Firing**:
One due occurrence of an Automation, identified by the Automation and its original due time. It is recorded as `started`, `skipped`, or `checked`.
_Avoid_: run, execution, tick

**Skill**:
A reusable instruction kept in the Record for a Space or Bot. It tells a Bot how, adds no authority, and may carry scripts and read-only `references/` or `assets/`.
_Avoid_: recipe, playbook, macro, workflow

**Kernel**:
The fixed part of Neha: Accounts and authority, the Record, Neha's built-in Bot loop, the clock, and the Approval gate.
_Avoid_: core, platform, foundation, system

**Plugin**:
An installable unit that adds MCP servers and Skills to Bots. An Admin installs, updates, or removes it while keeping matching component identities, Vault credentials, Bot bindings, and Approval rules; Users connect their own credentials and enable its components for Bots they own.
_Avoid_: package, bundle, extension, addon, integration, connector

**Deployment plugin settings**:
The Operator's Control Plane choices for a Deployment's Plugins: approved sources and indexes, hidden built-in packages, the public directory policy, and whether custom MCP URLs are allowed. Every Space reads the choices live, and resetting returns to the deployment configuration file.
_Avoid_: plugin console, catalog cache, plugin store
