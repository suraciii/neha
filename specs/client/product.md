# Client

## Authority

Owned by client. Every client reaches a Space through the command surface that [Space](../space/design.md#the-command-surface) owns. Identity owns the Host Session, and messaging owns the Record a Chat shows.

The **browser client** is the Space-served client a User reaches over HTTP and one WebSocket. It joins a Space, signs in, and carries Chats, Groups, and Boards.

## Laws

1. The Space serves the browser client from its own origin.
2. The browser client keeps every Session token only in an HttpOnly cookie.
3. The browser client never puts the token in JavaScript state, local storage, or a URL.
4. The browser client shows only the Chats, Groups, Boards, and Bots the signed-in User can read.
5. A browser client reaches one Space at a time; a multi-Space Deployment also serves its Control Plane and Your Spaces at the root origin.

## Joining

A single-Space Deployment opens one-step setup on first use. Setup creates the first Account and the default Space together, then opens Provider setup and Chat.

A Space invitation carries its secret in its fragment, so the initial request never sends it to the server. The client sends the secret only in the join request, and a used Space invitation is not usable again.

The Space invitation view asks a new Local User for a username and password. It asks a new Hosted User for email, a display name, and a password, with email verification when delivery is configured.

An existing Account signs in with its identifier and password or another offered method. A successful sign-in sets the Host Session cookie and opens the client.

A client without a valid Host Session shows the sign-in view. A client with one opens the Chats view. A Space invitation view opens whether or not the client is signed in, so an existing Account can accept it.

On a viewport 900 CSS pixels or narrower, the sign-in view is the reference's centred composition: the mark and one tagline over the white ground, then the form's one ink action.

Bot pictures float above the mark and below the form as decoration hidden from assistive technology, and reduced motion stops them. A viewport too short to hold them drops the pictures, so the form keeps its room. The join and missing-invitation views keep their words and states.

## Browser connect

`/connect` is a signed-out page on the Space, like `/device`: one centered column without the workspace shell. It reads nothing from the workspace and appears before it loads, and a browser with a valid Host Session goes to `/` instead.

The page shows one Connect action, then the eight-character code and a countdown. It polls while it waits, offers Retry when the request ends, and offers the `/login` path when the User wants a password instead.

An approved phone finishes signed in on the Space. The client then offers a dismissible **Add to Home Screen** hint for full-screen use and notifications, including the iOS Share path, unless the page already runs as an installed app or notifications are granted.

A page that cannot reach its Local Space shows the offline-or-asleep state that [the installed client](#the-installed-client) states.

## The deployment entry

The Space entry point serves the browser client. In a SingleOrigin Deployment, the same origin serves the Control Plane's setup, sign-in, invitation, device approval, and Account views, and a Hosted SingleOrigin Deployment also serves `/admin` for its Operator.

A multi-Space Deployment serves its root domain for sign-in, the **Your Spaces** view, Account security, and Operator controls, sharing authentication and Account security components with the Space entry point. In **Your Spaces**, an Account lists the Spaces it belongs to and creates, renames, opens, joins, or manages them.

Every signed-in Account sees **Join a Space** in the Your Spaces header. Opening it reveals an inline field for a Space (`/space-invite#<token>`) or Account (`/invite#<token>`) invitation link, accepting the relative path alone. It opens automatically when the Account has no Spaces and no create quota.

An accepted link opens its invitation view in place, without reloading. Any other address shows one line saying where an invitation comes from and stays on the view.

**Make a Space** appears in the Your Spaces header while the Account's quota has room. It opens automatically when the Account has no Spaces, and otherwise stays collapsed until requested so the Space list leads.

An Account with no quota or a full quota reads one quiet line instead of a form that would be refused. Both point to **Join a Space** or deleting a Space.

Your Spaces lists only opening, renaming, deleting, and leaving Spaces. Members and Invitations live in each Space's Settings for every Deployment.

Each multi-Space Deployment Space opens at `<address>.<domain>`, so the browser treats it as its own origin. Opening it hands the browser a one-time code at that address; `/__auth` exchanges the code for a Space credential and opens the Space.

A SingleOrigin Deployment shares one Host Session cookie between `/api/host/*` and the default Space. Its browser makes no `/__auth` handoff and shows no Your Spaces view.

Inside a Space on a browser, installed window, or Android app, the roster's Space chip names the Space from the deployment directory. Until that name arrives, or when the directory cannot answer, it names the Space by its host.

In a multi-Space Deployment, the chip opens **Your Spaces**, **Join a Space**, **Space settings**, and (for Operators) **Admin Console**. A pasted link follows the same rule as Your Spaces, and the client reads no other Space's name or list.

The window title names the Space: `{name} — Neha`, and `({n}) {name} — Neha` while n Bots wait on the User. A Local Space keeps its host as the name.

A Subdomain Space with no Session sends the browser to the root `/login`, naming that Space. After sign-in, the root returns the browser to that Space without another choice. A failed return shows an error and stops.

An Operator sees an **Admin** link in the Your Spaces header leading to `/admin`. There the Invitations tab manages registration admission and Account invitations with a Space quota, shows each Account invitation's state, and revokes a pending one. An Account opens `/invite#<token>` to create an Account with that quota or accept it as the signed-in Account.

When the Deployment sends email, the invitation view asks for a six-digit code before creating the Account. A signed-in Account whose email is unverified sees a prompt to verify it before password reset.

A password-reset view sends a code to the email and sets a new password with it. A Deployment without email delivery says so instead of pretending to send a message.

The Account invitation view shows the quota change before accepting and says when no change is needed.

A Member sees **Leave Space** on a joined Space. A confirmation says access ends at once, personal Space resources are cleaned up, shared Pages move to the Space Owner without changing their audience, and a new Space invitation is needed to return.

A `503 cleanup_pending` answer still means the leave succeeded: the client shows “你已离开，清理将在后台完成” and does not restore the row.

A Space Owner MAY remove a non-Owner Member from Settings → Members after a confirmation that says access ends at once, personal Space resources are cleaned up, and their Account and other Spaces are unchanged. An Admin MAY remove a Member. Unfinished cleanup still succeeds with a background-cleanup notice.

In a multi-Space Deployment, a Space Owner can delete a Space from Your Spaces after typing its name. The confirmation says service stops at once, the quota is released, data stays seven days, and an Operator MAY restore it or release its sealed address.

The `/admin` Spaces view lists active, disabled, and deleted Spaces with their deletion time. A deleted Space offers Restore (noting old Sessions, Space invitations, handoffs, Local Computer pairings, and Worker tokens end) and Release address after confirmation.

An Operator opens `/admin` for server administration. Multi-Space `/admin` provides Invitations, Accounts, Spaces, Models, Credits, and System; Hosted SingleOrigin `/admin` provides Accounts, Access, and System (including Hosted Compute when Workers are enabled). Local Deployments expose no `/admin`.

The Accounts and Spaces views show metadata only and MAY disable or resume an Account or Space after confirmation. An Operator's own row and another Operator's row offer no disable action. The System view shows a read-only server configuration snapshot and a mail delivery test form.

The `/admin` Models view manages Deployment Providers, published Models, authoritative prices, the Deployment default Model, and the global hosted-Model pause switch. A custom Provider connection previews the endpoint's Models and offers a searchable selection; manual Model IDs remain as a fallback.

The hosted Model editor edits specs, image and tool capabilities, and pricing on one screen. An unchanged price schedule is omitted, so hidden tier and reasoning rates survive a spec edit. The Credits view shows actual spend split into Models and Computers, total committed remaining balance, and per-Space credit grants, revocations, suspensions, and one-time initial credit policy.

Its Deployment Usage area reports a selected period (`today`, `7d`, `month`, `30d`, `all`) split into Models and Computers, and one `All | Models | Computers` filter narrows it. A day's total adds Model and Compute cost.

A Hosted Compute card at the top of Credits sets the hourly rate and the pause switch, with the confirmation stating that a paused Computer stops within 60 seconds and keeps its Workspace.

## The desktop entry

The desktop shell uses the same browser client and the same Space sign-in. It
adds the choice of Space.

With no saved Spaces, the desktop launcher MUST show **Welcome to Neha**. The welcome page MUST omit file access instructions.

- **Start on this computer** MUST start the Local Space and open setup or sign-in.
- **Connect to Neha remotely** MUST show and focus the **Invitation link or Space address** field. **Connect** MUST open the link or address as **Add a Space** does.
- From the address form, **Back** or Escape MUST return to the welcome page.

The Space chip opens **Spaces**, which shows the Spaces saved on this computer, each row's label and host, and how many of its Bots wait on the User or that the Space is offline.

When both kinds are present, the list separates **On this computer** from **Hosted Spaces**; a list with only one kind shows no heading.

Opening the list asks each deployment root this app recorded for the active
Spaces it can open, and adds the missing ones under **Hosted Spaces**.
A Space the catalog added and no longer lists stops being listed; one the User
added by address stays.

**Sync deployments** asks each recorded deployment root again and reports
whether the Space list changed.

A Space the User removed here stays hidden from that sync until the User adds it
again with **Add a Space**.

A root that cannot be reached or has no session leaves the saved list unchanged.
Rows keep the order the User first added them; a newly synced Space appends.

In a multi-Space Deployment, the desktop shell opens the root in its own view. That view shares the root Host Session and creates no saved Space entry. One root sign-in covers every Space from that Deployment; a SingleOrigin Deployment needs no root view.

Returning from the root to a Space refreshes the Account catalog and both Space
lists. The root visit does not replace the last Space.

| Item | Where it appears | What it does |
| --- | --- | --- |
| A Space's row | **Your Spaces** and **Spaces** in a multi-Space Deployment | Opens that Space; **Spaces** marks the Space on screen |
| **Sync deployments** | **Spaces** | Asks every saved deployment root again and reports whether the Space list changed |
| **Rename** | **Spaces** | Sets the label this computer uses for that Space |
| **Remove** | **Spaces** | Asks first; the confirmation says **Remove from this app**, that it stops this Space's Local Computer and forgets its local pairing, that it clears this computer's saved credential and Space cookies, and that it does not leave or delete the Space |
| **Add a Space** | **Your Spaces** and **Spaces** in a multi-Space Deployment | Takes an `https://` address or a Space invitation link and opens its sign-in or invitation view. A root invitation opens in **Your Spaces** and follows its handoff in the root view |
| **This computer** | **Spaces**, while this computer has no Local Space | Starts a Local Deployment and opens setup or sign-in |

A loopback `http://` address is accepted for development.

The shell never creates the Space Owner or signs in for the User.

With saved Spaces, the app reopens the Space it showed last. The desktop app
shows one Space at a time. Switching back to a Space keeps its session, so it
returns without a new sign-in.

The Space chip names the Space by its label and shows how many Bots wait in the
other Spaces; choosing it opens **Spaces**.

A synced Space shows its Account name; one reached over an address without a
catalog entry shows its host. Renaming in **Spaces** sets this computer's label,
and clearing it falls back to the Account name, then the host. The label belongs
to this computer and never changes the Space's record.

The Local Space's label is fixed at **This computer**. Its row offers neither
Rename nor Remove.

Removing forgets the saved Space entry and clears the Space cookies it can see. In a multi-Space Deployment it keeps the root Host Session that other saved Spaces share, and it never leaves or deletes the Space.

Remove is not Leave Space and not Delete Space.

The desktop shell permits only the Space's own views, the canonical loopback hostname of a Local Space, and a Subdomain Deployment's `/login?space=…` route. A root view permits only its own origin and a same-deployment `/__auth?code=…` handoff.

The window title names the Space's label: `{label} — Neha`. While n Bots in the
Space wait on the User, the title is `({n}) {label} — Neha`. A Hosted Space in a
browser, an installed window, or the Android app uses the deployment
directory's name in place of the desktop label, and its host until the
directory answers.

A Space that cannot be reached keeps every other Space usable.

Opening a Hosted Space starts no Local Space and no Local Computer daemon by
itself.

A machine MAY serve several Spaces as a Local Computer at the same time. Each
paired Space has its own Local Computer credential, daemon, and Workspace.
Starting or stopping one MUST NOT change another.

A Hosted Space pairs this machine through **Connect this computer** in
Settings → Personal → Personal Computers or the native **Local Computer** menu.
The desktop shell asks the User in an operating-system dialog that names the
Space's origin and the Workspace path before any request leaves the machine.

Only that main-process confirmation pairs this machine; a Space page MUST NOT
pair it silently. The signed-in Space approves the one-use code the shell
receives.

The shell reports a Local Computer connected only after the pairing table, the
saved Space's Local Computer flag, and the daemon all succeed. A failed
transaction MUST roll the new pairing back and leave a retryable state.

Starting the bundled Local Space enables this computer's fenced Local Computer
by default. Its daemon starts only after the Local Space has a signed-in session.
Chat remains usable when it cannot start.

The launcher hides Remote Access until a Local Space exists, unless the User
opens it from the **Remote Access** menu.

Once Spaces are saved, the launcher shows the Space list and an inline **Add a
Space** form. When a Local Space is saved, one quiet row opens the dedicated
**Remote access** view.

A Hosted Space's Workspace is `<userData>/workspaces/<slug>`; the Local Space
keeps `<userData>/workspace`. The roots are siblings, never nested, and no two
Spaces share or contain one another's Workspace.

The native **Local Computer** menu names the active Space's **Offline**,
**Online**, **Being watched remotely**, or **Controlled remotely** state and
offers **Connect this computer…**, **Start for <Space>**, or **Stop for
<Space>**.

With more than one Space running it also shows each Space's Stop action and
**Stop All Local Computers**. The macOS menu bar status item shows the highest
state in the order **Controlled remotely**, **Being watched remotely**,
**Online (N Spaces)**, **Offline**, with the same Stop actions. A live
controller takes precedence over watchers.

**Stop for <Space>** MUST end that daemon and disconnect its viewers and
controller. **Stop All Local Computers** MUST end every daemon.

Switching Spaces or finishing a driver installation MUST NOT restart a stopped
daemon during that app session. The menu opens no floating window and adds no
screen border or privacy black screen.

Removing a Space stops that Space's Local Computer and forgets only that
Space's local pairing. An update install stops every Local Computer before it
restarts.

On macOS and Windows a Local Space starts no Hosted Computer in its own process;
this computer's fenced Local Computer is what lets the Space's Bots run commands
and use files.

The desktop app does not bundle or start a Docker Supervisor. Users who want
isolated, worker-backed Hosted Computers deploy a Hosted Space (for example with
Docker Compose or Kubernetes) and connect to it from the desktop app.

### macOS window and menu bar

The macOS app runs on macOS 13 or later.

On macOS the menu bar holds one **Neha** menu, then **Spaces**, **Local Computer**, **Edit**, and **Window**. The **Neha** menu holds the standard application commands, **Quit when window closes**, and **Open Logs Folder**.

Closing the window MUST hide it and keep the Local Space and Local Computer running. The Dock icon and the menu bar status item MUST show the window again.

**Quit when window closes** MUST quit the app when the User closes the window. The choice is off by default and persists across launches.

The menu bar status item MUST show the Local Computer state, offer **Open Neha** and **Quit Neha**, and show Local Computer stop actions whenever a Local Computer is active. **Quit Neha** and `Cmd+Q` MUST stop the Local Space and Local Computer before the app exits.

While a paired Space runs an Action on this Local Computer, the status item MUST say that the computer is in use and name that Space. Its Stop action MUST stay available.

The menu bar also holds one **Remote Access** menu. It MUST show `Remote Access: Off` with **Remote Access Settings…** while off, and `Remote Access: On (127.0.0.1:<port>)` with **Connect Phone…** (when a Local Space is saved), **Remote Access Settings…**, and **Turn Off Remote Access** while on.

### Windows tray

The Windows app keeps a tray icon while it runs. Closing the window MUST hide it and keep the Local Space and Local Computer running; the tray icon MUST show the window again.

The tray menu MUST offer **Open Neha**, the Local Computer state with stop actions while active, a **Remote Access** submenu when a Local Space exists or Remote Access is on, and **Quit Neha**. **Quit Neha** MUST stop the Local Space and Local Computer before the app exits.

The native menus, tray menu, and tray tooltip MUST follow the User's chosen interface language, falling back to the operating system language when none has been saved.

The shell archives data from an older desktop alpha whose Admin was created
automatically with an unknown generated password; it never silently signs that
account in.

### Desktop shell update controls

The native **Neha** menu shows the installed version and **Check for updates**. While a verified update is ready and not dismissed, a top-level **Update available** menu offers **Restart to update**, **Release notes**, and **Not now**.

When a Beta is offered, the same menu offers **Download Update to vX**, **Release notes**, and **Not now**; a manual check says the Beta is available before it downloads.

**Not now** hides that version's reminder until a newer version appears. Only **Spaces** and the launcher's saved Space list show the update footer with the installed version and **Check for updates**.

The footer shows download progress or offers **Download vX** with **Release notes** when a Beta is available, and **Restart to update** with **Release notes** when an update is ready. A remote Space page and a Deployment Root receive no shell update control.

The footer also has a **Receive Beta previews** switch. A Beta package starts with it on and a Stable package starts with it off; turning it off never downgrades the app and returns it to the Stable track with the next Stable release.

## Remote access

The desktop app's trusted windows configure Remote access for the one Local Space. A Space page neither reads nor changes these settings.

Remote access is off by default. Turning it on needs a canonical external HTTPS origin that names no loopback host, and a loopback port from 1024 to 65535.

The settings window tests the external origin and reports the round-trip time. A failure names its cause: an invalid address, an invalid certificate, a proxy that did not pass the original `Host`, a timeout, or an address that does not answer.

A start that cannot bind the chosen port says the port is in use and asks for another. The app MUST NOT fall back to a random port.

While Remote access is on, the menu shows the state and offers **Connect Phone…** (when a Local Space is saved), **Remote Access Settings…**, and **Turn Off Remote Access**. Connect Phone opens the Local Space's Account settings and its QR dialog. The app keeps the computer from suspending while the User leaves that choice on.

## The Android entry

The Android app is a shell around the browser client. It loads the Space's own
origin in the system WebView.

The views, the Session, and the Record are therefore the Space's; the shell
keeps no copy of them.

The Space's view has no native interface. Only the app's own chooser and retry
views get the shell's native plugin; a provider sign-in window shares the cookie
jar but gets no native interface.

On first launch the app asks for a Space address. It takes an `https://`
address or a Space invitation link, and it opens that route so the Space's own join
or sign-in view receives the Space invitation secret.

The chooser also offers **Scan QR code** beside the address field. Tapping it asks for the camera and opens a full-screen scanner for a QR code.

A scanned Space address, invitation, or connect link opens exactly as a typed one would, including its path and query. Refusing the camera leaves typed entry unchanged.

A loopback `http://` address is accepted for development. The app remembers up
to 20 Spaces in the order they were added, one entry per hostname because the
WebView's cookies are shared across ports and schemes. The same origin activates
its saved entry; a different origin on a saved hostname is refused rather than
silently replacing it.

Switch and Remove accept only the exact saved origin. A later launch opens the
Space it opened last.

The app shows one Space at a time. On the Space's first page, the system Back
action opens the Spaces list; Back there leaves the app. The list marks the
active Space and offers Switch, Remove, and Add another.

Back closes an open Add another form or Remove confirmation before it leaves
the app.

A switched Space keeps the WebView's cookie Session. Remove forgets the local entry and clears the Space cookies it can see; it does not end the shared Host Session or leave or delete the Space.

Remove does not promise to clear cookies on other paths, such as an MCP sign-in
nonce, and it never leaves or deletes the Space.

Removing the active Space returns to the Spaces list. An open Chat or surface
still closes before the Spaces list opens.

A link outside the Space opens in the system browser. A File a Message carries
downloads through Android's Downloads. A Space that cannot be reached shows a
retry screen and keeps no offline record.

A provider sign-in the Space starts opens in an app window and returns to the
Space; it uses the Space's session, and the app closes the window when the
Space answers the callback.

The system WebView has no Web Push, so the Android app does not receive
notifications. Settings → Notifications states that this client cannot receive
them. The installed browser client still does.

### Android shell update controls

A compatible shell update appears as one native line above the Space WebView. It names `Neha vX.Y.Z`, includes the download size, and offers **Update** and **Not now**; it never covers the Space's controls.

**Not now** hides that version's banner; a newer version shows it again. The Spaces chooser has one quiet footer with the installed version and **Check for updates**. When an update is available, it offers **Update to vX.Y.Z**; a verified cached APK offers **Install vX.Y.Z**.

The chooser footer also offers **Receive Beta previews**. A Beta package starts with it on, a Stable package starts with it off, and turning it off keeps the installed app until the next Stable release.

Both entry points open the same native update dialog for download progress, install permission, and failures. The dialog offers **Cancel** during download and **Retry** after a failure; the system owns the final installation confirmation.

The Space page and provider sign-in window receive no native update controls.

## The shell

The client has one roster and one main area.

The avatar at the top left of the roster opens the account menu, and the plus at the top right opens the **New** menu. In the desktop app the Space chip shares this row.

The search field sits directly below the header. The list scrolls between the field and the roster's foot and shows the Bots the User owns or can use in record order.

The New menu offers **New Bot**, **New Board**, and **New Group**. A Space with no Provider, or with no default Model, offers no New Bot item, so the menu lists New Board and New Group. Escape closes the menu and returns the focus to the plus.

| Row | What it opens |
| --- | --- |
| A Bot | The Bot's Chat |
| Active Boards | Each readable active Board, with an Archived toggle when archived Boards exist |
| All Tasks | Every readable Task across the Space's active Boards |
| Automations | Every Automation the User MAY manage, grouped by Bot |
| Plugins | The unified Plugins view, with Discover selected by default |
| The account menu | The User's name and role, Settings, and Sign out |

The account menu signs this client out. Settings opens the Space's settings in a [dialog](#settings) that covers the client; its Close control and Escape leave it. The menu is a quiet popover over the roster: the User's name and role, then Settings and Sign out as quiet rows.

Selecting a Bot opens the User's Chat with it, and the main area shows the selected Chat. A Bot the User has no Chat with yet offers `Start a Chat`, and selecting it opens that Chat.

The Chat header names the Bot and shows its picture. Selecting the name or the picture opens that Bot's [details panel](#bots) in the main area, and Back returns to the Chat.

On a viewport 900 CSS pixels or narrower, the client shows the roster until a User opens a Chat or a surface, then shows that surface alone with a Back action. The Settings dialog is a full-screen sheet there.

On that viewport the Chat floats its controls over the white ground: a Back circle, the Bot's name pill, and its state controls. At a 560px viewport and narrower the composer is one pill with the `+` inside and the ink send circle at its end. The 561–900px band keeps the `+` circle beside the field.

The roster is the phone's home surface: a white ground, one search pill, and taller rows.

When the User has no Bots, the roster shows its empty state. When the roster lists a Bot and none of its Chats is open, the main area asks the User to select one.

## Groups

The roster lists private Groups the User can read and every public Group below their Chats. A Group row shows its name, member pictures, latest Message, and the User's state for that Group.

The New menu's **New Group** opens a sheet that asks for a name, User and Bot members, and whether the Group is public. The member picker offers Users of the Space and Bots the caller can add. The Group opens after it is created.

A Group header names the Group and shows its view switch, member pictures, and state. Selecting the members control opens a sheet with User and Bot Grants, the `Everyone` role, and each Bot's subscription. The Group Owner and Users with `Manage` change Grants; a Bot's owner can remove its Bot.

A Group has three views: `Stream`, `Threads`, and `Canvas`. The client remembers the selected view for each Group in this browser. The default is `Stream`, and the choice creates no Record.

In `Stream`, the composer starts a new Thread and its placeholder says `Start a new thread…`. Each Root card shows the latest Reply preview and a reply count such as `N replies`.

On a viewport 1280 CSS pixels or wider, sending a top-level Message opens that Thread in the right panel and moves focus there. On a viewport 900 CSS pixels or narrower, a Thread opens as a single pushed surface with Back.

`Threads` lists active Threads by latest activity and offers a new-Thread composer. Every view opens the same `ThreadView`, where a User with `Post` or `Manage` MAY promote a Thread Root onto a Board.

`Canvas` shows the Group's shared Markdown document with its revision and last writer. Users with `Post` or `Manage`, and the Group's Bots, edit it; every reader reads it.

On a viewport 1280 CSS pixels or wider the Canvas opens in the right panel beside the selected `Stream` or `Threads` view. On a narrower viewport it is one pushed surface with Back.

While the Canvas is open, the composer stays available beside `Stream` and `Threads`; the narrow pushed Canvas shows none.

A save uses the revision the reader saw. A conflict says the Canvas changed and offers a reload; the client never overwrites the newer text silently.

The Group composer uses the Chat's pill and can attach a File. Its mention picker selects Users, Bots, or every explicitly added Bot and sends resolved principal ids. In a public Group, the User picker can name any User of the Space.

Replying to a Bot's Message addresses that Bot when the composer has no explicit mention. A Handoff Message names the source Bot, the target Bot, and its place in the chain.

The Group header offers Mute for every Group. A private Group also offers Leave for a non-owner and Delete for the Group Owner. Leave and Delete ask for confirmation; deleting removes the Group from every reader's surface.

The Bot owner can delete a Bot from its row's menu or from the bottom of Info, and each asks for confirmation first.

The confirmation names the Bot and states what deletion removes: its private Chats, Pages, memory, and Automations. It adds what applies: the other Users who lose the Bot, the requests that stop, the files that stay on its Computer, and whether another Bot becomes the Primary Bot.

Cancel takes the focus. [Bot](../bot/product.md#deleting-a-bot) owns what deletion does.

The Bot and its Chats leave the client. Group and Board Messages from that Bot keep their place with a deleted-name marker.

On a wide viewport the client then opens the Primary Bot's Chat. On a phone it returns to the list. A deletion another client made only cleans up and never moves the reader from a newer view.

A Group Message names its author. A Bot's picture and name resolve from that Message's author, not from one Group Bot.

The Group header shows the same state marks as a Chat. Waiting for you appears only for the User whose request waits; other readers see whom the Group waits for.

Every Group reader sees the standard Approval Card and its action details. Users with `Post` or `Manage` receive Allow once and Deny; Read-only Users receive no answer controls.

Every Group reader sees the standard Question Card and whom it waits for. Users with `Post` or `Manage` receive answer and Skip controls; Read-only Users receive none.

## Boards

The roster lists the User's active readable Boards and offers **All Tasks** across active Boards. A User opens a new Board solo or shared from the New menu or through a Bot with Space management, without creating a Group first.

A Board opens on its `Tasks` view and offers `Canvas` and `Outputs` beside it. Selecting a Task opens its `ThreadView`, and client-side tag or assignee filters narrow the view without changing the Board.

A Board Owner or a User with Board `Manage` shares the Board, changes its claimants, or archives and restores it. Archived Boards leave the active roster and remain readable from the Archived filter and Search.

## Automations

The roster offers **Automations**: one surface listing every Automation the signed-in User can read across the Bots they can use, grouped by Bot. Each row names the Automation, its schedule or Watcher in words, its next run, and its state.

Only its creator and the Bot's owner MAY change it: Pause or Resume and Run now act in place for them, while another reader sees a read-only row without those controls. Open Bot opens that Bot's Chat, where its details panel holds the Automation's full controls and Firing history.

The view follows the record: a paused Automation, a one-time Automation that has run, and a Space whose Automations are paused each say so.

[Bot](../bot/product.md#automations) owns what an Automation is and who MAY change one.

## The installed client

The browser client installs from its Space's public origin as a web app. An installed client opens in its own window and keeps the same views, Record, and Session as the browser.

An installed client respects the device's safe areas and keeps the composer above the on-screen keyboard. On a phone, the system Back action closes an open viewer or sheet before it closes an open Chat and leaves the client.

An installed client keeps its shell when the Space cannot be reached and offers to retry. A Local Space that cannot be reached says the computer might be offline or asleep rather than a network fault. The shell holds no copy of the record.

An installed browser client can receive a system notification when a Bot finishes or fails a run or waits on a request Card; [Notification](../messaging/notification/product.md#what-starts-a-notification) lists those requests. Notifications are off until the User enables them on that device. On iPhone and iPad, Web Push requires the installed Home Screen app; the client shows that prerequisite.

A Notification names what happened and who caused it, carries no work content, and opens its Chat, Group Thread, or Board Thread at the reply Message or request Card. Bot work names the Bot; `@` addressing names the sender.

A User can mute Notifications within one scope.

| Scope | Where the User changes it |
| --- | --- |
| One Bot | The Bot's details panel and roster row menu |
| One Group | The Group header |
| One Board | The Board header |
| The whole Space | [Settings → Personal → Notifications](#notifications) |

Each mute belongs to the signed-in User, applies to all that User's devices, and changes no unread or waiting state. Unmuting restores later delivery for that scope. The User can also turn notifications on or off for this device in [Settings → Personal → Notifications](#notifications).

While the User actively uses a desktop client, the client renews an [Active lease](../messaging/notification/product.md#desktop-activity) for the open Chat, Group, or Board. It reports only that Chat, Group, or Board, never Message or work content.

The client stops reporting when its window is no longer visible and focused, the User has not interacted recently, or the client disconnects. The lease then expires.

The Space decides whether the lease suppresses a push. [Notification](../messaging/notification/product.md#desktop-activity) owns the suppression rules and the lease's boundaries.

A new build of the client takes effect the next time the client opens. A page still on an older build that the Space still accepts keeps working silently; it never reloads for the build change.

## First run

A single-Space Deployment's setup creates the first Account and default Space in one step and opens first run. A multi-Space Deployment's Operator creates a Space from Your Spaces before its Owner opens first run.

A new Space has no Provider and no default Model. When First Bot is on, the Space offers Neha as the User's Primary Bot on join or first connection.

The client opens Neha's real Chat directly and runs Provider onboarding inline while the real composer stays locked in place. On a phone with no restored history, first entry opens Neha's Chat the same way.

When First Bot is off or the User deleted Neha leaving no Chats or Groups, the main area falls back to standalone Provider setup. Setup is the Provider step alone and never asks the User to name the first Bot.

A Space with a default Model is not first run, even when it has no Chat yet: the client shows the roster and the no-selection state, not setup.

A User who joins a Space receives Neha when First Bot is on, and the client opens its Chat directly.

When First Bot is off or no Bot appears, the User can create a Bot from the roster once a default Model exists; the client never returns to setup for a missing Bot.

The client shows setup or in-chat model onboarding only after it read the workspace's Providers, Models, Bots, Chats, Groups, and Users successfully. A failed read is a read failure with Retry; it never looks like a new Space.

The Bot list says the read failed rather than that the Space has no Bots. A failed reread keeps the last successful lists and offers Retry where the User is.

The shell remains during first run. On a viewport 900 CSS pixels or narrower, Neha's Chat (or the fallback Provider setup when no Chat exists) fills the main area, and Back returns to the roster.

An Admin connects a Provider through the same catalog/custom card as [Settings → Space → Models](#models). Connecting inside Neha's Chat refreshes the workspace in place without leaving the Chat.

The non-persisted onboarding prompt then clears to a brief ready confirmation, and the real composer unlocks and focuses immediately. From the fallback setup page, establishing a default Model reloads the workspace and opens Neha's Chat on a wide viewport when First Bot created one.

A Member sees in Neha's Chat that an Admin MUST connect a Provider before Space-wide Bots can work. When Personal Providers are enabled and the Chat's Bot is strictly private to that User, the prompt also offers connecting a Personal Provider.

Connecting that Personal Provider automatically binds its default Model to that Bot so it unlocks in place. The client creates no new Bot from the roster before the Space has a default Model.

When an existing Chat's configured Model becomes unavailable (removed, disabled, or its Provider paused), its Message history stays readable while the composer stays locked. A non-persisted inline prompt offers switching Models for the Bot's owner when another enabled Model exists, and opening Settings → Models for an Admin.

When a User creates a Bot by hand, the client opens the new Chat on every viewport.

## Updates

Updates have two independent layers. The Space layer replaces the browser client that the Space serves. The shell layer replaces the installed Neha application.

### Space page updates

The Space serves the built client. Each build carries a release identity in its entry point, and the Space reports its own release identity when it opens a session.

When the Space accepts the page's protocol, the page keeps working silently even when the Space serves a newer build. It opens no prompt or dialog and does not reload for the build change.

A user-triggered dynamic import whose asset the Space no longer serves is the one automatic reload. Speculative background warm-ups MUST NOT trigger a reload. When the Space or Host is reachable, the client records the reload in the tab (limiting automatic reloads to once in ten seconds), drops the worker's cached shell entry, and reloads once.

When the client is offline or the Space cannot be reached, a failed dynamic import MUST keep the page and the worker's cached shell entry intact. Nothing else reloads without the User's action.

When the User triggers a recovery reload from the client, the page loads the build the Space serves now. It reads the entry point from a route the client's worker does not answer, verifies it, drops the worker's cached shell entry, and only then leaves the page. A failed read keeps the page.

When the Space refuses the page's protocol, the page cannot talk to it at all. It replaces the client with one state that says the page needs a reload; that reload loads the Space's build. It never shows first-run setup for a Space it could not read, and it does not reconnect on its own.

A page that meets a Space without a release identity keeps working.

### Client shell updates

A shell update comes only from the official `suraciii/neha` GitHub Releases. A published Stable release carries a `vYYYY.M.N` tag and a published Beta carries a `vYYYY.M.N-beta.K` tag.

`YYYY` is the year, `M` the month, `N` the 0-based release in that month, and `K` the 1-based Beta in that release, without leading zeros. Nightly builds carry `0.0.<N>-ci.g<sha7>`; an unpackaged Desktop shell reports `0.0.0`, and an Android development build uses `0.0.0-dev`. Neither Nightly nor development builds receives release updates.

The shell MUST update only to a version newer than the installed version. Android MUST require both a newer version name and a newer version code. An older release leaves the installed app unchanged and silent.

A packaged Stable Desktop app checks silently 20 seconds after launch and every 12 hours. It downloads a newer Stable release in the background and verifies it before it reports that the update is ready.

A Beta is offered first and downloads only after the User chooses **Download vX**. A silent failure leaves the app usable and records the failure in the desktop log.

The User chooses **Restart to update** to install a ready Desktop update. Closing the app MUST NOT install it.

A Beta offers **Release notes** and asks the User to run `neha deployment backup` before updating. If a Local Space or Local Computer is running, the app asks for confirmation and says that both will stop; an active remote session also says that it will disconnect.

A packaged Stable or Beta Android app checks silently 5 seconds after launch, subject to a 12-hour cooldown. A compatible newer release shows a non-blocking prompt with its version and size. The app MUST NOT download the APK until the User chooses **Update**.

After confirmation, Android downloads and verifies the APK, then hands installation to the system. Cancelling the system installer keeps the verified APK for a later **Install**. A failed or cancelled download leaves the current app usable; a verified cached APK remains installable while offline.

A signature conflict says the official version cannot replace this build and offers the Releases page. The app MUST NOT bypass the system installer or force an update.

| Build | Automatic shell updates | Manual check |
| --- | --- | --- |
| Packaged Stable | Enabled | Checks the Stable track |
| Packaged Beta | Enabled | Checks the feeds the Beta switch names |
| Nightly | Disabled | Says the current build is a test build and opens the Releases page |
| Development or debug | Disabled | Says the current build is a development build and opens the Releases page |

A manual check reports **Up to date**, an available update, or a failure with **Retry**. A silent check shows no modal and takes no focus.

Reloading a Space page MUST NOT cancel a shell download or installation. A shell restart MUST reload the Space page and evaluate its version again.

## The Chat list

The Chat list is the roster of Bots: one row for each Bot the User owns or can use. The User's Primary Bot is first and carries a **Primary** mark. The other Bots follow by Bot id.

On a wide viewport, the client opens the Primary Bot's Chat when no Chat is selected and no link names one. Without a Primary Bot Chat, it opens the first Chat. A phone restores its history instead, except on a first entry with no restored history and no default Model, where it opens the Primary Bot's Chat for in-chat onboarding.

The owner sets the Primary Bot from the Bot row's menu as well as from Info; [Primary Bot](../bot/product.md#primary-bot) owns the slot.

A Bot row opens its menu with a right-click, with Shift+F10 or the Context menu key, with a long press, or with its **…** control. On a wide viewport hover or keyboard focus reveals **…** in place of the time; on a phone **…** stays visible on every available row.

Moving the finger or pressing elsewhere before the long press completes cancels it. A completed long press swallows the click that follows.

The menu opens on the side with more room and never leaves the viewport. It scrolls when it is taller than that room. The arrow keys skip a disabled item.

| Item | Who sees it | What it does |
| --- | --- | --- |
| Details | Every reader | Opens the Bot's details panel |
| Mute or Unmute | Every reader | Mutes or unmutes the Bot's Notifications |
| Set as Primary Bot | The owner, on a Bot that is not the Primary Bot | Makes this Bot the Primary Bot |
| Delete {name} | The owner | Asks for confirmation, then deletes the Bot |

The menu draws Delete last, apart from the other items.

A row shows the Bot's picture and name, the time of the latest Message, and one line under the name. That line is the Chat's state when one applies, and otherwise the latest Message's preview.

The row states the state in words; a corner dot marks a wait, an unread answer, a block, or a Bot without a usable Model (`Needs a model` or `Model unavailable`). The picture stays still, and a row never stacks a state line with a preview line.

The row of the Chat on screen is a filled pill. The roster draws no rule between rows.

A Chat that works on a Run with a [Plan](../bot/product.md#plan) shows the done count in its Working state, such as `3/7`.

[Chat](../messaging/chat/product.md#state) defines the states and their precedence.

Unread is the client's own memory of a Message that landed while the User was not looking at the Chat. The record holds no such state, and the state clears when the User opens the Chat.

A waiting row names the reason the Bot waits, including Question: `Waiting on you: {reason}`.

A Chat whose Bot the User can no longer use stays in the list after the Bots, with the Bot's picture and name and the words `No longer available`. Its row offers no menu and its composer takes no Message; [Chat](../messaging/chat/product.md#opening-a-chat) owns when that happens.

## Search

The roster's search field opens Search, and Cmd/Ctrl+K opens it.

Search covers the newest matching Messages, Files, Bots, Groups, Boards (active and archived), and Canvases the User can read, grouped by kind. A User can widen the search to older matches. A File result matches its File name, and a Bot, Group, or Board result matches its name.

The surface holds the query field, the narrowings, and the grouped results. The narrowings are one Bot, Group, or Board, Messages with a File, and a time range; choosing one container clears the others.

Each kind is a quiet heading over hairline result rows.

Each result shows where it is, who wrote it, when it landed, and the matched words. Choosing a Message opens its Chat, Group, or Board Thread, and a File opens its Message. Choosing a Bot opens its Chat, a Group or Board opens its view, and a Canvas opens its Canvas.

The surface shows its wait, says when nothing matches, and offers a retry when the Space refuses the read. Escape closes it and returns the focus to the control that opened it.

## Keyboard

The client's shortcuts are one set, and each shortcut runs the capability it names.

| Shortcut | What it does |
| --- | --- |
| Cmd/Ctrl+K | Opens Search |
| Cmd/Ctrl+Alt+N | Opens New Bot |
| Cmd/Ctrl+1–9 | Opens the Chat of the Nth roster row |
| Alt+↑ and Alt+↓ | Opens the previous or next Chat in roster order |
| Escape | Closes the surface that covers the others and returns the focus |

The shortcuts in the table reach the page in the browsers the client supports; delivery is verified in Chrome, and the Firefox and Safari reservations are documented.

Browsers reserve Cmd/Ctrl+N for a new window and Cmd/Ctrl+Shift+N for a private one, so New Bot takes Cmd/Ctrl+Alt+N; the New menu's New Bot item is the same action. On a Windows layout that puts AltGr on Ctrl+Alt, AltGr+N sends the same chord.

A shortcut other than Cmd/Ctrl+K and Escape does not run while the focus is in a text field. Escape closes the top surface: Search, the Settings dialog, the Bot details panel, or the account menu.

## A Chat

A Chat shows its Messages oldest first, under the day they arrived. Each Message is one bubble: the Bot's grey and at the start of the stream, the User's in ink and at its end. A centred time group states the time once above a span of Messages.

The first span of a day opens under the day's own label; a new time group opens after a five-minute lull between Messages. The stream repeats no per-Message author row or picture: the Chat header carries the Bot's identity, and each Message names its author to assistive technology.

A Bot Message records the User the Bot acted for. The Chat adds no separate acting mark: the Message is the Bot's own.

A Bot Message an Automation produced carries one quiet line above its bubble, `Automation · <name>`. The line names the Automation recorded with the Message, so it keeps the name the Message was written with; a Message without a recorded Automation shows none.

It reads the same in a Chat and a Group, and every reader of the Conversation sees it.

### Bot Message Markdown

A Bot Message MAY render the supported Markdown subset. A User's Message and a Question Card stay literal text.

The composer offers no Markdown, and the Card is a form.

The subset is GFM minus raw HTML and images: headings, paragraphs and single line breaks, emphasis, strikethrough, ordered and unordered lists and task lists, quotes, horizontal rules, links and autolinks, inline code, fenced and indented code, and tables.

Code carries a language label and a Copy control that reports both success and failure visibly while leaving code selectable; a table scrolls inside the Message when it cannot fit. Unsupported footnote definitions MUST NOT leave dangling broken references.

Raw HTML is shown as text, an image shows its alt text, and remote resources are never fetched.

A link opens only an `https:` address, or an `http:` address on `localhost` or `127.0.0.1`, following the Card link policy. The shell opens an accepted address outside the Space in a new context. Other schemes, relative addresses, and URLs carrying credentials are not links.

A Bot Message keeps the bubble width in the conversation table. A code block or table scrolls inside that width; it does not widen the Message. Markdown is not rendered in Search results or notification bodies, which keep the Message's source text; roster previews strip Markdown syntax into a single plain-text line without altering the record.

Every User who reads the Chat sees a marker where a compacted part ends, and it says that earlier Messages were compacted. The marker starts collapsed and shows no summary; choosing it expands the summary that stands in for that part, and choosing it again closes the summary.

The Chat still shows every Message. The marker and its summary come from the record, so a reload shows them again in the same place.

A Message that carries a File shows a file card with the File's name and size. A PNG, JPEG, WebP, or GIF shows a lazy inline preview; choosing the preview opens the original image in a closeable dialog with a download control. Every card keeps an independent download control, and every other media type stays a download-only card.

[Message](../messaging/message/product.md#files) owns what a File is and where its bytes live.

The Chat header names the Bot with its picture in one quiet line, with no rule under it. On a phone the picture and name ride in one floating pill. The Computer kind (Local, Hosted, or SSH Computer) and its status stay in the Bot's details panel, which the name opens, and in the Computer panel.

A Chat that is no longer available opens no details panel and offers no screen or Stop control. The place of its composer states that the Bot is no longer available to the User.

The header shows the Chat's [state](../messaging/product.md#state): working, waiting, or failed. A waiting header names the pending request by its Card kind, including Question. Each waiting Card remains in the stream while its Run waits.

While Subagents work, the header shows one quiet background line: how many work and the latest title and status. Opening the line lists each active Subagent; an authorized User reads its read-only detail and can stop that one without stopping the main Chat. An Approval a Subagent asks carries its title, so the reader knows which work asks.

A waiting Card's state comes from the Record. After its Space-recorded expiry, the Card shows Approval expired or Question expired and takes no answer. The client keeps no independent expiry timer.

An answered Card keeps its place in the stream: the Messages that arrive after it render below it.

A waiting Question Card renders the Bot's recorded Question:

| Element | When it shows |
| --- | --- |
| Question text | Always |
| Supporting text | When present |
| Options | When present; two through six choices |
| Free-text field | Always |
| Send | Always |
| Skip | Always |
| Time remaining | Only for a pending Question from an unattended Run |

The Card draws the Question Message itself, so the stream shows one copy of the question rather than a text bubble and a Card that repeats it. The supporting text explains how to answer: it leaves once the Question is answered, skipped, expired, or closed, while the Card keeps the question and the answer it recorded.

An Approval names the Computer whose Action it covers: its name, its kind, and whether the Action runs there. A lasting answer names that Computer too, so a later Run on another Computer never inherits it.

An Approval on an SSH Computer offers Always allow bound to that Bot, the Acting User, and that Computer. A card whose path the Space cannot name offers none. A rule for another Computer and a rule for an MCP server's tool never cover that action.

The cross-boundary card says the Run read outside the Computer it now asks to change, offers Allow once and Deny only, and never offers a lasting answer.

An Approval for a server's tool names the server and the tool.

The Approval Card, the Question Card, the Credential request Card, and the activity row share one shell: a raised surface with a hairline border. An answer Card uses an ink primary control, a quiet secondary where one applies, and a danger-outlined denial where one applies. A File card stays inside the Message bubble.

On a phone every inline card takes the reference's 16px corner.

A Message MAY carry an interactive Card from a tool; [Plugin](../plugin/product.md#cards) states what the Card can do. The Card sits inline in the Chat with a quiet expand control, opens fullscreen on reader or app request, and returns by a quiet exit control or Escape with its App state kept.

Before the Card calls a tool that declares itself destructive, it asks for confirmation inside the Card; declining leaves the App in place. An App whose server needs authentication shows a quiet hint with a control that opens Plugins.

An App MAY update the Model's context silently as the reader edits it. The next Message sent in the same Chat — or in the same Group Thread — carries that state into its Run, never as Chat text.

A new top-level Thread in a Group does not carry another Thread's App state.

A Credential request Card names the Bot that asked, the entry's label, the Bot's purpose, and the entry's name. The picture and name resolve from the request's Bot, so a Group Thread shows the Bot that asked rather than one Group Bot.

The Card warns that secret values go to the Vault and are available to the Bot's shell. The non-secret fields are values the Bot reads while it MAY use the entry.

The Card renders the fields the request's schema declares, in their declared order, and starts the non-secret fields from the request's defaults. A secret field takes a masked input, and a `multiline` secret takes a file the reader loads from the machine.

When the User holds a readable entry, the Card offers two modes: fill a new entry or use an existing entry. The existing-entry mode lists the User's entries and asks whether to use one for this Run alone or for its Bot from now on.

Filling a new entry keeps a `Save to your Vault` switch on by default. Turning it off saves the entry for this Run alone, and no Vault listing shows it afterwards.

The primary control says `Save and continue` or `Grant and continue`, and `Not now` declines. After an answer, the Card says whether the entry is saved, granted, or declined.

A Chat with no Messages shows the Bot's name and starting prompts.

The composer sends one Message. Enter sends; Shift and Enter insert a new line. The composer does not accept an empty Message.

The composer is one pill: an attach control, the field, and the send control. The field grows with the lines the User writes, up to a compact height.

At a 560px viewport and narrower the attach control sits inside the same pill. The 561–900px band keeps it beside the field, with the send circle at the field's end.

At a phone width the field's placeholder asks the Bot, `Ask {name}`. A wider viewport offers to write a Message instead.

The composer keeps one draft for each Chat. Returning to a Chat restores the draft it held. Sending a Message clears that Chat's draft.

A draft is the client's own state, and the Space record holds none. A File picked in the composer is not part of a draft: leaving the Chat takes it away.

A Message the Space refused, or that never left the composer, leaves its draft in the composer. The composer puts the sent text back only while the User has written none since. A Message whose delivery the client cannot confirm is not put back.

While a Run is active, the Chat shows that the Bot is working and its composer stays live. The composer names no per-Message mode; the User's recorded Sending preference decides how the next Message behaves.

While the Run works and its activity is known, one quiet line above the field names what it is doing now: the plan entry it marks in progress, or the step it holds when the plan has no such entry. The line is a still summary; the Activity row keeps the live statement.

Except when the Run waits for a Question: then the Message answers it.

Sending a Message while the Bot works joins the working Run at its next step, unless the User's Sending preference is Queue. Sending while it waits for an Approval or Credential request queues a new Run behind the active Runs. The existing Run keeps working or waiting, and the Chat follows the new queued Run when it queues one.

Sending a Message while the Bot waits for a Question answers that Question instead. The same Run continues.

Sending while earlier requests wait in the queue joins that queue instead, and a caption above the composer shows how many requests are ahead, such as `Waiting behind 2 requests`.

A Chat that follows a queued Run keeps that count above the composer; the Message follows the recorded Sending preference.

A Chat shows a Stop control in its header while the Bot works or waits for the User. Choosing it stops the current request; the control says when the stop is on its way. The Stop control answers no waiting Card for the User.

A stopped Run does no more work and leaves no reply. The Chat shows one quiet row that says the User stopped it, and a Run that starts beside it shows its own row. The page keeps that row while the page holds the stop; the record holds the Run's stopped end.

A failed Run leaves a Bot Message that states the failure. The Chat keeps the Message in its place.

### The Computer panel

On a viewport 1280 CSS pixels or wider, a Chat shows its Bot's Computer in a collapsible third column beside the roster and the conversation. The panel states the Computer's name, kind, status, sharing, and its Workspace when the Space knows one.

For an SSH Computer the panel words its status Ready, Connected, or Unreachable. It offers no Screen or preview frame, and says that the remote account's own rights apply with no folder fence.

When its Bot MAY use more than its Home Computer, the panel offers one selector above its details: the Home Computer and each granted Local or SSH Computer, with its status. It follows the Computer of the Run's latest Action, and a User who chooses one keeps it selected until they choose again.

The preview and Screen remain the Home Computer's; selecting a granted machine shows its details and status.

The User hides the panel with its Close control and restores it from the Chat header's panel control.

The panel states the Chat's current work: its state, and the Run's step and tool or the Plan's progress. The panel belongs to the Chat's Bot; the Chat header beside it names that Bot.

The panel places the screen status beneath its header and the Computer's details below it. The panel reserves a preview frame for a Computer that offers a screen; choosing the preview frame opens the Screen, and the preview collapses while the Screen is open.

The panel shows a worker-backed Hosted Computer's awake time and, when its rate is above zero, the effective rate. It keeps that awake time current while the panel shows.

Only the Computer's owner sees Stop, and only while the Chat is idle and the Computer is awake or starting and the Space does not keep it always on. A Local Deployment's panel shows the awake time with no rate.

When the Space drains the Computer, the panel shows a quiet notice that it stops within 60 seconds and keeps its Files.

### The screen

A Chat offers the Screen of its Bot's worker-backed Hosted Computer beside the Messages. The header opens and hides it.

On a viewport 900 CSS pixels or narrower, the Screen is one full-viewport surface above the Chat. Back returns to the Chat at the scroll and draft it kept. On a wider viewport, the Screen is a card in the Chat's reading column, and Full screen covers the client until the User collapses it.

The picture shows the whole Screen by default, fitted to the frame. The User zooms with a pinch, a wheel, or the zoom controls, reads the scale as a percentage of the Screen's own pixels, and returns to the fitted view with Fit.

A watched picture moves with one finger, a mouse drag, or the arrow keys while it has focus; a controlled one moves with two fingers. A gesture that moves the picture never reaches the Screen.

The header names the Bot and the Screen's state. The foot names who holds the Screen and the gesture the current control allows, and it holds Fit, zoom out, and zoom in, with Full screen on a wider card.

A remote Local Computer that advertises viewing offers its owner Watch and I'm done. Take control requires the daemon's input capability.

On the paired machine the Local Computer panel shows the machine's Screen and viewer status. It opens no viewer connection and loads no noVNC client for that Screen.

What has a Screen is [computer](../computer/product.md#the-panel)'s rule. A Chat without one offers no Screen control; its Computer panel says a Hosted Computer without a Screen runs commands and files only, and which Screen capability a Local Computer reports. An SSH Computer has no Screen.

The panel names whether the Bot or the User has the Screen. It offers Take control while a Bot has it, and I'm done while the User does. A claim on a Screen another User holds is refused, and the panel says the Screen is in use.

A Screen that is starting, running, or failed says so in the panel, and a failed one offers Retry. A Screen the Space refuses says why: the Computer has no Screen, cannot be reached, was left by a moved Bot, or is not taking new work. The panel words the reason in the reader's language.

A controlled Screen receives the keys and clicks a Computer expects: letters, digits, punctuation, named keys, arrows, and modifier keys. The panel ignores a key while an input method composes it; composed text does not reach the Screen yet.

A Run waiting for the User to take control of the Screen shows a Control request Card in the Chat with the Bot's reason and two actions. Take control opens the panel and claims the Screen; Not now lets the Run continue another way.

The Card stays until the User holds the Screen, and Not now withdraws an accepted request.
## Pages

A Page Card shows the Page's title and current version when the reader can read it. Choosing the Card opens the Page at its current version. When the current version is newer than the Card's, the Card says **New updates available**.

A Page in the Bot's Library or a Board's Outputs view opens the same way.

A reader without Page access sees a generic **Private page** Card. It shows no title or version, and it does not request the Page or its HTML. [Library](../library/product.md#reading-and-sharing) owns access and versions.

The Page viewer covers the main area and leaves the Chat, Group, Board, or Library behind it; Back returns to the surface and scroll position it held. The viewer shows the current title, version, and HTML. It opens no older version.

The HTML runs in a sandbox with no same-origin access, network, forms, popups, or top-level navigation. The client fetches it from the Page's authorized content route and never inserts it into the client's own document.

The owner sees Rename, Share, and Delete in the viewer; a reader who is not the owner sees none. Rename changes the title without adding a version.

Share offers Private, People, and Space. A new Group Page defaults to Group access (`PageAccess::Group`), and a new Board Page defaults to Board access (`PageAccess::Board`). Saving unchanged preserves that access, and choosing another audience moves off it.

Group and Board access follow that Group's or Board's Grants. Delete asks once and then closes the viewer.

A Page viewer that loads, has no Page, or cannot read one states loading, unavailable, or the failure in place of the HTML. Losing access closes the viewer or replaces it with the unavailable state; no title or content stays on screen.

## Tool activity

While a Run works, the Chat shows one collapsible activity row for that Run. The row starts collapsed, and it opens in place. A stopped Run's row says that it stopped and shows the work the record holds: an action still in flight reads `unknown`, so the row MAY expand to show it.

A Run with a [Plan](../bot/product.md#plan) shows its state in the title row, with a progress bar and the count of done lines, such as `3 / 7`. A Run with no Plan shows the state, the step, and the tools in use in its title row, and no progress bar.

When a Run ends, its reply keeps one folded activity line: how many external calls it made and their names or file paths, such as `3 actions · Shell command ×2, report.md`. The line is the resting view of the ended Run; choosing it lists the calls.

The counts cover every call the Run made, while the expanded list is a bounded sample whose last line says how many calls it left out, such as `+76 calls`.

The live Activity row and the Run details reader keep their own states.

Expanding the row shows the Plan's entries with their states, then the tools the Run used. When any [Usage](../../CONTEXT.md) counter is nonzero, the expansion shows all five token counters and the recorded cost. The Usage section is absent when all five are zero.

An action appears when it starts and updates with its result when it completes. A failed Run expands the row and shows its reason. The row never shows raw arguments.

## Run details

The Run details reader shows the reasoning and external tool calls of a Run the signed-in User acted for and can still read. Another User's private Run and another User's Run in a shared Group stay unreadable.

The reader opens over the Chat or Bot details without replacing either surface. Back closes it and returns focus to its entry; the surface keeps its selected tab, draft, and scroll position. On a phone it is a sheet and a history step, so system Back closes it before the surface beneath it.

When [Preferences](#preferences) enables the feature, the client offers these entries:

| Entry | When it appears | What it opens |
| --- | --- | --- |
| View process | A Bot reply whose Run has an external tool call or reasoning | That reply's Run |
| View details | The expanded body of an active, failed, or stopped Activity row | That row's Run |
| Recent runs | Bot Details → Activity, between the current Run and Usage | The chosen Run |

A Bot reply with no tool call or reasoning offers no View process entry.

Recent runs lists the Bot's top-level Runs newest first, 20 at a time. Each row shows a status dot, source, start time, duration, and tool-call count; Load more reads the next older page. An empty list says no Runs exist, and a failed read offers Retry.

The source is Group for a User-started Run in one of the reader's Groups, Chat for another User-started Run, and Automatic task for an Automation or a Board Task. Subagent Runs stay out of the list and appear under their parent Run.

The reader's head names the Run's status and shows its Model, thinking level, duration, and total tokens when the Space recorded them. A failed Run opens at its latest steps so the failure is visible without an extra search.

The step stream shows one-line reasoning previews and one merged row for each external tool call's input and result. Failed and timed-out calls start expanded. Large reasoning, input, and output fields load when their row opens; screenshots load when their row is visible.

The reader shows a Run-level failure reason in place. It shows no raw event ledger, internal bookkeeping, or opaque Provider state.

When the reason names the Model or Provider layer, the reader offers **Open Models settings** beside it. The same shortcut appears on a failed Activity card.

## Needs attention

The client has no Needs attention view, no attention icon, and no separate Inbox surface. A waiting Question, Approval, Credential request, or screen takeover request shows on the Bot's roster row and, for a Group or Board wait, on that Group's or Board's roster row.

It also shows in the Chat, Group, or Board header; [Messaging](../messaging/product.md#waiting) owns what waits and when the wait ends.

When a Chat has both active work and a waiting request, the waiting state takes precedence over working across the roster row and Chat header.

Opening the client calibrates one authoritative list from `attention_list`. An unopened Chat, Group, or Board wait therefore still counts, showing Waiting and its summary on first paint. The list covers Approvals, Questions, Credential requests, and takeover requests across Chats, Groups, and Boards.

Only requests the User MAY answer are counted. In a Group or Board, an Approval or Question counts for `Post` members, except Space management Approvals, which belong only to the acting User or Bot owner. Credential requests count only for the acting User.

Every kind also needs the account's current access to the Conversation and its Bot. A lost `Post` role removes an ordinary Group or Board Approval or Question; a Space management Approval keeps its own rule.

The roster's waiting-Bot count derives from that same list. So do the desktop shell's count for an unopened Space and the window title's `({n})` prefix. One Bot with several waiting requests counts once, and an entry the page cannot place still counts because its Bot is behind it.

## Bots

The roster lists the Bots the User owns or can use, and a row opens the User's Chat with that Bot. [Bot](../bot/product.md#access) owns who MAY use a Bot. The row of a Bot the User does not own names its owner.

The roster offers **New Bot**: the User names the Bot, customizes its picture through the shared picture editor, and picks its Computer. The editor offers the `dice` (default), `grokbot`, `cat_ears`, `cat_coats`, and `pixel_guild` avatar series and remembers the User's last chosen series.

The Space keeps the chosen picture with the Bot, so a later name change does not change it. The choice lists the Local and SSH Computers the User owns, and one that is offline or Unreachable cannot be picked. Without a choice the Bot starts on the User's Default Computer.

On a wide viewport the form opens as a centred dialog over the client, while the roster stays in place below it, with focus on the name beside the large front live preview. It holds the picture editor controls and the Computer choice; closing it returns focus to the plus.

On a viewport 900 CSS pixels or narrower the same dialog rises from the bottom as a sheet. Its fields scroll on their own while Cancel and Create stay in reach, and closing it returns focus to the plus.

A new form opens on a fresh random picture from the User's preferred engine (defaulting to `dice`), and keeps its pose or character when the name or colour changes. **Roll again** on `dice` and **Shuffle** on the other series pick a different look and play a short preview transition unless reduced motion is enabled.

The client opens the new Bot's Chat. [Bot](../bot/product.md#creating-a-bot) owns what a new Bot starts with, and [Computer](../computer/product.md#adding-a-local-computer) owns when a paired Computer is online.

A roster with no Bot shows the same action.

The Chat header names the Bot, and choosing the name or the picture opens its details panel with Back returning to the Chat. The panel shows the Bot's name, its picture, its Computer, its Model, its access, its Vault entries, and its work. [Bot](../bot/product.md#the-bots-details-panel) owns each field and who changes it.

The panel is a surface of the main area, so the roster and the Chat stay behind it.

The panel's head is one compact line with Back, the Bot's picture, its name, and its Computer. The panel has six quiet tab pills, and Automations adds a seventh when the Bot supports it. One tab shows at a time, the arrow keys move along them, and Home and End go to either end.

A row states its label and its value, or the control that changes it; some rows add a sentence that says what the value means. The rows are hairline-separated lines on the body step, and no tab puts a card inside the panel.

| Tab | What it shows |
| --- | --- |
| Activity | The Run the Bot's Chat holds now: its state, its Computer, its Plan and how far it has come, the Plan's entries, the tools it used, and why a Run failed; Recent runs when enabled; the Bot's Usage totals |
| Computer | Where the Bot works: the Computer's name, kind, sharing, status, and the Workspace when the Space knows it, the folders it MAY write and full access where the Computer serves them, moving the Bot, and resetting the Workspace of a Hosted Computer the User created |
| Vault | The Vault entries this Bot MAY use, the control that grants another, and the control that revokes one |
| Info | Who the Bot is: its name and picture, its owner, its instructions, its Model and thinking level with the Model's limits, who MAY use it, the skills and MCP servers it has enabled, and the reader's WeChat channel target when one names this Bot |
| Rules & memory | What the Bot holds: its Ask and Allow rules and its memory entries |
| Library | What the Bot made for the reader: its Pages and the Files it delivered, with filters, pins, and time groups |
| Automations | The Bot's Automations the reader can read: name, `When to run`, next run time, state, recent 20 Firings with `started`, `skipped`, or `checked` outcomes, and the controls the reader MAY use |

The Activity tab shows the signed-in User's Usage on this Bot in three groups. Each group shows the five [Usage](../../CONTEXT.md) counters and the recorded cost.

Its recent-run rows show the start time, duration, tool-call count, and recorded cost. A cost that covers only unpriced calls shows Unknown; a partly unpriced cost shows the recorded amount with a plus suffix.

| Group | Runs it covers |
| --- | --- |
| All retained Runs | Every Run still in the Space's Record |
| Last 7 days | Runs that started in the last 7 days |
| Last 30 days | Runs that started in the last 30 days |

Only Runs still in the Space's Record contribute, and the tab states `Coverage since <time>` from the earliest retained Run. A group with no contributing Run shows zero, and a Bot with no retained Run shows an empty Usage state.

For the creator and the Bot's owner, the Automations tab directly offers Pause or Resume, Run now, and Delete. For a Watcher, Run now performs one check: no change records `checked`, and a change records `started`. Edit opens the User's Chat with that Bot, where the User asks for the change; the tab provides no create or edit form.

The owner changes the Bot's name in Info.

Info shows the Bot's instructions. The owner edits them there; another User who MAY use the Bot reads them and changes nothing.

The owner also changes its picture there via **Change**, which opens the shared picture editor dialog with a live preview, series switcher, and controls, and commits the change on **Save**.

The Computer tab shows the Computer's kind and status, and the owner moves the Bot to another Computer they own. A Hosted Computer is not special.

For the owner of a Bot that is not the Primary Bot, Info offers **Set as Primary Bot**. It keeps this Bot first in the roster and makes its Chat the wide-screen default.

[Primary Bot](../bot/product.md#primary-bot) owns the slot, which stays filled while the owner has a Bot.

Info also offers the owner a **Manage your Bots, Groups & Boards** switch. It allows this Bot to manage the owner's Bots, Groups, and Boards, and to see across and route to readable Boards.

When it is off, the Bot has no management tools. The Bot cannot delete itself or manage a shared Bot.

[Managing Bots, Groups, and Boards](../bot/product.md#managing-bots-groups-and-boards) owns the capability and its limits.

A reader who does not own the Bot sees neither control.

The owner chooses the Bot's Model and thinking level in Info, and clears each back to the Space's default. The panel offers the levels the Model accepts, cheapest first, including Off where the Model states it.

When the Bot follows the Space's default thinking level, Info shows the level the Space resolved, such as `Space default · runs at Low`. If the Model no longer accepts that level, the panel names the nearest available level and leaves the Bot's choice unchanged.

The Chat shows the Model the open Bot works with as a quiet capsule under its composer, with the thinking level it runs at.

The Bot's owner opens the same chooser there and changes the Model or level without leaving the Chat. A reader who does not own the Bot sees the value without a control and a note that only the owner changes it. A Group shows no capsule, because its Messages name more than one Bot.

The Model picker lists connected Models grouped by source when more than one source exists: Deployment hosted Models (with remaining Space credit), Space Providers, and the owner's Personal Providers (private Bots only).

Each row shows the abilities the Model has — its context window, image reading, tool calling, thinking, and rate — and marks a deprecated Model or a Personal Model this Bot MUST NOT use.

A Model whose capabilities are conservative defaults carries a quiet info mark. A Model that cannot call tools remains visible and cannot be chosen.

A Model or Provider paused in Settings stays visible with a paused mark and cannot be chosen. A Bot already using one says it is paused and asks for another choice. Choosing a Model keeps the picker open, so the owner can set its level before closing.

Without one of its own, the Bot uses the Space's default, which an Admin sets in Settings. [Model](../model/product.md#choosing) covers the choice.

A Model the Space no longer offers stays on the row with its name and an unavailable mark, and the panel offers another choice. A Bot without its own Model says when the Space has none.

A reader who does not own the Bot reads the Model's name without the unavailable mark: the Space does not show them its Model list, so they cannot know whether it is gone.

For a Bot on a Local Computer, the Computer tab shows the folders it can write and whether it has full access. The owner grants a folder, revokes one, and turns full access on or off there. The panel offers only the access the Bot's Computer supports.

An SSH Computer serves neither folder grants nor full access, so the tab offers no such control, and the remote account's own rights apply.

The Computer tab's **Granted computers** section lists the Local and SSH Computers a Computer Grant lets this Bot use beside its Home, with each one's kind and status. The owner adds one from the Local or SSH Computers they own and revokes one there.

A Hosted Computer is never a grant target. An SSH Computer serves no folder grant and no full access.

Turning full access on states the risk and asks the owner to confirm, as the CLI does at a terminal. [Computer](../computer/product.md#what-a-bot-can-do) owns the access model.

The Rules & memory tab lists the Bot's Ask and Allow rules under **Approval rules**, and the owner removes them there. The panel adds rules for Actions on a Local, Hosted, or SSH Computer. On a Hosted Computer an Ask rule makes the sandbox ask, and on an SSH Computer an Allow rule lets a matching action run without asking.

A rule that names a granted Local or SSH Computer shows that Computer's name beside its tool. While the Bot MAY use more than its Home Computer, the add form takes the Computer the rule covers; it covers the Home Computer when the User names no other.

For a Bot on a Hosted Computer, Rules & memory still lists and removes Approval rules for calls the Space answers — a Skill's script or an MCP server's tool — which apply on either Computer. [Bot](../bot/product.md#asking-before-an-action) owns what an Approval rule covers.

Info shows who MAY use the Bot: the owner alone, every User of the Space, or named Users. The owner changes it there, and a User who is not the owner reads it and changes nothing. The panel offers that User no owner-only control.

When the Bot's Computer is a Local or SSH Computer, Info states the machine risk beside that access: an allowed User makes the Bot act on the owner's machine and approves those actions themselves. [Bot](../bot/product.md#access) owns the wording and the access modes.

When the reader's WeChat connection targets this Bot, Info shows a read-only row that names the channel and its state. The row links to Settings → Personal → 消息通道, which owns the target and every other change. Info offers no channel control.

### Memory

The Rules & memory tab lists the Memory entries the User reads under **Guidelines** and **Notes**, grouped by scope. Each entry names its author, source, and size and shows its content. [Bot](../bot/product.md#memory) owns what a Memory entry is, its kinds and scopes, and who reads and clears one.

The owner also sees every entry the owner does not read, with only its scope, author, source, and size.

Each row offers removal to the User who can clear that entry. An entry the User reads also offers edit; an edit replaces the entry with the new text.

Rules & memory shows the current scope's used size and each scope group's used size against the kind's limit.

With no entry, Rules & memory still offers the add form. The owner adds an `owner` entry there; another User adds a `user` entry for their Chat with the Bot. The form takes a kind, `rule` or `note`, and the text; it offers no Group scope.

A User also adds and changes memory in a Chat, and the Bot's tools keep doing so.

### Library

The Library tab lists the Pages the reader can read and the Files the Bot delivered in Chats, Groups, and Boards the reader can read. [Library](../library/product.md#library-view) owns its rows, filters, pins, grouping, and states.

A Page row opens the Page viewer at its current version. A File row downloads the File. The tab offers no search, upload, rename, delete, or older Page version.

### Vault access

The Vault tab's **Granted access** list holds the signed-in User's Vault entries that this Bot MAY use. It marks an entry every Bot of the Space MAY use as **All Bots**, names the chosen Bots on any other entry, and never shows a value.

A row shows the entry's label, name, template, hint, readable values, variables, and last use. A value it cannot read carries the needs-attention warning while the other fields stay visible.

The User grants an existing entry by choosing it in **Choose an existing entry** and pressing **Add**. The picker lists the User's entries that do not name this Bot yet and whose value the Space can read, and a grant keeps the entry's other Bots.

An entry whose Bots are a chosen list offers **Revoke**, which asks first and then removes this Bot while keeping the entry and its other Bots. An entry left with no Bot stays in the [Vault section](#vault), paused.

An entry marked **All Bots** is read-only here and offers no per-Bot control. It says `Every Bot can use this entry. To revoke it for this Bot, change access in Settings → Vault.`

An access write that races another client's change is refused. The tab keeps the refusal, rereads the list, and lets the User retry.

A one-Run grant stays in the Credential request Card and ends with the Run; this tab lists no one-Run grant.

With entries but none granted, the list says `No Bot can use it`. With no entry in the Vault, the tab says **No credentials yet** and its text.

A failed read keeps the tab in place and offers **Try again**. Each grant or revoke confirms in a status line.

The tab reads the entries when it opens and follows the Vault's changes while it stays open. A grant or revoke another client records reaches the list without reopening the panel.

## Plugins

The Plugins view is the one place to discover, add, connect, enable, and remove MCP tools and Skills, and to manage the credentials that connect their servers. Discover is the default; Added and Manual add share the same view.

Every signed-in User reads the view. [Plugin](../plugin/product.md) owns the role rules for its write controls.

Old Integrations and Skills routes open this view.

### Discover

Discover lists the built-in official index before any configured external indexes. It searches names, descriptions, and keywords and groups entries by category.

Each row shows the Plugin's icon, name, description, and available action. An Admin sees Add or Update; another User sees that an Admin adds it.

Selecting a row opens a preview with the servers and Skills the Plugin would bring. A built-in Plugin installs without a second confirmation; another source asks before installation.

### Added

Added lists installed Plugins, custom MCP servers, and custom Skills when present. A Plugin row shows connection state and the number of Bots using it.

Selecting a Plugin opens its details.

### Manual add

Manual add is a quiet action with choices for a custom MCP server, a custom Skill, and a repository or URL. Only an Admin installs a Plugin from a repository or URL.

### Add, connect, and enable

An Admin starts by adding the Plugin. The view then asks for connection only when an MCP server needs sign-in.

The connection step offers browser sign-in or an access token. A public server connects after its handshake and skips this step.

After connection, the Bot's owner enables the Plugin's components. With one Bot, the flow enables all the Plugin's components and offers Undo.

With several Bots, the flow shows a switch for each Bot the User owns.

### Plugin details

Every signed-in User reads the details view. It shows the Plugin's icon, preview, name, version, description, author, homepage, and whether the Space offers it.

A homepage link appears only for an HTTP or HTTPS address.

For a Plugin with MCP servers, the connection section shows their state and offers sign-in, credential replacement, and retry as needed. A User manages only their own credential; an Admin MAY also manage the Space credential.

The client never shows a credential after it is saved.

The [Vault settings](#vault) list an MCP server's credential read-only; Plugins is where a User connects, replaces, or removes it.

The Bot section shows a switch for each Bot the reader owns. A switch enables or disables all the Plugin's MCP servers and Skills for that Bot.

The Tools section lists a connected server's tools by name and description. Before connection, it explains how to connect the server.

The Skills section shows each Skill's instructions, reference and asset file names, and scripts as read-only content. A custom Skill offers Edit to the User who is allowed to change it.

An Admin sees Update only when the same source provides a parseable version newer than the installed version. Downgrades, cross-source changes, and unknown versions show no Update. An Admin can also Enable, Disable, or Remove the Plugin.

Removing uses an inline confirmation that names the affected Bots and credentials.

Technical details collapse source address, commit, digest, supported Neha versions, whether the Space's version is supported, and skipped parts.

## Settings

The account menu opens the Space's settings in a dialog over the client. Each section states who reads it and who changes it.

The dialog groups its sections under Personal and Space. Personal appears first. Every Space uses the same sections.

| Group | Section | What it holds | Who changes it |
| --- | --- | --- | --- |
| Personal | [Preferences](#preferences) | Language, Appearance, Sending, Approvals, and Run details | The signed-in User |
| Personal | [Usage](#personal-usage) | Personal and Hosted Compute spend, cache savings, tokens, Runs, and the merged Space limit status | The signed-in User (read-only) |
| Personal | [Notifications](#notifications) | The whole-Space mute and this device's push setting | The signed-in User |
| Personal | [Channels](#channels) | The signed-in User's WeChat (ClawBot) connection, its target Bot, sync mode, and proactive window | The signed-in User |
| Personal | [Vault](#vault) | The signed-in User's Vault entries, with **Add credential**, search, filters, and row actions | The signed-in User |
| Personal | [Personal Computers](#personal-computers) | The Computers the User added or created, and the Default Computer on a worker-backed Space | Each Computer's owner |
| Personal | [Account](#account) | Identity and Account security, inline in SingleOrigin and linked to the root Account view in Subdomain | The signed-in User |
| Space | [General](#general) | Space name, First Bot, Automation pause, and Personal Providers policy | Space Owner (name); Space Owner or Admin (policies) |
| Space | [Models](#models) | Deployment hosted Models, Space Providers, the signed-in User's Personal Providers, pricing overrides, default Model, and Catalog | An Admin; a User changes their own Personal Providers |
| Space | [Usage & Limits](#space-usage-and-limits) | Space spend split by Models and Computers, Deployment credit balance, monthly Member quotas, and Space Computers detail | Space Owner (all); Admin (Members) |
| Space | [Space Computers](#space-computers) | Hosted Computer quotas, Space Hosted Computers, and the effective Hosted Compute rate (shown when Hosted Computers are enabled or present) | The Space Owner or an Admin changes the quotas; the rate is read-only |
| Space | [Members](#members) | Users, roles, removal, and Space invitations (for Owner and Admins) | The Space Owner; an Admin removes only a Member and manages invitations |

Every User reads Preferences, Usage, Notifications, Channels, Vault, Account, General, Models, and Members. A loopback-only single-Member Local Space hides Members. Only the Space Owner and Admins read Usage & Limits, Space Computers, and the Invitations block inside Members.

Space Computers appears in the navigation only when the Space runs managed Hosted Computers or already holds an Admin Hosted Computer.

Single-Member Spaces hide multi-Member quota controls. The Models scope switch appears only when Personal Providers can exist or the Space already holds one.

On a wide viewport the list marks the selected section and shows that section on the right. It shows the section the User chose last while the page lives, and Personal → Preferences when the page has none. The narrow sheet opens on its list.

The dialog is modal. It states its role as `dialog`, marks itself `aria-modal`, and holds the keyboard while it is open: Tab and Shift and Tab stay on its own controls, and Escape closes it. It opens on its Close control, and the account menu that opened it takes the focus back when it closes.

On a viewport 900 CSS pixels or narrower, the full-screen sheet opens a section in place of the list. The header names the selected section. Back returns focus to its row in the list.

High-risk Settings actions follow one inline pattern:

- The action stays on its row and offers Confirm and Cancel.
- The first press only arms the action and shows its consequences; it sends no command.
- Escape or changing sections disarms the action. Cancel and Escape return focus to the trigger.
- A refused command keeps the consequences visible and returns the action to armed.
- The inline confirmation adds no history step.

### Read states

Each read-backed Settings block distinguishes loading, ready, empty when applicable, and failed. A first read shows loading in place of the empty state; a reread keeps the last successful value or rows visible while it runs. A failed read keeps the section open, keeps the last successful value or rows, and offers Retry.

When no earlier value exists, the failure replaces the empty state. Retry repeats only the failed read and preserves drafts and confirmations.

| Block | Loading | Ready with no data | Failed |
| --- | --- | --- | --- |
| Computers | A loading message replaces the rows | No Computer added yet, with pairing or create guidance | Read error and Retry |
| Space Hosted Computers inventory | A loading message replaces the rows | No Hosted Computers yet | Read error and Retry |
| Providers | A loading message replaces the list | No Provider yet, with the connect action | Read error and Retry |
| Members | A loading message replaces the rows | No members yet | Read error and Retry |
| Catalog | A loading message replaces the status | The status says no Catalog has been fetched | Read error and Retry |
| Passkeys | A loading message replaces the rows | No passkey yet | Read error and Retry, distinct from empty |

While a Settings command is in flight, a shared busy control says Working. It MUST NOT name a create, save, refresh, or other operation that the client cannot identify.

### CommandSnippet

A CommandSnippet shows one command built for the current Space origin. The command is executable as shown and is not part of the locale catalog.

Copy writes the full command to the clipboard. Success says the command was copied; failure says it could not be copied and leaves the command selectable for manual copy.

### Preferences

The Preferences section holds the signed-in User's Language, Appearance, Sending, Approvals, and Run details choices. [Language](#language) owns the language contract.

#### Appearance

The Appearance subsection offers the User three themes for this browser: System, Light, and Dark. System follows the device's light or dark preference and follows it while the client is open. Light and Dark pin the client to that theme, whatever the device prefers.

The choice applies at once to the page it is chosen on, and it applies before the client paints when it opens again, so a Dark choice shows no light flash. The choice belongs to this browser, for this Space's origin, and never changes the record. The default is System.

A tab of the client that is already open keeps the theme it painted until it opens again.

The client states the theme it draws to an embedded Card, so an app paints the surface its Chat shows.

#### Sending

The Sending subsection chooses how the signed-in User's Messages behave while a Bot's Run works. Steer, the default, joins the working Run at its next step; Queue starts a new Run behind the Bot's active Runs.

The choice belongs to the User, applies to every client, and changes no Run already in flight. An open composer takes a change another client records without a reload. [Bot](../bot/product.md#working) covers what the Bot does with each.

The composer adds no per-Message mode. It shows a notice only when a wait or the followed queue changes what sending does. A Run that waits queues the Message instead.

Sending a Message never stops a Run. The Sending subsection states that only Stop ends one.

#### Approvals

The Approvals subsection chooses how often the signed-in User's Bots ask before acting. Standard, the default, asks for the actions [Bot](../bot/product.md#asking-before-an-action) names.

Minimal prompts skips routine cards in an attended private Chat only. It keeps deletion, permission changes, folder grants, Ask rules, and every boundary [Bot](../bot/product.md#asking-before-an-action) names. A Group, Board, or unattended Run keeps first-use and MCP cards, and a tainted Run reviews Automation, Space management, and uncovered MCP writes.

Auto review lets the Space's review Model judge a routine external write. The card names that Model's reason when it asks, and a Space with no review Model keeps Standard behavior.

The choice belongs to the User and applies to every client. An open Settings dialog takes a change another client records without a reload.

#### Run details preference

Run details is off by default. The choice belongs to this browser for the Space's origin, applies at once, and changes no Record.

The subsection sits under Inspection after Approvals. Its switch explains that it adds conversation entries for inspecting a Bot's reasoning and tool calls.

The choice does not hide the work a Run already reported. A finished Run that made at least one external call shows one folded line under its reply, such as `3 actions · Shell command ×2, report.md`, whether the choice is on or off. Choosing the line lists a bounded sample of the calls and says how many it left out.

Reasoning and each call's input and output stay behind the choice.

While the choice is off, the client adds no Run details entry, Recent runs list, detail surface, or Run inspection request. The conversation, Bot details, and their requests keep the behavior they had before the choice existed.

[Run details](#run-details) owns the enabled behavior.

### Notifications

The Notifications section controls the signed-in User's whole-Space mute. The User can mute or unmute the Space there and turn notifications on or off for this device.

A checked notification switch means On; an unchecked switch means Off.

A client that cannot receive Web Push says why and offers no enable control:

| State | What the client says |
| --- | --- |
| Insecure origin, including a `*.localhost` development address | Notifications need the Space's public HTTPS address |
| The Electron desktop shell | The desktop app shows native notifications; the operating system controls them |
| iPhone or iPad outside an installed Home Screen app | Add the client to the Home Screen first |
| The Android app's system WebView | The app cannot receive them; add the Space to the browser's Home Screen instead |
| A browser without Web Push | This browser cannot receive notifications |

[The installed client](#the-installed-client) owns delivery, Active leases, and the per-scope mutes.

### Channels

The Channels section holds the signed-in User's WeChat (ClawBot) connection. [Chat channel](../channel/product.md) owns the connection's states, replies, and delivery rules.

The section shows one of four connection states:

| State | What the section shows |
| --- | --- |
| Not connected (未连接) | The WeChat version, the ClawBot path, and **连接微信** |
| Scanning (扫码中) | The QR code, the scan state, a save-image action, a cancel action, and a refresh that keeps the dialog open |
| Connected (已连接) | The connection's state, target Bot, sync mode, proactive window, last error, and a disconnect action |
| Unavailable (不可用) | The channel is unavailable: the Operator turned it off, and no connect action appears. Settings keeps the entry in the navigation |

A connection posts to the User's Primary Bot until the User chooses another Bot the User MAY use. The section saves that choice without a new scan, and later Messages use the new target.

The sync mode offers **智能同步**, the default, and **仅微信对话**. 智能同步 follows the delivery matrix in [Chat channel](../channel/product.md#delivery-and-the-proactive-window); 仅微信对话 delivers only work WeChat started.

The chosen mode's own sentence follows the control:

- 智能同步 always answers what the User asks in WeChat; after the User leaves the desk, scheduled work, Runs over two minutes, and waiting requests also reach WeChat.
- 仅微信对话 answers only what the User asks in WeChat, and pushes no desktop Run or scheduled work.

The connection's health is the state pill's business:

- A healthy connection shows green **已连接** even while the 24-hour window is closed.
- Before the first WeChat message, the section asks the User to send `你好` in WeChat ClawBot; after a day without one, it adds a quiet asleep line.
- A connection that needs a new scan leads with **重新扫码** and hides the window line; a paused connection shows **暂时中断** without it.

The connect dialog states the full path before the code: WeChat 8.0.70 or later, then **我 → 设置 → 插件 → 微信ClawBot**, then the scan. **保存二维码图片** writes the code as a PNG, so a phone that cannot scan its own screen opens it from WeChat's **扫一扫 → 相册**.

The disconnect action follows the inline confirmation pattern and states that the connection and its credentials are removed. A confirmed disconnect returns the section to Not connected.

### Vault

Settings → Personal → Vault manages the signed-in User's Vault entries. It holds **Add credential**, search, filters, the entry rows, and the read-only MCP credentials. [Vault](../vault/product.md) owns the entry and its Credential grants.

The section follows the Settings Back rule: on a narrow viewport it opens in place of the section list, and Back returns to that list. Escape closes an open form before it closes Settings.

With no entry, the section says that a Bot MAY ask for a credential in a Chat, and it offers the templates API key, SSH key, Website login, Database, and Custom. Choosing a template opens **Add credential** with that template selected. **Add credential** opens with API key selected.

With entries, the section shows one search field and **Filters**. **Filters** expands a Type select, a Bot select, and a **Needs attention** switch in place. The control states the number of active filters, and search text does not count.

The section shows the matching count only while the search or a filter narrows the list.

Search matches an entry's label, name, hint, and readable values; a secret value never matches. The filters combine.

Choosing **All types**, **All Bots**, or the off switch clears that filter. **Clear filters** clears the search and every filter.

The section lists the User's Vault entries. **MCP credentials** lists the credentials that connect MCP servers, appears only while a server holds one, and manages none.

A row shows the entry's label and type and identifies the Bots that MAY use it. An entry that names no Bot stays paused. The row shows **Needs attention** when the Space cannot read the stored secret.

Choosing a row expands it in place. The details include the hint and name, readable fields, delivery variables, and last use. The client never displays a saved secret.

A row's shared **…** menu holds these actions.

| Action | What it does |
| --- | --- |
| Edit | Opens a drawer with the label, hint, readable values, and Bots; saving shows them in the expansion |
| Replace value | Opens a drawer with the entry's secret fields; saving stores them, and the section never shows them |
| Remove | Names the entry by its unique name in an inline confirmation; confirming removes it |

Edit changes the label, hint, readable values, and Bots; the drawer shows the name and template read-only.

Replace value fills only the fields the User changes and changes no Bots or metadata. A blank optional secret keeps its stored value, and a checked clear control removes it even when the field holds text.

**Add credential** opens a drawer with one Template select: API key, SSH key, Website login, Database, or Custom. The drawer takes a label, a hint, the template's fields, and the Bots that MAY use the entry; the label and hint are required.

The drawer shows the entry's name, which follows its label until the User changes the name. The name never changes after the entry is created.

Custom adds and removes the fields the User declares. Each field names a key, a title, a type, whether it is required, and whether it is secret, and a secret string MAY be multiline.

A custom field MAY offer a list of choices or a default value. The drawer checks the schema before it saves and states what to fix; [Vault design](../vault/design.md#schema) owns the field rules.

The Bots choice is every Bot, the chosen Bots, or no Bot. A User MAY create an entry with no Bot and grant it later.

A search or filter that matches nothing says so and offers **Clear filters**, which clears the search and every filter. Removing the last entry clears the search and filters.

A first read shows loading in place of the rows, and a failed read keeps the last rows and offers Retry.

An MCP row shows the server's name, who connected it, whether the server serves the Space or one User, where its credential is held, and its connection state. **Manage in Plugins** opens [Plugins](#plugins), which connects, replaces, and removes the credential.

### Account

The Account section shows the signed-in Account's display name and current role. Every Deployment uses the same Account security component for passkeys, Authenticator, Sessions, password changes, and device-code approval.

In a SingleOrigin Deployment, that component appears inline in Settings → Account. A loopback-only Local Space hides Passkeys, Authenticator, external sign-in, and password change until Remote Access is enabled, and a Local Deployment omits the Operator badge. In a Subdomain Deployment, it appears on the root `/account` view, and Settings → Account shows the Account and a link to that view.

A Space subdomain renders no passkey, Authenticator, Session, password, or device-approval form. The link opens the authentication origin reported by `/api/host/config`, and an unavailable root offers no navigation.

The Account section offers Sign out this client and Sign out everywhere. The first ends the current Host Session; the second ends every Host Session of the Account. Both end all derived Space credentials and return the User to sign-in.

Sign out everywhere follows the inline confirmation pattern.

Terminal sign-in has its own page at `/device`, one centred column without the
workspace shell. Arrived at by the link the terminal prints, its heading names
the terminal that asks by the name it gave the Space, signing in as the
Account's display name and role. A terminal that cannot be named leaves the
heading naming the request alone.

The page reads nothing from the workspace and appears before it loads.

One line asks the User to match the code the terminal shows, and the code is the
page's largest text. One line states what allowing grants and tells the User to
decline a sign-in they did not start.

**Allow** and **Decline** are the two actions. One press decides, and no inline
confirmation follows. Opening `/device` MUST NOT place initial focus on **Allow**, and pressing Escape MUST NOT decline the request.

In a Hosted Deployment, `/device` offers a quiet link back to the Deployment home.

The allowed state says the terminal is signed in and that the User can return to
the terminal and close the page, with a quiet link to the Sessions list. A code
the Space refuses gets a heading that says so and one line on how to get a new
code.

Declining says the terminal will not sign in and has been told, and offers no
action but a quiet return to the workspace. A code that was already used or has
expired leaves the page, because there is nothing left to decline.

Without a code, the page is an entry form: a heading that names the action, one
code field, **Continue**, a one-line caution about untrusted codes, and a
collapsed command for getting a code. The page keeps `/device?code=` in the
address bar until a decision, then replaces it with `/device`.

In a SingleOrigin Deployment, the Account section's quiet action opens that page in place: the dialog closes, no reload happens, and leaving returns to the workspace. In a Subdomain Deployment, it opens the root `/device` page.

A signed-out browser shows sign-in with one line naming the pending code and returns to approval after sign-in. The Account section keeps the CommandSnippet and a quiet action that opens `/device`; it holds no code field or approval control.

The Account section shows **Connect phone** while the Deployment reports that it can name a connect origin: a Local Space with an external origin, or a Hosted single-Space Deployment on its public origin.

The dialog shows the QR code, the phone's name and code while one waits, and Approve and Deny controls. It also accepts a code the User types, for a phone that started without the QR link.

A Local Deployment without an external origin says remote access is off and names `neha serve --domain <host>` and the desktop app as the ways to turn it on.

After the phone connects, the dialog says the phone is signed in and points to the Sessions list.

The Account security component lists the clients signed in as the User. Each Session shows its kind, name, sign-in time, last activity, and current-client marker. The list records no address, and revoking one closes its open Space sockets at once.

The Sessions list distinguishes loading, a successful response with an empty list, and a failed read. Loading and the ready-empty state each replace the rows with their own message. A failed read offers Retry and keeps the Account section open.

The User adds and removes Passkeys there. Registration offers an optional name, and the User can rename a Passkey later. The name follows [Identity's naming rules](../identity/product.md#signing-in).

Each row shows the name or the generic Passkey label, when the Passkey was added in the active locale, and its active Session count. A Passkey that signed in the current client also carries a Current session badge.

Rename changes the name in the row. Enter saves, Escape cancels and restores the displayed name, and a refusal keeps the draft and focus.

Removing a Passkey asks for inline confirmation. The hint states how many active Sessions will end and when the current client is among them.

Removal ends those Sessions at once. Removing the Passkey that signed in this client returns the User to sign-in immediately. The password still signs the account in.

The User adds an Authenticator there. Setup shows its secret as selectable text with a Copy control and says it appears only once. Confirming or dismissing setup clears that secret.

A failed copy leaves the secret available for manual selection.

The User signs one Session out there, or signs out everywhere after an inline confirmation. Signing out everywhere ends every Session, including the current client, and returns the User to sign-in. A client whose Session is removed stops at once and shows the sign-in screen, including a Session removed from another client.

The User changes their password there with the current password and a new one typed twice. The Control Plane ends the Account's other Sessions, and the panel says so while the current client stays signed in.

### Personal Usage

The Personal Usage section shows four summary metrics for the selected time range (`today`, `7d`, `month`, `30d`, `all`): total cost, cache savings, total tokens, and Run count.

The total cost carries a secondary line that splits Models and Computers. The section adds a Hosted Compute metric with runtime and session count when the Space runs Workers or holds compute history. A Local Deployment shows that metric with no rate or cost.

When the Space sets a monthly Member limit or holds Deployment credit, the section shows the combined progress and the next UTC reset time. An `All | Models | Computers` filter narrows every metric, trend, and breakdown to one kind.

The filter stays visible while the Space can run Workers or holds compute history, even after the reader narrows it. When the filter is `Models`, the Hosted Compute card and its legend are hidden; when it is `Computers`, the cache, token, and Run figures and the Model-scope legend are hidden.

Daily spend trends split Models and Computers, and the breakdowns cover Model, Bot, call kind, and Computer. The breakdowns separate Space-provided Models from Personal Models and note any unpriced calls.

The Computer breakdown gives each Computer's runtime, sessions, and cost, including the Default Computer and a deleted Computer under its saved name.

A total that covers only unpriced calls shows Unknown instead of `$0.00`. A total that mixes priced and unpriced calls shows the recorded amount with a plus suffix and keeps the unpriced call count.

While the combined remaining balance is low or spent, the Chat header area displays one dismissible quiet banner. When the Chat's Bot runs on a billable Hosted Computer, the banner also names a pause, a suspended Space, or a reached Computer owner's limit, whatever scope the Bot's Model uses.

### General

The General section holds the Space name, Space-wide policies, and emergency controls. Every User reads it; the Space Owner renames the Space there, and the Space Owner or an Admin changes the policies.

The Space Owner or an Admin sets First Bot, toggles Personal Providers for Members, and pauses or resumes all Automations there. A single-Member Local Space hides First Bot and Personal Providers.

Deployment-level registration mode lives in `/admin`, not in Space Settings. [Space settings](../space/product.md#settings) covers the Space policies.

### Space Usage and Limits

Only the Space Owner and Admins read Space Usage and Limits. It splits Space spend into Deployment Models, Space Models, and Hosted Computers, shows the Deployment credit balance when present, and warns about unpriced Space Models. A Local Deployment hides the credit, rate, and cost figures and shows runtime alone.

The Deployment credit card shows granted, spent, and remaining, with the spent amount split into Models and Computers. The Member table gives each Member a Models amount, a Computers amount with runtime, and a Total against the monthly limit; Personal Provider usage never appears.

[Billing](../billing/product.md#credits-and-quotas) owns the monthly limit and the credit balance these figures report.

A Space Computers table lists each Hosted Computer with its name, Default mark, owner, runtime, and cost. It holds no Chat, File, or conversation content.

The spend figure follows the same Unknown and plus-suffix rule as Personal Usage, and a Member row keeps its unpriced call count. The Models split and the by-Model table follow that rule too.

The Space Owner sets the default monthly Member limit and overrides any User. An Admin overrides Members only. No Personal Provider usage or spend ever appears here.

### Models

Models is one workbench for Space and Personal Providers. When the Space has more than one Member and Personal Providers are enabled, or when this User already holds a Personal Provider, a Space / My models switch separates the two lists. Without that switch the workbench shows the Space list alone.

A User's Personal Providers appear under My models, where the User connects, refreshes, prices, and removes them. A Personal Provider is visible only to its owner and works only on their private Bots. An Admin reads it as part of the same section but never changes another User's Personal Provider.

The Models section opens with one **Space default Model** card: the value, its abilities, and the thinking level the Space runs at, with the hosted credit when a Deployment funds the Space. The value is a real trigger that opens the Default Model picker.

A Space with no default says so and asks an Admin to choose one. Every Bot without a Model of its own uses this one.

Below it, **Connected** lists each Space Provider as a card: a monogram, the Provider's name, its state, how many Models it offers, its endpoint, and its protocol. A card opens in place into its Models.

Connecting a Provider when the Space already has a default Model never replaces that default. The Admin chooses a new default from the picker.

Its quiet menu keeps Test connection, Refresh Models, Edit provider, Pause or Enable, and Remove. A paused Provider keeps its Models in Settings but runs nothing until it is enabled again.

Edit provider opens one form for the name, endpoint, protocol, metadata vendor, and an optional replacement key. A blank key keeps the saved one. The endpoint and a replacement key commit in one command, so a Run never reads a new address with the old key.

Test connection uses the draft address, protocol, and key before Save. A blank key tests the endpoint with the saved key.

Test connection reports whether the endpoint answered, its latency, and how many Models it listed.

A refresh says whether it read the endpoint or local metadata. A Catalog or Named Provider notes that only metadata was refreshed and no network request was made.

The Provider that holds the Space default Model cannot be paused; choose another default first. Remove asks first, and its confirmation says that the Provider's Models and saved key go with it and that Bots using them fail their next request.

Each Model row shows its display name, its identifier when that differs from the name, and one compact capability line: context window, image support, tool calling, thinking levels, and rate. The name carries the default marker, and a deprecated Model says so.

A switch on the row pauses or enables that Model. A paused Model stays listed, leaves every picker, and is refused before a Run.

The default Model's switch stays disabled; the Space refuses to pause it.

Each card filters its list by **All (N)** or **Enabled (M)** (defaulting to **Enabled (M)** when some Models are paused), and offers **Enable all** and **Keep only default** for one batched write. The default Model stays enabled in every batch.

A custom Provider adds Models in place or removes one Model, with a confirmation. Add Model can fetch the endpoint's Model list with the saved key and append selected new names; manual identifiers remain the fallback. A removed Model cannot be the Space default, and the Provider MUST keep at least one Model that can call tools.

The row's gear opens the Model configuration dialog, and a Model that can call tools offers **Set as default** in place.

The Model configuration dialog edits one Model on one screen: context limit and max output with common presets, image and tool support, thinking levels, and pricing (`input`, `output`, and cache rates). Every field starts at its resolved value and says when the Admin already stated it.

**Save changes** sends one sparse `model_set` with the fields the Admin changed; a field returned to its inherited value is cleared with `model_reset`. **Restore defaults** clears every resolved override but keeps the row's pause switch. Opening the dialog writes nothing, and a change applies only to that Model.

Thinking uses the same sparse override model. **Inherit** clears the override, **Off** sends `ThinkingOverride::Disabled`, and **Custom levels** sends `ThinkingOverride::Mapping`.

Off sends no reasoning control, and a mapping MUST offer at least one level other than Off. An empty value on an offered level sends no reasoning control for that level.

The default Model's tools switch stays disabled and explains that the default Model MUST call tools; the Space refuses a write that would turn it off.

When the Space has Deployment hosted Models, the section lists them above Space Providers with their read-only prices and the remaining Deployment credit. A Deployment Model is read-only in Settings; only the Operator changes it.

**Quick add a Provider** shows the catalog's connectable Providers as a searchable grid of cards beside one **Custom endpoint** card. A search names the rest of the directory.

Choosing a catalog vendor opens the shared connection card with that vendor already chosen; Custom endpoint opens it in custom mode. [First run](#first-run) shares the same connection card.

**Add Provider** and [First run](#first-run) share one connection card with **Built-in catalog** and **Custom endpoint** modes. Built-in catalog is the default when it offers a connectable vendor; Custom endpoint remains available in either case.

Catalog mode leads with the connectable vendors as cards and a search field. Once a vendor is chosen, one summary line carries that vendor and **Change Provider**.

Entering an API key for a catalog vendor previews its live `/models` list through `provider_preview` with exact catalog metadata enrichment. When the endpoint exposes no readable listing, it falls back to the catalog list.

The summary line names the discovered Model count and default Model beside a collapsed **Choose Models** control.

Expanding **Choose Models** lets the Admin search and choose which discovered Models to enable. Unselected Models are recorded as disabled (`enabled = false`) via `enabled_models`, so they stay out of pickers and remain disabled across refresh. Leaving **Choose Models** untouched enables every discovered chat Model.

Catalog mode takes a vendor and an API key, with address, protocol, and thinking overrides under Advanced. The empty thinking choice reads `Medium (default)`; the Space then runs at Medium.

Every connection mode accepts an optional **Provider name**; a blank name uses the vendor's name or the endpoint's host. **Test connection** probes the entered key against the vendor's preset or the entered address before anything is saved.

Custom mode uses `provider_add` and requires an address, a protocol, an API key, and either a Model name or a discovery selection. Its optional **Metadata vendor** selector sits under Advanced and names the catalog vendor whose models.dev metadata the Models inherit.

A custom draft's **Test connection** reports a wrong key, an unreachable endpoint, or a missing `/v1` path with the address to adopt. Adopting the suggestion fills the address and keeps the entered key.

Only that selector enables catalog inheritance; the client never sniffs the URL to choose metadata.

When the address matches a catalog vendor's official address, Advanced says so and offers an explicit choice of that metadata vendor. The form does not select it without the Admin's action.

**Fetch available models** calls `provider_preview` with `discover: true`, the entered key, and the selected metadata vendor. The picker lists each discovered Model's identifier, display name, resolved limits, capabilities, and source.

An endpoint without a readable `/models` listing is reported as connected but unsupported, not as a failure. The form then offers the manual Model path, and the entered key stays.

The Admin narrows the list with search, selects all or keeps only the default, and chooses which Models to enable. Connecting with a subset sends `provider_add` with `discover: true` and `enabled_models` (recording unselected Models as disabled); connecting with all selected enables every discovered Model. There is no second confirmation step.

The manual Model path remains available behind **Enter Model IDs manually**; it accepts one or more identifiers separated by commas or line breaks. It sends sparse declarations; Advanced limits become overrides only after the Admin changes them.

The first named Model becomes the Space's default Model.

A failed connection keeps every entered value, including the API key, so the Admin can correct it. A successful connection spends the key, and a saved key is never displayed again. Switching modes or vendors clears the key.

The Models section notes that Personal and Space costs are estimated from Catalog or configured rates, and links to [Usage, billing, and quotas](../../docs/usage.md).

A Space with no Provider shows that empty state with the quick-add grid and the action that connects one.

The Models section shows the Catalog as one quiet line at its foot: the snapshot or cache in use, its freshness, its age, and how many vendors it names. Opening the line shows the source, fetch and check times, and the vendor and Model counts. [Model](../model/product.md#catalog) covers the Catalog.

An Admin refreshes the Catalog there. After a successful refresh, the section updates that state and the Catalog's connectable Provider choices to match the refreshed Catalog.

An Admin sets the Space's default Model through the Default Model picker in the Models section. The picker groups all connected Providers' Models by Provider and searches Model names, display names, and Provider names.

A Model that cannot call tools is unavailable for this choice. Catalog Models remain in the picker.

When no Model or Provider matches, the picker names the query and stays open.

Opening the picker moves focus to its search field. Up and Down move the active Model, and Enter chooses it and saves the new default.

Closing the picker returns focus to the Default Model control. Escape closes the picker before it closes the Settings dialog. [Model](../model/product.md#choosing) covers the default and what a Bot inherits.

### Members

The Members section lists the Space's Users and each User's role for every signed-in User. A loopback-only single-Member Local Space hides the Members section, and a Local Deployment omits the Operator badge. [Identity](../identity/product.md#roles) covers the roles.

On every Space, the Space Owner changes a User's role there and transfers the Space at the foot of the section. A User who is neither the Space Owner nor an Admin reads the list and changes nothing.

The section shows read-only Authenticator state in every Deployment. Operator Authenticator resets live in `/admin` → Accounts, and Hosted Operators see a quiet **Admin Console** link in the Settings navigation footer and roster menu.

### Invitations

The Invitations block lives inside [Members](#members) in every Space for the Space Owner and Admins. It lists each pending Space invitation, its uses, and its expiry, and lets the Space Owner and Admins create a single-use, multi-use, or unlimited Space invitation and revoke a pending one.

The Space invitation link and its QR code appear only in the answer that creates them; a client hides that one-time panel as soon as that Space invitation leaves the pending list. Another Admin's create or revoke reaches an open Members section as a secret-free event, so no client keeps copying a link the Space no longer offers.

A User who is neither the Space Owner nor an Admin sees no Invitations block. Your Spaces holds no Space invitation controls. Legacy routes naming `invitations` open Members when shown, or fall back to Preferences.

## Personal Computers

Settings → Personal → Computers lists the Computers the User added or created: Local Computers, Hosted Computers, and SSH Computers. On a Space that runs worker-backed Hosted Computers, the list starts with the Default Computer under a Default mark, and its row offers Wake and Stop alone with no rename, delete, reset, or sharing control.

Every other Space shows no Default Computer row, and [Computer](../computer/product.md) owns what a Computer is.

Each listed Computer shows its name, kind, sharing, status, and its Workspace when the Space knows one. A Local Computer also says what a Bot's shell runs as on it, and one that has not answered the Space yet says it waits.

The client shows a worker-backed Hosted Computer as Asleep, Setting up, or Awake; a Local Computer or a process-local Hosted Computer shows Online or Offline. A live Screen also offers Take control and I'm done. [Computer](../computer/product.md#worker-backed-hosted-computers) owns what a worker-backed Hosted Computer is.

An SSH Computer shows Ready, Connected, or Unreachable with the Space's reason. Only its owner sees the real reason; another reader sees only that the host could not be reached.

A worker-backed Hosted Computer also shows its awake time, kept current, its rate when above zero, and, while draining, that it stops soon and keeps its Files. A Local Deployment shows the awake time with no rate.

On a Space that runs worker-backed Hosted Computers, a User creates one there, naming it and choosing its sharing. The form shows the User's usage against the per-User Hosted Computer quota. It stops when either quota is full and names whether the User's or the Space's limit was reached.

A Member reads that quota hint and receives no quota control. A Space that runs none shows no create form; its empty list says to pair a Computer, and the section says Bots run on the Default Computer or a paired Computer.

The SSH Computer form is offered on every Space, as an advanced entry in the Computers section. It shows the host key's fingerprint before it sends a credential, and the User confirms the fingerprint first.

Pairing shows a CommandSnippet for `neha computer pair --space <origin>`, with `<origin>` replaced by the current Space origin. The User runs it on the Computer to add and enters the printed code.

A Hosted or SSH Computer's owner renames it in its row: Rename turns the name into an input, and Save sends the new name. Each worker-backed Hosted Computer row offers Wake while it is asleep and Stop while it is starting or awake, unless the Space keeps them awake.

Each Bot on a worker-backed Hosted Computer is a chip; choosing it opens that Bot's Chat and Screen. A Hosted Computer the User created with no Bot offers Delete, which asks for confirmation; on a worker-backed one this removes its Worker and its Workspace. The owner makes an exclusive Hosted Computer shared there.

An SSH Computer with no Bot offers Delete, and the confirmation says the stored credential goes with it. The Space refuses a Delete while a Grant or a Run still uses the Computer. The owner makes an exclusive SSH Computer shared in its row.

The owner grants one of their Bots use of a Local or SSH Computer from its row, and revokes that use there. A Hosted Computer offers no Grant.

On a phone, opening a worker-backed Hosted Computer's Bot replaces the Settings entry, so the system Back returns to the view before Settings.

The owner resets a Hosted Computer from the Personal Computers list. The reset asks for confirmation and names what it deletes. [Computer](../computer/product.md#keeping-files) covers the reset.

The owner revokes a Local Computer from the Personal Computers list. The revocation asks for confirmation, deletes the machine's credential, and disconnects it. The record stays offline with its Bots assigned and waiting; pairing again creates a new Computer.

[Computer](../computer/product.md#revoking-a-local-computer) covers revocation.

The Personal Computers list shows a Permissions block for a Local Computer that reports permission kinds. Before the Computer reports them, the block shows the unknown state; after a report it shows one row for each reported permission, naming the permission and its state. An empty report shows no rows.

The Computer reports each permission state. A User grants permissions in the system settings on that machine.

A Bot moves on its own details panel, between the Local, Hosted, and SSH Computers its owner owns.

## Space Computers

Only the Space Owner and Admins read Settings → Space → Computers. It shows the Space's per-User and per-Space Hosted Computer quotas and lets those roles change them. On a Hosted Deployment its header states the effective rate as an hourly amount or Free (`$0/hr`); a Local Deployment states no rate.

It also shows a read-only Hosted Computers list: each Hosted Computer, its owner, whether it is a Default Computer, its state, and its Bots. Only this section reads that inventory; Personal Computers never does.

A Member sees no such list. A row offers no rename, delete, or open.

An online or starting Hosted Computer offers Stop, which asks a second time; an always-on Space shows why Stop is off instead.

## Language

The client supports English (en-US) and Simplified Chinese (zh-CN).

A first visit follows the browser language. Standalone entry pages (sign-in, first-Account Host setup, Host entry, Desktop launcher, and terminal approval) and first-run Provider setup carry the language switch; the signed-in workspace places it in Settings → Personal → Preferences. The choice belongs to the browser and never changes the record.

Code, commands, and serialized values stay in English in both locales. The Chinese interface uses these product terms:

| English term | Chinese interface term |
| --- | --- |
| Provider | 模型提供商 / 提供商 |
| Model | 模型 |
| Catalog | 模型目录 |
| Custom endpoint | 自定义 API |
| API key | API 密钥 |
| Base URL | 基础 URL |
| Protocol | API 协议 |
| Context limit | 上下文窗口（Token） |
| Max output | 最大输出（Token） |
| Thinking | 推理等级 |
| Passkey | 通行密钥 |
| Vault | 凭证库 |
| Computer | 计算机 |
| Hosted Compute | 托管算力 |
| Compute usage | 算力用量 |
| Runtime | 运行时长 |
| Hourly rate | 小时单价 |
| Free (`$0/hr`) | 免费（`$0/小时`） |
| Automation | 自动化 |
| Group | 群组 |
| Chat | 聊天 |
| Run | 运行 |
| Session | 会话 |

Counts use the same translated term, such as 聊天 for Chat. Dates follow the active locale; times use a 24-hour clock in both locales.

## Accessibility

- Every control has an accessible name; focus is visible.
- A waiting Question or Approval is exposed as a status, not by color alone.
- Progress is stated as text: the count of done lines appears beside the bar, not by the bar alone.
- On a narrow viewport, controls meet the touch targets in [design-system.md](design-system.md).

## View states

Every surface distinguishes loading, empty, ready, and failed. An error states what failed and what the User can do next.

A brief disconnection stays silent while the client reconnects. If the connection stays down for three seconds, the client shows a non-blocking, non-focusing reconnect notice until the connection returns.

A failed command keeps the record the client already shows. An idempotent command that loses its connection or runs while the client is reconnecting is sent with the same command id, so the Space returns the original result instead of running it twice. A command that is not idempotent, and any terminal error, is not retried silently.

## Gaps

- Remote keyboard and mouse control requires a worker-backed Hosted Computer. Windows and macOS Local viewing still need physical-machine verification across lock and permission changes.
- Per-permission Check again and Open system settings controls remain unimplemented.
- Typing Chinese or another composed script into a controlled Screen is not yet available. The panel sends the keys a keyboard sends and ignores a key while an input method composes it.
- An installed client's launch screen uses the web app manifest's one light background, because the browser draws it before the client runs and reads the stored theme. A reader who chose Dark MAY see a light launch frame before the first paint.
- A preference chosen in one tab of the client does not repaint another tab that is already open; the other tab takes the choice the next time it opens.
- **Spaces** belongs to one computer: another device adds its Spaces again.
- Your Spaces opens no Space automatically; an Account chooses **Open** for each Space, including a quota-0 Account that belongs to one.
- A User cannot hide a Bot from the roster yet.
- A Group's member sheet opens no Bot details panel yet.
- Standalone solo or shared Boards with Board-owned Canvas, Outputs, Grants, and Archive controls are not yet implemented in the client; the client currently shows Boards attached to Groups.
