# Client design system

[product.md](product.md) states what the client shows, and [design.md](design.md) states its technical boundaries. This document states the UI/UX design language, visual floors, primitives, patterns, and accessibility floors across browser and native shells.

## Authority

Owned by client. Applies to the browser client, [desktop client](desktop/product.md), and [Android client](android/product.md). Exact token values live in [tokens.css](../../ui/src/shared/styles/tokens.css), and visual checks live in [testing.md](../../eng/testing.md).

## Direction, principles, and voice

Neutral monochrome: a white light ground or near-black dark ground, high-contrast neutral ink, and a neutral grotesk. Chrome stays hue-free; saturated color belongs strictly to Bot pictures and semantic marks (`--success`, `--danger`, attention).

| Principle | Requires | Forbids |
| --- | --- | --- |
| Calm surface | One ground and one ink, with semantic marks as the only color | Decorative color and competing highlights |
| Typographic hierarchy | Size and weight carry hierarchy; body stays quiet | Display faces, kickers above headings, stacked labels |
| The User's language | Copy names what the User does | Storage, transport, or encoding jargon |
| One authored moment | Attention pill and Approval Card own primary ink | Competing calls to action |
| Border before shadow | Elevation uses a border or a shadow, never both | Default card shadows, glass, decorative gradients |
| One pattern | Reuse an existing primitive and state | One-off variants |

- **Tone & descriptions**: Calm, direct, specific copy with no exclamation marks; controls name their action. Descriptions are optional and MUST NOT restate a title, label, value, or action.
- **Bilingual & Plugin copy**: Chinese copy separates Latin product terms from surrounding Chinese text with a space. Plugin views name connection states in the User's language, keeping transport and digest inside collapsed technical details.

## Visual foundations and floors

- **Color & themes**: One semantic token list drives both themes via `data-theme` and `color-scheme`, with no raw colors or per-theme overrides. Contrast MUST meet `4.5:1` for body, secondary, placeholder, and selected-row text, and `3:1` for control/field boundaries (`--line-strong`, `--control-line`, `--ink`).
- **Links, QR & charts**: Links inherit ink with a `--line-strong` underline (never browser blue or visited hues). QR codes keep fixed black modules on white with a quiet zone in both themes; usage charts separate Models and Computers neutrally or via stripe.
- **Bot avatar engines**: Five engines: `dice` (default, 20 d20 poses), `grokbot` (8 silhouettes), `cat_ears` (8 silhouette cats), `cat_coats` (8 illustrated cats), and `pixel_guild` (16 32×32 pixel-art companions). The first three share 11 colors (`--bav-c-*`, `--bav-eye` flipping on black, dark black softened) with unique SVG `clipPath`/`mask` ids.
- **Avatar motion & dots**: Cat engines run live pose-blended motion on active Chat headers, running Activity cards, and editor previews (honoring reduced motion and hidden tabs), while roster rows stay still. Compact rows draw a 5–7px corner status dot with a 2px cutout ring; XL previews omit the dot.
- **Typography**: Inter (substituting Chirp under OFL) carries the UI, Noto Sans SC carries Chinese (`letter-spacing: 0`), and Geist Mono covers code, commands, URLs, and machine data.
- **Type scale**: Functional text keeps a 13px floor, body is 14px, management/dialog/section titles are 16px semibold, and full-screen sheet titles are 17px. Panels and dialogs MUST NOT draw display headings or repeat their own value.
- **Space & elevation**: Spacing uses a 4px grid (`--sp-*`), and elevation uses border or shadow, never both, across four z-index tiers (`Sticky < Overlay < Dialog < Portal`).
- **Shapes**: Cards/panels use 12–14px corners (16px phone inline), fields/File cards 10px, controls 8–10px, Chat bubbles 18px (20px phone), and phone sheets 20px top. Pills belong only to the composer, small controls, avatars, dots, counts, and the desktop welcome full-width primary action.
- **Motion**: Motion explains state change only (140ms `--ease-soft` hover/press feedback, one working indicator, `prefers-reduced-motion`). The desktop welcome die MUST auto-roll only while visible on welcome, pause/resume on activation, and stay still on the address form and with reduced motion.

## Layout, measures, and breakpoints

One roster and one main area frame signed-in surfaces. Wide Bot details, Page viewer, and Run details open beside the roster. Settings and Plugins open as modals, while Plugins' Expand docks it into the main area without losing its step; narrow viewports use a full-screen sheet.

- **Measures & gutters**: Reading columns use 720px (Chat stream, composer, forms, details, Settings/Vault, banners, Task/Approval/Credential cards) with 24px gutters (14px phone). Lists and master-detail views (Boards, Automations, Plugins) use 960px.
- **Wide (`>=1280px`)**: Adds the collapsible 320px Computer panel (clickable 16:10 Screen thumbnail card or compact headless row) and right-side Group Thread or Canvas panels.
- **Narrow (`<=900px`)**: Shows one surface with safe-area padding, white roster home, floating Chat controls (Back circle, name pill), and 20px-top sheets. Narrow containers inside wide viewports adapt via CSS container queries (`@container`).
- **Compact phone (`<=560px`)**: Places `+` and Group `@` inside one 48px composer pill and stacks two-column forms. Chat Back and compact `+` keep 40px target exceptions.
- **Entry views**: Standalone entry pages (sign-in, Host setup/entry, password reset, Desktop launcher, terminal approval) use a 440px column and single-line top bar (Brand left, non-wrapping language switch right). First-run Provider setup stays in the 720px shell column with a top-row language switch and no Brand mark.

## Core primitives

Controls MUST follow one unified height scale across every surface rather than per-page overrides:

| Step | Desktop controls | Phone (`<=900px`) |
| --- | --- | --- |
| 24px | Badge, State pill | 24px |
| 28px | Chat header bar pills (state, Subagent, Stop, Attention), dense icon buttons | 40px |
| 32px | Compact buttons, standard square icon buttons, Filter chips, Tab pills, filter selects, compact search fields, Segmented tracks, roster top-bar controls | 40px (44px Back and Close circles) |
| 36px | Standard buttons, single-line fields/selects, standard search fields, search-adjacent icon buttons | 40px |
| 40px | Authentication and entry submits, emphasized triggers | 44px nav/attachment circles and phone sign-in submit |
| 44px | Composer pill | 48px composer pill |
| 52px | Chat, Thread, management, details, and dialog headers | 52px; phone Chat header uses floating controls |

- **Buttons**: Text buttons use five variants: primary (ink), quiet (bordered), soft (low-noise tinted fill for list actions), danger, and ghost (36px desktop / 40px phone). Button links MUST NOT underline; icon buttons use 28, 32, and 36px desktop steps.
- **Inputs & search**: Textareas start at 88px, mono fields use 13px (16px phone), secret fields embed trailing toggles, and `<select>` inherits UI font with a chevron. `SearchInput` embeds a leading icon, clear control, and optional shortcut hint on the 32px/36px scale.
- **Control semantics**: Instant-apply booleans use Switch (34×18 track), form-submit booleans and multi-selects use Checkbox (16px), and 2–4 self-evident choices use SegmentedControl. Choices with policy notes use 16px monochrome Radio lists, open enums use `<select>`, and long lists use searchable popover pickers.
- **Banners**: Inline status and error feedback uses `Banner` across `info`, `warning`, `error`, and `success` tones with matching live-region roles (`alert` for error/warning, `status` for info/success).

Surfaces MUST NOT invent private status or switch chips outside these five primitives:

| Primitive | Anatomy and semantics |
| --- | --- |
| Badge | 24px pill for a non-interactive owner label, count, or tag |
| State pill | 24px pill with semantic status dot (`--success`, attention fill/edge, `--danger`, or quiet idle) |
| Filter chip | 32px (40px phone) toggle pill with `aria-pressed`; raised at rest, `--accent-soft` medium ink when chosen |
| Tab pill | 32px (40px phone) 8px-corner view switch with `aria-selected` inside `role="tablist"`; transparent at rest, `--accent-soft` when chosen |
| Segmented control | 32px (40px phone) sunken track with raised chosen item; equal-width items on phone |

- **Dialogs**: Modal widths are 440px compact, 520px medium (auto height), and 1000×720 wide (Settings and Plugins), plus Search's shell. Every footer and inline confirmation MUST put Cancel left and primary/destructive right.
- **Popovers & Action menus**: Popovers render in a top-level portal with shadow and no border, flipping vertically, clamping at 12px, tracking scroll/resize, and closing on Escape. Action menus place Delete last in danger ink with arrow, Home, End, and Escape navigation.
- **Confirmations & snippets**: Inline confirmations arm in place focusing Cancel (danger ink destructive; neutral ink Move, Reset, Resume, Restore, Stop). `CommandSnippet` pairs selectable Geist Mono text with a 40px Copy control.

## Cross-cutting patterns

These rules govern surface composition; [product.md](product.md) owns interaction behavior.

- **Streams & roster**: Bot bubbles start-align and ink User bubbles end-align without tails or borders (max 82%/84%/86% width; 4px same-author, 16px author-change, centered 13px time labels). Solid-ink Attention pills and opacity-only Group turn actions keep streams calm; desktop pins Primary Bot as a 52px avatar hero with corner star (phone keeps row + 16px star).
- **Details, Settings & Vault**: Hairline label-value rows (no nested cards) sit under fixed headers and tabs. Settings uses a 224px rail (flat Personal above Space) with focus-restoring inline editors, and Vault opens its list, entry, and form as pages inside the Settings pane.
- **Vault pages**: A quiet group row carries counts and a light pill on the current group; one white card holds hairline entry rows, with search behind a header button. Each Vault page keeps its action bar sticky at the bottom, and a phone shows one page at a time under the Settings head's title and Back.
- **Models & Plugins**: Model capability lines show context, image, tools, thinking, and rate (omitting unsupported items, info mark for defaults). Discover uses 2-column light cards and Added uses hairline rows with a 40px icon slot; Plugin details place connection and Bot switches above folded Tools, Skills, and technical details.
- **Desktop Spaces picker**: Fixes its header while scrolling, placing each Space's chip mark beside its name with host and status below. Current Space gets a soft fill and check, keyboard focus rings the mark independently, Add aligns with names, and one hairline precedes the update footer.
- **Desktop update footer**: Sits below page content without a card or shadow, keeping version, one status, and at most two 40px actions on one row. The Beta switch sits below, showing its explanation before enabling and keeping explanation and backup command visible while previews are on.
- **Screen & Android updates**: Screen defaults to Fit in wide cards (max 60vh/520px) and phone full-viewport rooms (safe-area head/foot, 44px Fit/zoom). Android reserves a non-modal 44dp banner above WebView (40dp targets) and one platform dialog.

## Message Markdown

Bot Messages render the supported GFM subset ([product.md](product.md#a-chat)); User Messages and Question Cards stay literal text.

- **Headings, body & lists**: Headings map `h2`–`h6` across 17, 16, 14, and 13px steps (Chinese resets letter spacing to `0`); body keeps 14px at 1.5 line height. Task checkboxes align horizontally on one row with nested lists indented under text, and multi-paragraph items drop trailing margin.
- **Code, tables & fallbacks**: Code blocks scroll locally at 13px mono on `--raised` (`1px --line`, 10px corner, inset focus, language label, 40px Copy); tables scroll locally at 13px honoring GFM alignments. Raw HTML and image alt text stay literal, links inherit ink with `--line-strong` underline, and Markdown adds no syntax colors.

## Accessibility floors

- **Focus & naming**: Focus indicators MUST meet 3:1 contrast and controls MUST show pressed states. List-row and entry actions (including Vault and Bot Vault grant/revoke) MUST pair visible action with item name.
- **Touch targets**: Primary, row-action, phone language-switch, and 28px die-swatch hit areas MUST meet 40px. Phone navigation, attachment, and Screen Fit/zoom circles MUST use 44px, with 40px exceptions for Chat Back and compact composer `+` at `<=560px`.
- **Mobile fields & Screens**: Mobile form fields MUST use at least 16px text to prevent browser focus zoom, and installed clients fill the dynamic viewport above the keyboard. Controlled Screens capture keyboard focus; watched Screens support local Fit, zoom, and arrow pan without sending remote input.
- **Motion & assistive tech**: `prefers-reduced-motion` is honored everywhere, decorative phone sign-in art stays hidden from assistive technology, and Android's non-modal update banner stays reachable before entering the Space WebView.

## Do's and Don'ts

- Do use semantic tokens, spacing steps, and radius scales from [tokens.css](../../ui/src/shared/styles/tokens.css) and reuse existing primitives.
- Do keep chrome neutral (reserving color for Bot pictures and semantic marks) and label one-action Approvals `Allow once` in the browser.
- Don't place kickers or eyebrows above headings, set labels in uppercase, or draw display headings in panels, dialogs, or details views.
- Don't nest cards inside cards, combine a border and a shadow on one surface, or use monospace outside code, commands, URLs, and machine data.
- Don't expose internal implementation copy such as cookie names, storage paths, or protocol diagnostics (a File's size is user data).
