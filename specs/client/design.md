# Client

[product.md](product.md) states what the web client shows. This document states boundaries between the Space, Control Plane, and browser client; [design-system.md](design-system.md) owns visuals, [desktop/design.md](desktop/design.md) and [android/design.md](android/design.md) own native shells, and [release.md](../../eng/release.md) owns releases.

## Authority

Owned by client. The Control Plane or Space serves the web client; Space actions use the Command surface ([Space](../space/design.md)) except HTTP File transfers, and Account operations use Control Plane HTTP routes.

## Laws

1. Browser clients MUST reach a Space through its canonical origin. Subdomain Spaces exchange root `/__auth` codes for host-only credentials; SingleOrigin shares one `HttpOnly`, `SameSite=Strict` Host Session cookie.
2. The Space MUST serve client files only from the configured client directory (never overlapping Space home) and File bytes only from the File store.
3. Same-origin browser requests authenticate via session cookie; foreign origins MUST present a Bearer token, and browser clients MUST NOT send `Authorization` headers.
4. The client holds no second copy of the Record; all persistent Space state comes from the Space's Record and projections.
5. Untrusted HTML and Bot Markdown MUST NOT enter the client DOM via `innerHTML` or `srcdoc`.

## Serving, origins, and build identity

- **Origins & shells**: Missing, escaping, or Space-home-overlapping client directories MUST fail startup. Local Spaces serve `*.localhost` loopback plus an optional TLS origin; Hosted sits behind a TLS proxy preserving `Host` and `Origin` ([Space](../space/design.md)).
- **Caching & build**: Space routes serve `index.html`; Hosted SingleOrigin `/admin` and multi-Space roots serve `host.html` (hashed assets cache immutably, HTML stays fresh). `index.html` embeds `neha-build`, and protocol refusals are terminal (no commands, reconnects, or probes).
- **Service worker**: Recovery reloads verify reachability outside the service worker while navigations refresh shells in background. The Space service worker MUST NOT serve or cache Control Plane or auth pages.

## Capability discovery and cross-origin boundaries

- **Discovery & leaks**: Clients MUST read Control Plane capability config and unauthenticated Space bootstrap rather than inferring policies from hostname, Space count, or `space_settings`. Remote answers MUST NOT leak proxies, ports, host paths, or tunnels; Space bootstrap MUST send `Cache-Control: no-store` without Space, Account, or Member data.
- **Cross-origin & invitations**: Subdomain Spaces read no other Space's metadata and navigate to root ONLY for **Your Spaces**, sign-in return, or a validated invitation. One validator accepts only same-Control-Plane `http(s)` invitation paths with a nonempty fragment token, refusing queries, unknown paths, and foreign origins inline.
- **Browser connect (`/connect`)**: Served outside the service worker, relying solely on `HttpOnly` cookie and JSON status; MUST NOT create, read, store, or log Session tokens.

## Connection, Web Push, and Sandboxed Pages

- **WebSocket & local state**: One WebSocket follows the Record from a cursor (resuming or snapping fresh; replies never stream). Clients read Subagent projections ignoring unknown fields, never create or steer Subagents, MAY inspect or stop them, and keep local preferences off the Record.
- **Web Push & Active lease**: Installed browsers subscribe per device on opt-in (`userVisibleOnly`; iOS/iPadOS MUST NOT prompt outside Home Screen install), and VAPID private keys MUST NOT rotate silently. Delivery checks live Sessions, drops gone subscriptions, applies Mutes and Record-free Active leases, and sends content-free payloads ([Notification](../messaging/notification/product.md#what-starts-a-notification)).
- **Sandboxed Pages & Files**: Page Cards hold only id and version; clients clear title and HTML on lost access and link Files to authorized downloads without caching bytes. Page HTML loads in `<iframe sandbox="allow-scripts">` (no same-origin, forms, popups, or top nav) under a no-network, no-Space CSP.
- **Markdown parser**: Clients parse Bot GFM into an allowlist keeping raw HTML and images literal, bounding length, nodes, and depth with literal fallback. The parser MUST add at most 60 KB gzip and MUST NOT run on Search, previews, or notifications.

## Assets and fault isolation

- **Cascade & checks**: Entries import one shared base layer, lazy-load heavy surfaces like Screen, and follow CSS layers (`reset`, `tokens`, `primitives`, `shell`, `pages`, `overrides`). Stylesheets MUST NOT reference undefined custom properties, static checks enforce [design-system.md](design-system.md), icons MUST match `ui/public/sprite.svg`, and top-level surfaces and modals MUST wrap in error boundaries.
