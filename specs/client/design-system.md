# Design system

## Why

Neha is a quiet daily workspace for non-technical users and builders alike—closer to paper and ink than a noisy developer dashboard. This page records Neha-specific visual taste and interaction choices that static checks cannot infer; exact token values live in [tokens.css](../../ui/src/shared/styles/tokens.css) and visual/contrast/mobile floors are enforced by `just ui-check`.

## Why this way

- **Monochrome chrome, restrained color**: Surfaces, controls, and selection stay neutral paper-and-ink; blue distinguishes keyboard focus. Other color belongs strictly to the official vermilion Neha mark, Bot pictures, semantic status marks (success and danger), and multi-series data charts, never decoration.
- **Visual-first actions**: Express actions through visual hierarchy and iconography before adding words. Add text only where a symbol and its surrounding context cannot speak clearly on their own.
- **One pattern per job**: Shared UI primitives cover badges, state pills, filter chips, tab bars, segmented controls, banners, empty states, and page headers. Reusing one primitive per job keeps every surface coherent across desktop, phone, and native shells.
- **Human copy, zero internal leakage**: Every label, empty state, and error speaks plain User language—never exposing cookie names, storage paths, protocol diagnostics, or exclamation marks. Write calm, plain whole sentences as a gentle everyday presence; avoid comma-split slogan couplets (`A, B`), marketing buzzwords, and boastful claims.

## Principles

- **Action expression**:
  - Use icon-only buttons with a tooltip and accessible label for universal actions (settings, back, close, edit, delete, copy, download, fullscreen, refresh, filter, stop, collapse, more). Apply the same rule to section-header add buttons whose adjacent heading names the object.
  - Use plain text buttons without decorative icons for form submissions, confirmations, and retries.
  - Combine icons with text only when the icon identifies an object kind (navigation rows, menus, disclosures) or when an icon alone would remain ambiguous to a first-time User.
- **Control selection rules**:
  - Use `Switch` for instant toggles that apply immediately.
  - Use `Checkbox` for form booleans and multi-select choices.
  - Use `SegmentedControl` for two to four peer choices.
  - Use monochrome `Radio` lists for choices with policy explanations, `<select>` for open enums, and searchable popovers for long lists.
- **Confirmation and menu order**: Dialogs and inline confirmations put **Cancel** on the left, with initial focus on Cancel for destructive dialogs; menus put destructive **Delete** last. Browser single-action Approvals label the button **Allow once**, and in-chat action cards place their primary decision first.
- **Calm feedback hierarchy**: Surface routine feedback inline through banners, status notes, delayed disconnect notices, and the on-demand waiting sheet rather than a global web toast stack.
- **Message presentation**: One-to-one Chats start-align Bot replies and end-align ink User bubbles without tails or borders. Bot Messages render safe GFM with **no syntax-highlighting colors**; User Messages and Question Cards stay literal.
- **Group stream**: Use soft neutral bubbles with pictures outside; only your own Messages end-align. Thread replies stay attached to their root.
- **Restrained surfaces**: Keep light and dark themes equivalent, never combine borders with elevation shadows, and never nest cards. Never place uppercase labels or eyebrow kickers above headings, and use monospace strictly for code, commands, URLs, and machine data.
- **Purposeful motion**: Motion explains state changes only, with the desktop welcome die as the single brand exception. Bot roster avatars stay still while active headers MAY animate.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
