// The coalescing window a Chat page uses for the list reads a burst of record
// events asks for. Calls that land in the same 50ms window share one read, and
// the read runs once the window closes. A read already on its way is not
// joined: the generation guard in the caller still decides which answer is the
// newest one to publish.

export interface RefreshDebounce<T> {
  /** Runs the read after the current window closes. Every call in the window
   * resolves with the same answer. */
  schedule(): Promise<T>;
  /** Drops the pending window. Its callers resolve with the cancelled value;
   * a read already on its way still settles its own callers. */
  reset(): void;
}

interface Waiter<T> {
  resolve(value: T): void;
  reject(reason: unknown): void;
}

export function createRefreshDebounce<T>(
  read: () => Promise<T>,
  cancelled: () => T,
  delayMs = 50,
): RefreshDebounce<T> {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let waiters: Waiter<T>[] = [];

  function run(): void {
    const batch = waiters;
    waiters = [];
    if (batch.length === 0) return;
    let pending: Promise<T>;
    try {
      pending = read();
    } catch (reason) {
      for (const waiter of batch) waiter.reject(reason);
      return;
    }
    void pending.then(
      (value) => {
        for (const waiter of batch) waiter.resolve(value);
      },
      (reason: unknown) => {
        for (const waiter of batch) waiter.reject(reason);
      },
    );
  }

  function schedule(): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      waiters.push({ resolve, reject });
      if (timer !== null) return;
      timer = setTimeout(() => {
        timer = null;
        run();
      }, delayMs);
    });
  }

  function reset(): void {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    const pending = waiters;
    waiters = [];
    const value = cancelled();
    for (const waiter of pending) waiter.resolve(value);
  }

  return { schedule, reset };
}
