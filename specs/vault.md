# Vault

## Why

Bots need API tokens, logins, SSH keys, and database credentials for real work, yet raw secrets in chat leak into history, models, and logs. Vault gives each User one private place to store credentials so chosen Bots can use them without reading them.

## Why this way

- **Write-once secret isolation**: Separating public metadata (label, hint, non-secret fields) from write-only secret fields lets Bots know *when* a credential applies without ever seeing its secret bytes.
- **User-owned and Bot-scoped**: Credentials belong to one User and explicitly target all, chosen, or no Bots—keeping personal logins private even inside shared Spaces and Groups.
- **Templates plus custom shapes**: Built-in templates cover single-secret, login, payment card, SSH, database, and contact entries; custom schemas handle arbitrary structured credentials without custom backend code.
- **Payment card isolation**: Payment cards derive non-secret network and last-four metadata on the Space and never enter shell or skill-script environments. Every Bot blind fill requires a one-time User confirmation, even under `Minimal prompts`.
- **Inline secure forms & blind fill**: Bots request logins, payment cards, or Run-only codes in Chat, and the User answers in a secure form. The value reaches shells (except payment cards) or is blindly typed into Screens and apps.
- **User-initiated Screen fill**: While the User controls a Screen, the User MAY fill a saved login, payment card, or contact field into the focused field as their own action. Only single-line text, integer, and number fields fill; multiline file fields and booleans are refused.
- **Blind fill leaves no audit Event**: A Screen fill's value never returns to the browser, Bot, or Record, and the fill records no audit Event.

## Principles

- **Secrets never enter Bot context or the Record**: Secret values are never read back—not even to their owner—and never enter Events. Tool results are scrubbed before the Bot reads them.
- **MCP secrets stay on the Space**: MCP server credentials live in Vault and never reach a Bot, Record, or Computer.
- **Owner controls mutations**: Only an entry's owner creates, edits, replaces, grants, or removes it.
- **Secrets are convenience, not machine isolation**: Non-secret fields MUST NOT hold secrets, and shell execution runs under the Computer's policy and Approvals. A Hosted Computer is isolated, and a Local Computer runs natively as the machine's OS user.

## Gaps

- HTTP credential injection, password generation, password-manager import, and per-entry configurable Approval policies for shell delivery are not yet available.

## User stories

- [S1 · Tell the Bot, and it gets done](USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S2 · Runs on its own schedule](USER-STORIES.md#s2--runs-on-its-own-schedule)
