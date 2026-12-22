// Electron-free native context menu templates for a view's webContents. The
// shell supplies the view kind, localized copy, action callbacks, and the
// external-link allowlist; this module owns only which items apply and how the
// template is shaped.

const { messages } = require("./i18n");

// biome-ignore lint/suspicious/noControlCharactersInRegex: ASCII control characters are never part of a serialized origin or frame address.
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/;

/**
 * The context-menu params the builder reads. Electron's event params supply
 * the editing, selection, media, and link fields; the shell adds `frameOrigin`
 * (from `params.frame.origin`) so a sandboxed frame's opaque `"null"` origin
 * can be checked against the frame's own address before opening a link.
 *
 * @typedef {Partial<import("electron").ContextMenuParams> & {
 *   inputFieldType?: string,
 *   frameOrigin?: string | null,
 * }} ContextMenuParams
 */

/**
 * The shell-provided inputs and actions. Callbacks own their user-facing error
 * logs (links reuse the window-open handler's log); the builder only invokes
 * them and contains unexpected throws.
 *
 * @typedef {{
 *   kind?: string,
 *   locale?: unknown,
 *   copy?: ReturnType<typeof messages>,
 *   platform?: string,
 *   isAllowedExternalLink?: (value: unknown) => boolean,
 *   isInternalLink?: (value: string) => boolean,
 *   copyImageAt?: (x: number, y: number) => void,
 *   openExternal?: (url: string) => void,
 *   copyText?: (text: string) => void,
 *   replaceMisspelling?: (suggestion: string) => void,
 *   log?: (...args: unknown[]) => void,
 * }} ContextMenuContext
 */

/** @param {unknown} error */
function errorText(error) {
  return /** @type {{ message?: string }} */ (error)?.message || String(error);
}

/**
 * A serialized origin that is a real, non-opaque origin: canonical
 * (`https://host`), never `"null"`, `"://"`, a data URL, or an address with a
 * path. Anything unparseable fails closed for "Open in Browser".
 * @param {unknown} value
 * @returns {string | null}
 */
function serializedOrigin(value) {
  if (typeof value !== "string" || value === "" || value.trim() !== value) return null;
  if (CONTROL_CHARACTERS.test(value)) return null;
  let url;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (url.origin === "" || url.origin === "null" || url.origin !== value) return null;
  return url.origin;
}

/**
 * The origin of a frame address, or null when it has no non-opaque origin.
 * @param {unknown} value
 * @returns {string | null}
 */
function frameAddressOrigin(value) {
  if (typeof value !== "string" || value.trim() === "") return null;
  if (CONTROL_CHARACTERS.test(value)) return null;
  let url;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (url.origin === "" || url.origin === "null") return null;
  return url.origin;
}

/**
 * Whether a target's frame may open a link in the system browser: the frame
 * origin must be a valid non-opaque origin and match the frame's own address.
 * A sandboxed or detached frame, or one whose origin disagrees with its
 * address, gets no browser action; copying the address stays available.
 * @param {ContextMenuParams} params
 */
function frameAllowsOpen(params) {
  const origin = serializedOrigin(params.frameOrigin);
  if (origin === null) return false;
  return origin === frameAddressOrigin(params.frameURL);
}

/**
 * Whether `linkURL` shares the non-opaque origin of the frame that opened the
 * menu. Same-origin links are internal Space or Console routes, never external
 * destinations for "Open in Browser".
 * @param {ContextMenuParams} params
 * @param {string} linkURL
 */
function isSameOriginLink(params, linkURL) {
  const linkOrigin = frameAddressOrigin(linkURL);
  if (linkOrigin === null) return false;
  const frameOrigin = serializedOrigin(params.frameOrigin) ?? frameAddressOrigin(params.frameURL);
  return frameOrigin !== null && linkOrigin === frameOrigin;
}

/**
 * Whether the shell considers `url` internal to the view's own Space or root.
 * @param {ContextMenuContext} context
 * @param {string} url
 */
function internalLink(context, url) {
  if (typeof context.isInternalLink !== "function") return false;
  try {
    return context.isInternalLink(url) === true;
  } catch {
    return true;
  }
}

/**
 * @param {ContextMenuParams} params
 */
function isPasswordField(params) {
  return params.inputFieldType === "password" || params.formControlType === "input-password";
}

/**
 * @param {ContextMenuParams} params
 */
function editFlagsOf(params) {
  const flags = params.editFlags;
  return {
    canUndo: flags?.canUndo === true,
    canRedo: flags?.canRedo === true,
    canCut: flags?.canCut === true,
    canCopy: flags?.canCopy === true,
    canPaste: flags?.canPaste === true,
    canSelectAll: flags?.canSelectAll === true,
  };
}

/**
 * Asks the shell's allowlist whether a link is an external link the shell may
 * hand to the operating system. A missing, throwing, or non-true answer keeps
 * the link out of the menu; this predicate is the final word.
 * @param {ContextMenuContext} context
 * @param {string} url
 */
function externalLinkAllowed(context, url) {
  if (typeof context.isAllowedExternalLink !== "function") return false;
  try {
    return context.isAllowedExternalLink(url) === true;
  } catch {
    return false;
  }
}

/**
 * Builds the native context menu template for one right-click. An empty array
 * means this click has no shell action and no menu should appear.
 *
 * @param {ContextMenuParams | null | undefined} params
 * @param {ContextMenuContext} [context]
 * @returns {import("electron").MenuItemConstructorOptions[]}
 */
function buildContextMenuTemplate(params, context = {}) {
  const source = params ?? {};
  const copy = context.copy ?? messages(context.locale);
  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const items = [];
  /** @param {...unknown} args */
  const log = (...args) => {
    try {
      context.log?.(...args);
    } catch {}
  };
  /** @param {() => unknown} action */
  const invoke = (action) => {
    try {
      const result = action();
      if (result && typeof (/** @type {PromiseLike<unknown>} */ (result).then) === "function") {
        void Promise.resolve(result).catch((error) =>
          log("context menu action failed:", errorText(error)),
        );
      }
    } catch (error) {
      log("context menu action failed:", errorText(error));
    }
  };
  /** @param {import("electron").MenuItemConstructorOptions[]} section */
  const appendSection = (section) => {
    if (section.length === 0) return;
    if (items.length > 0) items.push({ type: "separator" });
    items.push(...section);
  };

  const suggestions =
    source.isEditable === true &&
    context.platform === "darwin" &&
    Array.isArray(source.dictionarySuggestions)
      ? source.dictionarySuggestions
          .filter((suggestion) => typeof suggestion === "string" && suggestion.trim() !== "")
          .slice(0, 5)
      : [];
  if (suggestions.length > 0) {
    appendSection([
      {
        label: copy.contextSpellingSuggestions,
        submenu: suggestions.map((suggestion) => ({
          label: suggestion,
          click: () => invoke(() => context.replaceMisspelling?.(suggestion)),
        })),
      },
    ]);
  }

  if (source.isEditable === true) {
    const flags = editFlagsOf(source);
    const password = isPasswordField(source);
    appendSection([
      { label: copy.contextUndo, role: "undo", enabled: flags.canUndo },
      { label: copy.contextRedo, role: "redo", enabled: flags.canRedo },
      { type: "separator" },
      { label: copy.contextCut, role: "cut", enabled: !password && flags.canCut },
      { label: copy.contextCopy, role: "copy", enabled: !password && flags.canCopy },
      { label: copy.contextPaste, role: "paste", enabled: flags.canPaste },
      {
        label: copy.contextPasteAndMatchStyle,
        role: "pasteAndMatchStyle",
        enabled: flags.canPaste,
      },
      { label: copy.contextSelectAll, role: "selectAll", enabled: flags.canSelectAll },
    ]);
  } else if (
    typeof source.selectionText === "string" &&
    source.selectionText.trim() !== "" &&
    source.editFlags?.canCopy !== false
  ) {
    appendSection([{ label: copy.contextCopy, role: "copy" }]);
  }

  // Trusted pages (launcher, picker, error page) keep only text editing and
  // selection copy. Images and external links belong to Space and root views.
  const fullAccess = context.kind === "space" || context.kind === "root";
  if (fullAccess && source.mediaType === "image" && source.hasImageContents !== false) {
    appendSection([
      {
        label: copy.contextCopyImage,
        click: () => invoke(() => context.copyImageAt?.(source.x ?? 0, source.y ?? 0)),
      },
    ]);
  }

  const linkURL = typeof source.linkURL === "string" ? source.linkURL : "";
  if (fullAccess && linkURL !== "" && externalLinkAllowed(context, linkURL)) {
    /** @type {import("electron").MenuItemConstructorOptions[]} */
    const linkItems = [];
    if (
      frameAllowsOpen(source) &&
      !isSameOriginLink(source, linkURL) &&
      !internalLink(context, linkURL)
    ) {
      linkItems.push({
        label: copy.contextOpenInBrowser,
        click: () => invoke(() => context.openExternal?.(linkURL)),
      });
    }
    linkItems.push({
      label: copy.contextCopyLinkAddress,
      click: () => invoke(() => context.copyText?.(linkURL)),
    });
    appendSection(linkItems);
  }

  return items;
}

module.exports = { buildContextMenuTemplate };
