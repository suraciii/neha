# Approvals and Vault

## Sub-features

- `approval-cards`: Pausing a Run on a gated tool (`shell`, `write_file`, `run_skill_script`, MCP tool), deciding Allow / Always allow / Deny, and resuming.
- `questions`: Pausing on a structured Question card and resolving via Answer (`--option` or text) or Skip.
- `rules`: Managing Bot allow/ask Rules (`--tool`, prefixes, `--server`, `--skill`/`--script`) where equal-priority `Ask` beats `Allow`.
- `approval-exceptions`: User-wide plain-language **Always ask me** / **Can be auto-approved** rules sent through `preference_list` as `approval_exceptions`; the built-in `builtin:payments` exception backs **Payment confirmation** (`enabled: true` = **Ask every time**, `false` = **Follow approval mode**); layer 1 adds enabled Always ask me rules to every Bot system prompt in all three approval modes (strictly above the User's original request); layer 2 fences the enabled Always ask me and Can be auto-approved rules for the existing Auto review Model without any extra LLM call.
- `approval-settings`: **Settings → Permissions** (`/settings/approvals` retained; nav label **Permissions**) is one page: **Approvals** with the three approval modes (Standard / Auto review / Minimal prompts), **Payment confirmation** (Ask every time / Follow approval mode; choosing Follow first confirms "Stop confirming each payment?" and writes the built-in payment exception off), and the **Approval model** row only under Auto review (Admin editable, non-Admin read-only); **Exception rules** with **Always ask me** and **Can be auto-approved** groups (the second reads **Paused** outside Auto review and stays hidden when empty), 200 Unicode characters and at most 20 rules, inline add, inline confirm on remove, and no edit or enable toggle; **Tool permissions** as a subpage (back label **Back to permissions**) with **Saved rules** (every saved Ask and Allow rule, including screen/application/MCP/skill rules and rules written by **Always allow**, human-readable with visible warnings when its target Computer is removed, unpaired, revoked, or unnamed on an SSH rule, and inline remove) and **Add rule** (Bot you own, paired Local/SSH Home or granted Computer, Action = Read files / Write files / List files / Run commands, Command prefix or Path prefix, Handling = Ask first / Allow; Hosted Computer not a target; empty-prefix Allow confirmation; duplicate shows "This rule already exists." and cannot be saved; no edit); **My computers** listing only the caller's Local (3 tiers) and SSH (2 tiers) Computers with inline, optimistic, rollback-on-failure execution-policy changes, the Computer's name or the more button (**Computer settings: {name}**) opening the real **Settings → Computers** detail, an SSH endpoint change resetting the policy to Ask every time, and a Minimal prompts note when a Local Computer is not set to Run directly. The **Permission settings** link on an Approval card still opens this section (`ui/src/pages/settings/ui/settings/ApprovalsSection.tsx`, `ui/src/pages/settings/ui/settings/ToolsPermissions.tsx`). The Bot settings **Approval rules** tab is read-only with delete and **Manage in Permissions**, keeping memory editing (`ui/src/pages/chat/ui/botPanel/RulesTab.tsx`).
- `vault-entries`: Creating, editing, replacing, removing, and granting Vault credentials (`secret`, `ssh`, `login`, `card`, `database`, `contact`, `custom`) without ever passing raw secrets on CLI flags. Payment cards validate locally, derive `brand`/`last4`, never enter shell environments, and always require a one-time confirmation before blind fill.

## How to get to it (user POV)

- Pending Approval, Question, and Vault request cards appear inline in the waiting Chat/Thread and badge the roster row (`attention`).
- Open **Settings → Permissions** (`/settings/approvals`). Verify the nav label and the page order **Approvals**, **Exception rules**, **Tool permissions**, **My computers**; the three mode options; Payment confirmation switching to Follow only after its confirmation; the Approval model row only under Auto review; the Exception rules add/remove and paused Can be auto-approved group outside Auto review; the Tool permissions subpage's Saved rules, Add rule form, and empty-prefix Allow confirmation; and each Computer's inline policy plus its **…** link to **Settings → Computers**.
- Open **Settings → Vault** (`/settings/vault`). On a fresh Space, check all five group counts (**All**, **Logins**, **Payment**, **Contacts**, **Secrets**) are zero. Choose **Payment → Add Payment card** (or open **Add credential** / **Add** on phone, which offers all seven templates), save a test card or secret, and verify inline **Search Vault** finds the label and masked metadata but never the saved secret.
- CLI entry points:
  - `neha approval list`, `neha approval show <id>`, `neha approval allow <id> [--always]`, `neha approval deny <id>`
  - `neha question list [--chat <id> | --group <id>]`, `neha question answer <id> [--option N] [TEXT]`, `neha question skip <id>`
  - `neha rule list [--bot <id>]`, `neha rule add ...`
  - `neha approval exception list`, `neha approval exception enable builtin:payments` (**Ask every time**), `neha approval exception disable builtin:payments` (**Follow approval mode**)
  - `neha vault list`, `neha vault requests`, `neha vault set <name> --label ... --hint ... [--secret-file KEY=PATH]`, `neha vault replace <id>`, `neha vault submit <request> [--grant-entry <id>]`, `neha vault decline <request>`
  - `neha space review-model [set <model-id> | clear]` shows, chooses, or clears the Space's review Model for Auto review; `neha preference review-model` stays an alias that names its new home on stderr

## Driving it with control-neha

```bash
STATE=/tmp/neha-verify-state.json

node .agents/skills/verify-neha/control-neha.mjs launch --state "$STATE" --with-mock-model
node .agents/skills/verify-neha/control-neha.mjs setup-owner --state "$STATE"

# Verify CLI help & secret-flag surface against the real compiled binary
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- approval --help
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- vault set --help
node .agents/skills/verify-neha/control-neha.mjs cli --state "$STATE" -- rule add --help

node .agents/skills/verify-neha/control-neha.mjs teardown --state "$STATE"
```

Pair live verification with the deterministic security suites:

```bash
cargo nextest run --locked --all-features -p neha-space bot::approval
cargo nextest run --locked --all-features -p neha-mcp redact
cargo nextest run --locked --all-features -p neha-app cli::tests::cli_exposes_no_raw_secret_value_flags
```

## Gotchas

- `neha vault set`, `replace`, and `submit` intentionally refuse raw secret CLI arguments; pass single values through `NEHA_VAULT_VALUE` or structured fields through `--secret-file KEY=PATH` (outside the repo).
- `neha approval`, `rule`, and `vault` commands talk to a Space through a saved CLI Session (`neha login`); unauthenticated invocations exit non-zero by design.
- Approval ambiguity (shell metacharacters, `..`, whitespace paths) fails closed when any matching `Ask` rule exists. A lasting Allow shell prefix matches at a word boundary and refuses compound operators, substitutions, redirections, and non-read-only pipes; it still accepts safe stderr redirects and read-only filter pipes (for example `cargo test 2>&1 | tail -n 20`). Derivation refuses interpreters, wrappers, env prefixes, leading options, and destructive heads, and an SSH Computer has only Ask every time / Run directly.
