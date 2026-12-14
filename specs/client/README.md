# Client

## Why

Neha serves one Space-hosted web client over HTTP and WebSocket so any browser—on desktop, tablet, or phone—opens a calm workspace immediately with zero client install. Optional [Desktop](desktop.md), [Android](android.md), and [CLI](cli.md) clients wrap or complement the same Space without duplicating domain rules.

## Why this way

- **Space-served canonical origin**: Serving the web client from the Space's own origin keeps browser cookies tightly scoped, works offline/locally without external CDNs, and guarantees version alignment between client and server.
- **No client-side second Record**: Reading all persistent Space state from the Space's Record and projections prevents split-brain sync bugs; only personal UI preferences live locally in the browser.
- **Calm, progressive surface**: Everyday Chat opens immediately; Boards, Plugins, Automations, Settings, and tool execution traces stay folded out of sight until asked for. Background processes appear only while they exist or run.
- **One responsive client across desktop and phone**: Wide screens pair roster, conversation, and optional Computer panel. Narrow screens show one surface at a time with predictable Back unwinding.

## Surfaces

One browser client build serves two surfaces. Client remains the delivery layer for the Web, Desktop, Android, and CLI clients.

- **Console**: The Control Plane's browser surface for every Account, showing Your Spaces, account and security settings, and received Space invitations.
- **Console administration**: An Operator sees Administration for the Deployment. A Member sees none.
- **Space client**: The work surface of one Space. It shows that Space's Chat, Boards, Settings, and Space-scoped administration.
- **Administration is a capability**: The Console MAY hide a section. The server MUST still authorize every administrative command.
- **One owner per object**: Account and Deployment settings belong to the Console; Space settings and Space administration belong to the Space.
- **Link, do not duplicate**: The Console links to a Space's administration instead of duplicating it.
- **Everyday Space first**: A single-origin Deployment opens its default Space directly. The Console remains reachable from the account menu.

## Principles

- **Read-scoped visibility**: Only Chats, Groups, Boards, and Bots the signed-in User can read appear; read failures surface retryable errors and MUST NEVER masquerade as an empty Space.
- **Browser session and DOM isolation**: Host Session tokens stay strictly in `HttpOnly` cookies, never JavaScript state, storage, or URLs. Untrusted HTML and Bot Markdown are sanitized, and Sandboxed Pages run without Space or network access.
- **Capability-driven views**: Clients read Control Plane and Space bootstrap capabilities instead of guessing deployment topology from hostnames, and never leak sibling Space metadata or host paths.
- **Content-free push notifications**: Web Push is opt-in and sends content-free notices that open the destination without exposing work content on lock screens.
- **Background read scope**: only the User who authorized a background process, and still reads its Conversation, sees its terminal or command. A Computer's owner sees only a resource line, and Space administration never reveals another member's terminal.
- **Background controls stay minimal**: the terminal is a read-only snapshot. A Computer's owner can stop another member's process but cannot inspect it, and the Bot's owner can stop a process once the User who started it lost Bot access.

## Gaps

- Remote keyboard/mouse control is available only on worker-backed Hosted Computers; composed IME text input does not yet reach controlled Screens.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S5 · Open a Board when work grows](../USER-STORIES.md#s5--open-a-board-when-work-grows)
