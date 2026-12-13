# Vault

## Why

Bots need API tokens, logins, SSH keys, and database credentials for real work, yet raw secrets in chat leak into history, models, and logs. Vault gives each User one private place to store credentials so chosen Bots can use them without reading them.

## Why this way

- **Write-once secret isolation**: Separating public metadata (label, hint, non-secret fields) from write-only secret fields lets Bots know *when* a credential applies without ever seeing its secret bytes.
- **User-owned and Bot-scoped**: Credentials belong to one User and explicitly target all, chosen, or no Bots—keeping personal logins private even inside shared Spaces and Groups.
- **Templates plus custom shapes**: Built-in shapes cover common secrets (single secret, login, SSH, database, contact) while flat custom schemas handle arbitrary structured credentials without custom backend code.
- **One-off requests inline**: When a Bot hits a missing credential, it asks the Acting User inline in Chat. The User can save an entry, grant an existing one, or give a one-off secret that vanishes when the Run ends.

## Principles

- **Secrets never enter Bot context or the Record**: Secret values are never read back—not even to their owner—and never enter Events. Tool results are scrubbed before the Bot reads them.
- **MCP secrets stay on the Space**: MCP server credentials live in Vault and never reach a Bot, Record, or Computer.
- **Owner controls mutations**: Only an entry's owner creates, edits, replaces, or grants it; a Bot MAY remove an entry only for the Acting User.
- **Secrets are convenience, not host isolation**: Non-secret fields MUST NOT hold secrets, and shell execution still relies on Computer isolation and Approvals.

## Gaps

- Browser autofill, HTTP credential injection, password generation, password-manager import, and per-use Approval prompts on saved Vault entries are not yet available.

## User stories

- [S1 · Tell the Bot, and it gets done](USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S2 · Runs on its own schedule](USER-STORIES.md#s2--runs-on-its-own-schedule)
