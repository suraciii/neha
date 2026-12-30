// The native context menu for one view's webContents: editing, image,
// whitelisted-link actions, clipboard writes, and external-link handoff.

const { buildContextMenuTemplate } = require("../context-menu");
const { messages: desktopMessages } = require("../i18n");
const { isAllowedExternalLink, isInternalViewLink } = require("./policies");

/**
 * @param {import("../shell-context").ShellDeps} deps
 */
function createWindowContextMenu({ ctx, electron, lib }) {
  const { BrowserWindow, Menu, shell } = electron;
  const { process, selection } = lib;

  // Tests may inject a clipboard through the Electron subset; the real shell
  // resolves Electron's clipboard lazily when a context menu copies a link.
  /** @type {import("electron").Clipboard | null} */
  const injectedClipboard = /** @type {any} */ (electron).clipboard ?? null;
  /** @type {import("electron").Clipboard | null} */
  let loadedClipboard = null;

  /** @param {unknown} error */
  function errorText(error) {
    return /** @type {{ message?: string }} */ (error)?.message || String(error);
  }

  /**
   * Hands an allowed external link to the system browser and logs a failure
   * through the shell log. The allowlist is checked here too so every caller
   * reaches the boundary through the same rule.
   * @param {unknown} value
   */
  function openExternalLink(value) {
    if (!isAllowedExternalLink(value)) return;
    const opened = /** @type {string} */ (value);
    try {
      void Promise.resolve(shell.openExternal(opened)).catch((error) => {
        ctx.log?.("could not open the external link:", errorText(error));
      });
    } catch (error) {
      ctx.log?.("could not open the external link:", errorText(error));
    }
  }

  /**
   * The system clipboard. The composition root's Electron subset does not carry
   * it, so the real main process resolves it lazily; a plain Node test process
   * has no Electron runtime and must never require the Electron package (which
   * would install or spawn the binary). Tests inject it through `electron`.
   * @returns {import("electron").Clipboard | null}
   */
  function systemClipboard() {
    if (injectedClipboard !== null) return injectedClipboard;
    if (loadedClipboard !== null) return loadedClipboard;
    if (!(/** @type {{ versions?: { electron?: string } }} */ (process).versions?.electron)) {
      return null;
    }
    try {
      loadedClipboard = /** @type {any} */ (require("electron"))?.clipboard ?? null;
    } catch {
      loadedClipboard = null;
    }
    return loadedClipboard;
  }

  /** @param {string} text */
  function copyText(text) {
    const clipboard = systemClipboard();
    if (!clipboard) {
      ctx.log?.("could not copy the link address: the clipboard is unavailable");
      return;
    }
    try {
      clipboard.writeText(text);
    } catch (error) {
      ctx.log?.("could not copy the link address:", errorText(error));
    }
  }

  /**
   * The origin and address of the frame the context menu was invoked on.
   * Electron's event params carry the frame object; an opaque (sandboxed)
   * frame serializes its origin as `"null"`, and a detached or missing frame
   * yields no origin so the template builder keeps "Open in Browser" closed.
   * @param {import("../context-menu").ContextMenuParams} params
   */
  function contextMenuFrame(params) {
    let frameOrigin = params.frameOrigin;
    if (frameOrigin === undefined) {
      try {
        frameOrigin = params.frame?.origin ?? null;
      } catch {
        frameOrigin = null;
      }
    }
    let frameURL = typeof params.frameURL === "string" ? params.frameURL : "";
    if (frameURL === "") {
      try {
        frameURL = params.frame?.url ?? "";
      } catch {
        frameURL = "";
      }
    }
    return { frameOrigin, frameURL };
  }

  /**
   * Builds and pops the native context menu for one view's webContents. An
   * empty template means this click has no shell action and no menu appears.
   * The clipboard and image actions act on this view's contents; opening a
   * link goes through the same allowlist and error log as window.open.
   * @param {import("electron").WebContents} contents
   * @param {string} kind
   * @param {import("../context-menu").ContextMenuParams} params
   * @param {{ spaceOrigin?: string | null, rootOrigin?: string | null }} [scope]
   */
  function showContextMenu(contents, kind, params, scope = {}) {
    if (contents.isDestroyed?.()) return;
    if (!Menu || typeof Menu.buildFromTemplate !== "function") return;
    const spaceOrigin = scope.spaceOrigin ?? null;
    const rootOrigin = scope.rootOrigin ?? null;
    const template = buildContextMenuTemplate(
      { ...params, ...contextMenuFrame(params) },
      {
        kind,
        copy: desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName),
        platform: process.platform,
        isAllowedExternalLink,
        isInternalLink: (url) => isInternalViewLink(spaceOrigin, rootOrigin, url, selection),
        copyImageAt: (x, y) => {
          if (!contents.isDestroyed?.()) contents.copyImageAt?.(x, y);
        },
        openExternal: (url) => openExternalLink(url),
        copyText: (text) => copyText(text),
        replaceMisspelling: (suggestion) => {
          if (!contents.isDestroyed?.()) contents.replaceMisspelling?.(suggestion);
        },
        log: (...args) => ctx.log?.(...args),
      },
    );
    if (template.length === 0) return;
    const ownerWindow =
      (typeof BrowserWindow.fromWebContents === "function"
        ? BrowserWindow.fromWebContents(contents)
        : null) ?? ctx.mainWindow;
    const menu = Menu.buildFromTemplate(template);
    menu.popup({
      ...(ownerWindow ? { window: ownerWindow } : {}),
      ...(params.frame ? { frame: params.frame } : {}),
    });
  }

  return { openExternalLink, showContextMenu };
}

module.exports = { createWindowContextMenu };
