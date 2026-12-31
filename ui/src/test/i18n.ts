// The client's copy is split by surface and by language so each entry point
// downloads only what it renders. A DOM test renders whatever surfaces the case
// needs, so it starts with both languages fully loaded (cached once per Vitest
// vmForks worker process) and switches locale the same way a page does. Pure
// Node tests (`@vitest-environment node`) skip DOM and catalog setup so Solid's
// server build never sees a setup-time signal write (`[SERVER_WRITE]`).
import { OBSERVE } from "solid-js";
import { afterAll, beforeEach } from "vitest";
import type { Locale, MessageKey } from "@/shared/i18n";

type CachedCatalogs = Record<Locale, Readonly<Partial<Record<MessageKey, string>>>>;

const CATALOG_CACHE_KEY = Symbol.for("neha.test.i18nCatalogs");

let domCleanup: (() => void) | null = null;
let domStorageCleanup: (() => void) | null = null;

if (typeof document !== "undefined") {
  const [
    { cleanup, configure },
    { catalogs, loadAllCatalogs, seedTestCatalogs },
    { clearStoredDrafts },
    { clearQuotaDismissals },
  ] = await Promise.all([
    import("@solidjs/testing-library"),
    import("@/shared/i18n"),
    import("@/shared/lib/browser/sessionDrafts"),
    import("@/shared/lib/browser/sessionQuotaDismissals"),
  ]);
  domCleanup = cleanup;
  domStorageCleanup = () => {
    try {
      sessionStorage.clear();
    } catch {
      // Storage may be unavailable in a DOM test; the memory copies still clear.
    }
    clearStoredDrafts();
    clearQuotaDismissals();
  };

  const sharedProcess = process as unknown as Record<symbol, CachedCatalogs | undefined>;
  const cached = sharedProcess[CATALOG_CACHE_KEY];
  if (cached) {
    seedTestCatalogs(cached["en-US"], cached["zh-CN"]);
  } else {
    await Promise.all([loadAllCatalogs("en-US"), loadAllCatalogs("zh-CN")]);
    sharedProcess[CATALOG_CACHE_KEY] = Object.freeze({
      "en-US": Object.freeze({ ...catalogs["en-US"] }),
      "zh-CN": Object.freeze({ ...catalogs["zh-CN"] }),
    });
  }

  // Cold pages load their code chunks on first open. Tests wait for the surface
  // to paint after that chunk evaluates, so the async query window covers the
  // first-open transform instead of failing on a loaded CI host.
  configure({ asyncUtilTimeout: 8000 });
}

// Tests must stub or spy on `fetch` (or the owning `api` method) instead of
// hitting real sockets or triggering fetchWithRetry backoff timers.
const unmockedFetchCalls: string[] = [];
const unmockedFetch: typeof fetch = (input) => {
  const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
  unmockedFetchCalls.push(url);
  const error = new Error(`Unmocked fetch(${url}) in test`);
  error.name = "AbortError";
  return Promise.reject(error);
};
globalThis.fetch = unmockedFetch;

// Fail any test that emits a Solid 2.0 warning or error diagnostic (such as
// STRICT_READ_UNTRACKED, UNCOMMITTED_INPUT_OVERWRITTEN, NO_OWNER_CLEANUP,
// REACTIVE_WRITE_IN_OWNED_SCOPE, or SYNC_NODE_RECEIVED_ASYNC). Subscribing to
// Solid's structured `OBSERVE.diagnostics` channel stays active across
// `vi.restoreAllMocks()` and per-test `vi.spyOn(console, ...)` overrides.
if (!OBSERVE) {
  throw new Error("Solid OBSERVE diagnostics are unavailable in the Vitest dev runtime.");
}
const solidDiagnostics: string[] = [];
OBSERVE.diagnostics.subscribe((event) => {
  if (event.severity === "info") return;
  const parts = [event.message];
  if (event.ownerPath?.length) parts.push(`in ${event.ownerPath.join(" > ")}`);
  if (event.loc) parts.push(`at ${event.loc}`);
  solidDiagnostics.push(parts.join("\n  "));
});

function assertClean(phase: string): void {
  const leaked = unmockedFetchCalls.splice(0);
  const diagnostics = solidDiagnostics.splice(0);
  const problems: string[] = [];
  if (leaked.length > 0) {
    problems.push(
      `Called unmocked fetch (${leaked.join(", ")}) ${phase}. Stub fetch or spy on the owning api method.`,
    );
  }
  if (diagnostics.length > 0) {
    problems.push(
      `Emitted ${diagnostics.length} Solid diagnostic(s) ${phase}:\n${diagnostics.join("\n\n")}`,
    );
  }
  if (problems.length > 0) {
    throw new Error(problems.join("\n\n"));
  }
}

function cleanupAndAssertClean(phase: string): void {
  let cleanupError: unknown;
  try {
    domCleanup?.();
  } catch (error) {
    cleanupError = error;
  }
  try {
    domStorageCleanup?.();
  } catch {
    // Cleanup must not mask the test's own outcome.
  }
  try {
    assertClean(phase);
  } catch (diagnosticError) {
    if (cleanupError !== undefined) {
      throw new AggregateError(
        [cleanupError, diagnosticError],
        `Test cleanup and diagnostic checks both failed ${phase}`,
      );
    }
    throw diagnosticError;
  }
  if (cleanupError !== undefined) {
    throw cleanupError;
  }
}

beforeEach(({ onTestFinished }) => {
  onTestFinished(() => {
    cleanupAndAssertClean("during test");
  });
  assertClean("before test");
});

afterAll(() => {
  cleanupAndAssertClean("after all tests");
});
