import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import type { Computer, FileSummary, RunActivity } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, modalStackDepth } from "@/shared/lib/interaction";
import ScreenPanel from "./ScreenPanel";
import {
  ariaButton,
  button,
  capabilities,
  chatFile,
  current,
  inputOptions,
  live,
  opened,
  pointerEvent,
  processCommands,
  processSession,
  ringPosition,
  screenActivity,
  sizeViewport,
  stubMatchMedia,
  touchControlled,
  useScreenPanelHooks,
  vaultEntry,
  workbenchLabels,
  workbenchTab,
} from "./ScreenPanel.testkit";

vi.mock("../model/screen", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../model/screen")>();
  const { mockOpenScreen } = await import("./ScreenPanel.testkit");
  return { ...actual, openScreen: mockOpenScreen };
});

vi.mock("../model/input", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../model/input")>();
  const { createMockAttachInput } = await import("./ScreenPanel.testkit");
  return { ...actual, attachInput: createMockAttachInput(actual.attachInput) };
});

useScreenPanelHooks();

describe("the phone's touch modes and overlays", () => {
  it("switches direct touch and trackpad, clearing the old mode's cursor", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    expect(view.container.querySelector(".screen__mode")?.getAttribute("aria-label")).toBe(
      "Touch mode",
    );
    expect(ariaButton(view, "Direct touch").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Trackpad").getAttribute("aria-pressed")).toBe("false");
    expect(view.container.querySelector(".screen__edge-scroll")).not.toBeNull();

    // Direct touch's scroll switch is a toggle and changes what the adapter
    // reads.
    expect(ariaButton(view, "Scroll mode").getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(ariaButton(view, "Scroll mode"));
    flush();
    expect(ariaButton(view, "Scroll mode").getAttribute("aria-pressed")).toBe("true");
    expect(inputOptions().scrollMode?.()).toBe(true);
    expect(inputOptions().touchMode?.()).toBe("direct");

    sizeViewport(view, 390, 640);
    flush();
    flush(() => inputOptions().onCursor?.({ x: 100, y: 50 }));
    // Direct touch has no virtual cursor.
    expect(view.container.querySelector(".screen__cursor")).toBeNull();

    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
    expect(inputOptions().touchMode?.()).toBe("trackpad");
    expect(ariaButton(view, "Trackpad").getAttribute("aria-pressed")).toBe("true");
    // Trackpad ends the direct-only scroll mode and edge strip.
    expect(inputOptions().scrollMode?.()).toBe(false);
    expect(view.container.querySelector(".screen__scroll")).toBeNull();
    expect(view.container.querySelector(".screen__edge-scroll")).toBeNull();
    // The mode switch asks the adapter for its centre cursor; the panel's own
    // overlay cleanup must not wipe it after the flush.
    expect(view.container.querySelector(".screen__cursor")).not.toBeNull();

    flush(() => inputOptions().onCursor?.({ x: 100, y: 50 }));
    const cursor = view.container.querySelector<SVGElement>(".screen__cursor");
    if (!cursor) throw new Error("no virtual cursor");
    const points = [...(cursor.style.transform ?? "").matchAll(/(-?[\d.]+)px/g)].map((match) =>
      Number(match[1]),
    );
    // 1280x800 fits into 390x640 at 0.3046875; display point (100, 50) maps
    // through the current transform.
    expect(points[0]).toBeCloseTo(100 * (390 / 1280), 2);
    expect(points[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 50 * (390 / 1280), 2);

    // Going back to direct touch clears the cursor and restores the strip.
    fireEvent.click(ariaButton(view, "Direct touch"));
    flush();
    expect(view.container.querySelector(".screen__cursor")).toBeNull();
    expect(view.container.querySelector(".screen__edge-scroll")).not.toBeNull();
  });

  it("renders click ripples and the long-press ring, then clears them", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      touchControlled(view);
      sizeViewport(view, 390, 640);
      flush();

      flush(() => inputOptions().onRipple?.({ kind: "left", x: 100, y: 50 }));
      const ripple = view.container.querySelector<HTMLElement>(".screen__ripple");
      expect(ripple).not.toBeNull();
      const placed = [...(ripple?.style.transform ?? "").matchAll(/(-?[\d.]+)px/g)].map((match) =>
        Number(match[1]),
      );
      expect(placed[0]).toBeCloseTo(100 * (390 / 1280), 2);
      expect(placed[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 50 * (390 / 1280), 2);
      const firstRing = view.container.querySelector(".screen__ripple-ring");
      expect(firstRing).not.toBeNull();
      // A second click inside 600ms replaces the ring node so the animation
      // replays instead of sitting finished.
      flush(() => inputOptions().onRipple?.({ kind: "left", x: 100, y: 50 }));
      const secondRing = view.container.querySelector(".screen__ripple-ring");
      expect(secondRing).not.toBeNull();
      expect(secondRing).not.toBe(firstRing);
      vi.advanceTimersByTime(600);
      flush();
      expect(view.container.querySelector(".screen__ripple")).toBeNull();

      flush(() => inputOptions().onLongPress?.({ progress: 0.5, x: 200, y: 100 }));
      expect(view.container.querySelector(".screen__longpress")).not.toBeNull();
      const bar = view.container.querySelector(".screen__longpress-bar");
      expect(Number(bar?.getAttribute("stroke-dashoffset"))).toBeCloseTo(Math.PI * 16, 1);
      flush(() => inputOptions().onLongPress?.(null));
      expect(view.container.querySelector(".screen__longpress")).toBeNull();

      // Losing control drops whatever touch overlay was still on the picture.
      flush(() => inputOptions().onRipple?.({ kind: "right", x: 200, y: 100 }));
      flush(() => inputOptions().onLongPress?.({ progress: 0.25, x: 200, y: 100 }));
      expect(view.container.querySelector(".screen__ripple")).not.toBeNull();
      flush(() => current().callbacks.onControl(false));
      expect(view.container.querySelector(".screen__ripple")).toBeNull();
      expect(view.container.querySelector(".screen__longpress")).toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("turns a vertical drag on the right-edge strip into wheel turns", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    expect(strip.tagName).toBe("BUTTON");
    expect(strip.getAttribute("aria-label")).toBe("Scroll the screen");
    current().screen.send.mockClear();

    const drag = (type: string, y: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "touch",
        pointerId: 7,
        clientX: 380,
        clientY: y,
      })) {
        Object.defineProperty(event, name, { value });
      }
      strip.dispatchEvent(event);
      flush();
    };
    drag("pointerdown", 100);
    drag("pointermove", 60);
    drag("pointermove", 20);
    drag("pointerup", 20);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "wheel", delta: 1 },
      { kind: "wheel", delta: 1 },
    ]);

    current().screen.send.mockClear();
    fireEvent.keyDown(strip, { key: "ArrowDown" });
    expect(current().screen.send).toHaveBeenCalledWith({ kind: "wheel", delta: 1 });
  });

  it("forgets an edge drag interrupted by a mode switch", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const drag = (strip: HTMLElement, type: string, y: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "touch",
        pointerId: 7,
        clientX: 380,
        clientY: y,
      })) {
        Object.defineProperty(event, name, { value });
      }
      strip.dispatchEvent(event);
      flush();
    };
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    drag(strip, "pointerdown", 100);
    drag(strip, "pointermove", 60);
    current().screen.send.mockClear();
    // Hiding the strip mid-drag does not leave the old pointer armed.
    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
    fireEvent.click(ariaButton(view, "Direct touch"));
    flush();
    const restored = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!restored) throw new Error("no restored edge scroll strip");
    drag(restored, "pointerdown", 100);
    drag(restored, "pointermove", 60);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "wheel", delta: 1 },
    ]);
  });
});

describe("the landscape phone's floating chrome", () => {
  it("starts collapsed in landscape, toggles to the pills, and follows the media query", () => {
    let landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      // A room opened directly in landscape starts with the picture alone.
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      const handle = button(view, "screen__handle");
      expect(handle.getAttribute("aria-label")).toBe("Show controls");
      expect(handle.getAttribute("aria-expanded")).toBe("false");

      fireEvent.click(handle);
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__chrome-toggle")).not.toBeNull();

      fireEvent.click(button(view, "screen__chrome-toggle"));
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();

      // Turning back to portrait drops the floating chrome and its toggle.
      landscape = false;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen__chrome-toggle")).toBeNull();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__handle")).toBeNull();

      // Rotating into landscape again collapses the pills once more.
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      view.unmount();
    } finally {
      media.restore();
    }
  });

  it("opens with the chrome expanded when an error is already showing in landscape", () => {
    let landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();

      // An error reopens the pills; rotating out and back keeps them open while
      // the error is still showing.
      flush(() => current().callbacks.onError("the screen did not start"));
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      landscape = false;
      media.fire();
      flush();
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
        "The screen could not be shown.",
      );
      view.unmount();
    } finally {
      media.restore();
    }
  });

  it("focuses the edge handle when a full-screen surface opens collapsed in landscape", async () => {
    let landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      await waitFor(() => expect(document.activeElement).toBe(button(view, "screen__handle")));
      view.unmount();

      // Expanding the card while the landscape chrome is collapsed focuses the
      // handle too, because the head (and its close control) is hidden.
      landscape = false;
      const card = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      const root = card.container.querySelector(".screen");
      if (!root) throw new Error("no screen panel");
      pointerEvent(root, "pointerdown", "mouse");
      landscape = true;
      media.fire();
      flush();
      expect(card.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      fireEvent.click(ariaButton(card, "Full screen"));
      flush();
      expect(card.container.querySelector(".screen--expanded")).not.toBeNull();
      await waitFor(() => expect(document.activeElement).toBe(button(card, "screen__handle")));
      card.unmount();
    } finally {
      media.restore();
    }
  });

  it("returns a stray focus to the edge handle while the landscape chrome is collapsed", async () => {
    const landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      const handle = button(view, "screen__handle");
      await waitFor(() => expect(document.activeElement).toBe(handle));
      const outside = document.createElement("button");
      document.body.append(outside);
      try {
        outside.focus();
        expect(document.activeElement).toBe(handle);
      } finally {
        outside.remove();
      }
      view.unmount();
    } finally {
      media.restore();
    }
  });

  it("keeps the landscape toolbar open while the workbench is showing", () => {
    let landscape = false;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => (
        <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt") }} />
      ));
      live();
      fireEvent.click(button(view, "screen__workbench-toggle"));
      flush();
      expect(view.container.querySelector(".screen__workbench")).not.toBeNull();
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__workbench-toggle")).not.toBeNull();
      view.unmount();
    } finally {
      media.restore();
    }
  });
});

describe("the watched screen's Bot intent", () => {
  it("names the running action and clears it when control starts or the action ends", () => {
    vi.useFakeTimers();
    try {
      const [activities, setActivities] = createSignal<RunActivity[]>([]);
      const view = render(() => (
        <ScreenPanel
          bot="b1"
          onClose={() => {}}
          computer={{ id: "p1" } as Computer}
          activities={activities()}
        />
      ));
      live();
      sizeViewport(view, 390, 640);
      flush();
      expect(view.container.querySelector(".screen__intent")).toBeNull();

      flush(() =>
        setActivities([
          screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: "p1" }),
        ]),
      );
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
      expect(view.container.querySelector(".screen__intent-ring")).not.toBeNull();
      const placed = ringPosition(view);
      expect(placed[0]).toBeCloseTo(100 * (390 / 1280), 2);
      expect(placed[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 50 * (390 / 1280), 2);

      // The ring clears on its own timer while the caption stays for the
      // still-running action.
      vi.advanceTimersByTime(600);
      flush();
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");

      // The Space's word that the action ended removes the caption at once.
      flush(() =>
        setActivities([
          screenActivity(
            { kind: "click", point: { x: 100, y: 50 } },
            { computer: "p1", status: "succeeded" },
          ),
        ]),
      );
      expect(view.container.querySelector(".screen__intent")).toBeNull();

      // Another kind reads its own line; taking the screen hides both signs.
      flush(() => setActivities([screenActivity({ kind: "secret" }, { computer: "p1" })]));
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe(
        "Typing a saved secret…",
      );
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      flush(() => current().callbacks.onControl(true));
      expect(view.container.querySelector(".screen__intent")).toBeNull();
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores another Computer, keeps a read-only watch's intent, and falls back to the followed activity", () => {
    const computer = { id: "p1" } as Computer;
    const [activities, setActivities] = createSignal<RunActivity[]>([]);
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} computer={computer} activities={activities()} />
    ));
    live();
    flush(() => setActivities([screenActivity({ kind: "type" }, { computer: "p2" })]));
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
    flush(() => setActivities([screenActivity({ kind: "type" }, { computer: "p1" })]));
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Typing…");
    view.unmount();

    // A Chat that hands only the followed Activity still names its action.
    const single = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={computer}
        activity={screenActivity({ kind: "scroll" }, { computer: "p1" })}
      />
    ));
    live();
    expect(single.container.querySelector(".screen__intent")?.textContent).toBe("Scrolling…");
    single.unmount();

    // A read-only Local watch still shows what the Bot is doing on that screen.
    const locked = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        readOnly
        computer={computer}
        activity={screenActivity({ kind: "move" }, { computer: "p1" })}
      />
    ));
    live();
    expect(locked.container.querySelector(".screen__intent")?.textContent).toBe(
      "Moving the pointer…",
    );
    locked.unmount();
  });

  it("matches a Home Computer action to the shown Bot and keeps other Bots out", () => {
    const [activities, setActivities] = createSignal<RunActivity[]>([]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        activities={activities()}
      />
    ));
    live();
    sizeViewport(view, 390, 640);
    flush();
    // The backend records Home Computer actions with computer: null. Only the
    // shown Bot's Home action belongs here; another Bot in a Group shares no
    // gesture on this screen.
    flush(() =>
      setActivities([
        screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: null, bot: "b2" }),
      ]),
    );
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();

    flush(() =>
      setActivities([
        screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: null, bot: "b1" }),
      ]),
    );
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
    expect(view.container.querySelector(".screen__intent-ring")).not.toBeNull();

    // A read-only Local watch of the same Bot still shows its Home gesture.
    const locked = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        readOnly
        computer={{ id: "p1" } as Computer}
        activity={screenActivity(
          { kind: "click", point: { x: 100, y: 50 } },
          { computer: null, bot: "b1" },
        )}
      />
    ));
    live();
    expect(locked.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
    expect(locked.container.querySelector(".screen__intent-ring")).not.toBeNull();
  });

  it("replays the Bot ring animation for consecutive actions with a fresh node", () => {
    vi.useFakeTimers();
    try {
      const [activities, setActivities] = createSignal<RunActivity[]>([]);
      const view = render(() => (
        <ScreenPanel
          bot="b1"
          onClose={() => {}}
          computer={{ id: "p1" } as Computer}
          activities={activities()}
        />
      ));
      live();
      sizeViewport(view, 390, 640);
      flush();
      flush(() =>
        setActivities([
          screenActivity(
            { kind: "click", point: { x: 100, y: 50 } },
            { computer: "p1", action: "a1" },
          ),
        ]),
      );
      const first = view.container.querySelector(".screen__intent-ring");
      expect(first).not.toBeNull();
      flush(() =>
        setActivities([
          screenActivity(
            { kind: "click", point: { x: 100, y: 50 } },
            { computer: "p1", action: "a2" },
          ),
        ]),
      );
      const second = view.container.querySelector(".screen__intent-ring");
      expect(second).not.toBeNull();
      // A new DOM node restarts the CSS animation within the 600ms window.
      expect(second).not.toBe(first);
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("scales a picture point to a larger display and clears the ring on a view change", () => {
    vi.useFakeTimers();
    try {
      opened.display = { width: 1920, height: 1080 };
      const [activities, setActivities] = createSignal<RunActivity[]>([]);
      const view = render(() => (
        <ScreenPanel
          bot="b1"
          onClose={() => {}}
          computer={{ id: "p1" } as Computer}
          activities={activities()}
        />
      ));
      live();
      sizeViewport(view, 390, 640);
      flush();
      flush(() =>
        setActivities([
          screenActivity({ kind: "click", point: { x: 640, y: 360 } }, { computer: "p1" }),
        ]),
      );
      // The Bot's 1920x1080 display gave it a 1280x720 picture, so picture
      // point (640, 360) is the display's centre (960, 540).
      const placed = ringPosition(view);
      expect(placed[0]).toBeCloseTo(960 * (390 / 1920), 2);
      expect(placed[1]).toBeCloseTo((640 - 1080 * (390 / 1920)) / 2 + 540 * (390 / 1920), 2);
      expect(view.container.querySelector(".screen__ripple")).toBeNull();

      // Zooming the picture changes its view, so the transient ring clears
      // while the caption for the running action stays.
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
      view.unmount();
      vi.advanceTimersByTime(600);
      flush();
    } finally {
      vi.useRealTimers();
    }
  });

  it("clamps a point outside the display to its last pixel", () => {
    const [activity, setActivity] = createSignal<RunActivity | null>(null);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        activity={activity()}
      />
    ));
    live();
    sizeViewport(view, 390, 640);
    flush();
    flush(() =>
      setActivity(
        screenActivity({ kind: "move", point: { x: 5000, y: 5000 } }, { computer: "p1" }),
      ),
    );
    const placed = ringPosition(view);
    expect(placed[0]).toBeCloseTo(1279 * (390 / 1280), 2);
    expect(placed[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 799 * (390 / 1280), 2);
  });

  it("words a saved-secret fill without echoing any saved value", () => {
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        vaultEntries={[vaultEntry()]}
        activity={screenActivity({ kind: "secret" }, { computer: "p1" })}
      />
    ));
    live();
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe(
      "Typing a saved secret…",
    );
    expect(view.container.textContent).not.toContain("hunter2-secret");
    expect(view.container.textContent).not.toContain("corp-login");
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();

    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe(
      "正在输入已保存的密钥…",
    );
  });

  it("hides the intent once its Run failed or was stopped", () => {
    const [activities, setActivities] = createSignal<RunActivity[]>([]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        activities={activities()}
      />
    ));
    live();
    const running = screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: "p1" });
    flush(() => setActivities([running]));
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");

    // A failed Run can end without settling its last Action; its row still
    // says running, but the Activity is over and the ring must go.
    flush(() => setActivities([{ ...running, error: "the Provider failed" }]));
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
    flush(() => setActivities([{ ...running, error: null, stopped: true }]));
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
  });
});

// The Screen's Computer workbench: processes and the Chat's files over a live
// watched picture, returning to the picture on control, Escape, or a lost tab.
describe("the screen's Computer workbench", () => {
  it("hides a dead entry when there is nothing to show and shows it while watching", () => {
    const empty = render(() => <ScreenPanel bot="b1" onClose={() => {}} files={{}} />);
    live();
    expect(empty.container.querySelector(".screen__workbench-toggle")).toBeNull();
    empty.unmount();

    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt") }} />
    ));
    expect(view.container.querySelector(".screen__workbench-toggle")).toBeNull();
    live();
    const toggle = button(view, "screen__workbench-toggle");
    expect(toggle.getAttribute("aria-label")).toBe("Processes and files");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.textContent?.trim()).toBe("");

    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__workbench-toggle")).toBeNull();
    flush(() => current().callbacks.onControl(false));
    expect(view.container.querySelector(".screen__workbench-toggle")).not.toBeNull();
  });

  it("opens Files over the picture, hides the chrome and blurs the bridge, and returns with Screen", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt", 512) }} />
    ));
    live();
    const blur = vi.spyOn(HTMLElement.prototype, "blur");
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    const workbench = view.container.querySelector(".screen__workbench");
    expect(workbench).not.toBeNull();
    expect(workbench?.parentElement?.classList.contains("screen__viewport")).toBe(true);
    expect(view.container.querySelector("canvas")).not.toBeNull();
    expect(view.container.querySelector(".screen__chrome")).toBeNull();
    expect(view.container.querySelector(".screen__foot")).toBeNull();
    expect(blur).toHaveBeenCalled();
    expect(workbenchLabels(view)).toEqual(["Screen", "Chat files"]);
    expect(view.container.querySelector(".computer-files .file-card__name")?.textContent).toBe(
      "notes.txt",
    );
    expect(button(view, "screen__workbench-toggle").getAttribute("aria-label")).toBe(
      "Back to screen",
    );
    expect(button(view, "screen__workbench-toggle").getAttribute("aria-expanded")).toBe("true");

    fireEvent.click(workbenchTab(view, "Screen"));
    flush();
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    expect(view.container.querySelector(".screen__chrome")).not.toBeNull();
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
  });

  it("switches between Processes and Files while the picture stays connected", async () => {
    const { commands, command } = processCommands([processSession()]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        commands={commands}
        files={{ f1: chatFile("f1", "notes.txt") }}
      />
    ));
    live();
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("background_process_list", { computer: "p1" }),
    );
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    await waitFor(() =>
      expect(workbenchLabels(view)).toEqual(["Screen", "Processes", "Chat files"]),
    );
    expect(view.container.querySelector(".screen__workbench")).not.toBeNull();

    fireEvent.click(workbenchTab(view, "Processes"));
    flush();
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Dev server",
    );
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Background processes",
    );
    fireEvent.click(workbenchTab(view, "Chat files"));
    flush();
    expect(view.container.querySelector(".computer-files .file-card__name")?.textContent).toBe(
      "notes.txt",
    );
    expect(opened.screens).toHaveLength(1);
    expect(current().screen.close).not.toHaveBeenCalled();
    expect(view.container.querySelector("canvas")).not.toBeNull();
  });

  it("offers Processes only when a Computer reports them and no dead Files tab", async () => {
    const { commands } = processCommands([processSession()]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        commands={commands}
      />
    ));
    live();
    await waitFor(() =>
      expect(view.container.querySelector(".screen__workbench-toggle")).not.toBeNull(),
    );
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    expect(workbenchLabels(view)).toEqual(["Screen", "Processes"]);
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Dev server",
    );
    expect(view.container.querySelector(".computer-files")).toBeNull();
  });

  it("returns to Screen on Escape before the room closes", () => {
    const onClose = vi.fn();
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={onClose}
        immersive
        files={{ f1: chatFile("f1", "notes.txt") }}
      />
    ));
    live();
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    expect(view.container.querySelector(".screen__workbench")).not.toBeNull();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    expect(closeShortcutLayer()).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("returns to the picture and hides the entry when the User takes the screen", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt") }} />
    ));
    live();
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    expect(view.container.querySelector(".screen__workbench")).not.toBeNull();

    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    expect(view.container.querySelector(".screen__workbench-toggle")).toBeNull();
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
    expect(view.container.querySelector(".screen__action")?.textContent).toBe("I'm done");
  });

  it("keeps the workbench entry compact across phone and desktop widths", () => {
    const previous = window.innerWidth;
    try {
      for (const width of [320, 390, 1440]) {
        Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
        const view = render(() => (
          <ScreenPanel
            bot="b1"
            onClose={() => {}}
            immersive
            files={{ f1: chatFile("f1", "notes.txt") }}
          />
        ));
        live();
        const toggle = button(view, "screen__workbench-toggle");
        expect(toggle.textContent?.trim()).toBe("");
        // The icon-only workbench toggle keeps its full accessible name and icon.
        expect(toggle.getAttribute("aria-label")).toBe("Processes and files");
        expect(toggle.querySelector(".icon")).not.toBeNull();
        expect(
          view.container.querySelector(".screen__head .screen__workbench-toggle"),
        ).not.toBeNull();
        fireEvent.click(toggle);
        flush();
        expect(
          view.container.querySelector(".screen__viewport > .screen__workbench"),
        ).not.toBeNull();
        expect(workbenchLabels(view)).toEqual(["Screen", "Chat files"]);
        expect(view.container.querySelector(".screen__workbench-body")).not.toBeNull();
        view.unmount();
      }
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: previous });
    }
  });
});

// The hidden field keeps the browser focus while the reader holds the screen;
// the canvas is only a picture and never takes focus away from typing.

describe("the screen workbench discoverability", () => {
  it("shows its label, the running process count, and the open state", async () => {
    const { commands } = processCommands([processSession()]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        commands={commands}
        files={{ f1: chatFile("f1", "notes.txt") }}
      />
    ));
    live();
    await waitFor(() =>
      expect(button(view, "screen__workbench-toggle").getAttribute("aria-label")).toBe(
        "Processes and files · 1 running",
      ),
    );
    const toggle = button(view, "screen__workbench-toggle");
    expect(toggle.querySelector(".screen__workbench-count")?.textContent).toBe("1");
    expect(toggle.textContent?.trim()).toBe("1");
    fireEvent.click(toggle);
    flush();
    expect(toggle.getAttribute("aria-label")).toBe("Back to screen");
    expect(toggle.textContent?.trim()).toBe("");
    expect(toggle.querySelector(".screen__workbench-count")).toBeNull();
  });

  it("restores focus to the trigger or canvas when its tab content disappears", async () => {
    const { commands } = processCommands([processSession()]);
    const [files, setFiles] = createSignal<Record<string, FileSummary>>({
      f1: chatFile("f1", "notes.txt"),
    });
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        commands={commands}
        files={files()}
      />
    ));
    live();
    await waitFor(() =>
      expect(button(view, "screen__workbench-toggle").getAttribute("aria-label")).toBe(
        "Processes and files · 1 running",
      ),
    );
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    fireEvent.click(workbenchTab(view, "Chat files"));
    flush();
    setFiles({});
    flush();
    await waitFor(() =>
      expect(document.activeElement).toBe(button(view, "screen__workbench-toggle")),
    );
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    view.unmount();

    // With no other tab left the trigger itself is gone; focus moves to the
    // watched canvas rather than document.body.
    const [onlyFiles, setOnlyFiles] = createSignal<Record<string, FileSummary>>({
      f1: chatFile("f1", "notes.txt"),
    });
    const second = render(() => <ScreenPanel bot="b1" onClose={() => {}} files={onlyFiles()} />);
    live();
    fireEvent.click(button(second, "screen__workbench-toggle"));
    flush();
    setOnlyFiles({});
    flush();
    await waitFor(() =>
      expect(document.activeElement).toBe(second.container.querySelector("canvas")),
    );
  });

  it("does not steal focus from the Chat composer when an inline workbench empties", async () => {
    const [files, setFiles] = createSignal<Record<string, FileSummary>>({
      f1: chatFile("f1", "notes.txt"),
    });
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} files={files()} />);
    live();
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    fireEvent.click(workbenchTab(view, "Chat files"));
    flush();
    const composer = document.createElement("textarea");
    document.body.append(composer);
    composer.focus();
    setFiles({});
    flush();
    await waitFor(() => {
      expect(view.container.querySelector(".screen__workbench")).toBeNull();
      expect(document.activeElement).toBe(composer);
    });
    composer.remove();
  });
});

// Layout, focus migration, and landscape chrome on the phone and desktop card.
describe("the screen's expanded and landscape surfaces", () => {
  it("registers only its covering modes in the shared modal stack", () => {
    const [immersive, setImmersive] = createSignal(false);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive={immersive()} />);
    live();
    expect(modalStackDepth()).toBe(0);

    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    expect(modalStackDepth()).toBe(1);

    fireEvent.click(ariaButton(view, "Exit full screen"));
    flush();
    expect(modalStackDepth()).toBe(0);

    setImmersive(true);
    flush();
    expect(modalStackDepth()).toBe(1);
    view.unmount();
    flush();
    expect(modalStackDepth()).toBe(0);
  });

  it("keeps the inline card full width with the real picture ratio", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const viewport = view.container.querySelector<HTMLElement>(".screen__viewport");
    expect(viewport?.style.maxWidth).toBe("");
    expect(viewport?.style.aspectRatio).toBe("1280 / 800");
  });

  it("keeps the read-only label in the phone room", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} readOnly immersive />);
    live();
    const control = view.container.querySelector(".screen__control");
    expect(control?.textContent).toBe("Read-only");
    expect(control?.classList.contains("screen__control--readonly")).toBe(true);
  });

  it("moves focus into the expanded card", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    expect(document.activeElement).toBe(button(view, "screen__close"));
    view.unmount();

    const controlled = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(controlled, "Full screen"));
    flush();
    expect(document.activeElement).toBe(controlled.container.querySelector(".screen__ime-bridge"));
  });

  it("does not reclaim typing focus when the card expands after an escape", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).toBe(bridge);
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);

    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    expect(view.container.querySelector(".screen--expanded")).not.toBeNull();
    expect(document.activeElement).toBe(close);
    expect(document.activeElement).not.toBe(bridge);
  });

  it("uses the surface's own control after a room becomes an expanded card", () => {
    const [immersive, setImmersive] = createSignal(true);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive={immersive()} />);
    live();
    const back = ariaButton(view, "Back to the Chat");
    expect(document.activeElement).toBe(back);
    const outside = document.createElement("button");
    document.body.append(outside);
    try {
      outside.focus();
      expect(document.activeElement).toBe(back);
    } finally {
      outside.remove();
    }

    setImmersive(false);
    flush();
    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);
    const other = document.createElement("button");
    document.body.append(other);
    try {
      other.focus();
      expect(document.activeElement).toBe(close);
    } finally {
      other.remove();
    }
    view.unmount();
  });

  it("never stacks the room and expanded surface modifiers", () => {
    const [immersive, setImmersive] = createSignal(false);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive={immersive()} />);
    live();
    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    expect(root.classList.contains("screen--expanded")).toBe(true);
    expect(root.classList.contains("screen--room")).toBe(false);
    setImmersive(true);
    flush();
    expect(root.classList.contains("screen--room")).toBe(true);
    expect(root.classList.contains("screen--expanded")).toBe(false);
    view.unmount();
  });

  it("clears the stage transition after the programmatic change settles", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      sizeViewport(view, 390, 640);
      flush();
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
      const stage = () =>
        view.container.querySelector<HTMLElement>(".screen__stage")?.classList ?? null;
      expect(stage()?.contains("screen__stage--animate")).toBe(true);
      vi.advanceTimersByTime(199);
      flush();
      expect(stage()?.contains("screen__stage--animate")).toBe(true);
      vi.advanceTimersByTime(1);
      flush();
      expect(stage()?.contains("screen__stage--animate")).toBe(false);
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("collapses the landscape chrome on rotation and reopens it for an error", () => {
    let landscape = false;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      expect(view.container.querySelector(".screen__chrome-toggle")).toBeNull();

      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      expect(button(view, "screen__handle")).toBeTruthy();

      // An error reopens the chrome and stays visible as its own alert.
      flush(() => current().callbacks.onError("the screen did not start"));
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
        "The screen could not be shown.",
      );

      // Rotating again while the error is showing keeps the chrome open.
      landscape = false;
      media.fire();
      flush();
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      view.unmount();
    } finally {
      media.restore();
    }
  });
});

// Direct-touch edge strip, soft-keyboard reveals, and the desktop Keys popover.
describe("the screen's touch edge and soft keyboard", () => {
  function edgeDrag(strip: HTMLElement, type: string, y: number, x = 380) {
    const event = new Event(type, { bubbles: true, cancelable: true });
    for (const [name, value] of Object.entries({
      pointerType: "touch",
      pointerId: 7,
      clientX: x,
      clientY: y,
    })) {
      Object.defineProperty(event, name, { value });
    }
    strip.dispatchEvent(event);
    flush();
  }

  it("forwards a tap on the right-edge strip as a remote left click", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    current().screen.send.mockClear();
    edgeDrag(strip, "pointerdown", 200);
    edgeDrag(strip, "pointerup", 200);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "pointer", x: 380, y: 200 },
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("skips an edge-strip tap that falls outside the picture", () => {
    opened.display = { width: 300, height: 200 };
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    current().screen.send.mockClear();
    // The strip sits at the right edge of the viewport; at this display size
    // a point beside the picture has no display coordinate and sends nothing.
    edgeDrag(strip, "pointerdown", 100, 380);
    edgeDrag(strip, "pointerup", 100, 380);
    expect(current().screen.send).not.toHaveBeenCalled();

    // A tap inside the picture still reaches the remote left click.
    edgeDrag(strip, "pointerdown", 100, 100);
    edgeDrag(strip, "pointerup", 100, 100);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "pointer", x: 100, y: 100 },
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("clears the edge-scroll remainder when the drag reverses", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    current().screen.send.mockClear();
    edgeDrag(strip, "pointerdown", 200);
    // Up 30px, then down twice by 20px. Without a direction reset the residual
    // +30 would cancel the first 20, leaving no wheel turn at all.
    edgeDrag(strip, "pointermove", 170);
    edgeDrag(strip, "pointermove", 190);
    edgeDrag(strip, "pointermove", 210);
    edgeDrag(strip, "pointerup", 210);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "wheel", delta: -1 },
    ]);
  });

  it("reveals the focused point in the 40% band and repeats as the frame shrinks", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    flush();
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    touchControlled(view);
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    Object.defineProperty(canvas, "getBoundingClientRect", {
      configurable: true,
      value: () => ({
        left: 0,
        top: 0,
        width: 1280,
        height: 800,
        right: 1280,
        bottom: 800,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    pointerEvent(canvas, "pointerdown", "touch", 640, 400);
    pointerEvent(canvas, "pointerup", "touch", 640, 400);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const placement = (transform: string) => {
      const x = Number(transform.match(/translate3d\(([-\d.]+)px/)?.[1] ?? 0);
      const y = Number(transform.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px/)?.[1] ?? 0);
      const scale = Number(transform.match(/scale\(([-\d.]+)\)/)?.[1] ?? 1);
      return { x, y, scale };
    };

    sizeViewport(view, 390, 300);
    flush();
    const first = placement(stage());
    // Display point (640, 400) lands two-fifths down the visible 300px room.
    expect(first.y + 400 * first.scale).toBeCloseTo(300 * 0.4, 0);

    // A further shrink that leaves the point outside the visible band reveals
    // it again at the new 40% line instead of keeping the old position.
    sizeViewport(view, 390, 100);
    flush();
    const second = placement(stage());
    expect(second.y + 400 * second.scale).toBeCloseTo(100 * 0.4, 0);
    expect(second.y).not.toBeCloseTo(first.y, 1);
  });

  it("uses the trackpad cursor as the point the keyboard must keep visible", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    flush();
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    touchControlled(view);
    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    Object.defineProperty(canvas, "getBoundingClientRect", {
      configurable: true,
      value: () => ({
        left: 0,
        top: 0,
        width: 1280,
        height: 800,
        right: 1280,
        bottom: 800,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    // A finger far from the cursor must not become the focus point.
    pointerEvent(canvas, "pointerdown", "touch", 20, 20);
    pointerEvent(canvas, "pointerup", "touch", 20, 20);
    flush(() => inputOptions().onCursor?.({ x: 640, y: 400 }));
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    sizeViewport(view, 390, 300);
    flush();
    const transform =
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const y = Number(transform.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px/)?.[1] ?? 0);
    const scale = Number(transform.match(/scale\(([-\d.]+)\)/)?.[1] ?? 1);
    expect(y + 400 * scale).toBeCloseTo(300 * 0.4, 0);
  });

  it("blurs the bridge when the visual viewport returns after a keyboard shrink", () => {
    const viewportTarget = new EventTarget() as EventTarget & { height: number };
    viewportTarget.height = 640;
    const previous = Object.getOwnPropertyDescriptor(window, "visualViewport");
    Object.defineProperty(window, "visualViewport", {
      configurable: true,
      value: viewportTarget,
    });
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
      // The room's frame sits between the head and the foot, so it is shorter
      // than the visual viewport by the chrome height; the keyboard baseline
      // must compare like with like.
      sizeViewport(view, 390, 520);
      flush();
      touchControlled(view);
      fireEvent.click(ariaButton(view, "Show keyboard"));
      flush();
      const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
      expect(document.activeElement).toBe(bridge);
      expect(view.container.querySelector(".screen__keys")).not.toBeNull();

      // The keyboard shrinks the visual viewport, then the system closes it
      // without blurring the field.
      viewportTarget.height = 480;
      viewportTarget.dispatchEvent(new Event("resize"));
      sizeViewport(view, 390, 360);
      flush();
      expect(view.container.querySelector(".screen__keys")).not.toBeNull();

      viewportTarget.height = 640;
      sizeViewport(view, 390, 520);
      viewportTarget.dispatchEvent(new Event("resize"));
      flush();
      expect(document.activeElement).not.toBe(bridge);
      expect(view.container.querySelector(".screen__keys")).toBeNull();
      view.unmount();
    } finally {
      if (previous) Object.defineProperty(window, "visualViewport", previous);
      else Reflect.deleteProperty(window, "visualViewport");
    }
  });

  it("keeps desktop Keys working without a text capability and traps Tab", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", false, false)));
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__paste")).toBeNull();
    fireEvent.click(button(view, "screen__keys-btn"));
    flush();
    const popover = view.baseElement.querySelector(".screen__keys-pop");
    expect(popover).not.toBeNull();
    expect(popover?.textContent).toContain("Esc");
    expect(popover?.textContent).toContain("Tab");
    expect(popover?.textContent).not.toContain("Paste to screen");
    const buttons = [...(popover?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
    const first = buttons[0];
    const last = buttons[buttons.length - 1];
    if (!first || !last) throw new Error("the Keys popover has no buttons");
    expect(document.activeElement).toBe(first);
    last.focus();
    fireEvent.keyDown(last, { key: "Tab" });
    flush();
    expect(document.activeElement).toBe(first);

    // An outside press closes it and swallows the completion click.
    const reachedBody = vi.fn();
    document.body.addEventListener("click", reachedBody);
    try {
      document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      expect(view.baseElement.querySelector(".screen__keys-pop")).toBeNull();
      document.body.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(reachedBody).not.toHaveBeenCalled();
    } finally {
      document.body.removeEventListener("click", reachedBody);
    }
  });

  it("starts the trackpad cursor at the visible viewport centre and draws its hotspot at the tip", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    flush();
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    const transform =
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const x = Number(transform.match(/translate3d\(([-\d.]+)px/)?.[1] ?? 0);
    const y = Number(transform.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px/)?.[1] ?? 0);
    const scale = Number(transform.match(/scale\(([-\d.]+)\)/)?.[1] ?? 1);
    const start = inputOptions().cursorStart?.();
    expect(start).not.toBeNull();
    expect(start?.x).toBeCloseTo((195 - x) / scale, 0);
    expect(start?.y).toBeCloseTo((320 - y) / scale, 0);

    touchControlled(view);
    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
    flush(() => inputOptions().onCursor?.({ x: 100, y: 50 }));
    const cursor = view.container.querySelector<SVGElement>(".screen__cursor");
    expect(cursor?.style.transform).toContain("translate(-5.3px, -3.5px)");
  });
});

describe("the screen's remaining f1 regressions", () => {
  it("names the takeover notice by input mode and keeps the Chinese wording", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
      "You have the screen",
    );
    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
      "正在控制屏幕",
    );
    fireEvent.click(ariaButton(view, "开始输入"));
    flush();
    expect(ariaButton(view, "右方向键")).toBeTruthy();
    expect(ariaButton(view, "Ctrl")).toBeTruthy();
    view.unmount();
  });

  it("leaves the rings alone when a clamped pan cannot move the picture", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      touchControlled(view);
      sizeViewport(view, 390, 640);
      flush();
      flush(() => inputOptions().onRipple?.({ kind: "left", x: 100, y: 50 }));
      expect(view.container.querySelector(".screen__ripple")).not.toBeNull();
      // Fitted: there is nowhere to pan, so the transform stays the same and
      // the transient ring must not be cleared as if the view had moved.
      flush(() => inputOptions().view?.panBy(20, 20));
      flush();
      expect(view.container.querySelector(".screen__ripple")).not.toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("passes zoom shortcuts to the picture view and restores Keys focus after outside press", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    sizeViewport(view, 390, 640);
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const before = stage();
    flush(() => inputOptions().view?.zoomStep?.(1));
    expect(stage()).not.toBe(before);
    const zoomed = stage();
    flush(() => inputOptions().view?.toggleFitHundred?.());
    expect(stage()).not.toBe(zoomed);

    fireEvent.click(button(view, "screen__keys-btn"));
    flush();
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
    flush();
    expect(view.baseElement.querySelector(".screen__keys-pop")).toBeNull();
    expect(document.activeElement).toBe(view.container.querySelector(".screen__ime-bridge"));
  });
});
