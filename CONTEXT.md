# Neha

This file defines the domain language shared by the specifications, the code, and the documentation.

## Language

Real operations own the unqualified vocabulary. A modeled convention carries a distinguishing qualifier and does not occupy an unqualified term of a real operation.

A term enters this file when a specification needs it. Each entry is one paragraph: the term in bold, a colon, the definition, then an `_Avoid_:` line naming the words it replaces.

**User**:
A human actor who owns Bots and Computers and grants authority. An OS account is never a User.
_Avoid_: person, principal

**Account**:
A User's identity on a Space: a display name, a picture, and one or more ways to sign in.
_Avoid_: login, profile, credential

**Space**:
The Neha that Users belong to: it holds the record, the Users, the Bots, and their memory. A Space runs as a Local Space or a Hosted Space.
_Avoid_: instance, workspace, server, community, tenant, organization

**Local Space**:
A Space the desktop app runs on the User's computer. The User who starts it is its first User, and another client reaches it only through an origin that computer exposes.
_Avoid_: built-in Space, desktop Space, local server

**Hosted Space**:
A Space deployed on a server. Its Users reach it over the network; an operator, which may be the User or Neha, runs it. A Hosted Space may be containerized, with one worker container per Hosted Computer.
_Avoid_: remote Space, cloud Space, hosted server

**Worker**:
The container that runs one Hosted Computer's actions in a containerized Hosted Space. It is a Computer, connects out to the Space, and listens on no network port.
_Avoid_: sandbox, pod, container Computer

**Supervisor**:
The internal control process that creates, starts, and stops worker containers through the Docker API in a containerized Hosted Space. It is not a Computer and publishes no port.
_Avoid_: agent, orchestrator, daemon

**Space Owner**:
The User who owns a Space: makes Admins, changes any other User's role, and transfers the Space. A Space has one Space Owner.
_Avoid_: owner (of a Space), creator, founder

**Admin**:
A User who administers a Space: invites Users, connects its Providers, installs Plugins, and changes its settings. The Space Owner is an Admin, and a Space has any number of Admins.
_Avoid_: operator, manager

**Member**:
A User who belongs to a Space without administering it: uses the Space, reads its Settings, and owns their own Bots, Chats, and Computers.
_Avoid_: regular user, participant, non-admin

**Invitation**:
A link the Space Owner or an Admin gives a new User to join a Space as a Member. The Space shows it once, keeps only a hash of its secret, admits one User, and expires.
_Avoid_: invite, invite link, referral

**Authenticator**:
An app a User carries that shows a one-time code from a seed the Space gave the User's Account. A User who adds one enters the code after the password, and the Space Owner or an Admin can remove it for a User who lost the app.
_Avoid_: TOTP, MFA, second factor, 2FA, one-time password

**Bot**:
Neha's own agent: a persistent identity with memory and a Computer that takes work and returns results. The vision calls it a teammate.
_Avoid_: teammate (as a term), agent (when meaning Neha's own), assistant, primary bot

**Computer**:
The machine a Bot's actions run on, Hosted or Local; a Local Computer runs Neha, and the record names its kind `local` or `hosted`. A Bot's loop and record remain in its Space; only its actions run on its Computer. A Bot has one Computer at a time, chosen by its owner, and several Bots may share one.
_Avoid_: host, sandbox (as the umbrella), VM, device

**Local Computer**:
A Computer provided by a machine a User controls. It runs Neha's Computer process and connects out to a Space; the machine may be the one running the Space or another machine the User controls.
_Avoid_: real Computer, user Computer, local machine

**Hosted Computer**:
A Computer the Space provides on its own machine, isolated from the record and from other Computers. A User owns the Hosted Computers they create or receive. It runs in the Space process in a Local Space and in a worker container in a containerized Hosted Space.
_Avoid_: managed Computer, sandbox Computer, cloud Computer

**Desktop**:
A worker-backed Hosted Computer. It has a screen, a worker the Space starts and stops, and a per-User and per-Space quota; a Hosted Computer the Space runs in its own process is not a Desktop.
_Avoid_: virtual machine, remote desktop, sandbox Computer

**Space Computer**:
The Hosted Computer a User receives by default. Every Hosted Bot the User owns starts on it, and several of those Bots may share it.
_Avoid_: default Computer, personal Computer, team Computer

**Shared Computer**:
A Computer that more than one Bot may use.
_Avoid_: team Computer, common Computer

**Exclusive Computer**:
A Computer assigned to one Bot. Another Bot may use it only after its owner makes it shared.
_Avoid_: private Computer, dedicated Computer, personal Computer

**Screen**:
What a Computer shows: a Hosted Computer gives each Bot one, while a Local Computer has one screen, the machine's. A screen holds what a Bot operates with a keyboard and a mouse, and its browser profile on a Hosted Computer belongs to that Bot.
_Avoid_: desktop, display, monitor, view

**Controller**:
The actor holding a screen's keyboard and mouse. It is a User who took control, and otherwise the Bot.
_Avoid_: owner, driver, holder

**Watch**:
To see a screen without its keyboard and mouse.
_Avoid_: view, monitor, peek

**Take control**:
A User's action that gives them a screen's keyboard and mouse and pauses the Bots on it, until I'm done.
_Avoid_: takeover, seize, grab, hijack

**I'm done**:
A User's action that gives a screen back to the Bots on it.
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
One pass of a Bot's loop, from a request to a reply or a failure. A run holds steps and the actions the Bot took.
_Avoid_: turn, job, execution

**Step**:
A checkpoint in a run: one Model call and the actions that call requests. A run resumes from a completed step.
_Avoid_: iteration, cycle, phase

**Plan**:
The flat list of lines a Bot keeps for one Run, each naming a piece of the request's work. A Plan is not a Task and does not outlive its Run.
_Avoid_: todo, task list, checklist, roadmap

**Plan entry**:
One line of a Plan: a title and a state, `pending`, `doing`, or `done`.
_Avoid_: item, subtask

**Action**:
A Computer action: one thing a Bot does on its Computer. The record holds an action before it runs. A memory operation is not an Action.
_Avoid_: call, command, tool call

**Approval**:
A request from a Bot's loop to the User it acts for, asking whether one action may run. The action runs on a Computer or calls an MCP server. The User answers Allow, Always allow, or Deny.
_Avoid_: permission, consent, confirmation (as the term)

**Rule**:
A lasting choice by a User that a kind of action always asks (Ask) or allows (Allow). Also called an Ask rule or an Allow rule, to tell it from a memory rule.
_Avoid_: policy, permission, setting, mode

**Memory entry**:
What a Bot keeps from a conversation: a memory rule or a note.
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
A Card with which a Bot asks the acting User for a Vault entry. The value goes to the Vault and never enters the Bot's context.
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
A conversation among any number of Users and Bots, created by a User. Users and Bots take part alike, and the Group is the shared record in which they coordinate: Tasks, handoffs, and approvals happen in it.
_Avoid_: channel, room, chat (unqualified), thread (as a container)

**Message**:
A unit of a Chat's or a Group's stream, written by a User or a Bot. Its content is text, and it can carry a File or a Card; any Message can carry a Thread.
_Avoid_: post, event, reply (as the unit)

**Thread**:
A single-level reply chain under a Message. Under a Task, it is the work log.
_Avoid_: nested thread, thread (as a Chat or Group)

**File**:
An image, document, or other artifact the Space holds for a Chat or Group. A File lives in the Space, whatever Computer produced it. A Message can carry a File, and a File belongs to the Chat or Group it was sent in.
_Avoid_: attachment, artifact, upload, block

**Page**:
A durable item a Bot authors for one User in a Chat: a report, memo, dashboard, or tracker with an id and title. The User owns it and controls its sharing; only the Bot changes its content, and each change appends a Page version. A Page is not a File.
_Avoid_: document, canvas, library item, client page (use view)

**Page version**:
One immutable copy of a Page's content, numbered from one and written only by the Page's Bot acting for its owner. A Page opens its current version; older versions are kept in the record but have no browser in the first release.
_Avoid_: revision, snapshot, draft

**Page Card**:
A Card that names a Page and the version its Message showed. The Card opens the Page's current version; it carries no Page content, and it is not a File.
_Avoid_: page link, document card, preview

**Library**:
The view of one Bot's Pages and the Files it delivered, grouped for a caller who can read them. A Library holds no record of its own; a pin belongs to the viewer's Library.
_Avoid_: library item, file manager, knowledge base, Space library

**Card**:
Structured content in a Message that is more than text: an approval request, a question, a page, a dashboard, a credential request.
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
A reusable set of instructions for how to do a task. A skill tells a Bot how and adds no authority. A skill is an instruction kept in the record, in a Space's library or a Bot's; a Plugin distributes it.
_Avoid_: recipe, playbook, macro, workflow

**Package index**:
An HTTPS directory with an `index.json` at its base that lists packages a Space may browse. An operator configures the indexes a Space reads.
_Avoid_: catalog, registry, store, marketplace

**Kernel**:
The fixed part of Neha that Plugins attach to: accounts and authority, the record, the composition of Plugins, the clock, and the Approval gate.
_Avoid_: core, platform, foundation, system

**Plugin**:
The unit of replaceability and of distribution. Every part of Neha outside the Kernel — model, tools, Bot loop, Group — is a Plugin, and a Plugin replaces any of them or adds to it. A Plugin a User installs is a package of tools, skills, and cards.
_Avoid_: extension, addon, integration, connector
