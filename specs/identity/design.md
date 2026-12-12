# Identity

[product.md](product.md) states the Accounts, roles, sign-in methods, and invitations. This page states the authority boundaries and the state every Deployment requires of a connection.

## Authority

Owned by identity. Every Deployment's Control Plane owns Accounts, Host Sessions, passkeys, Authenticators, device logins, and invitations. A Space owns its Record and Membership projections and checks the Control Plane's authority before each command.

[CLI](../cli/product.md) and [Computer](../computer/product.md) join through this topic.

## Laws

1. A Space admits a connection only from a caller the Control Plane has signed in, a device that is pairing, or a Local Computer presenting a valid local ticket.
2. A connection to a Space is encrypted, except one from the Space's own machine or from a proxy the Space trusts.
3. A code works once, expires, and belongs to one caller and one Space. A code that a User types can be tried only a limited number of times.
4. A device on another machine validates the Space's certificate against the system trust store before it connects; without a public certificate it checks a key it received from a signed-in User.
5. The Control Plane stores only a hash of a token, never its plaintext.
6. A browser keeps its Host Session token only in an HttpOnly cookie. Any other client sends the token in the Authorization header.
7. An Account invitation admits one Account, a Space invitation admits up to its configured use limit (one by default), and the Control Plane stores only a hash of each secret.

## Passkey

Every Deployment offers passkeys through its Control Plane when its authentication origin is secure. The Address mode determines the relying party and expected origin.

| Address mode | RP ID | Expected origin |
| --- | --- | --- |
| `SingleOrigin` | The exact DNS hostname of the authentication origin | That origin's scheme and host |
| `Subdomain` | The root domain | The root domain's HTTPS origin |

A Local Space uses its stable loopback `.localhost` origin. A Space subdomain never hosts a passkey ceremony.

A Local Space with an external origin selects the relying party from the request's origin; [Space](../space/design.md#dual-origin) owns the origin rule. A passkey therefore signs in only the origin that registered it.

Each ceremony starts with a challenge the Control Plane holds for five minutes and binds to one Account and one purpose. A challenge authorizes one completion, so two responses with one challenge earn one result.

| Ceremony | Starts with | Accepted when |
| --- | --- | --- |
| Registration | A signed-in User asks | The response covers the challenge, matches the origin and relying party, and shows user verification |
| Sign-in | An identifier asks | The credential belongs to that Account, the response covers the challenge and matches origin and relying party, its signature verifies with the stored key, and user verification is present |

A registration stores the credential's identifier, public key, Account, counter, and optional name, and no private key. The Control Plane never receives a private key, so its database cannot sign anything.

Registration and renaming apply the name rules in [product.md](product.md#signing-in) before storage. The 64-character limit counts Unicode scalar values. An empty name is stored as `NULL`.

| Request | Name contract |
| --- | --- |
| `POST /api/host/passkey/register/finish` | Accepts an optional `name`; an omitted or null name stores no name |
| `PATCH /api/host/passkeys/{id}` | Sets or clears the name of one of the caller's passkeys and answers `204 No Content` |

An invalid name is refused with `400 invalid_argument`. An invalid identifier, a missing passkey, or another Account's passkey is not found.

`GET /api/host/passkeys` returns `id`, `createdAt`, nullable `name`, `currentSession`, and `sessionCount`. A newly registered passkey answers with `currentSession` false and `sessionCount` zero.

`currentSession` is true only when the passkey signed in the caller's current Host Session. `sessionCount` includes that Session and counts only live Control Plane `sessions` rows whose `passkey_id` matches.

A registration finish that omits `name` remains valid. A client that reads only `id` and `createdAt` keeps working; missing `name`, `currentSession`, and `sessionCount` mean no name, `false`, and `0`.

A sign-in inserts the Host Session the password path inserts, under the same lifetime. A failed assertion counts against the same identifier and source budgets as a failed password.

A verified passkey completes sign-in on its own; the Authenticator code stays the password path's second step. An Account holds at most ten passkeys.

A User removes one passkey at a time from a signed-in Session, and the Sessions it signed in end with it. Removing the current Session's passkey closes its sockets and makes its next request unauthorized.

Attestation is none. A credential that has only ever reported zero is accepted; any other counter MUST move past the one the Control Plane holds.

## Sessions

A signed-in client is one row of the Control Plane's `sessions` table. The row holds the identifier the wire carries, the session token's digest, the Account, the client's kind, and the name it supplied.

The row also holds when it signed in, when it last acted, and the nullable `passkey_id` of the passkey that signed it in. Space runtime code never reads or writes a Space-local Session row; the deprecated table remains physically present until the follow-up schema change.

Login and join name the client. A browser is named by its user agent's family, and the CLI sends its machine name. No Session stores an address.

Authentication reads the token's Account and Session and records last activity at most once a minute. Reading therefore does not write on every request.

Every reader filters on the Session's times: authentication, each command's socket check, push dispatch, the Sessions list, and live-Session broadcast. An expired client never authenticates, receives, or lists, and no timer sweeps the table.

The Control Plane owns Session listing, single-Session revocation, sign-out, sign-out-everywhere, and password change. These operations use `/api/host/*` and never the Space's Command surface.

Revocation matches only a Session of the caller; another Account's Session is not found. The Control Plane broadcasts the revoked identifier to every open Space belonging to that Account.

A socket whose own Host Session is revoked sends one `unauthorized` error and closes. Before each command, the socket checks that its Host Session and Membership are still live, so a lost broadcast cannot leave a revoked client acting.

`POST /api/host/logout` ends the current Host Session, or every Session of the Account with `{ "all": true }`. The Control Plane then ends every derived Space credential and clears the browser's Host Session cookie.

A password change verifies the current password, stores the new Argon2id hash, ends the Account's other Sessions, and keeps the calling Session.

An Account created without a password (through Email code sign-up) stores an empty password hash that never matches password sign-in, and MAY set its first password without supplying a current password.

A retried Session or password operation returns its recorded redacted answer without repeating the effect. The Control Plane never stores a password or password guess in that answer.

## Changing the sign-in email

`POST /api/host/email/change/request` accepts `{ "email", "password"?, "totp"? }` from one signed-in Session. It answers `{ "sent": true, "account": null }` after mailing a six-digit code to the new address, or `{ "sent": false, "account": {…} }` when the Deployment changed the address directly.

`POST /api/host/email/change/confirm` accepts `{ "email", "code" }` and answers the updated Account. A commit whose Space notification is still pending answers `202 {"notification":"pending"}`.

A wrong or expired Email code is `400 invalid_email_code`, and a missing, wrong, or already-used Authenticator code is `400 invalid_authenticator_code`. The Account's current address is `400 email_unchanged`, a taken address is `409 email_taken`, and a missing or wrong password is `400 invalid_current_password`.

The request proves the configured password and Authenticator before it answers whether another Account owns the address. Every request counts against an Account and source failure budget before any proof work, so wrong factors are bounded and reveal nothing about the address.

Both routes refuse a Local Deployment with `400 invalid_argument`. The address rules of [Identifiers](#identifiers) apply to the new address.

The code lives under the `email-change:<account_id>` purpose and is bound to the new address. The request reserves no address; the confirm transaction spends the code and sets the address under the store's unique constraint, so a concurrent owner is refused.

A password-protected Account MUST present its current password, and an Account with a confirmed Authenticator MUST present a current code. Both checks apply when both factors exist, and an Authenticator code passes once, exactly as sign-in consumes it.

A verified Account on a Deployment that cannot deliver email is refused with `503`, and an unverified one changes directly while staying unverified. A confirmed code always marks the new address verified, whatever the current mailer configuration.

A sign-in or password reset authorized by an address fails once that address changes. The Session insert, the Authenticator completion, and the reset write each re-check the proved address under the write lock.

The confirm keeps the calling Session and ends the Account's other Sessions and their Space credentials, then broadcasts the revocation to each Space. When the previous address was verified, the Control Plane sends it a code-free, link-free notice naming the Deployment; no notice failure fails the committed change.

A change that marks an unverified Account verified runs the same one-time initial credit grant as Account email verification.

## Identifiers

A Local Account has one unique username. Registration and sign-in fold the case of its ASCII letters for comparison, and the display name defaults to the username.

A Hosted Account has one unique email address. Registration and sign-in normalize its case, and the Control Plane requires it regardless of whether a mailer is configured.

Settling the address is stricter than folding case. One address MUST stay within 254 bytes with no whitespace or control characters, and it MUST split at exactly one `@`. The local part MUST be 1 to 64 bytes of RFC 5322 `atext`, with no leading, trailing, or doubled dot and with any `+` tag preserved.

The domain MUST contain a dot, with every label 1 to 63 bytes of ASCII letters, digits, or interior hyphens, ending in a TLD of at least two ASCII letters. Every refusal is `invalid_email`. Sign-in resolves the stored address through the same rules, so an Account whose address no longer parses cannot sign in until the address is corrected.

The resolved deployment policy selects the identifier class. A Space does not infer it from its hostname, topology, or Space count.

## Authenticator

Every Deployment stores its Authenticator seeds in the Control Plane. The seed is 160 random bits sealed with the Control Plane key and stored unconfirmed until one code confirms it; the creating answer is the only place the seed appears.

Authenticator enrollment is fenced while the physical Host schema is older
than this build's target. Start and confirm MUST refuse with
`schema_upgrade_required` until a fresh Host 13 baseline or a completed
contract reaches Host 13. An expanded Host 11 or Host 12 baseline therefore
cannot create a confirmed seed while an older binary can still serve it.

The sealed seed is bound to its Account as associated data, so a copied row cannot be opened under another Account. No seed or unsealed secret appears in a Space database or Record Event.

A code is RFC 6238: HMAC-SHA1 over the thirty-second counter, six digits, accepted one step either side of the Control Plane's clock. The row keeps the last accepted step, and a code passes only for a greater step in the same transaction as what it authorizes.

Whether an Account holds a confirmed seed is read under the write lock that inserts a Session. A seed confirmed while a password was checked therefore earns no password-only Session.

A valid password for such an Account earns a challenge: a random identifier valid for five minutes and bound to the Account, client, checked password hash, and email identifier. A challenge settles in one step, so two requests with one code earn one Session.

Only a fresh code settles a challenge. The Session is inserted in one transaction that checks the password hash still matches, the confirmed seed is still the one checked, the address still stands, and the step is unconsumed. A password change, a reset, an address change, or a spent step admits no one.

Five wrong codes void a challenge, and five wrong confirmations within fifteen minutes end the attempts. An attempt counts before its code is checked, and a wrong code counts as a failed sign-in against the Account and source.

Start, confirm, and remove record their redacted answers in the transaction that reads or changes the seed. A retry never rotates a waiting seed, confirms a replaced one, or removes a seed added since.

A confirmed seed gives way only to a removal with a code or an Operator's reset of another Account. A User cannot reset their own Authenticator, and an Admin without Operator authority cannot reset one.

The Members list names which Accounts carry a confirmed seed and reveals no seed.

## External identity providers

An external identity provider admits a User through the Control Plane at the Deployment's root origin. It belongs to the Control Plane: a Space neither configures one nor renders one.

The Deployment's `[auth]` table in `host/config.toml` or the Cluster root `config.toml` is the only source of providers. `client_secret_env` names an environment variable, and a secret value MUST NOT appear in a configuration file, a log, or the database.

| Route | Contract |
| --- | --- |
| `GET /api/host/oauth/{provider}/start` | Redirects to the provider with a one-time `state`, PKCE `S256`, an OIDC `nonce`, and a browser-binding cookie. It accepts only `return_to`, never an invitation token |
| `POST /api/host/oauth/{provider}/start` | Starts the same ceremony from a JSON body carrying `return_to`, `invite`, or `space_invite`, and answers the provider address with the binding cookie |
| `GET /api/host/oauth/{provider}/callback` | Consumes the `state` once, checks the binding cookie, exchanges the code, reads the identity, and admits or links one Account |
| `GET /api/host/identities` | Lists the calling Account's links with the configured provider's identifier, kind, display name, recorded email, and creation time, oldest first |
| `POST /api/host/oauth/{provider}/link` | Starts the same ceremony bound to the calling Account and Session and answers the provider address to follow |
| `POST /api/host/identities/link/complete` | Finishes a proved link for the Account and Session that started it, and answers the provider it linked |
| `DELETE /api/host/identities/{id}` | Removes one of the calling Account's links, or answers `400 last_sign_in_method` and `404` for a link of another Account |

The Host Session cookie is `SameSite=Strict`, and the provider's redirect is a cross-site navigation, so a link callback MUST NOT depend on reading it. The callback consumes the binding and the one-time state as a sign-in does, then holds the proved pair behind one short-lived token.

Only the browser that started the link can redeem that token, on the same origin and naming the starting Session. A link callback therefore proves the browser, and the confirmation proves the Account.

The confirmation links the pair and answers `409 identity_taken` rather than moving one another Account holds.

An invitation token is a secret, so it MUST NOT travel in a URL query or a path. A page that holds one sends it in the `POST` start body and keeps it in the URL fragment.

A refused or cancelled ceremony MUST land back on the page it started from as `?oauth_error=<reason>#<token>`, so the User sees the reason and retries without losing it. Only a callback whose browser binding held MAY return the token; a callback that fails that check lands on the same page without it.

Every write that changes sign-in state MUST come from the Deployment's own origin, so starting a link, confirming one, and removing one enforce that like the other writes. A request without an `Origin` header is a non-browser client and follows the same rule as the rest of the API.

A way in counts only when the Deployment would actually offer it. Removing a link therefore judges a stored password by whether password sign-in is on, and keeps only links whose provider is still configured. Every count that decides the guard is read in the same transaction as the delete, so two removals cannot both count a third way in.

Outbound sign-in traffic MUST use the Deployment's own outbound policy. A configured `NEHA_OUTBOUND_PROXY` carries every discovery, token, key-set, and UserInfo request, and the environment's own proxy variables MUST NOT bypass it.

When the policy does not admit private endpoints, every endpoint the provider publishes MUST be `https`, and a loopback literal MUST be refused even over TLS. Only a policy that admits private endpoints MAY reach a plaintext or loopback address.

An external access token and an `id_token` are read only in the callback. They MUST NOT be stored or logged, and MUST NOT enter the Vault; a Bot reaches an external tool through [MCP OAuth](../plugin/design.md#oauth) instead.

### Microsoft Entra ID

A `microsoft` provider names a `tenant`: `common`, `organizations`, `consumers`, or one tenant GUID. The value is stored lower case, and a tenant domain name is refused because Entra ID signs its issuers with the GUID.

The signed `iss` and `tid` MUST agree: `common` and `organizations` accept any tenant GUID in both but never the literal `common`; `organizations` refuses the consumer tenant; `consumers` accepts only the consumer tenant; a tenant GUID accepts only itself. A discovery document MAY publish the `{tenantid}` template in place of the sentinel, and that substitution belongs to discovery alone.

Entra ID does not always report whether it verified an address, so its `id_token` is judged by three signals. They are the `email_verified` claim, the consumer tenant (a personal account, whose address Microsoft verified), and the `xms_edov` claim that an optional declaration publishes once a tenant proves it owns the address domain.

Anything else stays unverified, so a multi-tenant deployment never trusts an address an arbitrary tenant merely asserted.

An Operator who runs one tenant and has not configured the optional claim MAY set `trust_unverified_email = true`. The configuration accepts that only for a single tenant GUID.

The one-time `state`, PKCE verifier, `nonce`, and browser binding are transient authentication state. [Cluster deployments](#cluster-deployments) states their authority.

`host_account_identities` binds one Account to one provider subject. `(provider_id, subject)` is unique, and the recorded email MAY change while the subject does not, so a changed address keeps its Account.

An address links automatically only when the provider reports it verified and the Account's own address is verified. A provider address that matches an unverified Account MUST NOT merge into it, and a provider that reports no verified address MUST be refused unless its standard OIDC configuration asserts the address verified.

A new Account is created only in `open` registration, with a valid Account or Space invitation, or through a provider whose configuration allows sign-up. It carries no password, starts with a verified address, and runs the same Space onboarding as [Registration and admission](product.md#registration-and-admission) states.

An external sign-in admits an Account without an Authenticator code, as a passkey does. The Authenticator still guards password sign-in, Email-code sign-in, and an address change.

With `password_login = false`, every password flow MUST answer `403 password_login_disabled`, and the Deployment MUST configure at least one provider. Setup still creates the first Operator Account, and a passkey and device sign-in stay available.

A Local Deployment offers no external provider. It answers `400 invalid_argument` on every `/api/host/oauth/*` route and refuses a configured `[auth]` provider or `password_login = false` at start.

## Deployment policy

[Space](../space/design.md#the-deployment-policy) states the resolved policy that distinguishes a Deployment. Identity reads its identifier rule and its Address mode.

Local is the only Deployment class that uses usernames; every Hosted Deployment uses email. Email delivery decides whether the Deployment sends verification and reset codes, never whether email identifies the Account.

Every Space keeps the same Record, roles, and Settings, and the Control Plane owns Account authority in every topology.

A Subdomain Space accepts a browser's one-use handoff only at `/__auth` from its configured root origin. The code belongs to one Account, one Space, and one Host Session.

A native client MAY instead send the same Host Session as a Bearer token to both planes. A SingleOrigin Space shares the Host Session cookie directly.

A Subdomain browser credential is bound to its derived Space Session row: Space-only sign-out ends that row and every open browser connection even while the Host Session and the Account's other Spaces stay signed in.

## Signing in on the Space's own machine

[Client](../client/product.md#the-desktop-entry) states how the desktop app starts a Local Deployment and opens setup.

A single-Space Deployment's first Account joins through one-step setup, in a browser or the CLI. Setup creates that Account and the default Space together and signs the Account in. A crash between the Account and the Space leaves an Operator Account whose default Space the next start completes.

## Roles

Every Deployment's Record gives an Account its role: a role change is a `neha.user.updated` Event and a transfer is a `neha.user.transferred` Event. [Space](../space/design.md#user-events) states their data.

The `user_set_role` and `user_transfer` commands remain on the Command surface. The Space records the role before the Control Plane updates the Membership, and a startup sync reconciles the directory from the Record.

A single-Space ownership transfer also moves Operator authority to the new Space Owner in the Control Plane's transaction, after the Record holds the transfer. A start reconciles a transfer the Control Plane missed. A multi-Space transfer changes only Space ownership.

The Record enforces one Space Owner on replay. A role change and transfer serialize on one lock, so the Owner each checks and the Event it writes cannot interleave.

## Invitations

Every Account invitation and Space invitation lives in the Control Plane. A Space exposes its Members and Invitations operations under `/api/space/*` and delegates them to the Control Plane, scoped to that Space.

A Space invitation admits up to `max_uses` distinct Accounts as Members (`1` by default, `0` for unlimited until expiry or revocation). Any number of Space invitations MAY wait at once, and the Control Plane returns each secret only in the live answer that creates it.

The stored answer names the Space invitation, its label, and its use limit and count, and omits the secret. A retry after a crash recovers the Space invitation but not its link.

A create or revoke records its redacted answer in the same Control Plane transaction as the Space invitation change. A repeated create makes nothing new, and a new identifier adds a Space invitation while leaving every pending one in place.

Each Space invitation expires seven days after creation, and an exhausted or revoked Space invitation admits no one. An Admin revokes a pending one alone; the others stay.

## Admission and Email code sign-in

The Control Plane stores `registration_mode` (`invite_only` or `open`) and `default_space_quota` in `host_deployment_config`, falling back to deployment environment defaults (`NEHA_REGISTRATION_MODE`, `NEHA_DEFAULT_SPACE_QUOTA`) when unset. An Operator reads and updates them through `GET /api/host/admin/admission` and `PATCH /api/host/admin/admission` in both single-Space and multi-Space Deployments.

One-time Email code sign-in and open sign-up share the `email_otp` purpose in `email_codes` under the same five-minute lifetime, five-attempt cap, and per-address/per-source rate limits as other Email codes:

- `POST /api/host/login/code/request` requires email delivery, applies rate limits, and returns `{ "sent": true }` uniformly. It sends a code when an active Account uses that email, or when `registration_mode` is `open`.
- `POST /api/host/login/code/verify` consumes the code atomically and issues a Host Session only while the proved address still stands; for an existing active Account it marks `email_verified`, requires an Authenticator challenge when confirmed, and otherwise issues the Session.
- For an unknown email in `open` mode, `POST /api/host/login/code/verify` creates a passwordless verified Account and Host Session, then runs automatic Space onboarding (joining the default Space in `SingleOrigin`, or creating a personal Space when `default_space_quota >= 1` in `Subdomain`).
- `POST /api/host/register` requires `registration_mode = open` and creates an Account with a password (requiring an `email_otp` code when email delivery is configured), then completes the same automatic Space onboarding.

Delivery posts `{"from","to","subject","text","html"}` to the configured gateway with a `User-Agent` naming this build, a ten-second timeout, and no redirect following. A transport failure or a 5xx answer is retried once; a 3xx or 4xx answer is terminal.

A password-reset code names the Account that requested it, and so does a sign-in code issued for an existing Account; a code issued for an address with no Account stays address-only. Replacing an Account's address drops every live Email code for both addresses inside the same transaction, so a proof issued before the move cannot authorize the address's next owner.

A failure records one `hosting.email.failed` event with the purpose, the HTTP status (`0` when none arrived), the gateway's own JSON error fields (`name`, `code`, `type`, `message`, and `error.code`/`error.type`/`error.message`), and the recipient domain.

The request's recipient address, gateway token, and code are removed from that event, and no other part of the gateway's answer is kept. The invitation and Account-verification endpoints still answer only that the email could not be sent; the OTP and reset request endpoints answer `{ "sent": true }` uniformly and record a failure only in that event.

An SMTP relay reports the same event with only its numeric reply code and one locally generated sentence. `mail relay rejected the message with SMTP <code>` or `mail relay deferred the message with SMTP <code>` names the reply, and a failure without a reply is `the mail relay could not be reached (<class>)`.

The class is dns, connection, tls, timeout, or other. The relay's reply text, URL, credentials, and the recipient never appear.

An SMTP transport failure or transient 4xx deferral is retried once; a permanent 5xx rejection is terminal.

Only an Operator MAY prove delivery through `POST /api/host/admin/mail/test` with `{"to": "<address>"}`. The request MUST carry the Deployment Origin and a fresh Operator Session, and it shares the per-address and per-source code rate limits.

An unconfigured gateway answers `503`; an unreachable or refusing gateway answers `502 email_failed` with its status and scrubbed fragment, which only the authenticated Operator sees. A rejected address answers `400 invalid_email`, and an exceeded limit answers `429`.

Every create and revoke also appends `neha.invitation.changed` to the Space Record, so an Admin's open clients read pending Space invitations again. The Event names no Space invitation and carries no secret.

The Control Plane commits the Space invitation first and the Space appends its change Event after. A lost append changes no Space invitation, and the next successful change or start converges the view.

A join claims the Control Plane Space invitation, creates or finds the Account, and creates its Membership in one Control Plane transaction. The Space then records the join. A start reconciles the two: it completes a claimed Space invitation whose Record entry is missing and releases a claim whose Membership never committed.

Only a multi-Space Deployment offers Account invitations. An Account invitation changes Space quota and never creates a Space Membership by itself.

## A Space without a domain

A Space with a domain uses a public certificate. A Space without one uses a certificate of its own, and each link it gives out carries that certificate's key.

A device that receives a link from a signed-in User trusts the certificate the link names and no other. When the certificate changes, the device asks again.

## Codes

A pairing code admits one caller to one Space, works once, and expires. A pairing code is typed, so a User gets only a limited number of tries at it. The Space keeps only its hash, and a paired machine keeps the token that admits it.

A Local Computer sharing direct loopback and host configuration with a host-native Space uses no code. The User who pairs the machine confirms the pairing there.

A Local Computer joining a Space over its origin, including a containerized Space on the same machine, uses a pairing code. The machine shows the code, and a signed-in User enters it in an app or browser. The code admits that User and one Space.

A pairing code is eight letters shown as `XXXX-XXXX`, and it expires after fifteen minutes. The machine polls the Space for its answer; an approved code records the Computer, and an expired or replaced code answers no poll.

In every Deployment, a CLI signing in without a Session uses a device code with the same lifetime. The CLI generates its Session token and polling secret, and the Control Plane stores only their digests.

Approving the device code inserts the Session token's hash as that Account's ordinary Host Session in the same transaction that claims the code. A retry answers with the Account already bound instead of minting a second Session.

The Control Plane bounds how many device logins wait at once and how many one source address MAY start, and refuses a start when a bound is reached.

A local ticket is offered only on the Space's own machine: its route answers a direct loopback request with no forwarded header, so a public origin does not expose it.

The Space issues a short-lived, one-use ticket that binds one User, one Space, and one Space start. Its database keeps only the ticket's digest, and a used or expired ticket admits no one.

A Space with a Space Owner issues a ticket for the Space Owner, even with no signed-in client, as one file per Space under the machine's Neha configuration directory, with mode 0600. A Bot with granted folders cannot read it; [Computer](../computer/product.md#what-a-bot-can-do) states what full access reaches.

A signed-in User MAY request a ticket from the Space, and it stays in the answer. The ticket's User owns the Computer it pairs, and a process that can read the startup ticket MAY pair the machine as the Space Owner.

## Browser connect

`POST /api/host/connect/pair` names the Deployment's connect origin in the QR link: a Local Space's external origin, or a Hosted `SingleOrigin` Deployment's public origin. A Deployment that names neither refuses the request with `400`.

`POST /api/host/connect/start` creates one pending browser sign-in. It answers a normalized eight-character code, a poll device id, a fifteen-minute lifetime, and a two-second poll interval, and sets an `HttpOnly; SameSite=Strict; Path=/api/host/connect` binding cookie that names the device and a server-generated secret.

The start accepts an optional pairing nonce. The first request that presents a live nonce binds it, and a missing or spent nonce leaves the request approvable by its typed code.

`GET /api/host/connect/pair/{nonce}` answers `idle`, `waiting`, `approved`, `denied`, or `expired`. A `waiting` answer also names the client and the displayed code. Only the Account that created the nonce MAY observe it; another Account MUST be told the pairing does not exist.

`POST /api/host/devices/{preview,approve,deny}` decide a pending browser request through the same code path as a command-line device login. The `/device` page and `neha device approve <code>` therefore work unchanged for browser connections.

`POST /api/host/connect/{device}/poll` validates the binding secret in constant time and consumes the pending request atomically. A successful exchange creates an ordinary `kind=browser` Host Session named by the phone's derived client name, and returns its token only in an `HttpOnly` session cookie while clearing the binding cookie.

A second exchange MUST fail. A missing or wrong binding, an unknown code, an expired or denied request, and a disabled Account MUST issue no Session.

The browser MUST NOT create, read, store, or log a Session token. The pending request lives in the Control Plane's transient auth state and needs no database schema migration.

A pairing nonce is an unprivileged correlation value, not a credential. A leaked nonce at most surfaces an attacker's request in the computer's dialog, and grants nothing without the User's approval.

## Cluster deployments

In a Cluster Deployment, Control Plane requests load-balance across multiple stateless Host replicas. Transient authentication state MUST live in PostgreSQL rather than Pod-local memory.

| State | Authority |
| --- | --- |
| Sign-in and Email-code rate limits | PostgreSQL |
| Space handoff codes | PostgreSQL |
| Email verification and password-reset Email codes | PostgreSQL |
| WebAuthn challenges | PostgreSQL |
| Authenticator second-step challenges | PostgreSQL |
| External sign-in state | PostgreSQL |
| OIDC discovery documents and signing keys | A Host replica's memory; both are public |

A Host replica failover preserves an in-progress authentication ceremony. The challenge remains single-use and keeps its original lifetime.

An OAuth sign-in bind nonce belongs to one Space Owner and MAY remain process-local, because PostgreSQL fencing gives that Owner sole write authority. An Owner migration MAY end an in-progress bind.
