/* The static shell's boot state. It names the same opening state the app's
 * Boot component shows, and it turns a failed module or a stalled connection
 * into an answer the reader can act on instead of an indefinite white page.
 *
 * This is fetched independently of the app module. The body may arrive before
 * or after it, so every change is applied by `render` whenever the elements
 * are available rather than assuming they exist yet. */
(() => {
  var timer = 0;
  var done = false;
  var failed = false;
  // Why this page stopped opening: the module failed, or the wait timed out.
  // The copy is derived from it at render time, so a language that arrives
  // after the failure still names the failure in the reader's language.
  var reason = null;
  var retryBound = false;
  var attempts = 0;
  var poll = 0;
  var moduleBound = false;
  var moduleScript = null;
  var boot = null;
  var label = null;
  var detail = null;
  var retry = null;
  var storedLocale = null;
  try {
    storedLocale = window.localStorage.getItem("neha.locale");
  } catch {
    storedLocale = null;
  }

  // A neutral locale (`C`, `POSIX`, or an empty list) leaves the language
  // unstated; these Chinese-region time zones then stand in as the reader's
  // language signal. An explicit `en-*` tag still keeps English.
  var CHINESE_TIME_ZONES = {
    "asia/shanghai": true,
    "asia/chongqing": true,
    "asia/harbin": true,
    "asia/urumqi": true,
    "asia/hong_kong": true,
    "asia/macau": true,
    "asia/taipei": true,
  };
  var NEUTRAL_LANGUAGE_TAG = /^(?:c|posix)(?:[._].*)?$/;

  function neutralLanguageTag(tag) {
    return tag === "" || NEUTRAL_LANGUAGE_TAG.test(tag);
  }

  function chineseTimeZone() {
    var zone;
    try {
      zone = new Intl.DateTimeFormat().resolvedOptions().timeZone;
      return typeof zone === "string" && CHINESE_TIME_ZONES[zone.trim().toLowerCase()] === true;
    } catch {
      return false;
    }
  }

  // The device language in the browser's own preference order. Older code
  // read only navigator.language, and matched "zh" without allowing "zh_CN".
  function browserLocale() {
    var languages = navigator.languages;
    var index;
    var tag;
    var neutral = true;
    if (!languages || !languages.length) {
      languages = navigator.language ? [navigator.language] : [];
    }
    for (index = 0; index < languages.length; index += 1) {
      tag = String(languages[index] || "")
        .trim()
        .toLowerCase();
      if (/^zh(?:$|[-_])/.test(tag)) return "zh-CN";
      if (/^en(?:$|[-_])/.test(tag)) return "en-US";
      if (!neutralLanguageTag(tag)) neutral = false;
    }
    return neutral && chineseTimeZone() ? "zh-CN" : "en-US";
  }

  var zh =
    storedLocale === "zh-CN"
      ? true
      : storedLocale === "en-US"
        ? false
        : browserLocale() === "zh-CN";

  function find() {
    boot = boot || document.getElementById("boot");
    label = label || document.getElementById("boot-label");
    detail = detail || document.getElementById("boot-detail");
    retry = retry || document.getElementById("boot-retry");
    if (retry && !retryBound) {
      retryBound = true;
      retry.addEventListener("click", () => {
        window.location.reload();
      });
    }
    if (!moduleBound) {
      moduleScript = moduleScript || document.querySelector('script[type="module"]');
      if (moduleScript) {
        moduleBound = true;
        moduleScript.addEventListener("error", () => window.__nehaBootFail(), { once: true });
      }
    }
  }

  function activateBootStyle() {
    var link = document.querySelector('link[data-neha-boot-style], link[href="/boot.css"]');
    if (!link) return;
    var activate = () => {
      link.media = "all";
    };
    if (link.sheet) activate();
    else link.addEventListener("load", activate, { once: true });
  }

  function failureCopy() {
    if (reason === "timeout") {
      return {
        label: zh ? "加载得比平时久。" : "This is taking longer than usual.",
        help: zh ? "检查网络连接，或稍后重试。" : "Check the connection, or try again in a moment.",
      };
    }
    return {
      label: zh ? "Neha 没能打开。" : "Neha could not open.",
      help: zh ? "检查网络连接，然后重试。" : "Check the connection, then try again.",
    };
  }

  function render() {
    var copy;
    find();
    if (!boot || !label || !detail || !retry) return false;
    if (done) {
      boot.remove();
      return true;
    }
    // The loading surface names its language either way, so a screen reader
    // and the platform font stack follow the language actually painted.
    document.documentElement.lang = zh ? "zh-CN" : "en-US";
    boot.classList.toggle("boot--failed", failed);
    boot.setAttribute("role", failed ? "alert" : "status");
    if (failed) {
      copy = failureCopy();
      label.textContent = copy.label;
      detail.textContent = copy.help;
      retry.hidden = false;
    } else {
      label.textContent = zh ? "正在打开 Space…" : "Opening the Space…";
      detail.textContent = zh
        ? "网络较慢时，可能需要稍等片刻。"
        : "On a slow connection, this can take a moment.";
      retry.hidden = true;
    }
    retry.textContent = zh ? "重试" : "Try again";
    return true;
  }

  function fail(nextReason) {
    if (done || failed) return;
    failed = true;
    reason = nextReason;
    window.clearTimeout(timer);
    render();
  }

  // A Local Space opens on a fresh random port after a restart or an update,
  // so its own storage cannot carry the reader's language. The desktop shell
  // can: read it once and repaint the loader when it differs. This includes a
  // loader already showing a failure, whose copy and button follow the
  // language too.
  function refreshDesktopLocale() {
    var desktop = window.nehaDesktop;
    if (!desktop || typeof desktop.getPreferences !== "function") return;
    var pending = null;
    try {
      pending = desktop.getPreferences();
    } catch {
      return;
    }
    if (!pending || typeof pending.then !== "function") return;
    pending.then(
      (preferences) => {
        if (done) return;
        var locale = preferences ? preferences.locale : null;
        if (locale !== "en-US" && locale !== "zh-CN") {
          locale = preferences ? preferences.systemLocale : null;
        }
        if (locale !== "en-US" && locale !== "zh-CN") return;
        var next = locale === "zh-CN";
        if (next === zh) return;
        zh = next;
        render();
      },
      () => {
        // A shell that cannot answer keeps the device language already shown.
      },
    );
  }

  window.__nehaBootDone = () => {
    if (done) return;
    done = true;
    window.clearTimeout(timer);
    render();
  };

  window.__nehaBootFail = () => {
    fail("failed");
  };

  // A module that cannot be fetched never reaches the app, so the resource
  // error is the earliest useful signal. A runtime error before the app marks
  // itself ready is equally fatal for this page.
  window.addEventListener(
    "error",
    (event) => {
      if (done || failed) return;
      var target = event.target;
      if (target === window || (target && target.tagName === "SCRIPT")) {
        window.__nehaBootFail();
      }
    },
    true,
  );

  timer = window.setTimeout(() => {
    fail("timeout");
  }, 12000);

  if (document.readyState === "loading") {
    // The body is parsed after this script. Try immediately, then poll briefly
    // rather than waiting for DOMContentLoaded, which waits for the app module.
    poll = window.setInterval(() => {
      var painted = render();
      if ((painted && moduleBound) || ++attempts > 100) window.clearInterval(poll);
    }, 20);
    document.addEventListener("DOMContentLoaded", render);
  } else {
    render();
  }
  refreshDesktopLocale();
  activateBootStyle();
})();
