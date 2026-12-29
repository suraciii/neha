// Keeping this computer awake for Remote Access and live voice calls.
//
// A phone reaches the Local Space through a proxy on this machine. If the
// computer suspends, the proxy target disappears and the phone cannot
// reconnect until someone wakes it. The blocker is owned here, behind a pure
// truth table and a small manager, so the lifecycle rules are tested without
// stopping a real machine from sleeping.

/**
 * Whether Remote Access needs the operating system kept awake.
 *
 * All three must hold: the User enabled Remote Access, left the sleep
 * prevention on, and the Local Space the proxy fronts is running.
 *
 * @param {{ remoteEnabled?: boolean, preventSleep?: boolean, spaceRunning?: boolean }} state
 * @returns {boolean}
 */
function shouldPreventSleep({
  remoteEnabled = false,
  preventSleep = false,
  spaceRunning = false,
} = {}) {
  return remoteEnabled === true && preventSleep === true && spaceRunning === true;
}

/**
 * One Electron `powerSaveBlocker` holder.
 *
 * `apply` (Remote Access rules) and `applyActive` (one activity boolean) may
 * be called any number of times with the same state: each starts the blocker
 * once and stops it once. `release` is the shutdown path and is always safe.
 * Each holder owns only the blocker it started, so two owners never stop each
 * other's. A shell without `powerSaveBlocker` (unit tests) is a no-op.
 *
 * @param {{ powerSaveBlocker?: { start(type: string): number, stop(id: number): void, isStarted(id: number): boolean }, type?: string, label?: string, log?: (message: string) => void }} options
 */
function createSleepBlocker({
  powerSaveBlocker,
  type = "prevent-app-suspension",
  label = "Remote Access",
  log = () => {},
} = {}) {
  /** @type {number | null} */
  let blockerId = null;

  function supported() {
    return Boolean(powerSaveBlocker && typeof powerSaveBlocker.start === "function");
  }

  function stop() {
    if (blockerId === null) return false;
    const id = blockerId;
    blockerId = null;
    try {
      if (
        powerSaveBlocker &&
        (typeof powerSaveBlocker.isStarted !== "function" || powerSaveBlocker.isStarted(id))
      ) {
        powerSaveBlocker.stop(id);
      }
    } catch {
      // The blocker may have been stopped by the runtime during shutdown.
    }
    log(`${label} released the sleep blocker`);
    return true;
  }

  function start() {
    if (blockerId !== null || !supported() || !powerSaveBlocker) return blockerId !== null;
    const id = powerSaveBlocker.start(type);
    if (Number.isInteger(id) && id >= 0) {
      blockerId = id;
      log(`${label} prevents app suspension (${type})`);
      return true;
    }
    return false;
  }

  /** @param {{ remoteEnabled?: boolean, preventSleep?: boolean, spaceRunning?: boolean }} state */
  function apply(state) {
    if (!shouldPreventSleep(state)) {
      stop();
      return false;
    }
    return start();
  }

  /**
   * Drives the blocker from one activity boolean. Repeated values are no-ops,
   * so callers can apply every snapshot without tracking transitions.
   * @param {boolean} active
   */
  function applyActive(active) {
    if (active === true) return start();
    stop();
    return false;
  }

  return {
    apply,
    applyActive,
    release: stop,
    active: () => blockerId !== null,
    id: () => blockerId,
  };
}

module.exports = { createSleepBlocker, shouldPreventSleep };
