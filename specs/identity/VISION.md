# Identity

## Why

A friend opens a link, registers a passkey, and joins immediately. Another User runs Neha on a home server with a password, while a third pairs a laptop with a short code. Identity stays invisible locally and adapts cleanly to any topology without forcing email.

## Why this way

- **Control Plane ownership**: Accounts live in the Control Plane so one Account reaches every Space without external dependencies.
- **Zero-config solo start**: Local Deployments open one-step setup with usernames and no email server; Hosted Deployments use email.
- **Passkey when trusted, password unless removed**: Secure origins offer passkeys automatically; passwords remain until an Operator disables them so IP-addressed servers stay usable.
- **Links, codes, and tickets**: Admins share Space invitation links; remote devices approve by code, while same-machine Local Computers use local tickets.
- **Operator-owned external sign-in**: External identity providers belong strictly to the Operator, staying hidden whenever unconfigured.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
