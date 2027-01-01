// Pure desktop-window lifecycle rules shared by the shell and its tests.

// macOS keeps the shell in the Dock and Windows in the status item; Linux has
// no equivalent keep-alive surface and quits with its last window.
/** @param {string} platform */
function keepsRunningPlatform(platform) {
  return platform === "darwin" || platform === "win32";
}

/**
 * @param {{ platform: string, quitting?: boolean, quitOnClose?: boolean, capture?: boolean }} options
 */
function hidesOnClose({ platform, quitting, quitOnClose, capture }) {
  return keepsRunningPlatform(platform) && !quitting && quitOnClose !== true && !capture;
}

/**
 * @param {{ platform: string, quitOnClose?: boolean, quitting?: boolean }} options
 */
function quitsWhenAllWindowsClosed({ platform, quitOnClose, quitting }) {
  return !keepsRunningPlatform(platform) || quitOnClose === true || quitting === true;
}

/**
 * Whether closing the last window leaves the shell running.
 *
 * macOS and Windows hide the window instead of quitting with their last
 * window, and the User's Quit when window closes choice wins. Linux always
 * quits with the last window, and the screenshot harness quits too.
 * @param {{ platform: string, quitOnClose?: boolean, capture?: boolean }} options
 */
function keepsRunningOnClose({ platform, quitOnClose, capture }) {
  return keepsRunningPlatform(platform) && quitOnClose !== true && capture !== true;
}

const { messages: desktopMessages } = require("./i18n");

/**
 * The desktop process lifecycle: startup, shutdown, cleanup, and the
 * screenshot helper the capture harness uses.
 *
 * @param {import("./shell-context").ShellLifecycleDeps} deps
 */
function createLifecycle({ ctx, electron, electronModule, lib }) {
  const { app, dialog, shell } = electron;
  const { fs, path, process, setImmediate, setTimeout, updater, prefetchPairings } = lib;

  function updaterLocalState() {
    const controllers = [...ctx.computerControllers.values()];
    return {
      spaceRunning: Boolean(ctx.server),
      computerRunning: controllers.some(
        (controller) =>
          controller.daemon ||
          controller.pairing ||
          controller.watcher ||
          controller.connect ||
          controller.pairingRequest,
      ),
      remoteSession: controllers.some(
        (controller) =>
          controller.status === "Being watched remotely" ||
          controller.status === "Controlled remotely",
      ),
      activeActions: controllers.some((controller) => controller.activeActions > 0),
      voiceCallActive: ctx.activeVoiceCallState?.()?.active === true,
    };
  }

  /**
   * Reads and removes the one-shot update marker a restart writes.
   *
   * The marker only chooses whether this launch starts hidden in the tray.
   * It is consumed on every launch so a stale or malformed marker can never
   * outlive the restart that wrote it.
   * @returns {Record<string, unknown> | null}
   */
  function consumePendingUpdate() {
    let file;
    try {
      const directory =
        typeof ctx.userDataDir === "function" ? ctx.userDataDir() : app.getPath("userData");
      const name =
        typeof updater?.PENDING_UPDATE_FILE === "string"
          ? updater.PENDING_UPDATE_FILE
          : "desktop-update-pending.json";
      file = path.join(directory, name);
    } catch (error) {
      ctx.log(
        "could not locate the pending update marker:",
        /** @type {{ message?: unknown }} */ (error)?.message ?? String(error),
      );
      return null;
    }
    let text;
    try {
      text = fs.readFileSync(file, "utf8");
    } catch (error) {
      const code = /** @type {{ code?: string }} */ (error)?.code;
      if (code !== "ENOENT") {
        ctx.log(
          "could not read the pending update marker:",
          /** @type {{ message?: unknown }} */ (error)?.message ?? String(error),
        );
      }
      try {
        fs.unlinkSync(file);
      } catch {}
      return null;
    }
    try {
      fs.unlinkSync(file);
    } catch {}
    try {
      const pending = JSON.parse(text);
      return pending !== null && typeof pending === "object" && !Array.isArray(pending)
        ? pending
        : null;
    } catch (error) {
      ctx.log(
        "could not parse the pending update marker:",
        /** @type {{ message?: unknown }} */ (error)?.message ?? String(error),
      );
      return null;
    }
  }

  /**
   * Whether this launch should stay hidden in the tray after a restart.
   * @param {Record<string, unknown> | null} [pending]
   */
  function shouldRestoreHidden(pending = consumePendingUpdate()) {
    if (pending === null) return false;
    if (!keepsRunningPlatform(process.platform)) return false;
    if (process.env.NEHA_DESKTOP_CAPTURE) return false;
    if (pending.restoreHidden !== true) return false;
    if (typeof pending.ts !== "number") return false;
    const now = typeof lib.Date?.now === "function" ? lib.Date.now() : Date.now();
    const age = now - pending.ts;
    const ttl =
      typeof updater?.PENDING_UPDATE_TTL_MS === "number"
        ? updater.PENDING_UPDATE_TTL_MS
        : 5 * 60 * 1000;
    return age >= 0 && age <= ttl;
  }

  /** @param {unknown} error */
  function fail(error) {
    ctx.log(/** @type {{ stack?: string }} */ (error)?.stack || String(error));
    ctx.desktopUpdater?.stop();
    ctx.destroyCompanion?.({ force: true });
    void ctx.stopAllLocalComputers({ force: true });
    void ctx.stopSpace();
    void ctx.stopAllDirectBridges?.().catch(() => {});
    app.exit(1);
  }

  function hasLocalServices() {
    return Boolean(
      ctx.pairingSessions.size > 0 ||
        ctx.server ||
        [...ctx.computerControllers.values()].some(
          (controller) =>
            controller.daemon ||
            controller.pairing ||
            controller.watcher ||
            controller.connect ||
            controller.pairingRequest ||
            controller.driverState === "installing",
        ) ||
        ctx.driverTasksRunning > 0 ||
        ctx.officeTasksRunning > 0 ||
        ctx.spaceStopTask ||
        ctx.hasDirectBridges?.() === true ||
        ctx.pickerHelperAlive?.() === true ||
        // A start or restart between its stop and start is a live service too;
        // cleanup must wait for it instead of finishing before it spawns.
        ctx.localSpaceTransitionsPending?.() === true,
    );
  }

  /** The cleanup in flight, so a later caller can adjust its stop patience. */
  /** @type {{ task: Promise<void> | null, timeoutMs: number, timeoutState: { timeoutMs: number } } | null} */
  let activeCleanup = null;

  /** A new local service makes every older cleanup completion stale. */
  function invalidateCleanup() {
    ctx.cleanupGeneration += 1;
    ctx.cleanupTask = null;
    ctx.cleanupDone = false;
    activeCleanup = null;
  }

  function markLocalServiceStarted() {
    ctx.invalidateCleanup();
  }

  function cleanup(stopTimeoutMs = ctx.SPACE_STOP_TIMEOUT_MS) {
    if (ctx.cleanupDone) return Promise.resolve();
    if (ctx.cleanupTask !== null) {
      if (activeCleanup && activeCleanup.task === ctx.cleanupTask) {
        if (activeCleanup.timeoutMs !== stopTimeoutMs) {
          activeCleanup.timeoutMs = stopTimeoutMs;
          activeCleanup.timeoutState.timeoutMs = stopTimeoutMs;
          // The shared cleanup may be before or inside its Space stop; adjust
          // the in-flight stop now so the new deadline applies to it.
          void Promise.resolve(ctx.stopSpace?.(stopTimeoutMs)).catch(() => {});
        }
      }
      return ctx.cleanupTask;
    }
    const generation = ++ctx.cleanupGeneration;
    const timeoutState = { timeoutMs: stopTimeoutMs };
    const running = (async () => {
      // Stop an in-flight office runtime or document engine install (it
      // removes its staging directory) and wait for both alongside the driver
      // task; they share `officeTask`.
      ctx.cancelOfficeRuntime?.();
      await Promise.all([
        ctx.destroyCompanionAsync?.(),
        ctx.stopAllLocalComputers(),
        ctx.driverTask,
        ctx.officeTask,
      ]);
      // A stopped transaction can still be inside its CLI writer or its
      // conditional rollback; wait for it before this round is called done.
      await Promise.all([...ctx.pairingSessions].map((session) => session.done?.catch(() => {})));
      // A restart between its stop and start would otherwise spawn after this
      // cleanup already looked at an empty shell.
      await ctx.waitForLocalSpaceTransitions?.();
      await ctx.stopSpace(timeoutState.timeoutMs);
      await ctx.stopAllDirectBridges?.();
      // A transition that raced the first stop may have started something; make
      // one more pass so quit and update never leave a child behind.
      await ctx.waitForLocalSpaceTransitions?.();
      await ctx.stopSpace(timeoutState.timeoutMs);
      await ctx.stopAllDirectBridges?.();
      // Files opened from Spaces are temporary copies; quit removes them.
      ctx.clearOpenedFiles?.();
    })();
    const task = running
      .then(() => {
        if (
          generation === ctx.cleanupGeneration &&
          ctx.cleanupTask === task &&
          !ctx.hasLocalServices()
        ) {
          ctx.cleanupDone = true;
        }
      })
      .finally(() => {
        if (ctx.cleanupTask === task) ctx.cleanupTask = null;
        if (activeCleanup?.task === task) activeCleanup = null;
      });
    ctx.cleanupTask = task;
    activeCleanup = { task, timeoutMs: stopTimeoutMs, timeoutState };
    return task;
  }

  // Quit and update must not exit or take a backup between database renames.
  // Recovery itself calls quiesce, so it cannot wait on its own barrier.
  async function quiesceForExit(stopTimeoutMs = ctx.SPACE_STOP_TIMEOUT_MS) {
    if (ctx.localSpaceRestoreTask) await ctx.localSpaceRestoreTask;
    await ctx.quiesce(stopTimeoutMs);
  }

  /** Wait until the current local services are stopped and cleanup is complete. */
  async function quiesce(stopTimeoutMs = ctx.SPACE_STOP_TIMEOUT_MS) {
    for (let round = 0; round < ctx.QUIESCE_MAX_ROUNDS; round += 1) {
      await ctx.cleanup(stopTimeoutMs);
      if (ctx.cleanupDone && !ctx.hasLocalServices()) return;
      // A child that never emits "close" would otherwise leave this loop in the
      // microtask queue and starve the "close" event and the installer timeout.
      await new Promise((resolve) => setImmediate(resolve));
    }
    throw new Error("local services did not stop; quit Neha and try again");
  }

  // The capture helper stays for the shell's screenshot check.
  function maybeCapture() {
    const target = process.env.NEHA_DESKTOP_CAPTURE;
    if (!target || !ctx.mainWindow) return;
    setTimeout(async () => {
      try {
        const shown = ctx.activeView();
        if (!shown) return;
        const image = await shown.webContents.capturePage();
        fs.writeFileSync(target, image.toPNG());
        ctx.log(`wrote ${target}`);
      } catch (error) {
        ctx.log("cannot capture the client:", /** @type {{ message?: string }} */ (error).message);
      } finally {
        app.quit();
      }
    }, 1_500);
  }

  function start() {
    if (!app.requestSingleInstanceLock()) {
      app.quit();
    } else {
      // A `neha://join` link is how an invitation page hands its invitation to
      // this app. macOS delivers it as an open-url event; Windows and Linux pass
      // it to the running instance's argv.
      ctx.installDeepLinks();
      app.on("activate", ctx.showMainWindow);
      app.on("window-all-closed", () => {
        if (
          quitsWhenAllWindowsClosed({
            platform: process.platform,
            quitOnClose: ctx.model.quitOnClose,
            quitting: ctx.quitting,
          })
        )
          app.quit();
      });
      app.on("before-quit", (/** @type {{ preventDefault(): void }} */ event) => {
        const libraryQuit = ctx.desktopUpdater?.consumeLibraryQuit();
        if (libraryQuit?.failed) {
          // BaseUpdater can schedule app.quit before its spawned installer fails.
          // The updater has already restored Ready; keep that recovered app open.
          event.preventDefault();
          return;
        }
        if (ctx.quitting) {
          // A repeated Quit during teardown must not skip the remaining services.
          if (!ctx.cleanupDone || ctx.localSpaceRestoreTask) event.preventDefault();
          return;
        }
        ctx.quitting = true;
        ctx.userQuitting = true;
        event.preventDefault();
        ctx.desktopUpdater?.stop();
        ctx.spaceMonitor?.stop();
        void (async () => {
          try {
            await quiesceForExit();
          } catch (error) {
            // Never quit over a service that is still running, and never leave the
            // refusal as an unhandled rejection. Keep the app usable for a retry.
            ctx.log(
              "Neha could not stop its local services:",
              /** @type {{ message?: string }} */ (error)?.message || String(error),
            );
            ctx.quitting = false;
            ctx.userQuitting = false;
            ctx.resumeComputerControllers();
            ctx.installMenu();
            ctx.desktopUpdater?.start();
            ctx.spaceMonitor?.start();
            ctx.syncCompanion?.();
            const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
            dialog.showErrorBox(copy.quitFailedTitle, copy.quitFailedMessage);
            return;
          }
          app.quit();
        })();
      });
      app.on("will-quit", () => {
        // The shutdown path always releases the sleep blocker, even when a start
        // or stop already ended the Space unexpectedly.
        ctx.destroyCompanion?.();
        ctx.stopDesktopPower?.();
        ctx.sleepBlocker.release();
        ctx.autoLockBlocker?.release();
        ctx.voiceSleepBlocker?.release();
        ctx.destroyTray();
      });

      app
        .whenReady()
        .then(async () => {
          // Unpackaged runs do not have an installer that registered the scheme.
          if (!app.isPackaged && process.env.NEHA_DESKTOP_PROTOCOL === "1") {
            app.setAsDefaultProtocolClient(ctx.DEEP_LINK_SCHEME);
          }
          // Unpackaged macOS runs show Electron's default Dock icon unless set.
          if (
            !app.isPackaged &&
            process.platform === "darwin" &&
            typeof app.dock?.setIcon === "function"
          ) {
            const dockIcon = path.join(
              ctx.REPO_ROOT,
              "apps",
              "desktop",
              ctx.appIdentity?.iconDir ?? "build",
              "icon.png",
            );
            if (fs.existsSync(dockIcon)) app.dock.setIcon(dockIcon);
          }
          ctx.installUiProtocol();
          // Files left from an earlier run are temporary copies; clear them first.
          ctx.clearOpenedFiles?.();
          ctx.loadSavedState();
          ctx.installTray();
          const pendingUpdate = consumePendingUpdate();
          if (shouldRestoreHidden(pendingUpdate)) ctx.createWindow({ show: false });
          else ctx.createWindow();
          ctx.registerIpc();
          // The first pairing read happens while a Space opens; a cold binary
          // would otherwise stall the menu that asks for it.
          void prefetchPairings(ctx.binaryPath(), ctx.computerConfigFile()).catch(() => {});
          ctx.desktopUpdater = updater.createDesktopUpdater({
            app,
            electron: electronModule,
            env: process.env,
            identity: ctx.appIdentity,
            userDataDir: ctx.userDataDir,
            spaceHome: ctx.spaceHome,
            quiesce: () => quiesceForExit(ctx.SPACE_UPDATE_STOP_TIMEOUT_MS),
            getQuitState: () => ({
              quitting: ctx.quitting,
              cleanupDone: ctx.cleanupDone,
              userQuitting: ctx.userQuitting,
            }),
            setQuitState: (/** @type {{ quitting: boolean, cleanupDone: boolean }} */ next) => {
              ctx.quitting = next.quitting;
              ctx.cleanupDone = next.cleanupDone;
            },
            onInstallAborted: () => {
              const restored = ctx.recoverLocalSpaceAfterAbortedInstall();
              ctx.syncCompanion?.();
              return restored;
            },
            shouldBackupDatabase: () => ctx.localSpaceRecovery?.spaceRefused !== true,
            isMainWindowVisible: () => {
              if (ctx.mainWindow?.isDestroyed?.() === true) return false;
              return ctx.mainWindow?.isVisible?.() !== false;
            },
            localState: ctx.updaterLocalState,
            initialPending: pendingUpdate,
            locale: () => ctx.effectiveLocale(),
            appName: ctx.appIdentity?.productName ?? "Neha",
            log: ctx.log,
            logger: ctx.desktopLog.scope("updater"),
            openExternal: (/** @type {string} */ url) => shell.openExternal(url),
          });
          const currentAutoInstall = () => ctx.desktopUpdater?.getState?.()?.autoInstall === true;
          let lastAutoInstall = currentAutoInstall();
          ctx.desktopUpdater.subscribe(() => {
            const nextAutoInstall = currentAutoInstall();
            if (nextAutoInstall !== lastAutoInstall) {
              lastAutoInstall = nextAutoInstall;
              for (const controller of ctx.computerControllers.values()) {
                if (!ctx.controllerDaemonLive?.(controller)) continue;
                ctx.restartControllerDaemon?.(controller, { deferIfBusy: true });
              }
            }
            ctx.installMenu();
            ctx.broadcastUpdaterState();
          });
          ctx.desktopUpdater.start();
          ctx.installMenu();
          try {
            await ctx.openSavedSpace();
          } catch (error) {
            const failure = /** @type {{ stack?: string, cause?: unknown }} */ (error);
            ctx.log(failure?.stack || String(error));
            if (failure?.cause) ctx.log("cause:", failure.cause);
            // A saved Space may be temporarily offline. Keep the choice so the next
            // launch retries it.
            void ctx.stopAllLocalComputers({ force: true });
            await ctx.stopSpace();
            await ctx.showLauncher();
          }
          // Every saved remote Space this computer was explicitly paired with stays
          // online in the background, whichever Space is on screen. A Space without
          // a pairing record is never started or paired here.
          ctx.startSavedComputerControllers();
          // Start lightweight polling for saved remote Spaces not currently
          // resident in `ctx.spaces`.
          ctx.spaceMonitor?.start();
          // Opening the saved Space comes first, so an invitation link that
          // arrived during startup replaces it instead of racing it.
          ctx.markDesktopLinkReady();
          ctx.handleDeepLinkArgv(process.argv);
          ctx.syncCompanion?.();
        })
        .catch(ctx.fail);
    }
  }

  return {
    cleanup,
    fail,
    hasLocalServices,
    invalidateCleanup,
    maybeCapture,
    markLocalServiceStarted,
    quiesce,
    start,
    updaterLocalState,
  };
}

module.exports = { createLifecycle, hidesOnClose, keepsRunningOnClose, quitsWhenAllWindowsClosed };
