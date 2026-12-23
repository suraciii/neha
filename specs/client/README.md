# Client

## Why

Neha serves one web client over HTTP and WebSocket from Control Plane and Space origins so any browser opens a calm workspace immediately with zero install. Optional [Desktop](desktop.md), [Android](android.md), and [CLI](cli.md) clients connect to one or more Spaces across one or more Deployments without duplicating domain rules.

## Why this way

- **Origin-served web client**: Serving the web client from Control Plane and Space origins keeps cookies scoped, works offline without external CDNs, and guarantees client-server version alignment.
- **No client-side second Record**: Reading all persistent Space state from the Space's Record prevents split-brain sync bugs; only personal UI preferences live locally in the browser.
- **Calm, progressive surface**: Everyday Chat opens immediately; Boards, Plugins, Automations, Settings, and tool execution traces stay folded out of sight until asked for. Background processes appear only while they exist or run.
- **One responsive client across desktop and phone**: Wide screens pair roster, conversation, and optional Computer panel. Narrow screens show one surface at a time with predictable Back unwinding.
- **Console and Space view are separate surfaces**: One web client renders both. The Console serves a Deployment's Control Plane; a Space view serves one Space's work, settings, and administration.
- **One Hosted model**: Every Account on a Hosted Deployment has a Console for its Spaces, Account and security settings, and received Space invitations. This model stays the same whether the Deployment hosts one Space or many.
- **Entry by topology**: Single-origin Hosted opens its default Space view directly with the Console in the Account menu; multi-Space Hosted opens the Console at its root origin. A Local Deployment stays inside its Space view without a separate Console.
- **Personal Local edition**: A single-Member Local Deployment folds away multi-human collaboration controls in its Space views while keeping multi-Bot Groups, Threads, and Boards. A Local Space with more than one Member keeps every collaboration surface, and its Record and command surface stay identical to a Hosted Deployment.
- **One owner per object**: Account and Deployment settings belong to the Console on Hosted Deployments; Space settings, Space-scoped personal settings, and Space administration belong to the Space. The Console links to a Space's settings instead of duplicating them.
- **Administration is a capability**: In the Console, only an Operator sees Deployment administration; every other Account sees none. The Console MAY hide unavailable sections, and the Control Plane MUST still authorize every administrative action.

## Principles

- **Read-scoped visibility**: Only Chats, Groups, Boards, and Bots the signed-in User can read appear; read failures surface retryable errors and MUST NEVER masquerade as an empty Space.
- **Browser session and DOM isolation**: Host Session tokens stay strictly in `HttpOnly` cookies, never JavaScript state, storage, or URLs. Untrusted HTML and Bot Markdown are sanitized, and Sandboxed Pages run without Space or network access.
- **Capability-driven views**: Clients read Control Plane and Space bootstrap capabilities instead of guessing deployment topology from hostnames, and never leak sibling Space metadata or host paths.
- **Content-free push notifications**: Web Push is opt-in and sends content-free notices that open the destination without exposing work content on lock screens.
- **On-demand waiting sheet**: Waiting requests and unseen finished Tasks across Chats, Groups, and Boards stay out of permanent navigation. A compact roster entry appears while items wait or a Local Computer needs an update; the sheet answers requests in place and opens each update's Computer detail.
- **Background surfaces stay minimal and read-only**: Background process lists show status, copyable working directory and session/resume info, and stop—never a second terminal or command surface. A recognized coding agent session can also open a read-only conversation view, while detailed terminal output stays in the CLI and read visibility and stop authority stay in [Computer](../computer/README.md).
- **Computer maintenance stays in context**: One-click updates, live progress, and the owner's update policy live in the existing Computer panel and detail. A machine that cannot update itself names its Desktop or manual path; Neha adds no separate update console.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S5 · Open a Board when work grows](../USER-STORIES.md#s5--open-a-board-when-work-grows)
