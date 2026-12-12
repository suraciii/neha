# Client design system

[product.md](product.md) states what the client shows. [design.md](design.md) states its technical boundaries. This document states the UI/UX design that makes those surfaces one product.

## Authority

Owned by client. The design system applies to the browser client and the shells that reuse it. Exact token values live in [tokens.css](../../ui/src/shared/styles/tokens.css); visual checks live in [testing.md](../../eng/testing.md).

## Design language

### Direction

Neutral monochrome: a white ground, black ink, and a neutral grotesk. The client reads as a quiet instrument with one hierarchy, one ink, and no decorative chrome; saturated color belongs to a Bot's picture and the semantic marks alone.

### Principles

| Principle | What it requires | What it forbids |
| --- | --- | --- |
| Calm surface | One ground and one ink, with the semantic marks as the only color. | Decorative color and competing highlights. |
| Typographic hierarchy | Size and weight carry the page; body stays quiet. | Display faces, kickers above headings, and stacked labels. |
| The User's language | Copy names what the User does. | Storage, transport, or encoding details. |
| One authored moment | The attention pill and Approval Card own the ink. | Competing calls to action. |
| Border before shadow | Elevation uses a border or a shadow, not both. | Default card shadows, glass, and decorative gradients. |
| One pattern | Reuse an existing component and state. | One-off variants. |

### Voice

- Calm, direct, and specific; no exclamation marks.
- Chinese copy separates Latin product terms from surrounding text with a space.
- A control names the action it takes.
- A description is optional; do not restate a title, label, value, or action.
- Plugin views name connection states in the User's language; transport and digest stay in technical details.

## Design system

### Foundations

#### Color

The client draws one palette of neutral roles in two themes. The light theme's ground is white with black ink, white raised surfaces, and neutral hairlines; the dark theme keeps the product's near-black ground and turns the same roles over into light ink and hairlines raised just enough to see.

The exact role values live in [tokens.css](../../ui/src/shared/styles/tokens.css).

The chrome carries no hue: every surface, line, and text role is a neutral gray in both themes. Only a Bot's picture and the danger and success marks spend real saturation. The Chat header attention pill uses solid ink fill with inverse ink text and no border in both themes, while focus rings and selected rows stay neutral.

A usage chart separates Models and Computers with existing neutral roles or a stripe, and the two stay distinguishable in both themes.

The roles the two themes share:

| Role | Use |
| --- | --- |
| Ground | App and Chat ground |
| Raised | Panels, dialog, composer |
| Sunken | Search and field fill |
| Sidebar | Roster ground |
| Selected fill | Selected row, chosen pill |
| Hairline | Column and row rules |
| Strong line | Quiet control and resting field edges |
| Field boundary | Hover field edge, checkboxes, switches, and composer pill |
| Quiet time | A Chat's centred time and day labels |

The floors hold in both themes:

| Pair | Floor |
| --- | --- |
| Body, secondary, and placeholder text | 4.5:1 |
| Active control and hover/focus boundary on its surface | 3:1 |
| A picture color on the ground | Artwork, not a text or control floor |

Components use semantic tokens, not raw colors, and carry no theme-specific rule: one token list decides both themes. The client names the resolved theme on the document root as `data-theme`, and the stylesheet sets `color-scheme` from it, so native controls, scrollbars, and the caret draw in the same theme.

Body text and placeholders keep at least 4.5:1 contrast in both themes. Each text role keeps the floor on every surface it appears on. Checkboxes, switches, the composer, and field hover or focus boundaries keep at least 3:1 against the surface behind them.

A QR code uses fixed black modules on a white ground and quiet zone in both themes. These optical colors do not follow theme tokens or invert in Dark.

A Bot's picture is decorative and exact. Its eleven colors follow the measured palette, with dark-theme black softened so it stays distinct from solid ink controls and `--bav-eye` flipped to `--ground` on black for contrast. A corner status dot draws a 2px surface cutout ring so light colors never obscure it, while the picture body carries no halo.

A selected row's fill is a text surface, so the picture on that fill is not measured.

#### Typography

Inter carries the interface; Noto Sans SC carries Chinese, with letter spacing set to `0` on non-monospace Chinese text. Geist Mono is limited to code, commands, URLs, and machine data.

The product's type family is Chirp, X's proprietary brand sans, bundled in the Android app as light, regular, medium, bold, and heavy. Neha ships Inter, the closest open OFL grotesk, as a deliberate substitute, because Chirp's license does not allow bundling it. Neha keeps its own scale and weights; only the letterforms stand in for the product's.

Functional text keeps a 13px floor, and body text is 14px. A details row draws its label and value on the body step, at medium and regular weight; a roster name is body-step medium. A Chat author uses the functional step at semibold, and the roster's state, preview, and time use it at medium and regular.

A management surface's title uses the small title step (16px) at semibold, and so does a section heading inside it; a dialog's title and the Bot details panel's name keep that step. A full-screen sheet takes the title step (17px) for its title, one step up because the sheet covers the screen.

No panel, dialog, or details surface draws a display-size heading. A surface title never repeats its own value.

The scale is role-named in [tokens.css](../../ui/src/shared/styles/tokens.css).

#### Space

Spacing uses a 4px scale, and its shared steps are the `--sp-*` tokens in [tokens.css](../../ui/src/shared/styles/tokens.css). Component groups stay tight; sections separate with generous space.

#### Elevation

Elevation uses a border or a shadow, not both. The client has no default card shadow; a popover and the dialog use the two soft neutral shadows without borders.

Stacking keeps four ordered tiers so no two overlay classes collide:

| Tier | Surfaces |
| --- | --- |
| Sticky | Page headers and sticky filter bars |
| Overlay | Main-area surfaces (Page viewer, Run details) and full-screen Screen |
| Dialog | Modal dialogs, sheets, and their scrims |
| Portal | Top-level portaled popovers, menus, and pickers |

#### Shapes

Cards and panels use 12–14px corners, fields use 10px, and controls use 8–10px. A Chat bubble is rounder at 18px (20px on a phone), and phone sheets use 20px top corners. Pills are limited to the composer, small controls, avatars, dots, and counts.

The desktop welcome flow makes one exception for its full-width primary pill.

#### Control scale

Controls MUST use one height scale across every surface (4px-grid steps plus 34px for Tab pills) rather than per-page overrides:

| Step | Desktop controls | Phone (`<=900px`) |
| --- | --- | --- |
| 24px | Badge and State pill (owner labels, tags, counts, and standalone statuses) | 24px |
| 28px | Chat header bar pills (state, Subagent, Stop, and Attention) | 40px |
| 32px | Compact buttons, standard square icon buttons, Filter chips, filter-bar selects, and Segmented tracks | 40px (44px for phone Back and Close circles) |
| 34px | Tab pills | 40px |
| 40px | Standard buttons, single-line form fields and selects, and search-adjacent icon buttons | 40px |
| 44px | Full-width authentication submits | 44px navigation and attachment circles (50px phone sign-in submit) |
| 52px / 56px | Chat and Thread header (52px); management, details, and dialog header (56px) | 56px; phone Chat header uses floating controls with no bar |

- Text buttons use four variants: primary (ink), quiet (bordered), danger, and ghost (borderless row action with a 40px minimum hit width). Links styled as buttons MUST NOT show an underline.
- Icon buttons use three desktop sizes: 28px for dense inline triggers, 32px (8px corner) for page Back, dialog Close, row edit, and help, and 40px beside inputs such as catalog Refresh. On a phone, icon actions keep 40px targets while Back, Close, and attachment circles use 44px (with the 40px exceptions at 560px and narrower).
- Multi-line textareas grow from an 88px minimum height and MUST NOT inherit the 40px single-line field height. Native `<select>` controls MUST inherit the interface font and draw the shared chevron token with matching right padding across themes.
- Single-line inputs use a `--line-strong` resting border, `--control-line` on hover, and `--ink` on focus. Monospace fields (`.input.mono`) step down to 13px on desktop (16px on phones), and secret fields embed their visibility toggle inside the trailing edge.
- Control choice follows option semantics: instant-apply booleans use the monochrome Switch, while form-submit booleans and multi-select lists use the styled Checkbox.
- Closed 2–4 item self-evident choices use `SegmentedControl`, while closed choices that carry policy or safety explanations use a Radio list.
- Open or growing enumerations (such as Language) and short dynamic lists use a styled `<select>`, while long dynamic vendor or Model lists use a searchable popover picker.

#### Dialogs and popovers

- Modal dialogs use three widths: compact (440px), medium (520px for forms such as New Bot, New Group, Task, and Share), and wide (1000x720, Settings only); Search keeps its dedicated search dialog shell. Compact and medium dialogs size to their content height within the viewport and MUST NOT stretch to Settings height.
- A form drawer anchors a dialog to the viewport's end at full height. The Vault settings' Add, Edit, and Replace forms use one, and a viewport 900 CSS pixels and narrower takes the standard sheet.
- Every dialog footer and inline confirmation MUST place Cancel on the left and the primary or destructive action on the right.
- Every popover renders in a top-level portal above overlays and dialogs with popover shadow and no border. It MUST flip vertically when space below is tight, clamp inside the viewport with a 12px margin, follow scroll and resize, and close on Escape.

#### Motion

Except for the desktop welcome die, motion explains a change and never decorates. Hover and press feedback takes 140ms and one easing token, `--ease-soft`. The client honors reduced motion and keeps one working indicator.

The desktop welcome die MUST roll automatically only while visible on the welcome page. The User MUST be able to pause or resume it by activating the die. It MUST stay still on the address form and with reduced motion.

### Layout

One roster and one main area frame every signed-in surface. Bot details, Page viewer, and Run details open inside the main area on wide viewports so the roster stays visible beside them.

The Settings dialog covers the client, because it is the one surface a User MUST answer or close. It is a full-screen sheet on a narrow viewport.

At 1280 CSS pixels and wider, the Chat adds the collapsible Computer panel beside the conversation. A Computer with a screen gets a clickable horizontal preview card with a 16:10 screen thumbnail that opens the Screen and collapses while the Screen is open. A Computer without a screen gets a compact status row above its details.

The panel keeps the shell's surface, border, and type, and it scrolls on its own; below the breakpoint it is absent and the conversation keeps the main area.

The conversation keeps one reading column of at most 720 CSS pixels, centred with growing side gutters. The stream's bubbles and the composer share that column.

The client states two content measures as tokens: a 720px reading column for prose, forms, and details, and a 960px measure for a list or a master-detail view. A 24px page gutter, 14px on a phone, is the horizontal slot a surface keeps around them.

The in-chat banner and the Board Tasks and Task List columns draw the reading measure.

The product owns the narrow breakpoint and the Computer panel's breakpoint; the visual breakpoints and shell sizes live in the client ([tokens.css](../../ui/src/shared/styles/tokens.css), [ComputerPanel.css](../../ui/src/pages/chat/ui/ComputerPanel.css), [ComputerPanel.tsx](../../ui/src/pages/chat/ui/ComputerPanel.tsx)). The setup steps fill the main area on a narrow viewport; the roster and Chat share that viewport after setup.

On a viewport 900 CSS pixels or narrower, the composition is the reference's iOS app: floating controls over the white ground instead of a bar. The Chat header floats a Back circle and the Bot's name pill, the composer floats the `+` circle beside the pill field, and the roster is the white raised home surface.

A phone's header controls sit at the 40px touch floor; the wider phone band keeps 44px.

Sheets rise with rounded top corners, every surface keeps its content out of the device's safe areas, and each control stays reachable at every width. Narrow surfaces inside wide viewports, such as a Thread sidebar or modal dialog body, adapt inline cards and forms with CSS container queries rather than viewport width alone.

Standalone entry pages (sign-in, first-Account Host setup, Host entry and password reset, Desktop launcher, and terminal approval) share one single-line top bar. The bar places the Brand mark on the left and a non-wrapping language switch on the right, and entry forms stay within a 440px centered column.

First-run Provider setup remains inside the signed-in shell's 720px reading column with a top-row language switch and no Brand mark.

### Components

| Component | Anatomy | States | Source |
| --- | --- | --- | --- |
| Auth card | Standalone single-line bar with Brand and language switch; centered card (440px max), fields, error | Join, sign in, working, error | [AuthShell.tsx](../../ui/src/shared/authentication/AuthShell.tsx) |
| Setup | Fallback in-shell conversational Provider onboarding (720px reading column) shown only when no Chats or Groups exist: centered Neha identity pill, top-right language switch and concise help control, Neha greeting bubble with quick Provider choices, and a muted bottom composer affordance; no Brand mark, Bot panel, or progress | Quick choices, vendor chosen, custom endpoint, working, error, Member read-only | [SetupPage.tsx](../../ui/src/pages/setup/ui/SetupPage.tsx), [HelpPopover.tsx](../../ui/src/shared/ui/HelpPopover/HelpPopover.tsx) |
| In-chat model onboarding | Non-persisted Bot turn inside the real Chat stream (`--chat-read` measure): flush greeting bubble (matching the 1-on-1 Message bubble with no repeated inline avatar) above the shared compact Provider connection hairline card (Admin Space Provider, or Member Personal Provider on a private Bot) or recovery actions (`Switch model`, `Open Models settings`) for an unavailable Model; the real composer stays locked in place below and unlocks immediately on connection | Needs setup (Admin), needs setup (Member / personal), model unavailable (empty or with history), just connected | [ChatModelOnboarding.tsx](../../ui/src/pages/chat/ui/chat/ChatModelOnboarding.tsx), [MessageTimeline.tsx](../../ui/src/pages/chat/ui/chat/MessageTimeline.tsx) |
| Provider connection | Progressive two-step connection: catalog mode leads with a raised hairline card holding a 3-column (2-column on narrow widths) grid of mainstream vendor tiles with monochrome brand marks and a quiet footer for full-directory search and custom endpoints, then focuses the API key (with vendor docs link when available) and a folded Model summary; optional Provider name stays under quiet Advanced alongside overrides; custom mode takes address, protocol, key, discovery selection with Select all and Clear, and a manual Model entry | Quick choices, vendor chosen, fetching, discovered, working, error | [ProviderConnectForm.tsx](../../ui/src/shared/ui/ProviderConnectForm/ProviderConnectForm.tsx), [SetupPage.tsx](../../ui/src/pages/setup/ui/SetupPage.tsx) |
| Space default Model | One summary card: a label, a bordered trigger naming the Model with its compact abilities, a sentence that says who uses it, and the hosted credit bar when a Deployment funds the Space | No default, default chosen, credit low, paused, suspended | [ModelSection.tsx](../../ui/src/pages/settings/ui/ModelSection.tsx) |
| Default Model picker | A portaled popover from the Space default trigger: search field, Provider groups, and Model rows with the current choice marked | Closed, filtering, empty, selected, unavailable | [ModelSection.tsx](../../ui/src/pages/settings/ui/ModelSection.tsx) |
| Models scope switch | A 32px segmented control above the connected cards that switches Space and My models; it appears only when the Space can hold Personal Providers or already holds one | Space only, personal available, existing Personal Provider, phone | [ModelWorkbench.tsx](../../ui/src/pages/settings/ui/ModelWorkbench.tsx) |
| Provider card | A raised hairline card: a 32px monochrome brand mark (or server icon fallback), the Provider's name, a success-dot or paused state and Model count, one expand action, and one quiet menu for renaming, pausing, refresh, key replacement, and removal; the body holds a Model search field and its Model rows | Closed, open, filtering, empty, paused, renaming, removing, replacing, working | [ProviderCard.tsx](../../ui/src/pages/settings/ui/settings/ProviderCard.tsx) |
| Model row | Two lines: display name with default and deprecated badges, then the identifier and one compact capability line (context, image, tools, thinking, rate); a Set as default text action and one gear at the end | Default, deprecated, settable, busy | [ModelRow.tsx](../../ui/src/pages/settings/ui/settings/ModelRow.tsx), [ModelCaps.tsx](../../ui/src/shared/ui/ModelCaps/ModelCaps.tsx) |
| Model configuration dialog | Medium 520px dialog: identifier and one sentence, then Specs (context and output with presets), Capabilities (image and tool switches), Reasoning (Inherit, Off, Custom levels), and Pricing (free, input, output, cache); Cancel and Save changes, with Restore defaults when an override exists | Ready, customized, reset pending, invalid, working | [ModelConfigDialog.tsx](../../ui/src/pages/settings/ui/ModelConfigDialog.tsx) |
| Chat Model value | A 28px quiet capsule under the composer naming the Model and thinking level; the owner opens the Model chooser in place, another reader sees the value without a control | Owner, shared read-only, unavailable, refused | [ChatModelValue.tsx](../../ui/src/pages/chat/ui/ChatModelValue.tsx) |
| Bot Model picker | A 420px single-column portaled popover: search field, the Space default row, Provider groups, and Model rows with two-line name and capability line; the chosen Model's thinking levels sit at the foot as one segmented row; choosing a Model keeps the popover open so a level can change in the same step | Closed, filtering, empty, selected, no levels | [BotModelPicker.tsx](../../ui/src/pages/chat/ui/BotModelPicker.tsx) |
| Roster | The Space chip (the desktop app's picker trigger, or the Hosted Space's quiet menu), the New menu behind the plus, Search entry, Chat rows followed by quiet Groups and Boards headings with their rows, All Tasks and Automations entries, Plugins rows, account menu | Empty, selected, waiting, working, unread; Hosted menu closed, open, joining | [Roster.tsx](../../ui/src/app/shell/Roster.tsx), [HostedSpaceChip.tsx](../../ui/src/app/shell/HostedSpaceChip.tsx) |
| Roster row | Bot picture, name, time, and the quiet **…** control (revealed on hover or keyboard focus in place of the time on desktop, kept visible on a phone), plus one line for Chat state (including `Needs a model` or `Model unavailable`) or latest Message preview; on desktop the owner's Primary Bot stands first as a centered 52px avatar hero with a corner star mark (no time line), and on a phone keeps a standard row with the corner star mark; long press opens the row's menu; an unavailable row offers neither **…** nor a menu | Idle, selected, waiting, working, unread, needs model, model unavailable, no longer available | [Roster.tsx](../../ui/src/app/shell/Roster.tsx) |
| Bot row menu | Details, Mute or Unmute, Set as Primary Bot, a hairline, then Delete in the danger ink | Closed, open | [Roster.tsx](../../ui/src/app/shell/Roster.tsx) |
| Plugins view | One full-width 56px head whose inner column takes the wide measure and names the surface on screen (Plugins, the Plugin, Manual add, or the install step); quiet Discover/Added tab pills and quiet Manual add on the list; Discover is a two-column directory of light bordered cards with a shared 40px icon slot and a two-line description; Added is a hairline list whose rows share that slot; a Member sees one quiet read-only note at the top | Discover, added, manual add, update available, sign-in required, connection failed, Member read-only, Admin managing | [LibraryPage.tsx](../../ui/src/pages/library/ui/LibraryPage.tsx), [PluginBrowseView.tsx](../../ui/src/pages/library/ui/PluginBrowseView.tsx), [PackageDetailView.tsx](../../ui/src/pages/library/ui/PackageDetailView.tsx), [AddedView.tsx](../../ui/src/pages/library/ui/AddedView.tsx) |
| Search entry | Magnifier, placeholder, field-shaped pill | Closed, open | [Roster.tsx](../../ui/src/app/shell/Roster.tsx) |
| Account menu | Name, role, Settings, Sign out | Closed, open | [Roster.tsx](../../ui/src/app/shell/Roster.tsx) |
| Bot details panel | Compact head with Back, Bot picture and name; six shared quiet tab pills and a seventh for Automations when supported; two-column label-value rows with hairlines | Activity, Computer, Vault, Info, Rules & memory, Library, Automations; working, failed, loading | [BotPanel.tsx](../../ui/src/pages/chat/ui/BotPanel.tsx) |
| Details row | Flexible label and explanation column with an end-aligned value or control column (including monochrome switch rows for instant-apply toggles) | Read-only, editable, destructive | [BotPanel.tsx](../../ui/src/pages/chat/ui/BotPanel.tsx), [CheckRow.tsx](../../ui/src/shared/ui/CheckRow/CheckRow.tsx) |
| Badge | One pill label at the 24px step: an owner, a count, or a tag | Default, warning | [primitives.css](../../ui/src/shared/styles/primitives.css) |
| State pill | A 24px pill with a dot: connected spends `--success`, attention its soft fill with its own edge, failed `--danger`, and idle the quiet ink | Done, attention, failed, idle | [primitives.css](../../ui/src/shared/styles/primitives.css) |
| Filter chip | A pill toggle at the 32px step (40px on a phone): resting surface, hairline edge, label | Resting, hover, chosen (`--accent-soft` fill, `--line-strong` edge, ink, medium), pressed | [primitives.css](../../ui/src/shared/styles/primitives.css) |
| Tab pill | A page's own view switch: an 8px-corner transparent pill at the 34px step (40px on a phone), `--ink-3` at rest | Resting, hover, chosen (`--accent-soft` fill, ink); a count inside flips to `--raised` when chosen | [primitives.css](../../ui/src/shared/styles/primitives.css) |
| Settings dialog | Small semibold title, quiet flat section list with icons under Personal and then Space, chosen section, Close | List, section, working, error; full-screen sheet | [SettingsDialog.tsx](../../ui/src/pages/settings/ui/SettingsDialog.tsx) |
| Inline confirmation | Consequence text with Cancel on the left and Confirm on the right; danger ink for destructive actions, neutral ink for Move, Reset, Resume, Restore, and Hosted Computer Stop | Idle, armed, working, refused; arming focuses Cancel, Escape cancels and returns focus to the trigger or its persistent fallback, and controls keep a 40px minimum target | [InlineConfirm.tsx](../../ui/src/shared/ui/InlineConfirm/InlineConfirm.tsx) |
| Action menu | A quiet ellipsis trigger and a portaled menu of row actions; Delete stays last in danger ink | Closed, open, disabled; arrow keys, Home, End, and Escape work, and close returns focus to the trigger | [ActionMenu.tsx](../../ui/src/shared/ui/ActionMenu/ActionMenu.tsx) |
| CommandSnippet | Selectable command, Copy control, copy result | Ready, copied, copy failed; 40px minimum target | [CommandSnippet.tsx](../../ui/src/pages/settings/ui/CommandSnippet.tsx) |
| Settings row action | Visible action label inside a hairline row | Ready, working, disabled; 40px minimum target | [ModelSection.tsx](../../ui/src/pages/settings/ui/ModelSection.tsx), [ComputersSection.tsx](../../ui/src/pages/settings/ui/settings/ComputersSection.tsx) |
| Desktop welcome | One centered column with a purple twenty-sided die above the heading. The local action uses solid ink with a quiet remote action below. The address form uses a smaller die. | Welcome, address, working, error | [DesktopLauncher.tsx](../../ui/src/pages/desktop-launcher/ui/DesktopLauncher.tsx), [WelcomeDie.tsx](../../ui/src/pages/desktop-launcher/ui/WelcomeDie.tsx) |
| Desktop update footer | Quiet page foot with the installed version, one status line, and the available actions | Idle, checking, downloading, ready, dismissed, failed, unsupported | [SpacesMenu.tsx](../../ui/src/pages/spaces/ui/SpacesMenu.tsx), [DesktopLauncher.tsx](../../ui/src/pages/desktop-launcher/ui/DesktopLauncher.tsx) |
| Android update banner | Native single-line row above the Space WebView, with version and size beside Update and Not now | Available, dismissed | [MainActivity.java](../../apps/android/android/app/src/main/java/ai/neha/android/MainActivity.java) |
| Android update footer | Quiet chooser foot with the installed version and one update action | Idle, checking, available, cached, failed, unsupported | [chooser.js](../../apps/android/www/chooser.js) |
| Native update dialog | One app-owned dialog for download progress, install permission, and failure recovery | Downloading, permission required, failed, ready to install | [MainActivity.java](../../apps/android/android/app/src/main/java/ai/neha/android/MainActivity.java) |
| Account section | Identity line, Passkeys, Authenticator, Sessions, terminal sign-in, and password forms | Ready, loading, empty, failed; full-screen sheet | [AccountSection.tsx](../../ui/src/shared/account/AccountSection.tsx) |
| Passkeys | Quiet heading, optional-name Add form, hairline rows with name or generic label, addition time, current-session badge, active-session count, inline rename and removal | Loading, empty, failed, working, renaming | [AccountPasskeys.tsx](../../ui/src/shared/account/AccountPasskeys.tsx) |
| Terminal sign-in approval | Standalone single-line bar; one centered 440px column without a card: state heading naming the terminal that asks, one line of guidance, the code as the largest text, one consequence line, quiet Decline on the left and ink Allow on the right; success shows a check and one line | Entry, ready, approving, declining, approved, declined, invalid, unavailable, unknown; signed-out with one reason line over the sign-in form | [TerminalApprovalPage.tsx](../../ui/src/shared/terminal/TerminalApprovalPage.tsx) |
| Terminal sign-in (Settings) | Quiet heading, CommandSnippet, quiet action opening `/device` | Ready | [TerminalLoginSection.tsx](../../ui/src/shared/account/TerminalLoginSection.tsx) |
| Authenticator setup | QR code, selectable secret, Copy control, one-time note, six-digit confirmation | Ready, working, failed | [AccountAuthenticator.tsx](../../ui/src/shared/account/AccountAuthenticator.tsx) |
| Preferences section | Appearance (3-item segmented control), Language (styled `<select>` dropdown in native scripts), Run details (monochrome switch), and synced Sending and Approvals radio lists; each choice keeps the standard row and control pattern | Ready, working, error | [PreferencesSection.tsx](../../ui/src/pages/settings/ui/settings/PreferencesSection.tsx) |
| Chat header | One quiet 52px line: Bot picture and name, 28px bar pills (state, Subagent, Stop, Attention), a 32px icon screen toggle, and a 32px panel toggle while the wide Computer panel is collapsed | Working, waiting, failed, screen open, Computer panel collapsed | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| Attention pill | Solid ink button with inverse ink text and no border, waiting label, compact icon; stays solid ink when collapsed to a phone circle | Waiting | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| Chat empty | Bot picture, heading, prompt chips | No Messages | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| Bot picture | Built-in avatar engines: `dice` (default; twenty faceted Neha v1.0 rounded d20 poses), `grokbot` (eight flat silhouettes with `up` or `left` gaze), `cat_ears` (eight silhouette cats), `cat_coats` (eight illustrated multi-colour cats), and `pixel_guild` (sixteen 32×32 pixel-art companions in two outfits). The first three share eleven measured coat colours, and the cat engines perform live pose-blended motion on active Chat headers, running Activity cards, and editor previews unless reduced motion is enabled. A corner dot marks a wait, an unread answer, or a block on compact list rows | Idle, working, waiting, blocked, thinking, done, unread | [BotAvatar.tsx](../../ui/src/shared/ui/BotAvatar/BotAvatar.tsx) |
| Group row | Group name, member pictures, latest Message, Viewer state | Idle, selected, working, waiting for you, waiting for another, unread | [Groups.tsx](../../ui/src/app/shell/Groups.tsx) |
| Group header | Group name, view switch, member pictures, members control, one overflow holding Mute and a private Leave or owner Delete, state marks | Stream, Threads, Canvas; working, waiting, failed | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| Group members | Sheet with one quiet Threads action above hairline member rows, User and Bot Grants, the Everyone role, Bot subscriptions, and add and remove controls | Loading, ready, working, error | [GroupMembers.tsx](../../ui/src/pages/chat/ui/GroupMembers.tsx) |
| Group canvas | Right panel beside the selected Group view on wide windows, one pushed surface on narrow ones: compact head with Back, title, revision, and last writer; Markdown read view; plain textarea editor with Save and Cancel; inline conflict notice with Reload | Reading, empty, editing, saving, conflict, failed | [GroupCanvas.tsx](../../ui/src/shared/ui/GroupCanvas/GroupCanvas.tsx) |
| Mention picker | Composer popover with resolved Users and Bots and an all-Bots row | Closed, filtering, empty, selected | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| Message | Grey Bot bubble at the start, ink User bubble at the end, File card; Chat keeps a hidden author label, while Group names every author and shows a Bot author's picture | Text, File, failed | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| Time group | Centred time above a span of Messages; a five-minute lull or the day's first span opens one, and the day's label carries that span's time | First span of a day, later span | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| Activity | Card shell, Bot picture, 14px medium title, state, plan progress or step, tools | Working, failed, stopped, expanded | [ActivityCard.tsx](../../ui/src/pages/chat/ui/ActivityCard.tsx) |
| Run details | Overlay over the mounted Chat or Bot panel; 56px Details head with Back and title, quiet metadata, and a 720px reading column of hairline-separated reasoning and merged tool-call rows; phone uses the standard sheet | Loading, ready, empty, failed; earlier and later pages; phone sheet | [RunDetailsView.tsx](../../ui/src/pages/chat/ui/RunDetailsView.tsx) |
| Computer panel | 52px head with a Close, horizontal screen card with a 16:10 thumbnail, start-aligned caption, current work above the sections, quiet section labels, hairline rows, and a one-line Workspace path beside its Copy control | Loading, idle, working, waiting, failed; collapsed, copied, copy failed | [ComputerPanel.tsx](../../ui/src/pages/chat/ui/ComputerPanel.tsx) |
| Search | Query field, Bot, Group, or Board narrowing, File and time narrowings, quiet kind headings, hairline result rows | Loading, empty, no match, failed; full-screen sheet on a narrow viewport | [SearchDialog.tsx](../../ui/src/pages/search/ui/SearchDialog.tsx) |
| Boards | One 960px list measure for empty, loading, Board (Tasks, Canvas, Outputs), Archived, and All Tasks states; a Board list beside its detail on wide screens and a labelled selector on a phone | Loading, empty, populated, archived, deleting, failed | [BoardsPage.tsx](../../ui/src/pages/boards/ui/BoardsPage.tsx) |
| Automations | One full-width 56px head over a 960px list measure; a quiet section per Bot and a hairline row per Automation with its name, when to run, next run, state, and one Pause or Resume, Run now, and Open Bot action | Loading, empty with its hint, populated, running, failed | [AutomationsPage.tsx](../../ui/src/pages/chat/ui/AutomationsPage.tsx) |
| [Vault settings](#vault-settings) | Settings section with **Vault** and one quiet access line beside the ink **Add credential**; centered template choices for the first entry, then search and **Filters** over a hairline list; separate read-only MCP rows; one form drawer | Loading, empty, no match, needs attention, working, read failed, filters open, drawer open | [VaultPage.tsx](../../ui/src/pages/vault/ui/VaultPage.tsx), [CreateCredentialDialog.tsx](../../ui/src/pages/vault/ui/CreateCredentialDialog.tsx), [VaultFieldForm.tsx](../../ui/src/shared/ui/VaultFieldForm/VaultFieldForm.tsx), [ActionMenu.tsx](../../ui/src/shared/ui/ActionMenu/ActionMenu.tsx), [InlineConfirm.tsx](../../ui/src/shared/ui/InlineConfirm/InlineConfirm.tsx) |
| Spaces home | Header with **Admin** for Operators, **Join a Space**, and **Make a Space** (while quota has room) folding inline cards above the list and opening automatically when empty; Open with Rename and Delete in an ellipsis menu; a non-Owner keeps Leave apart, and a disabled Space keeps its disabled state | Active, disabled, Owner, Admin, Member, busy; quota room, quota full, no quota; join ready, refused | [SpacesHome.tsx](../../ui/src/pages/hosting/ui/SpacesHome.tsx) |
| Admin | Shared tab pills over metadata-only tables; Disable, Resume, Restore, and Reset Authenticator use inline confirmation | Invitations, Accounts, Spaces, busy, refused | [AdminView.tsx](../../ui/src/pages/hosting/ui/AdminView.tsx) |
| Approval | Card shell, Bot picture, 14px semibold heading, tool, summary, directory, cautions, reason, scope, ink Allow once, quiet Always allow where a lasting Approval rule applies, danger-outlined Deny, place | Waiting, approved, denied, expired | [ApprovalCard.tsx](../../ui/src/pages/chat/ui/ApprovalCard.tsx) |
| Group Approval | The standard Approval Card; Post and Manage readers receive Allow once and Deny, while Read-only readers see details without answer controls | Waiting for you, waiting for another, approved, denied, expired | [ApprovalCard.tsx](../../ui/src/pages/chat/ui/ApprovalCard.tsx) |
| Credential request | Card shell, the asking Bot's picture and name, entry title, purpose, entry name, warning, fill and existing-entry modes, the shared `VaultFieldForm`, a Save to your Vault checkbox, and Save and continue, Grant and continue, and Not now | Waiting, saved, granted, declined | [CredentialCard.tsx](../../ui/src/pages/chat/ui/CredentialCard.tsx) |
| Composer | Pill, attach control, field, circular send control, activity line, wait or queue notice, attachment chip; a Group keeps a separate mention control | Empty, attached, disabled, queued, working | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx), [Composer.tsx](../../ui/src/pages/chat/ui/chat/Composer.tsx) |
| Group action | Compact alert dialog, consequence text, Cancel, Leave or Delete | Ready, working, refused | [GroupActionDialog.tsx](../../ui/src/pages/chat/ui/GroupActionDialog.tsx) |
| Screen | Picture of a Bot's Screen with Fit and zoom controls and who holds it; a phone's room adds Back, and a wider card adds Full screen | Starting, live, watching, controlling, fitted, zoomed, failed, closed | [ScreenPanel.tsx](../../ui/src/pages/chat/ui/ScreenPanel.tsx) |
| Control request Card | Bot's reason, Take control and Not now | Waiting, answered | [TakeoverCard.tsx](../../ui/src/pages/chat/ui/TakeoverCard.tsx) |
| Attachment | File icon, name, size, remove | Attached | [ChatView.tsx](../../ui/src/pages/chat/ui/ChatView.tsx) |
| App Card | Raised card shell around a framed Card document | Loading, ready, failed | [AppCard.tsx](../../ui/src/pages/chat/ui/AppCard.tsx) |
| File card | Safe raster preview with a View control, name, size, and an independent download control; other Files keep the compact download row inside the Message bubble | Preview loading, ready, failed; metadata pending | [FileCard.tsx](../../ui/src/pages/chat/ui/FileCard.tsx), [FileLightbox.tsx](../../ui/src/pages/chat/ui/FileLightbox.tsx) |
| Page Card | Raised row in the Message bubble: Page label, title, current version, and a quiet update badge | Loading, ready, new updates, private, unavailable | [PageCard.tsx](../../ui/src/pages/chat/ui/PageCard.tsx) |
| Page viewer | Main-area surface with Back, title, version, owner actions, and a framed Page document; Share and Delete open the standard dialog, Cancel before the action | Loading, ready, unavailable, failed | [PageViewer.tsx](../../ui/src/pages/chat/ui/PageViewer.tsx) |
| Task card | Raised card in a Board Tasks view or Thread: state, title, label-value rows, tags, actions; the card takes the reading column and its label column sizes to its text | Ready, working, done, failed, canceled | [TaskCard.tsx](../../ui/src/shared/ui/TaskCard/TaskCard.tsx) |
| Library | Bot details tab: quiet filters, a pinned group, time groups, and hairline Page and File rows with a pin control | Loading, empty, no match, failed | [BotLibrary.tsx](../../ui/src/pages/chat/ui/BotLibrary.tsx) |
| Bot Vault tab | Bot details tab: one quiet credential note, then a **Granted access** hairline list under a **Choose an existing entry** picker and its **Add** action; a chosen entry carries **Revoke** with the standard inline confirmation, and an every-Bot entry carries **All Bots**, a hint that names Settings → Vault, and no per-Bot control | Loading, empty, ready, working, failed | [BotPanel.tsx](../../ui/src/pages/chat/ui/BotPanel.tsx), [InlineConfirm.tsx](../../ui/src/shared/ui/InlineConfirm/InlineConfirm.tsx) |
| Plugin details | The view head's single Back and the Plugin's name, then icon, version, description, facts, preview, connection and Bot controls (monochrome switch rows), Tools folded per server, Skills folded in place, and collapsed technical details; the Contents recap stays in the pre-install preview | Compatible, incompatible, loading, failed, sign-in required, connection failed | [PackageDetailView.tsx](../../ui/src/pages/library/ui/PackageDetailView.tsx) |
| Browse list | Discover search with a 40x40 refresh control, index warnings, localized category groups, and a two-column card directory; one quiet Member note at the top | Loading, empty, no match, index unavailable | [PluginBrowseView.tsx](../../ui/src/pages/library/ui/PluginBrowseView.tsx) |
The Approval Card's fields and answers are owned by [the message specification](../messaging/message/product.md). This document owns their visual presentation.

#### Client update surfaces

[Product behavior](product.md#updates) owns when these surfaces appear. They reuse the neutral type, hairline, quiet action, and inline recovery patterns.

- The Desktop footer sits after page content and above safe-area padding. A top hairline separates it from the page; it uses no card, shadow, or decorative color.
- The installed version stays at the functional step in quiet ink. One status and at most two actions share the row, and each action keeps a 40px minimum target.
- The Beta switch sits below the version row. Users can read its explanation before enabling previews, and the explanation and backup command stay visible while previews are on.
- Downloading uses the existing progress treatment. Ready offers one quiet **Restart to update** action with **Release notes**, and dismissed keeps only the installed version and **Check for updates**.
- The Android banner reserves a 44dp layout row above the WebView and never overlays Space content. The theme supplies its ground and bottom hairline, and the row clears the system insets.
- The banner keeps `Neha vX.Y.Z` and its size on one line, truncating the text before the controls. **Update** and **Not now** keep 40dp minimum targets and sentence case.
- The Android chooser footer is one quiet hairline row at the page foot. It keeps the installed version beside one quiet **Check for updates**, **Update**, or **Install** action.
- One native dialog carries download progress, install permission, and failure recovery. It uses the platform dialog theme, a determinate progress bar when the size is known, and the existing quiet action styles.
- The dialog keeps **Cancel** during download and pairs a failure with **Retry** or the Releases page. Release notes open in the system browser rather than a rich in-app dialog.
- Silent state changes move no focus and open no dialog. The Desktop footer announces status changes politely, and native controls expose their labels and disabled states.
- The Android banner is non-modal. Keyboard and assistive-technology order reaches **Update** and **Not now** without entering the Space WebView.

#### Chips, badges, and tabs

The client draws a small set of control shapes and no further variant:

| Primitive | Anatomy | Where it belongs |
| --- | --- | --- |
| Badge | A pill at the 24px step: a plain label for an owner, a count, or a tag, or a status with a dot that spends the semantic ink | A label or a state that is not a control |
| State pill | The Badge shape with one dot: connected spends `--success`, attention its soft fill and `--attention-line` edge, failed `--danger` over `--danger-soft`, and idle the quiet ink | A status that stands alone |
| Filter chip | A pill at the 32px step, raised at rest, `--line-strong` on hover, and `--accent-soft` with ink and medium weight when chosen; a phone keeps 40px and a 14px inline padding | A narrowing that can be on or off |
| Tab pill | An 8px-corner pill at the 34px step, transparent with `--ink-3` at rest, `--accent-soft` with ink when chosen, and 40px on a phone | A page's own navigation between views |
| Segmented control | A 32px sunken track (40px on a phone) with a raised chosen item and one line of 13px medium labels; phone items share equal width across the track | A compact switch between the views of one stream |

Surfaces MUST NOT define private badge, tag, or status-pill heights outside these five primitives. A chip that makes a choice carries `aria-pressed`; a tab that switches a view carries `aria-selected` where its role asks for it.

#### Vault settings

The Vault is a Settings section, not a main-area surface. It takes the Settings pane's 720px reading measure under a title row that names `Vault`, one quiet access line, and the ink **Add credential** action.

Before the first entry, a centered column of template rows replaces the search toolbar. Each row pairs its icon and label with a trailing chevron, and choosing one opens **Add credential** with that template selected.

With entries, the 40px search field shares a row with the **Filters** button. **Filters** shows the number of active filters and no count when none is active. Choosing it expands the Type select, the Bot select, and the **Needs attention** switch in one panel below the row.

While the search or a filter narrows the list, a result line below the toolbar shows the matching count and **Clear filters**. Neither shows for the whole list.

The list is hairline rows, not cards. A closed row holds the entry's template icon, its label at the body step in medium, and one quiet `{type} · {Bots}` meta line.

A row whose value cannot be read carries a danger-ink **Needs attention** line directly under its head at all times. The row's end holds the quiet **…** action menu.

Choosing the row, not the menu, expands a hairline detail block in place. The block shows the hint, name, readable values, delivery variables, and last use. The name and variables use Geist Mono at 13px `--ink-4`; the hint and readable values stay quiet.

The **…** menu opens the shared ActionMenu with Edit, Replace value, and Remove. Remove stays last in danger ink, and it opens the standard inline confirmation naming the entry's unique name.

Add, Edit, and Replace share the same right-side form drawer. The Create drawer's Template control is one styled select with API key, SSH key, Website login, Database, and Custom.

Changing the template loads its defaults and shows the custom builder only for Custom. Edit shows the read-only type and name. Replace shows the entry's label and name.

**MCP credentials** follows the same hairline list in the section without row actions, and ends each row with a quiet **Manage in Plugins** action. It draws nothing while no server holds a credential.

The drawer opens over Settings. At a viewport wider than 900 CSS pixels it is 520px wide and full height, slides in from the right over the scrim, keeps one scrolling body, and fixes its foot with Cancel before the ink action.

At 900 CSS pixels and narrower it is the standard full-screen sheet, and at 560px the standard bottom sheet with single-column fields. Escape closes the drawer before Settings and returns focus to its trigger.

A refused save keeps the drawer open and shows its error in place; a successful save closes it and confirms in a quiet status line.

Loading draws one quiet loading line in place of the rows. No match keeps the toolbar and its result line with **Clear filters**. A failed read pairs its error with Retry.

At 900 CSS pixels and narrower the section follows the Settings sheet: Back returns to the section list. **Filters** expands the same panel at every width, and row actions stay in the **…** menu.

#### Default Model picker

The picker opens above the Models section while the Settings dialog stays behind it.

- Search filters both Model and Provider names.
- Up and Down move the active Model, and Enter chooses it.
- Opening moves focus to search. Escape or choosing a Model closes the picker and returns focus to the Default Model control.
- Escape closes only the picker first; the next Escape closes the Settings dialog.
- Each Model row has a 40px minimum touch target.

#### Provider cards, Model rows, and the Model configuration dialog

The Models section is a workbench of cards, not a form. A Provider card uses a 32px `--accent-wash` monochrome brand mark (or server icon fallback) at `--r-sm`, a 14px medium name, a 13px `--ink-4` state line, one expand action, and one quiet menu.

The body keeps one search field with its mark at the start and one row per Model.

A Model row carries two lines: a 14px medium display name with the standard Badge for default, disabled, and deprecated, then the identifier in `--font-mono` at 13px beside one `ModelCaps` line. A paused row dims its text, and its switch sits before the gear.

The capability line uses the same marks everywhere: the short context (`200K`, `1M`), a 14px icon for image reading, a 14px wrench for tool calling, a 14px sparkle for thinking, and the rate from the same formatter.

A capability the Model lacks is left out rather than crossed out; a Model whose values are conservative defaults carries one quiet info mark.

The gear opens the Model configuration dialog, which uses the medium 520px dialog and the standard foot. Its sections are hairline-separated, its headings are 13px semibold `--ink-3`, and the two-column field grid collapses to one column at 560px. The dialog is the only surface that edits a Model's resolved fields.

#### Adding a Provider

The Models section and first run both open the shared connection card. Before a vendor is chosen, catalog mode shows one search field over a grid of `vendor-card`s: the popular directory first, and the rest once a search names them.

Each card is a raised hairline surface with a 32px monochrome brand mark (or server icon fallback) and the vendor's name; the custom endpoint is the last card with a plus mark. A chosen vendor collapses to one summary line with **Change Provider**, so the key is never asked for twice on one screen.

#### Account section

The Account section keeps one quiet identity line with the signed-in Account's display name and current role. Its blocks use the Settings section's hairlines and inline recovery.

| Part | Layout |
| --- | --- |
| Sessions | Loading and ready-empty replace the rows with one quiet line. A failed read keeps the section in place and pairs its error with Retry. |
| Terminal sign-in | The CommandSnippet and a quiet action opening `/device`; the block holds no code field and no approval control. |
| Authenticator setup | The QR code and selectable secret share one enrollment block. Copy stays beside the secret, with the one-time note. |
| Passkeys | Loading and ready-empty replace the rows. A failed read pairs its error with Retry. Each row shows its name or generic label, addition time, current-session badge, and active-session count. |
| Password | Current password takes a full row. New password and confirmation share the next row when width permits. At 560 CSS pixels and narrower, all three fields stack; the submit action stays end-aligned. |

#### Passkeys

- The Add form uses a persistent optional-name label and an example placeholder. A saved row leads with the name or generic Passkey label; addition time, current-session badge, and active-session count stay secondary.
- Rename edits the name in place. Enter saves and Escape cancels; either close returns focus to Rename, while a refused save keeps the draft and focus.
- The removal hint states the active-session count. For the current session's passkey, it also states that this device signs out immediately.

#### Inline Settings editors

| Editor | Focus on open | Focus after close |
| --- | --- | --- |
| Computer Rename | Name input | Rename trigger |
| Passkey Rename | Name input | Rename trigger |
| Hosted Computer quotas | Per User input | Change quotas trigger |
| Authenticator setup or removal | Six-digit code input | Authenticator action control |

Close means a successful Save or Confirm, Cancel, or Escape. A refused write keeps the editor, its draft, and focus.

#### CommandSnippet

The command uses Geist Mono and stays selectable. Copy sits beside it with a 40px minimum target. Copy feedback is announced as a status, and a failed copy leaves the command selectable for manual copy.

#### The Space chip

The Space chip sits between the account and the plus in the roster's top row.
It appears on every client that can reach more than its own Space, and it
names the Space on screen. In the desktop app it opens **Spaces**; in a
browser, an installed window, or the Android app it opens a quiet menu of its
own.

The Neha mark belongs to standalone entry pages.

| Part | What it shows |
| --- | --- |
| Space mark | A rounded square carrying the first letter of the label; it is ink on the Space on screen and sunken on every other Space |
| Label | The Space's label, or the Hosted Space's directory name and then its host, cut to one line before the caret |
| Caret | The fold that says the chip opens a list |
| Count | The desktop app's number of Bots waiting in the other Spaces, as one ink pill; it is absent while none waits, and a Hosted Space shows no count because the page cannot read the other Spaces |

The chip is one control for a pointer and a keyboard, and its accessible name
is the Space's label and, in the desktop app, the waits in the other Spaces.

The desktop picker keeps its header in place while the content scrolls. Each
Space uses the chip's mark beside its name, with the host and status below.

The current Space has a soft fill and a check. A ring around the mark shows
keyboard focus independently of the current Space.

The Add action aligns with the Space names. A single hairline separates the
Space actions from the [update footer](#client-update-surfaces).

The Hosted menu is the account menu's popover at up to 288px. It shows the
Space's name over its host and the User's role, a hairline, then **Your
Spaces**, **Join a Space**, and **Space settings**.

**Join a Space** folds one 40px field (44px on a phone) out under itself, with
**Cancel** before **Continue**; its error is a quiet danger line under the
field. The menu holds Escape: the first press leaves the field, the second
closes the menu and gives the chip its focus back. No row is a heavy form.

The chip appears only when the page knows a deployment root for the Space. A
Local Space and a single-Space self-hosted Space in a browser keep the roster
as it was, without a chip or its menu.

#### Conversation geometry

The reference's conversation values the client applies:

| Part | Value |
| --- | --- |
| Bubble | 18px corner; 12px 16px padding; `--accent-wash` fill for Bot turns and `--ink` for User turns; at most 82% of the reading column, 84% from 561 to 900px, and 86% at 560px and narrower; no tail and no per-Message border |
| Reading column | 720px at most, centred with growing side gutters. On a wide viewport the header, stream, and composer share its edges |
| Turn spacing | 4px between consecutive turns by one author, about 16px where the author changes; a day or time label opens its span above them |
| Turn actions | One quiet bar floating over the empty end of a Group turn's author line without covering short bubbles: Reply, and Promote to Board on a root; it turns opacity only, so a pointer never moves a Message; a phone places it cleanly below the Message bubble with 40px targets |
| Chat header | One quiet 52px line with a soft bottom fade: 26px Bot picture, name at the body step, 28px bar pills (state, Subagent, Stop, and solid-ink Attention), a 32px icon-only screen toggle, and a panel toggle when the wide Computer panel is collapsed; no rule separates it from the stream |
| Time group | Centred, 13px, in the quiet time role (`--ink-time`, `#767676` light / `#9a9a9a` dark); a five-minute lull or the day's first span opens one, and the day's label carries that span's time |
| Composer | Rounded capsule (`25px` corner, 50px tall on one line and bottom-aligned when multi-line), 1px `--control-line`; 36px ink send circle; supports clipboard paste and file drag-and-drop; at a 560px viewport and narrower the `+` sits inside the same 48px pill, with a 40px hit area around a 38px visible send circle and 16px text, and its placeholder asks the Bot (`Ask {name}`); a Group puts its `@` mention control inside the pill too |
| In-chat card | Raised surface, 1px `--line`, 14px corner; 14px semibold titles on the Approval and Credential cards, 14px medium on the activity title. A Question Card takes the Bot bubble's measure, omits its heading when Question text is empty, and pads multi-line option buttons at least 8px 12px; Approval and Credential cards take the reading column |
| Task card | The in-chat card shell at the reading column's width; its label column starts at 64px and grows to the label's text |
| File card | 10px corner; preview on a `--sidebar` well, name, size, and download; a file-only Message omits the bubble's grey padding so the card stands at its own width |

### Message Markdown

A Bot Message MAY render the supported GFM subset. A User Message and a Question Card keep literal text.

Headings map from the Message's depth to `h2`–`h6` using title (17px), large (16px), body (14px), and functional (13px) steps; Chinese Markdown headings reset letter spacing to `0`. Body text keeps 14px at 1.5 line height, and lists, quotes, links, and rules use the existing ink and line roles.

- Task list checkboxes align horizontally beside their item text on one row, with nested lists indented under the text column. Multi-paragraph list items preserve spacing between paragraphs and drop trailing margin on the last paragraph.
- Code stays inside the bubble width and scrolls locally at 13px mono on `--raised` with a 1px `--line`, a 10px corner, a language label, and a 40px Copy control. Code focus rings draw inset inside the clipped frame, and Copy shows visible feedback on both success and failure.
- Tables scroll locally at 13px with `--line` hairlines and a 10px corner. GFM column alignments (`left`, `center`, `right`) MUST take precedence over default alignment; header cells stay single-line while data cells wrap prose inside bounded widths.
- Raw HTML and image alt text render as literal text, links inherit the ink with a `--line-strong` underline, and Markdown adds no syntax colors.

The reference's panel, dialog, and card values the client applies:

| Part | Value |
| --- | --- |
| Computer panel | 320px collapsible panel beside the Chat; white surface; 1px `--line` column border; 16px section rhythm; Current work sits above Details, and long Workspace paths truncate to one line with a copy control |
| Panel head | One 52px line aligned with the Chat header: 13px medium tertiary title and a 32px Close control |
| Screen frame | A clickable horizontal Computer card with a 3:1 `--control-line` border and a 16:10 thumbnail for a Computer with a screen that opens the Screen and collapses while the Screen is open. The compact status row uses the sunken ground |
| Screen card | The inline card on the reading column: the picture fills a frame of at most 60vh or 520px, and a 32px foot holds the gesture hint, Fit, zoom out, zoom in, and Full screen |
| Screen room | One full-viewport surface over the Chat: a safe-area head with a 44px Back circle, then the picture between the head and a safe-area foot with 44px Fit and zoom controls |
| Screen caption | Start-aligned under the frame with balanced wrapping, 13px `--ink-4` |
| Panel section label | 13px medium `--ink-4` |
| Panel row | 8px vertical padding; hairline rules; 13px label in `--ink-4` and 13px value in `--ink-2` |
| Details head | 56px line: 32px Back, 42px picture, single-line truncating 16px semibold name, 13px sub line, and non-shrinking right actions |
| Plugins head | 56px full-width line with a hairline rule; the inner column takes the 960px list measure or the 720px reading measure; Back is a 32px square at rest and a 44px circle on a phone |
| Details tabs | Quiet pills: 8px corner, 6px 12px padding, 14px medium; the chosen pill is `--accent-soft` |
| Details section title | 16px semibold |
| Details row | 12px vertical padding; hairline rules; 14px medium label and 14px value, with an optional 13px `--ink-4` note |
| Dialog | White sheet, 14px corner, the soft shadow alone; a 56px head with a 16px semibold title and 32px Close; 440px compact, 520px medium (auto height), or 1000x720 wide (Settings only); Cancel left, primary right |
| Page viewer dialogs | The standard dialog at medium (520px) for Share or compact (440px) for Delete, auto height; one head, a body of hairline rows, and a foot with Cancel before the action |
| Group members sheet | One quiet Threads action above hairline member rows; a role label is the standard Badge at the 24px step |
| Settings list | Personal groups Preferences, Usage, Notifications, Vault, Personal Computers, and Account above Space, which groups General, Models, Usage & Limits, Space Computers (when Hosted Computers are enabled or present), and Members (with Space invitations inside it). Each group is one flat list with no nested subgroup. The wide sheet places its list in a 224px column and marks the selected row with `--accent-soft` |
| Settings section title | 16px semibold |
| Settings pane | Form content stays within the 720px reading measure; Account blocks separate with hairlines |
| Search row | A hairline rule between rows; 10px 8px padding; 14px medium title, 13px secondary snippet, 13px `--ink-4` meta |
| Search select | 32px tall on desktop, aligned with the FilterChip; a phone keeps 16px text and a 40px target |
| New Bot dialog | Wide viewport: a centered raised medium dialog (520px), 14px corner, the soft shadow alone, while the roster stays in place. Phone: the same dialog rises from the bottom with 20px top corners, the floating title pill and close circle; its fields scroll and the actions stay pinned. Both hold the large live preview, the series switcher (`dice`, `grokbot`, `cat_ears`, `cat_coats`, and `pixel_guild`), the active engine's controls, the name field, the Computer choice, Cancel, and the ink primary action |
| Account menu | Raised popover, 8px corner, the soft shadow alone, 13px rows |
| App Card | Raised, 1px `--line`, 14px corner |

The reference's roster values the client applies:

| Part | Value |
| --- | --- |
| Roster row | 48px tall, 6px 10px padding, 10px corner, 10px between the picture and the text; a soft filled pill when selected; no rules between rows; 44px minimum touch height at 900px and narrower (45–47px measured) |
| Roster picture | The Bot's chosen avatar engine inside the square picture slot (32px still in a row, 26px in a Chat header with live cat motion when active, 42px still in Bot details); a Group row uses a fixed 32px composite tile (2x2 mosaic or 2px cutout-separated pair) aligned to the same axis |
| Roster type | A 14px medium name over one 13px line: the state at medium, or the preview in tertiary grey; the time in quaternary grey |
| Search entry | A field-shaped pill, 34px tall (44px at 900px and narrower), 8px corner, `--sunken` fill, magnifier and placeholder in quaternary grey |
| Roster top | One row with the account avatar at the left and the plus that opens the New menu at the right; the menu is the account menu's popover, aligned to the plus. The Space chip sits between them: the desktop app's picker trigger, or the Hosted Space's quiet menu. Search follows directly below |
| Roster foot | All Tasks, Automations, and Plugins foot rows |

The reference's phone composition values the client applies at 900px and narrower:

| Part | Value |
| --- | --- |
| Phone Chat header | No bar: transparent ground and no rule; a white Back circle and a white name pill at the same step, whose button covers the whole pill as one target. A 560px viewport and narrower takes 40px, a 28px picture, and a 112px minimum name-pill width; the 561–900px band takes 44px and a 32px picture. The name keeps the 16px medium step and truncates inside the pill |
| Phone header controls | Working, Stop, and a Bot's screen toggle as 40px white pills with a hairline edge; the Attention control keeps solid ink fill and inverse icon; at 560px and narrower Subagent collapses to a 40px icon-with-count control, and header controls show glyphs alone with accessible names |
| Phone composer | At a 560px viewport and narrower, one 48px white pill (50px with its edge) carries the 1px `--control-line` border. A 40px `+` hit area and a 40px hit area around a 38px ink send circle sit inside it, with no second field edge. The 561–900px band keeps the 44px `+` circle beside the 44px pill field and the 40px ink send circle. Both use 16px text; the placeholder asks the Bot (`Ask {name}`) |
| Phone bubble | 20px corner; 9px 14px padding; 84% of the reading column from 561 to 900px and 86% at a 560px viewport and narrower; 4–5px between same-author turns and about 16–19px where the author changes |
| Phone inline card | 16px corner on the raised white shell the wide card carries; the Control request Card keeps the Approval Card's shell and its two 40px actions |
| Phone screen | The Bot's screen as one full-viewport room above the Chat: a 56px head with a 44px Back circle, the Bot's name, its state, and the 40px control action, then the picture between the head and a foot with the gesture hint and 44px Fit, zoom out, and zoom in controls; the safe areas stay clear |
| Phone roster | White ground without the sidebar fill or a column rule; 44px search pill; 56px rows with 8px 12px padding, a 12px corner, 12px between picture and text (with a 16px corner star mark on the owner's Primary Bot avatar), and a visible **…** control on every available row |
| Phone sign-in | Centred mark and one-line tagline on the white ground, with the Bot pictures as hidden decoration on two anchored bands above the mark and below the form, clear of the ink action; one ink pill action at 50px; 48px pill fields |
| Phone sheet | Rounded 20px top corners over the scrim, a floating 44px title pill, and a 44px close circle; the Bot details pane takes the same sheet and floating header. The Settings title names the full section, including Personal Computers or Space Computers |
| Safe areas | Every phone surface carries the top and bottom insets; the roster clears the notch and the home indicator, and the composer sits above them |

### Patterns

These patterns state composition; behavior is in [product.md](product.md).

- First run: Neha opens directly in its real Chat with a non-persisted greeting turn and quick Provider choices above the locked composer, unlocking in place on connection (the standalone Setup canvas stays as fallback when no Chat exists).
- Empty: a Chat with no Messages groups the Bot's picture and starting prompts above the composer. The roster and no-selection states use text alone.
- Waiting: the roster row names the wait, the followed Run uses one header attention pill, and the stream shows one waiting Approval Card at a time; each Control request has one raised Card in the stream. The pill names what waits: an Approval, a Question, a Credential request, a Control request, or the User's Screen.
- Failure: one inline recovery line; no modal.
- Narrow Chat: one surface at a time, floating Back and name circles over the ground, and the composer at the foot.
- Group: on desktop, a turn's quiet actions float at the empty end of its author line without covering short bubbles; on a phone, they sit cleanly below the Message bubble. The header keeps Mute and Leave or Delete in one overflow beside the view switch, and the Group's name keeps its readable basis.
- In Search, the query field and Close share the top row. Filters wrap beneath them and stay in place while matches scroll.
- Management: the Bot details header and tabs stay in place while the selected section scrolls. The Settings dialog holds the keyboard until it closes.
- Boards: a Board opens on Tasks beside Canvas and Outputs; Archive and Delete use the standard inline confirmation.
- Automations: Pause or Resume and Run now stay visible; Edit time, Edit prompt, History, and Delete share an ellipsis menu. Delete uses the standard inline confirmation.
- Settings: Personal rows precede Space rows, and Preferences is first. Each group is a flat list; the narrow sheet opens on the list, and its header keeps the full Personal or Space Computers title.
- Plugins: Discover is the default, Added shares the view head, and Manual add stays quiet. Discover draws two-column light cards with a shared 40px icon slot; Added uses hairline rows with the same slot, and a row action is a quiet 40px text control.
- Plugin details: connection and Bot controls precede read-only Tools and Skills. Tools fold per server, a Skill's details fold in place, technical details stay collapsed, and the view head's single Back hides the list tabs.
- Vault: the section lives in Settings and follows its Back rule. Search and **Filters** stay above the hairline rows.
- Vault rows: a row expands in place and every row action shares the **…** menu. Remove uses the standard inline confirmation with the entry's unique name, and Add, Edit, and Replace open the right-side drawer or the standard sheet below 900px.
- Bot Vault: the **Choose an existing entry** picker and its **Add** action stay above the **Granted access** list. A chosen entry carries **Revoke**, while an entry every Bot MAY use carries **All Bots** and no per-Bot control.
- Page: the Card stays a compact row in the stream; the viewer covers the main area with Back in its head. Owner actions sit in the head, Share and Delete open the standard dialog with Cancel before the action, and a private Card is text-only.
- Run details: the reader covers the main area while the Chat or Bot panel stays mounted. Its rows are hairlines rather than nested cards, and Geist Mono is limited to tool names, commands, and serialized input or output.
- Run details tools: a built-in tool's name is the reader's language; a tool an MCP server names keeps the server's spelling in Geist Mono.
- Run details entries: the reply entry reveals with opacity only. Activity and Recent runs entries stay quiet, and every entry keeps a 40px touch target.
- Screen: a phone gives the screen its own room with Back, while a wider card stays in the stream and expands to Full screen. Fit is the first view, and the foot names the gesture the current control allows.
- Mobile controls: 40px primary and row-action controls, including the screen's Take control and I'm done, the Control request Card's actions, the Group view pills, the Bot model row and trigger, and the Tool fold. The screen room's Fit and zoom controls take 44px.
- Mobile rows: 40px row Remove, Space-list actions, and field rows, with Spaces Close using the 44px Close circle. Bot details keeps its tabs on one scrollable row.
- Mobile navigation: 44px circles for navigation and attachment, a 44px Page Back, a 44px attachment row, and safe-area padding. The Chat header's Back circle and the compact composer's `+` are 40px exceptions at a 560px viewport and narrower.
- Mobile fields: form fields use at least 16px text so the browser does not zoom on focus, including the Search select, the Group or Board member role, the Task assignee, the Board filter selector, and the Space rename field.
- Installed: the client fills the dynamic viewport and keeps the composer above the keyboard.
- Phone sign-in: the decoration is hidden from readers, and reduced motion leaves it still.
- Localization: Chinese uses the product's translated terms. Code, commands, and serialized values stay in English.

### Accessibility

- The theme is the User's choice for the browser; Light and Dark do not depend on the device's preference.
- Focus shows a visible indicator with at least 3:1 contrast.
- A control answers a press with a pressed state.
- A row action's accessible name includes its visible action and the row item's name.
- A Vault row's **…** action names the entry it affects.
- A Bot Vault grant or revoke action names the Bot and the entry it affects.
- Primary touch controls meet the 40px target.
- Navigation and attachment circles use 44px, except the Chat header's Back circle and the compact composer's `+` at 560px and narrower. The language switch uses the 40px touch floor on a phone.
- A controlled Screen takes the keyboard focus, so keys reach the Screen without first clicking it.
- A watched Screen offers Fit and zoom buttons, and the arrow keys pan a focused picture. Those local gestures never send input to the Screen.
- Reduced motion is honored.

### Do's and Don'ts

- Do use the semantic tokens and radius scale in [tokens.css](../../ui/src/shared/styles/tokens.css).
- Do reuse an existing component and state.
- Do keep the chrome neutral; a Bot's picture and the semantic marks carry the only color.
- Don't place a kicker or eyebrow above a heading.
- Don't set labels or kickers in uppercase; they keep the sentence case of the User's language.
- Don't draw a display-size heading in a panel, dialog, or details surface.
- Don't put a card inside a card: a details row is a hairline-separated line, and a dialog's section is not a raised block.
- Don't show internal implementation copy: no cookie names, storage details, or protocol diagnostics; a File's size is user data.
- Don't use monospace outside code, commands, URLs, and machine data.
- Don't combine a border and a shadow on one surface.
- Settings metadata editors and access explanations use hairline-separated blocks, not raised cards inside the dialog.
- Don't label the one-action Approval `Allow` in the browser. The browser uses `Allow once`; the canonical answer remains Allow.

## Token contract

| Group | Contract | Source |
| --- | --- | --- |
| Color | White or near-black ground, black or light ink, one semantic role list per theme; no hue in the neutral roles; 4.5:1 body, placeholder, and selected-row text contrast; `--line-strong` resting field edges stepping to 3:1 `--control-line` on hover, checkboxes, switches, and the composer. | `--ground`, `--ink`, `--accent`, `--line-strong`, `--control-line` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Theme | System follows the device; Light and Dark pin the client; both themes stand behind one token list, and no component carries a theme-specific rule. | `data-theme` in [tokens.css](../../ui/src/shared/styles/tokens.css), the pre-paint script in [theme-boot.js](../../ui/public/theme-boot.js) |
| Type | 13px functional floor; 14px body; role-named scale; Inter substitutes the product's Chirp under the OFL. | `--font-*`, `--text-*` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Space | 4px scale; the shared steps are tokens. | `--sp-*` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Radius | Chat bubbles 18px, and 20px on a phone; the composer is a full-round pill; raised cards and panels 12–14px, and 16px for phone inline cards; fields and File cards 10px; controls 8–10px; pills for small controls. | `--r-*` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Measure | One 720px reading column for prose, forms, and details; one 960px measure for a list or a master-detail view; a 24px page gutter, 14px on a phone. | `--measure-read`, `--measure-wide`, `--gutter-page` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Elevation | Border or shadow, not both; no default card shadow. | `--line`, `--line-strong`, `--control-line` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Control heights | Fixed 4px-grid steps (24, 28, 32, 40, 44, 52, 56px) plus 34px for Tab pills; standard buttons and fields share 40px. | `--h-*` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Stacking | Four ordered z-index tiers: sticky < overlay < modal dialog < portal popover. | `--z-*` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Container adaptation | Narrow containers inside wide viewports adapt inline cards and forms via CSS container queries. | `@container` rules in client stylesheets |
| Picture | Multi-engine Bot avatar shell with five built-in engines: `dice` (default: twenty faceted Neha v1.0 rounded d20 poses shaded via `color-mix`), `grokbot` (eight flat silhouettes with `up`/`left` gaze), `cat_ears` (eight silhouette cats with live parametric ear/eye/paw motion), `cat_coats` (eight bespoke illustrated cats sharing the same motion engine), and `pixel_guild` (sixteen crisp 32×32 pixel-art companions in `a`/`b` outfits). Colour-aware engines share `--bav-c-*` and `--bav-eye` (flipping to `--ground` on black); each SVG uses unique `clipPath`/`mask` ids. Roster rows stay still while active Chat headers, running Activity cards, and editor previews animate unless reduced motion or hidden tabs apply. A corner dot (5px sm, 6px md, 7px lg) with a 2px cutout marks waits, unread answers, or blocks on compact list surfaces; XL previews omit the dot so avatars express state directly. | `--bav-c-*`, `--bav-eye` in [tokens.css](../../ui/src/shared/styles/tokens.css); [BotAvatar/engine.ts](../../ui/src/shared/ui/BotAvatar/engine.ts); [BotAvatar/engines/index.ts](../../ui/src/shared/ui/BotAvatar/engines/index.ts); [BotAvatar/engines/cats/paint.ts](../../ui/src/shared/ui/BotAvatar/engines/cats/paint.ts); [BotAvatar/engines/pixelGuild/pixelGuildArt.ts](../../ui/src/shared/ui/BotAvatar/engines/pixelGuild/pixelGuildArt.ts) |
| Motion | One easing token; 140ms for hover and press feedback. | `--ease-soft` in [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Touch | 40px primary, row-action, and language-switch controls; 44px navigation and attachment circles on a phone, including the screen room's Back circle and its Fit and zoom controls, except the Chat header's 40px Back circle and the compact composer's 40px `+` at 560px and narrower; 40px hit areas around the 28px die-colour swatches. | [tokens.css](../../ui/src/shared/styles/tokens.css) |
| Link | A link inherits the ink and carries its underline in `--line-strong`; the browser's blue and a visited hue never appear. | the `a` rule in [reset.css](../../ui/src/shared/styles/reset.css) |
| Breakpoints | 900px product boundary; 1280px Computer panel boundary; 1080, 560, and 360px visual breakpoints. | [product.md](product.md), [ComputerPanel.tsx](../../ui/src/pages/chat/ui/ComputerPanel.tsx), [tokens.css](../../ui/src/shared/styles/tokens.css) |

These rules are the contract. The exact values live in [tokens.css](../../ui/src/shared/styles/tokens.css). A change to a value that keeps these rules does not change this document.
