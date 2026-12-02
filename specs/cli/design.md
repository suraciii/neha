# CLI

[product.md](product.md) states what the CLI does for a user or an agent. This page states how the CLI reaches a Space and what it alone holds.

## Authority

Owned by cli. The CLI is a client of the Command surface that [Space](../space/design.md#the-command-surface) owns, and no topic depends on the CLI for what it does.

## Management

Management is what a signed-in User changes on the Space: its Providers and Models, the Vault, a Bot and its memory, the access and Workspace of that Bot's Computer, the rules, and its Users' roles and invitations. An authenticated browser session and the CLI reach the same management commands.

The browser's Bot details panel, Settings dialog, and Computers section issue the same commands the CLI issues for a Bot, its memory, a Model, and a Computer. The Settings dialog's Members and Invitations sections issue the invitation, role, and transfer commands. Turning full access on means the same consent in both.

Settings' Vault section and the CLI both change one entry's label, hint, and Bots and replace its value. The browser issues the `vault_update` and `vault_replace` commands that `neha vault edit` and `neha vault replace` send; a value comes from `NEHA_VAULT_VALUE` or a prompt that hides it, never from an argument, and no command prints it.

## A Bot's shell

A run's shell gets `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT`. The token is bound to that run's Bot and Chat. It lives only in the Space's memory and expires; a restart drops it and a later run issues a new one.

With the run token, `neha file get <id>` and `neha chat send --file <path>` move a File's bytes. No other command is open to it.

## Pairing a Local Computer

A Local Computer pairs with `neha computer pair` on the machine that `neha computer run` later serves. A `--space` that names a non-loopback origin pairs through the Space's code flow, prints the Space origin and a pairing code, and sends that origin no local ticket or saved session token. [Space](../space/design.md#pairing) and [Identity](../identity/design.md#codes) state it.

## Group sends

A Group send returns a `MessageSendResult` naming every Run it queued or resumed. Run completion does not replace it, and a retry returns the same result. The result belongs to the Account that sent it; another Account MUST NOT replay it, and the sender MAY replay it after losing Group access.

A Chat send that queues or resumes a Run returns the same result shape and settles when the Message and its targets are recorded. The CLI follows every target Run through its Events and `run_show` by default; `--no-wait` prints the recorded targets and returns.
