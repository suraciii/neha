// Which pane owns the phone's Screen step. A Chat that is leaving keeps its
// pane mounted for a bounded handoff, and only the Chat on screen may render
// the room or write the history step.
import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Account, Bot, Computer, ComputerCapability } from "@/shared/api";
import { modalStackDepth } from "@/shared/lib/interaction";
import type { ScreenState } from "../../model/screen";
import { preloadScreenPanelWhenIdle } from "../preloadScreenPanel";
import type { ScreenPanelProps } from "../ScreenPanel";
import ChatScreen from "./ChatScreen";

const loadScreenPanel = vi.hoisted(() => vi.fn());

// The idle warm-up downloads the Screen panel's chunk; the test checks that the
// Chat asks for it when this client may open a screen, and leaves the download
// to the browser. An open Screen's wait reads a chunk promise the tests settle.
vi.mock("../preloadScreenPanel", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../preloadScreenPanel")>()),
  preloadScreenPanelWhenIdle: vi.fn(),
  loadScreenPanel,
}));

const account = { id: "u1" } as Account;
const computer = { kind: "hosted", screen: true, online: true } as unknown as Computer;
const bot = { id: "b1", name: "Karl" } as unknown as Bot;

function StubPanel(props: ScreenPanelProps) {
  return (
    <section
      class="screen screen--stub"
      aria-label="stub screen"
      data-stub-bot={props.bot}
      data-stub-account={props.accountId}
      data-stub-status={props.status}
      data-stub-capability={String(props.computerCapability?.hosted_computers === true)}
      data-stub-state-change={String(props.onStateChange !== undefined)}
    />
  );
}

function pendingPanel() {
  let resolve!: (module: { default: typeof StubPanel }) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<{ default: typeof StubPanel }>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function screen(retiring: boolean) {
  return (
    <ChatScreen
      account={account}
      computer={computer}
      localComputerId={null}
      screenOpen
      bot={bot}
      status="idle"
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

function reactiveScreen(
  open: () => boolean,
  toggle: () => void,
  shownBot: () => Bot = () => bot,
  onPhaseChange?: (state: ScreenState) => void,
) {
  return (
    <ChatScreen
      account={account}
      computer={computer}
      localComputerId={null}
      screenOpen={open()}
      bot={shownBot()}
      status="idle"
      onScreenPhaseChange={onPhaseChange}
      onScreenToggle={toggle}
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
      status="idle"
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

beforeEach(() => {
  loadScreenPanel.mockReset();
  loadScreenPanel.mockResolvedValue({ default: StubPanel });
});

afterEach(async () => {
  cleanup();
  // jsdom dispatches a queued popstate a couple of macrotask turns after
  // history.back(). Drain it before resetting the address bar so a prior
  // test's traversal never reaches the next test.
  for (let turn = 0; turn < 3; turn += 1) {
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
  history.replaceState(null, "");
});

describe("a phone pane's Screen step", () => {
  it("registers the phone loading fallback as a modal layer and releases it", async () => {
    const chunk = pendingPanel();
    loadScreenPanel.mockReturnValue(chunk.promise);
    const view = render(() => screen(false));
    flush();
    expect(view.getByRole("dialog", { name: "The Bot's screen" })).toBeTruthy();
    expect(modalStackDepth()).toBe(1);
    history.replaceState(null, "");
    view.unmount();
    flush();
    expect(modalStackDepth()).toBe(0);
    history.replaceState(null, "");
  });

  it("keeps the desktop loading fallback non-modal", () => {
    const chunk = pendingPanel();
    loadScreenPanel.mockReturnValue(chunk.promise);
    const view = render(() =>
      reactiveScreen(
        () => true,
        () => {},
      ),
    );
    flush();
    expect(view.getByLabelText("The Bot's screen")).toBeTruthy();
    expect(modalStackDepth()).toBe(0);
    view.unmount();
  });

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

describe("an open Screen's chunk wait", () => {
  const starting = ".screen__message[role='status']";
  const failed = ".screen__message[role='alert']";
  const retry = ".screen__retry";

  function opened() {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const chunk = pendingPanel();
    loadScreenPanel.mockReturnValue(chunk.promise);
    const [open, setOpen] = createSignal(true);
    const view = render(() => reactiveScreen(open, () => setOpen((isOpen) => !isOpen)));
    flush();
    return { chunk, setOpen, view };
  }

  it("turns a chunk that misses fifteen seconds into a retryable failure", async () => {
    const { view } = opened();
    try {
      await vi.advanceTimersByTimeAsync(14_999);
      flush();
      expect(view.container.querySelector(starting)).toBeTruthy();
      expect(view.container.querySelector(failed)).toBeNull();

      await vi.advanceTimersByTimeAsync(1);
      flush();
      expect(view.container.querySelector(failed)).toBeTruthy();
      expect(view.container.querySelector(retry)?.getAttribute("href")).toBe("/");
      expect(view.container.querySelector(".screen__note")?.textContent).toContain(
        "The screen could not be shown.",
      );
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("clears the wait when the Screen closes before the timeout", async () => {
    const { chunk, setOpen, view } = opened();
    try {
      await vi.advanceTimersByTimeAsync(14_999);
      flush();
      expect(view.container.querySelector(starting)).toBeTruthy();

      setOpen(false);
      flush();
      expect(view.container.querySelector(".screen")).toBeNull();
      expect(vi.getTimerCount()).toBe(0);

      await vi.advanceTimersByTimeAsync(1);
      flush();
      expect(view.container.querySelector(failed)).toBeNull();

      // A chunk that settles after the Screen closed mounts nothing.
      chunk.resolve({ default: StubPanel });
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(view.container.querySelector(".screen")).toBeNull();
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("starts a fresh wait when the Screen reopens while the chunk is still loading", async () => {
    const { setOpen, view } = opened();
    try {
      await vi.advanceTimersByTimeAsync(10_000);
      flush();

      setOpen(false);
      flush();
      setOpen(true);
      flush();
      expect(view.container.querySelector(starting)).toBeTruthy();

      // Five more seconds would have been the first open's deadline.
      await vi.advanceTimersByTimeAsync(5_000);
      flush();
      expect(view.container.querySelector(failed)).toBeNull();

      await vi.advanceTimersByTimeAsync(9_999);
      flush();
      expect(view.container.querySelector(starting)).toBeTruthy();

      await vi.advanceTimersByTimeAsync(1);
      flush();
      expect(view.container.querySelector(failed)).toBeTruthy();
      expect(view.container.querySelector(retry)?.getAttribute("href")).toBe("/");
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("restarts the wait when the Chat switches Bot", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const chunk = pendingPanel();
    loadScreenPanel.mockReturnValue(chunk.promise);
    const [shownBot, setShownBot] = createSignal(bot);
    const view = render(() =>
      reactiveScreen(
        () => true,
        () => {},
        shownBot,
      ),
    );
    try {
      flush();
      await vi.advanceTimersByTimeAsync(10_000);
      flush();

      setShownBot({ ...bot, id: "b2", name: "Nova" } as Bot);
      flush();
      expect(view.container.querySelector(starting)).toBeTruthy();

      // Five more seconds would have been the first Bot's deadline.
      await vi.advanceTimersByTimeAsync(5_000);
      flush();
      expect(view.container.querySelector(failed)).toBeNull();

      await vi.advanceTimersByTimeAsync(9_999);
      flush();
      expect(view.container.querySelector(starting)).toBeTruthy();

      await vi.advanceTimersByTimeAsync(1);
      flush();
      expect(view.container.querySelector(failed)).toBeTruthy();
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("mounts the Screen on reopen when a timed-out chunk finally arrives", async () => {
    const { chunk, setOpen, view } = opened();
    try {
      await vi.advanceTimersByTimeAsync(15_000);
      flush();
      expect(view.container.querySelector(failed)).toBeTruthy();

      setOpen(false);
      flush();
      expect(view.container.querySelector(".screen")).toBeNull();

      chunk.resolve({ default: StubPanel });
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(view.container.querySelector(".screen")).toBeNull();

      setOpen(true);
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(view.container.querySelector(".screen--stub")?.getAttribute("data-stub-bot")).toBe(
        bot.id,
      );
      expect(view.container.querySelector(failed)).toBeNull();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("stops waiting for a chunk that fails to load", async () => {
    const { chunk, view } = opened();
    try {
      chunk.reject(new Error("the screen chunk failed"));
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(view.container.querySelector(failed)).toBeTruthy();
      expect(view.container.querySelector(retry)?.getAttribute("href")).toBe("/");
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("clears the wait when the Chat unmounts before the timeout", async () => {
    const { chunk, view } = opened();
    try {
      await vi.advanceTimersByTimeAsync(14_999);
      expect(vi.getTimerCount()).toBe(1);

      view.unmount();
      expect(vi.getTimerCount()).toBe(0);

      // A chunk that arrives after the Chat is gone changes nothing.
      chunk.resolve({ default: StubPanel });
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("reports starting while the chunk loads and failed when it times out", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const chunk = pendingPanel();
    loadScreenPanel.mockReturnValue(chunk.promise);
    const [open, setOpen] = createSignal(true);
    const phases: ScreenState[] = [];
    const view = render(() =>
      reactiveScreen(
        open,
        () => setOpen((isOpen) => !isOpen),
        () => bot,
        (phase) => phases.push(phase),
      ),
    );
    try {
      flush();
      expect(phases).toEqual(["starting"]);
      await vi.advanceTimersByTimeAsync(15_000);
      flush();
      expect(phases).toEqual(["starting", "failed"]);
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });
});

describe("the Screen panel's Chat inputs", () => {
  it("forwards the account, Chat status, Computer capability, and phase callback", async () => {
    const capability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 5,
      space_used: 0,
      always_on: false,
      compute_supported: true,
      compute_rate_micro_usd_per_hour: 0,
      compute_paused: false,
    } satisfies ComputerCapability;
    const onPhase = vi.fn();
    const view = render(() => (
      <ChatScreen
        account={account}
        computer={computer}
        localComputerId={null}
        screenOpen
        bot={bot}
        status="waiting"
        computerCapability={capability}
        onScreenPhaseChange={onPhase}
        onScreenToggle={() => {}}
        claim={false}
        onClaimed={() => {}}
        mobile={false}
        conversationId="h1"
        retiring={false}
        activity={null}
        files={{}}
      />
    ));
    const stub = await waitFor(() => view.getByLabelText("stub screen"));
    expect(stub?.getAttribute("data-stub-account")).toBe("u1");
    expect(stub?.getAttribute("data-stub-status")).toBe("waiting");
    expect(stub?.getAttribute("data-stub-capability")).toBe("true");
    expect(stub?.getAttribute("data-stub-state-change")).toBe("true");
  });
});
