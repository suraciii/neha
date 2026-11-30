// The two bridges the shell exposes.
//
// The launcher and the Spaces picker are the shell's own pages, so they may read
// the saved Space list and act on it. A Space page gets three methods and never
// the list: it can ask for the picker, learn its own label, and hear how much
// work waits elsewhere. Every call is authorized again in the main process
// against the view it came from.
const { contextBridge, ipcRenderer } = require("electron");

if (window.location.protocol === "neha:") {
  contextBridge.exposeInMainWorld("nehaDesktop", {
    chooseLocal: (useLocalComputer) =>
      ipcRenderer.invoke("desktop:choose-local", useLocalComputer === true),
    connectRemote: (url) => ipcRenderer.invoke("desktop:connect-remote", String(url)),
  });

  contextBridge.exposeInMainWorld("nehaSpaces", {
    list: () => ipcRenderer.invoke("desktop:spaces-list"),
    open: (key) => ipcRenderer.invoke("desktop:spaces-open", String(key)),
    add: (url) => ipcRenderer.invoke("desktop:spaces-add", String(url)),
    remove: (key) => ipcRenderer.invoke("desktop:spaces-remove", String(key)),
    rename: (key, label) => ipcRenderer.invoke("desktop:spaces-rename", String(key), String(label)),
    close: () => ipcRenderer.invoke("desktop:spaces-close"),
    onChanged: (callback) => {
      const listener = () => callback();
      ipcRenderer.on("desktop:spaces-changed", listener);
      return () => ipcRenderer.removeListener("desktop:spaces-changed", listener);
    },
  });
} else {
  contextBridge.exposeInMainWorld("nehaDesktop", {
    openSpaces: (rect) => ipcRenderer.invoke("desktop:space-open-picker", rect),
    getSpaceLabel: () => ipcRenderer.invoke("desktop:space-label"),
    onSpaceAttention: (callback) => {
      const listener = (_event, payload) => callback(payload);
      ipcRenderer.on("desktop:space-attention", listener);
      return () => ipcRenderer.removeListener("desktop:space-attention", listener);
    },
  });
}
