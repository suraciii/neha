# Client

[product.md](product.md) states what the client shows. This page states the boundaries the Space and the client keep. [design-system.md](design-system.md) states the UI/UX design that implements that behavior.

## Authority

Owned by client. The Space serves the client, and the command surface carries every action a client takes except the transfer of a File's bytes.

## Laws

1. A browser client reaches a Space through the Space's origin. A browser without a Space session MAY pass through the deployment root's `/login` once before the root hands it back to that Space.
2. The Space serves client files only from the configured client directory, and a File's bytes only from its File store.
3. A same-origin request carries the session cookie; a foreign origin requires a Bearer token.
4. The session cookie is `HttpOnly`, and its name is unique to the Space's home. It is `SameSite=Strict`, except that a delegated HTTP deployment uses `SameSite=Lax` so the root's top-level handoff return carries it.
5. The client holds no second copy of the record; the Space's record is the source of truth.

## Serving

The Space serves the built client from a directory. The directory defaults to `ui/dist` and can be set with `--ui` or `NEHA_UI_DIR`.

A Space without a public origin listens on `127.0.0.1` and serves the browser client from a hostname stable for its home, under `.localhost`. The session cookie is host-only on that hostname. The Space does not accept a browser session on `127.0.0.1` or `localhost`.

A Space that a browser reaches over a network sits behind a trusted TLS proxy that forwards to loopback. The public origin is named by `NEHA_PUBLIC_URL`, a full `https://` origin, or by `--domain`/`NEHA_DOMAIN`, a host with an optional port.

That origin is the browser hostname. The Space accepts its `Host` and `https` `Origin`, issues a `Secure` session cookie, and redirects a loopback browser request to it. The proxy MUST preserve the public `Host` and `Origin` and terminate TLS; the Space still listens on loopback only.

The Space sends HSTS on the public origin, a Content Security Policy limited to its own origin, and cache rules that keep the shell fresh and content-named assets immutable.

Without a public origin, the browser client uses its local hostname over `http`. An Origin is accepted only when it names the request's own host with the scheme the Space serves.

A path that does not name a file returns `index.html`, the browser entry point. The build also carries `desktop.html` and `spaces.html`, the desktop host's pages. A missing or escaping entry point is a start error, not a partial page.

The build stamps the client's release identity into `index.html` as `neha-build`: the package version plus a digest of the entry point and every other built file, so stable boot resources count as well as content-named assets.

The Space reads the identity from the entry point it serves and reports it in the WebSocket hello; a protocol rejection names it too. Both fields are optional on the wire, so an older peer compares nothing.

A page whose protocol the Space refuses is terminal: it sends no command, schedules no reconnect, and runs no refused-session probe. Its only path forward is loading the build the Space serves.

`/api/shell` serves the current entry point under `/api`, which the client's worker never answers. An explicit reload reads it, verifies the shell, and navigates; the app restores the reader's route from the query before rendering. Ordinary navigations keep the cached shell and refresh it behind the page.

The Space does not serve its home directory or any file outside the client directory, except a File's bytes from the File store. A client directory that contains the Space home, or sits inside it, is a start error.

## Notifications

The installed browser client subscribes each device to Web Push only after the User enables notifications there.

It asks the Space for the VAPID public key, subscribes with `userVisibleOnly`, and posts the endpoint and keys to the Space. On a later open it posts an existing subscription again, so the device and the Space agree after either one lost the other.

The control waits a bounded time for the service worker and offers a retry when it cannot become ready.

On iOS and iPadOS, the client MUST NOT request notification permission outside an installed Home Screen app. It shows the Add to Home Screen prerequisite instead.

The Space stores a subscription with its account, the session that registered it, and the endpoint's encryption keys, in the Space database. The VAPID private key lives with the Space's sealed secrets and MUST NOT rotate silently: every subscription is bound to it.

Delivery reads the account's live sessions, so a device whose session was ended receives nothing, even while its browser is closed.

A subscription the push service reports as gone is removed. The Space sends Web Push only for a Notification that [Notification](../messaging/notification/product.md#what-starts-a-notification) starts. It applies the User's mutes and Active leases and sends none for progress.

The service worker shows the Notification, localizing only the body. The payload names what happened and who caused it: Bot work names the Bot, and `@` addressing names the sender. It carries no token or work content.

The payload carries a same-origin URL with the Chat or Group, the reply Message or request Card, and the Thread for a Group. A Question Notification names its Question Card.

A Notification click focuses an existing client and navigates it to that URL; with no client it opens one.

Turning notifications off removes this device's subscription.

### Active lease

The desktop client renews an Active lease at a bounded interval while its window is visible and focused and the User has interacted recently. The renewal interval MUST be shorter than the lease lifetime.

The client reports only the open Chat or Group, never Message, Card, or work content.

The Space keeps accepted leases until their deadlines. A lease expires after a bounded period without renewal. The client stops renewal when the User stops interacting, the window is hidden or loses focus, or the client disconnects.

The Space alone decides push suppression for each Notification. The page and service worker MUST NOT repeat that decision; [Notification](../messaging/notification/product.md#desktop-activity) owns the rules and boundaries.

Lease reports create no Record.

## Desktop host

The desktop shell serves the same built client. A private `neha://ui` protocol
serves the start page and the Spaces page from the client directory; no remote
content is loaded there. Those two pages are the only trusted pages.

A deployment root loads in a separate remote view. The root view is untrusted,
gets no Space-list access, and creates no saved Space entry.

Only a trusted page reads or changes the saved Space list. A Space page loads
over its own origin with the same sandbox and no Node integration. It gets five
methods and never the list:

| Method | What the Space page gets |
| --- | --- |
| `openSpaces(rect)` | Opens the Spaces page beside the chip, whose rectangle `rect` is in CSS pixels |
| `getSpaceLabel()` | Resolves the label of the Space on this computer |
| `onSpaceAttention(callback)` | Calls back with the number of Bots waiting in the other Spaces, and returns a function that ends the subscription |
| `hostedRoot()` | Resolves the normalized deployment-root origin for this Space, or `null` when no same-deployment root can be derived |
| `openYourSpaces()` | Opens that root in the shell's root view and resolves `{ok:true}` or `{ok:false,message?}` |

The shell exposes these methods only to a page whose origin belongs to a saved
Space. A Space page learns no other Space's name or address. Until the saved
list loads, `getSpaceLabel()` resolves the Space's host.

The trusted Spaces picker also reads the deployment root it can open and opens
that root in the root view. Its current Space's root comes first; a root the
shell recorded earlier is the fallback. Both answers come from the shell's
saved model, never from a claim a renderer makes.

The root view shares the Electron session, so one host-only root Session serves
that deployment's root pages and catalog reads. The root view never becomes a
saved Space or the last Space.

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

The shell starts the bundled Space only for the Local Space. Every other Space
loads over its own `https://` origin, or a loopback `http://` origin for
development. The shell opens no sidecar for them.

A root view MUST stay on its deployment-root origin. Its only cross-origin
navigation is a same-deployment Space `/__auth` URL with exactly one nonempty
`code`, no fragment, no userinfo, and the same validated deployment root.

A Space page MUST NOT navigate outside its Space's origin. The exceptions are
the narrow loopback-to-canonical-`*.localhost` redirect, the deployment root's
`/login` page that names that Space, the root's Your Spaces page, and an
invitation page the User pasted after the check below.

The shell opens that root page in the root view rather than in the Space view.

A validated handoff opens the saved Space at its `/__auth` URL. The saved entry
keeps the Space's root URL, and the code enters neither the saved model nor
logs.

Every return from the root view to a Space synchronizes the Account catalog and
refreshes the launcher and Spaces lists. A failed return performs neither.

Only a deployment root the app recorded itself is queried with the root Session;
a root inferred from a saved Space is never queried, because cookies ignore ports.

**Remove** sends `POST /api/logout/space`, which ends only this Space's
credential, then removes the saved entry and clears the Space cookies visible for
its origin. It keeps the deployment root session every saved
Space shares, and it never leaves or deletes the Space.

The shell MAY read the local Space's `HttpOnly` cookie from its own Electron
session to ask the Space for a Local Computer ticket after sign-in. It sends the
ticket to the bundled CLI over loopback. It MUST NOT expose the token to a page.

## Settings discovery

Every signed-in User reads `space_settings`. The answer keeps `welcome_bot` and
`standing_work_paused` and adds the deployment fields below.

Local means the Space owns its Accounts, whether on a desktop or a Standalone
server. Delegated means sign-in belongs to a multi-Space deployment root.

| Field | JSON type | Local | Delegated |
| --- | --- | --- | --- |
| `hosted` | boolean | `false` | `true` |
| `your_spaces_url` | string or null | `null` | The root origin from `DelegatedAuth::root_origin(space_id)`, or `null` when unavailable |
| `space_name` | string or null | `null` | The display name the hosting directory holds for this Space, or `null` when the directory cannot answer |

The client selects Settings behavior from `hosted` and MUST NOT infer it from
the hostname. The Account shape and `/api/me` stay unchanged.

The client shows `space_name` where it names the Space on screen and in the
window title, and falls back to the host while the name is absent. A refused
directory read MUST yield `null` rather than failing `space_settings`: the
name is decoration, and the policies the command also carries MUST still load.

When `your_spaces_url` is `null`, browser guidance states that Your Spaces is
unavailable and renders no link. The desktop shell MAY still open a root it
derives for the saved Space.

## Navigating a Hosted Space to its deployment

A Hosted Space page learns its deployment root from `space_settings`; it reads
no other Space's name or list. The page MAY leave its own origin for that root
in exactly three cases: **Your Spaces**, the root's `/login` page that names
this Space, and an invitation page the User pasted after the client checked it.

One rule checks pasted invitations, and the Space menu and Your Spaces both
call it. It accepts only an `http(s)` URL on the deployment root, with the path
`/space-invite` or `/invite` and a nonempty fragment token, and completes a
relative path with the root.

A query, a foreign origin, or an unknown path is refused in the page with one
actionable line. The client never navigates to a foreign origin.

## Sessions

Joining and signing in set the session cookie. The cookie carries the same device token the CLI keeps in its credential file.

The `Authorization` header remains for the CLI and other native clients. The browser client does not use it.

## Pages

A Page Card carries only the Page identifier and the version its Message showed. The client reads the Page's current metadata when it shows the Card and requests the HTML only when the reader opens it.

The Page HTML is a separate authorized response, never part of the record or the client's own document. It is rendered in an iframe with `sandbox="allow-scripts"` and no same-origin, forms, popups, or top-level navigation. The route carries a policy that forbids network loads and access to the Space.

The client does not insert Page HTML with `innerHTML` or `srcdoc`. A failed or unauthorized content request shows the unavailable state and keeps no title or bytes.

## Library

The Library tab reads one Bot's Pages and delivered Files through `page_library`. The Space applies Page access and source Conversation access before it answers, so the client never filters an unreadable item out of a response.

A Page row opens the Page viewer at the current version. A File row links to the File's authorized download route and keeps no bytes in the client's state.

The Library holds no new record. Its pins are a client preference keyed by account and Bot, and they send no command.

## Group view preference

The client stores each Group's selected `Stream`, `Threads`, or `Board` view in localStorage, keyed by Space and Group. The default is `Stream`. The preference sends no command and creates no Record.

## Limits

The client has one command connection. It loads its view, then follows the record from a cursor. A reconnect resumes from the last cursor; a cursor the Space can no longer serve gives the client a fresh snapshot.

The model reply is not streamed. The client shows the working state for the duration of the Run, driven by record events as well as the command result.

## Message Markdown

A Bot Message's text stays the record's source. The client parses it into mdast with micromark and GFM, then renders a whitelist of nodes to Solid elements; no HTML string, `innerHTML`, or `srcdoc` carries the text into the document. Raw HTML and images render as text, and a link uses the shared external-link policy.

The renderer bounds one Message's text length, node count, and nesting depth. A Message over a bound, or one the parser cannot read, falls back to the literal text bubble.

The parser and Markdown components add at most 60 KB gzip to the built client. A change above that budget needs a new decision rather than a quiet dependency.

The record, wire, and Space keep no parsed form. Search results, roster previews, and notification bodies keep the source text rather than rendering Markdown.
