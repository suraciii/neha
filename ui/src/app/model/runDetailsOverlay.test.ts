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

it("reopening the open Run with a new action moves the reader without stacking a layer", () => {
  const first = document.createElement("button");
  const second = document.createElement("button");
  document.body.append(first, second);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.open("run-1", first, "act-1"));
  expect(overlay.run()).toBe("run-1");
  expect(overlay.focusAction()).toBe("act-1");
  flush(() => overlay.open("run-1", second, "act-2"));
  expect(overlay.run()).toBe("run-1");
  expect(overlay.focusAction()).toBe("act-2");
  // One layer remains, so one Back leaves the reader entirely.
  flush(() => overlay.close());
  expect(overlay.run()).toBeNull();
  expect(overlay.focusAction()).toBeNull();
  dispose();
  first.remove();
  second.remove();
});

it("returns from a child Run to the parent's Run and its action", () => {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.open("parent", trigger, "act-parent"));
  flush(() => overlay.open("child", trigger));
  expect(overlay.run()).toBe("child");
  expect(overlay.focusAction()).toBeNull();
  flush(() => overlay.close());
  expect(overlay.run()).toBe("parent");
  expect(overlay.focusAction()).toBe("act-parent");
  flush(() => overlay.close());
  expect(overlay.run()).toBeNull();
  expect(overlay.focusAction()).toBeNull();
  dispose();
  trigger.remove();
});

it("restores only the Run from history, without its action", async () => {
  history.replaceState({}, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.open("run-1", trigger, "act-1"));
  const back = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await back;
  expect(overlay.run()).toBeNull();
  expect(overlay.focusAction()).toBeNull();
  const forward = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.forward();
  await forward;
  expect(overlay.run()).toBe("run-1");
  // The history marker keeps only the Run, so Forward opens at the start.
  expect(overlay.focusAction()).toBeNull();
  dispose();
  trigger.remove();
});
