import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";
import type { PlanPeekSource } from "@/pages/chat";
import { createRunDetailsOverlay } from "./runDetailsOverlay";

afterEach(() => {
  history.replaceState({}, "");
  vi.restoreAllMocks();
});

function planSource(): PlanPeekSource {
  return {
    plan: () => [{ title: "Write the report", state: "doing" }],
    active: () => true,
    canStop: () => false,
    stop: () => {},
    stopping: () => false,
  };
}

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
  expect((history.state as { nehaDialog?: boolean }).nehaDialog).toBe(true);
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBe("run-1");
  flush(() => overlay.reset());
  expect(overlay.run()).toBeNull();
  expect((history.state as { nehaDialog?: boolean }).nehaDialog).toBeUndefined();
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBeUndefined();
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
  // One layer remains, so one Close leaves the reader entirely.
  flush(() => overlay.close());
  expect(overlay.run()).toBeNull();
  expect(overlay.focusAction()).toBeNull();
  dispose();
  first.remove();
  second.remove();
});

it("steps back from a child Run to the parent's Run and its action", () => {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.open("parent", trigger, "act-parent"));
  expect(overlay.hasParent()).toBe(false);
  flush(() => overlay.open("child", trigger));
  expect(overlay.run()).toBe("child");
  expect(overlay.focusAction()).toBeNull();
  expect(overlay.hasParent()).toBe(true);
  flush(() => overlay.back());
  expect(overlay.run()).toBe("parent");
  expect(overlay.focusAction()).toBe("act-parent");
  expect(overlay.hasParent()).toBe(false);
  // Back at the root is a no-op; Close dismisses the whole card.
  flush(() => overlay.back());
  expect(overlay.run()).toBe("parent");
  flush(() => overlay.close());
  expect(overlay.run()).toBeNull();
  expect(overlay.focusAction()).toBeNull();
  dispose();
  trigger.remove();
});

it("remembers the parent's scroll position when a child opens and restores it on Back", () => {
  const trigger = document.createElement("button");
  const body = document.createElement("div");
  body.className = "run-details__body";
  document.body.append(trigger, body);
  body.scrollTop = 180;
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.open("parent", trigger));
  flush(() => overlay.open("child", trigger));
  expect(overlay.restoreScroll()).toBeNull();
  flush(() => overlay.back());
  expect(overlay.run()).toBe("parent");
  expect(overlay.restoreScroll()).toBe(180);
  dispose();
  trigger.remove();
  body.remove();
});

it("closes the whole card from a child Run on a phone with one history step", async () => {
  history.replaceState({}, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.open("parent", trigger));
  flush(() => overlay.open("child", trigger));
  expect(overlay.hasParent()).toBe(true);
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBe("child");
  const popped = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  flush(() => overlay.close());
  await popped;
  expect(overlay.run()).toBeNull();
  expect(overlay.hasParent()).toBe(false);
  expect(overlay.focusAction()).toBeNull();
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBeUndefined();
  expect((history.state as { nehaDialog?: boolean }).nehaDialog).toBeUndefined();
  dispose();
  trigger.remove();
});

it("clears the dialog marker from the Chat entry on desktop Close and teardown", () => {
  history.replaceState({ chat: "c1" }, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let phone = true;
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => phone });
  });
  flush(() => overlay.open("run-1", trigger));
  expect(history.state).toMatchObject({
    chat: "c1",
    nehaDialog: true,
    nehaRunDetails: "run-1",
  });
  phone = false;
  flush(() => overlay.close());
  expect(overlay.run()).toBeNull();
  expect(history.state).toEqual({ chat: "c1" });

  phone = true;
  flush(() => overlay.open("run-2", trigger));
  expect(history.state).toMatchObject({
    chat: "c1",
    nehaDialog: true,
    nehaRunDetails: "run-2",
  });
  dispose();
  expect(history.state).toEqual({ chat: "c1" });
  trigger.remove();
});

it("keeps another dialog's markers and its dialog flag when clearing Run details", () => {
  history.replaceState({ chat: "c1" }, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.open("run-1", trigger));
  history.replaceState(
    {
      ...(history.state as Record<string, unknown>),
      nehaBoardInbox: true,
      nehaBoardInboxSession: "other",
    },
    "",
  );
  dispose();
  expect(history.state).toEqual({
    chat: "c1",
    nehaDialog: true,
    nehaBoardInbox: true,
    nehaBoardInboxSession: "other",
  });
  trigger.remove();
});

it("takes a phone history step when a card opened wide becomes narrow", () => {
  history.replaceState({ chat: "c1" }, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  const [phone, setPhone] = createSignal(false);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: phone });
  });
  flush(() => overlay.open("run-1", trigger));
  expect(history.state).toEqual({ chat: "c1" });
  flush(() => setPhone(true));
  expect(history.state).toMatchObject({
    chat: "c1",
    nehaDialog: true,
    nehaRunDetails: "run-1",
  });
  dispose();
  expect(history.state).toEqual({ chat: "c1" });
  trigger.remove();
});

it("dismisses the whole stack, including a child Run, from Close", () => {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  trigger.focus();
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.open("parent", trigger, "act-parent"));
  flush(() => overlay.open("child", trigger));
  expect(overlay.hasParent()).toBe(true);
  flush(() => overlay.close());
  expect(overlay.run()).toBeNull();
  expect(overlay.focusAction()).toBeNull();
  expect(overlay.hasParent()).toBe(false);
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

it("opens a plan quick look, then the Run over it, and returns to the plan", () => {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  const source = planSource();
  flush(() => overlay.openPlan("run-1", trigger, source));
  expect(overlay.run()).toBe("run-1");
  expect(overlay.view()).toBe("plan");
  expect(overlay.plan()).toBe(source);
  expect(overlay.hasParent()).toBe(false);

  flush(() => overlay.viewRunFromPlan(trigger));
  expect(overlay.view()).toBe("run");
  expect(overlay.plan()).toBeNull();
  expect(overlay.hasParent()).toBe(true);

  flush(() => overlay.back());
  expect(overlay.view()).toBe("plan");
  expect(overlay.plan()).toBe(source);
  expect(overlay.hasParent()).toBe(false);

  flush(() => overlay.close());
  expect(overlay.run()).toBeNull();
  expect(overlay.plan()).toBeNull();
  dispose();
  trigger.remove();
});

it("reveals the live plan when the phone's system Back leaves the Run trace", async () => {
  history.replaceState({}, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  const source = planSource();
  flush(() => overlay.openPlan("run-1", trigger, source));
  expect(overlay.view()).toBe("plan");
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBe("run-1");
  flush(() => overlay.viewRunFromPlan(trigger));
  expect(overlay.view()).toBe("run");
  expect(overlay.hasParent()).toBe(true);

  const back = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await back;
  expect(overlay.view()).toBe("plan");
  expect(overlay.plan()).toBe(source);
  expect(overlay.run()).toBe("run-1");
  expect(overlay.hasParent()).toBe(false);
  expect((history.state as { nehaRunDetails?: string }).nehaRunDetails).toBe("run-1");

  const closed = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await closed;
  expect(overlay.run()).toBeNull();
  expect(overlay.plan()).toBeNull();
  dispose();
  trigger.remove();
});

it("opens a Forward history entry as the Run card, never as a stale plan", async () => {
  history.replaceState({}, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.openPlan("run-1", trigger, planSource()));
  expect(overlay.view()).toBe("plan");
  const back = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  flush(() => overlay.close());
  await back;
  expect(overlay.run()).toBeNull();

  const forward = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.forward();
  await forward;
  expect(overlay.run()).toBe("run-1");
  expect(overlay.view()).toBe("run");
  expect(overlay.plan()).toBeNull();
  dispose();
  trigger.remove();
});

it("opens a direct inspection with one phone history step and replaces its target in place", async () => {
  history.replaceState({}, "");
  const first = document.createElement("button");
  const second = document.createElement("button");
  document.body.append(first, second);
  const push = vi.spyOn(history, "pushState");
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.openInspect("run-1", { kind: "usage" }, first));
  expect(overlay.run()).toBe("run-1");
  expect(overlay.view()).toBe("inspect");
  expect(overlay.inspect()).toEqual({ kind: "usage" });
  expect(overlay.hasParent()).toBe(false);
  expect(push).toHaveBeenCalledTimes(1);
  expect(history.state).toMatchObject({
    nehaDialog: true,
    nehaRunDetails: "run-1",
  });

  flush(() => overlay.openInspect("run-1", { kind: "action", action: "a1" }, second));
  expect(overlay.run()).toBe("run-1");
  expect(overlay.view()).toBe("inspect");
  expect(overlay.inspect()).toEqual({ kind: "action", action: "a1" });
  expect(overlay.trigger()).toBe(second);
  expect(push).toHaveBeenCalledTimes(1);

  const popped = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  flush(() => overlay.close());
  await popped;
  await Promise.resolve();
  expect(overlay.run()).toBeNull();
  expect(overlay.inspect()).toBeNull();
  expect(history.state).toEqual({});
  expect(document.activeElement).toBe(second);
  dispose();
  first.remove();
  second.remove();
});

it("opens the full Run reader over a direct inspection and returns to it on Back", () => {
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.openInspect("run-1", { kind: "action", action: "a1" }, trigger));
  expect(overlay.view()).toBe("inspect");
  flush(() => overlay.viewRunFromInspect(trigger));
  expect(overlay.view()).toBe("run");
  expect(overlay.inspect()).toBeNull();
  expect(overlay.hasParent()).toBe(true);
  flush(() => overlay.back());
  expect(overlay.view()).toBe("inspect");
  expect(overlay.inspect()).toEqual({ kind: "action", action: "a1" });
  expect(overlay.hasParent()).toBe(false);
  // Opening the Run reader directly from the same Run stacks over inspection.
  flush(() => overlay.open("run-1", trigger, "act-1"));
  expect(overlay.view()).toBe("run");
  expect(overlay.inspect()).toBeNull();
  expect(overlay.hasParent()).toBe(true);
  flush(() => overlay.back());
  expect(overlay.view()).toBe("inspect");
  dispose();
  trigger.remove();
});

it("restores focus to the run reply or chat stream when the frozen trigger is gone", async () => {
  const trigger = document.createElement("button");
  const reply = document.createElement("article");
  reply.dataset.runReply = "run-1";
  reply.tabIndex = -1;
  const stream = document.createElement("div");
  stream.className = "chat__stream";
  stream.tabIndex = -1;
  document.body.append(trigger, reply, stream);
  const replyFocus = vi.spyOn(reply, "focus");
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.openInspect("run-1", { kind: "usage" }, trigger));
  trigger.remove();
  flush(() => overlay.close());
  await Promise.resolve();
  expect(replyFocus).toHaveBeenCalledWith({ preventScroll: true });
  expect(document.activeElement).toBe(reply);
  dispose();

  // Without a reply anchor, the chat stream keeps focus out of body.
  const secondTrigger = document.createElement("button");
  document.body.append(secondTrigger);
  let second!: ReturnType<typeof createRunDetailsOverlay>;
  let disposeSecond!: () => void;
  createRoot((stop) => {
    disposeSecond = stop;
    second = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => second.openInspect("run-2", { kind: "usage" }, secondTrigger));
  secondTrigger.remove();
  reply.remove();
  flush(() => second.close());
  await Promise.resolve();
  expect(document.activeElement).toBe(stream);
  disposeSecond();
  stream.remove();
});

it("deduplicates the same inspection target and only updates its trigger", () => {
  history.replaceState({}, "");
  const first = document.createElement("button");
  const second = document.createElement("button");
  document.body.append(first, second);
  const push = vi.spyOn(history, "pushState");
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.openInspect("run-1", { kind: "action", action: "a1" }, first));
  const target = overlay.inspect();
  const pushed = push.mock.calls.length;
  flush(() => overlay.openInspect("run-1", { kind: "action", action: "a1" }, second));
  expect(overlay.inspect()).toBe(target);
  expect(overlay.trigger()).toBe(second);
  expect(push.mock.calls.length).toBe(pushed);
  dispose();
  first.remove();
  second.remove();
});

it("replaces a single desktop inspection layer when opening another Run or Plan", async () => {
  const first = document.createElement("button");
  const second = document.createElement("button");
  const third = document.createElement("button");
  document.body.append(first, second, third);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => false });
  });
  flush(() => overlay.openInspect("run-1", { kind: "usage" }, first));
  flush(() => overlay.openInspect("run-2", { kind: "usage" }, second));
  expect(overlay.run()).toBe("run-2");
  expect(overlay.view()).toBe("inspect");
  expect(overlay.hasParent()).toBe(false);
  expect(overlay.trigger()).toBe(second);
  flush(() => overlay.close());
  await Promise.resolve();
  expect(document.activeElement).toBe(second);

  flush(() => overlay.openInspect("run-1", { kind: "usage" }, first));
  flush(() => overlay.openPlan("run-3", third, planSource()));
  expect(overlay.run()).toBe("run-3");
  expect(overlay.view()).toBe("plan");
  expect(overlay.hasParent()).toBe(false);
  expect(overlay.trigger()).toBe(third);

  flush(() => overlay.close());
  flush(() => overlay.openInspect("run-1", { kind: "usage" }, first));
  flush(() => overlay.open("run-2", second));
  expect(overlay.run()).toBe("run-2");
  expect(overlay.view()).toBe("run");
  expect(overlay.hasParent()).toBe(false);
  expect(overlay.trigger()).toBe(second);
  dispose();
  first.remove();
  second.remove();
  third.remove();
});

it("lets a phone direct inspection consume system Back before closing", async () => {
  history.replaceState({}, "");
  const trigger = document.createElement("button");
  document.body.append(trigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.openInspect("run-1", { kind: "usage" }, trigger));
  let calls = 0;
  overlay.stepBackRef(() => {
    calls += 1;
    return false;
  });
  const firstBack = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await firstBack;
  await Promise.resolve();
  expect(calls).toBe(1);
  expect(overlay.run()).toBe("run-1");
  expect(overlay.view()).toBe("inspect");
  expect(history.state).toMatchObject({ nehaRunDetails: "run-1" });

  overlay.stepBackRef(() => {
    calls += 1;
    return true;
  });
  const secondBack = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await secondBack;
  await Promise.resolve();
  expect(calls).toBe(2);
  expect(overlay.run()).toBeNull();
  expect(history.state).toEqual({});
  dispose();
  trigger.remove();
});

it("returns from a mobile full Run reader to its direct inspection on system Back", async () => {
  history.replaceState({}, "");
  const trigger = document.createElement("button");
  const fullTrigger = document.createElement("button");
  document.body.append(trigger, fullTrigger);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.openInspect("run-1", { kind: "action", action: "a1" }, trigger));
  flush(() => overlay.viewRunFromInspect(fullTrigger));
  expect(overlay.view()).toBe("run");
  expect(overlay.hasParent()).toBe(true);
  const back = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await back;
  await Promise.resolve();
  expect(overlay.view()).toBe("inspect");
  expect(overlay.inspect()).toEqual({ kind: "action", action: "a1" });
  expect(overlay.hasParent()).toBe(false);
  expect(history.state).toMatchObject({ nehaRunDetails: "run-1" });
  dispose();
  trigger.remove();
  fullTrigger.remove();
});

it("drops an inspection layer when popstate restores its Run as a plain Run", () => {
  history.replaceState({}, "");
  const trigger = document.createElement("button");
  const second = document.createElement("button");
  document.body.append(trigger, second);
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let dispose!: () => void;
  createRoot((stop) => {
    dispose = stop;
    overlay = createRunDetailsOverlay({ isMobile: () => true });
  });
  flush(() => overlay.openInspect("run-1", { kind: "action", action: "a1" }, trigger));
  const inspectState = history.state;
  flush(() => overlay.open("run-2", second));
  history.replaceState(inspectState, "");
  window.dispatchEvent(new PopStateEvent("popstate"));
  flush();
  expect(overlay.run()).toBe("run-1");
  expect(overlay.inspect()).toBeNull();
  expect(overlay.view()).toBe("run");
  expect(overlay.hasParent()).toBe(false);
  flush(() => overlay.open("run-1", trigger, "a1"));
  expect(overlay.hasParent()).toBe(false);
  dispose();
  trigger.remove();
  second.remove();
});
