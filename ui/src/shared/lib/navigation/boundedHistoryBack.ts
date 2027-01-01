export const HISTORY_BACK_TIMEOUT_MS = 300;

export interface BoundedHistoryBackHandle {
  cancel(): void;
}

export interface StepHistoryBackOptions {
  timeoutMs?: number;
  onPopState?: () => void;
}

/**
 * Steps browser history back and invokes `onFallback` if `popstate` does not
 * arrive within `timeoutMs` (for example in a restored tab at history index 0).
 * Returns a handle that cancels the pending timer and listener cleanly so a
 * late timeout can never corrupt a newly opened overlay.
 */
export function stepHistoryBounded(
  delta: number,
  onFallback: () => void,
  options: StepHistoryBackOptions = {},
): BoundedHistoryBackHandle {
  if (delta === 0) {
    onFallback();
    return { cancel() {} };
  }
  const timeoutMs = options.timeoutMs ?? HISTORY_BACK_TIMEOUT_MS;
  let settled = false;
  let timer: number | undefined;

  const cleanup = () => {
    if (timer !== undefined) {
      window.clearTimeout(timer);
      timer = undefined;
    }
    window.removeEventListener("popstate", handlePopState);
  };

  const handlePopState = () => {
    if (settled) return;
    settled = true;
    cleanup();
    options.onPopState?.();
  };

  const cancel = () => {
    if (settled) return;
    settled = true;
    cleanup();
  };

  window.addEventListener("popstate", handlePopState);
  timer = window.setTimeout(() => {
    if (settled) return;
    settled = true;
    cleanup();
    onFallback();
  }, timeoutMs);
  if (delta === -1) history.back();
  else history.go(delta);

  return { cancel };
}

export function stepHistoryBackBounded(
  onFallback: () => void,
  options: StepHistoryBackOptions = {},
): BoundedHistoryBackHandle {
  return stepHistoryBounded(-1, onFallback, options);
}
