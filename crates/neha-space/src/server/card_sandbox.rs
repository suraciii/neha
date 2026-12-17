//! The fixed page that mounts one MCP Card in an isolated frame.
//!
//! The page carries no record data or credential. It applies the Card's
//! validated frame sources to the inherited policy, then lets the client
//! mount the Card's HTML inside a sandboxed `srcdoc` frame.

use axum::extract::Query;
use axum::extract::rejection::QueryRejection;
use axum::http::HeaderName;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

/// The fixed page one Card's sandbox is mounted in.
///
/// The page is same-origin with the Space but shows nothing of it: its one job
/// is to put the untrusted app document in a frame that shares no origin with
/// the Space and to relay messages between that frame and the page that
/// mounted it. The app's bytes never pass through this page's markup, so the
/// host parses no remote HTML; a `mount` message hands them to a frame's
/// `srcdoc` behind the app's own Content Security Policy.
///
/// The relay is bound to the mounted document, not to the frame's window: a
/// WindowProxy survives the untrusted document navigating itself, so a
/// replacement document would otherwise inherit the relay. The page injects a
/// trusted script ahead of the app's markup; that script opens one
/// `MessageChannel`, keeps one half in the app's realm, and transfers the
/// other half to this page. From then on app→host data crosses only through
/// the port, and a document that replaces the mounted one never held it, so it
/// can neither receive host data nor speak as the app. The injected script
/// stands an `EventTarget` in for the app's replaceable `parent` property, so
/// the app's ordinary `window.parent.postMessage` calls leave over the port and
/// the source of a message it receives compares equal to `window.parent`. The
/// load watch still reports a navigation, so the host revokes the relay even
/// when the frame leaves the document the host mounted.
///
/// The page fills the frame that the host allocates: a zero-margin document
/// with no scrolling, and the app's frame absolutely positioned over it, so
/// the app's viewport is the space the host gave the sandbox rather than the
/// default body box. A Card whose server declared the clipboard permission
/// mounts its frame with `allow="clipboard-write"` and nothing more; a Card
/// that declared no permission leaves the frame's policy at its default.
pub(crate) const CARD_SANDBOX_PAGE: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Neha app sandbox</title>
<style>
html,body{margin:0;padding:0;height:100%;overflow:hidden}
</style>
</head>
<body>
<template id="neha-card-frame"><iframe sandbox="allow-scripts" style="position:absolute;inset:0;width:100%;height:100%;border:0"></iframe></template>
<script>
(function () {
  "use strict";
  var parentWindow = window.parent;
  var inner = null;
  var mounted = false;
  var inert = false;
  var port = null;

  function post(message) {
    try {
      parentWindow.postMessage(message, "*");
    } catch (_) {
      // A relay never throws into the page.
    }
  }

  function escapeAttribute(value) {
    return String(value)
      .replace(/&/g, "&amp;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;");
  }

  // The trusted script the page injects into the app's document ahead of the
  // app's markup. It runs in the app's realm, so it can stand between the app
  // and the one host window that realm may speak to. It carries no secret: the
  // channel it opens is the only line either direction.
  function appRelay() {
    "use strict";
    var hostWindow = window.parent;
    // Capture the one window message path the app's realm has before the app's
    // own `parent` is replaced: the channel's other half leaves through it.
    var sendToHost = hostWindow.postMessage.bind(hostWindow);
    // The reader's Escape must reach the host even while the app's own document
    // holds the keyboard: a focused sandboxed document takes the key, and the
    // relay is the only line out. It reports the key and leaves the app's own
    // handling of it alone.
    window.addEventListener("keydown", function (event) {
      if (event.key !== "Escape") return;
      try {
        sendToHost({ __nehaEscape: true }, "*");
      } catch (_) {}
    }, true);
    var channel = new MessageChannel();
    var appPort = channel.port1;
    var hostPort = channel.port2;
    // The object the app sees as `window.parent`. An app says
    // `window.parent.postMessage(message)`; the stand-in sends it over the
    // app's half of the channel, whose other half only this page holds. It is
    // an `EventTarget`, so a listener can compare a received message's source
    // with `window.parent` and find the parent it trusts.
    class Bridge extends EventTarget {
      postMessage(message, _targetOrigin, transfer) {
        appPort.postMessage(message, Array.isArray(transfer) ? transfer : []);
      }
    }
    var appParent = new Bridge();
    // Host payloads arrive on the same channel and leave as ordinary window
    // messages from the app's own parent, which is where an app's listener
    // expects them. The port is the only way in: a document that replaces this
    // one never held it. A browser admits only a Window or a MessagePort as a
    // message event's source, so the event is created with the channel's port
    // as the source and then names the visible parent as its source: what the
    // app reads is `window.parent`, just as if the host window had sent it.
    appPort.onmessage = function (event) {
      var message = new MessageEvent("message", {
        data: event.data,
        source: appPort,
      });
      Object.defineProperty(message, "source", { value: appParent });
      window.dispatchEvent(message);
    };
    // `parent` is a replaceable property of the app's own window: the relay
    // stands in for it, so every message the app sends leaves over the
    // channel. A document that replaces this one never ran the relay, so it
    // has no channel at all.
    try {
      Object.defineProperty(window, "parent", {
        value: appParent,
        configurable: true,
      });
    } catch (_) {
      window.parent = appParent;
    }
    // Hand the other half of the channel to the page that mounted this
    // document. The transfer is one-time, and the page keeps only the first
    // one it receives.
    sendToHost({ __nehaPort: true }, "*", [hostPort]);
  }

  function closePort() {
    if (!port) return;
    try {
      port.close();
    } catch (_) {}
    port = null;
  }

  function navigated() {
    if (inert) return;
    inert = true;
    closePort();
    post({ neha: "sandbox-navigation" });
    if (inner) {
      // Blank the navigated document: the frame is inert from here, and the
      // blank page loads once more under the guard above.
      try {
        inner.setAttribute("srcdoc", "");
      } catch (_) {}
    }
  }

  function mount(data) {
    if (mounted) return;
    if (typeof data.html !== "string" || typeof data.csp !== "string") return;
    mounted = true;
    var template = document.getElementById("neha-card-frame");
    var frame = template.content.firstElementChild.cloneNode(true);
    // The host says whether the Card's resource declared the clipboard
    // permission, and the frame grants it only then. The page itself is
    // fixed: no request text reaches this attribute.
    if (data.clipboardWrite === true) {
      frame.setAttribute("allow", "clipboard-write");
    }
    // The app's policy is the first thing in the document, so the browser
    // applies it before it parses the app's own bytes, which are never parsed
    // here.
    // The relay script follows the policy, before the app's markup, and it
    // takes no argument: nothing secret is ever written into the app document.
    frame.srcdoc =
      '<meta http-equiv="Content-Security-Policy" content="' +
      escapeAttribute(data.csp) +
      '">' +
      "<scr" +
      "ipt>(" +
      appRelay.toString() +
      ")();</scr" +
      "ipt>" +
      data.html;
    var firstLoad = true;
    frame.addEventListener("load", function () {
      // The mount's own load is the app document; a later one means the
      // untrusted document navigated itself.
      if (firstLoad) {
        firstLoad = false;
        return;
      }
      navigated();
    });
    inner = frame;
    document.body.appendChild(frame);
  }

  window.addEventListener("message", function (event) {
    var data = event.data;
    if (event.source === parentWindow) {
      if (!data || typeof data !== "object") return;
      if (data.neha === "mount") {
        mount(data);
        return;
      }
      if (inert) return;
      if (data.neha === "sandbox-post" && port) {
        try {
          port.postMessage(data.payload);
        } catch (_) {
          // A payload the frame cannot take is dropped, not thrown.
        }
      }
      return;
    }
    if (!inner || event.source !== inner.contentWindow) return;
    if (inert) return;
    // The mounted app's document reports an Escape from its own keyboard. It
    // is forwarded without the app's handling being cancelled.
    if (data && typeof data === "object" && data.__nehaEscape === true) {
      post({ neha: "sandbox-escape" });
      return;
    }
    // The mounted document hands over one half of its channel exactly once,
    // during its bootstrap. That window message is the only one this page ever
    // takes from the frame: app data arrives over the port, and a document
    // that replaces the mounted one holds no port, so its window messages are
    // dropped.
    if (data && typeof data === "object" && data.__nehaPort === true && !port) {
      if (!event.ports || event.ports.length !== 1) return;
      port = event.ports[0];
      port.onmessage = function (message) {
        if (inert) return;
        post({ neha: "sandbox-message", payload: message.data });
      };
    }
  });

  post({ neha: "sandbox-ready" });
})();
</script>
</body>
</html>
"##;

/// The policy the page that mounts a Card's sandbox runs under.
///
/// The page needs its own inline relay script and the one frame it builds; it
/// needs no image, style, connection, or object. The app's frame is a
/// `srcdoc` document, which inherits this policy: creating it is not a fetch,
/// so `frame-src` does not gate the initial mount, but it does gate every
/// navigation the app's frame starts afterwards.
// The proxy only runs its own inline relay script and the untrusted app
// document carries its own policy. A `srcdoc` frame inherits its embedder's
// policy, so this header must not block a resource the card's policy names:
// it allows the categories an app may use (HTTPS or the loopback origins a
// card's policy can name) and the card's meta policy narrows the intersection.
// `base-uri` is one of those categories: a card's `baseUriDomains` are stored
// as origins the proxy's own policy must also admit, so it names the same
// origins rather than locking the base down. It names no default-src and no
// frame-src: the route appends exactly one frame-src, built from the Card's
// policy ([`card_sandbox_policy`]), because the first occurrence of a
// directive is the one a browser applies.
// It also admits the local capabilities the Card's own policy grants: `blob:`
// workers, `blob:` image and media previews, and `'self' data:` fonts. `blob:`
// stays out of `script-src`, `base-uri`, and the appended `frame-src`.
pub(crate) const CARD_SANDBOX_CSP: &str = "script-src 'unsafe-inline' https: http://127.0.0.1:* http://localhost:*; style-src 'unsafe-inline' https: http://127.0.0.1:* http://localhost:*; img-src data: blob: https: http://127.0.0.1:* http://localhost:*; font-src 'self' data: https: http://127.0.0.1:* http://localhost:*; media-src data: blob: https: http://127.0.0.1:* http://localhost:*; connect-src https: http://127.0.0.1:* http://localhost:*; base-uri https: http://127.0.0.1:* http://localhost:*; object-src 'none'; worker-src blob:";

/// The query the sandbox proxy page carries.
#[derive(Deserialize)]
pub(super) struct CardSandboxQuery {
    /// The Card's effective policy, percent-encoded by the page that mounts
    /// it. Only its `frame-src` source list is read.
    #[serde(default)]
    csp: Option<String>,
}

/// The policy the fixed sandbox page is served under, with the Card's frame
/// sources appended.
///
/// The inherited categories are [`CARD_SANDBOX_CSP`] unchanged; `frame-src` is
/// the one directive the mounting page decides, because it governs where the
/// app's frame itself may navigate. The sources are validated origins (see
/// [`crate::mcp::sandbox_frame_sources`]), so no attacker text can reach the
/// header, and a Card that names none gets `'none'`: a fallback only ever
/// narrows the navigation this header admits.
fn card_sandbox_policy(frame_sources: &[String]) -> String {
    let frame = if frame_sources.is_empty() {
        "'none'".to_owned()
    } else {
        frame_sources.join(" ")
    };
    let inherited = CARD_SANDBOX_CSP;
    format!("{inherited}; frame-src {frame}")
}

/// Answers the fixed page one Card's sandbox is mounted in.
///
/// The route needs no session: the page carries no record data and no
/// credential, and the only app it hosts is a frame the client mounts from a
/// Card the Space already gave it. It is served under its own policy, so a
/// page that loads it cannot use it to reach anything the Space offers. The
/// Card's policy arrives as a query parameter, because only the page that
/// embeds the sandbox knows which Card it mounts; its `frame-src` list is what
/// stops the app's frame navigating to an origin the Card did not declare.
pub(super) async fn mcp_card_sandbox(
    query: Result<Query<CardSandboxQuery>, QueryRejection>,
) -> Response {
    let policy = query.ok().and_then(|Query(query)| query.csp);
    let header = card_sandbox_policy(&crate::mcp::sandbox_frame_sources(policy.as_deref()));
    (
        [
            (CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
            (CACHE_CONTROL, "no-store".to_owned()),
            (HeaderName::from_static("content-security-policy"), header),
            // The client mounts this page in a frame of its own origin; the
            // Space-wide `DENY` would take the sandbox away from it.
            (
                HeaderName::from_static("x-frame-options"),
                "SAMEORIGIN".to_owned(),
            ),
        ],
        CARD_SANDBOX_PAGE,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::{CARD_SANDBOX_CSP, CARD_SANDBOX_PAGE, card_sandbox_policy};

    fn directive(policy: &str, name: &str) -> String {
        policy
            .split("; ")
            .find(|part| part.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("missing {name} directive in {policy}"))
            .to_owned()
    }

    #[test]
    fn the_card_sandbox_policy_adds_local_capabilities_without_opening_the_frame() {
        assert_eq!(
            directive(CARD_SANDBOX_CSP, "img-src"),
            "img-src data: blob: https: http://127.0.0.1:* http://localhost:*"
        );
        assert_eq!(
            directive(CARD_SANDBOX_CSP, "media-src"),
            "media-src data: blob: https: http://127.0.0.1:* http://localhost:*"
        );
        assert_eq!(
            directive(CARD_SANDBOX_CSP, "font-src"),
            "font-src 'self' data: https: http://127.0.0.1:* http://localhost:*"
        );
        assert_eq!(
            directive(CARD_SANDBOX_CSP, "worker-src"),
            "worker-src blob:"
        );
        assert_eq!(
            directive(CARD_SANDBOX_CSP, "object-src"),
            "object-src 'none'"
        );
        for name in ["default-src", "frame-src"] {
            assert!(
                CARD_SANDBOX_CSP
                    .split("; ")
                    .all(|part| part.split_whitespace().next() != Some(name)),
                "the inherited policy leaves {name} to the route"
            );
        }
        for name in ["script-src", "connect-src", "base-uri"] {
            let text = directive(CARD_SANDBOX_CSP, name);
            assert!(
                !text.contains("blob:") && !text.contains("data:"),
                "{name} must not admit blob: or data: {text}"
            );
        }
        assert!(!CARD_SANDBOX_CSP.contains("'unsafe-eval'"));
    }

    #[test]
    fn the_card_sandbox_policy_appends_the_cards_frame_sources() {
        assert_eq!(
            card_sandbox_policy(&[]),
            format!("{CARD_SANDBOX_CSP}; frame-src 'none'")
        );
        assert_eq!(
            card_sandbox_policy(&["https://frames.example".to_owned()]),
            format!("{CARD_SANDBOX_CSP}; frame-src https://frames.example")
        );
    }

    #[test]
    fn the_card_sandbox_page_keeps_its_sandbox_allowlist() {
        assert!(CARD_SANDBOX_PAGE.contains(r#"sandbox="allow-scripts""#));
        for forbidden in [
            "allow-same-origin",
            "allow-top-navigation",
            "allow-popups",
            "allow-forms",
        ] {
            assert!(
                !CARD_SANDBOX_PAGE.contains(forbidden),
                "{forbidden} must not widen the app frame"
            );
        }
    }
}
