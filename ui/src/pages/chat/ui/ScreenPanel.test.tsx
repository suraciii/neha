import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import type { Commands, Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import ScreenPanel from "./ScreenPanel";
import {
  ariaButton,
  button,
  capabilities,
  control,
  current,
  hostedCapability,
  hostedComputer,
  inputOptions,
  live,
  note,
  opened,
  processSession,
  restartCommands,
  restartPanel,
  sizeViewport,
  useScreenPanelHooks,
  vaultEntry,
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

describe("the screen panel's controls", () => {
  it("takes the screen, shows who holds it, and gives it back", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    expect(control(view).textContent).toBe("Take control");
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Watching");

    fireEvent.click(control(view));
    expect(current().screen.claim).toHaveBeenCalledTimes(1);

    // The Space states the result; the panel does not assume its request won.
    flush(() => current().callbacks.onControl(true));
    expect(control(view).textContent).toBe("I'm done");
    expect(view.container.querySelector(".screen__control")?.textContent).toBe(
      "You have the screen",
    );
    // The permanent hint is gone; the control pill's tooltip still says the
    // Bot is paused, and the takeover notice fades on its own.
    const controlPill = view.container.querySelector<HTMLElement>(".screen__control");
    expect(controlPill?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      if (!controlPill) throw new Error("no control pill");
      fireEvent.mouseEnter(controlPill);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toContain(
        "the Bot is paused",
      );
      fireEvent.mouseLeave(controlPill);
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
      "You have the screen · Ctrl+Alt+Esc to release focus",
    );

    fireEvent.click(control(view));
    flush();
    expect(current().screen.release).toHaveBeenCalledTimes(1);
    // The panel keeps the Space's confirmed control until the Space says the
    // release landed, and shows the release in progress.
    expect(control(view).textContent).toBe("Releasing…");
    expect(control(view).disabled).toBe(true);
    expect(view.container.querySelector(".screen__control")?.textContent).toBe(
      "You have the screen",
    );
    flush(() => current().callbacks.onControl(false));
    expect(control(view).textContent).toBe("Take control");
  });

  it("closes a read-only Local viewer with I'm done and offers no control", () => {
    const onClose = vi.fn();
    const view = render(() => <ScreenPanel bot="b1" onClose={onClose} readOnly />);
    live();
    expect(current().options.readOnly).toBe(true);
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Read-only");
    expect(view.container.textContent).not.toContain("Take control");
    expect(control(view).textContent).toBe("I'm done");
    fireEvent.click(control(view));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(current().screen.claim).not.toHaveBeenCalled();
    expect(current().screen.release).not.toHaveBeenCalled();
    expect(current().screen.send).not.toHaveBeenCalled();
  });

  it("reopens read-only when the Local control capability is withdrawn", () => {
    const [readOnly, setReadOnly] = createSignal(false);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} readOnly={readOnly()} />);
    live();
    flush(() => current().callbacks.onControl(true));
    const controlled = current().screen;

    setReadOnly(true);
    flush();
    expect(controlled.release).toHaveBeenCalledTimes(1);
    expect(controlled.close).toHaveBeenCalledTimes(1);
    expect(opened.screens).toHaveLength(2);
    expect(current().options.readOnly).toBe(true);
    live();
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Read-only");
    expect(view.container.textContent).not.toContain("Take control");
    expect(current().screen.claim).not.toHaveBeenCalled();
  });

  it("keeps the connection when a readOnly prop recomputes to the same value", () => {
    const [mode, setMode] = createSignal<"watch" | "control" | "read">("watch");
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} readOnly={mode() === "read"} />
    ));
    live();
    expect(opened.screens).toHaveLength(1);

    // The same readOnly answer must not reopen the screen when a related prop
    // recomputes.
    setMode("control");
    flush();
    expect(opened.screens).toHaveLength(1);
    expect(current().screen.close).not.toHaveBeenCalled();

    // A different access mode still replaces the connection.
    setMode("read");
    flush();
    expect(opened.screens).toHaveLength(2);
    expect(current().options.readOnly).toBe(true);
    view.unmount();
  });

  it("keeps the screen after a refused release and gives it back on a retry", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onControl(true));
    expect(control(view).textContent).toBe("I'm done");

    // The Space refuses the release: the panel stays in the confirming state,
    // shows the error, and offers the release again.
    fireEvent.click(control(view));
    flush();
    expect(current().screen.release).toHaveBeenCalledTimes(1);
    expect(control(view).textContent).toBe("Releasing…");
    flush(() => current().callbacks.onError("the screen could not be given back"));
    expect(control(view).textContent).toBe("I'm done");
    expect(control(view).disabled).toBe(false);
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "The screen could not be shown.",
    );
    expect(view.container.querySelector(".screen__control")?.textContent).toBe(
      "You have the screen",
    );

    // The retry succeeds, and only the Space's word clears the control.
    fireEvent.click(control(view));
    flush();
    expect(current().screen.release).toHaveBeenCalledTimes(2);
    expect(control(view).textContent).toBe("Releasing…");
    flush(() => current().callbacks.onControl(false));
    expect(control(view).textContent).toBe("Take control");
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Watching");
    expect(view.container.querySelector(".screen__note--error")).toBeNull();
  });

  it("shows a refused claim instead of claiming the screen", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    fireEvent.click(control(view));
    flush(() => current().callbacks.onError("another viewer is using this screen"));
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "The screen could not be shown.",
    );
    // The reader asks again; nothing retries in the background.
    expect(control(view).textContent).toBe("Take control");
    expect(control(view).disabled).toBe(false);
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
  });

  it("words a refused screen by its code and hides an unknown message", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    const note = () => view.container.querySelector(".screen__note")?.textContent ?? "";
    const cases = [
      ["no_screen", "This Computer has no screen."],
      ["offline", "The Computer is offline."],
      ["moved", "The Bot moved to another Computer. Open its screen from the Chat again."],
      ["not_taking_work", "The Computer is not taking new work. Try again in a moment."],
      ["taken", "Another viewer is using this screen."],
      ["not_started", "The screen could not start. Try again."],
      ["desktop_failed", "The screen could not start. Try again."],
      ["refused", "The screen could not start. Try again."],
      ["screen_disconnected", "The screen connection was interrupted. Try again."],
      ["unauthorized", "Your sign-in expired. Refresh the page and try again."],
      [
        "quota_exceeded",
        "The Hosted Computer stopped; files in its working directory are kept. After more quota is added, send a message to resume.",
      ],
      ["compute_paused", "Hosted Compute is paused. This Computer cannot wake until it resumes."],
      ["queue_exhausted", "Hosted Computers are busy and could not start right now."],
      [
        "image_pull_failed",
        "The Computer runtime image could not be downloaded. Try again in a moment.",
      ],
    ] as const;
    for (const [code, expected] of cases) {
      flush(() => current().callbacks.onError("the Space's own words", code));
      expect(note()).toContain(expected);
      expect(note()).not.toContain("the Space's own words");
    }

    // The Chinese reader gets the same mapping in their own language, not the
    // Space's English message.
    flush(() => setLocale("zh-CN"));
    flush(() => current().callbacks.onError("the Space's own words", "image_pull_failed"));
    expect(note()).toContain("运行环境镜像下载失败，请稍后重试。");
    expect(note()).not.toContain("the Space's own words");

    // An older Space, or a code this client does not know yet, shows the safe
    // generic sentence and keeps the Space's raw words in the console only.
    flush(() => current().callbacks.onError("the screen did not start", "future_code"));
    expect(note()).toContain("无法显示这个屏幕。");
    expect(note()).not.toContain("the screen did not start");
    flush(() => setLocale("en-US"));
    flush(() => current().callbacks.onError("the screen did not start", "future_code"));
    expect(note()).toContain("The screen could not be shown.");
    expect(note()).not.toContain("the screen did not start");
  });

  it("claims as soon as the picture is live after a takeover was accepted", async () => {
    const claimed = vi.fn();
    const _view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} claim onClaimed={claimed} />
    ));
    // Nothing is claimed before there is a picture to type on.
    expect(current().screen.claim).not.toHaveBeenCalled();
    live();
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
    flush(() => current().callbacks.onControl(true));
    expect(claimed).toHaveBeenCalledTimes(1);
  });

  it("gives the screen back when it closes while holding it", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onControl(true));
    view.unmount();
    expect(current().screen.release).toHaveBeenCalledTimes(1);
    expect(current().screen.close).toHaveBeenCalledTimes(1);
  });

  it("retries a screen that failed to start", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    flush(() => current().callbacks.onState("failed", "the screen did not start"));
    expect(view.container.textContent).toContain("The screen could not be shown.");
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(2));
    expect(current().screen.close).not.toHaveBeenCalled();
  });

  it("closes the panel with its own button", () => {
    const onClose = vi.fn();
    const view = render(() => <ScreenPanel bot="b1" onClose={onClose} />);
    fireEvent.click(button(view, "screen__close"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("the screen panel's failure recovery", () => {
  const restartButton = (view: ReturnType<typeof render>) =>
    view.queryByRole<HTMLButtonElement>("button", { name: "Restart computer" });
  const retryButton = (view: ReturnType<typeof render>) =>
    view.queryByRole<HTMLButtonElement>("button", { name: "Retry" });

  it("shows only Retry first, then Restart computer after two Hosted failures", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const view = restartPanel({ status: "waiting" });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The screen connection was interrupted. Try again.");
    expect(note(view)).not.toContain("Still unable to show this screen.");
    expect(button(view, "screen__retry").textContent).toBe("Retry");
    expect(restartButton(view)).toBeNull();

    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain(
      "Still unable to show this screen. Try again, or restart this Computer (your files and logins stay saved).",
    );
    expect(button(view, "screen__retry").textContent).toBe("Retry");
    expect(restartButton(view)?.textContent).toBe("Restart computer");
    expect(warn).toHaveBeenCalledWith(
      "[neha:screen]",
      expect.objectContaining({ state: "failed", detail: "disconnected", attempt: 1 }),
    );
  });

  it("keeps Restart computer out of reach for a non-Hosted, read-only, working, or unowned Computer", async () => {
    const cases: Parameters<typeof restartPanel>[0][] = [
      { computer: hostedComputer({ kind: "local" }) },
      { readOnly: true },
      { status: "working" },
      { accountId: "u2" },
      { capability: null },
      { capability: { ...hostedCapability, always_on: true } },
    ];
    for (const options of cases) {
      const before = opened.screens.length;
      const view = restartPanel(options);
      flush(() => current().callbacks.onState("failed", "disconnected"));
      fireEvent.click(button(view, "screen__retry"));
      await waitFor(() => expect(opened.screens).toHaveLength(before + 2));
      flush(() => current().callbacks.onState("failed", "disconnected"));
      expect(restartButton(view)).toBeNull();
      expect(note(view)).toContain("The screen connection was interrupted. Try again.");
      expect(note(view)).not.toContain("Still unable to show this screen.");
      view.unmount();
    }
  });

  it("keeps transient busy failures retryable but never offers Restart computer", async () => {
    const view = restartPanel();
    const before = opened.screens.length;
    flush(() => current().callbacks.onError("the Computer is offline", "offline"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The Computer is offline.");
    expect(button(view, "screen__retry")).toBeTruthy();
    expect(restartButton(view)).toBeNull();

    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onError("the Computer is offline", "offline"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The Computer is offline.");
    expect(note(view)).not.toContain("Still unable to show this screen.");
    expect(restartButton(view)).toBeNull();
  });

  it("hides every action for terminal failures and keeps the backend message out of the view", () => {
    const cases = [
      ["no_screen", "This Computer has no screen."],
      ["moved", "The Bot moved to another Computer. Open its screen from the Chat again."],
      ["unauthorized", "Your sign-in expired. Refresh the page and try again."],
      [
        "quota_exceeded",
        "The Hosted Computer stopped; files in its working directory are kept. After more quota is added, send a message to resume.",
      ],
      ["compute_paused", "Hosted Compute is paused. This Computer cannot wake until it resumes."],
    ] as const;
    for (const [code, expected] of cases) {
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      const view = restartPanel();
      const raw = `Xvnc blacklist: ${code}`;
      flush(() => current().callbacks.onError(raw, code));
      flush(() => current().callbacks.onState("failed", "disconnected"));
      expect(note(view)).toContain(expected);
      expect(note(view)).not.toContain(raw);
      expect(retryButton(view)).toBeNull();
      expect(restartButton(view)).toBeNull();
      expect(view.queryByRole("button", { name: "Reopen" })).toBeNull();
      expect(warn).toHaveBeenCalledWith(
        "[neha:screen]",
        expect.objectContaining({
          code,
          message: raw,
          computerId: "p1",
          attempt: 0,
        }),
      );
      warn.mockRestore();
      view.unmount();
    }
  });

  it("shows the safe sentence for an unknown backend code without leaking its words", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const view = restartPanel();
    const raw = "RFB 003.003 Broken pipe while connecting to Xvnc";
    flush(() => current().callbacks.onError(raw, "future_code"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The screen could not be shown.");
    expect(note(view)).not.toContain("RFB");
    expect(note(view)).not.toContain("Xvnc");
    expect(button(view, "screen__retry")).toBeTruthy();
    expect(restartButton(view)).toBeNull();
    expect(warn).toHaveBeenCalledWith(
      "[neha:screen]",
      expect.objectContaining({ code: "future_code", message: raw }),
    );
  });

  it("shows Reopen after a clean close and reopens the connection", async () => {
    const view = restartPanel();
    const before = opened.screens.length;
    live();
    flush(() => current().callbacks.onState("closed", null));
    expect(note(view)).toContain("The screen ended.");
    const reopen = button(view, "screen__retry");
    expect(reopen.textContent).toBe("Reopen");
    expect(restartButton(view)).toBeNull();
    fireEvent.click(reopen);
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    expect(note(view)).toContain("Starting the Hosted Computer and browser…");
  });

  it("resets the failure streak when the picture is live again", async () => {
    const view = restartPanel();
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    live();
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).toBeNull();
    expect(note(view)).toContain("The screen connection was interrupted. Try again.");
    expect(note(view)).not.toContain("Still unable to show this screen.");
  });

  it("resets the failure streak when the Bot changes", async () => {
    const [bot, setBot] = createSignal("b1");
    const commands = restartCommands();
    const view = render(() => (
      <ScreenPanel
        bot={bot()}
        onClose={() => {}}
        computer={hostedComputer()}
        accountId="u1"
        status="idle"
        computerCapability={hostedCapability}
        commands={commands.commands}
      />
    ));
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).not.toBeNull();

    setBot("b2");
    flush();
    expect(opened.screens).toHaveLength(before + 2);
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).toBeNull();
    expect(note(view)).not.toContain("Still unable to show this screen.");
  });

  it("keeps the takeover claim through Retry and Restart computer", async () => {
    const claimed = vi.fn();
    const commands = restartCommands();
    const view = restartPanel({ claim: true, onClaimed: claimed, commands: commands.commands });
    const before = opened.screens.length;
    flush(() => current().callbacks.onError("the desktop failed", "desktop_failed"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    live();
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
    expect(claimed).not.toHaveBeenCalled();
    view.unmount();

    const restartClaimed = vi.fn();
    const restart = restartCommands();
    const restartView = restartPanel({
      claim: true,
      onClaimed: restartClaimed,
      commands: restart.commands,
    });
    const restartBefore = opened.screens.length;
    flush(() => current().callbacks.onError("the desktop failed", "desktop_failed"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(restartView, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(restartBefore + 1));
    flush(() => current().callbacks.onError("the desktop failed", "desktop_failed"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(restartView, "screen__restart"));
    await waitFor(() => expect(opened.screens).toHaveLength(restartBefore + 2));
    live();
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
    expect(restartClaimed).not.toHaveBeenCalled();
  });

  it("keeps a connection-level error that arrives on a live screen", () => {
    const cases = [
      ["moved", "The Bot moved to another Computer. Open its screen from the Chat again."],
      ["unauthorized", "Your sign-in expired. Refresh the page and try again."],
      ["no_screen", "This Computer has no screen."],
    ] as const;
    for (const [code, expected] of cases) {
      const view = restartPanel();
      live();
      flush(() => current().callbacks.onError("the Space ended the watch", code));
      flush(() => current().callbacks.onState("failed", "disconnected"));
      expect(note(view)).toContain(expected);
      expect(note(view)).not.toContain("The screen connection was interrupted.");
      expect(retryButton(view)).toBeNull();
      expect(restartButton(view)).toBeNull();
      expect(view.queryByRole("button", { name: "Reopen" })).toBeNull();
      view.unmount();
    }
  });

  it("does not let a live local error replace the later disconnect failure", () => {
    const view = restartPanel();
    live();
    flush(() => current().callbacks.onError("another viewer is using this screen", "taken"));
    expect(view.getByRole("alert").textContent).toContain("Another viewer is using this screen.");
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The screen connection was interrupted. Try again.");
    expect(note(view)).not.toContain("Another viewer is using this screen.");
    expect(retryButton(view)).not.toBeNull();
    expect(restartButton(view)).toBeNull();
  });

  it("restarts directly when no background process is running and keeps the layout steady while restarting", async () => {
    const commands = restartCommands({ stop: "pending" });
    const view = restartPanel({ commands: commands.commands });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_list", {
        computer: "p1",
      }),
    );
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("computer_stop", { computer: "p1" }),
    );
    expect(view.queryByRole("group")).toBeNull();
    expect(button(view, "screen__retry").parentElement?.getAttribute("aria-busy")).toBe("true");
    expect(button(view, "screen__retry").disabled).toBe(true);
    expect(button(view, "screen__restart").disabled).toBe(true);
    expect(view.getByText("Restarting computer…")).toBeTruthy();
    const placeholder = view.getByText(
      "Still unable to show this screen. Try again, or restart this Computer (your files and logins stay saved).",
    );
    expect(placeholder.getAttribute("aria-hidden")).toBe("true");

    // A duplicate press cannot submit a second stop while the first is in flight.
    fireEvent.click(button(view, "screen__restart"));
    expect(commands.command.mock.calls.filter(([name]) => name === "computer_stop")).toHaveLength(
      1,
    );

    commands.releaseStop();
    await waitFor(() => expect(opened.screens).toHaveLength(before + 2));
    expect(note(view)).toContain("Starting the Hosted Computer and browser…");
    live();
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).toBeNull();
    expect(note(view)).not.toContain("Still unable to show this screen.");
  });

  it("ignores stale check and stop promises from before closeScreen while a newer restart is in flight", async () => {
    const listResolvers: Array<(value: { sessions: never[] }) => void> = [];
    const stopSetters: Array<{ resolve: () => void; reject: (error: Error) => void }> = [];
    const command = vi.fn((name: string) => {
      if (name === "background_process_list") {
        return new Promise<{ sessions: never[] }>((resolve) => {
          listResolvers.push(resolve);
        });
      }
      if (name === "computer_stop") {
        return new Promise<void>((resolve, reject) => {
          stopSetters.push({ resolve, reject });
        });
      }
      return Promise.resolve({});
    });
    const [readOnly, setReadOnly] = createSignal(false);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        computer={hostedComputer()}
        computerCapability={hostedCapability}
        accountId="u1"
        status="idle"
        readOnly={readOnly()}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
      />
    ));

    // Two consecutive failures make the Hosted restart button appear.
    const initialScreens = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(initialScreens + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    // First restart starts checking processes; before it resolves, closeScreen
    // runs via a readOnly toggle, invalidating the first token.
    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() => expect(listResolvers).toHaveLength(1));
    flush(() => setReadOnly(true));
    flush(() => setReadOnly(false));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    // Second restart enters checking, then stale check #1 settles.
    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() => expect(listResolvers).toHaveLength(2));
    listResolvers[0]?.({ sessions: [] });
    await Promise.resolve();
    await Promise.resolve();
    // Stale check #1 must not start computer_stop or clear restartCheckInFlight,
    // even when a subsequent failed state resets restartPhase back to idle.
    expect(stopSetters).toHaveLength(0);
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__restart"));
    expect(listResolvers).toHaveLength(2);

    // Let check #2 proceed into computer_stop #1.
    listResolvers[1]?.({ sessions: [] });
    await waitFor(() => expect(stopSetters).toHaveLength(1));

    // Close and reopen again while computer_stop #1 is still in flight, then
    // launch restart #3 into computer_stop #2.
    flush(() => setReadOnly(true));
    flush(() => setReadOnly(false));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() => expect(listResolvers).toHaveLength(3));
    listResolvers[2]?.({ sessions: [] });
    await waitFor(() => expect(stopSetters).toHaveLength(2));

    // Stale computer_stop #1 rejects; restart #3 must stay restarting without
    // showing an error or clearing restartStopInFlight, even if a failed state
    // resets restartPhase back to idle.
    stopSetters[0]?.reject(new Error("stale failure"));
    await Promise.resolve();
    await Promise.resolve();
    expect(view.getByText("Restarting computer…")).toBeTruthy();
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__restart"));
    expect(listResolvers).toHaveLength(3);
    expect(stopSetters).toHaveLength(2);

    // Finishing the live computer_stop #2 opens a fresh screen attempt.
    const beforeRetry = opened.screens.length;
    stopSetters[1]?.resolve();
    await waitFor(() => expect(opened.screens).toHaveLength(beforeRetry + 1));
  });

  it("confirms a restart when processes run, focuses Cancel, and keeps Escape inside the card", async () => {
    const onClose = vi.fn();
    const commands = restartCommands({
      sessions: [processSession({ session_id: "s1" }), processSession({ session_id: "s2" })],
      stop: "reject",
    });
    const view = restartPanel({
      immersive: true,
      onClose,
      commands: commands.commands,
    });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    fireEvent.click(button(view, "screen__restart"));
    const card = await waitFor(() => {
      const found = view.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no restart confirmation");
      return found;
    });
    expect(card.getAttribute("role")).toBe("group");
    const title = document.getElementById(card.getAttribute("aria-labelledby") ?? "");
    const hint = document.getElementById(card.getAttribute("aria-describedby") ?? "");
    expect(title?.textContent).toBe("Stop Studio Laptop and 2 background processes?");
    expect(hint?.textContent).toBe(
      "The Hosted Computer sleeps, 2 background processes end, and its files and working directory stay saved.",
    );
    const cancel = within(card).getByRole<HTMLButtonElement>("button", { name: "Cancel" });
    const confirm = within(card).getByRole<HTMLButtonElement>("button", {
      name: "Stop and restart",
    });
    expect(cancel.textContent).toBe("Cancel");
    expect(confirm.textContent).toBe("Stop and restart");
    expect(cancel.compareDocumentPosition(confirm) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    // Escape closes only the confirmation and hands focus back to Restart computer.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.queryByRole("group")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    await waitFor(() => expect(document.activeElement).toBe(restartButton(view)));
    // The room layer is still there for the next Escape.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();

    const failedCommands = restartCommands({
      sessions: [processSession()],
      stop: "reject",
    });
    const failed = restartPanel({ commands: failedCommands.commands });
    const failedBefore = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(failed, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(failedBefore + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(failed, "screen__restart"));
    const failedCard = await waitFor(() => {
      const found = failed.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no restart confirmation");
      return found;
    });
    fireEvent.click(within(failedCard).getByRole("button", { name: "Stop and restart" }));
    await waitFor(() => expect(note(failed)).toContain("The Computer could not be stopped."));
    expect(failed.queryByRole("group")).toBeNull();
    expect(button(failed, "screen__retry").disabled).toBe(false);
    expect(button(failed, "screen__restart").disabled).toBe(false);
    expect(opened.screens).toHaveLength(failedBefore + 1);
  });

  it("uses the unknown hint when the process list fails and confirms a restart with one process", async () => {
    const commands = restartCommands({ listError: true });
    const view = restartPanel({ commands: commands.commands });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    fireEvent.click(button(view, "screen__restart"));
    const card = await waitFor(() => {
      const found = view.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no restart confirmation");
      return found;
    });
    expect(document.getElementById(card.getAttribute("aria-labelledby") ?? "")?.textContent).toBe(
      "Stop Studio Laptop?",
    );
    expect(document.getElementById(card.getAttribute("aria-describedby") ?? "")?.textContent).toBe(
      "The Hosted Computer sleeps and its files and working directory stay saved. Background processes it is running may end too.",
    );
    const cancel = within(card).getByRole<HTMLButtonElement>("button", { name: "Cancel" });
    fireEvent.click(cancel);
    flush();
    expect(view.queryByRole("group")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(restartButton(view)));

    const one = restartCommands({ sessions: [processSession()] });
    const oneView = restartPanel({ commands: one.commands });
    const oneBefore = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(oneView, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(oneBefore + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(oneView, "screen__restart"));
    const oneCard = await waitFor(() => {
      const found = oneView.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no one-process confirmation");
      return found;
    });
    expect(
      document.getElementById(oneCard.getAttribute("aria-labelledby") ?? "")?.textContent,
    ).toBe("Stop Studio Laptop and 1 background process?");
    const confirm = within(oneCard).getByRole<HTMLButtonElement>("button", {
      name: "Stop and restart",
    });
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    await waitFor(() => expect(opened.screens).toHaveLength(oneBefore + 2));
    expect(one.command.mock.calls.filter(([name]) => name === "computer_stop")).toHaveLength(1);
  });
});

// The wait before the picture: the panel first names what the Chat's Computer
// record says, then what the Space reports as it brings the screen up.
describe("the screen panel's starting note", () => {
  const asleep = { kind: "hosted", screen: true, asleep: true, starting: false } as Computer;
  const awake = { kind: "hosted", screen: true, asleep: false, starting: false } as Computer;
  // A Local Computer's display already runs on that machine; its watch has no
  // Hosted wake to describe, whether or not the daemon allows control.
  const local = {
    kind: "local",
    screen: true,
    supports_local_control: true,
    asleep: false,
    starting: false,
  } as Computer;

  it("names the stage the Space reports before the picture arrives", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    // Without the Chat's Computer, the panel keeps one honest generic note.
    expect(note(view)).toBe("The screen is starting…");
    flush(() => current().callbacks.onPhase?.("waking"));
    expect(note(view)).toBe("Waking up the computer…");
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");
    flush(() => current().callbacks.onPhase?.("pulling_image"));
    expect(note(view)).toBe("Downloading the computer runtime image for the first time…");

    // The picture replaces the note entirely.
    live();
    expect(view.container.querySelector(".screen__note")).toBeNull();
  });

  it("starts from the Computer's own state before any phase frame", () => {
    const sleeping = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={asleep} />);
    expect(note(sleeping)).toBe("Waking up the computer…");
    sleeping.unmount();

    const running = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={awake} />);
    expect(note(running)).toBe("Starting the Hosted Computer and browser…");
    running.unmount();
  });

  it("says the Workspace is restoring before the picture, whatever stage arrives", () => {
    const restoring = {
      kind: "hosted",
      screen: true,
      asleep: false,
      starting: true,
      restoring: true,
    } as Computer;
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={restoring} />);
    expect(note(view)).toBe("Restoring working directory…");
    // The Space's ordinary wake and desktop stages do not replace the restore
    // note while the record still says the Workspace is restoring.
    flush(() => current().callbacks.onPhase?.("waking"));
    expect(note(view)).toBe("Restoring working directory…");
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Restoring working directory…");

    flush(() => setLocale("zh-CN"));
    expect(note(view)).toBe("正在恢复工作目录…");
    live();
    expect(view.container.querySelector(".screen__note")).toBeNull();
  });

  it("keeps the ordinary waking note when restoring is absent", () => {
    const starting = {
      kind: "hosted",
      screen: true,
      asleep: false,
      starting: true,
    } as Computer;
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={starting} />);
    expect(note(view)).toBe("Waking up the computer…");
  });

  it("names a queued Hosted Computer in the state pill and the wait note", () => {
    const queued: Computer = {
      kind: "hosted",
      screen: true,
      asleep: false,
      starting: true,
      queued: true,
    } as Computer;
    const [computer, setComputer] = createSignal<Computer>(queued);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={computer()} />);
    expect(note(view)).toBe("Hosted Computers are busy. Waiting for a slot…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Queued");

    flush(() => setLocale("zh-CN"));
    expect(note(view)).toBe("托管电脑正忙，正在排队唤醒…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("排队中");
    flush(() => setLocale("en-US"));

    // The slot opened: the record keeps `starting` and drops `queued`, so the
    // panel returns to its ordinary waking note.
    flush(() => setComputer({ ...queued, queued: false }));
    expect(note(view)).toBe("Waking up the computer…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Starting…");

    live();
    expect(view.container.querySelector(".screen__note")).toBeNull();
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Live");
  });

  it("uses a queued phase from the Space while the wait has no picture", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    expect(note(view)).toBe("The screen is starting…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Starting…");
    flush(() => current().callbacks.onPhase?.("queued"));
    expect(note(view)).toBe("Hosted Computers are busy. Waiting for a slot…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Queued");
    // A later stage replaces the queue wait once the Space moves on.
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Starting…");
  });

  it("keeps the generic note for a Local Computer's own running display", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={local} />);
    // A controllable remote Local watch attaches to a display that is already
    // up, so it must not claim the Hosted desktop is starting.
    expect(note(view)).toBe("The screen is starting…");

    // A Space that does report a stage still updates the note, whatever kind of
    // Computer the panel watches.
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");

    live();
    expect(view.container.querySelector(".screen__overlay")).toBeNull();
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Live");
  });

  it("returns to the Computer's state when the panel reconnects", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={asleep} />);
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");

    flush(() => current().callbacks.onState("failed", "the screen did not start"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(2));
    expect(note(view)).toBe("Waking up the computer…");
  });

  it("keeps the read-only note for a Local watch that starts", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} readOnly computer={local} />
    ));
    expect(note(view)).toBe("Starting read-only viewing…");
    // A Local watch never wakes a Computer of the viewer's, so the Hosted
    // stages do not replace its own note.
    flush(() => current().callbacks.onPhase?.("waking"));
    expect(note(view)).toBe("Starting read-only viewing…");
  });
});

// The reader's own view of the picture: fit, zoom, and the difference between

describe("the screen's own view", () => {
  it("fits the whole display and steps the zoom with its controls", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    sizeViewport(view, 390, 640);
    flush();

    expect(button(view, "screen__fit").textContent).toBe("Fit");
    expect(button(view, "screen__fit").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Zoom out").disabled).toBe(true);

    fireEvent.click(ariaButton(view, "Zoom in"));
    flush();
    // 1280 display pixels into 390 CSS pixels fit at about 30%; one step is
    // 1.5 times that, and the label says how much of the display is shown.
    expect(button(view, "screen__fit").textContent).toBe("46%");
    expect(button(view, "screen__fit").getAttribute("aria-pressed")).toBe("false");
    expect(button(view, "screen__fit").getAttribute("aria-label")).toContain("46%");
    expect(ariaButton(view, "Zoom out").disabled).toBe(false);

    fireEvent.click(ariaButton(view, "Zoom out"));
    flush();
    expect(button(view, "screen__fit").textContent).toBe("Fit");
    expect(button(view, "screen__fit").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Zoom out").disabled).toBe(true);

    fireEvent.click(ariaButton(view, "Zoom in"));
    flush();
    fireEvent.click(button(view, "screen__fit"));
    flush();
    expect(button(view, "screen__fit").textContent).toBe("Fit");
  });

  it("gives a phone a full-viewport room with Back and no card close", () => {
    const view = render(() => <ScreenPanel bot="b1" botName="Karl" onClose={() => {}} immersive />);
    live();
    expect(view.container.querySelector(".screen--room")).not.toBeNull();
    expect(view.container.querySelector(".screen__close")).toBeNull();
    expect(view.container.querySelector(".screen__title")?.textContent).toBe("Karl's screen");
    expect(ariaButton(view, "Back to the Chat")).toBeTruthy();
    expect(view.container.querySelector(".screen__tools")).not.toBeNull();

    view.unmount();
  });

  it("expands the wider card to the whole client and collapses it again", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    expect(view.container.querySelector(".screen--expanded")).toBeNull();

    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    expect(view.container.querySelector(".screen--expanded")).not.toBeNull();
    expect(ariaButton(view, "Exit full screen")).toBeTruthy();

    fireEvent.click(ariaButton(view, "Exit full screen"));
    flush();
    expect(view.container.querySelector(".screen--expanded")).toBeNull();
  });
});

// The keyboard, the hidden text field, and the phone's extended key row: what
// the Space's capabilities allow, where focus goes, and what reaches the Bot.

describe("the screen's focus and canvas lifecycle", () => {
  it("keeps native presses on the controlled canvas from stealing typing focus", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const canvas = view.container.querySelector("canvas");
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!canvas || !bridge) throw new Error("the panel is missing its picture or bridge");

    // Watching keeps the canvas in the Tab order for arrow-key panning.
    expect(canvas.tabIndex).toBe(0);

    flush(() => current().callbacks.onControl(true));
    expect(canvas.tabIndex).toBe(-1);
    expect(document.activeElement).toBe(bridge);

    // noVNC's focusOnClick is off; even a native press directly on the canvas
    // leaves focus on the hidden typing field.
    canvas.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
    canvas.dispatchEvent(new Event("touchstart", { bubbles: true, cancelable: true }));
    flush();
    expect(document.activeElement).toBe(bridge);

    // Typing still travels to the remote desktop after that press.
    current().screen.send.mockClear();
    fireEvent.keyDown(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });

    // Giving the screen back makes the watched canvas a Tab stop again.
    flush(() => current().callbacks.onControl(false));
    expect(canvas.tabIndex).toBe(0);
  });

  it("reattaches input to a replacement canvas after a reconnect without dropping the bridge", () => {
    const observers: { callback: ResizeObserverCallback; targets: Element[] }[] = [];
    class FakeResizeObserver {
      private entry: { callback: ResizeObserverCallback; targets: Element[] };
      constructor(callback: ResizeObserverCallback) {
        this.entry = { callback, targets: [] };
        observers.push(this.entry);
      }
      observe(target: Element) {
        this.entry.targets.push(target);
      }
      unobserve() {}
      disconnect() {
        this.entry.targets = [];
      }
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
      flush(() => current().callbacks.onControl(true));
      const host = view.container.querySelector(".screen__view");
      const oldCanvas = host?.querySelector("canvas");
      const bridge = view.container.querySelector(".screen__ime-bridge");
      if (!host || !oldCanvas || !bridge) throw new Error("the panel is missing its canvas");
      const oldOptions = inputOptions();
      const canvasObserver = () =>
        observers.find((entry) =>
          entry.targets.includes(view.container.querySelector("canvas") as Element),
        );

      // A weak-network reconnect replaces the frame buffer's canvas inside the
      // same host; the old one is removed and a new one appended.
      oldCanvas.remove();
      const replacement = document.createElement("canvas");
      replacement.width = 1280;
      replacement.height = 800;
      replacement.style.outline = "none";
      host.appendChild(replacement);
      current().callbacks.onViewerReady?.();
      flush();

      // The replacement's inline noVNC outline is cleared by the reattach too.
      expect(replacement.style.outline).toBe("");

      expect(inputOptions()).not.toBe(oldOptions);
      // Attaching the replacement immediately flushes the input adapter so its
      // frame coordinate bounds are current before the first pointer arrives.
      expect(opened.inputs.at(-1)?.flush).toHaveBeenCalled();
      // The hidden text bridge keeps its node and focus across the reconnect.
      expect(view.container.querySelector(".screen__ime-bridge")).toBe(bridge);
      expect(document.activeElement).toBe(bridge);
      expect(replacement.tabIndex).toBe(-1);
      expect(canvasObserver()?.targets).toContain(replacement);

      Object.defineProperty(replacement, "getBoundingClientRect", {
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

      // A mouse click reaches the desktop through the new canvas.
      current().screen.send.mockClear();
      const down = new Event("pointerdown", { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "mouse",
        pointerId: 1,
        clientX: 640,
        clientY: 400,
        button: 0,
      })) {
        Object.defineProperty(down, name, { value });
      }
      replacement.dispatchEvent(down);
      flush();
      expect(current().screen.send).toHaveBeenCalledWith({ kind: "pointer", x: 640, y: 400 });
      expect(current().screen.send).toHaveBeenCalledWith({
        kind: "button",
        button: 1,
        pressed: true,
      });
      const up = new Event("pointerup", { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "mouse",
        pointerId: 1,
        clientX: 640,
        clientY: 400,
        button: 0,
      })) {
        Object.defineProperty(up, name, { value });
      }
      replacement.dispatchEvent(up);
      flush();
      expect(current().screen.send).toHaveBeenCalledWith({
        kind: "button",
        button: 1,
        pressed: false,
      });

      // The wheel reaches the desktop and a modifier wheel still zooms locally.
      sizeViewport(view, 390, 640);
      const viewport = view.container.querySelector<HTMLElement>(".screen__viewport");
      observers
        .find((candidate) => candidate.targets.includes(viewport as Element))
        ?.callback([], {} as ResizeObserver);
      flush();
      Object.defineProperty(viewport, "getBoundingClientRect", {
        configurable: true,
        value: () => ({
          left: 0,
          top: 0,
          width: 390,
          height: 640,
          right: 390,
          bottom: 640,
          x: 0,
          y: 0,
          toJSON: () => ({}),
        }),
      });
      current().screen.send.mockClear();
      replacement.dispatchEvent(
        new WheelEvent("wheel", {
          bubbles: true,
          cancelable: true,
          deltaY: 40,
          clientX: 640,
          clientY: 400,
        }),
      );
      flush();
      expect(current().screen.send.mock.calls.some(([event]) => event.kind === "wheel")).toBe(true);
      const stage = view.container.querySelector<HTMLElement>(".screen__stage");
      const beforeZoom = stage?.style.transform ?? "";
      replacement.dispatchEvent(
        new WheelEvent("wheel", {
          bubbles: true,
          cancelable: true,
          deltaY: -120,
          clientX: 640,
          clientY: 400,
          ctrlKey: true,
        }),
      );
      flush();
      expect(stage?.style.transform).not.toBe(beforeZoom);

      // A size change on the replacement canvas updates the picture.
      replacement.width = 1920;
      replacement.height = 1080;
      const entry = observers.find((candidate) => candidate.targets.includes(replacement));
      entry?.callback([], {} as ResizeObserver);
      flush();
      expect(view.container.querySelector<HTMLElement>(".screen__view")?.style.width).toBe(
        "1920px",
      );
      expect(
        view.container.querySelector<HTMLElement>(".screen__viewport")?.style.aspectRatio,
      ).toBe("1920 / 1080");

      // A second replacement announced only through the live state also
      // rebinds the input adapter and keeps the same text bridge.
      const third = document.createElement("canvas");
      third.width = 1280;
      third.height = 800;
      replacement.remove();
      host.appendChild(third);
      current().callbacks.onState("live", null);
      flush();
      expect(canvasObserver()?.targets).toContain(third);
      expect(opened.inputs.at(-1)?.flush).toHaveBeenCalled();
      expect(view.container.querySelector(".screen__ime-bridge")).toBe(bridge);
      expect(third.tabIndex).toBe(-1);
      view.unmount();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

// The picker holds the reader's view and typing focus while a soft keyboard is
// up, filters long login lists, and follows the parent's authoritative list.

describe("the screen's completion-click swallow", () => {
  it("swallows a delayed click after an outside press and leaves later presses alone", async () => {
    vi.useFakeTimers();
    try {
      const view = render(() => (
        <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
      ));
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
      flush(() => current().callbacks.onControl(true));
      const vaultButton = button(view, "screen__vault-btn");
      const under = document.createElement("button");
      under.type = "button";
      const acted = vi.fn();
      under.addEventListener("click", acted);
      document.body.append(under);

      // A real press elsewhere dismisses the picker on pointerdown; the browser
      // delivers its click only after pointerup, often a long task later.
      fireEvent.click(vaultButton);
      flush();
      expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
      under.dispatchEvent(new Event("pointerup", { bubbles: true, cancelable: true }));
      await vi.advanceTimersByTimeAsync(150);
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).not.toHaveBeenCalled();

      // The next genuine press and its click are never swallowed.
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(1);

      // A fresh pointerdown disarms the swallow even when the completion click
      // never arrives before the next press.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(2);

      // A keydown after the dismissing press also disarms the swallow, so a
      // click delivered by keyboard activation is never dropped.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }),
      );
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(3);

      // A bounded fallback releases an arm that receives no click at all.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      await vi.advanceTimersByTimeAsync(1000);
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(4);

      // Unmounting while armed removes the listener and its fallback timer.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      view.unmount();
      flush();
      // The shared Popover may still hold its one placement frame; the
      // swallow fallback is gone with the panel once that frame drains.
      await vi.advanceTimersByTimeAsync(20);
      expect(vi.getTimerCount()).toBe(0);
      under.remove();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("the watched canvas's keyboard focus ring", () => {
  it("clears noVNC's inline outline so keyboard focus is visible only while watched", () => {
    opened.inlineOutline = "none";
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    // Attaching removed the inline style that outranked the stylesheet ring.
    expect(canvas.style.outline).toBe("");
    expect(canvas.tabIndex).toBe(0);

    // A later inline write is cleared again when the tab stop changes; the
    // controlled canvas is out of the Tab order and the watched one returns.
    canvas.style.outline = "none";
    flush(() => current().callbacks.onControl(true));
    expect(canvas.tabIndex).toBe(-1);
    expect(canvas.style.outline).toBe("");
    flush(() => current().callbacks.onControl(false));
    expect(canvas.tabIndex).toBe(0);
    expect(canvas.style.outline).toBe("");
    view.unmount();
  });
});
