# Client

## Why

Neha serves one web client over HTTP and WebSocket from Control Plane and Space origins so any browser opens a calm workspace immediately with zero install. Optional [Desktop](desktop.md), [Android](android.md), and [CLI](cli.md) clients connect to one or more Spaces across one or more Deployments without duplicating domain rules.

## Why this way

- **Origin-served web client**: Serving the web client from Control Plane and Space origins keeps cookies scoped, works offline without external CDNs, and guarantees client-server version alignment.
- **No client-side second Record**: Reading all persistent Space state from the Space's Record and projections prevents split-brain sync bugs; only personal UI preferences live locally in the browser.
- **Calm, progressive surface**: Everyday Chat opens immediately; Boards, Plugins, Automations, Settings, and tool execution traces stay folded out of sight until asked for. Background processes appear only while they exist or run.
- **One responsive client across desktop and phone**: Wide screens pair roster, conversation, and optional Computer panel. Narrow screens show one surface at a time with predictable Back unwinding.
- **Console and Space view are separate surfaces**: One web client renders both. The Console serves a Deployment's Control Plane; a Space view serves one Space's work, settings, and administration.
- **One Hosted model**: Every Account on a Hosted Deployment has a Console for its Spaces, Account and security settings, and received Space invitations. This model stays the same whether the Deployment hosts one Space or many.
- **Entry by topology**: Single-origin Hosted opens its default Space view directly with the Console in the Account menu; multi-Space Hosted opens the Console at its root origin. A Local Deployment stays inside its Space view without a separate Console.
- **One owner per object**: Account and Deployment settings belong to the Console on Hosted Deployments; Space settings, Space-scoped personal settings, and Space administration belong to the Space. The Console links to a Space's settings instead of duplicating them.
- **Administration is a capability**: In the Console, only an Operator sees Deployment administration; every other Account sees none. The Console MAY hide unavailable sections, and the Control Plane MUST still authorize every administrative action.

## Principles

- **Read-scoped visibility**: Only Chats, Groups, Boards, and Bots the signed-in User can read appear; read failures surface retryable errors and MUST NEVER masquerade as an empty Space.
- **Browser session and DOM isolation**: Host Session tokens stay strictly in `HttpOnly` cookies, never JavaScript state, storage, or URLs. Untrusted HTML and Bot Markdown are sanitized, and Sandboxed Pages run without Space or network access.
- **Capability-driven views**: Clients read Control Plane and Space bootstrap capabilities instead of guessing deployment topology from hostnames, and never leak sibling Space metadata or host paths.
- **Content-free push notifications**: Web Push is opt-in and sends content-free notices that open the destination without exposing work content on lock screens.
- **Background read scope**: only the User who authorized a background process, and still reads its Conversation, sees its terminal or command. A Computer's owner sees only a resource line, and Space administration never reveals another member's terminal.
- **Background controls stay minimal**: the terminal is a read-only snapshot. A Computer's owner can stop another member's process but cannot inspect it, and the Bot's owner can stop a process once the User who started it lost Bot access.

## Gaps

- Remote keyboard/mouse control is available only on worker-backed Hosted Computers; composed IME text input does not yet reach controlled Screens.
- Received Space invitations in the Console are not yet implemented; Accounts join another Space through an invitation link.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S5 · Open a Board when work grows](../USER-STORIES.md#s5--open-a-board-when-work-grows)
