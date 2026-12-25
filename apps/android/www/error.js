// The fallback Capacitor shows when the Space's page cannot load. The native
// plugin knows the address that failed, so Try again does not rely on this page
// holding it.
(() => {
  function initError(env = {}) {
    const win = env.window ?? globalThis;
    const doc = env.document ?? win.document;
    const nav = env.navigator ?? win.navigator;

    const retry = doc.getElementById("retry");
    const choose = doc.getElementById("choose");
    const error = doc.getElementById("error");
    const chinese = nav?.languages?.[0] || nav?.language || "en";
    const isChinese = String(chinese).toLowerCase().startsWith("zh");
    const copy = isChinese
      ? {
          title: "无法连接这个 Space。",
          detail: "请检查网络连接后重试。",
          retry: "重试",
          trying: "正在重试…",
          choose: "切换 Space",
          missingRetry: "请在 Neha 应用中打开此页面以重试。",
          missingChoose: "请在 Neha 应用中打开此页面以切换 Space。",
          retryFailed: "仍然无法连接这个 Space。",
          chooseFailed: "无法打开 Space 列表。",
        }
      : {
          title: "This Space cannot be reached.",
          detail: "Check the connection and try again.",
          retry: "Try again",
          trying: "Trying…",
          choose: "Change Space",
          missingRetry: "Open this screen in the Neha app to retry.",
          missingChoose: "Open this screen in the Neha app to change the Space.",
          retryFailed: "The Space still cannot be reached.",
          chooseFailed: "The Space list could not open.",
        };

    function writeText(id, text) {
      const node = doc.getElementById(id);
      if (node) node.textContent = text;
    }

    writeText("title", copy.title);
    writeText("detail", copy.detail);
    writeText("retry", copy.retry);
    writeText("choose", copy.choose);
    if (doc.documentElement) doc.documentElement.lang = isChinese ? "zh-CN" : "en";
    if (doc.body) doc.body.classList.remove("booting");

    const plugin = () => win.Capacitor?.Plugins?.NehaSpace || null;

    function showError(message) {
      error.textContent = message;
      error.hidden = false;
    }

    function setBusy(busy) {
      retry.disabled = busy;
      retry.textContent = busy ? copy.trying : copy.retry;
    }

    retry.addEventListener("click", async () => {
      error.hidden = true;
      const bridge = plugin();
      if (!bridge) {
        showError(copy.missingRetry);
        return;
      }
      setBusy(true);
      try {
        await bridge.retry();
      } catch (reason) {
        setBusy(false);
        showError(reason?.message || copy.retryFailed);
      }
    });

    choose.addEventListener("click", async () => {
      error.hidden = true;
      const bridge = plugin();
      if (!bridge) {
        showError(copy.missingChoose);
        return;
      }
      try {
        await bridge.choose();
      } catch (reason) {
        showError(reason?.message || copy.chooseFailed);
      }
    });
  }

  if (typeof module === "object" && module !== null && typeof module.exports === "object") {
    module.exports = { initError };
  } else {
    initError();
  }
})();
