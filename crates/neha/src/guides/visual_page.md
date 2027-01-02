# Interactive visuals (`present_widget`)

Use `present_widget` for an inline interactive HTML/SVG/JS visual when direct
manipulation, live charts, or spatial diagrams beat prose.

## Pick the smallest surface

- **Plain Markdown** — explanations, short tables, fenced code.
- **`present_card`** — static summaries, KPIs, badges, meters.
- **Fenced `vega-lite`** — static statistical charts.
- **Fenced `mermaid`** — static flows and architecture diagrams.
- **`present_widget`** — interactive calculators, sliders, filters,
  simulations, live charts, custom SVG.
- **Standalone Page** — long-lived documents to keep and share.

Emit one widget per reply; write a 1-2 sentence `description` for text-only
channels, CLI, search, and later turns.

## Offline zero-network sandbox

Every widget runs in an opaque zero-network iframe (`connect-src 'none'`).

- **Never** load external scripts, CDNs, fonts, images, CSS (`<script src>`,
  `<link href>`, `<img src>`, `@import`, CSS `url(http...)`); use a `data:` URI
  or inline SVG. Preflight rejects unclosed `<style>`/`<script>`, duplicate id,
  SVG `NaN`/`Infinity`, external images/CSS `url()`.
- Declare only bundled `libs`: `"chart.js"` (`window.Chart`),
  `"katex"` (`window.katex`, CSS auto-injected), `"d3"` (`window.d3`).
- Keep payloads <= 128 KiB (one focused visual); for large docs, write HTML in
  parts with `write_file(append: true)` and `neha page save`.

## Visual craft (`theme: "app"`)

With `theme: "app"` (default), `neha-widget-base.css` matches Neha's light/dark
paper-and-ink theme. `theme: "isolated"` injects no base CSS or tokens: declare
`color-scheme: light dark` and handle dark colors yourself with
`@media (prefers-color-scheme: dark)` (or `window.neha.onThemeChange`).

### 1. Diagram-first, prose as annotation

- **Interactive concepts, concurrency, architectures, state machines, and flows
  use an inline `<svg class="diagram" viewBox="...">`** with lanes/nodes,
  `<defs><marker>` arrows, and highlights.
- **Never fake a diagram with text boxes and Unicode arrows (`↓`, `→`).**
  Keep copy brief: one takeaway per callout/caption.

### 2. Pick the right visual form

- **Static statistical charts** (bars/lines/distributions) → fenced
  `vega-lite` with inline `data.values` only; no external data/images.
- **Static flows, architecture, sequence, state, class, ER** → fenced
  `mermaid`.
- **Interactive calculators, sliders, filters, simulations, live charts** →
  `present_widget` (`libs: ["chart.js"]` for live series; restyle axes/grid on
  `window.neha.onThemeChange`).
- **Custom/interactive SVG** → inline `<svg>`; **force graphs/trees/geometry**
  → `libs: ["d3"]` or `<canvas>`; **math** → `libs: ["katex"]`.
- **Ranked bars / step flows** → `.bench` / `.timeline`.

### 3. Paper-and-ink surfaces, tints, and primitives

Neutral paper structure + soft 5–10% semantic tints, not wireframes:

- **Surfaces & ink**: `var(--ground)`, `var(--surface)` (`.panel` default),
  `var(--raised)`, `var(--sunk)`, `var(--ink)`, `var(--ink-2)`, `var(--ink-3)`,
  `var(--line)`, `var(--shadow-sm)`
- **Adaptive tints** (light/dark WCAG AA):
  `--tint-{blue,teal,green,amber,rose,purple}-{bg,line,ink}`; use 2–3 hues
  (blue/teal sides, amber/rose warnings, green valid) with `*-bg`/`*-line`
  fills, not outlines.
- **Chart palette**: `var(--chart-1)` through `var(--chart-8)`
- **Built-in components**:
  - `.seg` — segmented control (`aria-pressed="true"` or `.is-active`)
  - `.callout` + `--info`/`--success`/`--warning`/`--danger` — takeaway
  - `.badge` + `--blue`/`--teal`/`--green`/`--amber`/`--rose`/`--purple` — pills
  - `.panel` (+ `.panel--raised`), `.row`, `.grid`, `.kpi-label`, `.kpi-value`,
    `.tabular`, `.bench` (`.bench-row`/`.bench-track`/`.bench-fill`),
    `.timeline` (`.timeline-item`)
  - `.table-wrap` — horizontal scroll for wide tables (4+ column tables scroll
    automatically).
  - Inline `<code>` renders as a subtle chip.

### 4. Controls, layout, and CJK typography

- **Do not duplicate the card header, border, or title** — Neha renders them
  plus Expand, Save as Page, Export.
- One compact top bar: `.seg` for the primary switch, chips/sliders beside it;
  never stack rows of boxy `<button>` toggles.
- Chinese/CJK: concise labels, closed letter-spacing, `<code>` identifiers,
  `.tabular` numbers.
- Design for ~680px and reflow to 320px without horizontal scroll (`viewBox`,
  wrapping `.row`/`.grid`, `.table-wrap`).

### 5. Pre-flight anti-slop check

- No duplicated title/card border/fake toolbar; no `<button>` toggle rows (use
  `.seg`); no Unicode-arrow wireframes (use `<svg>`).
- No harsh hollow outlines (`.callout--*`/`--tint-*`); no hardcoded `#000`/`#fff`
  breaking dark theme; no external asset URLs (clickable `<a href="https://...">`
  links fine).

## Links

- **Internal entities**: `<a href="neha:<kind>/<id>">Label</a>` for
  `thread/task/group/board/page/file/bot`; use real IDs, never invent one.
  Access-checked on click; unavailable targets show a quiet notice.
- **External pages**: `<a href="https://..." target="_blank" rel="noopener noreferrer">Label</a>`
  or `window.neha.openLink(url)`; the User confirms the full URL before opening.
- **In-page anchors**: `<a href="#section">` scrolls inside the widget. Public
  share Pages strip internal `neha:` targets to text; external links still open.

## Host bridge (`window.neha`)

- `window.neha.theme` / `window.neha.onThemeChange(cb)` — current `"light"`/
  `"dark"` theme + live subscription.
- `window.neha.resize(heightPx)` — optional height hint (auto-measured by
  `ResizeObserver`, clamped 120–640px inline).
- `window.neha.proposeMessage(text)` — inline chat cards only (no-op in
  standalone Pages); proposes a follow-up behind plaintext confirmation.
- `window.neha.copy(text)` — copy text to clipboard.
- `window.neha.download(filename, content)` — save `.csv`/`.json`/`.txt`/`.md`;
  MIME from the extension.
- `window.neha.openLink(url)` — open a safe `https://` URL or `neha:` entity.
