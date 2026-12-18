// The client's copy is split by surface and by language so each entry point
// downloads only what it renders. A test renders whatever surfaces the case
// needs, so it starts with both languages fully loaded and switches locale the
// same way a page does.
import { cleanup } from "@solidjs/testing-library";
import { afterEach } from "vitest";
import { loadAllCatalogs } from "@/shared/i18n";

await Promise.all([loadAllCatalogs("en-US"), loadAllCatalogs("zh-CN")]);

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

afterEach(() => {
  cleanup();
  const leaked = unmockedFetchCalls.splice(0);
  if (leaked.length > 0) {
    throw new Error(
      `Test called unmocked fetch (${leaked.join(", ")}). Stub fetch or spy on the owning api method.`,
    );
  }
});
