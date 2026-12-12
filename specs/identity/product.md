# Identity

## Authority

Owned by identity. The Control Plane owns Accounts, Host Sessions, credentials, external identities, device logins, and invitations; Spaces hold one Membership per Account and delegate identity changes. [CLI](../cli/product.md) and [Computer](../computer/product.md) join through this topic.

## Laws

1. Every User of a Space holds one Account and one Membership in that Space.
2. A single-Space Deployment creates its first Account and default Space together through setup; no client creates or signs in an Account silently.
3. Remote devices join through a code a signed-in User approves; a Local Computer on the Space's own machine joins through a local ticket instead.
4. Only an Operator MAY reset another User's Authenticator; a User MUST NOT reset their own.

## Accounts and multi-Space

- **Identifiers and bootstrap**: Hosted Accounts use case-insensitive email; Local Accounts use unique ASCII case-insensitive usernames with no email. Single-Space setup creates the first Space Owner/Operator; multi-Space creates the first Operator from the Operator token.
- **Memberships**: Each Space maps one Membership per Account (Space-local picture and role). Subdomain Spaces render no Account-security forms and verify Control Plane Sessions before every command ([design.md](design.md)).
- **Account invitations**: Multi-Space Operators create seven-day, single-use, revocable Account invitations with Space quota (needing Email code when mail is active); redeeming creates an Account or raises quota, never granting Operator.
- **Email codes and reset**: Six-digit Email codes (five minutes, five tries, single-use) verify invitations, password resets, and email changes when mail is active. Reset requires verified email, ends all Host Sessions, returns uniform responses, and fails without mail or locally.
- **Transfers and disabling**: Space transfer succeeds at quota zero, demoting the prior Space Owner to Admin. Operators MAY disable non-Operator Accounts (ending Sessions, canceling Runs, skipping Automations; resume skips open-Space misses and MAY fire unopened once) or Spaces (not-found, keeping data/address/quota).
- **Offline recovery**: Stopped Deployments accept `neha deployment reset-password` and `reset-authenticator`, atomically revoking all Sessions, credentials, and handoffs.

## Roles

| Role | Permitted actions |
| --- | --- |
| Space Owner | Make Admins, change roles, transfer the Space, plus all Admin powers |
| Admin | Invite Users, connect Space Providers, manage Plugins, change Settings, revoke Space invitations |
| Member | Use the Space, read Settings, and own their Bots, Chats, and Computers |

- **Role and Operator bounds**: Signed-in Users read Space Users and roles; only the Space Owner changes roles or transfers in one Event. Single-Space ties Operator to Space Owner (moving on transfer); multi-Space keeps them separate.

## Signing in

Deployments sign in through the Control Plane using email (Hosted) or username (Local).

| Method | Offered when |
| --- | --- |
| Passkey | Origin is HTTPS or a Local loopback `.localhost` address |
| Password | Operator has not disabled password sign-in |
| Email code | Hosted Deployment has mail delivery configured |
| External identity provider | Hosted Operator configured the provider |
| Authenticator code | User has a confirmed Authenticator |

### External identity providers

- **Scope and linking**: Hosted Deployments MAY offer Google, GitHub, Microsoft, or OIDC providers; Local Deployments refuse them. Links key on `(provider_id, subject)` and auto-link only when both emails are verified (never merging unverified Accounts).
- **Verification and admission**: Providers MUST verify email (Microsoft single-tenant MAY opt into unverified; multi-tenant MUST NOT; GitHub requires primary verified). External sign-in bypasses Authenticators and creates passwordless Accounts only in `open` mode, via invitation, or on sign-up providers matching domain allowlists.
- **Passwordless and unlinking**: Disabling passwords requires at least one external provider while keeping setup, passkeys, external sign-in, and device login active. Unlinking MUST leave at least one active offered method.

## Registration and admission

- **Modes and sign-up**: Operators switch `registration_mode` (`invite_only` default or `open`) and `default_space_quota` live. Open Hosted with mail offers passwordless Email-code or password sign-up; without mail, Hosted uses email/password and Local uses username/password.
- **Onboarding**: Self-registered single-Space Accounts join `default` as Members; multi-Space Accounts auto-open a personal Space when quota ≥ 1. Passwordless Accounts MAY set a first password without a current password.
- **Passkeys and Sessions**: Origin-bound passkeys sign in passwordlessly; deleting one immediately ends its Sessions. Sessions expire after 30 days idle or 180 days total; listing omits IPs, and revocation closes Space sockets immediately.

## Authenticator

Setup shows the seed once and activates on one valid code, guarding passwords, self-removal, and [email changes](#changing-the-sign-in-email). Each 30-second code works once monotonically; five failures, five minutes, or password/email changes void challenges, and Members lists show presence only.

## Changing the sign-in email

- **Proof and confirmation**: Requests MUST prove current password and confirmed Authenticator under budgets before revealing availability. Verified Accounts confirm via Email code when mail is active (refused without mail); unverified Accounts move directly.
- **Revocation and notice**: Committed changes keep only the calling Session, invalidate old/new address codes, and send a code-free notice to verified prior addresses. Password changes likewise keep only the calling Session.

## Inviting

Space Owners and Admins create Space invitation links and QR codes (default one use up to unlimited, seven-day expiry, revocable, secret shown once, optional 64-character label). Existing Members consume no use, new joins receive a first Bot ([Bot](../bot/product.md#creating-a-bot)), and Local links require machine reach.

## Devices

`neha login --device-code` approves on the auth origin within 15 minutes for a single-use Host Session (never on Space subdomains). Same-machine host-native Local Computers pair via local ticket on direct loopback; remote or containerized ones print an eight-letter code, and Bot Runs use Run-scoped credentials.

## Browser connect

- **QR pairing and approval**: A computer creates a five-minute nonce on the connect origin (max five live per Account); the phone browser never touches Session tokens. Opening `/connect` issues an eight-character code (15 minutes) approved or denied by a signed-in User.
- **Safety and invitations**: Approval issues a revocable browser Session while invalid states issue none; leaked nonces grant nothing unconfirmed. A request MAY carry a Space invitation, naming Space and inviter and joining on approval.
- **New Account via invitation**: A new Account joins through the invitation page first; its approval then signs this computer in.
- **Desktop handoff**: A signed-in User MAY hand a live invitation to the Neha desktop app with one click. The browser creates a single-use code bound to that Account and invitation; the app redeems it for a Session and the Space, and the invitation itself never enters the link.
