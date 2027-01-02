// Keeping this computer awake for paired Spaces and live voice calls, and
// keeping the desktop from auto-locking when its owner asks.
//
// A phone reaches this computer through a Space while the machine stays
// online. If the computer suspends, the connection disappears until someone
// wakes it. The blockers are owned here, behind pure truth tables and a small
// manager, so the lifecycle rules are tested without stopping a real machine
// from sleeping or locking.

/**
 * Whether the keep-awake tier should prevent app suspension right now.
 *
 * The owner's keep-awake switch must be on, the machine must be plugged in,
 * and either Remote Access is serving a running Local Space or any paired
 * Space is online here.
 *
 * @param {{ remoteEnabled?: boolean, spaceRunning?: boolean, hasConnectedPairedSpace?: boolean, keepAwake?: boolean, onAc?: boolean }} state
 * @returns {boolean}
 */
function shouldPreventSleep({
  remoteEnabled = false,
  spaceRunning = false,
  hasConnectedPairedSpace = false,
  keepAwake = true,
  onAc = true,
} = {}) {
  if (keepAwake !== true || onAc !== true) return false;
  return (remoteEnabled === true && spaceRunning === true) || hasConnectedPairedSpace === true;
}

/**
 * Whether the keep-desktop-unlocked tier should prevent display sleep now.
 *
 * It is one explicit local switch, active only while plugged in.
 *
 * @param {{ preventAutoLock?: boolean, onAc?: boolean }} state
 * @returns {boolean}
 */
function shouldPreventDisplaySleep({ preventAutoLock = false, onAc = true } = {}) {
  return preventAutoLock === true && onAc === true;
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

  /** @param {{ remoteEnabled?: boolean, spaceRunning?: boolean, hasConnectedPairedSpace?: boolean, keepAwake?: boolean, onAc?: boolean }} state */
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

module.exports = { createSleepBlocker, shouldPreventDisplaySleep, shouldPreventSleep };
