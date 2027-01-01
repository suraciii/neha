# Interactive visuals (`present_widget`)

Use `present_widget` for an inline interactive HTML/SVG/JS visual when direct
manipulation, live charts, or spatial diagrams beat prose.

## Pick the smallest surface

- **Plain Markdown** — explanations, short tables, fenced code.
- **`present_card`** — static summaries, KPIs, badges, meters.
- **`present_widget`** — explainers, calculators, sliders, charts, SVG
  diagrams/timelines/flowcharts, math, comparisons.
- **Standalone Page** — long-lived documents to keep and share (one-click
  promote from any widget).

Usually emit one widget per reply. Write a short, accurate `description`
(1-2 sentences): text-only channels, CLI, search, and later turns read it
instead of HTML.

## Offline zero-network sandbox

Every widget runs in an opaque zero-network iframe (`connect-src 'none'`).

- **Never** load external scripts, CDNs, Google Fonts, or remote images
  (`<script src="https://...">`, `<link href="https://...">`, `@import url(...)`).
- Declare only bundled offline `libs` you use: `"chart.js"` (`window.Chart`),
  `"katex"` (`window.katex`, CSS auto-injected), `"d3"` (`window.d3`).
- Keep payloads compact (<= 128 KiB, one focused visual). For large docs, write
  HTML in parts via `write_file(append: true)` and `neha page save`. Fragments
  are wrapped automatically.

## Visual craft (`theme: "app"`)

With `theme: "app"` (default), `neha-widget-base.css` matches the User's
light/dark theme and Neha's paper-and-ink aesthetic. Use `theme: "isolated"`
only for a custom palette.

### 1. Diagram-first, prose as annotation

- **Concepts, concurrency, architectures, state machines, and flows use an
  inline `<svg class="diagram" viewBox="...">`** with lanes/nodes,
  `<defs><marker>` arrows, and interactive highlights.
- **Never fake a diagram with text boxes and Unicode arrows (`↓`, `→`).**
- Keep copy brief: one takeaway per callout or caption.

### 2. Pick the right visual form

- **Concepts / flows / architecture / state / memory** → inline `<svg>`
- **Statistical series / curves / distributions** → `libs: ["chart.js"]`
  (restyle axes/grid on `window.neha.onThemeChange`)
- **Force graphs / trees / geometry** → `libs: ["d3"]` or `<canvas>`
- **Math equations** → `libs: ["katex"]`
- **Ranked bars / step flows** → `.bench` / `.timeline`

### 3. Paper-and-ink surfaces, tints, and primitives

Neutral paper structure + soft 5–10% semantic tints, not stark wireframes:

- **Surfaces & ink**: `var(--ground)`, `var(--surface)` (`.panel` default),
  `var(--raised)`, `var(--sunk)`, `var(--ink)`, `var(--ink-2)`, `var(--ink-3)`,
  `var(--line)`, `var(--shadow-sm)`
- **Adaptive tints** (light & dark WCAG AA):
  `--tint-{blue,teal,green,amber,rose,purple}-{bg,line,ink}`. Use 2–3 hues
  (blue/teal for sides; amber/rose for warnings; green for valid). Fill
  nodes/callouts with `*-bg` + `*-line`, not harsh outlines.
- **Chart palette**: `var(--chart-1)` through `var(--chart-8)`
- **Built-in components**:
  - `.seg` — segmented control; active: `aria-pressed="true"` or `.is-active`
  - `.callout` + `--info` / `--success` / `--warning` / `--danger` — takeaway strip
  - `.badge` + `--blue` / `--teal` / `--green` / `--amber` / `--rose` /
    `--purple` — compact pills
  - `.panel` (+ `.panel--raised`), `.row`, `.grid`, `.kpi-label`, `.kpi-value`,
    `.tabular`, `.bench` (`.bench-row`/`.bench-track`/`.bench-fill`),
    `.timeline` (`.timeline-item`)
  - Inline `<code>` renders as a subtle chip.

### 4. Controls, layout, and CJK typography

- **Do not duplicate the card header, border, or title** — Neha renders them
  plus Expand, Save as Page, and Export.
- Keep controls to **one compact top bar**: `.seg` for the primary switch and
  chips/sliders beside it. Never stack two rows of boxy `<button>` toggles.
- For Chinese/CJK, keep labels concise, letter-spacing closed, identifiers in
  `<code>`, and `.tabular` for numbers.
- Design for ~680px desktop and reflow to 320px without horizontal scroll
  (`viewBox` on SVGs, wrapping `.row`/`.grid`).

### 5. Pre-flight anti-slop check

- No duplicated title, card border, or fake toolbar.
- No text-box + Unicode arrow wireframe where an `<svg>` belongs.
- No harsh hollow colored outlines; use `.callout--*` or `--tint-*`.
- No rows of plain `<button>` toggles; use `.seg`.
- No hardcoded `#000`/`#fff` fills or strokes that break in dark theme.
- No external asset URLs; clickable `<a href="https://...">` links are allowed.

## Links

- **Internal entities**: `<a href="neha:<kind>/<id>">Label</a>` for
  `thread/task/group/board/page/file/bot`. Use real IDs from tool results; never
  invent an ID. Clicks open the entity after its access check; unavailable
  targets show a quiet notice.
- **External pages**: `<a href="https://..." target="_blank" rel="noopener noreferrer">Label</a>`
  or `window.neha.openLink(url)`. The User confirms the full URL before opening.
- **In-page anchors**: `<a href="#section">` scrolls inside the widget.
- Public share Pages strip internal `neha:` targets to text; external links
  still open.

## Host bridge (`window.neha`)

- `window.neha.theme` / `window.neha.onThemeChange(cb)` — current `"light"`/
  `"dark"` theme and live subscription.
- `window.neha.resize(heightPx)` — optional height hint (auto-measured by
  `ResizeObserver`, clamped 120–640px inline, capped to viewport height).
- `window.neha.proposeMessage(text)` — propose a follow-up message behind an
  explicit plaintext confirmation bar.
- `window.neha.copy(text)` — copy text to clipboard.
- `window.neha.download(filename, content, mimeType)` — save `.csv`/`.json`/
  `.txt`/`.md` data.
- `window.neha.openLink(url)` — open a safe `https://` URL or `neha:` entity.
