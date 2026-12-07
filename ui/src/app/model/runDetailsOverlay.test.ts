import { createRoot, flush } from "solid-js";
import { afterEach, expect, it } from "vitest";
import { createRunDetailsOverlay } from "./runDetailsOverlay";

afterEach(() => {
  history.replaceState({}, "");
});

it("a session reset drops the open Run and its history marker", () => {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.open("run-1", trigger));
  expect(overlay.run()).toBe("run-1");
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBe("run-1");
  flush(() => overlay.reset());
  // The old entry keeps its marker, but its session stamp no longer matches.
  expect(overlay.run()).toBeNull();
  dispose();
  trigger.remove();
});

it("a reset keeps an older history entry from reopening the previous session", async () => {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.open("run-1", trigger));
  const back = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await back;
  flush(() => overlay.reset());
  const forward = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.forward();
  await forward;
  // The old entry keeps its marker, but its session stamp no longer matches.
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBe("run-1");
  expect(overlay.run()).toBeNull();
  dispose();
  trigger.remove();
});
