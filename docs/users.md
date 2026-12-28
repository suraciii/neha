# Share a Space with other people

A Space can serve one person or many people. This guide shows the three roles in a Space, how an Admin invites someone, how the Space Owner changes who administers it, how a Bot's owner shares a Bot, and how Users and Bots work together in a Group. It follows [Quick start](quickstart.md), so the Space, its Provider, and a Bot already exist.

## Roles

Every Space has one Space Owner, any number of Admins, and every other User is a Member. The Space Owner is an Admin too.

| Role | What the person can do |
| --- | --- |
| Space Owner | Everything an Admin does, plus make an Admin, change any other User's role, and transfer the Space. |
| Admin | Invite Users, connect Providers, install Plugins, change the Space's settings, and revoke Space invitations. |
| Member | Use the Space, read Settings, and own their Bots, Chats, and Computers. |

The first User of a Space becomes its Space Owner.

## See who is in the Space

In a shared Space, open Settings → **Members** to see each User's role. The pane starts with the Space's name, its Member count, and your role; the Space Owner renames the Space there inline. Owners and Admins see **Members & invitations** instead. A personal Local Space (one Member) hides **Members** and **Members & invitations**, and uses the same flat two-group Settings navigation as other deployments. The CLI equivalent is `neha user list`.

Owners and Admins can remove other people: the Owner removes an Admin or a Member, and an Admin removes a Member. A Member or Admin can leave the Space; the Space Owner cannot remove themselves or leave and transfers ownership instead. Before the final confirmation, the page reads what that person's departure will clean up: owned Bots (including how many are shared), other Members' Automations, shared Pages that move to read-only, private Pages that will be deleted, and Groups that need a new owner. If the impact cannot be read, only **Retry** and **Cancel** are offered, and the final confirmation stays closed. Removing or leaving ends access at once and cannot be undone; the person's Account and other Spaces are unaffected. If cleanup finishes in the background, the page says so and does not offer to remove that Member again. Leaving a subdomain Space returns to **Your Spaces** with the pending-cleanup notice; on a Local Deployment it returns to the sign-in page. Invitation actions appear only for an Owner or Admin once the Deployment's settings are known.

## Invite someone

An Admin opens **Members & invitations** and chooses **Invite member**. **Shareable link** makes a link anyone who has it can use. A Hosted Deployment that sends email or offers external sign-in also offers **By email** to invite the one Account you name, or **By username** when that Deployment does not require an email address; a Local Deployment, and a Hosted Deployment without email delivery or external sign-in, offers **Shareable link** only. Switching kind clears the fields that belong to the other kind.

**Shareable link** shows the link and its QR code, with the Space's name, the link's note or numbered name, its use count, and its expiry. The creation screen and its QR code are retired after **Done**, leaving the section, revoking the invitation, using up its uses, or another Admin invalidating it; the pending list never displays the link or QR code inline, while each pending link row offers a **Copy link** action to copy the URL again on demand. If copying fails on the creation screen, select the URL and copy it yourself. **Revoke link** is available on the current result and on the pending row; it stops the link from admitting anyone else.

Each link invitation defaults to one use, or an Admin can set a higher use limit (including unlimited until revoked or expired) to onboard a team with one link. Every invitation expires after seven days. Pending Space invitations stay until they reach their use limit, are revoked, or expire, so you can invite several people at once.

An optional note helps Admins tell invitations apart. It does not send the invitation or restrict who can use it. **Members & invitations** lists pending links with their use limits and expiry and, where the Deployment offers direct invitations, pending direct invitations with their recipient and status, followed by declined direct invitations. A declined invitation cannot be revoked. On a Hosted Deployment, an Operator switches Registration between **Invite only** and **Open registration** in the Console's **Administration** (**Account invitations** on a multi-Space Deployment, **Access** on a single-Space Deployment). The CLI equivalent is `neha operator admission --mode open|invite-only`.

A direct invitation admits exactly one existing Account and has no link or QR code; no email is sent, and its result confirms the recipient and status. To invite someone who does not have an Account on the Deployment yet, use **Shareable link** instead. A Hosted Deployment that sends email or offers external sign-in offers direct invitations and names the recipient by email (or username when email is not required). After signing in and verifying its email address, the invited Account sees the Space name, the inviter, the Member role, and the expiry in the Console's **Invitations** page (`/console/invitations`). In the Console, **Accept** joins the Space and opens it, and **Decline** removes the invitation from the received list; the CLI does the same with the commands below. When the Space already has a Member with the recipient's display name, accepting asks for another name for this Space; in the CLI, pass `--display-name <name>` to `neha invitation accept`. A declined direct invitation stays in **Members & invitations** as declined, and a pending one can be revoked there. If the recipient is already a Member, already has a pending invitation, the Space reached its pending-invitation limit, or the Deployment cannot offer direct invitations, the page says which refusal applies and keeps the form.

On a Hosted Deployment that sends email or offers external sign-in, the Console's **Invitations** page lists received invitations above the link form on a multi-Space Deployment, and lists received invitations only on a single-Space Deployment. The Console navigation and the Account menu in a Space show how many invitations are waiting. An Account whose email is not verified is asked to verify it in **Account & security** before any invitation appears; nothing is shown or accepted until then. A Hosted Deployment without email delivery or external sign-in offers link invitations only and shows no received-invitation inbox or verification prompt.

You can also create the Space invitation from the CLI, with an optional note, an optional landing target (`--board`, `--group`, or `--bot`), and, for a link, an optional `--max-uses` (`0` means unlimited):

```bash
neha invitation create --for "Alice"
neha invitation create --for "Engineering" --max-uses 20
neha invitation create --bot "$BOT_ID" --for "Alice"
neha invitation create --to alice@example.com --for "Alice"
```

`--to` takes an email address and is available only on a Hosted Deployment that sends email or offers external sign-in; a Local Deployment, or a Hosted Deployment without either, refuses it. A direct invitation admits one Account, so `--to` cannot be combined with `--max-uses`. A link command prints the link once, and in link mode its `--json` form includes the one-time link with the invitation metadata. List the invitations, including used, declined, expired, and revoked ones, with each invitation's kind and recipient, or revoke a pending one:

```bash
neha invitation list
neha invitation link <invitation-id>
neha invitation revoke <invitation-id>
```

A link invitation's link prints again with `invitation link` while it stays
pending; only its creator, a Space Owner, or an Admin may print it.

The invited Account on a Hosted Deployment lists and answers its received direct invitations from its own sign-in:

```bash
neha invitation received
neha invitation received --json
neha invitation accept <invitation-id>
neha invitation accept <invitation-id> --display-name "Another name"
neha invitation decline <invitation-id>
```

`received` lists the invitations addressed to the signed-in Account, and `--json` prints the same answer for scripts. `accept` joins the Space and selects it; `--display-name` supplies another name for that Space when its display name is already taken; `decline` removes the invitation. When the email is unverified, `received` asks for `neha account email verify` and prints no invitation. `accept` prints the Space and its public address rather than the one-time handoff URL; its `--json` answer carries only that public address.

The invited person opens the link in an app or a browser, chooses a username and password in a Local Deployment (or email, display name, and password in a Hosted Deployment), and joins as a Member. An existing Account signs in and accepts the invitation. On a multi-Space Hosted Deployment, a signed-in Account can also paste the link into the Console's **Invitations** page (`/console/invitations`); a single-Space Hosted Deployment has no link form there, and the link opens at the root origin. A used or revoked Space invitation admits no one.

Joining creates Neha, the new Member's built-in Primary Bot, on the Member's own Default Computer, whatever Providers or default Model the Space has. The browser opens Neha's Chat. [Let your Primary Bot manage your Space](#let-your-primary-bot-manage-your-space) covers it.

A Local Space's link works only from a device that can reach the machine that runs the Space.

## Make someone an Admin

Only the Space Owner changes a role, on Local, Standalone, and Hosted Spaces. In **Members & invitations**, open that User's actions, choose the new role and confirm the change. Or run:

```bash
neha user list
neha user role <name> admin
```

The same command with `member` makes that User a Member again. The command takes a display name or an identifier. The Space Owner cannot be demoted or removed.

## Transfer the Space

Only the Space Owner transfers the Space, including on a Hosted Space. The Space has one Space Owner at a time; the previous Owner becomes an Admin. In **Members & invitations**, expand **Transfer ownership** and choose the new Space Owner, or run:

```bash
neha user transfer <name>
# or, when the name is ambiguous:
neha user transfer --id <user-id>
```

The receiving User becomes the Space Owner, and the sending User becomes an Admin.

## Share a Bot

Open **Bot settings → Share** on a Bot you own. **Use together** lets other Members use the same Bot. **Send a copy** gives someone a file to create [a separate Bot](#send-a-copy). A personal Local Space goes straight to the copy. Your Primary Bot has no **Share** button.

Choose **Use together**. Select a Member's picture or use **Find** to search for a name, then confirm your selection. Picking every current Member by name does not include future Members. To include people who join later, choose **Find → Everyone in the Space** and confirm. To make the Bot private again, clear the selection and confirm. Closing without saving leaves access unchanged.

If the person is not in this Space yet, a Space Owner or Admin who owns the Bot can choose **Copy Space invitation link** inside **Use together** (or run `neha invitation create --bot "$BOT_ID"`). When the invited person joins the Space, they receive access to that Bot and land straight in their Chat with it.

If the Space refuses the change, the sheet keeps your selection for another try and shows who still has access, along with the reason when available. A private Bot reads **Only you** to its owner and **Only the owner** to a reader. If your Primary Bot still has an earlier share setting, choose **Make it private** in its settings.

Only the owner can change access. Other Users see **Who can use it** without editing controls. **Group response mode** on the settings home changes how the Bot replies in Groups and saves separately.

From the CLI, put the Bot's id from `neha bot list` in `BOT_ID` first:

```bash
neha bot share "$BOT_ID" --everyone
neha bot share "$BOT_ID" --user Grace --user Linus
```

Each User you allow gets a Chat of their own with the Bot. That Chat is private to them: you cannot read it, answer its approvals, or stop its runs. `neha bot list` prints each Bot's sharing and the Chat you have with it.

The owner stops sharing at any time. `neha bot unshare "$BOT_ID"` makes the Bot yours alone again, and `--user` takes one User out of the list. The Bot leaves that User's roster at once and they can no longer read the Chat; the record keeps it, and sharing with them again brings the same Chat back.

A Bot on a Local Computer or an SSH Computer is no exception: when you share one, the settings page says that an allowed User can make the Bot act on that computer and approves those actions themselves. On a Local Computer it also recommends a Hosted Computer for collaboration. A Bot on a Personal Model cannot be shared until you switch it to a Space or Deployment Model, and you can always return the range to only yourself. Saved memories stay private to the owner, but the Bot keeps using them when it replies to other people.

### Share a 24-hour temporary chat link

When an Admin enables **24-hour temporary Bot chat links** (`bot_temp_chat_link`) in **Settings → Preferences** on a Hosted Deployment with a public origin, a Bot's **Share → Use together** panel also offers **Create 24-hour temporary link**.

Anyone holding the link can open a text-only chat page with that Bot without signing in or joining your Space. Each Bot has at most one active link, which expires automatically after 24 hours (capped at 100 visitor messages and rate-limited per IP). Visitor messages stay only in their browser tab and are never stored in the Space; the Bot answers using only its name, description, instructions, and owner Guidelines—with no tools, Files, Computer access, web search, or Notes. Usage is billed to the Bot's owner under a Space or Deployment Model, and revoking the link, deleting the Bot, or switching it to a Personal Model ends access immediately.

From the CLI:

```bash
neha bot share-link create <bot>
neha bot share-link status <bot>
neha bot share-link revoke <bot> --yes
```

### Send a copy

Choose **Send a copy** to review the latest draft, or an immediate sanitized snapshot of the Bot's current instructions, Guidelines, Skills, and recommended Plugins when no draft exists yet. You can also ask the Bot to add setup notes and starter prompts before sharing. Check the contents before saving the `.neha-bot` file or publishing a link, and remove anything you don't want to share. The Space checks the edited copy again and blocks credentials it recognizes.

Send the file to the recipient. They open **New Bot → From template**, choose the file, review its contents and recommended Plugins, and create their own Bot. Importing runs no scripts and grants no access to your Chats, Computers, or credentials. Changing the original Bot or removing a Member's access does not change a copy they already have.

## Let your Primary Bot manage your Space

Every Member has one built-in Primary Bot, named `Neha` when they join the Space. The Space creates it whatever Providers or default Model it has, and it opens when you enter the Space. Your Primary Bot can help manage the Bots, Computers, Groups, and Boards you own, and the capability belongs to it alone: it never moves to another Bot, and sharing a Bot with another User never shares it.

Your Primary Bot stays with you while you are in the Space. You cannot delete it, switch it to another Bot, or share it one-to-one. It still joins Groups and Boards, and you customize it like any Bot you own: its name, picture, working instructions, Model, Home Computer, Memory, Skills, credentials, and Automations. `neha bot primary` prints which Bot is your Primary Bot, which is built in and cannot change.

The Primary Bot can list metadata and ask to create, update, or delete your Bots and Boards, to manage your Groups, to connect and grant your Computers, and to bind installed Plugins and Skills to your Bots. An Admin can install an uninstalled official built-in Plugin from the same request after one Approval card. Routine organization in an attended Chat you started may run without a card, including binding an installed scriptless and MCP-free Plugin or Skill to a new Bot; in a Group, on a Board, or in a Run you did not start, a write shows an Approval first. Deleting a Bot or Board, changing an existing Bot's instructions or Grants, adding or removing a person, installing an official Plugin, installing a remote MCP address, and changing an existing Bot's Plugins or Skills always ask once, and those answers never become lasting rules; a new Bot's first instructions and a Model or thinking change may run unasked in a clean attended Chat, and when they ask their answers never become lasting rules. A Plugin change that needs a card is never skipped by Auto review. The tools never read another User's Chat Messages or private Memory.

The Primary Bot can also install a remote MCP address for the Space when an Admin asks: one Approval card names the address, the target Bot, and whether sign-in is needed. The request accepts only a remote address, never a repository, package, or custom header, and the card can never become a lasting rule. In a one-to-one Chat, a Member can preview the address and add it personally when custom MCP URLs are enabled; another Bot can offer the same preview card. After sign-in in Plugins, the next message in the same Chat can use the new tools. [MCP servers](mcp.md#connect-a-server) covers the flow.

The Primary Bot can also connect a Local Computer from Chat: paste the eight-character Pairing code and it asks on a one-time card to claim the Computer and optionally name it. For an SSH Computer, the Bot opens a one-off secure form for the credential, then asks on a card that names the target and the host-key fingerprint before it creates the Computer. In a clean attended Chat you started, creating a Bot on, granting, or moving your own Bot to your own Computer that still asks before it runs needs no card. Targeting a Local Computer set to Run directly or removing a Bot's access to a Computer always asks once and never becomes a lasting rule; Auto review cannot silently allow it. In a Group, Board, unattended, or tainted Run, granting or moving a Bot always asks once, while creating a Bot follows the general routine and tainted approval rule. The credential stays sealed in Space SSH storage, and a one-off Vault entry is destroyed after the Computer is created or when the Run ends. On a personal Local Space, the Primary Bot keeps new Groups and Boards private and Bots-only, and says that inviting other people needs a self-hosted or Hosted Space. [Computers](computer.md#add-an-ssh-computer) covers both flows.

## Chat in a Group

A Group gives several Users and Bots one shared stream. Every member reads the same complete history and can use every Bot member. Each User's one-to-one Chats stay separate and private. In a personal Local Space, a Group holds Bots only: the Users, Everyone, and public controls are hidden.

Share each Bot with every User you add to the Group. The Group Owner manages User members, and a member can add a Bot when every User member can use it. A Group holds at most ten Bots.

In the browser, choose **New Group** below the Chats in the roster. From the CLI, after you put the Bot's id from `neha bot list` in `BOT_ID`:

```bash
neha group create "Project room" --user Grace --bot "$BOT_ID"
```

Every member sees an ordinary Group Approval, but only the Acting User can answer it. A Space management Approval is visible to the Group's readers, and only the Acting User or the Bot's owner can answer it. Removing a member stops that member's queued and working Runs in the Group and ends their waiting requests; other members' Runs continue.

A Page a Bot saves in a Group starts with Group access: every member of that Group can read it. The Page viewer offers Private, People, and Space, not Group, so changing the sharing of a Page authored in a Group moves it off Group access and the owner cannot choose or restore Group access from the client. [Pages](pages.md#share-a-page) covers sharing and the Group default.

[Chat in a Group](groups.md) covers member management, full history, `@Bot`, `@User`, `@all`, Replies, parallel Bots, and the Group limits.

## Account & security

An Account's sign-in settings—email, password, passkeys, external sign-in, Authenticator, Sessions, and device connections—live together in **Account & security**. On a Hosted Deployment, open your Account menu in any Space and choose **Account & security** (`/console/account`); Space Settings links there instead of repeating the forms. On a personal Local Space, open Settings → **Devices & security**: phone connection, terminal sign-in, and Sessions lead, and **Password & sign-in** holds passkeys, Authenticator, and the password. A multi-member Local Space keeps Settings → **Account & security**. The sections below call this place **Account & security**. A personal Local Space started in Neha Desktop has no password at first; the app signs itself in, and you set a password in **Password & sign-in** when you want another browser or the terminal to sign in with it.

## Signing in with a passkey

Where passkey sign-in is available, open **Account & security** → **Manage passkeys**, then choose **Add a passkey**. Let your fingerprint, face, or security key make one. The Space never receives the private key. A multi-member loopback-only Local Space hides these sign-in options until Remote Access is on; a personal Local Space keeps them in **Password & sign-in**.

To sign in, choose **Use a passkey** directly to pick a passkey stored on your device, or type your username or email first, then confirm with the same authenticator. **Account & security** lists your passkeys, and Remove ends one and the sessions it signed in.

A client that signed in with your password first is its own session, so removing the passkey leaves it signed in. Sign out everywhere ends it. If someone signed in with this passkey before your Space started recording which passkey each session used, removing it leaves that session signed in. Use Sign out everywhere to end it.

Your password still works if the passkey is lost. If the same device also held your Authenticator code, an Operator has to reset that, so keep the code somewhere else.

## Signing in with an external account

When the Operator configured a provider, the sign-in page offers one button per
provider. Choose yours and the provider proves who you are; you never type your
Neha password, and an Authenticator code is not asked for either.

To add another way in, open **Account & security** and find External
sign-in. Each configured provider has a row: Link starts the provider's round
trip, and Unlink ends one you no longer want. A provider you linked also signs
you in, so you can leave the password unused.

Neha refuses to remove your last way in. Link another provider, add a passkey,
or set a password first; the message names the methods your Deployment actually
offers.

From a terminal, `neha account identities list` prints what you linked, and
`neha account identities unlink <id>` ends one after you confirm it. Adding a
link needs a browser, because the provider has to ask you there.

## Sessions and passwords

Open **Account & security** → **Sessions**. The same device can have more than one session. The current session leads under **Current session** and shows its sign-in time; it has no row menu. **Other sessions** shows the total, lists three by default, and offers **Show more** for the rest. Each other row shows its last use; open its menu to see when it signed in or to sign it out. Identically named clients are numbered in sign-in order, and signing out a row ends only that session.

A client that goes thirty days without acting signs in again, and so does one that signed in a hundred and eighty days ago or more. Nothing else ends a session on its own.

**Sign out this client** ends only this session and leaves the others. When more than one other session is open, **Sign out other sessions** appears below the list; it keeps this one and ends all the others across your Spaces, after confirmation. On the root Console or a single-origin Deployment, **Sign out everywhere** sits beside it in the footer, asks for confirmation, and ends every session, including this one.

On a Space subdomain, the Account entry goes to the Account page on the deployment's root domain. The Sessions footer shows **Sign out everywhere in Account** instead of an inline confirmation. That button opens `/console/account` on the root domain. Before you confirm **Sign out everywhere** there, the current session stays signed in and the Space does not clear its offline shell cache.

On a personal Local Space in the desktop app, **Sign out this client** and **Sign out everywhere** wait until the Space confirms a password or passkey exists; until then a reminder names **Password & sign-in**, while ending other sessions stays available. If the session list cannot be read, the page says so and offers **Try again** instead of showing an empty list.

To change your password, open the password section, enter the current password and type the new one twice. The Control Plane signs your other clients out and keeps this one signed in. A passwordless Local account skips the current-password field.

From a terminal, `neha account session list` shows the same list, `neha account session revoke <session>` ends one, `neha logout` signs this client out, `neha logout --all` signs out everywhere, and `neha account password` changes the password without echoing it.

A terminal whose session ended says so and asks you to run `neha login`, instead of reporting the Space as unreachable. If a Local Account has no password, password sign-in is refused; run `neha login --device-code --url <origin>` and approve the code in a signed-in browser, or set a password in the desktop app under **Devices & security → Password & sign-in** first.

If nobody can sign in to reset a lost password or Authenticator, recover the Account on the machine that holds the deployment data. Stop the deployment first, then run one of these commands:

```bash
neha deployment reset-password --account <username-or-email> --data <data-directory>
neha deployment reset-authenticator --account <username-or-email> --data <data-directory>
```

`reset-password` reads the new password twice without echo. In a script, pass `--password-stdin` and write the password to standard input; the password is never accepted as a command-line argument. Leave out `--data` when `NEHA_HOME` names the data directory, and set `NEHA_DATABASE_URL` instead for a PostgreSQL deployment.

Both commands end every session, Space sign-in, and pending handoff of that Account in the same transaction. On SQLite they refuse to run while a Space of the deployment is open. On PostgreSQL they take effect after the service restarts or its active WebSocket sessions close. Start the deployment again after the command finishes, or wait for a running PostgreSQL service to close its sessions, and sign in with the new credential.

## Sign in with an Authenticator

An Authenticator is an app such as Google Authenticator that shows a six-digit code. Once you add one, signing in asks for a code after your password.

To add one, open **Account & security** and choose Add an Authenticator. Scan the QR code with the app, or type the key it shows into the app, then enter the code the app shows to confirm. The key appears only once.

Each code works once. The code that turned the Authenticator on is spent, so when you sign in right after, wait for the next code the app shows.

To remove yours, choose Remove in **Account & security** and enter a code. If another User loses their app, only an Operator can reset it: on a Hosted Deployment, open the Console's **Administration** → Accounts (`/console/admin`) and choose Reset Authenticator, or run `neha operator account reset-authenticator <account>`. That User then signs in with the password alone and adds a new Authenticator. Changing your password also ends any sign-in that was waiting for a code.

From a terminal, `neha account authenticator setup` prints the key, `neha account authenticator confirm <code>` turns it on, and `neha account authenticator remove <code>` removes it. An Operator runs `neha operator account reset-authenticator <account>` for another User. `neha login --name` asks for the code when the Account has one.

## Move or export a Space

A Space can be exported from a Local deployment and imported as a new Space on
another deployment. On the desktop app, open Local Settings → **Devices &
security** (or **Account & security** when the Local Space has other Members)
and choose **Export local data**; the archive is saved where you choose. From
the CLI, run `neha space export --to <archive.tar.gz>` against a running Space,
or stop a Local Space and run `neha space export --offline --to <archive.tar.gz>`
(see [Host many Spaces on one deployment](multi-space.md#exporting-and-importing-a-space)).
An Operator imports the archive with
`neha operator space import <archive.tar.gz> --owner <account>`.

The archive preserves Messages, Files, Pages, Boards, Memory, and installed
Plugins. It does not carry Provider keys, Vault values, MCP or SSH credentials,
Sessions, or password hashes; sign-in credentials and secrets are entered again
on the target deployment. Imported Automations start paused, historical
members stay read-only authors, and Computers are rebound to the target
deployment's default Computer.

## Limits

- Choosing Group access for a Page in the viewer or the CLI. A Page created in a Group starts with Group access; [Pages](pages.md#share-a-page) covers the three choices the viewer offers.
- Deleting the default Space of a single-Space Deployment. A multi-Space Deployment deletes an owned Space from the Console's **Your Spaces** (`/console/spaces`); [Host many Spaces on one deployment](multi-space.md#deleting-a-space) covers it.
