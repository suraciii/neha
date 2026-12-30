// The desktop shell's shared configuration, saved model, and Space services.
//
// Paths, the saved Space list, and preferences live here with the catalog sync
// and add/remove operations that the windows and IPC layers call. The
// composition root hands this module the shared shell context.

const { CHANNELS } = require("./ipc-channels");
const { hostEndpoints, spaceEndpoints } = require("./generated/endpoints");
const {
  detectSystemTimeZone,
  messages: desktopMessages,
  resolveLocale,
  resolveSystemLocale,
  validLocale,
  validTimeZone,
} = require("./i18n");

/** @typedef {import("./shell-context").ShellContext} ShellContext */

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
module.exports = function createSpaceStore({ ctx, electron, lib }) {
  const { app, session } = electron;

  const {
    fs,
    os,
    path,
    randomBytes,
    process,
    Date: Clock,
    logs,
    URL,
    AbortSignal,
    TextDecoder,
    sendSpaceRequest,
    send,
    probe,
    readPairings,
    pathsOverlap,
    spaceKey,
    shortDigest,
    workspaceSlug,
    selection,
    console,
  } = lib;

  /** @param {unknown} error */
  function errorMessage(error) {
    return /** @type {{ message?: unknown }} */ (error)?.message;
  }

  /** @param {...unknown} args */
  function log(...args) {
    const text = args.map((value) => logs.redactText(value));
    ctx.desktopLog.info(...text);
    console.error("[neha-desktop]", ...text);
  }

  /** @param {unknown} error */
  function navigationError(error) {
    const name = /** @type {{ name?: string }} */ (error)?.name;
    return typeof name === "string" &&
      ["Error", "TypeError", "RangeError", "AbortError"].includes(name)
      ? name
      : "Error";
  }

  /** Load failures name only the public origin and the error type, never a URL. */
  /** @param {string} message @param {unknown} origin @param {unknown} error */
  function logLoadError(message, origin, error) {
    const place = origin === selection.LOCAL_KEY ? "this computer" : logs.redactUrl(origin);
    ctx.log(`${message} at ${place}:`, ctx.navigationError(error));
  }

  function userDataDir() {
    return app.getPath("userData");
  }

  function selectionFile() {
    return path.join(ctx.userDataDir(), "desktop-space.json");
  }

  function spaceHome() {
    return process.env.NEHA_HOME || path.join(ctx.userDataDir(), "space");
  }

  function computerHome() {
    return path.join(ctx.userDataDir(), "computer");
  }

  /**
   * The root under which every new Workspace lives. `NEHA_WORKSPACE_BASE` keeps
   * tests and E2E runs out of the developer's own `~/.neha` (or `~/.neha-dev`).
   */
  function workspaceBaseDir() {
    return (
      process.env.NEHA_WORKSPACE_BASE ||
      path.join(os.homedir(), ctx.appIdentity?.workspaceDirName ?? ".neha")
    );
  }

  /**
   * The Local Space's default Workspace, the same on every client.
   *
   * `~/.neha/local` belongs to the first Local Space. When another saved pairing
   * already overlaps it, this Local Space degrades to `~/.neha/local-<digest>`,
   * matching the CLI's `space_workspace_from`.
   */
  function localComputerWorkspace() {
    const base = workspaceBaseDir();
    const local = path.join(base, "local");
    const origin = ctx.localOrigin;
    const key = typeof origin === "string" && origin !== "" ? spaceKey(origin) : null;
    if (key === null) return local;
    for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
      if (!file) continue;
      let saved = [];
      try {
        saved = readPairings(ctx.binaryPath(), file).spaces;
      } catch {
        continue;
      }
      if (
        saved.some(
          (/** @type {{ space_key?: string, workspace: string }} */ record) =>
            record.space_key !== key && pathsOverlap(local, record.workspace),
        )
      ) {
        return path.join(base, `local-${shortDigest(key)}`);
      }
    }
    return local;
  }

  /** A Hosted Space's Workspace is a sibling of the Local Space's, never below it. */
  /** @param {string} key */
  function hostedComputerWorkspace(key) {
    return path.join(workspaceBaseDir(), workspaceSlug(key));
  }

  function computerConfigFile() {
    return path.join(ctx.computerHome(), "computer.json");
  }

  function standardConfigDirectory() {
    if (process.platform === "win32") {
      const base = process.env.LOCALAPPDATA || process.env.APPDATA;
      return base ? path.join(base, "Neha") : null;
    }
    if (process.env.XDG_CONFIG_HOME && path.isAbsolute(process.env.XDG_CONFIG_HOME)) {
      return path.join(process.env.XDG_CONFIG_HOME, "neha");
    }
    return path.join(os.homedir(), ".config", "neha");
  }

  // Match the CLI's configuration-directory precedence; the desktop daemon uses
  // a separate pairing under Electron userData.
  function cliComputerConfigFile() {
    const base = ctx.standardConfigDirectory();
    const home =
      process.env.NEHA_COMPUTER_HOME ??
      (base && process.platform === "win32" ? path.join(base, "computer") : base);
    return home == null ? null : path.join(home, "computer.json");
  }

  /** The per-Space configuration directory a Local Space's one-use tickets live in. */
  /** @param {string} origin */
  function spaceTicketDirectory(origin) {
    const match = /^neha-([^.]+)\.localhost$/.exec(new URL(origin).hostname);
    const config = ctx.standardConfigDirectory();
    if (!match || !config) return null;
    return path.join(config, "spaces", match[1]);
  }

  /** @param {string} origin */
  function ticketFileFor(origin) {
    const directory = spaceTicketDirectory(origin);
    return directory === null ? null : path.join(directory, "local-computer.ticket");
  }

  /** @param {string} origin */
  function desktopSessionTicketFileFor(origin) {
    const directory = spaceTicketDirectory(origin);
    return directory === null ? null : path.join(directory, "desktop-session.ticket");
  }

  function binaryPath() {
    if (process.env.NEHA_BIN) return path.resolve(process.env.NEHA_BIN);
    const name = process.platform === "win32" ? "neha.exe" : "neha";
    if (app.isPackaged) return path.join(process.resourcesPath, name);
    return path.join(ctx.REPO_ROOT, "target", "debug", name);
  }

  function uiDir() {
    return (
      process.env.NEHA_UI_DIR ||
      (app.isPackaged
        ? path.join(process.resourcesPath, "ui")
        : path.join(ctx.REPO_ROOT, "ui", "dist"))
    );
  }

  /** @returns {ReturnType<typeof selection.emptyModel>} */
  function readModel() {
    try {
      const body = JSON.parse(fs.readFileSync(ctx.selectionFile(), "utf8"));
      const read = selection.readModel(body);
      if (read) return read;
      ctx.log("the saved Space list is unreadable; starting with none");
    } catch {}
    return selection.emptyModel();
  }

  /**
   * Clears stale SingleOrigin state a previous build saved, and persists it.
   *
   * A SingleOrigin Hosted Space shares its Console's origin, so that origin is
   * not a deployment root and has no `default.<host>` Space. Returning the same
   * model keeps a clean launch from rewriting the file.
   */
  /** @param {ReturnType<typeof selection.emptyModel>} model @returns {ReturnType<typeof selection.emptyModel>} */
  function healSavedModel(model) {
    const healed = selection.healModel(model);
    if (healed === model) return model;
    if (healed === null || healed === undefined) return model;
    ctx.log("removed stale single-origin entries from the saved Space list");
    try {
      return ctx.writeModel(healed);
    } catch (error) {
      ctx.log("could not save the cleaned Space list:", errorMessage(error));
      return healed;
    }
  }

  /**
   * Replaces the saved list, and returns what is now saved.
   *
   * The list is written to a temporary file beside the saved one and moved
   * into place only after its bytes are on disk, so a reader never sees half
   * a list. The copy in memory changes only after that move: a failed write
   * leaves the previous list, so the next write cannot carry a flag the disk
   * never saw.
   */
  /** @param {ReturnType<typeof selection.emptyModel>} next */
  function writeModel(next) {
    const body = JSON.stringify(selection.serialize(next), null, 2);
    fs.mkdirSync(ctx.userDataDir(), { recursive: true });
    const file = ctx.selectionFile();
    const temporary = path.join(
      path.dirname(file),
      `.${path.basename(file)}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`,
    );
    try {
      const descriptor = fs.openSync(temporary, "w", 0o600);
      try {
        fs.writeFileSync(descriptor, body);
        fs.fsyncSync(descriptor);
      } finally {
        fs.closeSync(descriptor);
      }
      fs.renameSync(temporary, file);
    } catch (error) {
      try {
        fs.rmSync(temporary, { force: true });
      } catch {}
      throw error;
    }
    try {
      fs.chmodSync(file, 0o600);
    } catch {}
    // Windows has no portable way to sync a directory; the file's own bytes
    // are synced already.
    if (process.platform !== "win32") {
      try {
        const directory = fs.openSync(path.dirname(file), "r");
        fs.fsyncSync(directory);
        fs.closeSync(directory);
      } catch {}
    }
    ctx.model = next;
    ctx.spaceMonitor?.sync();

    return ctx.model;
  }

  /** Records a root whose sign-in page this app actually reached. */
  /** @param {unknown} value */
  function rememberRoot(value) {
    const root = selection.normalizedRoot(value);
    if (root === null || ctx.model.roots?.includes(root)) return;
    ctx.writeModel({ ...ctx.model, roots: [...(ctx.model.roots ?? []), root] });
  }

  /**
   * The operating system's own locale, in the User's language priority order.
   *
   * `app.getPreferredSystemLanguages()` is the authoritative list; macOS's
   * `app.getLocale()` only reflects the bundle's localizations. Both may be
   * missing or throw before the app is ready (or under a test harness), so each
   * read is defensive and either failure just falls through to the next source.
   */
  function systemLocale() {
    let preferredLanguages = null;
    let fallbackLocale = null;
    try {
      preferredLanguages = app.getPreferredSystemLanguages?.() ?? null;
    } catch {}
    try {
      fallbackLocale = app.getLocale?.() ?? null;
    } catch {}
    return resolveSystemLocale(preferredLanguages, fallbackLocale);
  }

  function effectiveLocale() {
    return resolveLocale(ctx.model?.locale, systemLocale());
  }

  /** The saved language, time zone, and theme, plus this computer's own values. */
  function preferencesView() {
    return {
      locale: validLocale(ctx.model?.locale),
      timeZone: validTimeZone(ctx.model?.timeZone),
      theme: selection.validTheme(ctx.model?.theme) ?? "system",
      systemLocale: systemLocale(),
      systemTimeZone: detectSystemTimeZone(),
    };
  }

  /**
   * Tells every open trusted and Space view that the preferences changed.
   *
   * The deployment-root view is deliberately absent: it has no preload bridge
   * and must not learn this computer's settings.
   */
  function broadcastPreferencesChanged() {
    const payload = ctx.preferencesView();
    const views = [
      ctx.launcherView,
      ctx.pickerView,
      ctx.errorView,
      ...[...ctx.spaces.values()].map((entry) => entry.view),
    ];
    for (const view of views) {
      if (!view || view.webContents?.isDestroyed?.()) continue;
      if (typeof view.webContents?.send !== "function") continue;
      view.webContents.send(CHANNELS.preferencesChanged, payload);
    }
    ctx.broadcastCompanionPreferences?.(payload);
  }

  /**
   * Re-reads the operating system's language when the window regains focus.
   *
   * "Follow the system" means a language changed in the operating system while
   * Neha was in the background must reach the native menu, the tray, the window
   * title, the Space lists, and every live page. A saved language stays pinned:
   * only the reported `systemLocale` changes in that case.
   */
  function refreshSystemLocale() {
    const next = systemLocale();
    if (next === ctx.lastSystemLocale) return;
    ctx.lastSystemLocale = next;
    ctx.applyWindowTitle?.();
    ctx.pushAttention?.();
    ctx.refreshSpaceLists?.();
    ctx.installMenu();
    ctx.broadcastPreferencesChanged?.();
  }

  /**
   * Saves the User's language choice and refreshes every surface that shows it.
   *
   * `null` restores "follow the system"; an unsupported value is refused. The
   * old `{ initial: true }` sync from a pre-preferences Space client never
   * overrides a saved choice, so a stale `localStorage` cannot win.
   *
   * @param {unknown} value
   * @param {{ initial?: boolean } | undefined} [options]
   * @returns {{ ok: true, locale: "en-US" | "zh-CN" } | { ok: false }}
   */
  function setLocale(value, options) {
    if (value !== null && validLocale(value) === null) return { ok: false };
    const safe = value === null ? null : validLocale(value);
    if (options?.initial === true && (safe === null || validLocale(ctx.model?.locale) !== null)) {
      return { ok: true, locale: ctx.effectiveLocale() };
    }
    if (validLocale(ctx.model?.locale) !== safe) {
      ctx.writeModel(selection.setLocale(ctx.model, safe));
    }
    ctx.setPickerLocale(safe);
    ctx.applyWindowTitle?.();
    ctx.pushAttention?.();
    // An open launcher or picker row names this computer in the new language.
    ctx.refreshSpaceLists?.();
    ctx.installMenu();
    ctx.broadcastPreferencesChanged?.();
    ctx.broadcastCompanionState?.();
    return { ok: true, locale: ctx.effectiveLocale() };
  }

  /**
   * Saves the User's time-zone choice.
   *
   * `null` restores "follow this computer"; a name the Space cannot resolve is
   * refused rather than persisted. Only the display preferences change: every
   * page re-renders its times and the next WebSocket handshake reports the zone.
   *
   * @param {unknown} value
   * @returns {{ ok: true, timeZone: string | null, systemTimeZone: string | null } | { ok: false }}
   */
  function setTimeZone(value) {
    if (value !== null && validTimeZone(value) === null) return { ok: false };
    const safe = value === null ? null : validTimeZone(value);
    if ((validTimeZone(ctx.model?.timeZone) ?? null) !== safe) {
      ctx.writeModel(selection.setTimeZone(ctx.model, safe));
    }
    ctx.broadcastPreferencesChanged?.();
    return {
      ok: true,
      timeZone: ctx.model?.timeZone ?? null,
      systemTimeZone: detectSystemTimeZone(),
    };
  }

  /**
   * Saves the User's theme choice (`"system"`, `"light"`, or `"dark"`).
   *
   * `"system"` or `null` restores following the operating system; unsupported
   * values are refused rather than persisted.
   *
   * @param {unknown} value
   * @returns {{ ok: true, theme: "system" | "light" | "dark" } | { ok: false }}
   */
  function setTheme(value) {
    if (value !== null && value !== "system" && selection.validTheme(value) === null) {
      return { ok: false };
    }
    const safe = value === null || value === "system" ? null : selection.validTheme(value);
    if ((selection.validTheme(ctx.model?.theme) ?? null) !== safe) {
      ctx.writeModel(selection.setTheme(ctx.model, safe));
    }
    ctx.broadcastPreferencesChanged?.();
    return {
      ok: true,
      theme: selection.validTheme(ctx.model?.theme) ?? "system",
    };
  }

  /** @param {string | null} key */
  function labelFor(key) {
    if (key === selection.LOCAL_KEY) return desktopMessages(ctx.effectiveLocale()).menuThisComputer;
    if (key === null) return "";
    const url = selection.addressOf(ctx.model, key);
    if (url === null) return "";
    const entry = ctx.model.remotes.find(
      (/** @type {{ url: string, label?: string }} */ remote) =>
        selection.originKey(remote.url) === key,
    );
    return selection.spaceLabel(url, entry?.label);
  }

  /** Drops the least recently used Space beyond the cap, never the active one. */

  /** One pass at a time; ordinary callers are throttled, root returns are not. */
  function syncCatalog(force = false) {
    if (ctx.catalogSync !== null) {
      if (!force) return ctx.catalogSync;
      // A return from Your Spaces must read the catalog after any pass already in
      // flight, even when that pass started before the root session changed.
      ctx.catalogSync = ctx.catalogSync.then(() => ctx.startCatalogSync());
      return ctx.catalogSync;
    }
    if (!force && Clock.now() - ctx.lastCatalogSync < 15_000) return Promise.resolve(false);
    return ctx.startCatalogSync();
  }

  function startCatalogSync() {
    ctx.lastCatalogSync = Clock.now();
    const running = ctx.syncCatalogNow().finally(() => {
      if (ctx.catalogSync === running) ctx.catalogSync = null;
    });
    ctx.catalogSync = running;
    return ctx.catalogSync;
  }

  /** Reads at most `limit` bytes from a response before parsing anything. */
  /** @param {Response} response @param {number} limit @returns {Promise<string>} */
  async function readLimited(response, limit) {
    const reader = response.body?.getReader();
    if (!reader) {
      const text = await response.text();
      if (text.length > limit) throw new Error("the catalog was too large");
      return text;
    }
    const decoder = new TextDecoder();
    let total = 0;
    let text = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > limit) {
        await reader.cancel();
        throw new Error("the catalog was too large");
      }
      text += decoder.decode(value, { stream: true });
    }
    return text + decoder.decode();
  }

  async function syncCatalogNow() {
    let changed = false;
    for (const root of selection.catalogRoots(ctx.model)) {
      try {
        const response = await session.defaultSession.fetch(`${root}${hostEndpoints.spaces}`, {
          redirect: "error",
          signal: AbortSignal.timeout(4_000),
        });
        if (!response.ok) continue;
        const declared = Number(response.headers.get("content-length") ?? "0");
        if (Number.isFinite(declared) && declared > 1_000_000) continue;
        const body = JSON.parse(await ctx.readLimited(response, 1_000_000));
        if (!Array.isArray(body?.spaces) || body.spaces.length > 100) continue;
        // A SingleOrigin deployment answers with its one default Space, whose
        // address is not a subdomain. Ask the deployment when that address
        // appears so the catalog never invents `default.<host>`.
        let singleOrigin = selection.isSingleOriginRoot(ctx.model, root);
        if (
          !singleOrigin &&
          body.spaces.some(
            (/** @type {{ address?: unknown }} */ space) =>
              typeof space?.address === "string" &&
              space.address.trim().toLowerCase() === "default",
          )
        ) {
          const config = await ctx.fetchHostConfig(root);
          singleOrigin = config?.address_mode === "single_origin";
        }
        const before = new Set(
          ctx.model.remotes.map((/** @type {{ url: string }} */ entry) =>
            selection.originKey(entry.url),
          ),
        );
        const merged = selection.mergeCatalog(ctx.model, root, body.spaces, { singleOrigin });
        const kept = new Set(
          merged.remotes.map((/** @type {{ url: string }} */ entry) =>
            selection.originKey(entry.url),
          ),
        );
        const dropped = [...before].filter((key) => key !== null).filter((key) => !kept.has(key));
        // A Space the catalog dropped is cleaned up before its row leaves the
        // list. A cleanup that fails keeps the row, so the next pass finds the
        // Space again and retries instead of leaving its page and cookies behind.
        /** @type {string[]} */
        const pending = [];
        for (const key of dropped) {
          if (!(await ctx.dropCatalogSpace(key))) pending.push(key);
        }
        const next = selection.mergeCatalog(ctx.model, root, body.spaces, {
          keep: pending,
          singleOrigin,
        });
        const listChanged = JSON.stringify(next.remotes) !== JSON.stringify(ctx.model.remotes);
        if (JSON.stringify(next) === JSON.stringify(ctx.model)) continue;
        ctx.writeModel(next);
        changed ||= listChanged;
        if (dropped.length > pending.length) await ctx.showAfterDrop();
      } catch (error) {
        ctx.log(`could not read the Spaces at ${root}:`, errorMessage(error));
      }
    }
    ctx.spaceMonitor?.refreshAuth();
    return changed;
  }

  /**
   * Stops and forgets everything the shell holds for a Space the catalog no
   * longer lists: its daemon, its pairing, its cookies, and its page.
   *
   * Resolves `false` when any step fails. Its row then stays in the saved
   * list, which is the retryable state: the next catalog pass finds it again.
   */
  /** @param {string} key */
  async function dropCatalogSpace(key) {
    const entry = ctx.spaces.get(key);
    const origin = entry?.origin ?? key;
    try {
      await ctx.forgetComputerController(key);
      if (!(await ctx.clearSpaceCookies(origin))) {
        throw new Error("its cookies could not be cleared");
      }
    } catch (error) {
      ctx.log("could not forget the Space the catalog dropped:", errorMessage(error));
      return false;
    }
    ctx.clearRootReturnKey(key);
    if (entry) {
      ctx.spaces.delete(entry.key);
      entry.view?.webContents.close();
      ctx.clearActiveSpace(entry.key);
    }

    return true;
  }

  /** Shows the Space that follows a dropped one, when the dropped one was on screen. */
  async function showAfterDrop() {
    if (ctx.activeKey !== null || ctx.rootActive || ctx.pickerOpen) return;
    const next = selection.nextAfterRemoval(ctx.model);
    try {
      if (next) await ctx.showSpace(next);
      else await ctx.showLauncher();
    } catch (error) {
      ctx.logLoadError("the next Space did not open", next, error);
      const refusal = /** @type {{ spaceRefused?: unknown }} */ (error);
      if (
        next === selection.LOCAL_KEY &&
        (refusal?.spaceRefused === true || ctx.localSpaceRecovery?.spaceRefused === true)
      ) {
        ctx.showMainWindow();
        await ctx.showLocalRecovery();
      } else {
        await ctx.showLauncher();
      }
    }
    ctx.installMenu();
    ctx.applyWindowTitle();
    ctx.pushAttention();
  }

  /**
   * Confirms with `rootOrigin` over HTTPS that `spaceOrigin` is an active
   * Operator-configured custom Space domain belonging to that deployment.
   */
  /** @param {string} rootOrigin @param {string} spaceOrigin */
  async function verifyCustomSpaceDomain(rootOrigin, spaceOrigin) {
    if (!selection.isCustomSpaceOrigin(spaceOrigin, rootOrigin)) return false;
    let host;
    try {
      host = new URL(spaceOrigin).hostname.toLowerCase();
    } catch {
      return false;
    }
    try {
      const answer = await sendSpaceRequest(rootOrigin, {
        method: "GET",
        path: `${hostEndpoints.spaceDomain}?host=${encodeURIComponent(host)}`,
        headers: { accept: "application/json" },
        timeout: 5_000,
      });
      return answer.status === 204;
    } catch {
      return false;
    }
  }

  /**
   * Reads a Space's public addressing metadata from `/api/space/bootstrap`.
   *
   * Returns `{ addressMode, rootOrigin, customDomain?, deploymentMode? }` only
   * after validating the claim against `origin` (including mutual HTTPS
   * attestation with `root_origin` for custom Space domains), or `null` when
   * the Space is older (404), unreachable, or sends an invalid or spoofed claim.
   */
  /** @param {unknown} origin @returns {Promise<ReturnType<typeof selection.validateSpaceBootstrap>>} */
  async function fetchSpaceBootstrap(origin) {
    const key = selection.originKey(origin);
    if (key === null) return null;
    try {
      const info = await sendSpaceRequest(key, {
        method: "GET",
        path: spaceEndpoints.spaceBootstrap,
        headers: { accept: "application/json" },
        timeout: 5_000,
      });
      if (!(info.status >= 200 && info.status < 300)) return null;
      const parsed = JSON.parse(info.body);
      const direct = selection.validateSpaceBootstrap(key, parsed);
      if (direct !== null) return direct;
      if (
        parsed &&
        typeof parsed === "object" &&
        parsed.address_mode === "subdomain" &&
        typeof parsed.root_origin === "string"
      ) {
        const root = selection.normalizedRoot(parsed.root_origin);
        if (root !== null && (await verifyCustomSpaceDomain(root, key))) {
          return selection.validateSpaceBootstrap(key, parsed, { customDomainVerified: true });
        }
      }
      return null;
    } catch (error) {
      ctx.log("the Space bootstrap could not be read:", errorMessage(error));
      return null;
    }
  }

  /**
   * Reads a deployment's public config from `/api/host/config`.
   *
   * Returns the parsed object on a 2xx JSON answer, and null only when the
   * endpoint is absent (`404`, `405`, or `410` on an older Space, which callers
   * treat as "not a Hosted deployment"). A bare loopback alias to a `neha serve`
   * Local Space answers `307` to its canonical `neha-<hash>.localhost` host,
   * which is followed once; every other redirect, transport failure, timeout,
   * transient or unexpected HTTP status (such as `502`/`503` or `429`), or
   * unreadable body is thrown so callers never guess a Space into `remotes`.
   */
  /** @param {unknown} origin */
  async function fetchHostConfig(origin) {
    const key = selection.originKey(origin);
    if (key === null) return null;
    /** @param {string} targetOrigin */
    const requestConfig = async (targetOrigin) => {
      try {
        return await sendSpaceRequest(targetOrigin, {
          method: "GET",
          path: hostEndpoints.config,
          headers: { accept: "application/json" },
          timeout: 5_000,
        });
      } catch (error) {
        ctx.log("the deployment config could not be read:", errorMessage(error));
        throw new Error("the deployment config could not be read");
      }
    };
    let info = await requestConfig(key);
    if (info.status === 307) {
      const rawLocation = info.headers?.location;
      const location = Array.isArray(rawLocation) ? rawLocation[0] : rawLocation;
      if (typeof location === "string" && selection.canonicalLocalRedirect(key, location)) {
        let redirected = null;
        try {
          redirected = new URL(location);
        } catch {
          redirected = null;
        }
        if (
          redirected !== null &&
          redirected.pathname === hostEndpoints.config &&
          redirected.search === "" &&
          redirected.hash === ""
        ) {
          info = await requestConfig(redirected.origin);
        }
      }
    }
    if (info.status === 404 || info.status === 405 || info.status === 410) return null;
    if (!(info.status >= 200 && info.status < 300)) {
      ctx.log("the deployment config could not be read:", `HTTP ${info.status}`);
      throw new Error("the deployment config could not be read");
    }
    try {
      return JSON.parse(info.body);
    } catch {
      ctx.log("the deployment config could not be read:", "the answer was not JSON");
      throw new Error("the deployment config could not be read");
    }
  }

  /**
   * Adds one Space by address and shows it.
   *
   * A deployment root's own pages are classified first, because on a Subdomain
   * deployment they belong to the bridge-less root view and are never saved
   * as a Space. The bare origin is among them: there it is the Console, while
   * a Space beneath the root answers with the root's origin instead, so only
   * an origin the deployment names as its own root is the root. A
   * SingleOrigin deployment keeps these pages inside its one Space.
   *
   * The classification must come back cleanly: when asking the deployment
   * throws, the address is refused and nothing is saved. A deployment without
   * the endpoint answers `null` and stays an ordinary Space address, as before.
   */
  /** @param {unknown} input @param {unknown} [probedBootstrap] @param {{ fragment?: string }} [options] */
  async function addRemoteSpace(input, probedBootstrap, options = {}) {
    const normalized = selection.normalizeRemoteUrl(input);
    let location;
    try {
      location = new URL(normalized);
    } catch {
      throw new Error("the Space address is not valid");
    }
    const key = selection.originKey(normalized);
    if (key === null) throw new Error("the Space address is not valid");
    // A Subdomain deployment's invitation, setup, login, and device pages live
    // at the deployment root; only a root view can finish their `/__auth`
    // handoff. Its bare origin is the Console itself, which no bridged Space
    // view may load, so `/` is classified here even though it is also every
    // ordinary Space's own address.
    let singleOriginConsole = false;
    if (selection.isRootEntryPath(location.pathname) || location.pathname === "/") {
      const config = await ctx.fetchHostConfig(key);
      const claimed = /** @type {{ root_origin?: unknown } | null} */ (config)?.root_origin;
      // A Space beneath the root answers `subdomain` as well, naming the
      // root's origin; at the bare origin only the root names itself.
      const deploymentRoot =
        config?.address_mode === "subdomain" &&
        (location.pathname !== "/" || selection.normalizedRoot(claimed) === key);
      if (deploymentRoot) {
        const targetUrl =
          location.pathname === "/" && location.search === "" && location.hash === ""
            ? `${key}/console`
            : location.href;
        await ctx.openRoot(key, targetUrl);
        return;
      }
      // A SingleOrigin Hosted Deployment serves its Console and its one
      // Space from the same origin. That address is the Console, never a
      // Space page, so it may only load in the bridge-less root view.
      singleOriginConsole =
        config?.address_mode === "single_origin" &&
        config?.deployment_mode !== "local" &&
        selection.isConsolePath(location.pathname);
    }
    // Do not follow a redirect here: the Space may redirect to its browser host
    // (`*.localhost`), which Node cannot resolve on Windows. Chromium resolves it
    // when the window loads the address.
    const response = await probe(key);
    if (!(response.status >= 200 && response.status < 400)) {
      throw new Error(`the Space did not answer (${response.status})`);
    }
    // A browser sign-in already probed this Space; asking again would double
    // the one bootstrap read a connection makes. `null` is a probe that found
    // nothing usable, which is different from no probe at all.
    const bootstrap =
      probedBootstrap === undefined ? await ctx.fetchSpaceBootstrap(key) : probedBootstrap;
    if (singleOriginConsole) {
      // The saved Space is the origin; the Console address is only the page the
      // reader asked for, and the root view keeps the way back to the Space.
      const saved = selection.withRemote(ctx.model, `${key}/`, {
        addressMode: "single_origin",
      });
      ctx.writeModel(saved);
      await ctx.openRoot(key, location.href, key, { rememberRoot: false });
      return;
    }
    ctx.writeModel(selection.withRemote(ctx.model, normalized, bootstrap));
    await ctx.showSpace(key, null, false, {
      bootstrapProbed: true,
      ...(typeof options.fragment === "string" && options.fragment !== ""
        ? { fragment: options.fragment }
        : {}),
    });
  }

  /**
   * Forgets one Space here.
   *
   * The browser keeps the deployment's root session, which every saved Space
   * shares; ending it to remove one Space would sign out the others. Removing a
   * Space never leaves it or deletes it.
   */
  /** @param {string} key */
  async function removeSpace(key) {
    if (key === selection.LOCAL_KEY) {
      return {
        ok: false,
        code: "spaces.remove.local",
        message: "the Local Space cannot be removed from this app",
      };
    }
    if (selection.addressOf(ctx.model, key) === null) {
      return {
        ok: false,
        code: "spaces.remove.not_saved",
        message: "that Space is not saved here",
      };
    }
    ctx.clearRootReturnKey(key);
    // Removing a Space stops the Local Computer it started and forgets that one
    // pairing. Every other Space's daemon and pairing stay exactly as they were.
    try {
      await ctx.forgetComputerController(key);
    } catch (error) {
      ctx.log("could not forget the Space's Local Computer pairing:", errorMessage(error));
      return {
        ok: false,
        code: "spaces.remove.cleanup_failed",
        message: "that Space's Local Computer could not be cleaned up; try again",
      };
    }
    const entry = ctx.spaces.get(key);
    // The session lives on the page the Space served, which is not always the
    // address the User typed: a loopback address redirects to the Space's own
    // host, and that host holds the cookie.
    const origin = entry?.origin ?? key;
    // Direct Spaces authenticate through their bridge's own capability cookies,
    // which removeDirectSpace clears together with the bridge child.
    const directSpace =
      ctx.model.remotes.find(
        (/** @type {{ url: string, direct?: unknown }} */ remote) =>
          selection.originKey(remote.url) === key,
      )?.direct !== undefined;
    // Cookies are scoped by hostname, not port or scheme. When another saved
    // view on the same hostname exists, a cookie seen for this origin may belong
    // to it; forget this row without touching any credential.
    const ambiguous = selection.hasOtherViewOnHost(
      [...ctx.spaces.values(), ...selection.savedViews(ctx.model, ctx.localOrigin)],
      key,
      origin,
    );
    let cookieName = null;
    let hostCookieName = null;
    if (!directSpace) {
      try {
        const cookies = ambiguous ? [] : await session.defaultSession.cookies.get({ url: origin });
        const candidates = cookies.filter(
          (/** @type {{ name: string, value?: string }} */ item) =>
            selection.isSpaceCookie(item.name) && item.value,
        );
        // Without one unambiguous Space credential, leave the server session and
        // every cookie alone.
        if (candidates.length === 1) {
          cookieName = candidates[0].name;
          const response = await send(origin, {
            method: "POST",
            path: spaceEndpoints.logoutSpace,
            headers: {
              cookie: `${cookieName}=${candidates[0].value}`,
              accept: "application/json",
              "content-type": "application/json",
            },
            body: "{}",
            timeout: 5_000,
          });
          if (!(response.status >= 200 && response.status < 300)) {
            throw new Error(`the Space refused the sign-out (${response.status})`);
          }
        } else if (!ambiguous) {
          // A SingleOrigin deployment has no separate Space credential: the Host
          // Session is the only cookie, and the Host logs it out at the root.
          const hosts = cookies.filter(
            (/** @type {{ name: string, value?: string }} */ item) =>
              selection.isHostCookie(item.name) && item.value,
          );
          if (hosts.length === 1) {
            const cookie = `${hosts[0].name}=${hosts[0].value}`;
            const config = await ctx.fetchHostConfig(origin);
            if (config?.address_mode === "single_origin") {
              // Remember the verified cookie before the request: a failed or
              // timed-out logout must still clear it from the browser.
              hostCookieName = hosts[0].name;
              const response = await sendSpaceRequest(origin, {
                method: "POST",
                path: hostEndpoints.logout,
                headers: { accept: "application/json", cookie, "content-type": "application/json" },
                body: "{}",
                timeout: 5_000,
              });
              if (!(response.status >= 200 && response.status < 300)) {
                throw new Error(`the deployment refused the sign-out (${response.status})`);
              }
            }
          }
        }
      } catch (error) {
        ctx.log("the Space did not confirm the sign-out:", errorMessage(error));
      }
    }
    if (cookieName !== null) await ctx.clearSpaceCookies(origin, cookieName);
    if (hostCookieName !== null) await ctx.clearSpaceCookies(origin, hostCookieName);
    if (entry) {
      ctx.spaces.delete(entry.key);
      entry.view?.webContents.close();
      ctx.clearActiveSpace(entry.key);
    }
    // A direct Space owns its bridge child and private pairing state; removing
    // the row stops both before the saved list forgets the key it used.
    try {
      await ctx.removeDirectSpace?.(key);
    } catch (error) {
      ctx.log("the direct Space bridge could not be stopped:", errorMessage(error));
    }
    ctx.spaceMonitor?.forget(key);
    ctx.writeModel(selection.withoutRemote(ctx.model, key));
    // Forgetting the Space is done here; showing the next one is not part of it,
    // so a Space that cannot be reached leaves the removal reported as it is.
    if (ctx.activeKey === null && !ctx.rootActive) {
      const next = selection.nextAfterRemoval(ctx.model);
      try {
        if (next) await ctx.showSpace(next);
        else await ctx.showLauncher();
      } catch (error) {
        ctx.logLoadError("the next Space did not open", next, error);
        if (next === selection.LOCAL_KEY && ctx.localSpaceRecovery?.spaceRefused === true) {
          ctx.showLocalRecovery();
        } else {
          await ctx.showLauncher();
        }
      }
    }
    ctx.applyWindowTitle();
    ctx.installMenu();
    ctx.pushAttention();
    ctx.refreshPicker();
    ctx.forgetCompanionSnapshot?.(key);
    ctx.broadcastCompanionState?.();
    return { ok: true };
  }

  /** @param {string} key @param {unknown} label */
  function renameSpace(key, label) {
    if (key === selection.LOCAL_KEY) {
      return {
        ok: false,
        code: "spaces.rename.local",
        message: "the Local Space has no name",
      };
    }
    ctx.writeModel(selection.rename(ctx.model, key, label));
    if (ctx.activeKey === key) {
      ctx.applyWindowTitle();
      // The chip and the page's title read the label the shell holds, so the page
      // hears the new one instead of asking for a reload.
      ctx.pushAttention();
    }
    ctx.installMenu();
    ctx.refreshPicker();
    ctx.broadcastCompanionState?.();
    return { ok: true };
  }

  async function openSavedSpace() {
    // The one read of the saved list; the menu and the picker read it from here.
    loadSavedModel();
    const key = selection.nextAfterRemoval(ctx.model);
    if (key === null) {
      await ctx.showLauncher();
      return;
    }
    try {
      await ctx.showSpace(key);
    } catch (error) {
      ctx.logLoadError("the saved Space could not open", key, error);
      if (key === selection.LOCAL_KEY && ctx.localSpaceRecovery?.spaceRefused === true) {
        ctx.showLocalRecovery();
        return;
      }
      if (key === selection.LOCAL_KEY) ctx.showLocalStartFailure(error);
      await ctx.showLauncher();
    }
  }

  /**
   * Loads the saved Space list into the shell, healing stale entries.
   */
  function loadSavedModel() {
    ctx.model = ctx.healSavedModel(ctx.readModel());
    return ctx.model;
  }

  /**
   * Loads the saved Space list and the operating system language at startup.
   *
   * The startup path used to assign `ctx.model` and `ctx.lastSystemLocale`
   * directly; the saved-state fields belong to this module, so lifecycle calls
   * this transition instead.
   */
  function loadSavedState() {
    loadSavedModel();
    ctx.lastSystemLocale = ctx.systemLocale();
    return ctx.model;
  }

  return {
    addRemoteSpace,
    binaryPath,
    broadcastPreferencesChanged,
    cliComputerConfigFile,
    computerConfigFile,
    computerHome,
    desktopSessionTicketFileFor,
    dropCatalogSpace,
    effectiveLocale,
    fetchHostConfig,
    fetchSpaceBootstrap,
    healSavedModel,
    hostedComputerWorkspace,
    labelFor,
    localComputerWorkspace,
    loadSavedModel,
    loadSavedState,
    log,
    logLoadError,
    navigationError,
    openSavedSpace,
    preferencesView,
    readLimited,
    readModel,
    refreshSystemLocale,
    rememberRoot,
    removeSpace,
    renameSpace,
    selectionFile,
    setLocale,
    setTimeZone,
    setTheme,
    showAfterDrop,
    spaceHome,
    standardConfigDirectory,
    startCatalogSync,
    syncCatalog,
    syncCatalogNow,
    systemLocale,
    ticketFileFor,
    uiDir,
    userDataDir,
    verifyCustomSpaceDomain,
    writeModel,
  };
};
