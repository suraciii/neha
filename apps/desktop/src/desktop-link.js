// Opening a Space from a link another app hands this shell.
//
// The invitation page creates a single-use code for a Space invitation and
// opens `neha://join?code=…&origin=…`. The shell redeems the code through its
// own Session, saves the Space, and opens it. Nothing secret rides in the
// link: the code is single-use, bound to the invitation and the person, and
// short-lived.

const CODE = /^[A-Za-z0-9_-]{16,256}$/;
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

  /** Redeems one link and opens the Space it hands over. */
  async function redeem(value) {
    const link = parse(value);
    if (link === null) return;
    try {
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
        return;
      }
      const body = await response.json();
      const url = typeof body?.url === "string" ? body.url : "";
      if (url === "") {
        ctx.log("a Space link answered without a Space");
        return;
      }
      await ctx.addRemoteSpace(url);
      ctx.showMainWindow();
    } catch (error) {
      ctx.log("a Space link could not be redeemed:", error?.message || String(error));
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
