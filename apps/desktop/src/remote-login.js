// Signing in to a remote Space through the system browser.
//
// The shell's Space view keeps one origin, so a Space's own sign-in page
// cannot finish an identity provider's cross-origin redirect there. The
// browser is the right place to sign in: it already holds the person's
// provider session. The shell starts the deployment's own connect ceremony,
// the browser approves it, and the poll that follows delivers the Host
// Session into the same Electron session the Space view uses.
//
// One request can carry a Space invitation, so a single approval both joins
// the Space and signs this computer in.

const { hostEndpoints } = require("./generated/endpoints");

const POLL_FLOOR_MS = 500;
const CONFIG_TIMEOUT_MS = 5_000;
const CONNECT_TIMEOUT_MS = 8_000;
/** @typedef {import("./shell-context").ShellContext} ShellContext */
/** @typedef {{ method?: string, headers?: Record<string, string>, body?: string }} JsonRequestInit */
/** @typedef {{ status: string, message?: string }} LoginResult */
/** @typedef {{ kind: "fallback", bootstrap?: any, location?: URL } | { kind: "sign-in", root: string, target: unknown, token?: string, invitation: boolean, bootstrap?: any }} PreparedLogin */
/** @typedef {{ status: string, request: number, token: unknown, root: string, target: unknown, bootstrap: any, device: string, expiresIn: number, interval: number, waiters: Array<(result: LoginResult) => void>, abort: AbortController }} PendingLogin */

/**
 * @param {import("./shell-context").ShellDeps & { pollFloorMs?: number, pollTimeoutMs?: number }} deps
 */
module.exports = function createRemoteLogin({
  ctx,
  electron,
  lib,
  pollFloorMs = POLL_FLOOR_MS,
  pollTimeoutMs = CONNECT_TIMEOUT_MS,
}) {
  const { shell, session } = electron;
  const { URL, selection } = lib;

  // The one browser sign-in this shell is waiting on, if any.
  /** @type {PendingLogin | null} */
  let pending = null;
  // Every begin gets a request number: a later begin supersedes any earlier
  // probe still in flight, so a slow earlier request cannot replace the newer
  // browser sign-in.
  let nextRequest = 0;

  /** @param {number} ms */
  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  /**
   * One JSON request through the shell's own session, so its cookies apply.
   * @param {string} origin
   * @param {string} path
   * @param {JsonRequestInit} [init]
   * @param {AbortSignal} [signal]
   * @returns {Promise<{ ok: true, body: Record<string, unknown> } | { ok: false, status: number }>}
   */
  async function jsonRequest(origin, path, init = {}, signal) {
    const response = await session.defaultSession.fetch(`${origin}${path}`, {
      ...init,
      redirect: "error",
      headers: { accept: "application/json", ...(init.headers ?? {}) },
      signal,
    });
    if (!response.ok) return { ok: false, status: response.status };
    return { ok: true, body: await response.json() };
  }

  /** The deployment's public facts, or null when the root cannot answer. */
  /** @param {string} origin */
  async function readConfig(origin) {
    try {
      const answer = await jsonRequest(
        origin,
        hostEndpoints.config,
        {},
        AbortSignal.timeout(CONFIG_TIMEOUT_MS),
      );
      return answer.ok ? answer.body : null;
    } catch {
      return null;
    }
  }

  /** The invitation token an address carries, when it carries one. */
  /** @param {URL} location */
  function invitationToken(location) {
    if (location.pathname !== "/space-invite") return null;
    const token = location.hash.replace(/^#/, "").trim();
    return token === "" ? null : token;
  }

  /** @param {string} origin */
  function hostLabel(origin) {
    try {
      return new URL(origin).host;
    } catch {
      return origin;
    }
  }

  /**
   * The Space URL an invitation opens once its Account has joined.
   *
   * The invitation names the Space, not a URL, so its public lookup answers
   * with the Space's subdomain address. The lookup must happen before anyone
   * approves: approving consumes the invitation.
   */
  /**
   * @param {string} root
   * @param {string} token
   * @param {unknown} addressMode
   */
  async function invitationTarget(root, token, addressMode) {
    try {
      const answer = await jsonRequest(
        root,
        hostEndpoints.spaceInvitationsLookup,
        {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ token }),
        },
        AbortSignal.timeout(CONFIG_TIMEOUT_MS),
      );
      if (!answer.ok) return null;
      const base = new URL(root);
      const rawSpaceUrl = typeof answer.body?.space_url === "string" ? answer.body.space_url : "";
      if (
        addressMode === "subdomain" &&
        rawSpaceUrl !== "" &&
        (selection.isDirectSubdomainOf(rawSpaceUrl, root) ||
          selection.isCustomSpaceOrigin(rawSpaceUrl, root))
      ) {
        return `${new URL(rawSpaceUrl).origin}/`;
      }
      const address = String(answer.body?.space_address ?? "");
      if (addressMode === "subdomain" && /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/i.test(address)) {
        return `${base.protocol}//${address}.${base.host}/`;
      }
      return `${base.origin}/`;
    } catch {
      return null;
    }
  }

  /**
   * What connecting to `url` needs: the browser, or the page as before.
   *
   * A signed-in deployment root, an uninitialized one, an unreachable one, or
   * an invitation that reveals no Space all keep the existing in-app path: the
   * Space page already handles setup, and an invitation it can read is best
   * finished where the person can see it.
   */
  /** @param {unknown} url @returns {Promise<PreparedLogin>} */
  async function prepare(url) {
    // The address policy runs before any request: a non-loopback `http`
    // address must never be fetched in the clear, even when this module is
    // reached from a bare address rather than Add a Space.
    let normalized;
    try {
      normalized = selection.normalizeRemoteUrl(url);
    } catch {
      return { kind: "fallback" };
    }
    const location = new URL(normalized);
    const token = invitationToken(location);
    const bootstrap = /** @type {{ addressMode?: string, rootOrigin?: string } | null} */ (
      await ctx.fetchSpaceBootstrap(location.origin).catch(() => null)
    );
    const root =
      bootstrap?.addressMode === "subdomain" && bootstrap.rootOrigin
        ? bootstrap.rootOrigin
        : location.origin;
    const config = await readConfig(root);
    if (config === null || config.initialized === false || config.account) {
      return { kind: "fallback", bootstrap, location };
    }
    if (token === null) {
      return { kind: "sign-in", root, target: url, invitation: false, bootstrap };
    }
    const target = await invitationTarget(root, token, config.address_mode);
    if (target === null) return { kind: "fallback", bootstrap };
    // A Space on another origin must be probed there: the root's bootstrap
    // says nothing about the subdomain the invitation opens.
    const reusable = new URL(target).origin === location.origin ? bootstrap : undefined;
    return { kind: "sign-in", root, target, token, invitation: true, bootstrap: reusable };
  }

  /** Opens one request on the deployment, carrying the invitation when it has one. */
  /** @param {{ root: string, token?: string }} prepared */
  async function startRequest(prepared) {
    /** @type {{ client_kind: string, space_invite?: string }} */
    const body = { client_kind: "desktop" };
    if (prepared.token) body.space_invite = prepared.token;
    try {
      const answer = await jsonRequest(
        prepared.root,
        hostEndpoints.connectStart,
        {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        },
        AbortSignal.timeout(CONNECT_TIMEOUT_MS),
      );
      return answer.ok ? answer.body : null;
    } catch {
      return null;
    }
  }

  /** @param {PendingLogin} state @param {LoginResult} result */
  function settle(state, result) {
    if (state.status !== "waiting") return;
    state.status = result.status;
    const waiters = state.waiters.splice(0);
    for (const resolve of waiters) resolve(result);
    if (pending === state) pending = null;
  }

  /** Saves and opens the Space once its browser approval has landed. */
  /** @param {PendingLogin} state */
  async function finishApproved(state) {
    // A decision that landed while the person was cancelling must not open
    // anything.
    if (state.status !== "waiting") return;
    try {
      await ctx.addRemoteSpace(state.target, state.bootstrap);
      // A picker opened over a Space stays on top while it is open; closing it
      // here shows the Space the browser sign-in just added.
      ctx.closePicker?.();
      ctx.installMenu?.();
      settle(state, { status: "approved" });
    } catch (error) {
      settle(state, {
        status: "failed",
        message: /** @type {{ message?: string }} */ (error)?.message || String(error),
      });
    }
  }

  /** Polls one request until a person decides, it expires, or it is cancelled. */
  /** @param {PendingLogin} state */
  async function poll(state) {
    const deadline = Date.now() + state.expiresIn * 1_000;
    while (state.status === "waiting" && Date.now() < deadline) {
      await sleep(Math.max(state.interval * 1_000, pollFloorMs));
      if (state.status !== "waiting") return;
      try {
        const answer = await jsonRequest(
          state.root,
          hostEndpoints.connectByDevicePoll(state.device),
          { method: "POST" },
          AbortSignal.any([state.abort.signal, AbortSignal.timeout(pollTimeoutMs)]),
        );
        if (state.status !== "waiting") return;
        if (!answer.ok) {
          // The request is gone; no later poll can find it.
          if (answer.status === 404) {
            settle(state, { status: "expired" });
            return;
          }
          // Any other refusal is permanent for this request; retrying the
          // same poll cannot answer differently.
          // A timeout or a rate limit can answer differently on the next
          // poll; any other refusal cannot.
          if (answer.status >= 400 && answer.status < 500 && ![408, 429].includes(answer.status)) {
            settle(state, { status: "failed" });
            return;
          }
          continue;
        }
        if (answer.body.status === "approved") {
          await finishApproved(state);
          return;
        }
        if (answer.body.status === "denied") {
          settle(state, { status: "denied" });
          return;
        }
      } catch {
        // A cancelled wait has already settled; a timeout or a network
        // failure leaves the same request open for the next poll.
        if (state.status !== "waiting") return;
      }
    }
    settle(state, { status: "expired" });
  }

  /**
   * Decides whether connecting to `url` needs the browser, and starts it.
   *
   * Answers `{status:"ready"}` when the existing in-app path applies, or
   * `{status:"waiting", host}` once the browser is open.
   */
  /** @param {unknown} url @param {unknown} [token] */
  async function beginRemoteConnect(url, token) {
    const request = ++nextRequest;
    if (pending) cancelRemoteLogin();
    const prepared = await prepare(url);
    if (request !== nextRequest) return { status: "superseded" };
    if (prepared.kind !== "sign-in") {
      return { status: "ready", bootstrap: prepared.bootstrap ?? null };
    }
    const started = await startRequest(prepared);
    if (request !== nextRequest) return { status: "superseded" };
    if (started === null) {
      return { status: "ready", bootstrap: prepared.bootstrap ?? null };
    }
    /** @type {PendingLogin} */
    const state = {
      status: "waiting",
      request,
      token: token ?? request,
      root: prepared.root,
      target: prepared.target,
      bootstrap: prepared.bootstrap,
      device: String(started.device ?? ""),
      expiresIn: Number(started.expires_in) || 900,
      interval: Number(started.interval) || 2,
      waiters: [],
      abort: new AbortController(),
    };
    if (state.device === "") {
      ctx.log("the deployment answered a connect request without a device");
      return { status: "ready", bootstrap: prepared.bootstrap ?? null };
    }
    pending = state;
    // A new invited Account registers on the approval page before approving.
    // The invitation rides in the fragment, which the browser never sends to
    // a server, so the sign-in form can admit it without a URL query.
    const fragment = prepared.token ? `#${prepared.token}` : "";
    const browser = `${prepared.root}/device?code=${encodeURIComponent(String(started.code ?? ""))}${fragment}`;
    try {
      await shell.openExternal(browser);
    } catch (error) {
      ctx.log(
        "the browser did not open:",
        /** @type {{ message?: string }} */ (error)?.message || String(error),
      );
      settle(state, { status: "failed" });
      if (request !== nextRequest) return { status: "superseded" };
      return { status: "failed" };
    }
    if (request !== nextRequest || pending !== state) {
      return { status: "superseded" };
    }
    void poll(state);
    return { status: "waiting", host: hostLabel(prepared.root) };
  }

  /** Resolves when the browser sign-in that is open ends. */
  function waitRemoteLogin() {
    if (pending === null) return Promise.resolve({ status: "idle" });
    const state = pending;
    if (state.status !== "waiting") {
      return Promise.resolve({ status: state.status });
    }
    return new Promise((resolve) => state.waiters.push(resolve));
  }

  /**
   * Stops waiting for the browser; the request itself expires on its own.
   * With a token, only the pending request carrying that token is cancelled;
   * without one, the current pending request is cancelled for the UI.
   * @param {unknown} [token]
   */
  function cancelRemoteLogin(token) {
    if (pending === null) return { status: "idle" };
    const state = pending;
    if (token !== undefined && state.token !== token) return { status: "idle" };
    settle(state, { status: "cancelled" });
    state.abort.abort();
    return { status: "cancelled" };
  }

  return { beginRemoteConnect, waitRemoteLogin, cancelRemoteLogin };
};
