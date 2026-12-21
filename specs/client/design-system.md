# Design system

## Why

Neha is a quiet daily workspace for non-technical users and builders alike—closer to paper and ink than a noisy developer dashboard. This page records Neha-specific visual taste and interaction choices that static checks cannot infer; exact token values live in [tokens.css](../../ui/src/shared/styles/tokens.css) and visual/contrast/mobile floors are enforced by `just ui-check`.

## Why this way

- **Monochrome chrome, restrained color**: Surfaces, controls, focus, and active selection stay neutral paper-and-ink. Color belongs strictly to the official vermilion Neha mark, Bot pictures, and semantic status marks (success and danger), never decoration.
- **One pattern per job**: Shared UI primitives cover badges, state pills, filter chips, tab bars, segmented controls, banners, empty states, and page headers. Reusing one primitive per job keeps every surface coherent across desktop, phone, and native shells.
- **Human copy, zero internal leakage**: Every label, empty state, and error speaks plain User language—never exposing cookie names, storage paths, protocol diagnostics, or exclamation marks. Write calm, plain whole sentences as a gentle everyday presence; avoid comma-split slogan couplets (`A, B`), marketing buzzwords, and boastful claims.

## Principles

- **Control selection rules**:
  - Use `Switch` for instant toggles that apply immediately.
  - Use `Checkbox` for form booleans and multi-select choices.
  - Use `SegmentedControl` for two to four peer choices.
  - Use monochrome `Radio` lists for choices with policy explanations, `<select>` for open enums, and searchable popovers for long lists.
- **Confirmation and menu order**: Dialogs and inline confirmations put **Cancel** on the left; menus put destructive **Delete** last; browser single-action Approvals label the button **Allow once**.
- **Message presentation**: Bot bubbles start-align and ink User bubbles end-align without tails or borders. Bot Messages render safe GFM with **no syntax-highlighting colors**; User Messages and Question Cards stay literal.
- **Restrained surfaces and motion**: Never nest cards, never place uppercase labels or eyebrow kickers above headings, and use monospace strictly for code, commands, URLs, and machine data. Motion explains state changes only; Bot roster avatars stay still while active headers MAY animate.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
