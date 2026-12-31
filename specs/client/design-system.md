# Design system

## Why

Neha is a quiet daily workspace for non-technical users and builders alike—closer to paper and ink than a noisy developer dashboard. This page records Neha-specific visual taste and interaction rules. Exact tokens live in [tokens.css](../../ui/src/shared/styles/tokens.css), and contrast and mobile floors are enforced by `just ui-check`.

## Why this way

- **Monochrome chrome, restrained semantic color**: Surfaces, controls, and selection stay neutral paper-and-ink, while blue marks keyboard focus. Other color belongs strictly to the official vermilion mark, Bot pictures, three status marks (success, crisp-orange warning, danger), and multi-series charts.
- **Visual-first actions**: Express actions through visual hierarchy and iconography before adding words. Add text where a symbol and surrounding context cannot speak clearly on their own, especially on touch viewports without hover tooltips.
- **One pattern per job**: Shared UI primitives cover badges, state pills, filter chips, tab bars, segmented controls, banners, empty states, and page headers. Reusing one primitive per job keeps every surface coherent across desktop, phone, and native shells.
- **Human copy, zero internal leakage**: Every label, empty state, and error speaks plain User language without exposing cookie names, storage paths, protocol diagnostics, or exclamation marks. Write calm whole sentences; avoid slogan couplets, buzzwords, and boastful claims.

## Principles

- **Semantic status discipline**: Reserve danger for failed, blocked, or irreversible states. Use warning for non-blocking attention states such as approaching credit limits, paused services, or outdated computers; use success for healthy or completed states.
- **Action expression**:
  - Use icon-only buttons with the shared tooltip and accessible label for universal actions (settings, back, close, edit, delete, copy, download, fullscreen, refresh, filter, stop, collapse, more, search, voice). Never use native browser title tooltips.
  - Pair icons with short labels on domain-specific entries (such as Workspace or Group Canvas) on touch viewports where hover tooltips do not exist.
  - Keep ordinary form submissions, retries, and solid destructive confirmations plain text without decorative icons. Semantic icons are permitted on adjacent buttons that distinguish output media or destinations, such as publishing a link beside saving a file.
- **Control selection rules**:
  - Use `Switch` for instant toggles, `Checkbox` for form booleans and multi-select choices, and `SegmentedControl` for two to four peer choices.
  - Use monochrome `Radio` lists for choices with policy explanations, `<select>` for open enums, and searchable popovers for long lists.
- **Destructive escalation and menu order**:
  - Reversible toggles apply immediately; local row removals use `InlineConfirm`; cross-surface or menu-triggered deletions use `ConfirmDialog`; irreversible Space or Account deletion requires typed-name confirmation.
  - Dialogs and inline confirmations put **Cancel** on the left with initial focus on Cancel for destructive dialogs; menus put **Delete** last behind a separator. Browser Approvals label the button **Allow once**, and in-chat action cards place their primary decision first.
- **Context menus and keyboard navigation**: Custom menus accelerate visible controls and MUST yield to native menus in inputs, links, code, and selections; phone roster rows open a 500ms bottom sheet. Overlays unwind LIFO on Escape, keyboard-focusable controls use blue focus rings, opened headers keep actions reachable, and the container-elevated composer keeps a high-contrast edge.
- **Calm feedback and async states**: Surface errors as persistent inline banners—never auto-dismissing toasts—on every platform. Prefer visible state changes for success; closed menus MAY show at most one quiet status pill for non-error receipts, and loading views use calm spinners without skeletons.
- **Message and code presentation**: One-to-one Chats start-align Bot replies and end-align ink User bubbles without tails or borders; Group streams use soft neutral bubbles with pictures outside. Code blocks keep a monochrome paper-and-ink base without rainbow themes, allowing semantic diff add/remove highlights and muted ink comments.
- **Restrained surfaces**: Keep light and dark themes perceptually equivalent, and never nest cards or place uppercase kickers above headings. Elevated surfaces own their hairline edge via ring-shadows without stacking separate borders, and keep high-contrast outlines in forced-colors mode.
- **Bilingual typography**: Keep CJK letter-spacing closed with generous line-height, and cap interface weights at semibold. Use monospace strictly for code, commands, URLs, and machine data, with tabular figures for metrics and timestamps.
- **Purposeful motion**: Motion explains state changes only; the desktop welcome die is the single brand exception. Bot roster avatars stay still, except the owner's Primary Bot portrait on the home roster (at least 72 px, one per page), which MAY move gently only while working.
- **Cross-shell parity**: Active headers MAY animate. Desktop and Android shells MUST mirror core palette, blue focus, bundled typography, control radii, and persistent-error rules while respecting native OS conventions for trays, edit menus, notifications, and system Back.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
