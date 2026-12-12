# Identity

[product.md](product.md) states Accounts, roles, sign-in flows, and invitations. This page states authority boundaries, wire routes, storage invariants, fencing rules, and cluster state.

## Authority

Owned by identity. The Control Plane owns Accounts, Host Sessions, passkeys, Authenticators, external identities, device logins, and invitations; Spaces own Record and Membership projections and check Control Plane authority before every command. [CLI](../cli/product.md) and [Computer](../computer/product.md) join through this topic.

## Laws

1. A Space admits connections only from a Control-Plane-signed-in caller, a pairing device, or a Local Computer presenting a valid local ticket.
2. Connections to a Space are encrypted except from the Space's own machine or a trusted proxy.
3. Every code works once, expires, belongs to one caller and Space, and limits attempts when typed by a User.
4. Remote devices validate the Space's certificate against the system trust store, or against a pinned key received from a signed-in User when no public certificate exists.
5. The Control Plane stores only cryptographic hashes of tokens, pairing codes, and invitation secrets, never plaintext.
6. Browsers hold Host Session tokens exclusively in `HttpOnly` cookies; non-browser clients send Bearer `Authorization` headers.
7. Account invitations admit one Account and Space invitations admit up to `max_uses` distinct Accounts (`1` default, `0` unlimited), stored solely as secret hashes.

## Passkey

| Address mode | RP ID | Expected origin |
| --- | --- | --- |
| `SingleOrigin` | Exact DNS hostname of authentication origin | Origin scheme and host |
| `Subdomain` | Root domain | Root domain HTTPS origin |

- **Origins and challenges**: Local Spaces use their loopback `.localhost` origin or request origin per [Dual origin](../space/design.md#dual-origin); Space subdomains never host passkey ceremonies. Challenges live five minutes, bind to one Account and purpose, settle atomically once, and verify origin, RP ID, signature, and user verification.
- **Storage and limits**: Registrations store credential id, public key, Account, counter, and optional name with no private key, up to ten passkeys per Account. Attestation is `none`, and counters stay zero-only or strictly increase.
- **Name validation**: Registration and renaming apply [product.md](product.md#registration-and-admission) rules (≤ 64 Unicode scalars; empty -> `NULL`, invalid -> `400 invalid_argument`, missing or foreign -> not found).
- **Wire routes**: `POST /api/host/passkey/register/finish` takes optional `name`, and `PATCH /api/host/passkeys/{id}` sets or clears it (`204 No Content`). `GET /api/host/passkeys` returns `id`, `createdAt`, nullable `name`, `currentSession`, and live `sessionCount` while staying backward-compatible with older clients.
- **Sessions and budgets**: Verified passkeys create standard Host Sessions without Authenticator checks; failed assertions count against identifier and source budgets. Removing a passkey ends all Sessions referencing it and closes current sockets immediately.

## Sessions

- **Table schema**: Each Control Plane `sessions` row holds wire id, token digest, Account, client kind, derived name (UA family or CLI machine name, no IP), timestamps, and nullable `passkey_id`. Spaces never access the deprecated Space-local session table.
- **Activity and expiry**: Authentication writes last activity at most once per minute. Every reader filters expiry directly across authentication, socket checks, push, listing, and broadcasts, with no sweep timer.
- **Control Plane routes**: Listing, single revocation (caller-owned only, else not found), `POST /api/host/logout` (optional `{"all": true}`), and password changes run on `/api/host/*`, never the Command surface. Logout clears derived Space credentials and the Host cookie; revocation broadcasts socket closure backed by per-command checks.
- **Password changes**: Password change verifies the current password, stores an Argon2id hash, keeps the calling Session, and ends others. Passwordless Accounts store an empty hash that never matches password sign-in and MAY set a first password without a current one.
- **Idempotent retries**: Retried Session and password operations return their recorded redacted answer without repeating side effects. The Control Plane never stores passwords or guesses in recorded answers.

## Changing the sign-in email

- **Routes**: `POST /api/host/email/change/request` (`{"email", "password"?, "totp"?}`) returns `{"sent": true, "account": null}` or `{"sent": false, "account": {...}}`. `POST /api/host/email/change/confirm` (`{"email", "code"}`) returns the updated Account or `202 {"notification": "pending"}`; Local Deployments answer `400 invalid_argument`.
- **Error mapping**: Returns `400 invalid_email_code`, `400 invalid_authenticator_code`, `400 email_unchanged`, `409 email_taken`, `400 invalid_current_password`, or `503` for a verified Account without mail delivery.
- **Factor proof order**: Requests debit Account and source budgets before verifying current password and confirmed Authenticator (consuming the step once), never revealing address availability first. Codes use purpose `email-change:<account_id>` without reserving the target address.
- **Confirm transaction**: Confirm enforces uniqueness, marks the address verified, revokes other Sessions and Space credentials, and triggers initial credit if newly verified. In-flight sign-ins and resets re-check the address under write locks, and verified old addresses receive a best-effort code-free, link-free notice.

## Identifiers

Deployment policy selects identifier class without inferring from hostnames: Local folds ASCII username case; Hosted normalizes email case regardless of mailer presence.

- **Email length and local part**: Addresses MUST stay within 254 bytes with no whitespace or control characters and one `@`. Local parts are 1–64 bytes of RFC 5322 `atext` with no leading, trailing, or doubled dots, preserving `+` tags.
- **Domain and sign-in enforcement**: Domains MUST contain `.` with 1–63 byte ASCII `[a-z0-9-]` interior-hyphen labels ending in a ≥ 2-letter ASCII TLD. Invalid addresses fail `invalid_email` at both registration and sign-in.

## Authenticator

- **Seed sealing**: The Control Plane seals 160 random bits with Account as associated data and stores it unconfirmed until verified. Seeds appear solely in the start response and never enter Space databases or Record Events.
- **Pre-contract schema fence**: Start and confirm MUST refuse with `schema_upgrade_required` while the physical Host schema predates the Authenticator baseline (contracted target `H`). Expanded pre-`H` baselines therefore cannot create confirmed seeds until a fresh baseline or completed contract reaches target `H`.
- **Verification**: Codes are RFC 6238 (HMAC-SHA1, 30s, 6 digits, ±1 step), advancing the stored last step monotonically inside the authorizing transaction. Sign-in reads confirmed status under the Session write lock so concurrent enrollment cannot mint a password-only Session.
- **Challenges**: Valid passwords for enrolled Accounts mint five-minute challenges bound to Account, client, password hash, and email. Settlement runs atomically only if hash, seed, address, and step still stand.
- **Budgets and idempotency**: Five wrong codes void a challenge and five wrong confirmations in 15 minutes block attempts, counted before verification against Account and source budgets. Start, confirm, and remove store redacted idempotent answers; only Operators reset another Account, and Members lists expose presence only.

## External identity providers

External providers run at the Control Plane root origin from `[auth]` in `host/config.toml` or Cluster root `config.toml`. `client_secret_env` names an env var; secrets MUST NOT appear in config, logs, or databases.

| Route | Contract |
| --- | --- |
| `GET /api/host/oauth/{provider}/start` | Redirects with one-time `state`, PKCE `S256`, OIDC `nonce`, browser-binding cookie; accepts `return_to` only, never invite tokens |
| `POST /api/host/oauth/{provider}/start` | JSON body carrying `return_to`, `invite`, or `space_invite`; returns provider URL with binding cookie |
| `GET /api/host/oauth/{provider}/callback` | Consumes `state` once, verifies binding cookie, exchanges code, reads identity, admits or prepares link |
| `GET /api/host/identities` | Lists caller's links (provider id, kind, display name, recorded email, created time, oldest first) |
| `POST /api/host/oauth/{provider}/link` | Starts ceremony bound to calling Account and Session; returns provider URL |
| `POST /api/host/identities/link/complete` | Completes proved link for starting Account and Session; answers `409 identity_taken` on foreign ownership |
| `DELETE /api/host/identities/{id}` | Deletes caller's link, or answers `400 last_sign_in_method` / `404` for another Account |

- **Cross-site link handoff**: Because Host Session cookies are `SameSite=Strict`, link callbacks MUST NOT read them. Callbacks verify state and browser binding and issue a short-lived completion token redeemed on the same origin by the starting Session.
- **Invite secrecy and error redirects**: Invitation tokens travel only in `POST` start bodies and URL fragments, never query strings or paths. Failed or cancelled callbacks return to `?oauth_error=<reason>#<token>` only when browser binding held, else without the fragment.
- **Origin and unlink transaction**: State-changing routes enforce Deployment `Origin` (non-browser API calls omit `Origin`). Unlinking counts only active offered methods inside the delete transaction so concurrent deletes cannot remove the last sign-in path.
- **Outbound policy**: `NEHA_OUTBOUND_PROXY` carries discovery, token, JWKS, and UserInfo requests, and env proxy variables MUST NOT bypass it. Without private-endpoint policy, all provider endpoints MUST be `https` and loopback literals are refused even over TLS.
- **Token isolation**: External access tokens and `id_token`s are read only during the callback. They MUST NOT be stored, logged, or placed in the Vault; Bots use [MCP OAuth](../plugin/design.md#oauth) instead.
- **Persistence and gates**: `host_account_identities` enforces unique `(provider_id, subject)` while updating recorded email; verified auto-link, unverified-Account isolation, sign-up onboarding ([product.md](product.md#registration-and-admission)), and Authenticator bypass apply uniformly. `password_login = false` returns `403 password_login_disabled` (requiring ≥ 1 provider), and Local Deployments return `400 invalid_argument` and refuse `[auth]` providers at start.

### Microsoft Entra ID

- **Tenant values**: `tenant` accepts `common`, `organizations`, `consumers`, or one lowercase tenant GUID; domain names are refused. `{tenantid}` template substitution applies to discovery documents alone.
- **Issuer validation**: Signed `iss` and `tid` MUST agree: `common` and `organizations` accept any tenant GUID (never literal `common`), `organizations` refuses consumer, `consumers` accepts consumer only, and a GUID accepts itself.
- **Email verification**: Only `email_verified`, the consumer tenant, or `xms_edov` prove email ownership; all other multi-tenant claims stay unverified. `trust_unverified_email = true` is accepted solely for a single tenant GUID.

## Deployment policy

[Space](../space/design.md#the-deployment-policy) supplies identifier class and Address mode; [Desktop client](../client/desktop/product.md) launches Local one-step setup, and crashes between Account and default Space complete on next start.

- **Subdomain handoff**: `Subdomain` Spaces accept one-use root-origin `/__auth` handoffs bound to Account, Space, and Host Session. Browser credentials bind to derived Space Session rows so Space-only sign-out closes that Space's browser sockets while Host Sessions stay live.
- **SingleOrigin and native**: `SingleOrigin` Spaces share the Host Session cookie directly. Native clients MAY send the same Host Session as a Bearer token to both planes.

## Roles

- **Events and reconciliation**: Role changes emit `neha.user.updated` and transfers emit `neha.user.transferred` ([Space events](../space/design.md#events)) via `user_set_role` and `user_transfer` before updating Control Plane Membership; startup reconciles from the Record.
- **Transfer atomicity**: Single-Space transfers move Operator in the Control Plane transaction after the Record write (reconciled on start); multi-Space transfers change Space ownership only. A single lock serializes Owner checks and writes, and replay enforces one Space Owner.

## Invitations and admission

- **Space invitations**: Delegated from `/api/space/*` to the Control Plane with `max_uses` (`1` default, `0` unlimited), seven-day expiry, live-only secret return, redacted idempotent answers, and post-commit `neha.invitation.changed` (no secret). Joins claim invitations and create Account and Membership atomically before Space recording; startup reconciles mismatches.
- **Admission config**: `host_deployment_config` stores `registration_mode` and `default_space_quota` (fallback `NEHA_REGISTRATION_MODE`, `NEHA_DEFAULT_SPACE_QUOTA`) via `GET/PATCH /api/host/admin/admission`. Account invitations exist only on multi-Space Deployments.
- **OTP and registration routes**: `email_otp` (5 min, 5 tries, rate-limited) backs `POST /api/host/login/code/request` (uniform `{"sent": true}`), `POST /api/host/login/code/verify`, and `POST /api/host/register`. Verification consumes atomically, re-checks the address, enforces confirmed Authenticators, or runs `open`-mode onboarding.
- **Code ownership and delivery**: Reset and existing-Account OTP codes bind to the Account and drop for both addresses on email change. HTTP gateways POST `{"from","to","subject","text","html"}` with build `User-Agent`, 10s timeout, no redirects, and one transport/5xx retry (3xx/4xx terminal); SMTP retries transport/4xx once (5xx terminal).
- **Gateway failure telemetry**: Mail failures log `hosting.email.failed` with purpose, status (`0` if none), recipient domain, and scrubbed gateway fields (`name`, `code`, `type`, `message`, `error.*`). Addresses, tokens, codes, URLs, and raw relay text never appear.
- **SMTP telemetry**: SMTP logs `mail relay rejected/deferred the message with SMTP <code>` or `the mail relay could not be reached (<class>)`. Classes are `dns`, `connection`, `tls`, `timeout`, or `other`.
- **Mail test and self-signed Spaces**: `POST /api/host/admin/mail/test` (`{"to"}`, Origin + fresh Operator Session, shared limits) returns `503`, `502 email_failed`, `400 invalid_email`, or `429`. Domainless Spaces embed their certificate key in links; remote devices pin it and re-prompt if it changes.

## Codes

- **Pairing codes**: Remote and containerized Local Computers show eight-letter `XXXX-XXXX` codes (15 min, attempt-limited, hashed) polled until approved for a machine token.
- **CLI device codes**: Share the 15-minute TTL: the CLI generates Session token and polling secret while the Control Plane stores digests. Approval inserts the Host Session idempotently, and pending waits are bounded globally and per source.
- **Local tickets**: Offered only on direct loopback without forwarded headers; short-lived, single-use, hashed, bound to User, Space, and Space start. Spaces with a Space Owner write a `0600` startup ticket under Neha's config directory (unreadable by folder-granted Bots; see [Computer](../computer/product.md#what-a-bot-can-do)), and signed-in Users MAY request tickets inline.

## Browser connect

- **Pairing links**: `POST /api/host/connect/pair` builds QR links on the connect origin (`400` if none). `GET /api/host/connect/pair/{nonce}` reports `idle`, `waiting` (with client and code), `approved`, `denied`, or `expired` solely to its creator Account.
- **Start and binding**: `POST /api/host/connect/start` returns an eight-character code, poll device id, 15-minute TTL, two-second interval, optional first-writer nonce bind, and `HttpOnly; SameSite=Strict; Path=/api/host/connect` binding cookie. It MAY carry a Space invitation, which stays in transient state redacted from logs and `Debug`.
- **Approval and exchange**: `POST /api/host/devices/{preview,approve,deny}` shares CLI approval. `POST /api/host/connect/{device}/poll` verifies the binding in constant time, consumes atomically, sets a `kind=browser` `HttpOnly` Host Session cookie, and clears the binding cookie.
- **Invitation-carrying requests**: Preview reports `invitation` plus the Space's public facts while the invitation is live, or after the viewing Account consumed it. Approving then joins that Account before the decision lands.
- **Invitation secrecy**: The token never appears in a query string, a response, or a log line; it MAY ride in a fragment or a request body.
- **Browser connect guards**: Repeat polls, wrong bindings, expired, denied, or disabled states issue no Session, and browsers never touch tokens. Pending requests stay in transient auth state with no schema migration, and pairing nonces are unprivileged correlation values.

## Cluster deployments

In a [Cluster Deployment](../space/cluster/design.md), stateless Host replicas load-balance Control Plane requests, so transient authentication state MUST live in PostgreSQL; replica failover preserves in-progress ceremonies with single-use semantics and original lifetimes.

| Transient state | Authority |
| --- | --- |
| Sign-in and Email-code rate limits | PostgreSQL |
| Space handoff codes | PostgreSQL |
| Email verification and password-reset Email codes | PostgreSQL |
| WebAuthn and Authenticator second-step challenges | PostgreSQL |
| Control Plane external sign-in state (`state`, PKCE, `nonce`, browser binding) | PostgreSQL |
| Public OIDC discovery documents and signing keys | Host replica memory |
| Space MCP OAuth 2.1 bind nonce | Owning Space process memory |

- **MCP OAuth 2.1 bind nonce**: Unlike Control Plane external sign-in state, a Space's MCP OAuth 2.1 bind nonce belongs to one Space Owner and MAY remain process-local under PostgreSQL fencing. An Owner migration MAY end an in-progress MCP bind.
