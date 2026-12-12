# Identity

## Why

A friend opens a link, picks a name and a passkey, and is in. Another user runs Neha on a home server at an IP address and sets a password instead. A third pairs a laptop by typing a code into the app.

Identity has to disappear for a user alone, work on whatever the Deployment runs on, and never make a Local user configure email.

## What

A User's identity is an Account in the Deployment's Control Plane: a display name, and a username or an email address that names it.

A Local Deployment opens one-step setup by itself, and its first User joins from that page. That User becomes its Space Owner and Operator.

A Deployment signs a User in with a passkey, with a password, or with an external identity provider its Operator configured.

An Admin invites a User with a link. The invited User sets what the Deployment requires as an identifier and a way to sign in, then joins.

A device joins by showing a code that a signed-in User enters in an app. A Local Computer on the Space's own machine joins without one, through a local ticket.

## Why this way

Accounts live in the Deployment's Control Plane because it is what the user owns locally; no outside service stands between a user and their Bots.

A passkey is offered when the browser trusts the authentication origin: a domain over HTTPS, or the loopback address a Local Deployment serves. A Deployment offers a password unless its Operator disables it, because a Space on a home network at an address has no identity provider and still has to be usable.

Space invitations are links because email is the one thing a Local Deployment does not configure; a Hosted Deployment identifies its Accounts by email.

A device shows a code because a terminal or a headless machine cannot receive a sign-in, and a user already signed in can vouch for it. A Local Computer on another machine joins the same way; one on the Space's own machine needs no code because the User starts the pairing there.

The Operator decides whether an external identity provider signs Users in, because one Account enters every Space in the Deployment. A Deployment without one shows nothing about it.

## Principles

- **Accounts live in the Deployment.** A User is known to a Deployment by an Account in its Control Plane, with a display name and a way to sign in.
- **No outside service when alone.** A Local Deployment opens one-step setup by itself for its first User.
- **Passkey when the origin can, a password unless the Operator removes it.** A secure authentication origin offers a passkey; a Deployment offers a password until its Operator disables password sign-in.
- **Invite by link.** An Admin makes a Space invitation; the invited User sets up their own Account.
- **Devices join by code; a same-machine Computer by ticket.** A CLI shows a code, and a signed-in User enters it; a Local Computer on the Space's own machine joins through a local ticket.
- **An external identity provider belongs to the Operator.** The Operator configures the provider the Deployment already runs, and a Deployment without one shows no external sign-in.

## What this enables

- Using Neha alone, from the setup page the desktop app opens by itself.
- A home server on a local network that anyone in the house can join.
- A Deployment that reuses the identity provider a household or company already runs.
- A CLI and headless machines that never ask for a password.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
