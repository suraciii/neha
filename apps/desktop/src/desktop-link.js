// Opening a Space from a link another app hands this shell.
//
// The invitation page creates a single-use code for a Space invitation and
// opens `neha://join?code=…&origin=…`. The shell redeems the code through its
// own Session, saves the Space, and opens it. The code is a short-lived bearer
// credential; the invitation token itself never rides in the link, and the
// person confirms the deployment before the shell spends the code.

const { messages: desktopMessages } = require("./i18n");

// The server mints 32 random bytes as base64url: exactly 43 characters.
const CODE = /^[A-Za-z0-9_-]{43}$/;
const REDEEM_TIMEOUT_MS = 10_000;

/** @typedef {import("./shell-context").ShellContext} ShellContext */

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
   * The code and deployment origin a `neha://join` link names, or null.
   * @param {unknown} value
   */
  function parse(value) {
    let link;
    try {
      link = new URL(String(value));
    } catch {
      return null;
    }
    const expectedProtocol = `${ctx.DEEP_LINK_SCHEME ?? "neha"}:`;
    if (link.protocol !== expectedProtocol || link.hostname !== "join") return null;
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
    return { code, origin: target.origin };
  }

  /**
   * Asks the person before a link spends its code.
   * @param {string} origin
   */
  async function confirmLink(origin) {
    const dialog = electron.dialog;
    // Without a way to ask, the shell does not spend the code.
    if (!dialog?.showMessageBox) return false;
    const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
    /** @type {import("electron").MessageBoxOptions} */
    const options = {
      type: "question",
      buttons: [copy.cancel, copy.open],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      title: copy.linkConfirmTitle,
      message: copy.linkConfirmMessage,
      detail: copy.linkConfirmDetail(origin),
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
   * Tells the person a link could not open, without repeating its code.
   * @param {string} origin
   */
  async function reportFailure(origin) {
    const dialog = electron.dialog;
    if (!dialog?.showMessageBox) return;
    const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
    /** @type {import("electron").MessageBoxOptions} */
    const options = {
      type: "error",
      buttons: [copy.ok],
      defaultId: 0,
      noLink: true,
      title: copy.linkFailedTitle,
      message: copy.linkFailedMessage,
      detail: copy.linkFailedDetail(origin),
    };
    try {
      if (ctx.mainWindow) await dialog.showMessageBox(ctx.mainWindow, options);
      else await dialog.showMessageBox(options);
    } catch {
      // A dialog that cannot open leaves the log line as the only notice.
    }
  }

  /**
   * Redeems one link and opens the Space it hands over.
   * @param {string} value
   */
  async function redeem(value) {
    const link = parse(value);
    if (link === null) return;
    try {
      if (!(await confirmLink(link.origin))) return;
      const response = await session.defaultSession.fetch(
        `${link.origin}/api/host/space-invitations/desktop-redeem`,
        {
          method: "POST",
          redirect: "error",
          headers: { accept: "application/json", "content-type": "application/json" },
          body: JSON.stringify({ code: link.code }),
          signal: AbortSignal.timeout(REDEEM_TIMEOUT_MS),
        },
      );
      if (!response.ok) {
        ctx.log(`a Space link was refused (${response.status})`);
        await reportFailure(link.origin);
        return;
      }
      const body = await response.json();
      const url = typeof body?.url === "string" ? body.url : "";
      if (url === "") {
        ctx.log("a Space link answered without a Space");
        await reportFailure(link.origin);
        return;
      }
      await ctx.addRemoteSpace(url);
      ctx.showMainWindow();
    } catch (error) {
      const failure = /** @type {{ message?: string }} */ (error);
      ctx.log("a Space link could not be redeemed:", failure?.message || String(error));
      await reportFailure(link.origin);
    }
  }

  /**
   * Accepts one link from the OS, before or after startup.
   * @param {unknown} value
   */
  function handleDesktopLink(value) {
    if (typeof value !== "string" || value === "") return;
    const url = value;
    if (!ready || typeof ctx.addRemoteSpace !== "function") {
      queue.push(url);
      return;
    }
    void redeem(url);
  }

  /** Starts redeeming the links that arrived during startup. */
  function markDesktopLinkReady() {
    ready = true;
    for (const value of queue.splice(0)) void redeem(value);
  }

  return { handleDesktopLink, markDesktopLinkReady };
};
