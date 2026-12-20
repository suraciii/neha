# Approvals and Vault

## Sub-features

- `approval-cards`: Pausing a Run on a gated tool (`shell`, `write_file`, `run_skill_script`, MCP tool), deciding Allow / Always allow / Deny, and resuming.
- `questions`: Pausing on a structured Question card and resolving via Answer (`--option` or text) or Skip.
- `rules`: Managing Bot allow/ask Rules (`--tool`, prefixes, `--server`, `--skill`/`--script`) where equal-priority `Ask` beats `Allow`.
- `approval-settings`: **Settings → Approvals** holds the approval mode and the saved rules and only reports the rest. Under Auto review an **Approval model** row marked **Space-wide** reads **Current: {name} · {source}** (or **No usable review model**) with **Open model settings** for an Admin, because the Space's review Model is chosen under **Approval model** in **Space → Models** (`select[name="space_review_model"]`) or with `neha space review-model set <model-id>`; a **Personal Computers** group summarizes each Local Computer's execution policy in one sentence with **Open computer settings**, because the policy is edited only on the Computer's detail page. The **Manage approval settings** link on an Approval card still opens this section (`ui/src/pages/settings/ui/settings/ApprovalsSection.tsx`).
- `vault-entries`: Creating, editing, replacing, removing, and granting Vault credentials (`secret`, `ssh`, `login`, `database`, `contact`, `custom`) without ever passing raw secrets on CLI flags.

## How to get to it (user POV)

- Pending Approval, Question, and Vault request cards appear inline in the waiting Chat/Thread and badge the roster row (`attention`).
- Open **Settings → Personal → Vault** (`/settings/vault`). On a fresh Space, check all five counts are zero. Choose **API keys → Add API key**, save a dummy value, and verify **Search Vault** finds the label but not the saved secret. The **Add credential** menu (shown as **Add** on a phone) offers all six templates.
- CLI entry points:
  - `neha approval list`, `neha approval show <id>`, `neha approval allow <id> [--always]`, `neha approval deny <id>`
  - `neha question list [--chat <id> | --group <id>]`, `neha question answer <id> [--option N] [TEXT]`, `neha question skip <id>`
  - `neha rule list [--bot <id>]`, `neha rule add ...`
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
- Approval ambiguity (shell metacharacters, `..`, whitespace paths) fails closed when any matching `Ask` rule exists. A lasting Allow shell prefix matches at a word boundary and refuses compound operators, substitutions, redirections, and non-read-only pipes; it still accepts safe stderr redirects and read-only filter pipes (for example `cargo test 2>&1 | tail -n 20`). Derivation refuses interpreters, wrappers, env prefixes, leading options, and destructive heads, and an SSH Computer has only Ask every / Run directly.
