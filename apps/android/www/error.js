// The fallback Capacitor shows when the Space's page cannot load. The native
// plugin knows the address that failed, so Try again does not rely on this page
// holding it.
(() => {
  const retry = document.getElementById("retry");
  const choose = document.getElementById("choose");
  const error = document.getElementById("error");

  const plugin = () => (window.Capacitor && window.Capacitor.Plugins && window.Capacitor.Plugins.NehaSpace) || null;

  function showError(message) {
    error.textContent = message;
    error.hidden = false;
  }

  function setBusy(busy) {
    retry.disabled = busy;
    retry.textContent = busy ? "Trying…" : "Try again";
  }

  retry.addEventListener("click", async () => {
    error.hidden = true;
    const bridge = plugin();
    if (!bridge) {
      showError("Open this screen in the Neha app to retry.");
      return;
    }
    setBusy(true);
    try {
      await bridge.retry();
    } catch (reason) {
      setBusy(false);
      showError((reason && reason.message) || "The Space still cannot be reached.");
    }
  });

  choose.addEventListener("click", async () => {
    error.hidden = true;
    const bridge = plugin();
    if (!bridge) {
      showError("Open this screen in the Neha app to change the Space.");
      return;
    }
    try {
      await bridge.choose();
    } catch (reason) {
      showError((reason && reason.message) || "The Space list could not open.");
    }
  });
})();
