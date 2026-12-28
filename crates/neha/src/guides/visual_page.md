# Interactive visuals (`present_widget`)

Use `present_widget` to show an inline, interactive HTML/CSS/JS visual or
mini-tool directly in the conversation when direct manipulation, live charts,
or custom visual geometry makes the answer much clearer than prose.

## Pick the smallest surface

- **Plain Markdown** — explanations, short tables, fenced code blocks.
- **`present_card`** — static structured summaries, KPI metrics, badges,
  progress meters, tabs, or collapsible lists. No JavaScript needed.
- **`present_widget`** — interactive calculators, sliders, parameter explorers,
  filterable/sortable tables, live charts, SVG diagrams/timelines/flowcharts,
  math visualizers, or quick side-by-side comparisons.
- **Standalone Page** — long-lived documents, reports, or anything the User
  wants to keep and share via a link (Users can also promote any widget to a
  Page in one click).

Avoid emitting more than one widget per reply unless comparing two distinct
visuals. Always write a short, accurate `description` (1-2 sentences): text-only
channels, CLI views, search, and future turns read `description` instead of HTML.

## Offline zero-network sandbox

Every widget runs inside a strict zero-network iframe (`connect-src 'none'`).

- **Never** load external scripts, CDN URLs, Google Fonts, or remote images
  (`<script src="https://...">`, `<link href="https://...">`, `@import url(...)`).
- Declare only the bundled offline libraries you actually use in `libs`:
  - `"chart.js"` — exposes `window.Chart`
  - `"katex"` — exposes `window.katex` (bundled stylesheet is auto-injected)
  - `"d3"` — exposes `window.d3`
- For everything else, use inline `<svg>`, `<canvas>`, CSS, and vanilla JS.
- Keep the payload compact (`<= 128 KiB`). You may pass either an HTML fragment
  (`<style>...</style><div>...</div><script>...</script>`) or a full document;
  Neha wraps fragments automatically.

## Neha paper-and-ink craft (`theme: "app"`)

With the default `theme: "app"`, Neha injects `neha-widget-base.css` so your
widget inherits the User's active light or dark theme automatically:

- Surfaces & ink: `var(--ground)`, `var(--raised)`, `var(--ink)`,
  `var(--ink-2)`, `var(--ink-3)`, `var(--line)`
- Semantic accents: `var(--accent)`, `var(--success)`, `var(--warning)`,
  `var(--danger)`
- Chart palette: `var(--chart-1)` through `var(--chart-8)`
- Typography: `var(--font-sans)`, `var(--font-mono)`; use
  `font-variant-numeric: tabular-nums` for numbers and KPIs.

Design rules:

- **Do not duplicate the card header, outer border, or title** — Neha already
  renders the frame, title, Expand, Save as Page, and Export controls.
- Start immediately with clean controls or visual content. Favor whitespace,
  clear visual hierarchy, and crisp monochrome-plus-semantic-accent restraint
  over neon gradients or decorative clutter.
- Layout responsively (`max-width: 100%`, wrap flex/grid rows cleanly down to
  320px wide).
- Set `theme: "isolated"` only when the visual intentionally owns its entire
  canvas and color palette (for example a dark simulator or custom graphic).

## Host bridge (`window.neha`)

- `window.neha.theme` — current `"light"` or `"dark"` theme.
- `window.neha.onThemeChange(cb)` — subscribe to live theme switches (useful
  for redrawing `<canvas>` or updating Chart.js axis/grid colors).
- `window.neha.resize(heightPx)` — optional height hint (Neha auto-resizes via
  `ResizeObserver`, clamped to 120-560px inline).
- `window.neha.proposeMessage(text)` — propose a follow-up message for the
  User. Neha displays an explicit plaintext confirmation bar before sending;
  keep proposed text clear, concise, and faithful to the button label.
- `window.neha.copy(text)` — copy text to the clipboard.
- `window.neha.download(filename, content, mimeType)` — save generated `.csv`,
  `.json`, `.txt`, or `.md` data. Use the Card's Export HTML control for the
  whole widget.
- `window.neha.openLink(url)` — open a safe `https://` URL in a new tab.
