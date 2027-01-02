//! Zero-network sandbox, offline asset delivery, content read, and Page
//! promotion routes for inline interactive HTML widgets (`kind = "widget"`).
//!
//! Security model:
//! - `GET /api/widgets/sandbox` serves the fixed double-iframe relay proxy
//!   under a strict zero-network Content Security Policy (`connect-src 'none'`,
//!   no `https:`, no `http:`, no `frame-src`). Because the host UI fetches and
//!   caches whitelisted offline assets from `'self'` and passes them over the
//!   initial `mount` message, neither the outer proxy nor the inner opaque
//!   `srcdoc` document can issue any network request at all.
//! - `GET /api/widgets/assets/{name}` serves only the allowlisted offline
//!   widget assets (`base.css`, `chart.js`, `katex.js`, `katex.css`, `d3.js`).
//! - `GET /api/widgets/{file_id}/content` enforces conversation read access
//!   (`reads_container`) and `text/html+neha-widget` media type, returning raw
//!   HTML bytes with `Content-Security-Policy: default-src 'none'` and
//!   `X-Content-Type-Options: nosniff`.
//! - `POST /api/widgets/{message_id}/promote` reads the widget's HTML Blob,
//!   bundles `neha-widget-base.css`, declared `libs`, and a standalone
//!   `window.neha` shim into a 100% offline self-contained HTML Page, and
//!   appends `PageCreated` + `PageSaved` without mutating the immutable
//!   original widget Message event.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as PathParams, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, GroupRole, MAX_PAGE_BYTES, MAX_PAGE_TITLE_BYTES,
    PAGE_MEDIA_TYPE, PageCreated, PageSaved, PromoteWidgetResult, WIDGET_CARD_KIND,
    WidgetCardInput, WidgetLib, WidgetTheme, check_page_title, is_widget_media_type,
};
use neha_record::state::{ContainerKind, State as RecordState, StateAccess as _};
use neha_record_sql::store::AppendRequest;

use crate::commands;
use crate::commit::store_error;
use crate::error::ApiError;

use super::SpaceServer;
use super::client::Authed;

/// Neha's built-in paper-and-ink base stylesheet for `theme = "app"` widgets
/// and promoted Pages.
pub(crate) const NEHA_WIDGET_BASE_CSS: &str = include_str!("widget_assets/neha-widget-base.css");

/// Thin scrollbar only for `theme = "isolated"` standalone Pages so custom
/// colors are preserved; mirrors `ISOLATED_WIDGET_SCROLLBAR_CSS` in
/// `ui/src/widgets/answer-cards/model/widgetAssets.ts`.
pub(crate) const ISOLATED_WIDGET_SCROLLBAR_CSS: &str = "* { scrollbar-width: thin; }";

/// Strict zero-network Content Security Policy applied to BOTH the outer
/// `/api/widgets/sandbox` proxy response header and the inner opaque `srcdoc`
/// widget document.
pub(crate) const WIDGET_SANDBOX_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";

/// Policy placed in the inner `srcdoc` `<meta http-equiv="Content-Security-Policy">`
/// (omits `frame-ancestors`, which browsers ignore inside `<meta>`).
const WIDGET_INNER_META_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

/// The fixed same-origin proxy page that mounts one inline interactive widget
/// inside an opaque-origin `srcdoc` iframe with `MessageChannel` isolation,
/// navigation fuse, `Escape` forwarding, and the `window.neha` bridge SDK.
pub(crate) const WIDGET_SANDBOX_PAGE: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Neha widget sandbox</title>
<style>
html,body{margin:0;padding:0;height:100%;overflow:hidden;background:transparent}
</style>
</head>
<body>
<template id="neha-widget-frame"><iframe sandbox="allow-scripts" style="position:absolute;inset:0;width:100%;height:100%;border:0;background:transparent"></iframe></template>
<script>
(function () {
  "use strict";
  var parentWindow = window.parent;
  var parentOrigin = window.location.origin;
  if (!parentOrigin || parentOrigin === "null") return;
  var inner = null;
  var mounted = false;
  var inert = false;
  var port = null;

  function post(message) {
    try {
      parentWindow.postMessage(message, parentOrigin);
    } catch (_) {}
  }

  function escapeScript(code) {
    return String(code).replace(/<\/script/gi, "<\\/script");
  }

  function escapeStyle(css) {
    return String(css).replace(/<\/style/gi, "<\\/style");
  }

  function escapeAttribute(value) {
    return String(value)
      .replace(/&/g, "&amp;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;");
  }

  // Trusted bootstrap injected ahead of the widget's own markup inside the
  // opaque-origin srcdoc iframe. Opens a one-time MessageChannel, replaces
  // window.parent with a scoped stand-in, installs window.neha, and wires
  // automatic ResizeObserver height measurement + Escape forwarding.
  function widgetRelay(initialTheme) {
    "use strict";
    var hostWindow = window.parent;
    var sendToHost = hostWindow.postMessage.bind(hostWindow);
    var currentTheme = initialTheme === "dark" ? "dark" : "light";
    var themeListeners = [];

    try {
      document.documentElement.setAttribute("data-neha-theme", currentTheme);
    } catch (_) {}

    window.addEventListener("keydown", function (event) {
      if (event.key !== "Escape") return;
      try {
        sendToHost({ __nehaEscape: true }, "*");
      } catch (_) {}
    }, true);

    var channel = new MessageChannel();
    var widgetPort = channel.port1;
    var hostPort = channel.port2;

    var XLINK_NS = "http://www.w3.org/1999/xlink";

    function rawHref(anchor) {
      var value = anchor.getAttribute("href");
      if (value !== null) return value;
      try {
        value = anchor.getAttributeNS(XLINK_NS, "href");
      } catch (_) {
        value = null;
      }
      if (value !== null && value !== undefined) return value;
      return anchor.getAttribute("xlink:href");
    }

    function anchorFromEvent(event) {
      var target = event && event.target;
      if (!target || typeof target.closest !== "function") return null;
      var anchor = null;
      try {
        anchor = target.closest("a[href], a[xlink\\:href]");
      } catch (_) {
        anchor = null;
      }
      if (!anchor) {
        anchor = target.closest("a");
        if (anchor && rawHref(anchor) === null) anchor = null;
      }
      return anchor;
    }

    function allowedLink(raw) {
      if (typeof raw !== "string" || raw === "") return false;
      if (raw.indexOf("neha:") === 0) return raw.indexOf("neha://") !== 0;
      try {
        var parsed = new URL(raw);
        if (parsed.username || parsed.password) return false;
        if (parsed.protocol === "https:") return parsed.hostname !== "";
        if (
          parsed.protocol === "http:" &&
          (parsed.hostname === "localhost" ||
            parsed.hostname === "127.0.0.1" ||
            parsed.hostname === "[::1]")
        ) {
          return true;
        }
      } catch (_) {}
      return false;
    }

    // A srcdoc document treats a native "#id" click as a navigation to
    // about:blank#id, reloading the frame and tripping the host's navigation
    // fuse. Scroll the in-page target ourselves instead.
    function scrollToHash(href) {
      var id = href.slice(1);
      if (id === "") return;
      try {
        id = decodeURIComponent(id);
      } catch (_) {}
      var target = document.getElementById(id);
      if (!target) {
        var named = document.getElementsByName(id);
        if (named && named.length > 0) target = named[0];
      }
      if (target && typeof target.scrollIntoView === "function") {
        try {
          target.scrollIntoView({ block: "start" });
        } catch (_) {
          try {
            target.scrollIntoView();
          } catch (_) {}
        }
      }
    }

    function interceptAnchor(event) {
      if (!event || event.defaultPrevented) return;
      if (event.type === "auxclick" && event.button !== 1) return;
      var anchor = anchorFromEvent(event);
      if (!anchor) return;
      var href = rawHref(anchor);
      if (href === null) return;
      if (href.charAt(0) === "#") {
        event.preventDefault();
        scrollToHash(href);
        return;
      }
      event.preventDefault();
      if (event.isTrusted !== true) return;
      if (!allowedLink(href)) return;
      try {
        widgetPort.postMessage({ type: "open-link", url: href });
      } catch (_) {}
    }

    document.addEventListener("click", interceptAnchor, false);
    document.addEventListener("auxclick", interceptAnchor, false);

    class Bridge extends EventTarget {
      postMessage(message, _targetOrigin, transfer) {
        widgetPort.postMessage(message, Array.isArray(transfer) ? transfer : []);
      }
    }
    var widgetParent = new Bridge();

    function applyTheme(next) {
      if (next !== "light" && next !== "dark") return;
      if (next === currentTheme) return;
      currentTheme = next;
      try {
        document.documentElement.setAttribute("data-neha-theme", currentTheme);
      } catch (_) {}
      for (var i = 0; i < themeListeners.length; i++) {
        try {
          themeListeners[i](currentTheme);
        } catch (_) {}
      }
    }

    widgetPort.onmessage = function (event) {
      var data = event.data;
      if (data && typeof data === "object" && data.type === "theme") {
        applyTheme(data.theme);
        return;
      }
      var message = new MessageEvent("message", {
        data: data,
        source: widgetPort,
      });
      Object.defineProperty(message, "source", { value: widgetParent });
      window.dispatchEvent(message);
    };

    try {
      Object.defineProperty(window, "parent", {
        value: widgetParent,
        configurable: true,
      });
    } catch (_) {
      window.parent = widgetParent;
    }

    var lastHeight = 0;
    var rafPending = false;
    function sendHeight(explicit) {
      var h = typeof explicit === "number" && isFinite(explicit)
        ? Math.ceil(explicit)
        : Math.ceil(document.body ? document.body.scrollHeight : 0);
      if (h <= 0 || h === lastHeight) return;
      lastHeight = h;
      try {
        widgetPort.postMessage({ type: "resize", height: h });
      } catch (_) {}
    }

    function scheduleMeasure() {
      if (rafPending) return;
      rafPending = true;
      (window.requestAnimationFrame || setTimeout)(function () {
        rafPending = false;
        sendHeight();
      }, 16);
    }

    var sdk = Object.freeze({
      get theme() {
        return currentTheme;
      },
      onThemeChange: function (cb) {
        if (typeof cb !== "function") return function () {};
        themeListeners.push(cb);
        return function () {
          var idx = themeListeners.indexOf(cb);
          if (idx >= 0) themeListeners.splice(idx, 1);
        };
      },
      resize: function (heightPx) {
        sendHeight(Number(heightPx));
      },
      proposeMessage: function (text) {
        if (typeof text !== "string") return;
        widgetPort.postMessage({ type: "propose-message", text: text });
      },
      copy: function (text) {
        if (typeof text !== "string") return;
        widgetPort.postMessage({ type: "copy", text: text });
      },
      download: function (filename, content, mimeType) {
        widgetPort.postMessage({
          type: "download",
          filename: String(filename || "export.txt"),
          content: String(content || ""),
          mimeType: typeof mimeType === "string" ? mimeType : "text/plain",
        });
      },
      openLink: function (url) {
        if (typeof url !== "string") return;
        var activation = typeof navigator !== "undefined" ? navigator.userActivation : null;
        if (activation && activation.isActive === false) return;
        widgetPort.postMessage({ type: "open-link", url: url });
      },
    });

    try {
      Object.defineProperty(window, "neha", {
        value: sdk,
        writable: false,
        configurable: false,
      });
    } catch (_) {
      window.neha = sdk;
    }

    window.addEventListener("DOMContentLoaded", function () {
      try {
        document.documentElement.setAttribute("data-neha-theme", currentTheme);
      } catch (_) {}
      scheduleMeasure();
      if (typeof ResizeObserver === "function" && document.body) {
        try {
          var ro = new ResizeObserver(scheduleMeasure);
          ro.observe(document.body);
        } catch (_) {}
      }
    });
    window.addEventListener("load", scheduleMeasure);
    window.addEventListener("error", function (event) {
      try {
        widgetPort.postMessage({
          type: "runtime-error",
          message: String((event && event.message) || "Script error"),
        });
      } catch (_) {}
    });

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
    post({ neha: "widget-navigation" });
    if (inner) {
      try {
        inner.setAttribute("srcdoc", "");
      } catch (_) {}
    }
  }

  function normalizeLang(raw) {
    return raw === "zh-CN" || raw === "en-US" ? raw : "en";
  }

  function buildSrcdoc(data) {
    var theme = data.resolvedTheme === "dark" ? "dark" : "light";
    // Only whitelisted literals reach this attribute (escaped defensively).
    // HTML5 only adds attributes from a later `<html>` start tag when the root
    // element lacks them, so this host-supplied locale stays authoritative.
    var lang = escapeAttribute(normalizeLang(data.locale));
    var cspMeta =
      '<meta charset="utf-8">' +
      '<meta name="viewport" content="width=device-width,initial-scale=1">' +
      '<meta http-equiv="Content-Security-Policy" content="' +
      escapeAttribute(
        "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
      ) +
      '">';
    var headParts = [cspMeta];
    if (typeof data.baseCss === "string" && data.baseCss.length > 0) {
      headParts.push("<style>" + escapeStyle(data.baseCss) + "</style>");
    }
    if (Array.isArray(data.libStyles)) {
      for (var i = 0; i < data.libStyles.length; i++) {
        if (typeof data.libStyles[i] === "string" && data.libStyles[i].length > 0) {
          headParts.push("<style>" + escapeStyle(data.libStyles[i]) + "</style>");
        }
      }
    }
    headParts.push(
      "<scr" +
        "ipt>(" +
        widgetRelay.toString() +
        ")(" +
        JSON.stringify(theme) +
        ");</scr" +
        "ipt>"
    );
    if (Array.isArray(data.libScripts)) {
      for (var j = 0; j < data.libScripts.length; j++) {
        if (typeof data.libScripts[j] === "string" && data.libScripts[j].length > 0) {
          headParts.push("<scr" + "ipt>" + escapeScript(data.libScripts[j]) + "</scr" + "ipt>");
        }
      }
    }
    var prelude = headParts.join("\n");
    // Strip only an optional leading <!doctype ...> and prepend the trusted
    // CSP/style/relay/library prelude unconditionally ahead of any untrusted
    // widget markup. Never search untrusted HTML for <head>/<html> (which can
    // be shadowed by comments, <title>, <header>, or missing tags) and never
    // pass bundled library code as a String.prototype.replace replacement
    // string (where `$&`, `` $` ``, `$1` in Chart.js/KaTeX/D3 corrupt output).
    var stripped = data.html.replace(/^\s*<!doctype\s+[^>]*>/i, "");
    return "<!doctype html>\n<html lang=\"" + lang + "\">\n" + prelude + "\n" + stripped;
  }

  function mount(data) {
    if (mounted) return;
    if (typeof data.html !== "string") return;
    mounted = true;
    document.documentElement.lang = normalizeLang(data.locale);
    document.documentElement.style.colorScheme =
      data.resolvedTheme === "dark" ? "dark" : "light";
    var template = document.getElementById("neha-widget-frame");
    var frame = template.content.firstElementChild.cloneNode(true);
    frame.srcdoc = buildSrcdoc(data);
    var firstLoad = true;
    frame.addEventListener("load", function () {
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
      if (event.origin !== parentOrigin || !data || typeof data !== "object") return;
      if (data.neha === "mount") {
        mount(data);
        return;
      }
      if (inert) return;
      if (data.neha === "widget-theme") {
        document.documentElement.style.colorScheme =
          data.theme === "dark" ? "dark" : "light";
        if (port) {
          try {
            port.postMessage({ type: "theme", theme: data.theme });
          } catch (_) {}
        }
      }
      return;
    }
    if (!inner || event.source !== inner.contentWindow) return;
    if (inert) return;
    if (data && typeof data === "object" && data.__nehaEscape === true) {
      post({ neha: "widget-escape" });
      return;
    }
    if (data && typeof data === "object" && data.__nehaPort === true && !port) {
      if (!event.ports || event.ports.length !== 1) return;
      port = event.ports[0];
      port.onmessage = function (message) {
        if (inert) return;
        post({ neha: "widget-message", payload: message.data });
      };
      post({ neha: "widget-mounted" });
    }
  });

  post({ neha: "widget-ready" });
})();
</script>
</body>
</html>
"##;

/// Standalone `window.neha` shim injected into promoted Pages and exported
/// HTML files so widgets never throw when opened outside the chat sandbox.
/// Served at `/api/widgets/assets/shim.js` as the single authoritative copy
/// shared by server-side promotion and client-side Export HTML.
pub(crate) const STANDALONE_NEHA_SHIM: &str = r##"(function () {
  "use strict";
  var XLINK_NS = "http://www.w3.org/1999/xlink";
  var embedded = window.parent !== window;
  function rawHref(anchor) {
    var value = anchor.getAttribute("href");
    if (value !== null) return value;
    try {
      value = anchor.getAttributeNS(XLINK_NS, "href");
    } catch (_) {
      value = null;
    }
    if (value !== null && value !== undefined) return value;
    return anchor.getAttribute("xlink:href");
  }
  function anchorFromEvent(event) {
    var target = event && event.target;
    if (!target || typeof target.closest !== "function") return null;
    var anchor = null;
    try {
      anchor = target.closest("a[href], a[xlink\\:href]");
    } catch (_) {
      anchor = null;
    }
    if (!anchor) {
      anchor = target.closest("a");
      if (anchor && rawHref(anchor) === null) anchor = null;
    }
    return anchor;
  }
  function allowedLink(raw) {
    if (typeof raw !== "string" || raw === "") return false;
    if (raw.indexOf("neha:") === 0) return raw.indexOf("neha://") !== 0;
    try {
      var parsed = new URL(raw);
      if (parsed.username || parsed.password) return false;
      if (parsed.protocol === "https:") return parsed.hostname !== "";
      if (
        parsed.protocol === "http:" &&
        (parsed.hostname === "localhost" ||
          parsed.hostname === "127.0.0.1" ||
          parsed.hostname === "[::1]")
      ) {
        return true;
      }
    } catch (_) {}
    return false;
  }
  function interceptAnchor(event) {
    if (!event || event.defaultPrevented) return;
    if (event.type === "auxclick" && event.button !== 1) return;
    var anchor = anchorFromEvent(event);
    if (!anchor) return;
    var href = rawHref(anchor);
    if (href === null) return;
    if (href.charAt(0) === "#") {
      if (href === "#") event.preventDefault();
      return;
    }
    if (!embedded) {
      if (href.trim().slice(0, 5).toLowerCase() === "neha:") event.preventDefault();
      return;
    }
    event.preventDefault();
    if (event.isTrusted !== true) return;
    if (!allowedLink(href)) return;
    try {
      window.parent.postMessage({ neha: "page-open-link", url: href }, "*");
    } catch (_) {}
  }
  document.addEventListener("click", interceptAnchor, false);
  document.addEventListener("auxclick", interceptAnchor, false);
  var ALLOWED_EXT = {
    ".csv": "text/csv;charset=utf-8",
    ".json": "application/json;charset=utf-8",
    ".txt": "text/plain;charset=utf-8",
    ".md": "text/markdown;charset=utf-8"
  };
  var MAX_DOWNLOAD_BYTES = 2 * 1024 * 1024;
  var mq = typeof window.matchMedia === "function" ? window.matchMedia("(prefers-color-scheme: dark)") : null;
  var currentTheme = (mq && mq.matches) ? "dark" : "light";
  var listeners = [];
  function applyTheme(next) {
    if (next !== "light" && next !== "dark") return;
    currentTheme = next;
    try { document.documentElement.setAttribute("data-neha-theme", currentTheme); } catch (_) {}
    for (var i = 0; i < listeners.length; i++) {
      try { listeners[i](currentTheme); } catch (_) {}
    }
  }
  function safeDownloadMeta(raw) {
    if (typeof raw !== "string") return null;
    var cleaned = raw.replace(/[\r\n\t\0]/g, "").replace(/^.*[/\\]/, "").trim();
    if (!cleaned || cleaned.charAt(0) === "." || cleaned.length > 120) return null;
    var dot = cleaned.lastIndexOf(".");
    if (dot <= 0) return null;
    var ext = cleaned.slice(dot).toLowerCase();
    var mime = ALLOWED_EXT[ext];
    return mime ? { filename: cleaned, mime: mime } : null;
  }
  function safeExternalUrl(raw) {
    if (typeof raw !== "string") return null;
    var trimmed = raw.trim();
    if (!trimmed || trimmed.length > 4096 || /[\u0000-\u001f\u007f]/.test(trimmed)) return null;
    try {
      var parsed = new URL(trimmed);
      if (parsed.username || parsed.password) return null;
      if (parsed.protocol === "https:") return parsed.href;
      if (
        parsed.protocol === "http:" &&
        (parsed.hostname === "localhost" || parsed.hostname === "127.0.0.1" || parsed.hostname === "[::1]")
      ) {
        return parsed.href;
      }
      return null;
    } catch (_) {
      return null;
    }
  }
  applyTheme(currentTheme);
  if (mq && typeof mq.addEventListener === "function") {
    mq.addEventListener("change", function (e) { applyTheme(e.matches ? "dark" : "light"); });
  }
  window.addEventListener("message", function (event) {
    var d = event && event.data;
    if (d && typeof d === "object" && d.type === "neha-theme" && (d.theme === "light" || d.theme === "dark")) {
      applyTheme(d.theme);
    }
  });
  var sdk = Object.freeze({
    get theme() { return currentTheme; },
    onThemeChange: function (cb) {
      if (typeof cb !== "function") return function () {};
      listeners.push(cb);
      return function () {
        var idx = listeners.indexOf(cb);
        if (idx >= 0) listeners.splice(idx, 1);
      };
    },
    resize: function () {},
    proposeMessage: function () {},
    copy: function (text) {
      try { if (navigator.clipboard) navigator.clipboard.writeText(String(text)).catch(function () {}); } catch (_) {}
    },
    download: function (filename, content) {
      try {
        var meta = safeDownloadMeta(filename);
        if (!meta || typeof content !== "string") return;
        var bytes = typeof TextEncoder === "function" ? new TextEncoder().encode(content) : null;
        if (bytes ? bytes.byteLength > MAX_DOWNLOAD_BYTES : content.length * 4 > MAX_DOWNLOAD_BYTES) return;
        var blob = new Blob([bytes || content], { type: meta.mime });
        var url = URL.createObjectURL(blob);
        var a = document.createElement("a");
        a.href = url;
        a.download = meta.filename;
        document.body.appendChild(a);
        a.click();
        a.remove();
        setTimeout(function () { URL.revokeObjectURL(url); }, 1000);
      } catch (_) {}
    },
    openLink: function (url) {
      if (typeof url !== "string") return;
      var activation = typeof navigator !== "undefined" ? navigator.userActivation : null;
      if (activation && activation.isActive === false) return;
      if (embedded) {
        try { window.parent.postMessage({ neha: "page-open-link", url: url }, "*"); } catch (_) {}
        return;
      }
      var safe = safeExternalUrl(url);
      if (safe) {
        try { window.open(safe, "_blank", "noopener,noreferrer"); } catch (_) {}
      }
    },
  });
  try {
    Object.defineProperty(window, "neha", { value: sdk, writable: false, configurable: false });
  } catch (_) {
    window.neha = sdk;
  }
})();"##;

/// Serves the zero-network widget sandbox relay page (`GET /api/widgets/sandbox`).
pub(super) async fn widget_sandbox() -> Response {
    (
        [
            (CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
            (CACHE_CONTROL, "no-store".to_owned()),
            (
                HeaderName::from_static("content-security-policy"),
                WIDGET_SANDBOX_CSP.to_owned(),
            ),
            (
                HeaderName::from_static("x-frame-options"),
                "SAMEORIGIN".to_owned(),
            ),
            (
                HeaderName::from_static("x-content-type-options"),
                "nosniff".to_owned(),
            ),
        ],
        WIDGET_SANDBOX_PAGE,
    )
        .into_response()
}

/// Resolves one allowlisted offline widget asset file from `server.ui/widget-libs/`.
async fn read_bundled_widget_lib(server: &SpaceServer, file_name: &str) -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(ui_dir) = &server.ui {
        candidates.push(ui_dir.join("widget-libs").join(file_name));
    }
    for path in candidates {
        if let Ok(bytes) = tokio::fs::read(&path).await
            && let Ok(text) = String::from_utf8(bytes)
        {
            return Some(text);
        }
    }
    None
}

/// Serves one whitelisted offline widget runtime asset (`GET /api/widgets/assets/{name}`).
pub(super) async fn widget_asset(
    State(server): State<Arc<SpaceServer>>,
    PathParams(name): PathParams<String>,
) -> Result<Response, ApiError> {
    let (content_type, body) = match name.as_str() {
        "base.css" => ("text/css; charset=utf-8", NEHA_WIDGET_BASE_CSS.to_owned()),
        "shim.js" => (
            "text/javascript; charset=utf-8",
            STANDALONE_NEHA_SHIM.to_owned(),
        ),
        "chart.js" => (
            "text/javascript; charset=utf-8",
            read_bundled_widget_lib(&server, "chart.js")
                .await
                .ok_or_else(|| ApiError::not_found("widget asset not bundled"))?,
        ),
        "katex.js" => (
            "text/javascript; charset=utf-8",
            read_bundled_widget_lib(&server, "katex.js")
                .await
                .ok_or_else(|| ApiError::not_found("widget asset not bundled"))?,
        ),
        "katex.css" => (
            "text/css; charset=utf-8",
            read_bundled_widget_lib(&server, "katex.css")
                .await
                .ok_or_else(|| ApiError::not_found("widget asset not bundled"))?,
        ),
        "d3.js" => (
            "text/javascript; charset=utf-8",
            read_bundled_widget_lib(&server, "d3.js")
                .await
                .ok_or_else(|| ApiError::not_found("widget asset not bundled"))?,
        ),
        _ => return Err(ApiError::not_found("no such widget asset")),
    };

    let mut response = (StatusCode::OK, body).into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// Serves the raw HTML bytes of one inline widget File (`GET /api/widgets/{file_id}/content`).
///
/// Enforces authenticated session + `reads_container(file.chat, account.id)` +
/// `text/html+neha-widget` media type, and locks down the response with
/// `Content-Security-Policy: default-src 'none'` so direct browser navigation
/// to this endpoint can never execute scripts on the Space origin.
pub(super) async fn widget_content(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(file_id): PathParams<String>,
) -> Result<Response, ApiError> {
    let file_id = file_id
        .parse::<Id>()
        .map_err(|_| ApiError::not_found("no such widget"))?;
    let file = server
        .store
        .reader()
        .file_by_id(file_id)
        .await
        .map_err(|_| ApiError::internal("the widget could not be read"))?
        .ok_or_else(|| ApiError::not_found("no such widget"))?;
    if !is_widget_media_type(&file.media_type) {
        return Err(ApiError::not_found("no such widget"));
    }
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(file.chat, account.id) {
            return Err(ApiError::not_found("no such widget"));
        }
    }
    let bytes = server
        .blobs
        .get(&file.sha256)
        .await
        .map_err(|_| ApiError::not_found("no such widget"))?;
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static("default-src 'none'"),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    Ok(response)
}

/// Promotes one inline widget Card into a durable, 100% self-contained
/// standalone Page (`POST /api/widgets/{message_id}/promote`).
///
/// Never mutates the original immutable `MessageAdded` event; inlines
/// `neha-widget-base.css` (when `theme == "app"`) or
/// `ISOLATED_WIDGET_SCROLLBAR_CSS` (when `theme == "isolated"`), declared
/// offline `libs`, and the standalone `window.neha` shim so Public Pages
/// (`/p/<token>`) and HTML exports work completely offline.
pub(super) async fn widget_promote(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(message_id): PathParams<String>,
) -> Result<Json<PromoteWidgetResult>, ApiError> {
    let message_id = message_id
        .parse::<Id>()
        .map_err(|_| ApiError::not_found("no such widget"))?;
    let context = server.command_context();
    commands::admit_write_gate(&context, account.id, true).await?;

    let message = server
        .store
        .reader()
        .message_by_id(message_id)
        .await
        .map_err(|_| ApiError::internal("the widget message could not be read"))?
        .ok_or_else(|| ApiError::not_found("no such widget"))?;
    let Some(card) = message.card.as_ref() else {
        return Err(ApiError::not_found("no such widget"));
    };
    if card.kind != WIDGET_CARD_KIND {
        return Err(ApiError::not_found("no such widget"));
    }
    let Some(file_id) = card.file else {
        return Err(ApiError::not_found("no such widget"));
    };
    let widget_input = card
        .input
        .as_ref()
        .and_then(|input| WidgetCardInput::from_json_value(input).ok())
        .ok_or_else(|| ApiError::not_found("no such widget"))?;

    let bot_id = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_id = match message.author {
            Author::Bot(bot) => bot,
            Author::User(_) => state
                .chats
                .get(&message.chat)
                .map(|chat| chat.bot)
                .ok_or_else(|| ApiError::not_found("no such widget"))?,
        };
        check_widget_promote_access(&state, message.chat, account.id, bot_id)?;
        bot_id
    };

    let file = server
        .store
        .reader()
        .file_by_id(file_id)
        .await
        .map_err(|_| ApiError::internal("the widget file could not be read"))?
        .ok_or_else(|| ApiError::not_found("no such widget"))?;
    if file.chat != message.chat || !is_widget_media_type(&file.media_type) {
        return Err(ApiError::not_found("no such widget"));
    }
    let raw_bytes = server
        .blobs
        .get(&file.sha256)
        .await
        .map_err(|_| ApiError::not_found("no such widget"))?;
    let raw_html = String::from_utf8(raw_bytes)
        .map_err(|_| ApiError::internal("the widget HTML is not valid UTF-8"))?;

    let mut lib_styles: Vec<String> = Vec::new();
    let mut lib_scripts: Vec<String> = Vec::new();
    for lib in &widget_input.libs {
        match lib {
            WidgetLib::ChartJs => {
                if let Some(js) = read_bundled_widget_lib(&server, "chart.js").await {
                    lib_scripts.push(js);
                }
            }
            WidgetLib::Katex => {
                if let Some(css) = read_bundled_widget_lib(&server, "katex.css").await {
                    lib_styles.push(css);
                }
                if let Some(js) = read_bundled_widget_lib(&server, "katex.js").await {
                    lib_scripts.push(js);
                }
            }
            WidgetLib::D3 => {
                if let Some(js) = read_bundled_widget_lib(&server, "d3.js").await {
                    lib_scripts.push(js);
                }
            }
        }
    }

    let standalone =
        assemble_standalone_widget_html(&raw_html, &widget_input, &lib_styles, &lib_scripts);
    let standalone_bytes = standalone.into_bytes();
    if standalone_bytes.is_empty() || standalone_bytes.len() as u64 > MAX_PAGE_BYTES {
        return Err(ApiError::invalid_argument(
            "the promoted Page exceeds the 2 MiB Page limit",
        ));
    }

    let title = truncate_page_title(widget_input.title.trim());
    check_page_title(&title).map_err(|error| ApiError::invalid_argument(error.to_string()))?;

    let _library = server.locks.library().await;
    let _reservation = server
        .file_quota
        .reserve(server.store.backend(), standalone_bytes.len() as u64)
        .await?;
    let sha256 = server.blobs.put_slice(&standalone_bytes).await?;

    // Re-check write, archive, and Bot liveness under the library lock right
    // before commit so concurrent role revocations, archives, or Bot deletions
    // never slip through.
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        check_widget_promote_access(&state, message.chat, account.id, bot_id)?;
    }

    let page = Id::new();
    let version = 1u32;
    let created = EventDraft::new(
        EventKind::PageCreated,
        Author::Bot(bot_id),
        serde_json::to_value(PageCreated {
            page,
            owner: account.id,
            bot: bot_id,
            source_chat: message.chat,
            title: title.clone(),
        })
        .map_err(|error| ApiError::internal(error.to_string()))?,
    )
    .acting(account.id);
    let saved = EventDraft::new(
        EventKind::PageSaved,
        Author::Bot(bot_id),
        serde_json::to_value(PageSaved {
            page,
            version,
            media_type: PAGE_MEDIA_TYPE.to_owned(),
            size: standalone_bytes.len() as u64,
            sha256,
        })
        .map_err(|error| ApiError::internal(error.to_string()))?,
    )
    .acting(account.id);

    let result = PromoteWidgetResult {
        page,
        title,
        version,
        chat: message.chat,
    };
    let command_id = Id::new();
    let fingerprint = format!("widget.promote:{}:{message_id}:{page}", account.id);
    let result_json =
        serde_json::to_value(&result).map_err(|error| ApiError::internal(error.to_string()))?;
    server
        .store
        .append(
            AppendRequest::new(command_id, fingerprint, vec![created, saved])
                .with_actor(account.id)
                .with_result(result_json),
        )
        .await
        .map_err(store_error)?;

    Ok(Json(result))
}

/// Checks whether `account` may promote a widget in `chat` authored by `bot_id`
/// into a durable Page.
///
/// Mirrors `require_file_post` so read-only Group/Board members cannot publish
/// shared Pages, archived containers reject writes with `409 Conflict`, and a
/// deleted Bot returns `404 Not Found` before writing any Blob or event.
fn check_widget_promote_access(
    state: &RecordState,
    chat: Id,
    account: Id,
    bot_id: Id,
) -> Result<(), ApiError> {
    if !state.reads_container(chat, account) {
        return Err(ApiError::not_found("no such widget"));
    }
    if state.container_archived(chat) {
        let label = match state.container_kind(chat) {
            Some(ContainerKind::Group) => "the Group is archived",
            _ => "the Board is archived",
        };
        return Err(ApiError::conflict(label));
    }
    if state.is_threaded_container(chat)
        && !state
            .container_role(chat, account)
            .is_some_and(|role| role.includes(GroupRole::Post))
    {
        return Err(ApiError::forbidden(
            "a reader cannot save a Page in this Group or Board",
        ));
    }
    if !state.bots.contains_key(&bot_id) {
        return Err(ApiError::not_found("no such widget"));
    }
    Ok(())
}

/// Truncates a widget title cleanly on a UTF-8 character boundary to fit
/// [`MAX_PAGE_TITLE_BYTES`] (200 bytes) so 67–100 character CJK titles promote
/// without failing Page title validation.
fn truncate_page_title(title: &str) -> String {
    if title.len() <= MAX_PAGE_TITLE_BYTES {
        return title.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in title.char_indices() {
        let next = idx + ch.len_utf8();
        if next > MAX_PAGE_TITLE_BYTES {
            break;
        }
        end = next;
    }
    title[..end].trim_end().to_owned()
}

/// Assembles a 100% self-contained standalone HTML document from a widget's
/// raw HTML, metadata, and bundled offline assets.
pub(crate) fn assemble_standalone_widget_html(
    raw_html: &str,
    input: &WidgetCardInput,
    lib_styles: &[String],
    lib_scripts: &[String],
) -> String {
    let mut head = String::new();
    head.push_str("<meta charset=\"utf-8\">\n");
    head.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n");
    head.push_str(&format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{WIDGET_INNER_META_CSP}\">\n"
    ));
    head.push_str(&format!("<title>{}</title>\n", escape_html(&input.title)));
    let base_css = match input.theme {
        WidgetTheme::App => NEHA_WIDGET_BASE_CSS,
        WidgetTheme::Isolated => ISOLATED_WIDGET_SCROLLBAR_CSS,
    };
    head.push_str("<style>\n");
    head.push_str(&escape_style_tag(base_css));
    head.push_str("\n</style>\n");
    for css in lib_styles {
        if !css.is_empty() {
            head.push_str("<style>\n");
            head.push_str(&escape_style_tag(css));
            head.push_str("\n</style>\n");
        }
    }
    head.push_str("<script>\n");
    head.push_str(&escape_script_tag(STANDALONE_NEHA_SHIM));
    head.push_str("\n</script>\n");
    for js in lib_scripts {
        if !js.is_empty() {
            head.push_str("<script>\n");
            head.push_str(&escape_script_tag(js));
            head.push_str("\n</script>\n");
        }
    }

    // Strip only an optional leading `<!doctype ...>` and emit the trusted
    // prelude unconditionally ahead of any untrusted widget markup. HTML5 tree
    // construction opens `<head>` for leading metadata/styles/scripts and merges
    // any subsequent `<html>`/`<head>` tags, so comments, `<title>`, `<header>`,
    // or missing `<html>` tags can never shadow or bypass the CSP or shim.
    let stripped = strip_leading_doctype(raw_html);
    // Promote carries no locale context, so standalone Pages default to `en`.
    // HTML5 never overwrites an attribute already present on the root `<html>`,
    // so emitting `lang="en"` would lock out a model-authored `<html lang>`.
    // Omit the default when the widget markup declares its own `lang`.
    let html_open = if leading_html_declares_lang(stripped) {
        "<html>"
    } else {
        "<html lang=\"en\">"
    };
    format!("<!doctype html>\n{html_open}\n{head}{stripped}\n")
}

/// Returns whether `html` opens with an `<html>` start tag that declares its
/// own `lang` attribute, skipping leading whitespace and HTML comments.
fn leading_html_declares_lang(html: &str) -> bool {
    let mut rest = html.trim_start();
    while let Some(after) = rest.strip_prefix("<!--") {
        let Some(end) = after.find("-->") else {
            return false;
        };
        rest = after[end + 3..].trim_start();
    }
    let bytes = rest.as_bytes();
    if bytes.len() < 5 || !bytes[..5].eq_ignore_ascii_case(b"<html") {
        return false;
    }
    let after_name = &rest[5..];
    if !after_name
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(*byte, b'>' | b'/'))
    {
        return false;
    }
    let Some(tag_end) = after_name.find('>') else {
        return false;
    };
    let attrs = &after_name[..tag_end];
    let attr_bytes = attrs.as_bytes();
    let mut index = 0;
    while index < attr_bytes.len() {
        while index < attr_bytes.len()
            && (attr_bytes[index].is_ascii_whitespace() || attr_bytes[index] == b'/')
        {
            index += 1;
        }
        if index >= attr_bytes.len() {
            break;
        }
        let name_start = index;
        while index < attr_bytes.len()
            && !attr_bytes[index].is_ascii_whitespace()
            && !matches!(attr_bytes[index], b'=' | b'>' | b'/')
        {
            index += 1;
        }
        let name = &attrs[name_start..index];
        let mut next = index;
        while next < attr_bytes.len() && attr_bytes[next].is_ascii_whitespace() {
            next += 1;
        }
        if next < attr_bytes.len() && attr_bytes[next] == b'=' {
            next += 1;
            while next < attr_bytes.len() && attr_bytes[next].is_ascii_whitespace() {
                next += 1;
            }
            if next < attr_bytes.len() && matches!(attr_bytes[next], b'"' | b'\'') {
                let quote = attr_bytes[next];
                next += 1;
                let value_start = next;
                while next < attr_bytes.len() && attr_bytes[next] != quote {
                    next += 1;
                }
                let value = &attrs[value_start..next];
                if next < attr_bytes.len() {
                    next += 1;
                }
                if name.eq_ignore_ascii_case("lang") && !value.trim().is_empty() {
                    return true;
                }
            } else {
                let value_start = next;
                while next < attr_bytes.len()
                    && !attr_bytes[next].is_ascii_whitespace()
                    && attr_bytes[next] != b'>'
                {
                    next += 1;
                }
                let value = &attrs[value_start..next];
                if name.eq_ignore_ascii_case("lang") && !value.trim().is_empty() {
                    return true;
                }
            }
            index = next;
        } else {
            index = next;
        }
    }
    false
}

fn strip_leading_doctype(html: &str) -> &str {
    let trimmed = html.trim_start();
    let prefix: String = trimmed
        .chars()
        .take(10)
        .collect::<String>()
        .to_ascii_lowercase();
    if prefix.starts_with("<!doctype")
        && let Some(end) = trimmed.find('>')
    {
        return trimmed[end + 1..].trim_start_matches(['\r', '\n']);
    }
    html
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn escape_script_tag(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let lower = code.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(pos) = lower[cursor..].find("</script") {
        let abs = cursor + pos;
        out.push_str(&code[cursor..abs]);
        out.push_str("<\\/script");
        cursor = abs + "</script".len();
    }
    out.push_str(&code[cursor..]);
    out
}

fn escape_style_tag(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let lower = css.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(pos) = lower[cursor..].find("</style") {
        let abs = cursor + pos;
        out.push_str(&css[cursor..abs]);
        out.push_str("<\\/style");
        cursor = abs + "</style".len();
    }
    out.push_str(&css[cursor..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_sandbox_csp_forbids_all_external_network_and_frames() {
        assert!(WIDGET_SANDBOX_CSP.contains("default-src 'none'"));
        assert!(WIDGET_SANDBOX_CSP.contains("connect-src 'none'"));
        assert!(WIDGET_SANDBOX_CSP.contains("frame-src 'none'"));
        assert!(WIDGET_SANDBOX_CSP.contains("object-src 'none'"));
        assert!(WIDGET_SANDBOX_CSP.contains("base-uri 'none'"));
        assert!(WIDGET_SANDBOX_CSP.contains("form-action 'none'"));
        assert!(WIDGET_SANDBOX_CSP.contains("frame-ancestors 'self'"));
        assert!(!WIDGET_SANDBOX_CSP.contains("https:"));
        assert!(!WIDGET_SANDBOX_CSP.contains("http:"));
        assert!(!WIDGET_SANDBOX_CSP.contains("blob:"));
    }

    #[test]
    fn widget_sandbox_page_keeps_strict_sandbox_and_zero_network_inner_csp() {
        assert!(WIDGET_SANDBOX_PAGE.contains(r#"sandbox="allow-scripts""#));
        assert!(!WIDGET_SANDBOX_PAGE.contains("allow-same-origin"));
        assert!(!WIDGET_SANDBOX_PAGE.contains("allow-top-navigation"));
        assert!(!WIDGET_SANDBOX_PAGE.contains("allow-popups"));
        assert!(WIDGET_SANDBOX_PAGE.contains("connect-src 'none'"));
        assert!(WIDGET_SANDBOX_PAGE.contains("proposeMessage"));
        assert!(WIDGET_SANDBOX_PAGE.contains("onThemeChange"));
        assert!(
            WIDGET_SANDBOX_PAGE
                .contains(r#"document.addEventListener("click", interceptAnchor, false)"#)
        );
        assert!(
            WIDGET_SANDBOX_PAGE
                .contains(r#"document.addEventListener("auxclick", interceptAnchor, false)"#)
        );
        assert!(WIDGET_SANDBOX_PAGE.contains("event.defaultPrevented"));
        assert!(WIDGET_SANDBOX_PAGE.contains("event.isTrusted !== true"));
        assert!(
            WIDGET_SANDBOX_PAGE
                .contains(r#"if (event.type === "auxclick" && event.button !== 1) return;"#)
        );
        assert!(WIDGET_SANDBOX_PAGE.contains(r#"getAttribute("href")"#));
        assert!(WIDGET_SANDBOX_PAGE.contains("getAttributeNS(XLINK_NS"));
        assert!(WIDGET_SANDBOX_PAGE.contains("navigator.userActivation"));
        assert!(WIDGET_SANDBOX_PAGE.contains("scrollToHash"));
        assert!(WIDGET_SANDBOX_PAGE.contains("scrollIntoView"));
        assert!(WIDGET_SANDBOX_PAGE.contains("open-link"));
        assert!(!WIDGET_SANDBOX_PAGE.contains("documentElement.scrollHeight"));
        assert!(!WIDGET_SANDBOX_PAGE.contains("ro.observe(document.documentElement)"));
        assert!(!WIDGET_SANDBOX_PAGE.contains(r#"parentWindow.postMessage(message, "*")"#));
        assert!(WIDGET_SANDBOX_PAGE.contains(r#"parentOrigin === "null""#));
        assert!(WIDGET_SANDBOX_PAGE.contains("event.origin !== parentOrigin"));
        assert!(WIDGET_SANDBOX_PAGE.contains(
            r#"    document.documentElement.style.colorScheme =
      data.resolvedTheme === "dark" ? "dark" : "light";"#
        ));
        assert!(WIDGET_SANDBOX_PAGE.contains("function normalizeLang(raw)"));
        assert!(
            WIDGET_SANDBOX_PAGE
                .contains(r#"return raw === "zh-CN" || raw === "en-US" ? raw : "en";"#)
        );
        assert!(
            WIDGET_SANDBOX_PAGE.contains("var lang = escapeAttribute(normalizeLang(data.locale));")
        );
        assert!(WIDGET_SANDBOX_PAGE.contains(
            r#"return "<!doctype html>\n<html lang=\"" + lang + "\">\n" + prelude + "\n" + stripped;"#
        ));
        assert!(
            WIDGET_SANDBOX_PAGE
                .contains("document.documentElement.lang = normalizeLang(data.locale);")
        );
        assert!(WIDGET_SANDBOX_PAGE.contains(
            r#"        document.documentElement.style.colorScheme =
          data.theme === "dark" ? "dark" : "light";"#
        ));
        assert!(STANDALONE_NEHA_SHIM.contains("page-open-link"));
        assert!(STANDALONE_NEHA_SHIM.contains("window.parent !== window"));
        assert!(STANDALONE_NEHA_SHIM.contains("event.defaultPrevented"));
        assert!(STANDALONE_NEHA_SHIM.contains("event.isTrusted !== true"));
        assert!(
            STANDALONE_NEHA_SHIM
                .contains(r#"if (event.type === "auxclick" && event.button !== 1) return;"#)
        );
        assert!(STANDALONE_NEHA_SHIM.contains("neha://"));
        assert!(STANDALONE_NEHA_SHIM.contains("navigator.userActivation"));
        assert!(STANDALONE_NEHA_SHIM.contains("href.trim().slice(0, 5)"));
        assert!(!STANDALONE_NEHA_SHIM.contains("\".html\""));
        assert!(!STANDALONE_NEHA_SHIM.contains("\".svg\""));
    }

    #[test]
    fn standalone_assembler_inlines_base_css_libs_shim_and_escapes_closing_tags() {
        let input = WidgetCardInput {
            title: "ROI <Calc>".to_owned(),
            description: Some("Interactive model".to_owned()),
            height: None,
            libs: vec![WidgetLib::ChartJs],
            theme: WidgetTheme::App,
        };
        let doc = assemble_standalone_widget_html(
            "<div>hello</div>",
            &input,
            &["body{color:red}</style>".to_owned()],
            &["window.Chart=1;/*</script>*/".to_owned()],
        );
        assert!(doc.starts_with("<!doctype html>\n<html lang=\"en\">\n"));
        assert!(doc.contains("<title>ROI &lt;Calc&gt;</title>"));
        assert!(doc.contains("--ground: #ffffff;"));
        assert!(doc.contains("scrollbar-width: thin;"));
        assert!(doc.contains("window.Chart=1;/*<\\/script>*/"));
        assert!(doc.contains("body{color:red}<\\/style>"));
        assert!(doc.contains("proposeMessage: function () {}"));
        assert!(doc.contains("<div>hello</div>"));

        let isolated = WidgetCardInput {
            theme: WidgetTheme::Isolated,
            ..input
        };
        let isolated_doc = assemble_standalone_widget_html(
            "<!doctype html><html><head></head><body>ok</body></html>",
            &isolated,
            &[],
            &[],
        );
        assert!(!isolated_doc.contains("--ground: #ffffff;"));
        assert!(isolated_doc.contains("scrollbar-width: thin;"));
        assert!(isolated_doc.contains(&format!(
            "<style>\n{ISOLATED_WIDGET_SCROLLBAR_CSS}\n</style>"
        )));
        assert!(!isolated_doc.contains("scrollbar-color"));
        assert!(!isolated_doc.contains("::-webkit-scrollbar"));
        assert!(isolated_doc.contains("<body>ok</body>"));

        // A Chinese standalone Page keeps its model-authored `<html lang="zh-CN">`
        // instead of being locked to the default `en`.
        let chinese = assemble_standalone_widget_html(
            "<!doctype html><html lang=\"zh-CN\"><head></head><body><p>你好</p></body></html>",
            &isolated,
            &[],
            &[],
        );
        assert!(chinese.starts_with("<!doctype html>\n<html>\n"));
        assert!(!chinese.starts_with("<!doctype html>\n<html lang=\"en\">\n"));
        assert!(chinese.contains("<html lang=\"zh-CN\">"));
        assert!(leading_html_declares_lang(
            "<!-- comment --> <HTML LANG='zh-CN'>"
        ));
        assert!(!leading_html_declares_lang("<html><head></head>"));
        assert!(!leading_html_declares_lang("<html data-lang=\"zh-CN\">"));
        assert!(!leading_html_declares_lang("<div>no html</div>"));

        // Tricky HTML edge cases: missing <html>/<head>, comment-shadowed <head>,
        // <header> tag, and `$&`/`$`/`$1` replacement tokens in bundled JS.
        for tricky in [
            "<!doctype html><script>alert(1)</script>",
            "<!doctype html><!-- <head> --><header>Title</header><div>ok</div>",
        ] {
            let assembled = assemble_standalone_widget_html(
                tricky,
                &isolated,
                &[],
                &["var s = '$& $` $1';".to_owned()],
            );
            assert!(
                assembled
                    .starts_with("<!doctype html>\n<html lang=\"en\">\n<meta charset=\"utf-8\">")
            );
            let csp_pos = assembled
                .find("Content-Security-Policy")
                .expect("CSP meta present");
            let shim_pos = assembled
                .find("proposeMessage: function () {}")
                .expect("shim present");
            let lib_pos = assembled
                .find("var s = '$& $` $1';")
                .expect("lib preserved verbatim without $ substitution");
            let body_pos = assembled
                .find(strip_leading_doctype(tricky))
                .expect("widget bytes preserved");
            assert!(csp_pos < shim_pos && shim_pos < lib_pos && lib_pos < body_pos);
        }

        // 100-char CJK title (300 UTF-8 bytes) truncates cleanly to <= 200 UTF-8 bytes.
        let cjk_title = "复".repeat(100);
        let truncated = truncate_page_title(&cjk_title);
        assert!(truncated.len() <= MAX_PAGE_TITLE_BYTES);
        assert!(check_page_title(&truncated).is_ok());
    }

    #[test]
    fn widget_base_css_keeps_light_dark_and_media_token_parity_and_primitives() {
        let dark_idx = NEHA_WIDGET_BASE_CSS
            .find(r#":root[data-neha-theme="dark"]"#)
            .expect("explicit dark theme block");
        let media_idx = NEHA_WIDGET_BASE_CSS
            .find("@media (prefers-color-scheme: dark)")
            .expect("prefers-color-scheme dark block");
        let media_end = media_idx
            + NEHA_WIDGET_BASE_CSS[media_idx..]
                .find("\n  }\n}")
                .expect("closing braces of prefers-color-scheme dark block")
            + "\n  }\n}".len();
        let forced_idx = NEHA_WIDGET_BASE_CSS
            .find("@media (forced-colors: active)")
            .expect("forced-colors block");
        assert!(dark_idx < media_idx && media_end < forced_idx);

        let light_block = &NEHA_WIDGET_BASE_CSS[..dark_idx];
        let dark_block = &NEHA_WIDGET_BASE_CSS[dark_idx..media_idx];
        let media_block = &NEHA_WIDGET_BASE_CSS[media_idx..media_end];
        let forced_block = &NEHA_WIDGET_BASE_CSS[forced_idx..];

        // Every custom property declared in the explicit dark theme block must
        // appear verbatim (same name and value) inside `@media (prefers-color-scheme: dark)`
        // so promoted standalone HTML Pages match inline dark mode without drift.
        let mut dark_decl_count = 0usize;
        for line in dark_block.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("--") && trimmed.ends_with(';') {
                dark_decl_count += 1;
                assert!(
                    media_block.contains(trimmed),
                    "prefers-color-scheme dark block drifts on `{trimmed}`"
                );
            }
        }
        assert!(dark_decl_count >= 50, "expected dark theme tokens");

        for token in [
            "--surface:",
            "--surface-hover:",
            "--shadow-sm:",
            "--tint-blue-bg:",
            "--tint-blue-line:",
            "--tint-blue-ink:",
            "--tint-teal-bg:",
            "--tint-teal-line:",
            "--tint-teal-ink:",
            "--tint-green-bg:",
            "--tint-green-line:",
            "--tint-green-ink:",
            "--tint-amber-bg:",
            "--tint-amber-line:",
            "--tint-amber-ink:",
            "--tint-rose-bg:",
            "--tint-rose-line:",
            "--tint-rose-ink:",
            "--tint-purple-bg:",
            "--tint-purple-line:",
            "--tint-purple-ink:",
            "--line-strong:",
        ] {
            assert!(light_block.contains(token), "light block missing {token}");
            assert!(dark_block.contains(token), "dark block missing {token}");
        }

        for selector in [
            ".seg {",
            ".callout {",
            ".callout--warning {",
            ".badge {",
            ".bench {",
            ".timeline {",
            ":not(pre) > code {",
        ] {
            assert!(
                NEHA_WIDGET_BASE_CSS.contains(selector),
                "base CSS missing primitive {selector}"
            );
        }
        assert!(NEHA_WIDGET_BASE_CSS.contains("a[href]"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("text-decoration-thickness: 1px;"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("text-underline-offset: 2px;"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("a[href]:focus-visible"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("scrollbar-width: thin;"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("scrollbar-color: var(--line-strong) transparent;"));
        assert!(
            NEHA_WIDGET_BASE_CSS
                .contains("html {\n  scrollbar-color: var(--line-strong) var(--ground);\n}")
        );
        assert!(NEHA_WIDGET_BASE_CSS.contains("::-webkit-scrollbar {"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("::-webkit-scrollbar-thumb {"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("border-radius: var(--radius-lg);"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("background-clip: padding-box;"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("h1 {\n  font-size: 20px;\n}"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("table:has(tr > :nth-child(4))"));
        assert!(NEHA_WIDGET_BASE_CSS.contains(":where(table:has(tr > :nth-child(4)))"));
        assert!(NEHA_WIDGET_BASE_CSS.contains(".table-wrap {"));
        assert!(NEHA_WIDGET_BASE_CSS.contains(":where(.table-wrap > table)"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("button:disabled"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("button:hover:not(:disabled)"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("button.primary:hover:not(:disabled)"));
        assert!(NEHA_WIDGET_BASE_CSS.contains(".seg > button:hover:not(:disabled)"));
        let range_idx = NEHA_WIDGET_BASE_CSS
            .find("input[type=\"range\"]")
            .expect("range input rule");
        let disabled_idx = NEHA_WIDGET_BASE_CSS
            .find("button:disabled,")
            .expect("disabled control rule");
        assert!(
            range_idx < disabled_idx,
            "disabled controls must win over the range pointer cursor"
        );
        assert!(NEHA_WIDGET_BASE_CSS.contains("input[type=\"date\"]"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("input[type=\"email\"]"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("@media (pointer: coarse)"));
        assert!(NEHA_WIDGET_BASE_CSS.contains("@media print"));
        let coarse_idx = NEHA_WIDGET_BASE_CSS
            .find("@media (pointer: coarse)")
            .expect("coarse pointer block");
        let print_idx = NEHA_WIDGET_BASE_CSS
            .find("@media print")
            .expect("print block");
        assert!(coarse_idx < forced_idx && print_idx < forced_idx);
        let print_block = &NEHA_WIDGET_BASE_CSS[print_idx..forced_idx];
        assert!(print_block.contains(":root:not([data-neha-theme=\"light\"])"));
        assert!(print_block.contains("--chart-1: #0a0a0a;"));
        assert!(print_block.contains("--tint-blue-bg: #eff5fd;"));
        assert!(print_block.contains("--success: #166f30;"));
        assert!(print_block.contains("--ink-4: #606060;"));
        assert!(print_block.contains("  tr,\n  pre {"));

        for selector in [".panel", ".seg", ".callout", ".badge", ".bench-track"] {
            assert!(
                forced_block.contains(selector),
                "forced-colors block missing {selector}"
            );
        }
        assert!(forced_block.contains("forced-color-adjust: none;"));
    }
}
