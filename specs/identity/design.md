# Identity

[product.md](product.md) states Accounts, roles, sign-in flows, and invitations. This page states Control Plane isolation, verification, CSRF/handoff, rate-limit, and Cluster state invariants.

## Authority

Owned by identity. The Control Plane owns Accounts, Sessions, credentials, external identities, device logins, and invitations; Spaces own Record and Membership projections and check Control Plane authority before every command. [CLI](../cli/product.md) and [Computer](../computer/product.md) join through this topic.

## Laws

1. A Space admits connections only from a Control-Plane-signed-in caller, a pairing device, or a Local Computer presenting a valid local ticket.
2. Connections to a Space are encrypted except from the Space's own machine or a trusted proxy.
3. Every code works once, expires, belongs to one caller and Space, and limits attempts when typed by a User.
4. Remote devices validate the Space's certificate against the system trust store, or against a pinned key received from a signed-in User when no public certificate exists.
5. The Control Plane stores only cryptographic hashes of tokens, pairing codes, and invitation secrets, never plaintext.
6. Browsers hold Host Session tokens exclusively in `HttpOnly` cookies; non-browser clients send Bearer `Authorization` headers.
7. Account invitations admit one Account and Space invitations admit up to `max_uses` distinct Accounts (`1` default, `0` unlimited), stored solely as secret hashes.

## Control Plane and Space isolation

[Space](../space/design.md#the-deployment-policy) supplies identifier class (never inferred from hostnames) and Address mode; crashes between Account and default Space complete on next start.

- **Subdomain and SingleOrigin**: `Subdomain` Spaces accept single-use `/__auth` handoffs bound to Account, Space, and Host Session, using derived Space Session rows so Space sign-out preserves the Host Session. `SingleOrigin` shares the Host cookie directly; state-changing Control Plane routes enforce Deployment `Origin`, and Spaces expose no sign-in commands.
- **Record reconciliation**: Role changes and transfers commit Authority Events before Control Plane updates (serializing Owner checks under one lock and reconciling on start). Invitation joins commit Account and Membership atomically before Space recording.

## Sessions and credentials

- **Expiry and passwords**: Last-activity writes coalesce to once per minute, and every reader filters expiry directly without a sweep timer; revocation broadcasts socket closure backed by per-command checks. Passwords use Argon2id (empty unmatchable hash when passwordless), and retried credential or invitation mutations return redacted idempotent answers.
- **Email change order**: Requests debit Account and source budgets and verify password plus Authenticator (consuming the step once) before revealing availability. Confirmation enforces uniqueness transactionally, revokes other Sessions, re-checks in-flight sign-ins/resets under write locks, and triggers initial credit if newly verified.

## Passkey and Authenticator

| Address mode | Passkey RP ID | Expected origin |
| --- | --- | --- |
| `SingleOrigin` | Exact DNS hostname of authentication origin | Origin scheme and host |
| `Subdomain` | Root domain | Root domain HTTPS origin |

- **Passkey boundaries**: Local Spaces use `.localhost` or external origin ([Dual origin](../space/design.md#dual-origin)); Space subdomains never host ceremonies. Five-minute single-use challenges verify origin, RP ID, signature, and user verification.
- **Passkey limits**: Store no private keys, enforce `none` attestation, monotonic or zero counters, and max ten passkeys. Failed assertions debit budgets; deleting a passkey immediately ends its Sessions.
- **Authenticator sealing and fence**: Seal 160 random bits with Account AAD; seeds never enter Space databases or Events. Start and confirm MUST refuse (`schema_upgrade_required`) before Authenticator Host schema target `H`.
- **Authenticator verification**: RFC 6238 (±1 step) advances monotonically in the authorizing transaction; sign-in checks confirmed status under the Session write lock. Five-minute challenges bind Account, client, hash, and email; five failures void or block for 15 minutes pre-check.

## External identity providers

- **Secret and token isolation**: `client_secret_env` names an env var; secrets never enter config, logs, or databases. Access tokens and `id_token`s stay callback-only and MUST NOT be stored, logged, or placed in Vault ([MCP OAuth](../plugin/design.md#oauth)).
- **Ceremony and link handoff**: Sign-in requires one-time `state`, PKCE `S256`, OIDC `nonce`, and browser-binding cookie. Because Host cookies are `SameSite=Strict`, link callbacks issue a short-lived same-origin completion token redeemed by the starting Session.
- **Invites and unlink atomicity**: Invite tokens travel only in POST bodies and URL fragments (error redirects keep fragments only if binding held). Unlinking counts active offered methods inside the delete transaction to prevent removing the last sign-in path.
- **Outbound and Entra**: Provider calls MUST honor `NEHA_OUTBOUND_PROXY` (no env bypass) and enforce HTTPS without loopback unless private endpoints allow. Entra `iss` and `tid` MUST agree; `trust_unverified_email` applies solely to one tenant GUID.
- **Local and mail gates**: Local Deployments refuse `[auth]` providers at startup. Mail gateways disable redirects, bound timeouts (10s), retry once, and scrub PII and secrets from telemetry.

## Codes

- **Pairing and CLI codes**: Remote and containerized Local Computers use eight-letter pairing codes (15 min, attempt-limited, hashed). CLI codes share the TTL, store digests only, insert Sessions idempotently, and bound pending waits.
- **Local tickets**: Direct unforwarded loopback only, bound to User, Space, and start. Spaces with a Space Owner write a `0600` startup ticket unreadable by folder-granted Bots ([Computer](../computer/product.md#what-a-bot-can-do)).
- **Browser connect and pinning**: Nonces (max five per Account) are unprivileged; pending requests keep a constant-time `HttpOnly; SameSite=Strict` binding cookie, setting the `HttpOnly` Host cookie atomically. Domainless Spaces embed cert keys in links; remote devices pin and re-prompt on change.
- **Browser connect invitations**: Start MAY carry a Space invitation kept solely in transient state redacted from logs and `Debug`. Preview reports `invitation` plus Space public facts while live or after the viewing Account consumed it, and approving joins before the decision lands.
- **Invitation secrecy**: The invitation token MUST NEVER appear in a query string, response, or log line; it MAY ride in a fragment or request body.
- **Desktop handoff**: A signed-in browser MAY answer a single-use, 10-minute code bound to the invitation and Account, stored hashed. Its transient state names the invitation by id, never by token.
- **Handoff redemption**: Redeeming the code consumes it, issues a Host Session, accepts the invitation, and answers the Space's canonical address.

## Cluster deployments

In a [Cluster Deployment](../space/cluster/design.md), stateless Host replicas load-balance Control Plane requests, so transient auth state MUST live in PostgreSQL; failover preserves in-progress ceremonies with single-use semantics and original lifetimes.

| Transient state | Authority |
| --- | --- |
| Sign-in/Email-code rate limits, handoff codes, Email codes, WebAuthn/Authenticator challenges, external sign-in state | PostgreSQL |
| Public OIDC discovery and signing keys | Host replica memory |
| Space MCP OAuth 2.1 bind nonce | Owning Space process memory |

- **MCP OAuth 2.1 bind nonce**: Belongs to one Space Owner and MAY remain process-local under PostgreSQL fencing; Owner migration MAY end an in-progress bind.
