// Opening a Space from a link another app hands this shell.
//
// The invitation page creates a single-use code for a Space invitation and
// opens `neha://join?code=…&origin=…`. The shell redeems the code through its
// own Session, saves the Space, and opens it. The code is a short-lived bearer
// credential; the invitation token itself never rides in the link, and the
// person confirms the deployment before the shell spends the code.
//
// A web page also hands over the address it is showing with
// `neha://open?origin=…`. A saved Space opens at once. Any other address is
// confirmed before the shell sends anything to it, so a page cannot make the
// app probe a host the person has not agreed to reach. Only then is the
// address classified: a Subdomain deployment's root opens its bridge-less
// Console and is never saved as a Space; every other address is added as a
// Space.

const { messages: desktopMessages } = require("./i18n");
const { hostEndpoints } = require("./generated/endpoints");

// The server mints 32 random bytes as base64url: exactly 43 characters.
const CODE = /^[A-Za-z0-9_-]{43}$/;
const REDEEM_TIMEOUT_MS = 10_000;

/**
 * One link the OS handed over.
 * @typedef {{ kind: "join", code: string, origin: string } | { kind: "open", origin: string, action: "add-computer" | null }} DesktopLink
 */

/** @typedef {import("./shell-context").ShellContext} ShellContext */

/** @typedef {{ title: string, message: string, detail: string }} DialogText */

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
module.exports = function createDesktopLink({ ctx, electron, lib }) {
  const { session } = electron;
  const { selection, URL } = lib;

  // A link can arrive before the shell has finished starting: the OS launches
  // the app with it. Hold those until every domain function exists.
  let ready = false;
  /** @type {string[]} */
  const queue = [];

  /**
   * The join or open link `value` names, or null.
   * @param {unknown} value
   * @returns {DesktopLink | null}
   */
  function parse(value) {
    let link;
    try {
      link = new URL(String(value));
    } catch {
      return null;
    }
    const expectedProtocol = `${ctx.DEEP_LINK_SCHEME ?? "neha"}:`;
    if (link.protocol !== expectedProtocol) return null;
    if (link.hostname === "open") {
      // An unencoded fragment belongs to the outer link, not the origin
      // parameter. Refuse it here rather than silently opening a different
      // address than the one the link text appears to name.
      if (link.pathname !== "" && link.pathname !== "/") return null;
      if (link.username !== "" || link.password !== "" || link.href.includes("#")) {
        return null;
      }
      for (const key of link.searchParams.keys()) {
        if (key !== "origin" && key !== "action") return null;
      }
      const origins = link.searchParams.getAll("origin");
      if (origins.length !== 1) return null;
      const actions = link.searchParams.getAll("action");
      if (actions.length > 1) return null;
      if (actions.length === 1 && actions[0] !== "add-computer") return null;
      const origin = openOrigin(origins[0]);
      return origin === null
        ? null
        : { kind: "open", origin, action: actions[0] === "add-computer" ? "add-computer" : null };
    }
    if (link.hostname !== "join") return null;
    // The invitation parser keeps the rules it always had: a bare `join` host
    // with no path and no credentials.
    if (link.pathname !== "" && link.pathname !== "/") return null;
    if (link.username !== "" || link.password !== "") return null;
    const code = link.searchParams.get("code") ?? "";
    const origin = link.searchParams.get("origin") ?? "";
    if (!CODE.test(code) || origin === "") return null;
    let target;
    try {
      // The same address policy every other Space address passes: HTTPS, or
      // loopback HTTP for development.
      target = new URL(selection.normalizeRemoteUrl(origin));
    } catch {
      return null;
    }
    if (target.origin !== origin.replace(/\/+$/, "")) return null;
    return { kind: "join", code, origin: target.origin };
  }

  /**
   * The bare origin an open link names, or null.
   *
   * The same address policy every other Space address passes: HTTPS or
   * loopback HTTP, never credentials. A deployment is addressed by its origin
   * alone, so a path, query, or fragment is refused rather than dropped.
   * @param {string | null} value
   * @returns {string | null}
   */
  function openOrigin(value) {
    if (value === null || value === "") return null;
    // URL.search and URL.hash are empty strings for a bare `?` or `#` too.
    // Those delimiters still mean the input was not a bare origin.
    if (value.includes("?") || value.includes("#")) return null;
    let target;
    try {
      target = new URL(selection.normalizeRemoteUrl(value));
    } catch {
      return null;
    }
    if (target.pathname !== "/" || target.search !== "" || target.hash !== "") return null;
    return target.origin;
  }

  /**
   * Asks one question whose only other answer is to cancel. Without a way to
   * ask, the shell does not act on the link.
   * @param {DialogText} text
   */
  async function ask(text) {
    const dialog = electron.dialog;
    if (!dialog?.showMessageBox) return false;
    const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
    /** @type {import("electron").MessageBoxOptions} */
    const options = {
      type: "question",
      buttons: [copy.cancel, copy.open],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      title: text.title,
      message: text.message,
      detail: text.detail,
    };
    try {
      const answer = ctx.mainWindow
        ? await dialog.showMessageBox(ctx.mainWindow, options)
        : await dialog.showMessageBox(options);
      return answer.response === 1;
    } catch {
      return false;
    }
  }

  /**
   * Asks the person before a link acts: spending its code, or opening an
   * address.
   *
   * An open link asks once, before the shell has asked the address what it
   * is. Whether the app may reach it is the same question whether it turns
   * out to be a Space or a deployment's Console, and the answer comes only
   * from a request that question gates. The copy names the address rather
   * than a Space because the kind is exactly what has not been learned yet.
   * @param {"invitation" | "address"} kind
   * @param {string} origin
   */
  function confirmLink(kind, origin) {
    const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
    /** @type {DialogText} */
    const text =
      kind === "address"
        ? {
            title: copy.linkOpenAddressTitle,
            message: copy.linkOpenAddressMessage,
            detail: copy.linkConfirmDetail(origin),
          }
        : {
            title: copy.linkConfirmTitle,
            message: copy.linkConfirmMessage,
            detail: copy.linkConfirmDetail(origin),
          };
    return ask(text);
  }

  /**
   * Shows one error notice.
   * @param {DialogText} text
   */
  async function report(text) {
    const dialog = electron.dialog;
    if (!dialog?.showMessageBox) return;
    const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
    /** @type {import("electron").MessageBoxOptions} */
    const options = {
      type: "error",
      buttons: [copy.ok],
      defaultId: 0,
      noLink: true,
      title: text.title,
      message: text.message,
      detail: text.detail,
    };
    try {
      if (ctx.mainWindow) await dialog.showMessageBox(ctx.mainWindow, options);
      else await dialog.showMessageBox(options);
    } catch {
      // A dialog that cannot open leaves the log line as the only notice.
    }
  }

  /**
   * Tells the person a link could not open, without repeating its code.
   * @param {"invitation" | "invitation_name_taken" | "open"} kind
   * @param {string} origin
   * @param {string} [reason] why the address failed, when known
   */
  function reportFailure(kind, origin, reason) {
    const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
    /** @type {DialogText} */
    let text;
    if (kind === "open") {
      text = {
        title: copy.linkOpenFailedTitle,
        message: copy.linkOpenFailedMessage,
        detail: copy.linkOpenFailedDetail(origin, reason ?? ""),
      };
    } else if (kind === "invitation_name_taken") {
      text = {
        title: copy.linkNameTakenTitle,
        message: copy.linkNameTakenMessage,
        detail: copy.linkNameTakenDetail(origin),
      };
    } else {
      text = {
        title: copy.linkFailedTitle,
        message: copy.linkFailedMessage,
        detail: copy.linkFailedDetail(origin),
      };
    }
    return report(text);
  }

  /**
   * Opens the address an open link names.
   *
   * A saved Space opens at once. Any other address is confirmed first; the
   * classification that follows belongs to `addRemoteSpace`, the one place
   * that knows a Subdomain deployment's root opens in the bridge-less root
   * view and is never saved as a Space. Asking only after the person agreed
   * is the point: a link cannot make the app contact a host unasked.
   * @param {string} origin
   * @param {"add-computer" | null} [action]
   */
  async function open(origin, action = null) {
    const fragment = action === "add-computer" ? "add-computer" : undefined;
    try {
      // Showing a Space or the root view needs the window, so it comes first.
      if (selection.addressOf(ctx.model, origin) !== null) {
        ctx.showMainWindow();
        await ctx.showSpace(origin, null, false, fragment ? { fragment } : {});
        return;
      }
      if (!(await confirmLink("address", origin))) return;
      ctx.showMainWindow();
      await ctx.addRemoteSpace(origin, undefined, fragment ? { fragment } : {});
    } catch (error) {
      const failure = /** @type {{ message?: string }} */ (error);
      const reason = failure?.message || String(error);
      ctx.log(`an open link could not open ${origin}:`, reason);
      await reportFailure("open", origin, reason);
    }
  }

  /**
   * Redeems one invitation link and opens the Space it hands over.
   * @param {{ code: string, origin: string }} link
   */
  async function redeem(link) {
    try {
      if (!(await confirmLink("invitation", link.origin))) return;
      const response = await session.defaultSession.fetch(
        `${link.origin}${hostEndpoints.spaceInvitationsDesktopRedeem}`,
        {
          method: "POST",
          redirect: "error",
          headers: { accept: "application/json", "content-type": "application/json" },
          body: JSON.stringify({ code: link.code }),
          signal: AbortSignal.timeout(REDEEM_TIMEOUT_MS),
        },
      );
      if (!response.ok) {
        let errorCode = "";
        try {
          const failure = await response.json();
          if (typeof failure?.code === "string") errorCode = failure.code;
        } catch {
          // A non-JSON error body falls back to the generic failure dialog.
        }
        ctx.log(`a Space link was refused (${response.status})`);
        await reportFailure(
          response.status === 409 && errorCode === "name_taken"
            ? "invitation_name_taken"
            : "invitation",
          link.origin,
        );
        return;
      }
      const body = await response.json();
      const url = typeof body?.url === "string" ? body.url : "";
      if (url === "") {
        ctx.log("a Space link answered without a Space");
        await reportFailure("invitation", link.origin);
        return;
      }
      await ctx.addRemoteSpace(url);
      ctx.showMainWindow();
    } catch (error) {
      const failure = /** @type {{ message?: string }} */ (error);
      ctx.log("a Space link could not be redeemed:", failure?.message || String(error));
      await reportFailure("invitation", link.origin);
    }
  }

  /**
   * Follows one link from the OS.
   * @param {string} value
   */
  async function follow(value) {
    const link = parse(value);
    if (link === null) return;
    if (link.kind === "open") await open(link.origin, link.action);
    else await redeem(link);
  }

  /**
   * Accepts one link from the OS, before or after startup.
   * @param {unknown} value
   */
  function handleDesktopLink(value) {
    if (typeof value !== "string" || value === "") return;
    if (!ready || typeof ctx.addRemoteSpace !== "function") {
      queue.push(value);
      return;
    }
    void follow(value);
  }

  /** Starts following the links that arrived during startup. */
  function markDesktopLinkReady() {
    ready = true;
    for (const value of queue.splice(0)) void follow(value);
  }

  return { handleDesktopLink, markDesktopLinkReady };
};
