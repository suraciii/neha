# Identity

## Authority

Owned by identity. A Local or Standalone Space holds its Accounts; a Delegated
Space keeps one Membership per root Account. [CLI](../cli/product.md) and
[Computer](../computer/product.md) join through the Space.

## Laws

1. Every User of a Space has an Account identity. A Local or Standalone Space owns the Account record; a Delegated Space binds a root Account to one local Membership.
2. A Local Space's first User creates its account through the invitation page; no client creates or signs in an account silently.
3. A device joins a Space through a code that a signed-in User enters. A Local Computer on the Space's own machine joins through a local ticket instead.

## Accounts

An account has a display name, a picture, and one or more ways to sign in. An email address is optional and never the account's identity. A display name is taken regardless of the case of its ASCII letters, and a User signs in with it however those are cased.

The first User of a Local or Standalone Space becomes its Space Owner and creates the Account through the invitation page. A Delegated Space creates its first Membership from the Account that created the Space; it prints no Account invitation.

## Multi-Space deployments

A multi-Space deployment signs a User in with one Account and keeps one Membership per Space. The deployment page creates the Account; a Space on that deployment creates none.

A Delegated Space offers no password, passkey, Authenticator, device-code, or invitation sign-in. The deployment root signs the Account in, and the Space accepts only a short-lived, one-use handoff at `/__auth`. The handoff belongs to one Account, one Space, and the configured root origin.

An Account's display name supplies the first display name of each Membership. A Membership's role belongs to its Space, and changing it changes no other Space.

When a deployment can send email, redeeming an Account invitation requires a six-digit code sent to the chosen email. The code lasts five minutes, MAY be tried five times, and is used once.

An Account MUST verify an email before it can use password reset. A signed-in Account MAY verify from the root session. An email address that an invitation verified is already verified.

An Account MAY request a password-reset code for its verified email. A correct code and a new password change the password and end every Session. The answer to a reset request is the same whether the email belongs to an Account or not.

A deployment without email delivery refuses password reset.

An Operator MAY make an Account invitation with a Space quota. It admits one Account for seven days, MAY be revoked until used, and the deployment stores only a hash of its secret. Redeeming it creates the Account with that quota and its first Session together.

An existing Account MAY accept it to raise its quota. An invitation whose quota the Account already meets is not used. A quota invitation never makes its holder an Operator.

A Delegated Space applies ownership transfer and role changes from its Record. The deployment follows them into its Account directory: the new Owner gains the Space even when its own Space quota is zero, and the previous Owner becomes an Admin. A crash or restart reconciles the directory from the Record.

From the deployment root, a Space Owner or Admin MAY make a Space invitation for one Account. It admits that Account as a Member, lasts seven days, and is used once; a person who already belongs joins without using it. It grants no Space quota.

A new Account created from the link starts with no Space quota, and MUST verify its email when the deployment sends email.

An Operator MAY freeze an Account that is not an Operator. A frozen Account ends every Session at once, refuses sign-in, and keeps its Memberships and data. It also cancels the Account's queued and running Runs and skips its Standing Work until resumed.

Resuming it allows sign-in again. A trigger missed while the Space stayed open is skipped; an unopened Space MAY run its most recent due occurrence once when it first opens after Resume.

An Operator MAY freeze a Space. A frozen Space answers no request except the not-found page, keeps its data, address, and Owner's Space quota, and MAY be resumed. An Operator MUST NOT freeze itself or another Operator.

Ending the Account's Session ends every Space credential derived from it. A Space refuses a command from a Session the deployment no longer admits.

Signing out from a Delegated Space ends the root Session, not only the Space's local projection. Signing out everywhere ends every root Session of the Account and every Space credential derived from them.

## Roles

A Space has one Space Owner, any number of Admins, and every other User is a Member.

The table states each role's powers. A Delegated Space keeps the same roles, but its Members section stays read-only until Membership management.

| Role | What the User MAY do |
| --- | --- |
| Space Owner | Make an Admin, change another User's role, transfer the Space, and do everything an Admin does |
| Admin | Invite Users, connect Providers, install Plugins, change the Space's settings, and revoke invitations |
| Member | Use the Space, read Settings, and own their own Bots, Chats, and Computers |

Every signed-in User MAY read the Space's Users and their roles. On a Local or Standalone Space, only the Space Owner changes a role, and only the Space Owner transfers the Space. The Space Owner cannot be demoted.

The record holds at most one Space Owner. Where transfer is available, it makes its receiver the Space Owner and its caller an Admin in one Event, so no moment leaves two Owners or none.

## Signing in

A Local or Standalone Space offers the ways below. A Delegated Space offers none of them; its Users sign in at the deployment root.

| Way | When the Space offers it |
| --- | --- |
| Passkey | The Space answers on a domain over HTTPS, or on a Local Space's loopback address |
| Password | Every Space reached over the network |
| An external provider | An Admin has added one as a Plugin |
| An Authenticator code | The User has added an Authenticator |

A User MAY add a passkey to their account on a Space that offers one, and MAY name or rename their own passkey. The optional name is trimmed before storage. A nonempty name contains at most 64 Unicode characters and no control or bidirectional control characters.

An empty name is stored as no name and shown as the generic Passkey label. The passkey then signs the User in without the password. A password remains a way in wherever the Space offers one, so removing or losing every passkey leaves that sign-in as it was, with the code an Authenticator asks for.

Removing a passkey ends the sessions it signed in. If one is the current session, the current client is signed out immediately. A session the Space cannot attribute to a passkey, such as one a password made on the same device, stays until it is signed out or its lifetime runs out.

A signed-in client stays signed in until the User signs out, signs out everywhere, removes that client from the session list, or its lifetime runs out.

Removing the passkey it signed in with, or changing the password it signed in with, ends it too.

The lifetime ends a client that has not acted for thirty days, and one that signed in a hundred and eighty days ago or more whatever it did since. The Space refuses such a client before it acts again, and no longer lists it.

## Authenticator

This section applies to a Local or Standalone Space. A Delegated Space refuses Authenticator commands.

A User MAY add an Authenticator to their account. The Space shows the key once, as a QR code and as text, and one code turns the Authenticator on.

From then on a password signs the User in only with a code the app shows now, and the User removes the Authenticator with a code. A code passes once: the Space refuses it again within its thirty seconds, and refuses any code older than the last one it took.

A wrong code ends the sign-in attempt as a wrong password does. A challenge admits no one after five wrong codes, five minutes, or a password change, and the User starts again with the password.

The Space Owner or an Admin MAY remove another User's Authenticator without a code, so a User who lost the app signs in with the password alone and adds a new one. A User removes their own with a code. The Users list shows which Users added one.

On a Local or Standalone Space, a User sees the clients signed in as them: each client's kind, the name it gave itself, when it signed in, when it last acted, and which one is the current client. The list records no address. A removed client is signed out at once, and its open connection closes.

A Delegated Space shows no Session list and revokes no individual Session. Its sign-out ends the current root Session or every root Session of the Account.

Changing the password ends the account's other sessions and keeps the one that changed it.

## Inviting

This section applies to a Local or Standalone Space.

The Space Owner or an Admin makes an invitation link, which admits exactly one new User to the Space as a Member. The link also shows as a QR code, which admits the same one User.

An invitation expires after 7 days, and a used or revoked invitation admits no one. The Space shows the link once, in the answer that makes it, and stores only a hash of its secret; no stored answer, Event, or account holds the secret in plain text.

The Space lists the pending invitations with the time each expires, and an Admin revokes one there. A new link leaves every pending link in place: each admits one User on its own.

An Admin MAY give an invitation a label of at most 64 printable characters that names who it is for. The list shows the label, and the link carries nothing of it.

The invited User opens the link in an app or a browser, sets a display name and a password, and joins as a Member.

A join also gives the Member their first Bot when the Space can run one; [Bot](../bot/product.md#creating-a-bot) owns Neha and the Chat it brings.

Every Local or Standalone Space offers invitations. A Local Space's link works only from a device that can reach that machine.

A Delegated Space creates no Accounts and offers no invitation sign-in. Its Owner or Admin opens the deployment root's Your Spaces page to invite an Account.

## Devices

The CLI signing in shows a code.

On a Local or Standalone Space, the terminal runs `neha login --device-code`, prints the code and a link, and waits. The link opens the terminal sign-in page, which names the Account the terminal would become. A signed-in User allows the sign-in there, and the CLI then acts as that User.

The page names that terminal by the name it gave the Space when the Space knows it, and asks the User to match the code with the one it shows. The terminal prints that the code works once and lasts fifteen minutes.

Allowing lets the terminal act as the User until the User signs that Session out. A signed-out browser signs in first and returns to the page with its code intact.

A signed-in User can decline the sign-in from the same page. A declined code admits nothing, and the terminal learns the answer on its next poll and stops waiting.

The page also accepts a typed code, and `neha device approve <code>` allows one from another signed-in terminal.

A Delegated Space offers no terminal approval in Settings, and its terminal sign-in page says so.

On a Local or Standalone Space, the code admits one terminal token once, expires after fifteen minutes, and never returns the token itself. The Space keeps only the token's hash, and the terminal saves its session credential only after the Space accepts it for an authenticated command.

A Local Computer on the Space's own machine needs no code. A User starts the pairing there and confirms it. The Computer belongs to the User the ticket names: the Space Owner for a startup ticket, or the signed-in User who asked for one; [design](design.md#codes) covers the ticket.

A Local Computer on another machine prints a pairing code. A signed-in User enters that code in an app or a browser to approve the machine, and the Computer belongs to that User.

A Bot has no account.

The Space gives each of a Bot's Runs its own credential, which lets the Run act as the Bot in that Run's Chat for the User who asked. The credential stops working when the Run ends.

## What this does not do yet

- A Local Space does not yet remove a User or demote one as removal; a multi-Space deployment removes Members as [Space](../space/product.md#gaps) describes.
- Changing a forgotten password, or resetting another User's account.
- Recovering an account whose Authenticator is lost when no other Admin can reset it.
- A multi-Space deployment does not yet change an Account's email or password, or recover an Account.
