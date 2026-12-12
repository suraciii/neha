# Identity

## Authority

Owned by identity. Every Deployment's Control Plane owns Accounts, Host Sessions, passkeys, Authenticators, external identities, device logins, and invitations; Spaces keep one Membership per Account and delegate identity changes. [CLI](../cli/product.md) and [Computer](../computer/product.md) join through this topic.

## Laws

1. Every User of a Space holds one Account and one Membership in that Space.
2. A single-Space Deployment creates its first Account and default Space together through setup; no client creates or signs in an Account silently.
3. Remote devices join through a code a signed-in User approves; a Local Computer on the Space's own machine joins through a local ticket instead.
4. Only an Operator MAY reset another User's Authenticator; a User MUST NOT reset their own.

## Accounts

- **Single authority**: Every Account holds a display name, picture, optional password, and optional sign-in credentials in the Control Plane; Spaces hold no second Account authority.
- **Identifiers**: Hosted Deployments require case-insensitive email regardless of mailer configuration (mailers enable codes and reset). Local Deployments use unique ASCII case-insensitive usernames (defaulting display name to username) with no email.
- **First Account**: Single-Space one-step setup makes the first Account Space Owner and Operator. Multi-Space Deployments create the first Operator Account from the Operator token.
- **Memberships**: Each Space maps one Membership per Account, seeded with the Account display name. A Membership's picture and role belong solely to that Space.

## Multi-Space deployments

- **Root sign-in and handoff**: Users sign in once at the root domain (Control Plane and Your Spaces). Subdomain Spaces (`<address>.<domain>`) accept one-use `/__auth` handoffs bound to Account, Space, and root origin, render no Account-security forms, and verify Control Plane Sessions before every command.
- **Account invitations**: Operators create seven-day, single-use, revocable Account invitations with a Space quota (secret stored hashed). Redeeming creates an Account and Host Session or raises an existing Account's quota (unused if already met) and never grants Operator.
- **Email codes**: When mail delivery is configured, a six-digit **Email code** (five minutes, five tries, single-use) verifies email for Account invitations, Account-creating Space invitations, password resets, and email changes. Account invitations require email verification when mail delivery is active.
- **Password reset**: An Account MUST verify its email before resetting its password (via Account security or invitation). Resetting with a valid code ends every Host Session, returns uniform responses regardless of email existence, and is refused without mail delivery or on Local Accounts.
- **Code binding and email moves**: Password-reset and existing-Account sign-in codes belong to that Account. Changing the Account's email invalidates all outstanding Email codes for both the old and new addresses.
- **Offline host recovery**: When no Operator can sign in, a stopped Deployment accepts `neha deployment reset-password` and `neha deployment reset-authenticator` by username or email. Recovery atomically ends all Host Sessions, Space credentials, and pending handoffs.
- **Ownership and reconciliation**: The Record owns role changes and ownership transfers, and the Control Plane follows and reconciles on restart. Transferring a Space succeeds even at Space quota zero and demotes the prior Space Owner to Admin.
- **Disabling Accounts**: An Operator MAY disable a non-Operator Account, immediately ending Host Sessions, blocking sign-in, canceling queued or running Runs, and skipping Automations while keeping data. Resuming skips triggers missed on open Spaces, while unopened Spaces MAY fire their latest due Firing once on open.
- **Disabling Spaces and sign-out**: An Operator MAY disable and resume a Space (returning only not-found while preserving data, address, and quota) and MUST NOT disable any Operator. Ending a Host Session ends all derived Space credentials; signing out everywhere ends every Host Session.

## Roles

| Role | Permitted actions |
| --- | --- |
| Space Owner | Make Admins, change another User's role, transfer the Space, plus all Admin powers |
| Admin | Invite Users, connect Space Providers, manage Plugins, change Space settings, revoke Space invitations |
| Member | Use the Space, read Settings, and own their own Bots, Chats, and Computers |

- **Role invariants**: Every signed-in User MAY read Space Users and roles, and roles stay identical across Deployments. Only the Space Owner changes roles or transfers the Space; the Space Owner cannot be demoted, and transfers update both roles in one Event.
- **Operator boundary**: Single-Space Deployments tie Operator to Space Owner (moving on transfer and reconciling on restart), while multi-Space Deployments keep Operator separate. Only an Operator MAY reset another User's Authenticator, never a non-Operator Space Owner or Admin.

## Signing in

Every Deployment signs in through its Control Plane using email (Hosted) or username (Local).

| Method | Offered when |
| --- | --- |
| Passkey | Authentication origin is HTTPS or a Local Space's loopback `.localhost` address |
| Password | Operator has not disabled password sign-in |
| Email code | Hosted Deployment has email delivery configured |
| External identity provider | Hosted Deployment Operator configured the provider |
| Authenticator code | User has a confirmed Authenticator |

### External identity providers

- **Hosted-only configuration**: Hosted Deployments MAY offer Operator-configured Google, GitHub, Microsoft, or standard OIDC providers in configured button order (preset-branded or display name). Local Deployments offer none, show none, and refuse such configuration.
- **Subject keying**: Links key on `(provider_id, subject)`, never email, so a changed provider address still reaches the same Account.
- **Verified auto-linking**: External sign-in links an existing Account only when both provider and Account emails are verified. Matches against unverified Accounts MUST NOT merge; the User signs in another way, verifies email, and links afterward.
- **Provider verification rules**: Microsoft verifies via Entra ID claim, consumer tenant, or `xms_edov` (single-tenant MAY opt into trusting unverified addresses; multi-tenant MUST NOT). GitHub requires a primary verified address (including `users.noreply.github.com`); unverified provider emails are refused unless explicitly asserted by configuration.
- **Admission and sign-up**: External sign-in bypasses Authenticator codes like a passkey (Authenticator still guards passwords, Email-code sign-in, and [email changes](#changing-the-sign-in-email)). New passwordless verified Accounts create only in `open` mode, with a valid invitation, or on providers allowing sign-up, filtered by optional email domain allowlists.
- **Disabling passwords**: Turning off password sign-in answers `403 password_login_disabled` on sign-in, registration, reset, and change, and MUST configure at least one external provider. Setup still creates the first Operator Account, and passkeys, external providers, and device sign-in stay available.
- **Account linking and unlinking**: Users link and unlink external identities on the Account security page. Unlinking MUST leave at least one active offered method (password if enabled, passkey, another configured external identity, or verified email with mail delivery) or return `400 last_sign_in_method`.

## Registration and admission

- **Modes and quota**: Operators MAY switch `registration_mode` (`invite_only` default or `open`) and multi-Space `default_space_quota` without restarting. `invite_only` admits new Accounts exclusively via Account or Space invitations.
- **Open registration**: In `open` mode, Hosted Deployments with mail delivery offer one-step passwordless Email-code sign-up/sign-in (local-part default display name, verified email) or password registration with Email code. Without mail delivery, Hosted registers with email and password; Local registers with username and password.
- **Onboarding and OTP sign-in**: Self-registered single-Space Accounts join the default Space as Members; multi-Space Accounts receive `default_space_quota` and auto-open a personal Space when quota is at least one. Active Hosted Accounts MAY sign in with Email codes (still requiring confirmed Authenticators) with uniform responses, and passwordless Accounts MAY set their first password without a current password.
- **Passkeys**: Users MAY add and rename passkeys on supported origins (trimmed, ≤ 64 Unicode characters, no control or bidi characters; empty stores generic Passkey label). Passkeys belong to their registering origin, sign in without passwords, and removing one ends every Session it created immediately.
- **Session expiry**: Sessions expire after 30 days of inactivity or 180 days total regardless of activity. Changing a password keeps the calling Session and ends all other Sessions.

## Authenticator

- **Enrollment and sign-in**: Setup displays the seed once (QR and text) and activates upon one valid code. Confirmed Authenticators guard password sign-in and self-removal.
- **Replay and challenge bounds**: Each 30-second code passes once and rejects codes older than the last accepted step. Challenges void after five wrong codes, five minutes, a password change, or an email change; wrong codes count as failed sign-ins.
- **Reset and visibility**: Only an Operator MAY remove another User's Authenticator without a code, never their own. The Members list indicates Authenticator presence without exposing any seed.

## Sessions

- **Listing and revocation**: The Control Plane lists live Sessions with client kind, name, sign-in time, last activity, and current marker (including browser connect Sessions, never IP addresses). Revoking one or all Sessions broadcasts to open Spaces and closes revoked sockets immediately.
- **Per-command check**: Spaces verify that the Host Session and Membership remain live before executing every command. Password changes verify the current password and terminate all other Sessions.

## Changing the sign-in email

- **Proof before disclosure**: Requests MUST prove the current password and confirmed Authenticator under bounded failure budgets before revealing whether the new email is taken. The new address MUST pass registration rules and be unused.
- **Verification and mailers**: With mail delivery, verified Accounts MUST confirm the new address via Email code (confirmed codes always verify regardless of mailer state). Without mail delivery, verified changes are refused while unverified Accounts move directly.
- **Revocation and notice**: Committed changes keep the calling Session, end all other Host Sessions, consume the Authenticator step once, and invalidate address-bound sign-ins or resets. When the prior address was verified, a code-free notice names the Deployment without failing the change.

## Inviting

- **Space invitations**: Space Owners and Admins create Space invitation links and QR codes in Space Settings (default one use, configurable up to unlimited, seven-day expiry, revocable). Secrets appear only on creation (stored hashed), optional labels hold up to 64 printable characters outside the link, and new links preserve pending ones.
- **Redemption**: New Hosted Users enter email, display name, password, and Email code when mail is active; Local Users enter username and password (display name defaults to username). Existing Accounts sign in to accept without consuming a use if already Members, and joins grant a first Bot per [Bot](../bot/product.md#creating-a-bot).
- **Topology scope**: Local Space invitations work only from devices reaching that machine. Account invitations belong solely to multi-Space Operator controls and never replace Space invitations.

## Devices

- **CLI device login**: `neha login --device-code` opens `/device` on the auth origin (or approves via `neha device approve <code>`), waiting up to 15 minutes for single-use approval. Approval issues an ordinary Host Session (saved only after one authenticated command succeeds); Space subdomains render no approval form.
- **Local Computers**: A host-native same-machine Local Computer sharing direct loopback and host configuration pairs via local ticket without a code. Any other Local Computer (including containerized same-machine Spaces) prints an eight-letter pairing code approved by a signed-in User.
- **Bot Runs**: Bots hold no Account. Spaces issue each Run a scoped credential acting as that Bot for the Acting User in that Chat, expiring when the Run ends.

## Browser connect

- **QR pairing link**: A computer creates a five-minute nonce on the connect origin (Local external or Hosted single-Space public origin; `400` if none), max five live per Account. The phone browser never creates, reads, or stores a Session token.
- **Code matching and approval**: Opening the link or `/connect` issues an eight-character code polling every two seconds for 15 minutes. The computer shows the client name and code for approve or deny via `/device` or `neha device approve <code>`; no-nonce phones approve by typed code.
- **Session and nonce safety**: Approval issues an ordinary browser Session listed and revocable like any other, while denied, expired, used, unknown, or disabled states issue none. A leaked nonce only surfaces an approval prompt and grants nothing without User confirmation.
- **Invitation-carrying request**: A request MAY carry a Space invitation. Approval names the Space and its inviter, and joins the Account in the same decision.
- **New Account via an invitation**: A new Account joins through the invitation page first; its approval then signs this computer in.
