// Explicit transitions for the window's navigation state. Only this module
// writes activeKey, rootActive, rootReturnKey, launcherView, rootView, and
// rootOrigin, so the single-writer ownership gate stays exact after the split.

/**
 * @param {import("../shell-context").ShellContext} ctx
 */
function createWindowState(ctx) {
  return {
    /** Shows the trusted launcher and leaves any Space or root view. */
    activateLauncher() {
      ctx.rootActive = false;
      ctx.activeKey = ctx.LAUNCHER_KEY;
    },
    /**
     * Shows one Space view.
     * @param {string} key
     */
    activateSpace(key) {
      ctx.rootActive = false;
      ctx.activeKey = key;
    },
    /**
     * Shows the deployment root, remembering the Space to return to.
     * @param {string | null} returnKey
     */
    activateRoot(returnKey) {
      ctx.rootReturnKey = returnKey;
      ctx.rootActive = true;
      ctx.activeKey = null;
    },
    /**
     * Clears the active Space only when it is the one that went away.
     * @param {string} key
     */
    clearActiveKey(key) {
      if (ctx.activeKey !== key) return false;
      ctx.activeKey = null;
      return true;
    },
    /**
     * Follows a Space whose settled address changed its key.
     * @param {string} fromKey
     * @param {string} nextKey
     */
    settleActiveKey(fromKey, nextKey) {
      if (ctx.activeKey === fromKey) ctx.activeKey = nextKey;
    },
    /** @param {string} key */
    clearRootReturnKey(key) {
      if (ctx.rootReturnKey === key) ctx.rootReturnKey = null;
    },
    clearRootReturn() {
      ctx.rootReturnKey = null;
    },
    /** @param {import("./policies").ViewLike} view */
    setLauncherView(view) {
      ctx.launcherView = view;
    },
    /**
     * @param {import("./policies").ViewLike} view
     * @param {string} origin
     */
    setRootView(view, origin) {
      ctx.rootView = view;
      ctx.rootOrigin = origin;
    },
  };
}

/** @typedef {ReturnType<typeof createWindowState>} WindowState */

module.exports = { createWindowState };
