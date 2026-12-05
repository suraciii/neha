# Identity

[product.md](product.md) states the roles, how a User signs in, and how a device joins. This page states what every Space requires of a connection.

## Authority

Owned by identity. [CLI](../cli/product.md) and [Computer](../computer/product.md)
join through this topic, and every client signs in through it. A Local or
Standalone Space owns its Accounts; a Delegated Space binds each root Account to
a local Membership.

## Laws

1. A Space admits a connection only from a caller it has signed in, a device that is pairing, or a Local Computer presenting a valid local ticket.
2. A connection to a Space is encrypted, except one from the Space's own machine or from a proxy the Space trusts.
3. A code works once, expires, and belongs to one caller and one Space. A code that a User types can be tried only a limited number of times.
4. A device on another machine validates the Space's certificate against the system trust store before it connects; without a public certificate it checks a key it received from a signed-in User.
5. The Space stores only a hash of a token, never its plaintext.

6. A client that loads the Space's own pages keeps its session token only in an HttpOnly cookie. Any other client sends its session token in the Authorization header.
7. An invitation admits one Account or User, and its issuer stores only a hash of its secret.

## Passkey

This section applies to a Local or Standalone Space. A Delegated Space offers no passkey ceremony.

A Space offers a passkey when its browser origin is one a browser treats as secure: HTTPS, or the loopback `.localhost` address a Local Space serves. Both ceremonies use that origin as their expected origin, and the RP ID is its exact DNS hostname.

Each ceremony starts with a challenge the Space holds for five minutes and binds to one account and one purpose; a challenge authorizes one completion, so two responses with one challenge earn one result.

| Ceremony | Starts with | Accepted when |
| --- | --- | --- |
| Registration | a signed-in User asks | the response covers the challenge, matches the origin and the relying party, and shows user verification |
| Sign-in | a display name asks | the credential belongs to that account, the response covers the challenge and matches origin and relying party, its signature verifies with the stored key, and user verification is present |

A registration stores the credential's identifier, public key, account, counter, and optional name, and no private key. The Space never receives a private key, so the record cannot sign anything.

Registration and renaming apply the name rules in [product.md](product.md#signing-in) before storage. The 64-character limit counts Unicode scalar values. An empty name is stored as `NULL`.

| Request | Name contract |
| --- | --- |
| `POST /api/passkey/register/finish` | Accepts an optional `name`; an omitted or null name stores no name |
| `PATCH /api/passkey/{id}` | Sets or clears the name of one of the caller's passkeys and answers `204 No Content` |

An invalid name is refused with `400 invalid_argument`. An invalid identifier, a missing passkey, or another account's passkey is not found.

`GET /api/passkey` returns `id`, `createdAt`, nullable `name`, `currentSession`, and `sessionCount`. A newly registered passkey answers with `currentSession` false and `sessionCount` zero.

`currentSession` is true only when the passkey signed in the caller's current HTTP session. `sessionCount` includes that session and counts only live rows in `sessions` whose `passkey_id` matches.

Passkey session details come from the existing `sessions.passkey_id` and the Session lifetime filters. `SessionView` stays unchanged.

A registration finish that omits `name` remains valid, and a client that reads only `id` and `createdAt` keeps working. When a client reads an older answer, a missing `name` means no name, and missing `currentSession` or `sessionCount` mean `false` or `0`.

A sign-in inserts the session the password path inserts, under the same lifetime. A failed assertion counts against the same display-name and source budgets as a failed password.

A verified passkey completes the sign-in on its own; the Authenticator code stays the password path's second step. A registration adds a passkey while the account holds fewer than ten. A User removes one at a time from a signed-in session, and the sessions it signed in end with it.

Removing the current session's passkey closes its socket and makes its next request unauthorized.

Attestation is none. A credential that has only ever reported zero is accepted; any other counter MUST move past the one the record holds.

## Sessions

A signed-in client is one row of the `sessions` table. The row holds the identifier the wire carries, the session token's digest, the account, the client's kind, and the name it supplied.

The row also holds when it signed in, when it last acted, and the nullable `passkey_id` of the passkey that signed it in, when one did. The table replaces the older token table, and an upgrade copies its rows as sessions of an unknown client.

Login and join name the client. A browser is named by its user agent's family, and the CLI sends its machine name. No session stores an address.

`authenticate` reads the session token's account and session and records the session's last activity at most once a minute, so reading does not write on every request.

The session's times are read with it, and every reader of a session filters on them: authentication, a socket's check before each command, the push dispatch, the list of sessions, and the broadcast of live sessions. An expired client therefore never authenticates, receives, or lists, and no timer sweeps the table.

On a Local or Standalone Space, the session commands are identity commands: `session_list`, `session_revoke`, `session_revoke_all`, and `password_change`. Each write records its redacted answer in the same immediate transaction as its effect, as invitation commands do, so a retry answers from the record.

A Delegated Space refuses those session and password commands over the Command surface.

On a Local or Standalone Space, revoke only matches a session of the caller (`WHERE id = ? AND account_id = ?`); another account's session is not found.

A revoked session's identifier is broadcast to the Space's open sockets. A socket whose own session is revoked sends one `unauthorized` error and closes, so a removed client stops acting instead of retrying a dead session.

Before each command the socket checks that its session is still live, so a removal whose broadcast a crash lost cannot leave a removed session acting.

Signing out through `POST /api/logout` ends the current session, or every session of the account with `{ "all": true }`. `POST /api/logout/space` ends only the current Space's delegated credential and keeps the deployment root session, so one Space can be forgotten without signing out its siblings.

The separate path lets a client notice an older deployment that lacks it and fall back to local removal instead of a full sign-out.

The Space broadcasts the ended sessions and clears the browser's session cookie.

On a Delegated Space, the request revokes the root Session or every root Session of the Account. The hosting layer then removes every derived Space credential.

On a Local or Standalone Space, changing a password verifies the current password, stores the new Argon2id hash, ends the account's other sessions, and answers with their identifiers so their sockets close. The calling session stays.

A Local or Standalone Space keys a password command's fingerprint by its own secret, so a retry with the same payload matches while the command table holds nothing a password guess could confirm.

## Display names

The record keeps one account per display name, comparing names with the case of their ASCII letters folded away. The fold covers the whole name, so a name is never compared as a prefix.

A database whose names already collide under that comparison is refused rather than opened with one of the accounts chosen by chance.

## Authenticator

This section applies to a Local or Standalone Space. A Delegated Space refuses Authenticator commands.

The seed is 160 random bits. The Space seals it with its own key and stores it beside the account, unconfirmed until one code confirms it. The answer that creates the seed is the only place it appears.

A code is RFC 6238: HMAC-SHA1 over the thirty-second counter, six digits, accepted one step either side of the Space's clock. The row keeps the last step the Space took, and a code passes only for a greater step, in the same transaction as what it authorizes.

Whether an account holds a confirmed seed is read under the write lock that inserts a session, so a seed confirmed while a password was checked earns no password-only session.

A password that checks out for such an account earns a challenge: a random identifier valid for five minutes and bound to the account, the client, and the password hash it was checked against. A challenge settles in one step, so two requests with one code earn one session.

Only a fresh code settles a challenge. The session is then inserted in one transaction that checks the password hash still matches, the confirmed seed is still the one the code was checked against, and the step is unconsumed. A password change, a reset, or a spent step admits no one.

Five wrong codes void a challenge, and five wrong confirmations within fifteen minutes end the attempts; an attempt counts before its code is checked. A wrong code counts as a failed sign-in against the challenge's account and the source.

Start, confirm, remove, and reset each record their answer in the transaction that reads or changes the seed, so a retry answers from the record and repeats none of the handler's own work.

A retry never rotates a waiting seed, confirms a replaced one, or removes a seed added since. A confirmed seed gives way only to a removal with a code, and a User cannot reset their own.

The Users list names which accounts carry a confirmed seed.

## Local Space and Hosted Space

A Local or Standalone Space holds Accounts and signs Users in. A Delegated Space
holds Membership projections and accepts sign-in only from its deployment root.

A Local Space listens on its own machine until its Admin opens it to the network. A Hosted Space listens on its server from its first start.

Both modes keep the same Record, roles, and Space settings. The Account authority and sign-in boundary differ.

Every Local or Standalone Space offers invitations. A Delegated Space refuses invitation and local Account-security commands.

A Delegated Space accepts a one-use handoff only at `/__auth` from its configured root origin. The code belongs to one Account, one Space, and one root Session.

## Signing in on the Space's own machine

[Client](../client/product.md#the-desktop-entry) states how the desktop app starts a Local Space and opens its invitation or sign-in page.

A Local Space's first User joins through the invitation page, in a browser or the CLI, exactly as a User on another machine does.

## Roles

On a Local or Standalone Space, the record gives an account its role: a role change is a `neha.user.updated` Event and a transfer is a `neha.user.transferred` Event. [Space](../space/design.md#user-events) states their data.

A Delegated Space reads the Membership role but refuses role-change and transfer commands.

The Space records a role before it writes the account's role, and a startup sync reads every role again. A crash between the two therefore leaves no account out of step.

The record enforces one Space Owner on replay. A role change and the transfer serialize on one lock, so the Owner each checks and the Event it writes cannot interleave with another such command.

## Invitations

This section applies to a Local or Standalone Space. A Delegated Space refuses invitation commands; the deployment root issues Account and Space invitations.

An invitation admits one new User to a Space as a Member. Any number of invitations MAY wait at once, and each stands on its own. The invitation lives in the Space, which stores only a hash of its secret and returns the secret once, in the live answer that creates it.

The stored answer names the invitation and its label, and omits the secret, so a retry after a crash recovers the invitation but not its link.

The invitation takes the identifier of the command that made it and the label that command gave. The create or revoke writes the command's answer in the same immediate database transaction as the invitation change, so a crash leaves both or neither. The recorded answer and the caller's authority are checked before the label.

A retry therefore cannot make a second invitation or report a revoke it did not just perform. A repeated create answers the same invitation and makes nothing; a create with a new identifier adds an invitation and leaves every pending one, claimed or not, in place.

Each invitation expires 7 days after it is made, and a used or revoked invitation admits no one. An Admin revokes a pending one alone; the others stay.

Every create and revoke also appends `neha.invitation.changed`, so an Admin's open clients read the pending invitation again. The Event names no invitation and carries no secret.

The transaction also records the Event command that notification takes. A crash before the append leaves that notice behind, and the next start appends the same Event and forgets the notice.

Joining claims the invitation before the Space writes the account and finishes after the record holds the join. A startup repair resolves claims first, then drops accounts the record never held, then refuses to serve when the record names a User no account signs in.

The repair completes a claim whose User the record holds, and releases one whose join never reached the record.

## A Space without a domain

A Space with a domain uses a public certificate. A Space without one uses a certificate of its own, and each link it gives out carries that certificate's key.

A device that receives a link from a signed-in User trusts the certificate the link names and no other. When the certificate changes, the device asks again.

## Codes

A pairing code admits one caller to one Space, works once, and expires. A pairing code is typed, so a User gets only a limited number of tries at it. The Space keeps a pairing code only as a hash, and a paired machine keeps the machine token that admits it.

A Local Computer started on the Space's own machine uses no code. The User who pairs the machine confirms the pairing there.

A Local Computer started on another machine uses a pairing code. The machine shows the code, and a signed-in User enters it in an app or a browser. The code admits that User and one Space.

A pairing code is eight letters shown as `XXXX-XXXX`, and it expires after fifteen minutes. The machine polls the Space for its answer; an approved code records the Computer, and an expired or replaced code answers no poll.

On a Local or Standalone Space, a CLI signing in without a session uses the same code shape and lifetime. The CLI generates its session token and polling secret, the Space stores only their digests, and approving the code inserts the session token's hash as that User's ordinary session in the same transaction that claims the code.

A Delegated Space refuses `device_approve`, `device_deny`, and `device_preview`.

On a Local or Standalone Space, a retry of the approving command answers the account already bound instead of minting a second session.

The Space bounds how many pairings wait at once and how many one source address MAY start, and refuses a start when a bound is reached.

A local ticket is offered only on the Space's own machine: its route answers a direct loopback request with no forwarded header, so a public origin does not expose it.

The Space issues a short-lived, one-use ticket that binds one User, one Space, and one Space start. Its database keeps only the ticket's digest, and a used or expired ticket admits no one.

A Space with a Space Owner issues a ticket for the Space Owner, even with no signed-in client, as one file per Space under the machine's Neha configuration directory, with mode 0600. A Bot with granted folders cannot read it; [Computer](../computer/product.md#what-a-bot-can-do) states what full access reaches.

A signed-in User MAY request a ticket from the Space, and it stays in the answer.

The ticket's User owns the Computer it pairs. A process that can read the startup ticket MAY pair the machine as the Space Owner, and a signed-in caller MAY pair as itself.

## Cluster deployments

In a Cluster deployment, root-domain requests load-balance across multiple stateless host replicas. Transient authentication state MUST live in PostgreSQL rather than Pod-local memory:

- Per-account and per-source sign-in and email-code rate-limit counters.
- Space handoff codes and email verification or password-reset codes.

Passkey challenges, Authenticator second-step challenges, and OAuth sign-in bind nonces belong to one Space Owner. They MAY remain process-local because PostgreSQL fencing gives that Owner sole write authority. An Owner migration MAY end an in-progress ceremony, and the client then starts it again.
