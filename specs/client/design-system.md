# Client design system

[product.md](product.md) states what the client shows, and [design.md](design.md) states its technical boundaries. This document states UI/UX design language, primitives, patterns, and accessibility principles across browser and native shells.

## Authority

Owned by client. Applies to the browser, [desktop](desktop/product.md), and [Android](android/product.md) clients. Exact tokens, breakpoints, and floors live in [tokens.css](../../ui/src/shared/styles/tokens.css), and checks live in [testing.md](../../eng/testing.md).

## Direction, principles, and voice

Neutral monochrome: white light ground or near-black dark ground, high-contrast neutral ink, and a neutral grotesk. Chrome stays hue-free; color belongs strictly to Bot pictures and semantic marks.

| Principle | Requires | Forbids |
| --- | --- | --- |
| Calm surface | One ground and one ink; semantic marks are the only color | Decorative color and competing highlights |
| Typographic hierarchy | Size and weight carry hierarchy; body stays quiet | Display faces, kickers above headings, stacked labels |
| The User's language | Copy names what the User does | Storage, transport, or encoding jargon |
| One authored moment | Attention pill and Approval Card own primary ink | Competing calls to action |
| Border before shadow | Elevation uses a border or a shadow, never both | Default card shadows, glass, decorative gradients |
| One pattern | Reuse an existing primitive and state | One-off variants |

- **Tone & copy**: Copy stays calm, direct, and specific without exclamation marks; optional descriptions MUST NOT restate a title, label, value, or action. Chinese spaces Latin terms from Chinese text, and Plugin views state status in User language with technical details collapsed.

## Visual foundations

- **Color & contrast**: One semantic token set drives both themes via `data-theme` and `color-scheme` without raw colors or overrides. Contrast MUST meet WCAG AA (`4.5:1` text, `3:1` boundaries); links inherit ink with hairline underline, QR codes stay dark-on-light, and charts differentiate neutrally or by pattern.
- **Bot avatars**: Five engines (`dice` default, `grokbot`, `cat_ears`, `cat_coats`, `pixel_guild`) share the avatar palette with unique SVG ids. Cat engines animate only on active Chat headers, running Activity, and previews; roster rows stay still with a cutout dot omitted on large previews.
- **Shapes, tiers & motion**: Chinese uses zero letter spacing, z-index uses four tiers (`Sticky < Overlay < Dialog < Portal`), and pills belong only to composer, compact controls, avatars, dots, counts, and welcome action. Motion explains state change only and honors `prefers-reduced-motion`; the welcome die auto-rolls solely while visible on welcome and pauses on activation or address entry.

## Layout and primitives

- **Layout tiers**: Signed-in views pair roster and main across one reading and one list measure from `tokens.css`. Wide viewports add side panels, narrow shows one surface with safe areas and full-screen sheets, compact phones fold triggers into the composer, and nested panes use `@container`.
- **Entry & controls**: Entry pages center a column with Brand left and language switch right (first-run omits Brand). Controls MUST follow the height scale in `tokens.css` (status pill, dense, compact, standard, emphasized, composer, header) across five button variants (primary, quiet, soft, danger, ghost) with no button-link underlines.
- **Control selection**: Use Switch for instant booleans, Checkbox for form booleans/multi-selects, and SegmentedControl for 2–4 self-evident choices. Use monochrome Radio lists for choices with policy notes, `<select>` for open enums, and searchable popovers for long lists.
- **Overlays & feedback**: Inline feedback uses `Banner` (`alert` error/warning, `status` info/success), empty views use `EmptyState` (with Clear filters when narrowed), and page/inline heads use `PageHeader`. Popovers use borderless shadowed viewport-clamped portals closing on Escape, clipboard copy shares timed feedback with selection fallback, dialogs/confirmations put Cancel left, and menus put Delete last.

Surfaces MUST NOT invent status or switch chips outside these five primitives:

| Primitive | Semantics |
| --- | --- |
| Badge | Non-interactive owner label, count, or tag |
| State pill | Status label with semantic dot (`--success`, attention, `--danger`, idle) |
| Filter chip | Toggle pill (`aria-pressed`); raised at rest, soft-accent when chosen |
| Tab pill | View switch (`aria-selected` in `role="tablist"`); transparent at rest, soft-accent chosen |
| Segmented control | Sunken track with raised chosen item; equal-width on narrow viewports |

## Composition and Message Markdown

- **Surfaces**: Bot bubbles start-align and ink User bubbles end-align without tails or borders; desktop pins Primary Bot as a hero while phones keep a starred row. Details, Settings, and Vault use hairline rows with sticky Vault bars; desktop uses a borderless update footer, Screens open fitted, and Android places a banner above WebView.
- **Markdown**: Bot Messages render safe GFM ([product.md](product.md#a-chat)) without syntax colors; User Messages and Question Cards stay literal. Code blocks and tables scroll locally on raised surfaces with Copy controls, and HTML and image alt text stay literal.

## Accessibility principles

- **Focus & naming**: Focus indicators MUST meet UI contrast floors and controls MUST show pressed states. Row and entry actions (including Vault grants) MUST pair the action label with its item name.
- **Mobile floors**: Narrow-viewport targets MUST meet the phone touch floor in `tokens.css` (larger navigation, attachment, and Screen circles; compact composer/Back exceptions). Mobile fields MUST meet the iOS zoom floor, and installed clients fill the dynamic viewport above the keyboard.
- **Screens & assistive tech**: Controlled Screens capture focus while watched Screens pan locally without remote input. `prefers-reduced-motion` applies everywhere, decorative sign-in art stays hidden from assistive technology, and Android's update banner stays reachable before WebView.

## Do's and Don'ts

- Do use semantic tokens, spacing, and radii from [tokens.css](../../ui/src/shared/styles/tokens.css) and reuse primitives.
- Do keep chrome neutral and label one-action Approvals `Allow once` in the browser.
- Don't add kickers above headings, uppercase labels, or display headings in panels or dialogs.
- Don't nest cards, combine border and shadow on one surface, or use monospace outside code, commands, URLs, and machine data.
- Don't expose internal copy such as cookie names, storage paths, or protocol diagnostics (File size is user data).
