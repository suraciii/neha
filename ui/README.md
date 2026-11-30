# Browser client

The Solid client the Space serves at its own origin.

## Structure

The client is organized by [Feature-Sliced Design](https://fsd.how)'s minimal
layers, and only those:

- `src/app/` — the three entry points, the signed-in shell, global styles.
- `src/pages/` — page surfaces and the state they own; each page exposes one
  `index.ts`.
- `src/shared/` — transport, i18n, the UI kit and infrastructure, with no
  business rule.

`features/`, `entities/` and `widgets/` are deliberately absent: a layer is
created only when code is reused across pages and has a reason to change of its
own. Imports run one way, `app → pages → shared`; a page never imports another
page or `app`, and `shared` imports neither.

`@/` is the alias for `src/`. Import a page through its `index.ts` and a shared
UI component through its folder (`@/shared/ui/Icon`). Shared modules are
imported by segment path (`@/shared/api/ws`, `@/shared/lib/theme`): the client
builds three entries (`app`, `desktop`, `spaces`), so one segment barrel would
pull unused code into the two smaller ones.

The migration is in progress. The chat page owns its model, its state and the
surface it renders (`src/pages/chat`), including the approval, Run, Card,
Computer and screen rules its components read; the library page owns the
Integrations and Skills surfaces, their lists, commands, browse pages and the
server sign-in they poll (`src/pages/library`). The app shell keeps the
connection, the session, the route, and the record effects that decide what a
page shows or re-reads. Every surface now lives in its page slice: `pages/chat` (the Chat, its runtime,
the Bot details panel and the chat rules), `pages/library`, `pages/settings`
(with its `reach` and `vault` rules), `pages/search`, `pages/setup`,
`pages/desktop` and `pages/spaces`; the shell's roster and notification setting
live in `app/ui/`. The transitional `src/components/` and `src/lib/` directories
are gone. Only `src/novnc.d.ts` (an ambient shim for the frame buffer client)
and the cross-cutting style tests stay at the root.

`pages/chat/model/runtime.ts` is the chat page's runtime: the Conversations, the
runs the page follows, the record-event fold, the Cards that wait for an answer,
the Vault reads, the Bot page, rules and memories, and the chat display
selectors. The shell creates it in `App.tsx` with the stores, the route and the
session it owns, and reaches the chat only through the object it returns; the
page's public API exports that factory. `app/model/session.ts` owns the
session lifecycle: booting the Space, entering the signed-in workspace, leaving
it when the Space refuses the session, the connection's refusal handler and the
effect that lands the page on sign-in. `app/model/route.ts` owns the route: the
view and the surfaces over it, the phone's history steps and restore, the
viewport, the keyboard shortcuts, the focus each surface owes the next and the
window title. `App.tsx` is the composition root: it creates route → chat
runtime → session with the stores it owns and renders the shell over them.
Each page's `index.ts` is its public API: the barrels export only what the
shell or another surface reads (the page component, its root types and the
runtime factory), not the slice's model internals. `shared/lib/session.ts`
holds the session helpers both the shell and the chat runtime need (the record
cursor and what a refused session looks like), so a page never reads `app/`. The chat page's only remaining import from those directories is
`SetupView` in `pages/chat/ui/ChatPage.tsx`, which moves with the setup page.
`src/generated/` keeps its exact path because `just wire-types` compares it byte
for byte.

## Develop

Start a Space in one terminal:

```bash
export NEHA_HOME="$HOME/.local/share/neha/dev"
cargo run --bin neha -- serve
```

Start the client dev server in another:

```bash
pnpm --dir ui install --frozen-lockfile
NEHA_SPACE='http://neha-<hash>.localhost:7337' pnpm --dir ui dev
```

Use the browser URL `neha serve` prints. The Vite server listens on that hostname at port 5173 and proxies `/api` and its WebSocket to the Space. Open `http://neha-<hash>.localhost:5173` and use the browser invitation.

## Build

```bash
pnpm --dir ui build
```

`neha serve` serves `ui/dist` by default. Pass `--ui <directory>` or set `NEHA_UI_DIR` to serve another build.

## Live updates

The client loads its view, then follows the record over the same WebSocket from a cursor. The cursor lives in local storage, so a reload resumes instead of replaying the whole record. Chat, File, Run, and preview changes arrive as record events; the client does not poll.

## Language

The client supports English (en-US) and Simplified Chinese (zh-CN). The switch lives on the sign-in card, the setup header, the Chat list footer, and the Chat header. The first visit follows the browser language; the chosen locale is kept in local storage and never changes the record.

## Format and lint

[Biome](https://biomejs.dev) checks formatting, import order, and lint rules.
Its configuration is `ui/biome.jsonc`; the generated wire types under
`src/generated` are excluded because `just wire-types` compares them byte for
byte.

```bash
pnpm --dir ui run check                    # check only
pnpm --dir ui exec biome check --write .   # apply formatting and safe fixes
```

## Test

```bash
pnpm --dir ui test
pnpm --dir ui run check
```

The repository gate runs both through `just ci`.
