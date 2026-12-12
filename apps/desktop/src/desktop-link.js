// Opening a Space from a link another app hands this shell.
//
// The invitation page creates a single-use code for a Space invitation and
// opens `neha://join?code=…&origin=…`. The shell redeems the code through its
// own Session, saves the Space, and opens it. The code is a short-lived bearer
// credential; the invitation token itself never rides in the link, and the
// person confirms the deployment before the shell spends the code.

// The server mints 32 random bytes as base64url: exactly 43 characters.
const CODE = /^[A-Za-z0-9_-]{43}$/;
const REDEEM_TIMEOUT_MS = 10_000;

module.exports = function createDesktopLink({ ctx, electron, lib }) {
  const { session } = electron;
  const { selection, URL } = lib;

  // A link can arrive before the shell has finished starting: the OS launches
  // the app with it. Hold those until every domain function exists.
  let ready = false;
  const queue = [];

  /** The code and deployment origin a `neha://join` link names, or null. */
  function parse(value) {
    let link;
    try {
      link = new URL(String(value));
    } catch {
      return null;
    }
    if (link.protocol !== "neha:" || link.hostname !== "join") return null;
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

  /** Asks the person before a link spends its code. */
  async function confirmLink(origin) {
    const dialog = electron.dialog;
    // Without a way to ask, the shell does not spend the code.
    if (!dialog?.showMessageBox) return false;
    const chinese = ctx.effectiveLocale?.() === "zh-CN";
    const options = {
      type: "question",
      buttons: chinese ? ["取消", "打开"] : ["Cancel", "Open"],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      title: chinese ? "在 Neha 中打开邀请" : "Open invitation in Neha",
      message: chinese ? "在 Neha 中打开这个邀请？" : "Open this invitation in Neha?",
      detail: chinese
        ? `来自 ${origin}。桌面端会使用该部署中已登录的账号。`
        : `From ${origin}. The desktop app will use the account signed in there.`,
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

  /** Tells the person a link could not open, without repeating its code. */
  async function reportFailure(origin) {
    const dialog = electron.dialog;
    if (!dialog?.showMessageBox) return;
    const chinese = ctx.effectiveLocale?.() === "zh-CN";
    const options = {
      type: "error",
      buttons: chinese ? ["好"] : ["OK"],
      defaultId: 0,
      noLink: true,
      title: chinese ? "无法打开邀请" : "Invitation could not open",
      message: chinese ? "无法打开这个邀请" : "This invitation could not open",
      detail: chinese
        ? `来自 ${origin} 的链接可能已过期。请回到邀请页面再试一次。`
        : `The link from ${origin} may have expired. Return to the invitation page and try again.`,
    };
    try {
      if (ctx.mainWindow) await dialog.showMessageBox(ctx.mainWindow, options);
      else await dialog.showMessageBox(options);
    } catch {
      // A dialog that cannot open leaves the log line as the only notice.
    }
  }

  /** Redeems one link and opens the Space it hands over. */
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
      ctx.log("a Space link could not be redeemed:", error?.message || String(error));
      await reportFailure(link.origin);
    }
  }

  /** Accepts one link from the OS, before or after startup. */
  function handleDesktopLink(value) {
    if (typeof value !== "string" || value === "") return;
    if (!ready || typeof ctx.addRemoteSpace !== "function") {
      queue.push(value);
      return;
    }
    void redeem(value);
  }

  /** Starts redeeming the links that arrived during startup. */
  function markDesktopLinkReady() {
    ready = true;
    for (const value of queue.splice(0)) void redeem(value);
  }

  return { handleDesktopLink, markDesktopLinkReady };
};
