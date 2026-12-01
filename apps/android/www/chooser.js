// The first screen the app shows, and the screen Back returns to from a
// Space's root. It only collects an address; the native plugin owns the rules
// and the Space itself owns sign-in.
(() => {
  const form = document.getElementById("form");
  const input = document.getElementById("address");
  const submit = document.getElementById("submit");
  const error = document.getElementById("error");
  const note = document.getElementById("note");

  /** The native half of the shell, when this page runs inside it. */
  const plugin = () => (window.Capacitor && window.Capacitor.Plugins && window.Capacitor.Plugins.NehaSpace) || null;

  function showError(message) {
    error.textContent = message;
    error.hidden = false;
    input.setAttribute("aria-invalid", "true");
  }

  function clearError() {
    error.hidden = true;
    error.textContent = "";
    input.removeAttribute("aria-invalid");
  }

  function setBusy(busy) {
    submit.disabled = busy;
    submit.textContent = busy ? "Connecting…" : "Continue";
  }

  async function start() {
    const bridge = plugin();
    if (!bridge) {
      document.body.classList.remove("booting");
      note.hidden = false;
      note.textContent = "This screen runs inside the Neha app.";
      return;
    }
    // A later launch opens the last Space. Back from a Space's root loads this
    // screen with ?choose=1, which keeps the chooser on screen instead.
    const choosing = new URLSearchParams(window.location.search).has("choose");
    try {
      const state = await bridge.state();
      if (state && state.origin) {
        if (!choosing) {
          // Replace this shell page rather than stacking the Space above it,
          // so Back from the Space's first page reaches the address screen
          // instead of this booting one.
          window.location.replace(state.origin);
          return;
        }
        input.value = state.origin;
        input.select();
      }
    } catch {
      // A missing saved Space is the normal first launch.
    }
    document.body.classList.remove("booting");
  }

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    clearError();
    const address = input.value.trim();
    if (!address) {
      showError("Enter the address of your Space.");
      input.focus();
      return;
    }
    const bridge = plugin();
    if (!bridge) {
      showError("Open this screen in the Neha app to connect.");
      return;
    }
    setBusy(true);
    try {
      await bridge.connect({ address });
    } catch (reason) {
      setBusy(false);
      showError((reason && reason.message) || "That address is not a Space.");
      input.focus();
    }
  });

  input.addEventListener("input", clearError);

  void start();
})();
