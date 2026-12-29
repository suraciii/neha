// A rename that waits out a brief Windows lock.
//
// Antivirus scanners and the indexer can hold a freshly written directory or
// database file for a moment, so EPERM and EBUSY are retried with a short
// exponential backoff. Any other failure, including a persistent lock, is
// returned to the caller unchanged.

const DEFAULT_RENAME_ATTEMPTS = 5;

/** @param {number} milliseconds */
function defaultSleep(milliseconds) {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}

/**
 * @param {{ fs: any, from: string, to: string, attempts?: number, sleep?: (milliseconds: number) => Promise<unknown> }} options
 */
async function renameWithRetry({
  fs,
  from,
  to,
  attempts = DEFAULT_RENAME_ATTEMPTS,
  sleep = defaultSleep,
}) {
  for (let attempt = 0; ; attempt += 1) {
    try {
      fs.renameSync(from, to);
      return;
    } catch (error) {
      const failure = /** @type {{ code?: string }} */ (error);
      const retryable = failure?.code === "EPERM" || failure?.code === "EBUSY";
      if (!retryable || attempt >= attempts - 1) throw error;
      await sleep(40 * 2 ** attempt);
    }
  }
}

module.exports = { DEFAULT_RENAME_ATTEMPTS, renameWithRetry };
