# Neha

This file defines the domain language shared by the specifications, the code, and the documentation.

## Language

Real operations own the unqualified vocabulary: Watch and Take control name what the interface offers. A modeled convention carries a distinguishing qualifier and does not occupy an unqualified term of a real operation: Memory rule and Space Computer name what the model introduces.

A term enters this file when a specification needs it. Each entry is one paragraph: the term in bold, a colon, the definition, then an `_Avoid_:` line naming the words it replaces.

A word that names many things is qualified: a token, a credential, a session, a ticket, and a channel say what they belong to, as in session token or Computer channel. Owner is lowercase when it means the User who owns a thing; Space Owner is the role.

**User**:
A human actor who owns Bots and Computers and grants authority. An OS account is never a User.
_Avoid_: person, principal

**Account**:
A User's identity on a Space: a display name, a picture, and one or more ways to sign in.
_Avoid_: login, profile, credential

**Space**:
What Users belong to and what holds what they share there: the Record, the Users, the Bots, and their memory. A Space runs as a Local Space or a Hosted Space.
_Avoid_: instance, workspace, server, community, tenant, organization

**Local Space**:
A Space that runs on a User's own computer, started from the desktop app or with `neha serve`. The User who starts it is its first User, and another client reaches it only through an origin that computer exposes.
_Avoid_: built-in Space, desktop Space, local server

**Hosted Space**:
A Space deployed on a server. Its Users reach it over the network; its Operator, which may be a User or Neha, runs it. A Hosted Space may be containerized, with one Worker per Hosted Computer.
_Avoid_: remote Space, cloud Space, hosted server

**Worker**:
The process that runs one Hosted Computer's operations in a containerized Hosted Space, one container each. It connects out to the Space and listens on no network port.
_Avoid_: sandbox, pod, container Computer, worker container (as the Worker), Hosted Computer worker

**Supervisor**:
The internal control process that creates, starts, and stops the Workers of a containerized Hosted Space. It publishes no port.
_Avoid_: agent, orchestrator, daemon, manager (as the Supervisor)

**Record**:
The history of Events the Space keeps. A File's bytes, a Vault's values, and a Computer's Workspace live outside it.
_Avoid_: database, state, storage

**Event**:
An occurrence the Space keeps in the Record: a kind, which names what happened and belongs to the Kernel, the kind's version, an author, and data. Once in the Record, an Event does not change, and a caller receives only the Events its Account may read.
_Avoid_: log line, record (as the unit)

**Command surface**:
The set of commands a Space accepts and the Events it sends. Every client, the CLI, and a Bot's loop talk to the Space through it.
_Avoid_: API, protocol (as the term), endpoint (as the term)

**Space Owner**:
The User who owns a Space: makes Admins, changes any other User's role, and transfers the Space. A Space has one Space Owner.
_Avoid_: owner (of a Space), creator, founder

**Admin**:
A User who administers a Space: invites Users, connects its Providers, installs Plugins, and changes its Settings. The Space Owner is an Admin, and a Space has any number of Admins.
_Avoid_: manager

**Member**:
A User who belongs to a Space without administering it: uses the Space, reads its Settings, and owns their own Bots, Chats, and Computers.
_Avoid_: regular user, participant, non-admin

**Operator**:
The party that runs a Space's deployment: supplies its machine and its origin, names its configuration, and can read its Record. A Local Space's Operator is its first User; a Hosted Space's Operator supplies its server, may hold no Account on the Space, and may be Neha.
_Avoid_: sysadmin, system administrator, deployment owner

**Invitation**:
A link that admits exactly one new User to a Space. The Space prints the first one at start while it has no User, and the User who completes sign-up with it becomes Space Owner; the Space Owner or an Admin makes the rest for Members. The Space shows an Invitation an Admin made once and stores only a hash of its secret.
_Avoid_: invite, invite link, referral

**Authenticator**:
An app a User carries that shows a one-time code from a seed the Space gave the User's Account. A User who adds one enters the code after the password, and the Space Owner or an Admin can remove it for a User who lost the app.
_Avoid_: TOTP, MFA, second factor, 2FA, one-time password

**Bot**:
Neha's own agent: a persistent identity with memory and a Computer that takes work and returns results. The vision calls it a teammate.
_Avoid_: teammate (as a term), agent (when meaning Neha's own), assistant, primary bot

**Hosted Bot**:
A Bot whose Computer is a Hosted Computer; a Bot on a Local Computer is a Local Bot. The kind follows the Computer the Bot is on now.
_Avoid_: managed Bot, built-in Bot, real Bot

**Computer**:
Where a Bot's computer operations run, Hosted or Local. A Bot's Record remains in its Space; only its computer operations run on its Computer. A Bot has one Computer at a time, chosen by its owner, and several Bots may share one.
_Avoid_: host, sandbox (as the umbrella), VM, device

**Local Computer**:
A Computer provided by a machine a User controls. It runs Neha's Computer process and connects out to a Space; the machine may be the one running the Space or another machine the User controls.
_Avoid_: real Computer, user Computer, local machine

**Hosted Computer**:
A Computer the Space provides on its own machine, kept apart from the Record and from other Computers by a fence. A User owns the Hosted Computers they create or receive. It runs in the Space process in a Local Space or a Hosted Space without containers, and in a Worker in a containerized Hosted Space.
_Avoid_: managed Computer, sandbox Computer, cloud Computer

**Desktop**:
A Hosted Computer backed by a Worker. It has a Screen, a Worker the Space starts and stops, and a per-User and per-Space quota; a Hosted Computer the Space runs in its own process is not a Desktop.
_Avoid_: virtual machine, remote desktop, sandbox Computer

**Space Computer**:
The Hosted Computer a User receives by default. Every Hosted Bot the User owns starts on it, and several of those Bots may share it.
_Avoid_: default Computer, personal Computer, team Computer

**Shared Computer**:
A Computer that more than one Bot may use. Every Local Computer and the Space Computer is shared; a Hosted Computer is created shared or exclusive, exclusive by default, and its owner may make an exclusive one shared.
_Avoid_: team Computer, common Computer, private Computer, dedicated Computer, personal Computer

**Screen**:
What a Computer shows: a Hosted Computer gives each Bot one, while a Local Computer has one Screen, the machine's. A Screen holds what a Bot operates with a keyboard and a mouse, and its browser profile on a Hosted Computer belongs to that Bot.
_Avoid_: desktop, display, monitor, view

**Controller**:
The actor holding a Screen's keyboard and mouse. It is a User who took control, and otherwise the Bot.
_Avoid_: owner, driver, holder

**Watch**:
To see a Screen without its keyboard and mouse.
_Avoid_: view, monitor, peek

**Take control**:
A User's action that gives them a Screen's keyboard and mouse and pauses the Bots on it, until I'm done.
_Avoid_: takeover, seize, grab, hijack

**I'm done**:
A User's action that gives a Screen back to the Bots on it.
_Avoid_: release, handoff, hand back

**Takeover request**:
A Bot's ask for a User to take control. The User may take control or decline, and the Bot continues either way.
_Avoid_: escalation, interrupt, help request

**Not now**:
A User's answer to a Takeover request that declines it; the Bot continues without the User.
_Avoid_: decline, skip, cancel

**Workspace**:
The durable file tree of one Computer. A Hosted Computer keeps its Workspace in the Space, and a Local Computer keeps it on the machine. Each Bot works in its own directory inside its Computer's Workspace. Bots on one Computer can reach each other's directories; the Space does not isolate them from each other.
_Avoid_: home, volume, sandbox disk

**Run**:
One pass of a Bot's loop, from a request to a reply or a failure. A Run holds Steps and the Actions the Bot took.
_Avoid_: turn, job, execution

**Unattended Run**:
A Run that no User's Message started, including a Run started by a Bot's Message or another non-User source.
_Avoid_: background Run, headless Run

**Acting User**:
The User a Run acts for and whose authority it holds. Approvals and Questions go to the Acting User, and a Page the Bot authors in the Run belongs to them.
_Avoid_: requester, initiator

**Step**:
A checkpoint in a Run: one Model call and the Actions it requested. A Run resumes from a completed Step.
_Avoid_: iteration, cycle, phase

**Plan**:
The flat list of lines a Bot keeps for one Run, each naming a piece of the request's work. A Plan is not a Task and does not outlive its Run.
_Avoid_: todo, task list, checklist, roadmap

**Plan entry**:
One line of a Plan: a title and a state, `pending`, `doing`, or `done`.
_Avoid_: item, subtask

**Action**:
One thing a Bot does outside its own loop: a command, file, or screen operation on its Computer, or a call to an MCP server, which the Space runs. The Record holds an Action before it runs and after it returns.
_Avoid_: call, command, tool call

**Record operation**:
A call on the built-in loop's memory, `plan`, or Vault tools. It reaches no Computer or MCP server, asks no Approval, and no Rule covers it.
_Avoid_: internal action, loop action

**Approval**:
A request from a Bot's loop to the Acting User, asking whether one Action may run. The User answers Allow, Always allow, or Deny.
_Avoid_: permission, consent, confirmation (as the term)

**Question**:
A Bot's single question to the Acting User within a Run, shown as one Question Card. An answer becomes a User Message; Skip produces none.
_Avoid_: prompt, survey

**Request expiry**:
The Space-recorded end of an unattended Run's Approval, Question, or Credential request when its configured time limit elapses.
_Avoid_: timeout, offer expiry

**Rule**:
A lasting choice by a User that a kind of Action always asks (Ask) or allows (Allow). Also called an Ask rule or an Allow rule, to tell it from a Memory rule.
_Avoid_: policy, permission, setting, mode

**Memory entry**:
What a Bot keeps from a conversation: a Memory rule or a Note.
_Avoid_: memory item, fact, memory

**Memory rule**:
A lasting instruction a User gave a Bot, kept in its memory; the Bot's job is one.
_Avoid_: instruction, preference, rule

**Note**:
Data a Bot wrote for itself in its memory.
_Avoid_: memory, fact, snippet

**Vault**:
The Space's store of passwords and keys. A value in it never enters a Bot's context: it is written once, read back only as metadata, and scrubbed from every result the Bot reads.
_Avoid_: wallet, safe, secret store

**Vault entry**:
One item in the Vault: its kind, the User it belongs to, its name, a label, a hint on when to use it, and which Bots may use it. Its User may change its label, hint, and Bots and replace its value; the name never changes, and a value is never read back.
_Avoid_: secret, credential item, key (as the entry)

**Credential request**:
A Card with which a Bot asks the Acting User for a Vault entry. The value goes to the Vault and never enters the Bot's context.
_Avoid_: secret prompt, credential card

**Provider**:
A source of Models a Space connects to: a known vendor reached with an API key, or an OpenAI-compatible server reached with its address.
_Avoid_: vendor, backend, adapter, service

**Model**:
What a Bot thinks with, offered by a Provider. A Model states whether it reads images, its thinking levels and the value each sends, and its context limit.
_Avoid_: LLM, engine, model name

**MCP server**:
A source of tools a Bot can call, reached over the Model Context Protocol. A Space or a User connects it with a credential the Bot never sees.
_Avoid_: connector, integration, tool server

**Chat**:
The conversation between one User and one Bot. Each User allowed to use a Bot has one Chat with it; the owner's is created and removed with the Bot.
_Avoid_: home, DM, 1:1, main chat, private chat

**Group**:
A conversation among any number of Users and Bots, created by a User. Users and Bots take part alike, and the Group is the shared record in which they coordinate: Tasks, handoffs, and Approvals happen in it.
_Avoid_: channel, room, chat (unqualified), thread (as a container)

**Group Owner**:
The User who owns a Group, manages its User members, and deletes it. A Group has one Group Owner.
_Avoid_: owner (of a Group), Group creator

**Group Member**:
A User or Bot that belongs to a Group. A Bot's membership never gives a User authority the Bot's owner has not granted.
_Avoid_: channel member, participant

**Message**:
A unit of a Chat's or a Group's stream, written by a User or a Bot. Its content is text, and it can carry a File or a Card; any Message can carry a Thread.
_Avoid_: post, event, reply (as the unit)

**Thread**:
A single-level reply chain under a Message. Under a Task, it is the work log.
_Avoid_: nested thread, thread (as a Chat or Group)

**Notification**:
A notice the Space sends a User about a Chat or Group; opening it opens that Chat or Group at the Message that started it. A Notification carries nothing the User cannot read.
_Avoid_: push (as the term), alert, toast, banner

**File**:
An image, document, or other artifact the Space holds for a Chat or Group. A File lives in the Space, whatever Computer produced it. A Message can carry a File, and a File belongs to the Chat or Group it was sent in.
_Avoid_: attachment, artifact, upload, block

**Page**:
A durable item a Bot authors for one User in a Chat: a report, memo, dashboard, or tracker with an id and title. The User owns it and controls its sharing; only the Bot changes its content, and each change appends a Page version. A Page is not a File.
_Avoid_: document, canvas, library item, client page (use view)

**Page version**:
One immutable copy of a Page's content, numbered from one and written only by the Page's Bot acting for its owner. A Page opens its current version; older versions are kept in the Record.
_Avoid_: revision, snapshot, draft

**Page Card**:
A Card that names a Page and the version its Message showed. The Card opens the Page's current version; it carries no Page content, and it is not a File.
_Avoid_: page link, document card, preview

**Library**:
The Library groups the Pages a reader can open and the Files they can download from one Bot. A Library holds no record of its own; a pin belongs to the viewer's Library.
_Avoid_: library item, file manager, knowledge base, Space library

**Card**:
Structured content in a Message that is more than text, such as an Approval, a Question, a Takeover request, a Task, a Page Card, a Dashboard, a Credential request, or an App.
_Avoid_: block, widget, embed, canvas

**Task**:
A Card with a state, an owner, an optional assignee, and optional tags and dependencies; its Thread is the work log. A Task is made when work needs to be claimed, handed off, or waited on.
_Avoid_: ticket, issue, work item, job

**Board**:
A named view over selected Chats and Groups, with optional filters and a roster of Bots that claim its Tasks. A Board holds no Task of its own.
_Avoid_: kanban, project, workspace (as a board)

**Schedule**:
A standing instruction that tells a Bot to start work at a time, once or repeatedly.
_Avoid_: routine, trigger, automation, cron, job

**Watcher**:
A standing instruction that tells a Bot to start work when a condition is met.
_Avoid_: routine, trigger, automation, job

**Skill**:
A reusable set of instructions for how to do something. A Skill tells a Bot how and adds no authority. A Skill is an instruction kept in the Record, among a Space's Skills or a Bot's own; a Plugin distributes it.
_Avoid_: recipe, playbook, macro, workflow

**Package index**:
A directory served over HTTPS that lists the packages a Space may browse. An Operator names the indexes a Space reads.
_Avoid_: catalog, registry, store, marketplace

**Kernel**:
The fixed part of Neha that Plugins attach to: Accounts and authority, the Record, the composition of Plugins, the clock, and the Approval gate.
_Avoid_: core, platform, foundation, system

**Plugin**:
The unit of replaceability and of distribution. Every part of Neha outside the Kernel — Model, tools, Bot loop, Group — is a Plugin, and a Plugin replaces any of them or adds to it. A Plugin a User installs is a package of tools, Skills, and Cards.
_Avoid_: extension, addon, integration, connector
