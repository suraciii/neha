// The takeover Card: a Run that asks the User to take over its screen says why
// and offers the two answers. Taking control opens the screen and claims it;
// Not now lets the Run continue. The screen client is stood in.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ScreenCallbacks } from "@/pages/chat/model/screen";
import { emitComputerChanged, space } from "@/test/fakeSpace";
import { drain, element, openChat, record, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const screens = vi.hoisted(() => ({
  opened: [] as string[],
  claims: [] as string[],
  callbacks: [] as ScreenCallbacks[],
}));

vi.mock("@/pages/chat/model/screen", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/pages/chat/model/screen")>()),
  openScreen: (_target: HTMLElement, bot: string, callbacks: ScreenCallbacks) => {
    screens.opened.push(bot);
    screens.callbacks.push(callbacks);
    // A picture the fake Space serves at once, so a claim has a screen to
    // take and the panel reaches its live state.
    queueMicrotask(() => callbacks.onState("live", null));
    return {
      claim: () => screens.claims.push(bot),
      release: () => {},
      send: () => {},
      close: () => {},
    };
  },
}));

useView();

function desktopBridge(localComputerId: string | null) {
  (window as Window).nehaDesktop = {
    openSpaces: vi.fn(),
    getSpaceLabel: vi.fn().mockResolvedValue("This computer"),
    localComputerId: vi.fn().mockResolvedValue(localComputerId),
    hostedRoot: vi.fn().mockResolvedValue(null),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    onSpaceAttention: vi.fn(() => () => {}),
  };
}

afterEach(() => {
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
});

// A Chat whose newest request waits for the User's screen.
function waitingRun(
  reason: "control_request" | "control",
  text: string | null = null,
  computer = "p5",
) {
  space.bot.computer = computer;
  space.messages.push({
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "sign in",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: "r1",
    file: null,
  });
  space.statuses.h1 = "waiting";
  space.activeRuns.h1 = "r1";
  space.runs.r1 = { status: "waiting" };
  space.waiting.r1 = { reason, text, answer: null, request: "q1" };
}

function card(view: View): HTMLElement | null {
  return view.container.querySelector<HTMLElement>(".control-request");
}

function cardButtons(view: View): HTMLButtonElement[] {
  return [...(card(view)?.querySelectorAll<HTMLButtonElement>(".approval__actions button") ?? [])];
}

function press(view: View, label: string) {
  const button = cardButtons(view).find((candidate) => candidate.textContent === label);
  if (!button) throw new Error(`no ${label} button in the Card`);
  fireEvent.click(button);
}

describe("the takeover Card", () => {
  // The screen client is stood in for the whole file; a test that opens the
  // panel reads only the opens it caused.
  const onlyThisTest = () => {
    screens.opened.length = 0;
    screens.claims.length = 0;
    screens.callbacks.length = 0;
  };

  it("shows why the Bot asks and answers Not now", async () => {
    onlyThisTest();
    space.bot.picture = { engine: "grokbot", shape: "cloud", gaze: "left", colour: "green" };
    waitingRun("control_request", "Sign in to the bank, then tell me.");
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    expect(card(view)?.textContent).toContain("Scout");
    expect(card(view)?.textContent).toContain("asks you to take control");
    // The takeover Card draws the same avatar as the Chat header. The engine
    // is a lazy chunk, so wait for the shared picture to paint.
    await waitFor(() =>
      expect(
        card(view)?.querySelector("svg[data-grokbot-shape]")?.getAttribute("data-grokbot-shape"),
      ).toBe("cloud"),
    );
    expect(element(view, ".chat__head .bav svg").getAttribute("data-grokbot-shape")).toBe("cloud");
    expect(card(view)?.textContent).toContain("Sign in to the bank, then tell me.");
    expect(cardButtons(view).map((button) => button.textContent)).toEqual([
      "Take control",
      "Not now",
    ]);
    // The header names the wait where it names an Approval's.
    const jump = view.getByRole("button", { name: "Take control requested" });
    expect(jump.textContent).toContain("Take control requested");

    press(view, "Not now");
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r1", request: "q1", take_control: false }]),
    );
    // The Run continues without the User, so the Card goes with the wait.
    await waitFor(() => expect(card(view)).toBeNull());
  });

  it("takes control, opens the screen, and claims it", async () => {
    onlyThisTest();
    waitingRun("control_request", "Sign in to the bank, then tell me.");
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    press(view, "Take control");
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r1", request: "q1", take_control: true }]),
    );
    // The panel opens for the Bot's screen and claims its picture.
    await waitFor(() => expect(screens.opened).toEqual(["b1"]));
    await waitFor(() => expect(screens.claims).toEqual(["b1"]));
    expect(view.container.querySelector(".screen")).toBeTruthy();
  });

  it("resolves a same-machine Local request directly as handled even when remote control is enabled", async () => {
    onlyThisTest();
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    space.computer.supports_local_control = true;
    desktopBridge(space.computer.id);
    waitingRun("control_request", null, space.computer.id);
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    expect(card(view)?.textContent).toContain("Needs your help");
    expect(cardButtons(view).map((button) => button.textContent)).toEqual([
      "I've handled it, continue",
      "Not now",
    ]);

    press(view, "I've handled it, continue");
    await waitFor(() =>
      expect(space.takeovers).toEqual([
        { run: "r1", request: "q1", take_control: true, handled: true },
      ]),
    );
    await waitFor(() => expect(card(view)).toBeNull());
    expect(screens.opened).toEqual([]);
  });

  it("resumes a Local request as handled when the daemon has no screen control", async () => {
    onlyThisTest();
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    space.computer.supports_local_control = false;
    desktopBridge(null);
    waitingRun("control_request", null, space.computer.id);
    space.controlRequestReply = {
      status: "declined",
      run_status: "running",
      waiting: null,
    };
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    expect(card(view)?.textContent).toContain("Needs your help");
    expect(card(view)?.textContent).toContain("The Bot needs your help with this app.");
    expect(card(view)?.textContent).not.toContain("Use a remote client");
    expect(cardButtons(view).map((button) => button.textContent)).toEqual([
      "I've handled it, continue",
      "Not now",
    ]);

    press(view, "I've handled it, continue");
    await waitFor(() =>
      expect(space.takeovers).toEqual([
        { run: "r1", request: "q1", take_control: true, handled: true },
      ]),
    );
    await waitFor(() => expect(card(view)).toBeNull());
    expect(screens.opened).toEqual([]);
    expect(screens.claims).toEqual([]);
  });

  it("keeps Local takeover and ScreenPanel claim when a remote client can control", async () => {
    onlyThisTest();
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    space.computer.supports_local_control = true;
    desktopBridge(null);
    waitingRun("control_request", "Sign in to Notes, then tell me.", space.computer.id);
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    expect(card(view)?.textContent).toContain("asks you to take control");
    expect(card(view)?.textContent).not.toContain("Needs your help");
    press(view, "Take control");
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r1", request: "q1", take_control: true }]),
    );
    await waitFor(() => expect(screens.opened).toEqual(["b1"]));
    await waitFor(() => expect(screens.claims).toEqual(["b1"]));
  });

  it("does not withdraw another client's accepted request without a local intent", async () => {
    onlyThisTest();
    space.computer.screen = true;
    space.computer.supports_local_viewing = true;
    space.computer.supports_local_control = true;
    desktopBridge(space.computer.id);
    waitingRun("control_request", null, space.computer.id);
    space.waiting.r1 = {
      reason: "control_request",
      text: null,
      answer: "take_control",
      request: "q1",
    };
    const view = await openChat();
    await waitFor(() => expect(cardButtons(view)[0]?.disabled).toBe(true));
    await drain();

    // The shared answer belongs to the client that accepted it. This bystander
    // may decline explicitly, but its own read-only Screen does not cancel the
    // other client's acceptance.
    expect(space.takeovers).toEqual([]);
    expect(space.waiting.r1?.answer).toBe("take_control");
    expect(screens.opened).toEqual([]);
    expect(view.container.textContent).toContain("Use a remote client");

    press(view, "Not now");
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r1", request: "q1", take_control: false }]),
    );
    await waitFor(() => expect(card(view)).toBeNull());
  });

  it.each(["capability", "connection"])(
    "withdraws Take control when the Local %s is lost while pending",
    async (lost) => {
      onlyThisTest();
      space.computer.screen = true;
      space.computer.supports_local_viewing = true;
      space.computer.supports_local_control = true;
      desktopBridge(null);
      waitingRun("control_request", null, space.computer.id);
      let release = () => {};
      space.controlRequestDelay = () =>
        new Promise<void>((resolve) => {
          release = resolve;
        });
      const view = await openChat();
      await waitFor(() => expect(card(view)).toBeTruthy());
      await waitFor(() => expect(cardButtons(view)[0]?.disabled).toBe(false));

      press(view, "Take control");
      await waitFor(() =>
        expect(space.takeovers).toEqual([{ run: "r1", request: "q1", take_control: true }]),
      );
      expect(screens.opened).toEqual([]);

      if (lost === "capability") space.computer.supports_local_control = false;
      else space.computer.online = false;
      emitComputerChanged(space.computer.id);
      await waitFor(() => expect(cardButtons(view)[0]?.disabled).toBe(true));

      release();
      space.controlRequestDelay = null;
      await waitFor(() =>
        expect(space.takeovers).toEqual([
          { run: "r1", request: "q1", take_control: true },
          { run: "r1", request: "q1", take_control: false },
        ]),
      );
      await waitFor(() => expect(card(view)).toBeNull());
      expect(space.waiting.r1).toBeUndefined();
      expect(screens.opened).toEqual([]);
      expect(view.container.textContent).toContain("Use a remote client");
    },
  );

  it("names a screen another client holds instead of offering to take it", async () => {
    waitingRun("control");
    const view = await openChat();
    await waitFor(() => expect(element(view, ".composer__pending")).toBeTruthy());

    expect(card(view)).toBeNull();
    // A screen held by the User is a session state, not a pending request:
    // it has no header jump control; the composer states the pause.
    expect(view.queryByRole("button", { name: "Take control requested" })).toBeNull();
    // The composer stays live, and says the Bot is paused while the User has
    // the screen.
    expect(element(view, ".composer__pending").textContent).toContain(
      "paused while you use its screen",
    );
  });

  it("settles a wait the record has already resumed", async () => {
    // The screen was given back between the Bot's yield check and its wait:
    // the Space resumed the Run without another wait event, and the next word
    // about the Run is what settles the page's projection.
    space.bot.computer = "p5";
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "sign in",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r1",
      file: null,
    });
    space.runs.r1 = { status: "running" };
    const view = await openChat();

    record("neha.run.waiting", { run: "r1", reason: "control" });
    await waitFor(() => expect(element(view, ".composer__pending")).toBeTruthy());
    // A screen held by the User is a session state, not a pending request.
    expect(view.queryByRole("button", { name: "Take control requested" })).toBeNull();

    record("neha.action.started", { run: "r1", step: 1, action: "act1", tool: "shell" });
    await waitFor(() => expect(view.container.querySelector(".composer__pending")).toBeNull());
    expect(view.queryByRole("button", { name: "Take control requested" })).toBeNull();
  });

  it("follows the state a stale answer returns instead of the pressed button", async () => {
    onlyThisTest();
    // The User pressed Take control on a request that a delayed answer no
    // longer answers: the Space returns the request that waits now, and the
    // page shows that one rather than opening the screen.
    waitingRun("control_request", "Sign in to the bank, then tell me.");
    space.controlRequestReply = {
      status: "stale_request",
      run_status: "waiting",
      waiting: {
        reason: "control_request",
        text: "The bank still asks for the code.",
        answer: null,
        request: "q2",
      },
    };
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    press(view, "Take control");
    await waitFor(() => expect(space.takeovers.length).toBe(1));
    await drain();
    // The button pressed is not applied: the screen stays closed and the Card
    // shows the request the Space says waits now.
    expect(screens.opened).toEqual([]);
    expect(card(view)?.textContent).toContain("The bank still asks for the code.");
    // The next answer names the request that waits now.
    space.controlRequestReply = null;
    press(view, "Not now");
    await waitFor(() => expect(space.takeovers.length).toBe(2));
    expect(space.takeovers[1]).toEqual({ run: "r1", request: "q2", take_control: false });
    await waitFor(() => expect(card(view)).toBeNull());
  });

  it("keeps an accepted request on the Card until the screen is claimed", async () => {
    // Accepting records the answer and keeps the request apparent: the User
    // can still claim the screen, or withdraw the acceptance.
    waitingRun("control_request", "Sign in to the bank, then tell me.");
    space.waiting.r1 = {
      reason: "control_request",
      text: "Sign in to the bank, then tell me.",
      answer: "take_control",
      request: "q1",
    };
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    expect(card(view)?.textContent).toContain("You accepted");
    press(view, "Not now");
    await waitFor(() =>
      expect(space.takeovers).toEqual([{ run: "r1", request: "q1", take_control: false }]),
    );
    await waitFor(() => expect(card(view)).toBeNull());
  });

  it("clears the Card when the record says the wait resumed", async () => {
    waitingRun("control_request", "Sign in to the bank, then tell me.");
    const view = await openChat();
    await waitFor(() => expect(card(view)).toBeTruthy());

    record("neha.run.resumed", {
      run: "r1",
      reason: "control_request_declined",
      instruction: "The User cannot take over now; continue without them.",
    });
    await waitFor(() => expect(card(view)).toBeNull());
    expect(view.queryByRole("button", { name: "Take control requested" })).toBeNull();
  });

  it("follows a Run that stands aside and resumes it when the screen is given back", async () => {
    // The Run works at first: the wait arrives from the record.
    space.bot.computer = "p5";
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "sign in",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r1",
      file: null,
    });
    space.runs.r1 = { status: "running" };
    const view = await openChat();

    record("neha.run.waiting", { run: "r1", reason: "control" });
    await waitFor(() => expect(element(view, ".composer__pending")).toBeTruthy());
    expect(view.queryByRole("button", { name: "Take control requested" })).toBeNull();

    record(
      "neha.computer.control",
      { session: "s1", bot: "b1", controller: "u1", action: "released" },
      { kind: "user", id: "u1" },
    );
    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Take control requested" })).toBeNull(),
    );
  });
});
