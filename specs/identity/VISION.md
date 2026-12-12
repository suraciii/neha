# Identity

## Why

A friend opens a link, registers a passkey, and joins immediately. Another user runs Neha on a home server over a LAN IP with a password, while a third pairs a laptop by typing a short code into the app.

Identity stays invisible for a solo Local user, adapts cleanly to any network topology, and never forces a Local Deployment to configure email.

## Why this way

Accounts live in the Deployment's Control Plane because the Deployment is what users control, with no external service standing between a User and their Bots.

Passkeys activate automatically on trusted authentication origins (HTTPS domains or Local `.localhost` loopback), while passwords remain available unless an Operator disables them so IP-addressed home servers stay usable.

Space invitations are links because Local Deployments need no email server, while Hosted Deployments identify Accounts by email.

Remote devices and CLIs join by approval code because headless terminals cannot host sign-in forms, whereas a same-machine Local Computer pairs directly via a local ticket. External identity providers belong strictly to the Operator so one Account reaches every Space and unconfigured Deployments stay uncluttered.

## Principles

- **Accounts live in the Deployment.** One Control Plane Account signs a User into every Space they belong to.
- **Zero-config solo start.** A Local Deployment opens one-step setup for its first User with no external service or email.
- **Passkey when trusted, password unless removed.** Secure origins offer passkeys; passwords stay available until an Operator disables password sign-in.
- **Invite by link.** Admins create Space invitations, and invited Users set up their own Accounts.
- **Devices join by code; same-machine Computers by ticket.** Remote CLIs and Computers show an approval code; a same-machine Local Computer uses a local ticket.
- **External providers belong to the Operator.** Operators configure Deployment-wide external sign-in, hidden whenever unconfigured.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
