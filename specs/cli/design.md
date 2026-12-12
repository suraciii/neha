# CLI

[product.md](product.md) states what the CLI does for a User or an agent. This document states how the CLI reaches a Deployment and what it alone holds.

## Authority

Owned by cli. The CLI is a client of the Control Plane and the Command surface that [Space](../space/design.md#the-command-surface) owns, and no topic depends on the CLI for what it does.

## Credentials

The CLI keeps one versioned `HostCredential`: its root URL, Host Session token, Account, reachable Space metadata, and selected Space id.

A saved Space entry holds the Space's id, address, name, origin, and role. It holds no second token. The Host Session authenticates both `/api/host/*` and the selected Space in `SingleOrigin` and `Subdomain` Deployments; browser `/__auth` handoffs remain a browser concern.

The CLI keeps no separate standalone-Space credential model. A Host Session authenticates Account operations at `/api/host/*` and admits every Space whose Membership is active.

`neha space use` changes only the selected Space. A command-scoped `--target` or `NEHA_TARGET` overrides that selection without changing saved state.

The CLI never prints or accepts a Host Session token as a command argument. It stores the token only in its owner-only credential store and sends it as `Authorization: Bearer <token>` to both planes. It never uses query-token authentication.

The CLI reads an SSH private key, passphrase, or password from a file, an environment variable, or a prompt that hides it. An explicit option wins over an environment variable. It never accepts an SSH secret as a command argument and never prints one.

## Account and Space surfaces

Account, passkey, Authenticator, Session, password, device-code, and Operator operations use the Control Plane's HTTP surface. Space work uses the selected Space's Command surface.

Space Members and Space invitation operations use `/api/space/*`, which the Space delegates to the Control Plane. Role changes and ownership transfers remain `user_set_role` and `user_transfer` on the Command surface and write Record Events.

The CLI never forwards an identity command to the Command surface. [Space design](../space/design.md#versions) owns protocol version 30 and lists the identity commands the surface omits.

## Management

Management is what a signed-in User changes on a Space: its Providers and Models, the Vault, a Bot and its memory, the access and Workspace of that Bot's Computer, Approval rules, and its Users' roles and Space invitations. An authenticated browser session and the CLI reach the same Space management operations.

The browser's Bot details panel, Settings dialog, and Computers section issue the same commands the CLI issues for a Bot, its memory, a Model, and a Computer. The Settings dialog's Members section (including Space invitations) uses the same Space routes as the CLI. Turning full access on means the same consent in both.

The browser's Vault workspace and the CLI both change one entry's label, hint, and Bots and replace its secret fields. The browser issues the `vault_update` and `vault_replace` commands that `neha vault edit` and `neha vault replace` send. A secret value comes from `NEHA_VAULT_VALUE`, `--secret-file`, or a prompt that hides it, never from an argument, and no command prints it.

## A Bot's shell

A Run's shell gets `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT`. The token is bound to that Run's Bot and Chat. It lives only in the Space's memory and expires; a restart drops it and a later Run issues a new one.

With the Run token, `neha file get <id>` and `neha chat send --file <path>` move a File's bytes. No other command is open to it.

## Pairing a Local Computer

A Local Computer pairs with `neha computer pair` on the machine that `neha computer run` later serves. A `--space` that names a non-loopback origin pairs through the Space's code flow, prints the Space origin and a pairing code, and sends that origin no local ticket or saved session token. [Space](../space/design.md#pairing) and [Identity](../identity/design.md#codes) state it.

## Group sends

A Group send returns a `MessageSendResult` naming every Run it queued or resumed. Run completion does not replace it, and a retry returns the same result. The result belongs to the Account that sent it; another Account MUST NOT replay it, and the sender MAY replay it after losing Group access.

A Chat send that queues or resumes a Run returns the same result shape and settles when the Message and its targets are recorded. The CLI follows every target Run through its Events and `run_show` by default; `--no-wait` prints the recorded targets and returns.
