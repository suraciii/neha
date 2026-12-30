# Interactive visuals (`present_widget`)

Use `present_widget` to show an inline, interactive HTML/SVG/JS visual directly
in chat when direct manipulation, live charts, or spatial diagrams make an idea
instantly clearer than prose.

## Pick the smallest surface

- **Plain Markdown** — explanations, short tables, fenced code blocks.
- **`present_card`** — static structured summaries, KPIs, badges, meters, tabs.
- **`present_widget`** — interactive explainers, calculators, sliders, live
  charts, SVG diagrams/timelines/flowcharts, math visualizers, side-by-side
  comparisons.
- **Standalone Page** — long-lived documents or reports to keep and share
  (Users can also promote any widget to a Page in one click).

Usually emit one widget per reply. Always write a short, accurate `description`
(1-2 sentences): text-only channels, CLI views, search, and future turns read
`description` instead of HTML.

## Offline zero-network sandbox

Every widget runs in an opaque zero-network iframe (`connect-src 'none'`).

- **Never** load external scripts, CDN URLs, Google Fonts, or remote images
  (`<script src="https://...">`, `<link href="https://...">`, `@import url(...)`).
- Declare only bundled offline libraries you actually use in `libs`:
  - `"chart.js"` — `window.Chart`
  - `"katex"` — `window.katex` (stylesheet auto-injected)
  - `"d3"` — `window.d3`
- Keep payloads compact (<= 128 KiB, one focused visual per call—for large multi-panel docs, write HTML in parts via `write_file(append: true)` and `neha page save`). Pass an HTML fragment (<style>...) or full document; Neha wraps fragments automatically.

## Visual craft (`theme: "app"`)

With `theme: "app"` (default), Neha injects `neha-widget-base.css` so widgets
automatically match the User's light or dark theme and Neha's editorial
paper-and-ink aesthetic. Set `theme: "isolated"` only for a custom dark
simulator or full-canvas graphic that intentionally owns its entire palette.

### 1. Diagram-first, prose as annotation

- **Concepts, concurrency, architectures, state machines, and causal flows must
  use an inline `<svg class="diagram" viewBox="...">`** with clear lanes/nodes,
  `<defs><marker>` directed arrows, and interactive highlight states.
- **Never fake a diagram with plain text boxes and Unicode arrows (`↓`, `→`).**
- Keep copy brief: one takeaway per callout or caption; let the visual carry
  the structure.

### 2. Pick the right visual form

- **Concept / flow / architecture / memory order / state** → Inline `<svg>`
- **Statistical series / curves / distributions** → `libs: ["chart.js"]`
  (re-style axes/grid on `window.neha.onThemeChange`)
- **Force graphs / trees / custom geometry** → `libs: ["d3"]` or `<canvas>`
- **Math equations** → `libs: ["katex"]`
- **Small ranked bars / step flows** → Built-in CSS `.bench` / `.timeline`

### 3. Paper-and-ink surfaces, tints, and built-in primitives

Paper-and-ink restraint means **neutral paper structure + soft 5–10% semantic
tints**, not stark black-and-white wireframes:

- **Surfaces & ink**: `var(--ground)`, `var(--surface)` (`.panel` default),
  `var(--raised)`, `var(--sunk)`, `var(--ink)`, `var(--ink-2)`, `var(--ink-3)`,
  `var(--line)`, `var(--shadow-sm)`
- **Adaptive diagram tints** (light & dark WCAG AA):
  `--tint-{blue,teal,green,amber,rose,purple}-{bg,line,ink}`. Limit each widget
  to 2–3 tint hues (e.g., blue vs teal for two threads/sides; amber/rose
  for warnings/conflicts; green for valid/synced paths). Fill nodes and
  callouts with `*-bg` + `*-line` instead of harsh hollow colored outlines.
- **Chart palette**: `var(--chart-1)` through `var(--chart-8)`
- **Built-in components**:
  - `.seg` — segmented control track; mark the active button with
    `aria-pressed="true"` or `.is-active`
  - `.callout` + `.callout--info` / `--success` / `--warning` / `--danger` —
    soft-tinted takeaway strip
  - `.badge` + `.badge--blue` / `--teal` / `--green` / `--amber` / `--rose` /
    `--purple` — compact status/role pills
  - `.panel` (+ `.panel--raised`), `.row`, `.grid`, `.kpi-label`, `.kpi-value`,
    `.tabular`, `.bench` (`.bench-row`/`.bench-track`/`.bench-fill`),
    `.timeline` (`.timeline-item`)
  - Inline `<code>` renders as a subtle chip automatically.

### 4. Controls, layout, and CJK typography

- **Do not duplicate the card header, outer border, or title** — Neha already
  renders the frame, title, Expand, Save as Page, and Export controls.
- Keep controls to **one compact top bar**: use `.seg` for the primary switch
  and subordinate chips/sliders beside it. Never stack two competing rows of
  identical boxy `<button>` toggles.
- For Chinese/CJK text, keep labels concise, leave letter-spacing closed, wrap
  identifiers in `<code>`, and use `.tabular` for numbers.
- Design for ~680px desktop inner width and reflow cleanly down to 320px with
  zero horizontal scroll (`viewBox` on SVGs, wrapping `.row`/`.grid`).

### 5. Pre-flight anti-slop check

- No duplicated title, card border, or fake toolbar.
- No text-box + Unicode arrow (`↓`/`→`) wireframe where an `<svg>` belongs.
- No harsh hollow colored outlines on white; use `.callout--*` or `--tint-*`.
- No competing rows of identical plain `<button>` toggles; use `.seg`.
- No hardcoded `#000`/`#fff` fills or strokes that break in dark theme.
- Zero external URLs (`https://...`).

## Host bridge (`window.neha`)

- `window.neha.theme` / `window.neha.onThemeChange(cb)` — current `"light"` or
  `"dark"` theme and live switch subscription.
- `window.neha.resize(heightPx)` — optional height hint (auto-measured by
  `ResizeObserver`, clamped 120–560px inline).
- `window.neha.proposeMessage(text)` — propose a follow-up message shown in an
  explicit plaintext confirmation bar before sending.
- `window.neha.copy(text)` — copy text to clipboard.
- `window.neha.download(filename, content, mimeType)` — save `.csv`/`.json`/
  `.txt`/`.md` data.
- `window.neha.openLink(url)` — open a safe `https://` URL in a new tab.
