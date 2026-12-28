# Browser client

The Solid client the Space serves at its own origin (shared by Web, Desktop, and Android).

## Structure

The client enforces [Feature-Sliced Design](https://fsd.how)'s five-layer hierarchy (`app -> pages -> widgets -> entities -> shared`) via Steiger (`ui/steiger.config.js`, run by `just ui-check` and `just ci`):

- `src/app/` — entry modules (`index.tsx`, `console.tsx`, `desktop.tsx`, `spaces.tsx`, `companion-orb.tsx`, `companion-bar.tsx`, `companion-picker.tsx`, paired with root `ui/*.html` shells), signed-in shell, connection/session/route composition root, and global styles.
- `src/pages/` — page slices (`chat`, `library`, `settings`, `search`, `boards`, `companion-orb`, `companion-picker`, `companion-bar`, `console`, `desktop-launcher`, `spaces`, `vault`); each exposes a single public `index.ts` barrel and never imports another page or `app`.
- `src/widgets/` — cross-page domain composites (`answer-cards`, `background-processes`, `computer-update`, `message-files`, `page-viewer`, `provider-connect`, `space-switcher`, `task-card-menu`, `task-form-sheet`, `view-card`); each exposes a single public `index.ts` barrel and may import from `entities/` and `shared/` only.
- `src/entities/` — shared domain UI (`bot`, `file`, `provider-model`, `usage`, `vault`); each exposes a single public `index.ts` barrel and may import from `shared/` only.
- `src/shared/` — HTTP transport (`@/shared/http`), WebSocket and wire transport (`@/shared/api`), desktop bridge (`@/shared/desktop`), i18n, browser-local dictation and device voice preferences (`@/shared/dictation`), server-backed voice and read-aloud (`@/shared/voice`), domain-free UI primitives (`@/shared/ui/*`, strictly `@layer primitives` with zero domain imports), and pure helpers (`@/shared/lib/*`).

`features/` is omitted until cross-page user-action slices need an independent layer. Each entry keeps its own bundle and split language catalog. `src/generated/` is generated from Rust by `just wire-types` and must never be edited by hand.

## Develop

Start a Space in one terminal:

```bash
export NEHA_HOME="$HOME/.local/share/neha/dev"
cargo run --bin neha -- serve
```

Start the client dev server in another using the browser URL `neha serve` prints:

```bash
pnpm --dir ui install --frozen-lockfile
NEHA_SPACE='http://neha-<hash>.localhost:7337' pnpm --dir ui dev
```

Vite listens on that hostname at port 5173 and proxies `/api` and WebSocket traffic to the Space.

## Build, lint, and test

```bash
pnpm --dir ui build                        # output to ui/dist (override with --ui or NEHA_UI_DIR)
pnpm --dir ui run check                    # biome + tsc + vitest (style/theme/font/route invariants)
pnpm --dir ui run fsd                      # Steiger FSD architecture lint
pnpm --dir ui exec biome check --write .   # apply formatting and safe fixes
```

The repository gate runs all of these through `just ui-check` and `just ci`.
