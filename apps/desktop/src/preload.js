// The shell's page bridges.
//
// The launcher and the Spaces picker are the shell's own pages, so they may read
// the saved Space list, act on it, and update the shell. A Space page gets only
// its own narrow methods: it can ask for the picker, learn its own label, hear
// how much work waits elsewhere, and open its deployment's Your Spaces page. A
// root page gets no bridge. Every call is authorized again in the main process
// against the view it came from.
const { contextBridge, ipcRenderer } = require("electron");

const pageKind = process.argv.includes("--neha-root")
  ? "root"
  : process.argv.includes("--neha-space")
    ? "space"
    : "trusted";

if (pageKind === "trusted" && window.location.protocol === "neha:") {
  contextBridge.exposeInMainWorld("nehaDesktop", {
    // Both choices are strict booleans: a page that omits the second keeps
    // isolated Hosted Computers off, as a page from before it existed does.
    chooseLocal: (useLocalComputer, useIsolatedComputers) =>
      ipcRenderer.invoke(
        "desktop:choose-local",
        useLocalComputer === true,
        useIsolatedComputers === true,
      ),
    // A Local Space that is already saved is opened from the list; these
    // carry the same two choices to the launcher, which changes them for the
    // next start without restarting the running Space.
    localSettings: () => ipcRenderer.invoke("desktop:local-settings"),
    setIsolatedComputers: (enabled) =>
      ipcRenderer.invoke("desktop:local-settings-set", enabled === true),
    connectRemote: (url) => ipcRenderer.invoke("desktop:connect-remote", String(url)),
    // The launcher reads the platform only to word what a Local Space's
    // Local Computer consent enables on macOS and Windows.
    platform: process.platform,
  });

  contextBridge.exposeInMainWorld("nehaSpaces", {
    list: () => ipcRenderer.invoke("desktop:spaces-list"),
    open: (key) => ipcRenderer.invoke("desktop:spaces-open", String(key)),
    add: (url) => ipcRenderer.invoke("desktop:spaces-add", String(url)),
    remove: (key) => ipcRenderer.invoke("desktop:spaces-remove", String(key)),
    rename: (key, label) => ipcRenderer.invoke("desktop:spaces-rename", String(key), String(label)),
    sync: () => ipcRenderer.invoke("desktop:spaces-sync"),
    hostedRoot: () => ipcRenderer.invoke("desktop:spaces-root"),
    openYourSpaces: () => ipcRenderer.invoke("desktop:spaces-open-root"),
    close: () => ipcRenderer.invoke("desktop:spaces-close"),
    onChanged: (callback) => {
      const listener = () => callback();
      ipcRenderer.on("desktop:spaces-changed", listener);
      return () => ipcRenderer.removeListener("desktop:spaces-changed", listener);
    },
  });

  contextBridge.exposeInMainWorld("nehaUpdater", {
    state: () => ipcRenderer.invoke("updater:state"),
    check: () => ipcRenderer.invoke("updater:check"),
    install: (confirmed = false) =>
      ipcRenderer.invoke("updater:install", { confirmed: confirmed === true }),
    dismiss: () => ipcRenderer.invoke("updater:dismiss"),
    openReleaseNotes: () => ipcRenderer.invoke("updater:release-notes"),
    onChanged: (callback) => {
      const listener = (_event, state) => callback(state);
      ipcRenderer.on("updater:changed", listener);
      return () => ipcRenderer.removeListener("updater:changed", listener);
    },
  });
} else if (pageKind === "space") {
  contextBridge.exposeInMainWorld("nehaDesktop", {
    openSpaces: (rect) => ipcRenderer.invoke("desktop:space-open-picker", rect),
    getSpaceLabel: () => ipcRenderer.invoke("desktop:space-label"),
    localComputerId: (candidateId) => ipcRenderer.invoke("desktop:local-computer-id", candidateId),
    // One-click Local Computer pairing: the main process derives the Space from
    // this view, asks the User in a native dialog, and returns only the one-use
    // code. A menu-triggered pairing delivers that code through the event below.
    pairLocalComputer: () => ipcRenderer.invoke("desktop:local-computer-connect"),
    onLocalComputerCode: (callback) => {
      const listener = (_event, payload) => callback(payload);
      ipcRenderer.on("desktop:local-computer-code", listener);
      return () => ipcRenderer.removeListener("desktop:local-computer-code", listener);
    },
    onLocalComputerState: (callback) => {
      const listener = (_event, payload) => callback(payload);
      ipcRenderer.on("desktop:local-computer-state", listener);
      return () => ipcRenderer.removeListener("desktop:local-computer-state", listener);
    },
    hostedRoot: () => ipcRenderer.invoke("desktop:hosted-root"),
    openYourSpaces: () => ipcRenderer.invoke("desktop:open-your-spaces"),
    onSpaceAttention: (callback) => {
      const listener = (_event, payload) => callback(payload);
      ipcRenderer.on("desktop:space-attention", listener);
      return () => ipcRenderer.removeListener("desktop:space-attention", listener);
    },
  });
}
