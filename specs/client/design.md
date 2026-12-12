# Client

[product.md](product.md) states what the client shows. This document states the boundaries the Space and the client keep. [design-system.md](design-system.md) states the UI/UX design that implements that behavior.

## Authority

Owned by client. The Control Plane or Space serves the client, and the command surface carries every Space action except the transfer of a File's bytes. Account operations use the Control Plane's HTTP surface.

## Laws

1. A browser client reaches a Space through the Space's origin. A Subdomain Space without a Space credential MAY pass through the root `/login` and `/__auth`; a SingleOrigin Space uses the shared Host Session directly.
2. The Space serves client files only from the configured client directory, and a File's bytes only from its File store.
3. A same-origin request carries the session cookie; a foreign origin requires a Bearer token.
4. The Host Session cookie is `HttpOnly` and `SameSite=Strict`, and it uses one name for each browser origin as [Space](../space/design.md#dual-origin) states. A SingleOrigin Deployment uses it for the Control Plane and default Space; a Subdomain Deployment adds a host-only Space credential after `/__auth`.
5. The client holds no second copy of the record; the Space's record is the source of truth.

## Serving

The Control Plane or Space serves the built client from a directory. The directory is set with `--ui` or `NEHA_UI_DIR`; otherwise it searches `ui/dist`, `<executable-dir>/ui`, and `<prefix>/share/neha/ui`.

A Local Space listens on `127.0.0.1` and serves the browser client from a hostname stable for its home, under `.localhost`. A Local Space MAY also serve one external HTTPS origin through a TLS proxy; [Space](../space/design.md#dual-origin) states the routing, cookie, HSTS, and Content Security Policy rules for both origins.

A Hosted Deployment sits behind a trusted TLS proxy that forwards to loopback. `SingleOrigin` uses one public origin; `Subdomain` uses the root domain and `<address>.<domain>`. The public origin is named by `NEHA_PUBLIC_URL`, a full `https://` origin, or by `--domain`/`NEHA_DOMAIN`, a host with an optional port.

A Hosted Deployment's configured public origin is its only browser origin.

Each browser origin is a browser hostname. The listener accepts a `Host` and `Origin` only for an origin it serves, and a proxy MUST preserve the original `Host` and `Origin` and terminate TLS. The Space still listens on loopback only.

Cache rules keep the shell fresh and content-named assets immutable.

Without a public origin, the browser client uses its local hostname over `http`. An Origin is accepted only when it names the request's own host with the scheme the Space serves.

A path that does not name a file returns `index.html` for a Space or SingleOrigin Control Plane page, except Hosted SingleOrigin `/admin` which returns `host.html` for Operator controls. A multi-Space root returns `host.html` for sign-in, Your Spaces, Account security, and Operator controls. Both entry points import the same authentication and Account security components.

The build also carries the desktop shell's local pages. A missing or escaping entry point is a start error, not a partial page.

The build stamps the client's release identity into `index.html` as `neha-build`: the package version plus a digest of the entry point and every other built file, so stable boot resources count as well as content-named assets.

The Space reads the identity from the entry point it serves and reports it in the WebSocket hello; a protocol rejection names it too. Both fields are optional on the wire, so an older peer compares nothing.

A page whose protocol the Space refuses is terminal: it sends no command, schedules no reconnect, and runs no refused-session probe. Its only path forward is loading the build the Space serves.

`/api/shell` serves the current entry point under `/api`, which the client's worker never answers. An explicit reload reads it, verifies the shell, and navigates; the app restores the reader's route from the query before rendering. Ordinary navigations keep the cached shell and refresh it behind the page.

The Space service worker MUST NOT serve or cache server-owned pages (`/host.html`, `/admin`, `/device`, `/login`, `/connect`, and Control Plane routes) through the Space `/` shell cache. Same-origin navigations to them pass straight to the server.

The Space does not serve its home directory or any file outside the client directory, except a File's bytes from the File store. A client directory that contains the Space home, or sits inside it, is a start error.

## Subagents

Subagent status is a projection: `ChatView.background`, `ThreadSummary.background`, and `ApprovalView.subagent_title` name active child work.

A client command does not create a Subagent or send it a Message; the parent Bot is the only actor that starts or steers one. An authorized User MAY read and stop one through `subagent_list`, `subagent_show`, and `subagent_stop`. A client that does not know the fields ignores them.

## Notifications

The installed browser client subscribes each device to Web Push only after the User enables notifications there.

It asks the Space for the VAPID public key, subscribes with `userVisibleOnly`, and posts the endpoint and keys to the Space. On a later open it posts an existing subscription again, so the device and the Space agree after either one lost the other.

The control waits a bounded time for the service worker and offers a retry when it cannot become ready.

On iOS and iPadOS, the client MUST NOT request notification permission outside an installed Home Screen app. It shows the Add to Home Screen prerequisite instead.

The Space stores a subscription with its account, the session that registered it, and the endpoint's encryption keys, in the Space database. The VAPID private key lives with the Space's sealed secrets and MUST NOT rotate silently: every subscription is bound to it.

Delivery reads the account's live sessions, so a device whose session was ended receives nothing, even while its browser is closed.

A subscription the push service reports as gone is removed. The Space sends Web Push only for a Notification that [Notification](../messaging/notification/product.md#what-starts-a-notification) starts. It applies the User's mutes and Active leases and sends none for progress.

The service worker shows the Notification, localizing only the body. The payload names what happened and who caused it: Bot work names the Bot, and `@` addressing names the sender. It carries no token or work content.

The payload carries a same-origin URL with the Chat, Group, or Board, the reply Message or request Card, and the Thread for a Group or Board. A Question Notification names its Question Card.

A Notification click focuses an existing client and navigates it to that URL; with no client it opens one.

Turning notifications off removes this device's subscription.

The Electron desktop shell uses native notifications instead of Web Push. Its page reports the completion, failure, and waiting events it receives, while the window is not focused, and the shell's main process draws one native notification.

The payload carries the Bot name and what happened, never work content; the page applies the User's Bot, Group, Board, and Space mutes first. Choosing the notification focuses the shell and opens the named Chat. This path sends no `@` address notice and keeps no lease, and the shell asks for no browser push permission.

### Active lease

The desktop client renews an Active lease at a bounded interval while its window is visible and focused and the User has interacted recently. The renewal interval MUST be shorter than the lease lifetime.

The client reports only the open Chat, Group, or Board, never Message, Card, or work content.

The Space keeps accepted leases until their deadlines. A lease expires after a bounded period without renewal. The client stops renewal when the User stops interacting, the window is hidden or loses focus, or the client disconnects.

The Space alone decides push suppression for each Notification. The page and service worker MUST NOT repeat that decision; [Notification](../messaging/notification/product.md#desktop-activity) owns the rules and boundaries.

Lease reports create no Record.

## Release identity and distribution

The `[workspace.package].version` in `Cargo.toml` is the release version authority. A Stable tag MUST be `vYYYY.M.N`, a Beta tag MUST be `vYYYY.M.N-beta.K`, and either version MUST equal that workspace version.

`YYYY` MUST be between 2026 and 2214, `M` between 1 and 12, `N` between 0 and 999, and `K` between 1 and 98, with no leading zeros.

Desktop packaging MUST inject the workspace version into `extraMetadata.version`. Nightly packaging MUST use `0.0.<N>-ci.g<sha7>`, where `N` is `GITHUB_RUN_NUMBER` from 1 to 65535 and `sha7` is the first seven characters of `GITHUB_SHA`; without CI it MUST use `0.0.0-ci.local`. A Beta build MUST package the workspace Beta version and use the Beta update channel.

The nightly workflow MUST pass that version name as `NEHA_ANDROID_VERSION_NAME` and `N` as `NEHA_ANDROID_VERSION_CODE`.

Android MUST receive the same workspace version as `versionName`. Its `versionCode` MUST be `(YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P`, where `P` is `K` for a Beta and `99` for a Stable release, and MUST remain a positive signed 32-bit integer.

The formula stays strictly increasing through `N = 999` and `K = 98`, and every Beta code stays below its Stable code.

The release workflow MUST validate the tag and workspace version before it creates a draft. It MUST keep the release draft until every platform job succeeds and every required asset is present.

| Platform | Required release assets |
| --- | --- |
| Windows | `Neha-Setup-<version>.exe`, `Neha-Setup-<version>.exe.blockmap`, `latest.yml` |
| Android | `Neha-<version>-release.apk`, `android-latest.json` |
| Linux | `neha-v<version>-linux-x86_64.tar.gz`, `neha-v<version>-linux-x86_64.tar.gz.sha256` |
| Containers | `neha-worker`, `neha-space`, `neha-supervisor`, `neha-supervisor-k8s` in GHCR |

Publishing MUST change the draft to published in one transition. A Beta MUST publish as a prerelease with `latest` false; a Stable MUST publish as not a prerelease, with `latest` set only when it is the newest Stable release.

Missing Android signing secrets MUST fail the release job, and a debug APK MUST NOT substitute for the signed release APK. The nightly workflow MUST upload only Actions Artifacts.

Container images MUST carry the immutable `<version>` tag. A Beta MUST also move `:beta`; a Stable MUST also move `:latest`, and MUST move `:beta` only while no newer Beta exists.

## Desktop host

The desktop shell serves the same built client. A private `neha://ui` protocol
serves the start page and the Spaces page from the client directory; no remote
content is loaded there. Those two pages are the only trusted pages.

### Shell update boundary

`electron-updater` owns the Desktop update feed, download, SHA-512 verification, and NSIS handoff. `latest.yml` is its distribution manifest, and the shell MUST NOT provide a custom feed URL, a second downloader, or a second manifest.

A packaged non-nightly build is update-capable; an unpackaged or nightly build MUST disable automatic checks. `autoDownload` MUST be `true` on the Stable track and MAY be `false` on the Beta track, where an update is offered before it downloads, and `autoInstallOnAppQuit` MUST be `false`.

Only `neha://ui` pages MAY receive updater IPC. A remote Space page, Deployment Root, or provider page MUST receive no updater capability, and the shell MUST NOT inject update code into remote content.

Before `quitAndInstall(true, true)`, the shell MUST complete this order:

1. Enter `Installing` and stop further checks.
2. Await `cleanup()` until the Local Computer, the local Supervisor, and the bundled sidecar have exited, with a 15-second limit.
3. Copy only `<spaceHome>/db/neha.sqlite3`, `neha.sqlite3-wal`, and `neha.sqlite3-shm` when present into `<userData>/space-db-backup.tmp/`.
4. Atomically replace `<userData>/space-db-backup/` with the completed temporary backup.
5. Set `quitting` and `cleanupDone` so `before-quit` permits the quit, then call `quitAndInstall(true, true)`.

A child-process timeout or backup failure MUST abort installation and restore `Ready`. The shell MUST NOT copy `<spaceHome>/blobs/` or the rest of the Space home.

### Space views

A multi-Space Deployment root loads in a separate remote view. The root view is untrusted, gets no Space-list access, and creates no saved Space entry. A SingleOrigin Deployment uses its Space view for Control Plane pages and opens no root view.

Only a trusted page reads or changes the saved Space list. A Space page loads
over its own origin with the same sandbox and no Node integration. It gets
exactly these twelve methods and never the list:

| Method | What the Space page gets |
| --- | --- |
| `openSpaces(rect)` | Opens the Spaces page beside the chip, whose rectangle `rect` is in CSS pixels |
| `getSpaceLabel()` | Resolves the label of the Space on this computer |
| `localComputerId(candidateId?)` | Resolves the Computer id only when a saved pairing names this same Space and, when given, the candidate |
| `pairLocalComputer()` | Asks the main process to pair this machine with the Space this page shows, after a native confirmation. Resolves with the one-use code, never the pairing token or polling secret; `cancelled` means the User declined |
| `onLocalComputerCode(callback)` | Calls back with the one-use code of a pairing started from the native menu, and returns a function that ends the subscription |
| `onLocalComputerState(callback)` | Calls back with the shell's terminal pairing state; `connected` follows a successful pairing-table write, saved-Space update, and daemon start, and `failed` is retryable |
| `onSpaceAttention(callback)` | Calls back with the number of Bots waiting in the other Spaces, and returns a function that ends the subscription |
| `hostedRoot()` | Resolves the normalized deployment-root origin for this Space, or `null` when no same-deployment root can be derived |
| `openYourSpaces()` | In a multi-Space Deployment, opens that root in the root view and resolves `{ok:true}` or `{ok:false,message?}`; in SingleOrigin, resolves `{ok:false}` |
| `notify(payload)` | Shows one native notification naming what happened; the payload carries no work content |
| `onNotificationOpen(callback)` | Calls back with the Chat and optional Message when the User opens a notification, and returns a function that ends the subscription |
| `onOpenPhoneConnect(callback)` | Calls back when the shell's **Connect phone…** action asks this Space to open its Connect phone dialog, and returns a function that ends the subscription |

The shell exposes these methods only to a page whose origin belongs to a saved
Space. A Space page learns no other Space's name or address. Until the saved
list loads, `getSpaceLabel()` resolves the Space's host.

### Local Computer pairing

A Space page is untrusted content. It MUST NOT pair the machine as a Local
Computer, or start or stop one, without the main process.

`pairLocalComputer()` accepts no Space URL. The main process derives the Space
from the view that called it and shows an operating-system confirmation naming
that Space's origin and the Workspace path before it sends anything.

A confirmation from the native **Local Computer** menu follows the same rule
for the active Space. A declined confirmation sends no request and writes no
pairing.

The main process generates the pairing token and polling secret, keeps them in
memory, and sends them only in the pairing request body to
`<space>/api/computers/pair`.

The renderer receives only the one-use code, which the signed-in Space approves
through the command surface. The main process polls
`<space>/api/computers/pair/<device>` until the Space approves the machine or
the code expires. The Space page learns the shell's terminal state from
`onLocalComputerState`; Connected follows a successful table write, saved-Space
update, and daemon start, and Failed is retryable.

Pairings live in `<userData>/computer/computer.json`, version 2. The CLI is the
only writer: `neha computer pairings --json` validates and prints the table
without tokens, while `pairings apply` and `unpair` re-read and write under
`<config>/computer.json.lock` with a same-directory `0600` temporary file,
flush, and rename. The shell never writes the table itself.

A missing token, a non-origin URL, a mismatched key, an overlapping or
symlinked Workspace, or a record with invalid types refuses the whole table
rather than one row.

A Local Space's key is `http://neha-<hash>.localhost` with the changing port
removed; every other Space keeps its whole origin. Before starting a Local
Space's daemon, the shell asks the CLI to refresh that record's `space_url` to
the origin the new start serves; a missing record is a failed start, never a
silent skip.

The Local Space keeps `<userData>/workspace`. A Hosted Space gets
`<userData>/workspaces/<slug>`, a sibling root, never a directory below the
Local Space's. The shell refuses two Workspaces that are equal or contain one
another, comparing path segments rather than string prefixes.

One controller per Space owns that Space's daemon, pairing request, login
watcher, driver state, and status. The menu, tray, and updater read every
controller.

Removing a Space stops its controller and forgets its pairing entry without
touching another Space. An update install quiesces every controller.

The trusted Spaces picker also reads the deployment root it can open and opens
that root in the root view. Its current Space's root comes first; a root the
shell recorded earlier is the fallback. Both answers come from the shell's
saved model, never from a claim a renderer makes.

The root view shares the Electron session, so one host-only root Host Session serves that Deployment's root pages and catalog reads. The root view never becomes a saved Space or the last Space.

At most four Space views stay alive. The root view is separate and does not
consume this limit.

Each Space the shell opens gets a view of its own,
and a view other than the active one is detached from the window. Its page keeps
running.

A fifth Space destroys the view used longest ago, other than the active one. A
destroyed Space loads again when the User returns to it, and its session cookie
keeps the sign-in.

A Space page writes its waiting count into `document.title` in the shape
[product.md](product.md#the-desktop-entry) states for the window title. The
shell parses the count and keeps it for the chip and the Spaces page.

The shell starts the bundled Deployment only for the Local Space. Every other Space loads over its own `https://` origin, or a loopback `http://` origin for development. The shell opens no sidecar for them.

A root view MUST stay on its deployment-root origin. Its only cross-origin
navigation is a same-deployment Space `/__auth` URL with exactly one nonempty
`code`, no fragment, no userinfo, and the same validated deployment root.

A Space page MUST NOT navigate outside its Space's origin. The exceptions are
the narrow loopback-to-canonical-`*.localhost` redirect, the deployment root's
`/login` view that names that Space, the root's Your Spaces view, and an
invitation route the User pasted after the check below.

The shell opens that root page in the root view rather than in the Space view.

A validated handoff opens the saved Space at its `/__auth` URL. The saved entry
keeps the Space's root URL, and the code enters neither the saved model nor
logs.

Every return from the root view to a Space synchronizes the Account catalog and
refreshes the launcher and Spaces lists. A failed return performs neither.

Only a deployment root the app recorded itself is queried with the root Session;
a root inferred from a saved Space is never queried, because cookies ignore ports.

**Remove** removes the saved entry and clears the Space cookies visible for its origin. In a multi-Space Deployment it keeps the root Host Session, and it never leaves or deletes the Space.

The shell MAY read the local Space's `HttpOnly` cookie from its own Electron
session to ask the Space for a Local Computer ticket after sign-in. It sends the
ticket to the bundled CLI over loopback. It MUST NOT expose the token to a page.

### Trusted launcher bridge

The trusted launcher's `nehaDesktop` bridge carries only these members. A root page gets none of them, and a Space page receives only `setLocale` from this table alongside its own narrow Space bridge.

| Member | What the trusted page gets |
| --- | --- |
| `chooseLocal(useLocalComputer)` | Starts the Local Space. Enables this machine's fenced Local Computer by default unless the caller passes `false` |
| `connectRemote(url)` | Adds the Space at `url` to the saved list and opens it |
| `platform` | The shell's `process.platform` |
| `remoteAccess()` | The saved Remote Access configuration plus the Local Space's origin and running state |
| `setLocale(locale, options)` | Persists the allowlisted interface language (`en-US` or `zh-CN`) and refreshes native menus and the tray; Space pages also receive this method |
| `setRemoteAccess(config)` | Validates and saves the configuration, then restarts the Local Space when the change needs it; a refusal carries the User-facing message |
| `testRemoteAccess(origin)` | Probes one external origin from the main process and reports the latency or the failure class |

The desktop shell starts no local container Supervisor; isolated worker-backed Hosted Computers belong to server deployments. Legacy `isolatedComputers` fields in saved `desktop-space.json` files are ignored on read.

### Remote access

The trusted launcher and the menu own Remote access settings. The Space page's bridge has no member that reads, changes, or probes them.

| Field | Contract |
| --- | --- |
| `enabled` | Whether the Local Space serves an external origin; off by default |
| `externalOrigin` | The canonical external HTTPS origin, `https://<host>` with no path, query, fragment, credentials, or loopback host |
| `port` | The loopback port, an integer from 1024 to 65535, default `7337` |
| `preventSleep` | Whether to keep the computer from suspending while Remote access runs; on by default |
| `trustedProxies` | The comma-separated proxy list passed as `NEHA_TRUSTED_PROXIES`, default `127.0.0.1,::1`; an empty list trusts no proxy |

While enabled, the shell MUST start the bundled Space with `--port <port>` and the external origin, and it MUST set `NEHA_TRUSTED_PROXIES`. While disabled, it MUST start with `--port 0` and set neither variable. A bind failure MUST open a native dialog that names the port and offers the Remote Access settings; the shell MUST NOT choose another port.

`testRemoteAccess` MUST send an HTTPS `GET` to `<origin>/healthz` from the main process with a five-second timeout. It MUST map a certificate failure to `tls`, a `3xx`, `403`, or `404` to `host`, a timeout to `timeout`, and a DNS, refused, or unreachable answer to `unreachable`.

The shell MAY keep the computer awake with Electron's `prevent-app-suspension` only while `enabled`, `preventSleep`, and a running Local Space all hold. It MUST release the blocker when any stops holding or the app quits.

The native menu MUST show `Remote Access: Off` with **Remote Access Settings…** while off, and `Remote Access: On (127.0.0.1:<port>)` with **Connect Phone…** (when a Local Space is saved), **Remote Access Settings…**, and **Turn Off Remote Access** while on.

The tray folds those actions into a status-titled submenu and omits it when no Local Space is saved and Remote Access is off.

**Connect Phone** MUST focus the Local Space and send `desktop:space-open-phone-connect`, or load the Local Space with `#connect-phone` when its window is closed. Either way the client opens Settings → Personal → Account and the QR dialog.

## Android updates

`android-latest.json` is the Android distribution manifest. It MUST contain exactly the following fields and no `url` field.

| Field | Contract |
| --- | --- |
| `version` | A Stable `YYYY.M.N` or Beta `YYYY.M.N-beta.K` CalVer version without a prefix or leading zeros |
| `versionCode` | A positive integer from the [release formula](#release-identity-and-distribution); an update also requires it to exceed the installed code |
| `minSdk` | A positive integer; the device SDK MUST meet or exceed it |
| `apk` | `Neha-<version>-release.apk`; the embedded version equals `version` and has no leading zeros |
| `size` | The exact APK byte count, greater than zero and no greater than 128 MiB |
| `sha256` | The lowercase hexadecimal SHA-256 digest of those exact APK bytes |

The release job MUST compute `size` and `sha256` from the APK file. The client MUST reject missing, extra, mistyped, or inconsistent fields before it downloads the APK.

The client MUST construct the APK URL as `https://github.com/suraciii/neha/releases/download/v${version}/${apk}`. It MUST follow only HTTPS redirects and MUST NOT accept a download URL from the manifest.

`BuildConfig.UPDATE_CHANNEL` MUST default to `stable` for release builds and `debug` for debug builds. `NEHA_ANDROID_UPDATE_CHANNEL` MAY override that default for a test build. Only a non-debuggable build on the `stable` or `beta` channel MAY check automatically.

A Beta install starts with the receive-Beta preference on and a Stable install starts with it off. While it is on, the shell scans the Releases feed for the greatest published Beta or Stable version. While it is off, it reads only the Stable `latest` manifest; a 404 before the first Stable release means no update.

The shell MUST stream a confirmed download into the app-private `cacheDir/updates/` directory. It MUST enforce both the manifest size and the 128 MiB limit while writing, and it MUST compute SHA-256 over the received bytes.

A size or digest mismatch MUST delete the failed APK and partial file. The shell MUST rename a `.part` file to its final name only after both checks pass.

The shell MUST install through a `PackageInstaller` session in full-install mode. On API 34 and later it MUST request update ownership. On API 26 and later it MUST obtain the User's unknown-app installation permission before it submits the session.

The status intent MUST name the app package explicitly, and its receiver MUST be non-exported. Any mutable `PendingIntent` MUST be explicit and package-scoped.

The shell MUST NOT expose an APK through `FileProvider` or `ACTION_VIEW`. The Space and authentication WebViews MUST have no updater JavaScript interface or Capacitor bridge; only the app-owned chooser MAY reach native update controls.

## Android scanning

The chooser shell, and only it, can scan a QR code. The Space WebView MUST keep receiving no native interface.

The scanner MUST use an on-device CameraX preview with the ZXing core library and decode `QR_CODE` only. It MUST request the camera when the User taps the scan action and MUST leave typed entry unchanged when the permission is refused.

A scanned string MUST pass `SpaceAddress.parse` before it reaches the Space WebView. That rule MUST keep a `/connect?pair=…` path and query, or an invitation path and fragment, and MUST extract the origin exactly as typed entry does.

The Android app MUST NOT depend on Google Play Services.

## Settings discovery

Every client reads `GET /api/host/config` for Control Plane capabilities and unauthenticated `GET /api/space/bootstrap` on a Space origin for Space bootstrap facts. The client MUST NOT infer them from the hostname, Space count, or a `hosted` field in `space_settings`.

| Field | Contract |
| --- | --- |
| `initialized` | Whether the Deployment has completed first-Account setup |
| `ux_mode` | `single` or `multi` |
| `address_mode` | `single_origin` or `subdomain` |
| `require_email` | Whether Hosted email is the required Account identifier |
| `email_delivery` | Whether the Deployment can send verification and reset codes |
| `initial_credit_enabled` | Whether the Deployment's configured one-time initial credit is nonzero; verification unlocks it when email delivery is configured |
| `passkey_enabled` | Whether the authentication origin supports passkey ceremonies |
| `external_providers` | The configured external identity providers, each with `id`, `kind`, and `display_name`; empty on a Local Deployment |
| `password_login` | Whether the Deployment offers password sign-in |
| `default_space_id` | The default Space identifier, or `null` when none exists |
| `space_name` | The default Space's readable name, when one exists |
| `root_origin` | The Control Plane's authentication origin |
| `external_origin` | The canonical external HTTPS origin; absent when remote access is off, and never present on a Hosted Deployment |
| `deployment_mode` | `local`, `standalone`, or `cluster`; absent means a Hosted Deployment |
| `connect_enabled` | Whether the Deployment can name a stable `/connect` origin; absent means no |

The sign-in view MUST render one provider button for each `external_providers` entry, in the answer's order. An empty list MUST render no external control, and `password_login` false MUST hide the password form, the registration form, and the forgot-password link.

`root_origin` names the origin the request reached, so a remote client never receives the loopback listener's address. A link meant to be shared, including an invitation or a Space listing, names the external origin when the Deployment serves one. `GET /api/host/config` omits retired duplicate fields (`email_verification`, `origin`, and `mode`).

`GET /api/space/bootstrap` answers unauthenticated on every Space origin with `Cache-Control: no-store` and carries only Deployment topology fields. It MUST NOT carry `space_id`, `space_name`, or Account or Member data.

| Field | Contract |
| --- | --- |
| `ux_mode` | `single` or `multi` |
| `address_mode` | `single_origin` or `subdomain` |
| `deployment_mode` | `local`, `standalone`, or `cluster` |
| `root_origin` | The Control Plane's authentication origin for this request |

The client selects navigation and Account security placement from `ux_mode` and `address_mode`. A Subdomain Space renders Account security forms only at `root_origin`.

The client shows **Connect phone** only while `connect_enabled` is `true`. The answer and every remote-facing answer MUST NOT reveal `NEHA_TRUSTED_PROXIES`, a listener port, a host path, or tunnel details.

Every signed-in User reads `space_settings` for Space settings and the Space's directory name. A refused name read yields `null` without failing the Settings policies, and the client falls back to the host.

## Navigating between a Space and its Deployment

A Space page learns its root from `GET /api/space/bootstrap` (and `/api/host/config` in `SingleOrigin`); it reads no other Space's name or list. A Subdomain Space page MAY leave its origin for that root in exactly three cases: **Your Spaces**, the root's `/login` view that names this Space, and a checked invitation route.

One rule checks pasted invitation links, and the Space menu and Your Spaces both
call it. It accepts only an `http(s)` URL on the deployment root, with the path
`/space-invite` or `/invite` and a nonempty fragment token, and completes a
relative path with the root.

A query, a foreign origin, or an unknown path is refused in the page with one
actionable line. The client never navigates to a foreign origin.

## Sessions

Joining and signing in set the Host Session cookie. In `SingleOrigin`, that one cookie authenticates both `/api/host/*` and the default Space with `SameSite=Strict` and no `/__auth` handoff.

In `Subdomain`, the root holds the Host Session cookie and a Space receives its own host-only credential through `/__auth`. A Space credential grants only that Space and remains tied to its Host Session.

The `Authorization` header remains for the CLI and other native clients. The browser client does not use it.

## Account security

The multi-Space root Account page and a Single-Space Deployment's inline Account form offer the email change flow. It asks for the new address and, when the Account has them, the current password and the current Authenticator code.

When the Deployment delivers email, the flow then asks for the six-digit Email code sent to the new address. A Deployment that cannot deliver email changes an unverified address directly and answers the updated Account, so the client refreshes the Account after every request.

A Local Deployment offers no email change and hides the flow.

## Browser connect

`/connect` is a Space page the server owns, like `/device` and `/login`. It names the Space from `space_name`, falls back to the configuration's `domain`, and uses `Neha` when the configuration is unavailable. The service worker passes it to the server and never answers it from the shell cache.

The page sends `POST /api/host/connect/start` with the `pair` query value when one is present. It polls `POST /api/host/connect/{device}/poll` at the returned interval until the answer is `approved` or `denied`.

The page MUST NOT create, read, store, or log a Session token. The poll's session cookie is `HttpOnly`, and the page learns the outcome from the JSON answer alone.

A signed-in browser leaves the page for `/`. A request that expires, is denied, or cannot reach a Local Space shows that state with Retry and a link to `/login`.

The Settings dialog calls `POST /api/host/connect/pair` and polls `GET /api/host/connect/pair/{nonce}`. It approves and denies with the `POST /api/host/devices/approve` and `POST /api/host/devices/deny` requests the `/device` page uses, after `POST /api/host/devices/preview` names a typed code's client.

The successful state offers the dismissible home-screen hint unless the page is already installed or notifications are granted. The hint stores no Record and sends no command.

## Pages

A Page Card carries only the Page identifier and the version its Message showed. The client reads the Page's current metadata when it shows the Card and requests the HTML only when the reader opens it.

The Page HTML is a separate authorized response, never part of the record or the client's own document. It is rendered in an iframe with `sandbox="allow-scripts"` and no same-origin, forms, popups, or top-level navigation. The route carries a policy that forbids network loads and access to the Space.

The client does not insert Page HTML with `innerHTML` or `srcdoc`. A failed or unauthorized content request shows the unavailable state and keeps no title or bytes.

## Library

The Library tab reads one Bot's Pages and delivered Files through `page_library`, and a Board's Outputs view reads that Board's Pages and delivered Files. The Space applies Page access and source Chat, Group, or Board access before it answers, so the client never filters an unreadable item out of a response.

A Page row opens the Page viewer at the current version. A File row links to the File's authorized download route and keeps no bytes in the client's state.

The Library holds no new record. Its pins are a client preference keyed by account and Bot, and they send no command.

## Group view preference

The client stores each Group's selected `Stream`, `Threads`, or `Canvas` view in localStorage, keyed by Space and Group. The default is `Stream`. The preference sends no command and creates no Record.

## Stylesheets and icon assets

Each entry point (`index.html`, `host.html`, `desktop.html`, `spaces.html`) imports one shared base layer (cascade order, tokens, reset, and primitives) before any surface module. An entry point loads only the surface stylesheets it renders, and optional heavy surfaces such as the live Screen viewer load their stylesheet with their dynamic module.

Client asset checks enforce these technical invariants:

- Stylesheet cascade precedence MUST follow one declared CSS layer sequence (`reset`, `tokens`, `primitives`, `shell`, `pages`, `overrides`) rather than import order or specificity escalation.
- Stylesheets MUST NOT reference undefined custom properties, and static checks verify the visual floors owned by [design-system.md](design-system.md).
- Client icon names MUST match the single SVG sprite inventory (`ui/public/sprite.svg`) at compile time and in tests.

## Fault isolation

The client MUST wrap top-level route surfaces and modal dialogs (including Settings) in rendering error boundaries. An unexpected rendering fault in one surface displays an inline recovery view and MUST NOT halt the rest of the client shell.

## Limits

The client has one command connection. It loads its view, then follows the record from a cursor. A reconnect resumes from the last cursor; a cursor the Space can no longer serve gives the client a fresh snapshot.

The model reply is not streamed. The client shows the working state for the duration of the Run, driven by record events as well as the command result.

## Message Markdown

A Bot Message's text stays the record's source. The client parses it into mdast with micromark and GFM, then renders a whitelist of nodes to Solid elements; no HTML string, `innerHTML`, or `srcdoc` carries the text into the document. Raw HTML and images render as text, and a link uses the shared external-link policy.

The renderer bounds one Message's text length, node count, and nesting depth. A Message over a bound, or one the parser cannot read, falls back to the literal text bubble.

The parser and Markdown components add at most 60 KB gzip to the built client. A change above that budget needs a new decision rather than a quiet dependency.

The record, wire, and Space keep no parsed form. Search results, roster previews, and notification bodies keep the source text rather than rendering Markdown.
