# Identity

## Authority

Owned by identity. Every Deployment's Control Plane owns Accounts, Host Sessions, passkeys, Authenticators, device logins, and invitations. Each Space keeps one Membership per Account and delegates identity changes to the Control Plane.

[CLI](../cli/product.md) and [Computer](../computer/product.md) join through this topic.

## Laws

1. Every User of a Space has an Account and one Membership in that Space.
2. A single-Space Deployment creates its first Account and default Space together through setup; no client creates or signs in an Account silently.
3. A device joins a Space through a code that a signed-in User enters. A Local Computer on the Space's own machine joins through a local ticket instead.
4. An Operator MAY reset another User's Authenticator. A User MUST NOT reset their own.

## Accounts

An Account has a display name, a picture, an optional password, and optional sign-in credentials. The Control Plane owns the Account record in every Deployment; a Space keeps no second Account authority.

Every Hosted Deployment requires email as the Account's sign-in identifier. A mailer enables verification codes and password reset, but its absence does not make email optional. Email comparisons ignore case.

A Local Deployment requires no email. Its Account uses a unique username whose ASCII letters are compared case-insensitively, and the display name defaults to that username.

A single-Space Deployment's first Account becomes Space Owner and Operator through one-step setup. A multi-Space Deployment's first Operator Account comes from its Operator token.

Every Space Membership maps one Account to that Space. The Account's display name supplies each Membership's initial display name, and a Membership's picture and role belong to that Space alone.

## Multi-Space deployments

A multi-Space Deployment signs a User in once at its root domain with one Account. Each Space keeps one Membership for that Account, and changing a Membership changes no other Space.

The root domain serves the Control Plane and Your Spaces. Each Space answers at `<address>.<domain>` and accepts a one-use `/__auth` handoff bound to one Account, one Space, and the configured root origin.

A Space subdomain renders no Account-security form. Passkeys, Authenticators, Sessions, password changes, and device approvals use the root Account page.

Every Account credential and Session belongs to the Control Plane. A Space checks that authority and the Account's Membership before it admits a command.

An Operator MAY make an Account invitation with a Space quota. It admits one Account for seven days, MAY be revoked until used, and the Control Plane stores only a hash of its secret.

Redeeming it creates the Account and its first Host Session together. An existing Account MAY accept an Account invitation to raise its Space quota; an Account invitation whose quota the Account already meets is not used. An Account invitation never makes its holder an Operator.

When a Deployment sends email, an **Email code** is a six-digit code sent to prove control of an email address for an Account invitation, a Space invitation that creates an Account, a password reset, or an email address change. Each Email code lasts five minutes, MAY be tried five times, and is used once.

Redeeming an Account invitation MUST verify the chosen email with an Email code when the Deployment sends email.

An Account MUST verify its email before it uses password reset. A signed-in Account MAY verify from its Account security page, and an email verified during an Account invitation or Space invitation is already verified.

A password-reset code and a sign-in code for an existing Account belong to that Account. Changing the Account's email address invalidates every outstanding Email code for the address it leaves and the address it takes.

An Account MAY request a password-reset Email code for its verified email. A correct Email code and a new password change the password and end every Host Session. A reset request has the same answer whether or not the email belongs to an Account.

A Deployment without email delivery requires no Email code for Account invitations or Space invitations and refuses password reset. Local Accounts use no email and receive no password-reset Email code.

When no signed-in Operator can reset a locked-out Account, the Host machine recovers it offline. A stopped Deployment admits `neha deployment reset-password` and `neha deployment reset-authenticator` for one Account named by username or email.

The command replaces the password or removes the Authenticator and, in the same transaction, ends every Host Session, Space credential, and pending handoff of that Account. Starting the Deployment again admits the recovered Account with its remaining credential.

The Record is the authority for a role change and an ownership transfer, and the Control Plane follows it. The new Space Owner gains the Space even when their Space quota is zero, and the previous Space Owner becomes an Admin. A crash or restart reconciles the directory from the Record.

An Operator MAY disable an Account that is not an Operator. A disabled Account ends every Host Session at once, refuses sign-in, and keeps its Memberships and data.

Disabling also cancels the Account's queued and running Runs and skips its Automations until resumed. Resuming allows sign-in again; an Automation trigger missed while the Space stayed open is skipped, and an unopened Space MAY run its most recent due Firing once when it first opens.

An Operator MAY disable a Space. A disabled Space answers no request except the not-found page, keeps its data, Space address, and Space Owner's Space quota, and MAY be resumed. An Operator MUST NOT disable itself or another Operator.

Ending a Host Session ends every Space credential derived from it. A Space refuses a command from a Session the Control Plane no longer admits.

Signing out ends the current Host Session. Signing out everywhere ends every Host Session of the Account and every Space credential derived from them.

## Roles

A Space has one Space Owner, any number of Admins, and every other User is a Member.

The table states each role's powers. These roles and controls are the same in every Deployment.

| Role | What the User MAY do |
| --- | --- |
| Space Owner | Make an Admin, change another User's role, transfer the Space, and do everything an Admin does |
| Admin | Invite Users, connect Providers, install Plugins, change the Space's settings, and revoke Space invitations |
| Member | Use the Space, read Settings, and own their own Bots, Chats, and Computers |

Every signed-in User MAY read the Space's Users and their roles. Only the Space Owner changes a role, and only the Space Owner transfers the Space. The Space Owner cannot be demoted.

The Record holds at most one Space Owner. A transfer makes its receiver the Space Owner and its caller an Admin in one Event, so no moment leaves two Space Owners or none.

In a single-Space Deployment, the Space Owner is the Operator. Transferring Space ownership also moves Operator to the new Space Owner, and a crash or restart reconciles it from the Record. A multi-Space Deployment keeps Operator separate.

Only an Operator MAY reset another User's Authenticator. A Space Owner who is not an Operator and an Admin MUST NOT reset one.

## Signing in

Every Deployment signs in through its Control Plane. The identifier is email in a Hosted Deployment and username in a Local Deployment.

| Way | When the Control Plane offers it |
| --- | --- |
| Passkey | The authentication origin is secure HTTPS or a Local Space's loopback `.localhost` address |
| Password | Every Deployment whose Operator has not disabled password sign-in |
| Email code | A Hosted Deployment with email delivery configured |
| An external identity provider | The Deployment's Operator configured it |
| An Authenticator code | The User has added an Authenticator |

### External identity providers

A Hosted Deployment MAY offer the external identity providers its Operator configured. A Local Deployment offers none, shows none, and refuses such configuration.

Each configured provider has an `id`, a display name, and a kind: Google, GitHub, Microsoft, or a standard OIDC provider. The sign-in page offers one button per provider, in configured order, branded for a preset and named by its display name otherwise.

A link keys on `(provider_id, subject)`, not on an email address. A subject stays the same when the provider reports a new address, so the changed address still reaches the same Account.

An external address links to an existing Account only when the provider reports it verified and the Account's own address is verified. An address that matches an unverified Account MUST NOT merge into it; that User signs in another way, verifies the address, and links the provider afterward.

A Microsoft provider verifies an address when Entra ID says so, when the token comes from the consumer tenant, or when the `xms_edov` claim says Microsoft proved the domain. A single-tenant Microsoft provider MAY trust an address the token leaves unverified when its Operator turns that on; a multi-tenant one MUST NOT.

A provider that reports no verified address MUST be refused unless its configuration asserts the address verified, which for a Microsoft provider means one tenant's explicit trust. A GitHub sign-in uses GitHub's primary verified address, including one that ends in `users.noreply.github.com`; without one it is refused.

An external sign-in admits an existing Account without an Authenticator code, as a passkey does. The Authenticator still guards password sign-in, Email-code sign-in, and the changes that [Changing the sign-in email](#changing-the-sign-in-email) lists.

An external sign-in creates an Account only in `open` registration mode, with a valid Account or Space invitation, or through a provider whose configuration allows sign-up. The new Account starts without a password, with its address verified, and joins as [Registration and admission](#registration-and-admission) states.

A provider MAY limit sign-in and sign-up to a list of email domains. An address outside that list is refused.

An Operator MAY turn off password sign-in. Every password flow then answers `403 password_login_disabled`: sign-in, registration, reset, and change.

A Deployment that turns password sign-in off MUST configure at least one external identity provider. Setup still creates its first Operator Account, and external providers, a passkey, and device sign-in stay available.

A User MAY link and unlink an external identity from the Account security page. Unlinking MUST leave the Account at least one usable sign-in method:

- a password
- a passkey
- another external identity
- a verified address on a Deployment that delivers email

An unlink that would leave none MUST be answered with `400 last_sign_in_method`. A way in counts only when the Deployment would offer it. A stored password with password sign-in off, a link to a provider removed from `[auth]`, and an Email code for an unverified address MUST all be counted as gone.

## Registration and admission

Every Deployment runs under a configured registration mode owned by its Control Plane: `invite_only` (the default) or `open`. An Operator MAY switch the registration mode at any time without restarting the Deployment, and MAY configure the default Space quota granted to self-registered Accounts in a multi-Space Deployment.

In `invite_only` mode, the Control Plane refuses public self-registration and admits new Accounts only through an Account invitation or a Space invitation.

In `open` mode, a new User MAY register directly from the Control Plane's sign-in page without an invitation:

- In a Hosted Deployment with email delivery configured, a User MAY sign in or create an Account in one step using an Email code without a password. The display name defaults to the email's local part, and the email is verified on completion.
- A User in that Deployment MAY also register with an email, Email code, optional display name, and password.
- In a Hosted Deployment without email delivery, a User registers with an email, optional display name, and password.
- In a Local Deployment, a User registers with a username, optional display name, and password.

A self-registered Account in a single-Space Deployment joins the default Space as a Member immediately. A self-registered Account in a multi-Space Deployment receives the configured default Space quota; when that quota is at least one, registration creates a personal Space for the Account and opens it directly.

On a Hosted Deployment with email delivery configured, an existing active Account MAY also sign in with a one-time Email code; if a confirmed Authenticator is present, it is still required afterward.

A sign-in Email code request returns the same answer whether or not the email belongs to an Account, and sends no mail for an unknown address in `invite_only` mode.

An Account created without a password MAY set its first password from the Account security page without supplying a current password.

A User MAY add a passkey to their Account when the authentication origin supports it, and MAY name or rename their own passkey. The optional name is trimmed before storage.

A nonempty name contains at most 64 Unicode characters and no control or bidirectional control characters. An empty name is stored as no name and shown as the generic Passkey label.

A passkey signs the User in without a password. A password remains available wherever the Deployment offers one, so removing every passkey leaves password sign-in unchanged, with an Authenticator code when one is configured.

A passkey belongs to the origin that registered it, so a Local Space's loopback origin and external origin keep separate passkeys.

Removing a passkey ends the Sessions it signed in. If one is the current Session, the current client is signed out immediately; a Session not attributed to that passkey stays.

A signed-in client stays signed in until the User signs out, signs out everywhere, removes that client from the Sessions list, or its lifetime runs out.

Removing the passkey that signed in a client, or changing its password, ends that Session too. Changing a password keeps the Session that changed it and ends the Account's other Sessions.

A Session expires after thirty days without activity and after one hundred eighty days regardless of activity. The Control Plane refuses it before it acts again and removes it from the Sessions list.

## Authenticator

Every Deployment offers Authenticator setup through the Control Plane. The User sees the seed once, as a QR code and as text, and one code turns it on.

From then on a password signs the User in only with a code the app shows now. The User removes their own Authenticator with a current code.

A code passes once: the Control Plane refuses it again within its thirty seconds and refuses any code older than the last one it accepted.

A wrong code ends the sign-in attempt as a wrong password does. A challenge admits no one after five wrong codes, five minutes, a password change, or an email address change, and the User starts again with the password.

Only an Operator MAY remove another User's Authenticator without a code, and an Operator MUST NOT remove their own. A User who lost the app can then sign in with the password alone and add a new Authenticator.

The Members list shows which Users have an Authenticator. It reveals no seed.

## Sessions

The Control Plane lists the Account's live Sessions: each client's kind, name, sign-in time, last activity, and current-client marker. The list records no address. A Session that the browser connect ceremony created appears there like any other.

A User MAY revoke one Session or all Sessions from the Account security page. Revocation broadcasts to every open Space, and a revoked client's socket closes immediately.

A signed-in client shows its Session in every Space it opens. Before each command, the Space checks that the Host Session and Membership are still live.

Changing a password verifies the current password and ends the Account's other Sessions. The Session that changed the password stays signed in.

## Changing the sign-in email

A signed-in Account MAY change the email address it signs in with. The new address MUST pass the same email rules as registration, and an address another Account already owns MUST be refused.

A request MUST prove the current password and any confirmed Authenticator before it answers whether an address is taken. Wrong factors count against a bounded budget and reveal nothing about the address.

When the Deployment delivers email, a verified Account MUST prove the new address with an Email code sent there. A confirmed Email code always verifies the new address, whatever the current mailer configuration.

A Deployment that cannot deliver email MUST refuse a verified address change, and MAY move an unverified one directly.

A change ends every other Host Session of the Account and keeps the Session that made it. When the previous address was verified, the Control Plane also sends it a notice naming the Deployment; that notice carries no code and never fails the change.

An Authenticator code authorizes one change: the Control Plane consumes its step exactly as it does for a sign-in. A sign-in or password reset authorized by an address fails once that address changes.

## Inviting

Every Deployment offers Space invitations in the Space's Settings. The Space Owner or an Admin makes a link and QR code that admit one Account by default, or up to a configured use limit (including unlimited until expiry or revocation).

A Space invitation expires after seven days, and a fully used or revoked Space invitation admits no one. The Control Plane shows the link only in the answer that creates it and stores only a hash of its secret.

The Space lists pending Space invitations with their expiry times and use counts, and an Admin revokes one there. A new Space invitation leaves every pending link in place.

An Admin MAY give a Space invitation a label of at most 64 printable characters that names who it is for. The list shows the label, and the link carries nothing of it.

A new Hosted User opens the link, provides email, a display name, and a password, and verifies email with an Email code when delivery is configured. A new Local User provides a username and password; the display name defaults to the username.

An existing Account signs in with its identifier and password, or another offered sign-in method, and accepts the Space invitation. A User who already belongs joins without using it.

A join also gives the Member their first Bot when the Space can run one. [Bot](../bot/product.md#creating-a-bot) owns Neha and the Chat it brings.

A Space invitation for a Local Space works only from a device that can reach that machine. Every Deployment uses the same Space Settings invitation controls.

Account invitations belong only to a multi-Space Deployment's Operator controls. They grant Space quota and never replace a Space invitation.

## Devices

Every Deployment supports device-code sign-in. `neha login --device-code` prints a code and a link, then waits while a signed-in User approves the terminal.

The link opens the Control Plane's `/device` page on the authentication origin. The page names the Account the terminal would become and asks the User to match the code.

A signed-in User allows or declines the sign-in there, or runs `neha device approve <code>` on another signed-in terminal. A declined code admits nothing and ends the terminal's wait.

Allowing gives the terminal an ordinary Host Session. The terminal saves its credential only after that Session works for an authenticated command; a failed or cancelled sign-in leaves saved credentials unchanged.

The code admits one terminal once, expires after fifteen minutes, and never returns the token itself. The Control Plane keeps only the token's hash.

The Account security page approves pending terminal sign-ins in every Deployment. A Space subdomain renders no approval form.

A Local Computer sharing direct loopback and host configuration with a host-native Space needs no code. A User starts the pairing there and confirms it, and the Computer belongs to the User the ticket names.

A Local Computer joining any other Space, including a containerized Space on the same machine, prints a pairing code. A signed-in User enters that code in an app or browser to approve the machine, and the Computer belongs to that User.

A Bot has no Account. The Space gives each of a Bot's Runs its own credential, which lets the Run act as the Bot in that Run's Chat for the User who asked; the credential stops working when the Run ends.

## Browser connect

A phone browser MAY sign in by scanning a QR link from a signed-in computer, with no typed URL or password. The browser never creates, reads, or stores a Session token.

The computer creates a pairing link on the Deployment's connect origin: a Local Space's external origin, or a Hosted single-Space Deployment's public origin. The nonce lasts five minutes, and one phone request binds it. An Account keeps at most five live nonces; a sixth request is limited until one expires.

A Deployment that can name no connect origin refuses the pairing request with `400`.

The phone opens the link and requests a connection, or opens the Space's `/connect` page. It receives an eight-character code, polls every two seconds, and waits up to fifteen minutes.

The computer's dialog names the phone's client and shows the same code; the User compares them and approves or denies. The approval is the same one the command line uses, so `/device` and `neha device approve <code>` work unchanged. A phone that started without a nonce is approved by typing its code.

An approved phone receives an ordinary browser Session, which appears in the Account's Session list and can be revoked like any other. A denied, expired, or used request, an unknown code, and a disabled Account issue no Session.

A leaked nonce at most surfaces an attacker's request in the computer's dialog, and grants nothing without the User's approval.
