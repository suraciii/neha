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

The migration is in progress. `src/components/` and `src/lib/` still hold code
whose page has not moved yet; do not add files there — move the owning page as
you touch it. `src/generated/` keeps its exact path because `just wire-types`
compares it byte for byte.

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
