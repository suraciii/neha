// The shell's URL scheme, OS deep links, and system-browser handoff.
//
// The trusted launcher is served over the app's own scheme, while OS-delivered
// `neha://` links and the one-use browser handoff cross between this computer
// and the system browser. The Invitation link redemption itself stays in
// desktop-link.js.

const { messages: desktopMessages } = require("./i18n");
const { hostEndpoints } = require("./generated/endpoints");

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
module.exports = function createDeepLink({ ctx, electron, lib }) {
  const { app, net, protocol, session, shell } = electron;
  const { URL, Response, path, pathToFileURL, selection, sendSpaceRequest } = lib;

  // ------------------------------------------------------------------- protocol ---

  function installUiProtocol() {
    const root = path.resolve(ctx.uiDir());
    protocol.handle(ctx.UI_SCHEME, async (/** @type {{ url: string }} */ request) => {
      const url = new URL(request.url);
      if (url.hostname !== "ui") {
        return new Response("Not found", { status: 404 });
      }
      const relative = decodeURIComponent(url.pathname).replace(/^\/+/, "") || "index.html";
      const file = path.resolve(root, relative);
      if (file !== root && !file.startsWith(root + path.sep)) {
        return new Response("Not found", { status: 404 });
      }
      return net.fetch(pathToFileURL(file).toString());
    });
  }

  /** Routes every OS invitation-link argument handed to this launch to the shell. */
  /** @param {unknown} argv */
  function handleDeepLinkArgv(argv) {
    const prefix = `${(ctx.DEEP_LINK_SCHEME ?? "neha").toLowerCase()}://`;
    for (const argument of /** @type {unknown[]} */ (argv ?? [])) {
      if (typeof argument === "string" && argument.toLowerCase().startsWith(prefix)) {
        ctx.handleDesktopLink(argument);
      }
    }
  }

  /** Wires the OS invitation-link events to the desktop-link handoff. */
  function installDeepLinks() {
    app.on(
      "open-url",
      (/** @type {{ preventDefault(): void }} */ event, /** @type {string} */ url) => {
        event.preventDefault();
        ctx.handleDesktopLink(url);
      },
    );
    app.on("second-instance", (/** @type {any} */ _event, /** @type {unknown[]} */ argv) => {
      ctx.showMainWindow();
      handleDeepLinkArgv(argv);
    });
  }

  /** Whether a live page is still on the one-time `/setup` screen. */
  /** @param {unknown} url */
  function isSetupPath(url) {
    try {
      return new URL(String(url)).pathname === "/setup";
    } catch {
      return false;
    }
  }

  /** The Host Session cookie the running Local Space holds in this session. */
  /** @param {string} origin */
  async function localHostSessionCookie(origin) {
    const cookies = await session.defaultSession.cookies.get({ url: origin });
    const cookie = Array.isArray(cookies)
      ? cookies.find((item) => selection.isHostCookie(item.name) && item.value)
      : null;
    return cookie ? { name: cookie.name, value: cookie.value } : null;
  }

  /**
   * Opens the running Local Space in the system browser.
   *
   * The shell trades its Host Session for a one-use browser handoff code and
   * opens the page with the code in the fragment, so the browser redeems it and
   * clears it without any session credential reaching a URL. Without a session
   * the shell opens the origin normally and lets the sign-in page show.
   */
  async function openLocalSpaceInBrowser() {
    const copy = desktopMessages(ctx.effectiveLocale());
    let origin;
    try {
      await ctx.ensureLocalSpace();
      origin = selection.originKey(ctx.localOrigin ?? ctx.localUrl ?? "");
    } catch (error) {
      ctx.log("the Local Space could not open in the browser:", ctx.navigationError(error));
      if (
        /** @type {{ spaceRefused?: unknown }} */ (error)?.spaceRefused === true ||
        ctx.localSpaceRecovery?.spaceRefused === true
      ) {
        ctx.showMainWindow();
        await ctx.showLocalRecovery();
        return { ok: false, spaceRefused: true };
      }
      return { ok: false, message: copy.openInBrowserStartFailed };
    }
    if (origin === null) {
      return { ok: false, message: copy.openInBrowserNotRunning };
    }
    let cookie = null;
    try {
      cookie = await localHostSessionCookie(origin);
      if (cookie === null && typeof ctx.ensureLocalSession === "function") {
        await ctx.ensureLocalSession(origin);
        cookie = await localHostSessionCookie(origin);
      }
    } catch (error) {
      ctx.log("the Local Space session could not be read:", ctx.navigationError(error));
      cookie = null;
    }
    if (cookie === null) {
      return openBrowserUrl(`${origin}/`, copy);
    }
    let response = await requestBrowserHandoff(origin, cookie);
    if (response === null) {
      return { ok: false, message: copy.openInBrowserFailed };
    }
    if (response.status === 401) {
      // A stale or revoked cookie cannot hand off. Renew the session once from
      // the desktop ticket and retry; when no ticket works, open the sign-in
      // page instead of looping or failing silently.
      let renewed = false;
      if (typeof ctx.exchangeDesktopSessionTicket === "function") {
        try {
          renewed = (await ctx.exchangeDesktopSessionTicket(origin)) === true;
        } catch (error) {
          ctx.log("the Local Space session could not be renewed:", ctx.navigationError(error));
        }
      }
      let renewedCookie = null;
      if (renewed) {
        try {
          renewedCookie = await localHostSessionCookie(origin);
        } catch (error) {
          ctx.log("the Local Space session could not be read:", ctx.navigationError(error));
        }
      }
      if (renewedCookie === null) {
        ctx.log("the Local Space refused the browser handoff (401); opening the sign-in page");
        return openBrowserUrl(`${origin}/`, copy);
      }
      response = await requestBrowserHandoff(origin, renewedCookie);
      if (response === null) {
        return { ok: false, message: copy.openInBrowserFailed };
      }
      if (response.status === 401) {
        ctx.log(
          "the Local Space refused the browser handoff after renewal (401); opening the sign-in page",
        );
        return openBrowserUrl(`${origin}/`, copy);
      }
    }
    if (response.status < 200 || response.status >= 300) {
      ctx.log(`the Local Space refused the browser handoff (${response.status})`);
      return { ok: false, message: copy.openInBrowserFailed };
    }
    let body = null;
    try {
      body = JSON.parse(response.body);
    } catch {
      body = null;
    }
    const code = typeof body?.code === "string" ? body.code.trim() : "";
    if (code === "") {
      ctx.log("the Local Space returned no browser handoff code");
      return { ok: false, message: copy.openInBrowserFailed };
    }
    return openBrowserUrl(`${origin}/#browser-handoff=${encodeURIComponent(code)}`, copy);
  }

  /** Requests one browser handoff code through the probe transport. */
  /** @param {string} origin @param {{ name: string, value: string }} cookie */
  async function requestBrowserHandoff(origin, cookie) {
    try {
      // Probe connects to loopback while keeping the `*.localhost` Host, which
      // Node's resolver and fetch cannot do on every platform.
      return await sendSpaceRequest(origin, {
        method: "POST",
        path: hostEndpoints.sessionBrowserHandoff,
        headers: {
          accept: "application/json",
          "content-type": "application/json",
          cookie: `${cookie.name}=${cookie.value}`,
        },
        body: "{}",
        timeout: 8_000,
      });
    } catch (error) {
      ctx.log(
        "the Local Space browser handoff could not be requested:",
        ctx.navigationError(error),
      );
      return null;
    }
  }

  /** Opens one system-browser URL and reports a failure without its contents. */
  /** @param {string} url @param {ReturnType<typeof desktopMessages>} [copy] */
  async function openBrowserUrl(url, copy = desktopMessages(ctx.effectiveLocale())) {
    try {
      await shell.openExternal(url);
      return { ok: true };
    } catch (error) {
      ctx.log("the browser could not be opened:", ctx.navigationError(error));
      return { ok: false, message: copy.browserOpenFailed };
    }
  }

  /** Tells the User why opening the Local Space in the browser failed. */
  /** @param {{ message?: unknown } | null | undefined} result */
  function reportOpenInBrowserFailure(result) {
    const copy = desktopMessages(ctx.effectiveLocale());
    const message =
      typeof result?.message === "string" && result.message !== ""
        ? result.message
        : copy.openInBrowserFailed;
    void ctx
      .showMessageDialog({
        type: "error",
        buttons: [copy.ok],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
        message,
      })
      .catch(() => {});
  }

  /** The menu and tray's Open Local Space in Browser action. */
  function openLocalSpaceInBrowserFromMenu() {
    void Promise.resolve()
      .then(() => ctx.openLocalSpaceInBrowser())
      .then((result) => {
        if (result?.ok === false && result.spaceRefused !== true) {
          reportOpenInBrowserFailure(result);
        }
      })
      .catch((error) => {
        ctx.log("the Local Space could not open in the browser:", ctx.navigationError(error));
        reportOpenInBrowserFailure(null);
      });
  }

  return {
    handleDeepLinkArgv,
    installDeepLinks,
    installUiProtocol,
    isSetupPath,
    openLocalSpaceInBrowser,
    openLocalSpaceInBrowserFromMenu,
  };
};
