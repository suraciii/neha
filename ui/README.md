# Browser client

The Solid client the Space serves at its own origin.

## Structure

The client is organized by [Feature-Sliced Design](https://fsd.how)'s minimal
layers, and only those:

- `src/app/` — the four entry points (`index.html`, `host.html`,
  `desktop.html`, `spaces.html`), the signed-in shell, the app model and global
  styles.
- `src/pages/` — page surfaces and the state they own; each page exposes one
  `index.ts`.
- `src/shared/` — transport, i18n, the UI kit and infrastructure, with no
  business rule.

`features/`, `entities/` and `widgets/` are deliberately absent: a layer is
created only when code is reused across pages and has a reason to change of its
own. Imports run one way, `app → pages → shared`; a page never imports another
page or `app`, and `shared` imports neither.

`@/` is the alias for `src/`. Import a page through its `index.ts`, a shared
UI component through its folder (`@/shared/ui/Icon`), the transport through its
segment API (`@/shared/api`), and a shared rule through its module folder
(`@/shared/lib/theme`). Each shared module has its own `index.ts` boundary so
the four client entries (`app`, `host`, `desktop`, `spaces`) keep their own
bundles; the language catalogs are split by surface as well, so an entry loads
only the copy it renders.

Every surface now lives in its page slice: `pages/chat` (the Chat, its
runtime, the Bot details panel and the chat rules), `pages/library`,
`pages/settings` (with its `reach` and `vault` rules and focused `ui/settings/`
sections), `pages/search`, `pages/boards` (Board and all-task surfaces), `pages/hosting`
(the Host pages the `host` entry and a SingleOrigin root render), `pages/setup`,
`pages/desktop-launcher` and `pages/spaces`; the shell's roster and
notification setting live in `app/shell/`. The transitional `src/components/`
and `src/lib/` directories are gone; only `src/novnc.d.ts` (an ambient shim for the
frame buffer client) and the cross-cutting style tests stay at the root.

`app/model/record.ts` is the app's record feed: the one subscription, the cursor
it resumes from, snapshot replay, calibration coalescing, the workspace load and
the session reset. It calls the Chat page's fold through `recordHooks`, so the
Chat never owns the connection. `pages/chat/model/runtime.ts` is the chat page's
runtime: the Conversations, the runs the page follows, the record-event fold
(the per-kind routing of `RecordEvent` and calibration's reads), the Cards that
wait for an answer, the Vault reads, the raising of the cross-page refresh
signals (whose stores `app/model/route.ts` owns) and the cross-page command
orchestration. The runtime forwards
rule and memory events to the Bot page model; that model refreshes the open
Bot's rules and memories and discards stale responses.
It also folds Bot access changes: a Bot another User shares opens the caller's
own Chat (`chat_open`), a non-owner reads the Bot page read-only, and only the
owner writes who else may use it (`bot_sharing`). `botPage.ts` owns the Bot
details read/write cycle, page generations, stale-response rejection and snapshot
adoption; `standingRuntime.ts` owns the Standing Work tab's reads, writes,
history and stale-page rejection; `paneHandoff.ts` owns the Chat panes that wait
for an app's teardown; `selectors.ts` owns the pure Chat and Group display
queries. The shell
creates the runtime in `App.tsx` with the stores, the route and the session it
owns, then creates the record feed from the runtime's `recordHooks`, and reaches
the chat only through the object it returns; the page's public API exports that
factory. `app/model/session.ts` owns the session
lifecycle: booting the Space, entering the signed-in workspace, leaving it when
the Space refuses the session, the connection's refusal handler and the effect
that lands the page on sign-in. `app/model/route.ts` owns the route: the view
and the surfaces over it, the phone's history steps and restore, the viewport,
the keyboard shortcuts, the focus each surface owes the next and the window
title. `App.tsx` is the composition root: it creates route → chat runtime →
record feed → session with the stores it owns and renders the shell over them.

Each page's `index.ts` is its public API: the barrels export only what the
shell or another surface reads (the page component, its root types and the
runtime factory), not the slice's model internals. `shared/lib/session/`
holds the session helpers both the shell and the chat runtime need (the record
cursor and what a refused session looks like), so a page never reads `app/`.
`src/generated/` keeps its exact path because `just wire-types` compares it byte
for byte. `src/test/fakeSpace/` keeps domain fixtures beside the shared fake Space;
the Vault domain owns its state, gates and command handlers while `FakeCommands`
keeps the exhaustive command dispatch.

## Verify

`pnpm --dir ui run fsd` runs the official FSD linter (Steiger) with the client's
config (`ui/steiger.config.js`); `just ui-check` and `just ci` run it beside
`check` and `build`. The config keeps the public-API and import rules for every
slice; test files are excluded from the sidestep rule because a `vi.mock` has
to name the concrete module it replaces.

The tree stays at the minimal layers (`app`, `pages`, `shared`). No
`features/` or `entities/` slice has been created: after the migration no
cross-slice rule is duplicated or shared, so none of them earns the extraction
rule yet. Add one only when the same focused code is used in several places
now and has an independent reason to change.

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
