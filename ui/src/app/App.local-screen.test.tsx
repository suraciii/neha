// A Local Computer is not mirrored back to the desktop that hosts it. Another
// browser may watch its owner's screen read-only through the same viewer the
// Hosted screen uses, and I'm done ends that connection.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ScreenCallbacks, ScreenOptions } from "@/pages/chat/model/screen";
import { emitComputerChanged, space } from "@/test/fakeSpace";
import {
  desktop,
  element,
  mobile,
  openChat,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const opened = vi.hoisted(() => ({
  screens: [] as { close: ReturnType<typeof vi.fn> }[],
  callbacks: [] as ScreenCallbacks[],
  options: [] as ScreenOptions[],
}));

vi.mock("@/pages/chat/model/screen", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/pages/chat/model/screen")>()),
  openScreen: (
    _target: HTMLElement,
    _bot: string,
    callbacks: ScreenCallbacks,
    options: ScreenOptions,
  ) => {
    const screen = { close: vi.fn() };
    opened.screens.push(screen);
    opened.callbacks.push(callbacks);
    opened.options.push(options);
    return screen;
  },
}));

useView();

function desktopBridge(localComputerId: string | null) {
  const bridge = {
    openSpaces: vi.fn(),
    getSpaceLabel: vi.fn().mockResolvedValue("This computer"),
    localComputerId: vi.fn().mockResolvedValue(localComputerId),
    hostedRoot: vi.fn().mockResolvedValue(null),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    onSpaceAttention: vi.fn(() => () => {}),
  };
  (window as Window).nehaDesktop = bridge;
  return bridge;
}

function legacyDesktopBridge() {
  (window as Window).nehaDesktop = {
    openSpaces: vi.fn(),
    getSpaceLabel: vi.fn().mockResolvedValue("Legacy Space"),
    hostedRoot: vi.fn().mockResolvedValue("https://example.com"),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    onSpaceAttention: vi.fn(() => () => {}),
  };
}

beforeEach(() => {
  opened.screens.length = 0;
  opened.callbacks.length = 0;
  opened.options.length = 0;
});

afterEach(() => {
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
});

describe("Local Computer screen viewing", () => {
  it("keeps this machine's card status-only and never opens a viewer", async () => {
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    space.computer.screen_viewers = 2;
    const bridge = desktopBridge(space.computer.id);
    desktop();
    const view = await openChat();

    await waitFor(() =>
      expect(element(view, ".computer__screen").textContent).toContain(
        "This computer's screen stays on this device.",
      ),
    );
    expect(element(view, ".computer__viewers").textContent).toBe("Being watched by 2 people");
    expect(bridge.localComputerId).toHaveBeenCalledWith(space.computer.id);
    expect(view.container.querySelector(".computer__watch")).toBeNull();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(view.container.querySelector(".screen")).toBeNull();
    expect(opened.screens).toHaveLength(0);

    space.computer.screen_viewers = 0;
    emitComputerChanged(space.computer.id);
    await waitFor(() => expect(view.container.querySelector(".computer__viewers")).toBeNull());
    mobile();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(opened.screens).toHaveLength(0);
  });

  it("opens a remote Local screen read-only and closes it with I'm done", async () => {
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    desktopBridge(null);
    desktop();
    const view = await openChat();

    fireEvent.click(element(view, ".computer__watch"));
    await waitFor(() => expect(opened.screens).toHaveLength(1));
    expect(opened.options[0]?.readOnly).toBe(true);
    flush(() => opened.callbacks[0]?.onState("live", null));
    expect(element(view, ".screen__control").textContent).toBe("Read-only");
    expect(view.container.textContent).not.toContain("Take control");

    fireEvent.click(element(view, ".screen__action"));
    await waitFor(() => expect(view.container.querySelector(".screen")).toBeNull());
    expect(opened.screens[0]?.close).toHaveBeenCalledTimes(1);
  });

  it.each([320, 390])(
    "opens read-only Watch from the %ipx Chat header and closes it",
    async (width) => {
      space.computer.screen = true;
      space.computer.supports_local_viewing = true;
      desktopBridge(null);
      setViewWidth(width);
      const view = renderApp();
      await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
      fireEvent.click(rosterRow(view, "Scout"));
      await waitFor(() => expect(view.container.querySelector(".chat__screen")).toBeTruthy());

      const watch = element(view, ".chat__screen");
      expect(watch.textContent).toContain("Watch");
      expect(watch.getAttribute("aria-label")).toBe("Watch Scout's screen read-only");
      expect(view.container.querySelector(".computer")).toBeNull();
      fireEvent.click(watch);
      await waitFor(() => expect(opened.screens).toHaveLength(1));
      expect(opened.options[0]?.readOnly).toBe(true);
      flush(() => opened.callbacks[0]?.onState("live", null));
      expect(element(view, ".screen__control").textContent).toBe("Read-only");
      expect(view.container.textContent).not.toContain("Take control");

      fireEvent.click(element(view, ".screen__action"));
      await waitFor(() => expect(view.container.querySelector(".screen")).toBeNull());
      expect(opened.screens[0]?.close).toHaveBeenCalledTimes(1);
    },
  );

  it("does not offer Watch while the shell's local identity is unknown", async () => {
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    const bridge = desktopBridge(null);
    bridge.localComputerId.mockRejectedValue(new Error("the shell did not answer"));
    desktop();
    const view = await openChat();
    await waitFor(() => expect(bridge.localComputerId).toHaveBeenCalled());
    expect(view.container.querySelector(".computer__watch")).toBeNull();
    expect(opened.screens).toHaveLength(0);
  });

  it("treats an older Electron bridge without localComputerId as unknown", async () => {
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    legacyDesktopBridge();
    desktop();
    const view = await openChat();
    expect(view.container.querySelector(".computer__watch")).toBeNull();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(view.container.querySelector(".screen")).toBeNull();
    expect(opened.screens).toHaveLength(0);
  });

  it("offers no Watch when the daemon does not support Local viewing", async () => {
    space.computer.screen = true;
    space.computer.supports_local_viewing = false;
    desktopBridge(null);
    desktop();
    const view = await openChat();
    expect(element(view, ".computer__note").textContent).toContain(
      "Read-only viewing is not available yet.",
    );
    expect(view.container.querySelector(".computer__watch")).toBeNull();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(opened.screens).toHaveLength(0);
  });

  it("keeps a CLI-paired Computer in Electron's remote Space on the status card", async () => {
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    const bridge = desktopBridge(space.computer.id);
    bridge.hostedRoot.mockResolvedValue("https://example.com");
    desktop();
    const websocket = vi.spyOn(globalThis, "WebSocket");
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, ".computer__screen").textContent).toContain(
        "This computer's screen stays on this device.",
      ),
    );
    expect(bridge.localComputerId).toHaveBeenCalledWith(space.computer.id);
    expect(view.container.querySelector(".computer__watch")).toBeNull();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(view.container.querySelector(".screen")).toBeNull();
    expect(opened.screens).toHaveLength(0);
    expect(websocket).not.toHaveBeenCalled();
  });
});
