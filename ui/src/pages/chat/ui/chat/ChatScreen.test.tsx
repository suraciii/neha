// Which pane owns the phone's Screen step. A Chat that is leaving keeps its
// pane mounted for a bounded handoff, and only the Chat on screen may render
// the room or write the history step.
import { render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { Account, Bot, Computer } from "@/shared/api";
import { preloadScreenPanelWhenIdle } from "../preloadScreenPanel";
import ChatScreen from "./ChatScreen";

// The idle warm-up downloads the Screen panel's chunk; the test checks that the
// Chat asks for it when this client may open a screen, and leaves the download
// to the browser.
vi.mock("../preloadScreenPanel", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../preloadScreenPanel")>()),
  preloadScreenPanelWhenIdle: vi.fn(),
}));

const account = { id: "u1" } as Account;
const computer = { kind: "hosted", screen: true, online: true } as unknown as Computer;
const bot = { id: "b1", name: "Karl" } as unknown as Bot;

function screen(retiring: boolean) {
  return (
    <ChatScreen
      account={account}
      computer={computer}
      localComputerId={null}
      screenOpen
      bot={bot}
      onScreenToggle={() => {}}
      claim={false}
      onClaimed={() => {}}
      mobile
      conversationId="h1"
      retiring={retiring}
      activity={null}
      files={{}}
    />
  );
}

function chat(
  options: { computer?: Computer | null; localComputerId?: string | null; bot?: Bot | null } = {},
) {
  return (
    <ChatScreen
      account={account}
      computer={options.computer === undefined ? computer : options.computer}
      localComputerId={options.localComputerId ?? null}
      screenOpen={false}
      bot={options.bot === undefined ? bot : options.bot}
      onScreenToggle={() => {}}
      claim={false}
      onClaimed={() => {}}
      mobile={false}
      conversationId="h1"
      retiring={false}
      activity={null}
      files={{}}
    />
  );
}

describe("a phone pane's Screen step", () => {
  it("stays with the Chat on screen and leaves a retiring pane alone", () => {
    history.replaceState(null, "");
    const before = history.length;
    const retiring = render(() => screen(true));
    flush();
    expect(retiring.container.querySelector(".screen")).toBeNull();
    expect(history.length).toBe(before);
    retiring.unmount();

    const active = render(() => screen(false));
    flush();
    expect(active.container.querySelector(".screen")).not.toBeNull();
    expect(history.length).toBe(before + 1);
    active.unmount();
    history.replaceState(null, "");
  });
});

describe("a Chat's Screen preload", () => {
  beforeEach(() => {
    vi.mocked(preloadScreenPanelWhenIdle).mockClear();
  });

  it("warms the Screen panel's chunk once the Chat with a screen is open", () => {
    const view = render(() => chat());
    flush();
    expect(preloadScreenPanelWhenIdle).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("warms nothing for this device's own Local screen or a screen this client may not open", () => {
    const here = {
      id: "p1",
      owner: "u1",
      kind: "local",
      screen: true,
      online: true,
      supports_local_viewing: true,
    } as unknown as Computer;
    const localHere = render(() => chat({ computer: here, localComputerId: "p1" }));
    flush();
    expect(preloadScreenPanelWhenIdle).not.toHaveBeenCalled();
    localHere.unmount();

    // A Local screen this browser may not watch, and a Chat with no Bot, have
    // no viewer to open.
    const unavailable = render(() =>
      chat({ computer: { kind: "local", screen: true } as unknown as Computer }),
    );
    flush();
    expect(preloadScreenPanelWhenIdle).not.toHaveBeenCalled();
    unavailable.unmount();

    const noBot = render(() => chat({ bot: null }));
    flush();
    expect(preloadScreenPanelWhenIdle).not.toHaveBeenCalled();
    noBot.unmount();
  });
});
