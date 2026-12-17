# Identity

## Why

A friend opens a link, registers a passkey, and joins immediately. Another User runs Neha on a home server with a password, while a third pairs a laptop or phone with a short code. Identity stays invisible locally and adapts cleanly to any topology without forcing email.

## Why this way

- **Control Plane ownership**: Accounts, Sessions, credentials, external identity providers, and invitations belong to the Control Plane so one Account reaches every Space without external dependencies.
- **Zero-config solo start**: Local Deployments use simple usernames with no email server; Hosted Deployments use email and unlock Email codes and external sign-in when configured by the Operator.
- **Passkey when trusted, password unless removed**: Secure origins offer passkeys automatically; passwords stay available until an Operator disables them behind an external provider, keeping local and IP-addressed servers usable.
- **Role simplicity**: One Account holds one Membership per Space (Space Owner, Admin, or Member); single-Space ties Operator to Space Owner, while multi-Space separates Deployment Operators from Space Owners.

## Principles

- **No silent account creation or sign-in**: First-run setup creates the Space Owner explicitly; no client or shell creates or signs into a Hosted Account silently. Explicitly starting a single-User personal Local Space MAY complete that Owner's passwordless local initialization through a one-use direct-loopback ceremony while loopback Sessions still require the HttpOnly cookie.
- **Browser sessions stay opaque**: Browser Host Sessions live exclusively in `HttpOnly` cookies. Non-browser clients authenticate via Bearer tokens (including tokens issued by approved device codes), and revocation ends Space access immediately.
- **Secrets stay hashed and out of URLs**: Tokens, pairing codes, and invitation secrets store only cryptographic hashes and never travel in query strings or logs.
- **Explicit device and phone pairing**: Remote CLIs, phones, and remote Local Computers join only through short-lived User-approved codes; same-machine Local Computers pair via local loopback tickets.
- **Operator-owned external sign-in**: External identity providers belong strictly to Hosted Operators and stay refused on Local Deployments; unlinking MUST leave at least one active sign-in method.

## User stories

- [S4 · A Bot on every machine I own](USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
