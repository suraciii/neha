import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Approval,
  Bot,
  Chat,
  ChatStatus,
  Commands,
  Computer,
  Group,
  Message,
  MessageRoute,
  Model,
  Provider,
  QuestionView,
  RecordEvent,
  RunActivity,
  ThinkingLevel,
  ThreadSummary,
  User,
  VaultRequest,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { createWorkPlanStore } from "@/shared/lib/chat";
import { dateTimeLabel, timeOfDay } from "@/shared/lib/format";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import type { VoiceSessionCallbacks } from "@/shared/voice";
import { installStreamLayout, mockScrollIntoView } from "@/test/readingLayout";
import {
  account,
  bot,
  type ChatViewProps,
  chatModel,
  computer,
  desktopBridge,
  element,
  firstUse,
  message,
  modelChoices,
  modelProviders,
  type Overrides,
  secondUse,
  testGroup,
  texts,
  threadCommands,
  useChatViewHooks,
  view,
} from "./ChatView.testkit";

const voiceMocks = vi.hoisted(() => ({ openVoiceSession: vi.fn() }));

vi.mock("@/shared/voice", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/voice")>();
  return { ...actual, openVoiceSession: voiceMocks.openVoiceSession };
});

// Opens a live Voice Dock in the single Chat. Each case supplies the reactive
// Chat state it varies and drives the fake session's callbacks.
async function openVoiceChat(overrides: Overrides = {}) {
  voiceMocks.openVoiceSession.mockReset();
  voiceMocks.openVoiceSession.mockImplementation(
    (options: { callbacks?: VoiceSessionCallbacks }) => ({
      chatId: "h1",
      start: vi.fn(async () => {}),
      hangUp: vi.fn(),
      pressStart: vi.fn(),
      pressEnd: vi.fn(),
      setMode: vi.fn(),
      setMuted: vi.fn(),
      callbacks: options.callbacks,
    }),
  );
  const screen = view({
    chat: { id: "h1", bot: "b1" } as Chat,
    featureFlags: { voice_realtime: true },
    commands: {
      command: vi.fn(async () => ({})),
      supportsVoiceInput: () => true,
      supportsVoiceSession: () => true,
    } as unknown as Commands,
    ...overrides,
  });
  flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__voice")));
  await waitFor(() => expect(screen.container.querySelector(".voice-dock")).not.toBeNull());
  const callbacks = (
    voiceMocks.openVoiceSession.mock.calls.at(-1)?.[0] as
      | { callbacks?: VoiceSessionCallbacks }
      | undefined
  )?.callbacks;
  return { screen, callbacks };
}

useChatViewHooks();

describe("ChatView", () => {
  it("mounts without an initialization error on its first render", () => {
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      view({ chat: { id: "h1", bot: "b1" } as Chat });
      flush();
      expect(consoleError).not.toHaveBeenCalled();
    } finally {
      consoleError.mockRestore();
    }
  });

  it("offers reconnect when Chat fails because this computer is offline", async () => {
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() => expect(desktopBridge.retryLocalComputer).toHaveBeenCalledTimes(1));
  });

  it("shows a calm connecting state while the Local Computer pairs, then collapses it", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "starting",
      message: null,
    }));
    const refreshed = vi.fn();
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() => expect(rendered.getByText("Connecting to this computer…")).toBeTruthy());
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
    expect(
      rendered.queryByText("Studio Laptop is offline, so nothing can run there now"),
    ).toBeNull();

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() => expect(rendered.queryByText("Connecting to this computer…")).toBeNull());
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
    expect(
      rendered.queryByText("Studio Laptop is offline, so nothing can run there now"),
    ).toBeNull();
    expect(refreshed).toHaveBeenCalledTimes(1);
  });

  it("keeps the stale offline error hidden after the refreshed Computer is online", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "starting",
      message: null,
    }));
    const [machine, setMachine] = createSignal<Computer | null>({ ...computer, online: false });
    const refreshed = vi.fn(async () => {
      setMachine({ ...computer, online: true });
    });
    const rendered = view({
      computer: machine,
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() => expect(rendered.getByText("Connecting to this computer…")).toBeTruthy());

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() => expect(refreshed).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(rendered.queryByText("Connecting to this computer…")).toBeNull());
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
    expect(
      rendered.queryByText("Studio Laptop is offline, so nothing can run there now"),
    ).toBeNull();
    expect(rendered.queryByRole("alert")).toBeNull();
  });

  it("keeps a newer shell event over an older status answer", async () => {
    let answerStatus!: (value: unknown) => void;
    desktopBridge.localComputerStatus = vi.fn(
      () =>
        new Promise<unknown>((resolve) => {
          answerStatus = resolve;
        }) as never,
    );
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() =>
      expect(rendered.queryByText("This computer cannot be reached.")).toBeNull(),
    );
    answerStatus({ paired: true, online: false, phase: "starting", message: null });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(rendered.queryByText("Connecting to this computer…")).toBeNull();
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("keeps the shell's connected event when a retry answers late", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "offline",
      message: null,
    }));
    let settleRetry!: (value: { ok: boolean; message?: string }) => void;
    desktopBridge.retryLocalComputer.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          settleRetry = resolve;
        }) as never,
    );
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() => expect(rendered.getByText("Connecting to this computer…")).toBeTruthy());

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() => expect(rendered.queryByText("Connecting to this computer…")).toBeNull());
    settleRetry({ ok: false, message: "late failure" });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(rendered.queryByText(/late failure/)).toBeNull();
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("refreshes Computers when an older shell has no link methods", async () => {
    desktopBridge.exposeLocalState = false;
    const refreshed = vi.fn();
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() => expect(desktopBridge.retryLocalComputer).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(refreshed).toHaveBeenCalledTimes(1));
    expect(rendered.queryByText("Connecting to this computer…")).toBeNull();
  });

  it("rereads the status of an older shell that cannot subscribe to events", async () => {
    desktopBridge.exposeLocalState = false;
    let reads = 0;
    desktopBridge.localComputerStatus = vi.fn(async () => {
      reads += 1;
      return reads === 1
        ? { paired: true, online: false, phase: "offline", message: null }
        : { paired: true, online: true, phase: "online", message: null };
    });
    const refreshed = vi.fn();
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() => expect(desktopBridge.localComputerStatus).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() =>
      expect(rendered.queryByText("This computer cannot be reached.")).toBeNull(),
    );
    expect(refreshed).toHaveBeenCalledTimes(1);
  });

  it("shows the failure reason and a retry when pairing fails", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "offline",
      message: "The Local Computer did not connect.",
    }));
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(
        rendered.getByText("This computer cannot be reached. The Local Computer did not connect."),
      ).toBeTruthy(),
    );
    expect(rendered.getByRole("button", { name: "Reconnect" })).toBeTruthy();

    desktopBridge.emitLocalComputerState({ phase: "failed", message: "Pairing was refused." });
    await waitFor(() =>
      expect(
        rendered.getByText("This computer cannot be reached. Pairing was refused."),
      ).toBeTruthy(),
    );
  });

  it("does not read a stale online phase as connected while offline", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "online",
      message: "The Local Computer is not running.",
    }));
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(
        rendered.getByText("This computer cannot be reached. The Local Computer is not running."),
      ).toBeTruthy(),
    );
    expect(rendered.queryByText("Connecting to this computer…")).toBeNull();
  });

  it("stays quiet while this computer is offline and leaves another failure alone", () => {
    const offline = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
    });
    expect(offline.queryByText("This computer cannot be reached.")).toBeNull();
    cleanup();

    const provider = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "The Provider rejected the credential.",
    });
    expect(provider.queryByText("This computer cannot be reached.")).toBeNull();
    expect(provider.getByText("The Provider rejected the credential.")).toBeTruthy();
  });

  it("does not blame this computer for a remote action's offline failure", () => {
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 1,
      actions: [
        {
          step: 1,
          action: "act1",
          tool: "shell",
          status: "failed",
          error: "Studio Laptop is offline, so nothing can run there now",
          image: null,
          computer: "p2",
        } as RunActivity["actions"][number],
      ],
      files: [],
      error: null,
      usage: null,
    };
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      activity,
    });
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("asks a non-owner before leaving a Group", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }],
      status: "idle",
      active_runs: [],
    };
    const onGroupAction = vi.fn().mockResolvedValue(null);
    const screen = view({
      account: { ...account, id: "u2", display_name: "Grace" },
      group,
      onGroupAction,
    });
    const more = element<HTMLButtonElement>(screen.container, ".chat__group-more");
    expect(more.getAttribute("aria-label")).toBe("More actions for Launch");
    flush(() => fireEvent.click(more));
    // The menu takes the keyboard: its first action is focused and the arrow
    // keys walk the list.
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(screen.baseElement, '[data-group-action="threads"]'),
      ),
    );
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(element(screen.baseElement, '[data-group-action="board"]'));
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(element(screen.baseElement, '[data-group-action="mute"]'));
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(
      element(screen.baseElement, '[data-group-action="export"]'),
    );
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(element(screen.baseElement, '[data-group-action="leave"]'));
    let action = element<HTMLButtonElement>(screen.baseElement, '[data-group-action="leave"]');
    action.focus();
    flush(() => fireEvent.click(action));
    const dialog = await waitFor(() => element(screen.baseElement, ".group-action"));
    expect(dialog.textContent).toContain("Leave Launch?");
    expect(dialog.getAttribute("role")).toBe("alertdialog");
    expect(dialog.getAttribute("aria-describedby")).toBe(
      element(screen.baseElement, ".group-action .dialog__text").id,
    );
    expect(onGroupAction).not.toHaveBeenCalled();
    const cancel = [
      ...screen.baseElement.querySelectorAll<HTMLButtonElement>(".group-action button"),
    ].find((known) => known.textContent === "Cancel");
    if (!cancel) throw new Error("no Cancel confirmation");
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(screen.baseElement.querySelector(".group-action")).toBeNull());
    // The menu item that opened the dialog is gone, so the header's overflow
    // trigger takes the focus back.
    expect(document.activeElement).toBe(more);
    flush(() => fireEvent.click(more));
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(screen.baseElement.querySelector(".chat__group-menu")).toBeNull());
    expect(document.activeElement).toBe(more);
    flush(() => fireEvent.click(more));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(screen.baseElement, '[data-group-action="threads"]'),
      ),
    );
    action = element<HTMLButtonElement>(screen.baseElement, '[data-group-action="leave"]');
    flush(() => fireEvent.click(action));
    const leave = [
      ...screen.baseElement.querySelectorAll<HTMLButtonElement>(".group-action button"),
    ].find((known) => known.textContent === "Leave Group");
    if (!leave) throw new Error("no Leave Group confirmation");
    flush(() => fireEvent.click(leave));
    await waitFor(() => expect(onGroupAction).toHaveBeenCalledWith("leave"));
  });

  it("offers Hosted Screen and remote Local Watch only when their grants match", () => {
    // A Hosted Computer the Space runs in its own process has no display.
    const without = view({ computer: { ...computer, kind: "hosted", screen: false } });
    expect(without.container.querySelector(".chat__screen")).toBeNull();

    const withScreen = view({ computer: { ...computer, kind: "hosted", screen: true } });
    expect(element(withScreen.container, ".chat__screen")).toBeTruthy();

    // A same-machine or unknown Local Computer offers no screen entry, and a
    // stale open request must not mount the remote screen either.
    const local = view({
      computer: {
        ...computer,
        kind: "local",
        screen: true,
        supports_local_viewing: true,
        supports_local_control: true,
      },
      screenOpen: true,
      localComputerId: computer.id,
    });
    expect(local.container.querySelector(".chat__screen")).toBeNull();
    expect(local.container.querySelector(".screen")).toBeNull();

    const remote = view({
      computer: {
        ...computer,
        kind: "local",
        screen: true,
        supports_local_viewing: true,
        supports_local_control: false,
      },
      localComputerId: null,
    });
    expect(element(remote.container, ".chat__screen").textContent).toContain("Watch");

    const controllable = view({
      computer: {
        ...computer,
        kind: "local",
        screen: true,
        supports_local_viewing: true,
        supports_local_control: true,
      },
      localComputerId: null,
    });
    expect(element(controllable.container, ".chat__screen").textContent).toContain("Screen");
    expect(element(controllable.container, ".chat__screen").textContent).not.toContain("Watch");

    const sameMachine = view({
      computer: { ...computer, kind: "local", screen: true, supports_local_viewing: true },
      localComputerId: computer.id,
    });
    expect(sameMachine.container.querySelector(".chat__screen")).toBeNull();

    const sharedBot = view({
      bot: { ...bot, owner: "u2" },
      computer: { ...computer, kind: "local", screen: true, supports_local_viewing: true },
      localComputerId: null,
    });
    expect(sharedBot.container.querySelector(".chat__screen")).toBeNull();
  });

  it("sends on Enter and keeps Shift+Enter for a new line", async () => {
    const sent: string[] = [];
    const screen = view({
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    flush(() => fireEvent.input(input, { target: { value: "one" } }));
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(sent).toEqual([]);

    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(sent).toEqual(["one"]));
    // The composer takes the Message it sent.
    expect(input.value).toBe("");
  });

  it("refuses an empty Message", async () => {
    const sent: string[] = [];
    const screen = view({
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });

    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));
    await Promise.resolve();
    expect(sent).toEqual([]);
    // The send action stays out of reach while there is nothing to send.
    expect(element<HTMLButtonElement>(screen.container, ".btn--primary").disabled).toBe(true);
  });

  it("attaches a file and lets it be removed", () => {
    const screen = view();
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const file = new File(["x"], "notes.txt", { type: "text/plain" });

    fireEvent.change(picker, { target: { files: [file] } });
    flush();
    expect(screen.container.querySelector(".attachment__name")?.textContent).toBe("notes");
    expect(screen.container.querySelector(".attachment__extension")?.textContent).toBe("txt");

    fireEvent.click(element(screen.container, ".attachment__remove"));
    flush();
    expect(screen.container.querySelector(".attachment")).toBeNull();
  });

  it("keeps the words that tell same-series attachments apart and their full names readable", () => {
    const screen = view();
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const chinese = "春季发布会 · 媒体邀请函（上海场）-中文渠道确认版-v3.md";
    const english = "春季发布会 · 媒体邀请函（上海场）-英文渠道确认版-v3.md";

    flush(() =>
      fireEvent.change(picker, {
        target: {
          files: [
            new File(["a"], chinese, { type: "text/markdown" }),
            new File(["bb"], english, { type: "text/markdown" }),
          ],
        },
      }),
    );

    const cards = [...screen.container.querySelectorAll<HTMLElement>(".attachment")];
    expect(cards).toHaveLength(2);
    expect(cards.map((card) => card.querySelector(".attachment__name")?.textContent)).toEqual([
      "中文渠道确认版",
      "英文渠道确认版",
    ]);
    expect(cards[0]?.querySelector(".attachment__version")?.textContent).toBe("v3");
    expect(cards[0]?.querySelector(".attachment__extension")?.textContent).toBe("md");
    expect(cards[0]?.textContent).toContain("1 B");
    // The complete real name is the control's accessible name, a touch on the
    // card reveals it in place, and no native browser tooltip replaces it.
    const first = cards[0];
    const second = cards[1];
    if (!first || !second) throw new Error("missing attachment cards");
    const open = element<HTMLButtonElement>(first, ".attachment__open");
    expect(open.getAttribute("aria-label")).toBe(`${chinese}, 1 B`);
    expect(open.getAttribute("aria-expanded")).toBe("false");
    expect(screen.container.querySelector(".attachment__full")).toBeNull();
    flush(() => fireEvent.click(open));
    expect(open.getAttribute("aria-expanded")).toBe("true");
    expect(screen.container.querySelector(".attachment__full")?.textContent).toBe(chinese);
    const remove = element<HTMLButtonElement>(second, ".attachment__remove");
    expect(remove.getAttribute("aria-label")).toBe(t("chat.attachment.remove", { name: english }));

    // Removing one sibling leaves the other with its own context and tail.
    flush(() => fireEvent.click(remove));
    const remaining = screen.container.querySelectorAll<HTMLElement>(".attachment");
    expect(remaining).toHaveLength(1);
    expect(screen.container.querySelector(".attachment__full")?.textContent).toBe(chinese);
  });

  it("keeps a Thread image's blob live through a failed send and revokes it after success", async () => {
    const originalCreate = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
    const originalRevoke = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");
    const create = vi.fn(() => "blob:thread-image");
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, value: create });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
    const naturalWidth = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockReturnValue(320);
    try {
      let outcome: "failed" | "sent" = "failed";
      const onSend = vi.fn(async () => outcome);
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        bots: [bot],
        messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
        commands: threadCommands(),
        onSend,
      });
      await waitFor(() => expect(screen.container.querySelector(".chat__reply")).toBeTruthy());
      flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".chat__reply")));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      const picker = element<HTMLInputElement>(screen.container, ".thread-view input[type=file]");
      flush(() =>
        fireEvent.change(picker, {
          target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
        }),
      );
      const preview = element<HTMLImageElement>(
        screen.container,
        ".thread-view .attachment__image",
      );
      expect(preview.src).toBe("blob:thread-image");
      expect(preview.naturalWidth).toBe(320);

      fireEvent.submit(element<HTMLFormElement>(screen.container, ".thread-view .composer"));
      await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
      expect(revoke).not.toHaveBeenCalled();
      expect(screen.container.querySelector(".thread-view .attachment__image")).toBeTruthy();

      await waitFor(() =>
        expect(screen.container.querySelector(".thread-view .attachment__image")).toBeTruthy(),
      );
      const restored = element<HTMLImageElement>(
        screen.container,
        ".thread-view .attachment__image",
      );
      expect(restored.src).toBe(preview.src);
      expect(restored.naturalWidth).toBe(320);
      expect(revoke).not.toHaveBeenCalled();

      await waitFor(() =>
        expect(screen.container.querySelector(".composer-attachments--locked")).toBeNull(),
      );
      flush();
      outcome = "sent";
      fireEvent.submit(element<HTMLFormElement>(screen.container, ".thread-view .composer"));
      await waitFor(() => expect(revoke).toHaveBeenCalledTimes(1));
      expect(revoke).toHaveBeenCalledWith("blob:thread-image");
      expect(screen.container.querySelector(".thread-view .attachment__image")).toBeNull();
      screen.unmount();
      expect(revoke).toHaveBeenCalledTimes(1);
    } finally {
      naturalWidth.mockRestore();
      if (originalCreate) Object.defineProperty(URL, "createObjectURL", originalCreate);
      else Reflect.deleteProperty(URL, "createObjectURL");
      if (originalRevoke) Object.defineProperty(URL, "revokeObjectURL", originalRevoke);
      else Reflect.deleteProperty(URL, "revokeObjectURL");
    }
  });

  it("revokes a stashed Thread image when the Group unmounts before its send settles", async () => {
    const originalCreate = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
    const originalRevoke = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:pending-image"),
    });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
    let answer!: (outcome: "sent") => void;
    try {
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        bots: [bot],
        messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
        commands: threadCommands(),
        onSend: () =>
          new Promise<"sent">((resolve) => {
            answer = resolve;
          }),
      });
      await waitFor(() => expect(screen.container.querySelector(".chat__reply")).toBeTruthy());
      flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".chat__reply")));
      await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
      flush(() =>
        fireEvent.change(
          element<HTMLInputElement>(screen.container, ".thread-view input[type=file]"),
          {
            target: { files: [new File(["x"], "pending.png", { type: "image/png" })] },
          },
        ),
      );
      fireEvent.submit(element<HTMLFormElement>(screen.container, ".thread-view .composer"));
      await waitFor(() =>
        expect(screen.container.querySelector(".composer-attachments--locked")).toBeTruthy(),
      );
      expect(screen.container.querySelector(".thread-view .attachment__image")).toBeTruthy();

      screen.unmount();
      expect(revoke).toHaveBeenCalledTimes(1);
      expect(revoke).toHaveBeenCalledWith("blob:pending-image");
      answer("sent");
      for (let turn = 0; turn < 6; turn += 1) await Promise.resolve();
      expect(revoke).toHaveBeenCalledTimes(1);
    } finally {
      if (originalCreate) Object.defineProperty(URL, "createObjectURL", originalCreate);
      else Reflect.deleteProperty(URL, "createObjectURL");
      if (originalRevoke) Object.defineProperty(URL, "revokeObjectURL", originalRevoke);
      else Reflect.deleteProperty(URL, "revokeObjectURL");
    }
  });

  it("quietly notes when a text-only model may not understand attached images", () => {
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: modelChoices,
      providers: modelProviders,
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const image = new File(["x"], "photo.png", { type: "image/png" });
    flush(() => fireEvent.change(picker, { target: { files: [image] } }));
    expect(screen.container.textContent).toContain("This model works with text only");
    // The note is gentle and never blocks the send.
    expect(element<HTMLButtonElement>(screen.container, ".composer__send").disabled).toBe(false);
  });

  it("omits the image note for a model that reads images", () => {
    const vision = [{ ...chatModel("m1", "Vision"), reads_images: true }];
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: vision,
      providers: modelProviders,
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).not.toContain("This model works with text only");
  });

  it("opens the Model chooser from the text-only image note", () => {
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: modelChoices,
      providers: modelProviders,
      onBotModel: vi.fn(async () => true),
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    const switchModel = element<HTMLButtonElement>(screen.container, ".composer__switch-model");
    expect(switchModel.textContent).toBe("Switch model");
    flush(() => fireEvent.click(switchModel));
    const modelPicker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!modelPicker) throw new Error("the Model chooser did not open");
    expect(modelPicker.textContent).toContain("GPT-4o");
  });

  it("offers Model settings directly when an unknown-metadata model receives an image", () => {
    const onOpenModelsSettings = vi.fn();
    const customModel: Model = {
      ...chatModel("m-alias", "my-custom"),
      scope: "space",
      source: { kind: "fallback" as const },
      metadata_unavailable: true,
      field_sources: {
        context_limit: "fallback",
        max_output: "fallback",
        reads_images: "fallback",
        tools: "fallback",
        thinking: "fallback",
        pricing: "unpriced",
      },
    };
    const screen = view({
      bot: { ...bot, model: "m-alias" },
      models: [customModel],
      providers: [
        {
          id: "p1",
          protocol: "openai_responses",
          base_url: "http://127.0.0.1:17840/v1",
          vendor: null,
        },
      ],
      onOpenModelsSettings,
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).toContain("specs are unknown");
    const settingsBtn = screen.getByRole("button", { name: "Model settings" });
    flush(() => fireEvent.click(settingsBtn));
    expect(onOpenModelsSettings).toHaveBeenCalledWith("m-alias", "space");
  });

  it("keeps the text-only notice when reads_images was stated even if other fields remain fallback", () => {
    const partialModel: Model = {
      ...chatModel("m-partial", "partial-model"),
      source: { kind: "fallback" as const },
      metadata_unavailable: true,
      field_sources: {
        context_limit: "fallback",
        max_output: "fallback",
        reads_images: "custom",
        tools: "fallback",
        thinking: "fallback",
        pricing: "unpriced",
      },
    };
    const screen = view({
      bot: { ...bot, model: "m-partial" },
      models: [partialModel],
      providers: [
        {
          id: "p1",
          protocol: "openai_responses",
          base_url: "http://127.0.0.1:17840/v1",
          vendor: null,
        },
      ],
      onOpenModelsSettings: vi.fn(),
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).toContain("This model works with text only");
    expect(screen.queryByRole("button", { name: "Model settings" })).toBeNull();
  });

  it("hides the switch-model button for a shared Bot the reader cannot change", () => {
    const screen = view({
      bot: { ...bot, owner: "u2", model: "m1" },
      models: modelChoices,
      providers: modelProviders,
      onBotModel: vi.fn(async () => true),
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).toContain("This model works with text only");
    expect(screen.container.querySelector(".composer__switch-model")).toBeNull();
  });

  it("warns when attaching an image in a Group whose member Bot uses a text-only Model", () => {
    const textBot = { ...bot, id: "b-text", name: "TextBot", model: "m1" };
    const visionBot = { ...bot, id: "b-vision", name: "VisionBot", model: "m2" };
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Teachers",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "b-text" }, role: "post" },
        { member: { kind: "bot", id: "b-vision" }, role: "post" },
      ],
      status: "idle",
      active_runs: [],
    };
    const screen = view({
      group,
      bots: [textBot, visionBot],
      models: modelChoices,
      providers: modelProviders,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@TextBot please grade this" } }));
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "essay.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.querySelector(".composer__image-warning")).not.toBeNull();
    expect(screen.container.textContent).toContain("TextBot uses a text-only model");
  });

  it("ties the visually hidden keyboard hint to the field", () => {
    const screen = view();
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const describedBy = input.getAttribute("aria-describedby");
    expect(describedBy).toBeTruthy();
    const hint = element<HTMLElement>(screen.container, `#${describedBy}`);
    expect(hint.classList.contains("composer__hint")).toBe(true);
    // The shared .sr-only class owns the visually hidden shape.
    expect(hint.classList.contains("sr-only")).toBe(true);
    expect(hint.textContent).toBe("Enter to send · Shift+Enter for a new line");
    // The field states its name explicitly instead of relying on placeholder.
    expect(input.getAttribute("aria-label")).toBeTruthy();
    expect(input.getAttribute("aria-label")).toBe(input.getAttribute("placeholder"));
  });

  it("keeps an open Model chooser across a save and returns from the effort layer", async () => {
    // The page answers a save by replacing both the Bot and the Model list.
    // The chooser stays the same mounted surface, so the reader can pick a
    // thinking level right after choosing the Model.
    const [currentBot, setCurrentBot] = createSignal<Bot>({ ...bot, model: "m1" });
    const [currentModels, setCurrentModels] = createSignal(modelChoices);
    const onBotModel = vi.fn(async (model: string | null, thinking: ThinkingLevel | null) => {
      setCurrentBot({ ...bot, model, thinking });
      setCurrentModels((known) => known.map((entry) => ({ ...entry })));
      return true;
    });
    const screen = view({
      bot: currentBot,
      models: currentModels,
      providers: modelProviders,
      onBotModel,
    });
    const trigger = screen.getByRole("button", { name: /Model GPT-5/ });
    flush(() => fireEvent.click(trigger));

    const picker = () => document.querySelector<HTMLElement>(".bot-model__picker");
    const row = (name: string) => {
      const found = [
        ...(picker()?.querySelectorAll<HTMLLabelElement>(".bot-model__row") ?? []),
      ].find((entry) => entry.querySelector(".bot-model__name")?.textContent === name);
      if (!found) throw new Error(`no ${name} row`);
      return found;
    };
    flush(() =>
      fireEvent.click(row("GPT-4o").querySelector('input[type="radio"]') as HTMLInputElement),
    );
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m2", null));
    expect(trigger.isConnected).toBe(true);
    expect(document.querySelectorAll(".chat-model").length).toBe(1);
    expect(picker()).not.toBeNull();
    expect(trigger.textContent).toContain("GPT-4o");

    // Four real levels do not fit the short segmented bar: the main list
    // carries one Thinking row naming the resolved default, and the levels
    // live one layer down in the same surface.
    expect(picker()?.querySelector(".bot-model__segmented")).toBeNull();
    const think = picker()?.querySelector<HTMLButtonElement>(".bot-model__think");
    if (!think) throw new Error("no Thinking row");
    expect(think.textContent).toContain("Thinking");
    expect(think.textContent).toContain("Default · Medium");
    flush(() => fireEvent.click(think));
    const highRow = [
      ...(picker()?.querySelectorAll<HTMLLabelElement>(
        ".bot-model__list--levels .bot-model__row",
      ) ?? []),
    ].find((row) => row.querySelector(".bot-model__name")?.textContent === "High");
    if (!highRow) throw new Error("no High level");
    const high = highRow.querySelector<HTMLInputElement>('input[type="radio"]');
    if (!high) throw new Error("no High radio");
    // The write settles before the levels take another choice.
    await waitFor(() => expect(high.disabled).toBe(false));
    flush(() => fireEvent.click(high));
    await waitFor(() => expect(onBotModel).toHaveBeenLastCalledWith("m2", "high"));
    // Choosing a level returns to the Model list in the same surface.
    await waitFor(() => expect(picker()?.querySelector(".bot-model__list--levels")).toBeNull());
    expect(picker()?.querySelector(".bot-model__list--models")).toBeTruthy();
  });

  it("shows a refused Model save above the composer pill, never inside it", async () => {
    const onBotModel = vi.fn(async () => false);
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: modelChoices,
      providers: modelProviders,
      onBotModel,
    });
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Model GPT-5/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [...picker.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o",
    );
    if (!row) throw new Error("no GPT-4o row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));

    const alert = await waitFor(() =>
      element<HTMLElement>(screen.container, ".chat-model__error[role='alert']"),
    );
    expect(alert.textContent).toContain("did not save");
    const pill = element<HTMLElement>(screen.container, ".composer__pill");
    expect(pill.contains(alert)).toBe(false);
    expect(alert.compareDocumentPosition(pill) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // The single-line pill still holds only its own controls.
    expect(pill.querySelector(".chat-model__error")).toBeNull();
    expect(pill.textContent).not.toContain("did not save");
  });

  it("shows only Choose model and keeps the draft editable when another Model can be chosen", async () => {
    const onSend = vi.fn(async () => "sent" as const);
    const onBotModel = vi.fn(async () => true);
    const onBotSettings = vi.fn();
    const disabledDefault = {
      ...chatModel("m1", "GPT-5", true),
      overrides: { enabled: false },
    };
    const models = [disabledDefault, chatModel("m2", "GPT-4o")];
    const screen = view({
      bot: { ...bot, model: null, model_name: "Atlas" },
      models,
      providers: modelProviders,
      onSend,
      onBotModel,
      onBotSettings,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    // The Bot still follows a default that cannot run, and no choice was made
    // for the reader. The timeline stays quiet: the capsule is the one action.
    const trigger = await waitFor(() => screen.getByRole("button", { name: "Choose model" }));
    expect(trigger.classList.contains("bot-model__trigger--choose")).toBe(true);
    expect(screen.container.querySelector(".chat-onboarding")).toBeNull();
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(screen.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(screen.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    expect(onBotModel).not.toHaveBeenCalled();
    expect(input.disabled).toBe(false);

    flush(() => fireEvent.input(input, { target: { value: "keep this draft" } }));
    expect(input.value).toBe("keep this draft");

    // Sending only opens the chooser: no request, no upload, no cleared draft.
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    expect(onSend).not.toHaveBeenCalled();
    expect(input.value).toBe("keep this draft");
    expect(onBotSettings).not.toHaveBeenCalled();
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    // With no usable default, there is no follow switch to turn on falsely.
    expect(picker?.querySelector(".bot-model__setting .switch__input")).toBeNull();
    expect(picker?.textContent).not.toContain("GPT-5");
    expect(picker?.textContent).toContain("GPT-4o");

    // Closing the chooser returns to the same editable draft.
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeNull());
    expect(input.value).toBe("keep this draft");
    expect(input.disabled).toBe(false);
    // Enter on the draft opens the chooser too and sends nothing.
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    expect(onSend).not.toHaveBeenCalled();
    expect(input.value).toBe("keep this draft");
  });

  it("sends only after the reader chooses another Model and presses send", async () => {
    const [currentBot, setCurrentBot] = createSignal<Bot>({
      ...bot,
      model: "m-gone",
      model_name: "Atlas",
    });
    const onSend = vi.fn(async (_text: string) => "sent" as const);
    const onBotModel = vi.fn(async (model: string | null, thinking: ThinkingLevel | null) => {
      setCurrentBot({ ...bot, model, thinking });
      return true;
    });
    const screen = view({
      bot: currentBot,
      models: modelChoices,
      providers: modelProviders,
      onSend,
      onBotModel,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    await waitFor(() => expect(screen.getByRole("button", { name: "Choose model" })).toBeTruthy());
    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("the Model chooser did not open");
    expect(onSend).not.toHaveBeenCalled();
    expect(onBotModel).not.toHaveBeenCalled();

    const row = [
      ...picker.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
    ].find((entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o");
    if (!row) throw new Error("no GPT-4o row");
    // The save answers and the page replaces the Bot it holds.
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m2", null));
    // Choosing alone sends nothing; the chooser stays open.
    expect(onSend).not.toHaveBeenCalled();
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    // Closing and pressing send explicitly now sends the unchanged draft.
    const trigger = screen.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
    if (!trigger) throw new Error("no Model trigger");
    await waitFor(() => expect(trigger.disabled).toBe(false));
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeNull());
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    expect(onSend.mock.calls[0]?.[0]).toBe("hello");
  });

  it("does not treat a still-loading Model list as ready to send", async () => {
    const sent: string[] = [];
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const screen = view({
      models,
      providers: modelProviders,
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    // Loading is not an empty Space and shows no onboarding card; the draft
    // stays editable while the composer refuses to send.
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(input.disabled).toBe(false);
    flush(() => fireEvent.input(input, { target: { value: "wait for ready" } }));
    fireEvent.keyDown(input, { key: "Enter" });
    await Promise.resolve();
    expect(sent).toEqual([]);
    expect(input.value).toBe("wait for ready");
    expect(element<HTMLButtonElement>(screen.container, ".composer__send").disabled).toBe(true);

    flush(() => setModels(modelChoices));
    await waitFor(() =>
      expect(element<HTMLButtonElement>(screen.container, ".composer__send").disabled).toBe(false),
    );
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(sent).toEqual(["wait for ready"]));
  });

  it("segments up to three thinking levels beside Default and hides them for a quiet Model", async () => {
    const levels = {
      ...chatModel("m1", "GPT-5", true),
      thinking: {
        levels: (["low", "medium", "high"] as ThinkingLevel[]).map((level) => ({
          level,
          api: level,
        })),
      },
    };
    const quietModel = { ...chatModel("m2", "Plain"), thinks: false, thinking: null };
    const onBotModel = vi.fn(async () => true);
    const [currentBot, setCurrentBot] = createSignal<Bot>({ ...bot, model: "m1" });
    const screen = view({
      bot: currentBot,
      models: [levels, quietModel],
      providers: modelProviders,
      onBotModel,
    });
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Model GPT-5/ })));
    const picker = () => document.querySelector<HTMLElement>(".bot-model__picker");
    const items = () =>
      [
        ...(picker()?.querySelectorAll<HTMLButtonElement>(
          ".bot-model__segmented .segmented__item",
        ) ?? []),
      ].map((item) => item.textContent?.trim());
    expect(items()).toEqual(["Default", "Low", "Medium", "High"]);
    const high = [
      ...(picker()?.querySelectorAll<HTMLButtonElement>(".bot-model__segmented .segmented__item") ??
        []),
    ].find((item) => item.textContent?.trim() === "High");
    if (!high) throw new Error("no High segment");
    flush(() => fireEvent.click(high));
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m1", "high"));

    // A Model that does not think has no thinking section at all.
    flush(() => setCurrentBot({ ...bot, model: "m2" }));
    await waitFor(() => expect(picker()?.querySelector(".bot-model__thinking")).toBeNull());
    expect(picker()?.querySelector(".bot-model__think")).toBeNull();
    expect(picker()?.querySelector(".bot-model__segmented")).toBeNull();
  });

  it("keeps the Message when the send fails", async () => {
    const screen = view({ onSend: async () => "failed" });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    flush(() => fireEvent.input(input, { target: { value: "keep me" } }));
    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));
    await waitFor(() => expect(input.value).toBe("keep me"));
  });

  it("sends a Group mention in place without opening a Thread", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const routes: (MessageRoute | undefined)[] = [];
    const screen = view({
      group,
      bots: [bot],
      messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
      onSend: async (_text, _file, route) => {
        routes.push(route);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    expect(screen.container.querySelector(".composer__mention")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const mention = [...screen.container.querySelectorAll<HTMLButtonElement>(".mention__row")].find(
      (candidate) => candidate.textContent?.includes("Scout"),
    );
    if (!mention) throw new Error("no Scout mention in the Group composer");
    flush(() => fireEvent.click(mention));
    expect(input.value).toBe("@Scout ");

    flush(() => fireEvent.input(input, { target: { value: "@Scout hello" } }));
    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));

    await waitFor(() => expect(routes).toHaveLength(1));
    expect(routes[0]).toEqual({ mentions: ["b1"], allBots: false, replyTo: null });
    expect(screen.container.querySelector(".thread-view")).toBeNull();
  });

  it("keeps a Group able to send while the Model list has not loaded", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const sent: string[] = [];
    const screen = view({
      group,
      bots: [bot],
      models: undefined,
      providers: modelProviders,
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "hello group" } }));
    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));
    await waitFor(() => expect(sent).toEqual(["hello group"]));
  });

  it("opens a Thread with its composer focused from a Group reply icon", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const screen = view({
      group,
      bots: [bot],
      messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
    });

    const reply = element<HTMLButtonElement>(screen.container, ".chat__reply");
    expect(reply.textContent).toBe("");
    expect(reply.getAttribute("aria-label")).toBe("Reply to Scout");
    flush(() => fireEvent.click(reply));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).not.toBeNull());
    await waitFor(() =>
      expect(document.activeElement?.classList.contains("composer__input")).toBe(true),
    );

    // An open desktop Group Thread exposes the shared vertical resizer,
    // persists the resized workspace width, and restores it after wide mode.
    const resizer = screen.getByRole("separator", { name: "Thread width" });
    expect(resizer.getAttribute("aria-controls")).toBe("thread-pane");
    const initial = Number(resizer.getAttribute("aria-valuenow"));
    flush(() => fireEvent.keyDown(resizer, { key: "ArrowLeft", shiftKey: true }));
    expect(Number(resizer.getAttribute("aria-valuenow"))).toBe(initial + 32);
    expect(JSON.parse(localStorage.getItem("neha.pane-widths.v1") ?? "{}")).toMatchObject({
      workspace: initial + 32,
    });

    flush(() => fireEvent.click(screen.getByRole("button", { name: t("group.thread.expand") })));
    expect(screen.queryByRole("separator", { name: "Thread width" })).toBeNull();
    const [beside] = screen.getAllByRole("button", { name: t("group.thread.besideAria") });
    if (!beside) throw new Error("missing beside layout toggle");
    flush(() => fireEvent.click(beside));
    const restored = screen.getByRole("separator", { name: "Thread width" });
    expect(Number(restored.getAttribute("aria-valuenow"))).toBe(initial + 32);
  });

  it("stays live while a Run works, with no mode control", () => {
    const screen = view({ busy: true, status: "working", canStop: true });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    expect(input.disabled).toBe(false);
    expect(element<HTMLButtonElement>(screen.container, ".composer__attach").disabled).toBe(false);
    expect(screen.container.querySelector(".composer__mode")).toBeNull();
    expect(screen.container.querySelector(".composer__pending")).toBeNull();
    // A working Run offers Stop in the empty composer; the jobline names the
    // work without a second control or a separator, and the header keeps none.
    expect(screen.container.querySelector(".chat__job-stop")).toBeNull();
    expect(screen.container.querySelector(".chat__job-pipe")).toBeNull();
    expect(screen.container.querySelector(".chat__head .chat__stop")).toBeNull();
    const stop = element<HTMLButtonElement>(screen.container, ".composer__send");
    expect(stop.classList.contains("composer__primary")).toBe(true);
    expect(stop.classList.contains("composer__stop")).toBe(true);
    expect(stop.textContent?.trim()).toBe("");
    expect(stop.getAttribute("aria-label")).toBe(t("chat.stop.aria", { name: "Scout" }));
    expect(stop.querySelector(".composer__stop-icon use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-stop",
    );
    expect(stop.disabled).toBe(false);
  });

  it("uses the same working control for text, a File alone, and Stop", async () => {
    const onSend = vi.fn<ChatViewProps["onSend"]>().mockResolvedValue("sent");
    const onStop = vi.fn();
    const screen = view({ busy: true, status: "working", canStop: true, onSend, onStop });
    const action = element<HTMLButtonElement>(screen.container, ".composer__send");
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const stop = t("chat.stop.aria", { name: "Scout" });
    flush(() => fireEvent.input(input, { target: { value: " \n\t " } }));
    expect(action.getAttribute("aria-label")).toBe(stop);
    expect(action.type).toBe("button");

    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    expect(action.type).toBe("submit");
    expect(action.getAttribute("aria-label")).toBe(t("chat.send"));
    expect(action.textContent).toBe("");
    flush(() => fireEvent.click(action, { detail: 1 }));
    expect(onSend.mock.calls[0]?.[0]).toBe("hello");
    expect(action.getAttribute("aria-label")).toBe(stop);
    flush(() => fireEvent.click(action, { detail: 2 }));
    expect(onStop).not.toHaveBeenCalled();

    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    flush(() => fireEvent.change(picker, { target: { files: [file] } }));
    expect(action.getAttribute("aria-label")).toBe(t("chat.send"));
    flush(() => fireEvent.click(action));
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(2));
    expect(onSend.mock.calls[1]?.[0]).toBe("");
    expect(onSend.mock.calls[1]?.[1]).toEqual([file]);
    expect(action.getAttribute("aria-label")).toBe(stop);
    flush(() => fireEvent.click(action, { detail: 1 }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("does not reinterpret Enter, composition or a held press as Stop", async () => {
    const onSend = vi.fn<ChatViewProps["onSend"]>().mockResolvedValue("sent");
    const onStop = vi.fn();
    const screen = view({ busy: true, status: "working", canStop: true, onSend, onStop });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const action = element<HTMLButtonElement>(screen.container, ".composer__send");

    fireEvent.keyDown(input, { key: "Enter" });
    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    fireEvent.pointerDown(action);
    // Focusing the draft can blur the button while the pointer stays down.
    fireEvent.focusOut(action, { relatedTarget: input });
    flush(() => fireEvent.input(input, { target: { value: "   " } }));
    flush(() => fireEvent.click(action, { detail: 1 }));
    fireEvent.keyDown(input, { key: "Enter" });

    flush(() => fireEvent.input(input, { target: { value: "ni hao" } }));
    flush(() => fireEvent.compositionStart(input));
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
    fireEvent.pointerDown(action);
    flush(() => fireEvent.compositionEnd(input));
    flush(() => fireEvent.click(action, { detail: 1 }));
    expect(onSend).not.toHaveBeenCalled();
    expect(onStop).not.toHaveBeenCalled();
    flush(() => fireEvent.input(input, { target: { value: "你好" } }));
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(onSend.mock.calls[0]?.[0]).toBe("你好");
    expect(onStop).not.toHaveBeenCalled();

    // A pointer dragged away without a click cannot swallow a later
    // activation by assistive technology.
    flush(() => fireEvent.input(input, { target: { value: "unused" } }));
    fireEvent.pointerDown(action);
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    flush(() => fireEvent.click(action, { detail: 0 }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("shows Stop only while the followed Run can be stopped", () => {
    const idle = view({ status: "idle" });
    expect(idle.container.querySelector(".chat__job-stop")).toBeNull();
    expect(idle.container.querySelector(".chat__live")).toBeNull();
    expect(idle.container.querySelector(".composer__send.composer__stop")).toBeNull();

    // A Run in the queue has done nothing yet, so the control it does not show
    // is the one it must not offer.
    const queued = view({ status: "working", busy: true });
    expect(queued.container.querySelector(".chat__job-stop")).toBeNull();
    expect(queued.container.querySelector(".chat__live")).toBeNull();
    expect(queued.container.querySelector(".composer__send.composer__stop")).toBeNull();

    const running = view({ status: "working", busy: true, canStop: true });
    expect(running.container.querySelector(".composer__send.composer__stop")).toBeTruthy();
    expect(running.container.querySelector(".chat__job-stop")).toBeNull();
    expect(running.container.querySelector(".chat__head .chat__stop")).toBeNull();
    running.unmount();

    // A waiting Run keeps its jobline Stop and names the queue on the
    // composer's disabled end control.
    const waiting = view({ status: "waiting", busy: true, canStop: true });
    expect(waiting.container.querySelector(".composer__send.composer__stop")).toBeNull();
    expect(element<HTMLButtonElement>(waiting.container, ".composer__send").textContent).toBe(
      "Queue",
    );
    expect(waiting.container.querySelector(".chat__job-stop")).toBeTruthy();
    expect(waiting.container.querySelector(".chat__head .chat__stop")).toBeNull();
  });

  it("sends the followed Run's stop once, and says it is stopping", () => {
    let stops = 0;
    const screen = view({
      status: "working",
      busy: true,
      canStop: true,
      onStop: () => {
        stops += 1;
      },
    });
    fireEvent.click(element(screen.container, ".composer__send"));
    expect(stops).toBe(1);

    // A stop on its way takes no second press.
    screen.unmount();
    const stopping = view({
      status: "working",
      busy: true,
      canStop: true,
      stopping: true,
      onStop: () => {
        stops += 1;
      },
    });
    const stop = element<HTMLButtonElement>(stopping.container, ".composer__send");
    expect(stop.classList.contains("composer__stop")).toBe(true);
    expect(stop.getAttribute("aria-label")).toBe(t("chat.stopping"));
    expect(stop.getAttribute("aria-busy")).toBe("true");
    expect(stop.disabled).toBe(true);
    fireEvent.click(stop);
    expect(stops).toBe(1);
  });

  it("jumps from the gray approval work row to the waiting Card and keeps one Stop", async () => {
    let openedRun: string | null = null;
    const request: Message = {
      ...message("write it", "user", "2026-01-01T09:00:00.000Z", "m1"),
      run: "r1",
    };
    const screen = view({
      status: "waiting",
      busy: true,
      canStop: true,
      approvals: [firstUse],
      messages: [request],
      onOpenRun: (run) => {
        openedRun = run;
      },
    });
    const head = screen.getByRole<HTMLButtonElement>("button", {
      name: /Approval needed/,
    });
    expect(head.textContent).toContain("Approval needed");
    expect(screen.container.querySelectorAll(".chat__stop")).toHaveLength(1);
    expect(screen.container.querySelector(".chat__head .chat__stop")).toBeNull();
    flush(() => fireEvent.click(head));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a1"));
    expect(openedRun).toBeNull();
  });

  it("opens Run details from the jobline's expanded work", () => {
    let openedRun: string | null = null;
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 7,
      actions: [
        {
          step: 1,
          action: "act1",
          tool: "shell",
          status: "succeeded",
          error: null,
          image: null,
          computer: null,
        } as RunActivity["actions"][number],
      ],
      files: [],
      error: null,
      usage: null,
    };
    const request: Message = {
      ...message("work", "user", "2026-01-01T09:00:00.000Z", "m1"),
      run: "r1",
    };
    const screen = view({
      activity,
      messages: [request],
      busy: true,
      status: "working",
      canStop: true,
      onOpenRun: (run) => {
        openedRun = run;
      },
    });
    expect(
      element<HTMLButtonElement>(screen.container, ".composer__send.composer__stop"),
    ).toBeTruthy();
    expect(screen.container.querySelector(".chat__job-stop")).toBeNull();
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".activity__head")));
    const full = element<HTMLButtonElement>(screen.container, ".activity__view-full");
    expect(full.textContent).toContain("View full process");
    flush(() => fireEvent.click(full));
    expect(openedRun).toBe("r1");
  });

  it("keeps the Group main stream quiet without Stop in the header or live strip", () => {
    const screen = view({
      group: testGroup(),
      bots: [bot],
      status: "working",
      busy: true,
      canStop: true,
    });
    expect(screen.container.querySelector(".chat__head .chat__stop")).toBeNull();
    expect(screen.container.querySelector(".chat__live")).toBeNull();
    expect(screen.container.querySelectorAll(".chat__stop")).toHaveLength(0);
  });

  it("keeps a Group quiet while activity snapshots are present", () => {
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 2,
      actions: [],
      files: [],
      error: null,
      usage: null,
    };
    const screen = view({
      group: testGroup(),
      bots: [bot],
      status: "working",
      busy: true,
      canStop: true,
      activities: [activity],
    });
    expect(screen.container.querySelector(".chat__head .chat__stop")).toBeNull();
    expect(screen.container.querySelector(".chat__live")).toBeNull();
    expect(screen.container.querySelectorAll(".chat__stop")).toHaveLength(0);
    expect(screen.container.querySelector('[data-run="r1"]')).toBeNull();
  });

  it("leaves Question and credential waits to their own Cards without a duplicate jobline", () => {
    const question: QuestionView = {
      question: "q1",
      answer: null,
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    };
    const asked = view({ status: "idle", questions: { q1: question } });
    expect(asked.container.querySelector("[data-jobline]")).toBeNull();
    expect(asked.container.querySelector("[data-chat-live]")).toBeNull();

    const request: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "API_KEY",
      label: "Server key",
      purpose: "call the server",
      saved: false,
      declined: false,
    };
    const waiting = view({ status: "idle", credentials: [request] });
    expect(waiting.container.querySelector("[data-jobline]")).toBeNull();
    expect(waiting.container.querySelector("[data-chat-live]")).toBeNull();
  });

  it("turns the Chat send control into Answer only for a foreground User Run's Question", () => {
    const question: QuestionView = {
      question: "q1",
      answer: null,
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    };
    const background = view({
      questions: { q1: question },
      runOriginOf: () => "automation",
    });
    expect(
      background.getByRole("textbox", { name: t("chat.placeholder", { name: bot.name }) }),
    ).toBeTruthy();
    expect(background.getByRole("button", { name: t("chat.send") })).toBeTruthy();

    const foreground = view({
      questions: { q1: question },
      runOriginOf: () => "user",
    });
    expect(
      foreground.getByRole("textbox", {
        name: t("chat.placeholder.question", { name: bot.name }),
      }),
    ).toBeTruthy();
    expect(foreground.getByRole("button", { name: t("chat.composer.answer") })).toBeTruthy();
  });

  it("shows a work row without Stop when the reader cannot stop, and a retryable stop alert", async () => {
    const retry = vi.fn();
    const blocked = view({
      background: [
        {
          subagent: "s1",
          title: "Research",
          status: "running",
          run: "sub1",
          can_stop: false,
        },
      ],
      canStopWork: false,
    });
    const row = element<HTMLElement>(blocked.container, '[data-jobline="work"]');
    expect(row.textContent).toContain("Working…");
    expect(row.querySelector("button")).toBeNull();
    expect(blocked.container.querySelector('[role="alert"]')).toBeNull();

    const failed = view({
      background: [
        {
          subagent: "s1",
          title: "Research",
          status: "running",
          run: "sub1",
          can_stop: true,
        },
      ],
      canStopWork: true,
      workStopError: "partial",
      onRetryWorkStop: retry,
    });
    const alert = failed.getByRole("alert");
    expect(alert.getAttribute("role")).toBe("alert");
    expect(alert.textContent).toContain("Some work could not be stopped.");
    const retryButton = alert.querySelector<HTMLButtonElement>("button");
    if (!retryButton) throw new Error("no Retry button");
    expect(retryButton.textContent).toBe("Try again");
    flush(() => fireEvent.click(retryButton));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it("keeps Stop and a short Run-details entry on the jobline during a voice conversation", async () => {
    const [status, setStatus] = createSignal<ChatStatus>("idle");
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const [messages, setMessages] = createSignal<Message[]>([]);
    const openedRuns: string[] = [];
    const { screen } = await openVoiceChat({
      status,
      approvals,
      messages,
      canStop: true,
      onOpenRun: (run) => {
        openedRuns.push(run);
      },
    });

    flush(() => setStatus("working"));
    await waitFor(() =>
      expect(element<HTMLButtonElement>(screen.container, ".chat__job-stop")).toBeTruthy(),
    );
    const workRow = element<HTMLElement>(screen.container, ".chat__jobline");
    expect(workRow.textContent).not.toContain("Working");
    expect(workRow.textContent).not.toContain("Thinking");
    expect(element<HTMLButtonElement>(screen.container, ".chat__job-stop")).toBeTruthy();

    const request: Message = {
      ...message("write it", "user", "2026-01-01T09:00:00.000Z", "m1"),
      run: "r1",
    };
    flush(() => {
      setMessages([request]);
      setApprovals([firstUse]);
      setStatus("waiting");
    });
    await waitFor(() =>
      expect(element<HTMLElement>(screen.container, ".chat__job-head").textContent).toContain(
        "View process",
      ),
    );
    const head = element<HTMLElement>(screen.container, ".chat__job-head");
    expect(head.textContent).not.toContain("Waiting");
    expect(screen.container.querySelector(".composer__pending")).toBeNull();
    flush(() => fireEvent.click(head));
    expect(openedRuns).toEqual(["r1"]);
    expect(
      element<HTMLButtonElement>(screen.container, ".chat__job-stop").closest(".chat__live"),
    ).toBeTruthy();
  });

  it("allows a spoken Question answer only while it is the sole waiting item", async () => {
    const [questions, setQuestions] = createSignal<Record<string, QuestionView>>({});
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const { screen, callbacks } = await openVoiceChat({
      questions,
      approvals,
    });
    const question: QuestionView = {
      question: "q1",
      answer: null,
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    };
    flush(() => {
      setQuestions({ q1: question });
      callbacks?.onWaiting?.({ kind: "question", summary: "Pick one" });
      callbacks?.onPhase?.("waiting");
      callbacks?.onMode?.("push_to_talk");
    });
    const talk = () => screen.getByRole<HTMLButtonElement>("button", { name: "Hold to talk" });
    expect(talk().disabled).toBe(false);
    expect(screen.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      t("chatActions.voiceDock.answerAloudHint"),
    );

    // A second wait (an Approval) makes the Question ineligible for a spoken
    // answer; the Dock points at the card instead.
    flush(() => setApprovals([firstUse]));
    await waitFor(() =>
      expect(screen.container.querySelector(".voice-dock__hint")?.textContent).toBe(
        t("chatActions.voiceDock.answerSoleHint"),
      ),
    );
    expect(talk().disabled).toBe(true);
  });

  it("never guesses which of two concurrent Approvals the voice wait means", async () => {
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const { screen, callbacks } = await openVoiceChat({ approvals });
    const second = { ...firstUse, approval: "a2", run: "r2" };
    flush(() => {
      setApprovals([firstUse]);
      callbacks?.onWaiting?.({ kind: "approval", summary: "Approve the write" });
      callbacks?.onPhase?.("waiting");
    });
    const jump = await screen.findByRole("button", { name: "View card" });
    jump.focus();
    flush(() => setApprovals([firstUse, second]));
    expect(screen.queryByRole("button", { name: "View card" })).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(element(screen.container, ".voice-dock")),
    );
    flush(() => setApprovals([second]));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "View card" })));
    await waitFor(() =>
      expect(document.activeElement).toBe(element(screen.container, '[data-approval="a2"]')),
    );
  });

  it("shows the Dock's jump only when a waiting Card's actions are out of view", async () => {
    const [status, setStatus] = createSignal<ChatStatus>("idle");
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const { screen, callbacks } = await openVoiceChat({
      status,
      approvals,
      messages: [
        {
          ...message("write it", "user", "2026-01-01T09:00:00.000Z", "m1"),
          run: "r1",
        },
      ],
    });

    flush(() => {
      setStatus("waiting");
      setApprovals([firstUse]);
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-approval="a1"]')).not.toBeNull(),
    );
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    installStreamLayout(stream, {
      scrollTop: 0,
      scrollHeight: 1000,
      clientHeight: 400,
      tops: {},
    });
    const card = element<HTMLElement>(screen.container, '[data-approval="a1"]');
    const actions = element<HTMLElement>(card, ".approval__actions");
    let actionTop = 700;
    actions.getBoundingClientRect = () =>
      ({
        top: actionTop,
        bottom: actionTop + 40,
        left: 0,
        right: 500,
        width: 500,
        height: 40,
        x: 0,
        y: actionTop,
        toJSON: () => ({}),
      }) as DOMRect;

    flush(() => {
      callbacks?.onWaiting?.({ kind: "approval", summary: "Approve the write" });
      callbacks?.onPhase?.("waiting");
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "View card" })).toBeTruthy());

    const scrolled: Element[] = [];
    const restore = mockScrollIntoView((target) => scrolled.push(target));
    try {
      flush(() => fireEvent.click(screen.getByRole("button", { name: "View card" })));
      await waitFor(() => expect(document.activeElement).toBe(card));
      expect(scrolled).toContain(actions);
      expect(document.activeElement?.classList.contains("btn")).toBe(false);

      actionTop = 100;
      fireEvent.scroll(stream);
      await waitFor(() => expect(screen.queryByRole("button", { name: "View card" })).toBeNull());
    } finally {
      restore();
    }
  });

  it("keeps the read-failed retry Banner while the composer owns an upload error", async () => {
    const retry = vi.fn();
    const screen = view({
      error: "The file could not be uploaded. Try again.",
      readFailed: true,
      onRetryWorkspace: retry,
      onSend: async () => "failed",
    });
    const fileInput = element<HTMLInputElement>(screen.container, 'input[type="file"]');
    flush(() =>
      fireEvent.change(fileInput, {
        target: { files: [new File(["x"], "notes.txt", { type: "text/plain" })] },
      }),
    );
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));

    await waitFor(() => expect(element(screen.container, ".composer__failure")).toBeTruthy());
    const banner = await waitFor(() => element<HTMLElement>(screen.container, ".banner--inchat"));
    expect(banner.textContent).toContain("This refresh did not finish.");
    expect(banner.textContent).toContain("Try again");
    expect(screen.container.querySelector(".composer__retry")).toBeTruthy();
  });

  it("names the Bot and the wait in one quiet header line", () => {
    // The reference's header carries the identity and the state marks alone;
    // the Computer kind and its online state live in the Bot's details panel
    // and the Computer panel.
    const screen = view({
      status: "waiting",
      approvals: [firstUse],
      attentionEntries: [
        {
          kind: "approval",
          approval: { ...firstUse, acting: "u1" } as never,
          conversation: { id: "h1" } as never,
          conversationId: "h1",
          bot: "b1",
          botName: "Scout",
          detail: "run",
          waitingOn: "u1",
        },
      ],
    });
    const header = element(screen.container, ".chat__head").textContent ?? "";
    expect(header).toContain("Scout");
    expect(header).not.toContain("Local Computer");
    expect(header).not.toContain("Online");
    expect(screen.container.querySelector(".chat__sub")).toBeNull();
    expect(element(screen.container, ".wait-jump").getAttribute("aria-label")).toContain(
      "Approval needed",
    );
  });

  it("opens the Bot's details from one identity control", () => {
    let opened = 0;
    const screen = view({
      onBot: () => {
        opened += 1;
      },
    });
    const control = element<HTMLButtonElement>(screen.container, ".chat__name");
    expect(control.getAttribute("aria-label")).toBe("Open details for Scout");

    const picture = control.querySelector(".chat__avatar");
    if (!picture) throw new Error("no picture inside the identity control");
    flush(() => fireEvent.click(picture));
    expect(opened).toBe(1);
    flush(() => fireEvent.click(control));
    expect(opened).toBe(2);
  });

  it("gates the failed-Run Continue shortcut on writability and model readiness", () => {
    const failedActivity: RunActivity = {
      run: "r-fail",
      bot: "b1",
      step: 2,
      actions: [],
      files: [],
      error: "I could not answer: the Provider cut the reply at its output limit",
      errorCode: "truncated",
      usage: null,
    };
    const onSend = vi.fn(async () => "sent" as const);
    const ready = view({
      status: "failed",
      activity: failedActivity,
      onSend,
    });
    // A failed Run keeps its error and Continue visible while its Step log
    // stays collapsed until the reader opens it.
    expect(ready.getByRole("alert").textContent).toContain("Why it failed:");
    const continueBtn = ready.getByRole("button", { name: "Continue" });
    flush(() => fireEvent.click(continueBtn));
    expect(onSend).toHaveBeenCalledWith("Continue", []);

    const modelBlocked = view({
      status: "failed",
      activity: failedActivity,
      models: [],
      onSend,
    });
    expect(modelBlocked.queryByRole("button", { name: "Continue" })).toBeNull();

    const unavailable = view({
      status: "failed",
      activity: failedActivity,
      chat: {
        id: "c1",
        bot: "b1",
        owner: "u1",
        status: "failed",
        active_run: null,
        plan: null,
        bot_usable: false,
      },
      onSend,
    });
    expect(unavailable.queryByRole("button", { name: "Continue" })).toBeNull();
  });

  it("keeps a burst of turns under one centred time group", () => {
    const t0 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const t2 = new Date(2026, 0, 1, 9, 0, 2).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(t0) });
    try {
      const screen = view({
        messages: [
          message("one", "bot", t0, "m1"),
          message("two", "bot", t1, "m2"),
          message("three", "user", t2, "m3"),
        ],
      });

      // No author row repeats the header's identity; each turn keeps a hidden
      // label so assistive tech still hears who wrote it.
      expect(texts(screen.container, ".chat__turn > .sr-only")).toEqual(["Scout", "Scout", "Mira"]);
      // The burst sits under the day's one centred label with its date and
      // time; an author change does not open a second group.
      const times = [...screen.container.querySelectorAll("time[datetime]")];
      expect(times.map((node) => node.textContent)).toEqual([`Today ${timeOfDay(t0)}`]);
      expect(times[0]?.querySelectorAll("span")).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("labels a conversation starting today with Today and its time", () => {
    const at = new Date(2026, 5, 18, 12, 0, 0).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(at) });
    try {
      const screen = view({ messages: [message("today", "bot", at, "m1")] });
      const times = [...screen.container.querySelectorAll("time[datetime]")];
      expect(times.map((node) => node.textContent)).toEqual([`Today ${timeOfDay(at)}`]);
      const time = times[0]!;
      expect(time.getAttribute("datetime")).toBe(at);
      expect(time.getAttribute("aria-label")).toContain("2026");
      expect(time.querySelectorAll("span")).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("opens a new centred time group after a lull", () => {
    const t0 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const t2 = new Date(2026, 0, 1, 9, 6, 0).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(t0) });
    try {
      const screen = view({
        messages: [
          message("one", "bot", t0, "m1"),
          message("two", "bot", t1, "m2"),
          // Six minutes later the next span starts.
          message("later", "user", t2, "m3"),
        ],
      });

      // The first span opens under the day label; the later one opens under its
      // own centred time.
      const times = [...screen.container.querySelectorAll("time[datetime]")];
      expect(times.map((node) => node.textContent)).toEqual([
        `Today ${timeOfDay(t0)}`,
        timeOfDay(t2),
      ]);
      expect(times[1]?.querySelectorAll("span")).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("separates the days with a centred label that states the time too", () => {
    const day1 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const day1Next = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const day2 = new Date(2026, 0, 2, 9, 0, 0).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(day2) });
    try {
      const screen = view({
        messages: [
          message("one", "user", day1, "m1"),
          message("two", "bot", day1Next, "m2"),
          message("three", "user", day2, "m3"),
        ],
      });

      // One label per day, and the second day's first span has no second time
      // line: the day label is that span's group header.
      const times = [...screen.container.querySelectorAll("time[datetime]")];
      expect(times.map((node) => node.textContent)).toEqual([
        `Yesterday ${timeOfDay(day1)}`,
        `Today ${timeOfDay(day2)}`,
      ]);
      expect(times.every((node) => node.querySelectorAll("span").length === 2)).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("lays out the Group Stream with outside authors, author times, and a dated divider", () => {
    const t0 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const t2 = new Date(2026, 0, 1, 9, 6, 0).toISOString();
    const t3 = new Date(2026, 0, 1, 9, 6, 1).toISOString();
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot],
      users: [{ id: "u3", display_name: "Linus" } as User],
      messages: [
        {
          ...message("Morning", "user", t0, "m1"),
          author: { kind: "user", id: "u3" },
        },
        message("Checked", "bot", t1, "m2"),
        message("Mine", "user", t2, "m3"),
        {
          ...message("Who", "user", t3, "m4"),
          author: { kind: "user", id: "u-unknown" },
        },
      ],
    });
    expect(element(screen.container, "section.chat").className).toContain("chat--group");
    expect(element(screen.container, ".chat__stream").className).toContain("chat__stream--group");
    // A time belongs to its author; even after a lull it is read once.
    const day = element<HTMLElement>(screen.container, ".chat__day-label");
    expect(day.querySelector(".chat__day-calendar")).toBeTruthy();
    expect(day.textContent).toContain("Jan 1");
    expect(day.textContent).not.toContain(timeOfDay(t0));
    expect(screen.container.querySelector(".chat__time")).toBeNull();

    expect(texts(screen.container, ".chat__author")).toEqual(["Linus", "Scout", "Mira", "Member"]);
    expect(texts(screen.container, ".chat__author-time")).toEqual([
      timeOfDay(t0),
      timeOfDay(t1),
      timeOfDay(t2),
      timeOfDay(t3),
    ]);
    expect(screen.container.querySelectorAll(".chat__author-avatar")).toHaveLength(3);
    expect(
      element(screen.container, '[data-message="m1"] .chat__author-avatar .avatar'),
    ).toBeTruthy();
    expect(element(screen.container, '[data-message="m2"] .chat__author-avatar .bav')).toBeTruthy();
    expect(
      element(screen.container, '[data-message="m3"] .chat__author-avatar .avatar'),
    ).toBeTruthy();
    // An unknown author still names and times the Message, but invents no
    // portrait for a person the Space does not know.
    expect(screen.container.querySelector('[data-message="m4"] .chat__author-avatar')).toBeNull();
    expect(
      element(screen.container, '[data-message="m4"] .chat__author-line').textContent,
    ).toContain("Member");
    // The Bot portrait now sits outside the bubble instead of the author line.
    expect(
      screen.container.querySelector('[data-message="m2"] .chat__author-line .bav'),
    ).toBeNull();
  });

  it("labels Group day boundaries once, before the unread line and never after just a lull", () => {
    const lastYear = new Date(2025, 11, 30, 9).toISOString();
    const yesterday = new Date(2025, 11, 31, 9).toISOString();
    const today = new Date(2026, 0, 1, 9).toISOString();
    const later = new Date(2026, 0, 1, 9, 7).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(today) });
    try {
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        bots: [bot],
        openReadSeq: "2",
        messages: [
          message("Last year", "user", lastYear, "1"),
          message("Yesterday's update", "user", yesterday, "2"),
          message("New this morning", "bot", today, "3"),
          message("Still today", "bot", later, "4"),
        ],
      });
      const days = [...screen.container.querySelectorAll("time[datetime][aria-label]")];
      expect(days.map((day) => day.textContent)).toEqual(["Dec 30, 2025", "Yesterday", "Today"]);
      expect(days.map((day) => day.getAttribute("datetime"))).toEqual([lastYear, yesterday, today]);
      expect(days.map((day) => day.getAttribute("aria-label"))).toEqual(
        [lastYear, yesterday, today].map((at) => dateTimeLabel(at, "en-US")),
      );
      expect(
        days.every((day) => day.previousElementSibling?.classList.contains("chat__day-calendar")),
      ).toBe(true);
      const unread = screen.getByRole("note");
      expect(unread.textContent).toBe(t("chat.unread.divider"));
      expect(unread.previousElementSibling?.querySelector("time")).toBe(days[2]);
      expect(screen.container.querySelectorAll("time[datetime]")).toHaveLength(7);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows one same-side Group summary with a known latest author and reply total", async () => {
    const root = message("Root", "user", "2026-01-01T09:00:00.000Z", "root");
    const ghost = message("Second root", "user", "2026-01-01T09:00:01.000Z", "ghost");
    const summary = (
      id: string,
      rootMessage: Message,
      latestAuthor: Message["author"],
      replyCount: number,
    ): ThreadSummary => ({
      thread: {
        id,
        chat: "g1",
        author: rootMessage.author,
        preview: rootMessage.text,
        created: rootMessage.at,
        created_seq: rootMessage.seq,
        reply_count: replyCount,
        latest: {
          author: latestAuthor,
          preview: "Latest reply",
          at: rootMessage.at,
          seq: "r1",
        },
        participants: [rootMessage.author, latestAuthor],
        last_activity: rootMessage.at,
        last_activity_seq: "r1",
      },
      status: "idle",
    });
    const summaryCommands = {
      command: vi.fn(async (name: string) => {
        if (name === "group_threads_list")
          return [
            summary("root", root, { kind: "bot", id: "b1" }, 2),
            summary("ghost", ghost, { kind: "user", id: "u-missing" }, 1),
          ];
        if (name === "task_list") return [];
        if (name === "conversation_read") return { messages: [], has_more: false };
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot],
      messages: [root, ghost],
      commands: summaryCommands,
      unreadThreads: {
        ghost: {
          thread: "ghost",
          root_preview: "Second root",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T09:00:01.000Z",
          latest_author: { kind: "user", id: "u-missing" },
          latest_preview: "Unread latest preview",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelectorAll(".group-thread-root")).toHaveLength(2),
    );
    const rootButton = element<HTMLButtonElement>(
      screen.container,
      '[data-message="root"] .group-thread-root',
    );
    expect(rootButton.getAttribute("aria-label")).toContain("2 replies · Open Thread: Root");
    expect(rootButton.querySelector(".group-thread-root__count")?.textContent).toBe("2 replies");
    expect(rootButton.querySelector(".group-thread-root__avatar .bav")).toBeTruthy();
    expect(rootButton.querySelector(".group-thread-root__preview")).toBeNull();
    expect(rootButton.textContent).not.toContain("Latest reply");
    expect(rootButton.textContent).not.toContain("New replies");
    const ghostButton = element<HTMLButtonElement>(
      screen.container,
      '[data-message="ghost"] .group-thread-root',
    );
    expect(ghostButton.getAttribute("aria-label")).toContain("New replies");
    expect(ghostButton.getAttribute("aria-label")).toContain("1 reply · Open Thread: Second root");
    expect(ghostButton.querySelector(".group-thread-root__count")?.textContent).toContain(
      "1 reply",
    );
    expect(ghostButton.querySelector(".group-thread-root__avatar")).toBeNull();
    expect(ghostButton.querySelector(".group-thread-root__preview")).toBeNull();
    expect(ghostButton.querySelector(".group-thread-root__new")).toBeNull();
    expect(ghostButton.querySelector(".group-thread-root__dot--unread")).toBeTruthy();
    expect(ghostButton.textContent).not.toContain("New replies");
    expect(ghostButton.textContent).not.toContain("Unread latest preview");
    flush(() => fireEvent.click(rootButton));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
  });

  it("keeps Group mention chips in the main Stream and renders verified chips inside a Thread", async () => {
    const root: Message = {
      ...message("@Scout and @Ghost", "user", "2026-01-01T09:00:00.000Z", "root"),
      mentions: ["b1", "u-missing"],
      all_bots: false,
    };
    const reply: Message = {
      ...message("@Scout in Thread", "user", "2026-01-01T09:01:00.000Z", "reply"),
      thread_id: "root",
      mentions: ["b1"],
    };
    const mentionCommands = {
      command: vi.fn(async (name: string) => {
        if (name === "conversation_read") return { messages: [reply], has_more: false };
        if (name === "group_threads_list" || name === "task_list") return [];
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot],
      messages: [root],
      commands: mentionCommands,
    });
    const text = element<HTMLElement>(screen.container, '[data-message="root"] .chat__text');
    expect(text.querySelectorAll(".group-mention-chip")).toHaveLength(1);
    expect(text.querySelector(".group-mention-chip")?.textContent).toBe("@Scout");
    expect(text.textContent).toBe("@Scout and @Ghost");

    flush(() => fireEvent.click(element(screen.container, '[data-message="root"] .chat__reply')));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
    await waitFor(() =>
      expect(screen.container.querySelector('.thread-view [data-message="reply"]')).toBeTruthy(),
    );
    const threadText = element<HTMLElement>(
      screen.container,
      '.thread-view [data-message="reply"] .chat__text',
    );
    expect(threadText.querySelector(".group-mention-chip")?.textContent).toBe("@Scout");
    expect(threadText.textContent).toBe("@Scout in Thread");
  });

  it("renders Markdown for the Bot and leaves the User's text literal", () => {
    const screen = view({
      messages: [
        message("**not bold**", "user", "2026-01-01T09:00:00.000Z", "m1"),
        message("# Plan\n\n- one\n\n`code`", "bot", "2026-01-01T09:00:01.000Z", "m2"),
      ],
    });

    const user = element<HTMLElement>(screen.container, '[data-message="m1"] .chat__text');
    expect(user.querySelector("strong")).toBeNull();
    expect(user.textContent).toContain("**not bold**");

    const bot = element<HTMLElement>(screen.container, '[data-message="m2"] .chat__text');
    expect(bot.className).toContain("chat__text--markdown");
    expect(bot.querySelector("h2")?.textContent).toBe("Plan");
    expect(bot.querySelector("li")?.textContent).toContain("one");
    expect(bot.querySelector(".md-inline-code")?.textContent).toBe("code");
  });

  it("draws a Question Card as the Message, without a second copy in a bubble", () => {
    // The Card renders the Message's own words, so a bubble above it would say
    // the same thing twice.
    const question = {
      question: "q1",
      answer: null,
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    } satisfies QuestionView;
    const screen = view({
      questions: { q1: question },
      messages: [
        {
          ...message("Pick one", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          card: { kind: "question", question: "q1" },
        },
      ],
    });

    const row = element<HTMLElement>(screen.container, '[data-message="m1"]');
    expect(row.querySelector(".chat__bubble")).toBeNull();
    expect(element(row, "[data-question] h2").textContent).toBe("Pick one");

    // A File stays downloadable alongside the Question without repeating its text.
    const withFile = view({
      questions: { q1: question },
      messages: [
        {
          ...message("Pick one", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          file: "f1",
          card: { kind: "question", question: "q1" },
        },
      ],
    });
    const fileRow = element<HTMLElement>(withFile.container, '[data-message="m1"]');
    expect(element(fileRow, "a[download]").getAttribute("href")).toBe("/api/files/f1");
    expect(fileRow.querySelector(".chat__bubble")).toBeNull();
  });

  it("resets a long summary's fold when the reader moves through the stack", () => {
    const long = "x".repeat(300);
    const screen = view({
      approvals: [
        { ...firstUse, approval: "a1", action: "act1", summary: `shell: ${long}` },
        {
          ...secondUse,
          approval: "a2",
          action: "act2",
          tool: "shell",
          summary: `shell: second ${long}`,
        },
      ],
    });

    // Both cards have opaque long summaries with no intent, so their details
    // start open; the reader explicitly collapses the first one via the single
    // details toggle.
    const summary = () => element<HTMLPreElement>(screen.container, ".approval__summary");
    const toggle = () => screen.getByRole("button", { name: "Show less" });
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(toggle()));
    expect(screen.getByRole("button", { name: "View details" }).getAttribute("aria-expanded")).toBe(
      "false",
    );

    // The next card is a new card: its long command starts open instead of
    // inheriting the previous card's collapsed details.
    const next = screen.container.querySelectorAll<HTMLButtonElement>(".approval__stack button")[1];
    if (!next) throw new Error("no Next approval control in the view");
    flush(() => fireEvent.click(next));
    expect(summary().textContent).toContain("second");
    expect(screen.getByRole("button", { name: "Show less" }).getAttribute("aria-expanded")).toBe(
      "true",
    );
  });

  it("withholds Allow all when a stacked approval pins an HTTP Vault fill", () => {
    const httpFill: Approval = {
      ...firstUse,
      approval: "a-http-fill",
      action: "act-http-fill",
      tool: "browser_act",
      reason: "review",
      arguments: {
        actions: [{ kind: "fill_secret", target: "@e2", entry: "site-login", field: "password" }],
      },
      summary: 'browser_act: fill secret "site-login" (password) into @e2',
      http_fill_origin: "http://127.0.0.1:8080",
    };
    const ordinary = view({ approvals: [firstUse, secondUse] });
    expect(ordinary.getByRole("button", { name: "Allow all" })).toBeTruthy();
    ordinary.unmount();

    const blocked = view({ approvals: [firstUse, httpFill] });
    expect(blocked.queryByRole("button", { name: "Allow all" })).toBeNull();
  });

  it("keeps an answered approval at its place instead of the foot of the stream", () => {
    const screen = view({
      messages: [
        message("one", "user", "2026-01-01T09:00:00.000Z", "8"),
        message("two", "bot", "2026-01-01T09:00:02.000Z", "10"),
      ],
      // The card's own seq is its last event; the request cursor in the map
      // is what places it.
      approvals: [{ ...firstUse, decided: true, seq: "20" }],
      approvalSeqs: { a1: "9" },
    });

    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const order = [...stream.children]
      .filter((node) => node.classList.contains("chat-row") || node.classList.contains("approval"))
      .map((node) => (node.classList.contains("approval") ? "approval" : "row"));
    // The answered Card sits between the Messages that arrived before and
    // after it; later work cannot push it to the foot.
    expect(order).toEqual(["row", "approval", "row"]);
  });

  it("keeps a compaction marker in the stream", () => {
    const screen = view({
      messages: [
        {
          ...message("kept", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          compacted: true,
          compacted_summary: "the summary",
        },
      ],
    });

    const mark = element<HTMLButtonElement>(screen.container, ".chat__compacted");
    expect(mark.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(mark));
    expect(element(screen.container, ".chat__compacted-summary").textContent).toBe("the summary");
  });

  it("shows revoked Chat request cards without answer controls", () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      bot_name: "Scout",
      bot_usable: false,
    } as Chat;
    const question: QuestionView = {
      question: "q1",
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      answer: null,
      expired: false,
      closed: false,
      expires_at: null,
      seq: "1",
    };
    const request: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "API_KEY",
      label: "Server key",
      purpose: "call the server",
      saved: false,
      declined: false,
    };
    const onDecide = vi.fn();
    const onDecideQuestion = vi.fn();
    const onSaveCredential = vi.fn();
    const onDeclineCredential = vi.fn();
    const screen = view({
      chat,
      approvals: [firstUse],
      questions: { q1: question },
      credentials: [request],
      messages: [
        {
          ...message("Pick one", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          card: { kind: "question", question: "q1" },
        },
      ],
      onDecide,
      onDecideQuestion,
      onSaveCredential,
      onDeclineCredential,
    });

    expect(element(screen.container, "[data-approval] .approval__fact").textContent).toBe(
      "Run command",
    );
    expect(element(screen.container, "[data-question] h2").textContent).toBe("Pick one");
    expect(element(screen.container, "[data-request] .credential__purpose").textContent).toBe(
      "call the server",
    );
    expect(
      screen.container.querySelectorAll(
        "[data-approval] .approval__actions button, [data-approval] .approval__settings, [data-question] button, [data-request] button",
      ),
    ).toHaveLength(0);
    expect(onDecide).not.toHaveBeenCalled();
    expect(onDecideQuestion).not.toHaveBeenCalled();
    expect(onSaveCredential).not.toHaveBeenCalled();
    expect(onDeclineCredential).not.toHaveBeenCalled();
  });

  it("names the Bot that asked when a Group Card comes from another member", () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" } },
        { member: { kind: "bot", id: "b1" } },
        { member: { kind: "bot", id: "b2" } },
      ],
      status: "idle",
      active_runs: [],
    };
    const quill = { ...bot, id: "b2", name: "Quill" } as Bot;
    const request: VaultRequest = {
      request: "v1",
      run: "r2",
      chat: "g1",
      bot: "b2",
      kind: "secret",
      name: "deploy-key",
      label: "Deploy key",
      purpose: "Deploy the site.",
      saved: false,
      declined: false,
    };
    const screen = view({ group, bots: [bot, quill], credentials: [request] });

    // The Chat's own Bot is Scout, but the Card belongs to Quill and says so.
    const meta = element(screen.container, "[data-request] .credential__meta").textContent;
    expect(meta).toContain("Quill");
    expect(meta).toContain("Opens a secure form");
  });

  it("places credential Cards chronologically among Messages by request cursor", () => {
    const first: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "amazon-login",
      label: "Sign in to Amazon",
      purpose: "Enter your email.",
      saved: true,
      declined: false,
      seq: "12",
    };
    const second: VaultRequest = {
      request: "v2",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "once-code",
      label: "Amazon verification code",
      purpose: "Enter the code sent to your phone.",
      ephemeral_only: true,
      saved: false,
      declined: false,
      seq: "15",
    };
    const screen = view({
      messages: [
        message("Sign in to Amazon", "user", "2026-01-01T09:00:00.000Z", "8"),
        message("Got your email, now enter the code.", "bot", "2026-01-01T09:00:02.000Z", "14"),
      ],
      credentials: [first, second],
      credentialSeqs: { v1: "10", v2: "15" },
    });

    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const order = [...stream.children]
      .filter(
        (node) => node.classList.contains("chat-row") || node.classList.contains("credential"),
      )
      .map((node) =>
        node.classList.contains("credential")
          ? `credential:${node.getAttribute("data-request")}`
          : "row",
      );
    expect(order).toEqual(["row", "credential:v1", "row", "credential:v2"]);
  });

  it("keeps an open Credential modal and typed draft when a new Message moves the Card chronologically", () => {
    const waiting: VaultRequest = {
      request: "v-open",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "once-1234567890ab",
      label: "Amazon verification code",
      purpose: "Enter the SMS code.",
      ephemeral_only: true,
      schema: {
        type: "object",
        fields: [
          {
            key: "code",
            title: "Verification code",
            type: "string",
            format: "one_time_code",
            "x-secret": true,
          },
        ],
        required: ["code"],
      },
      saved: false,
      declined: false,
      seq: "10",
    };
    const [messages, setMessages] = createSignal<Message[]>([
      message("Enter the code", "bot", "2026-01-01T09:00:00.000Z", "8"),
    ]);
    const screen = view({
      messages,
      credentials: [waiting],
      credentialSeqs: { "v-open": "10" },
    });

    // Open the modal while the waiting Card sits in the trailing section.
    const openBtn = element<HTMLButtonElement>(screen.container, '[data-request="v-open"] button');
    flush(() => fireEvent.click(openBtn));

    const input = document.querySelector<HTMLInputElement>(
      '.credential-dialog input[name="credential-v-open-code"]',
    );
    expect(input).not.toBeNull();
    flush(() => fireEvent.input(input as HTMLInputElement, { target: { value: "482" } }));
    expect(input?.value).toBe("482");

    // A newer Message arrives (seq 20 > card seq 10), moving the inline Card
    // from cardsTrailing() into cardsBefore(at). The open modal must stay
    // mounted with the User's partial draft untouched.
    flush(() =>
      setMessages((current) => [
        ...current,
        message("Still waiting on you.", "user", "2026-01-01T09:00:10.000Z", "20"),
      ]),
    );
    const sameInput = document.querySelector<HTMLInputElement>(
      '.credential-dialog input[name="credential-v-open-code"]',
    );
    expect(sameInput).toBe(input);
    expect(sameInput?.value).toBe("482");

    // Clean up the Portal dialog for subsequent tests.
    const closeBtn = document.querySelector<HTMLButtonElement>(".credential-dialog .dialog__close");
    if (closeBtn) flush(() => fireEvent.click(closeBtn));
  });

  it("keeps an answered card's outcome and shows an ended offer as expired", () => {
    const screen = view({
      approvals: [
        { ...firstUse, decided: true },
        { ...secondUse, decided: false },
        { ...firstUse, expired: true },
      ],
    });

    expect(texts(screen.container, ".approval__outcome")).toEqual([
      "Action approved",
      "Action denied",
      "Approval expired",
    ]);
    // No waiting card is left, so no actions are offered anywhere.
    expect(screen.container.querySelectorAll(".approval__actions")).toHaveLength(0);
  });

  it("keeps a finished action in the inline panel, not in the live line", () => {
    const screen = view({
      messages: [message("please work", "user", "2026-01-01T09:00:00.000Z", "m1")],
      status: "working",
      busy: true,
      activity: {
        run: "r1",
        step: 2,
        actions: [
          {
            step: 1,
            action: "act1",
            tool: "shell",
            status: "succeeded",
            error: null,
            image: null,
          },
        ],
        files: [],
        error: null,
        usage: null,
      },
    });

    const row = element(screen.container, ".activity");
    // The Chat header names the Bot; the row names the Run's state instead of
    // repeating the Bot's identity.
    expect(row.textContent).not.toContain("Scout");
    expect(element(screen.container, ".activity__title").textContent).toBe(
      "Shell command · Thinking next…",
    );
    expect(screen.container.querySelector(".activity__panel")).toBeNull();
    const disclosure = element<HTMLButtonElement>(screen.container, ".activity__head");
    expect(disclosure.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(disclosure));
    expect(screen.container.querySelector(".activity__panel")).toBeTruthy();
    expect(screen.queryByRole("dialog", { name: "Work details" })).toBeNull();
    expect(row.textContent).toContain("Shell command");
    expect(element(screen.container, ".activity__mark").getAttribute("aria-label")).toBe(
      "Succeeded",
    );
  });
});

describe("ChatView Deployment credit classification and single top slot", () => {
  const depProvider: Provider = {
    id: "dep",
    protocol: "openai_responses",
    base_url: "https://dep.example/v1",
    vendor: null,
    scope: "deployment",
  };
  const paidDep: Model = {
    ...chatModel("dm-paid", "GPT-4o", true),
    provider: "dep",
    scope: "deployment",
    pricing: { input: 2_500_000, output: 10_000_000 },
  };
  const unfundedCredit = {
    granted_micro_usd: 0,
    spent_micro_usd: 0,
    compute_spent_micro_usd: 0,
    model_spent_micro_usd: 0,
    remaining_micro_usd: 0,
    low_credit: false,
    exhausted: true,
    suspended: false,
    global_paused: false,
  };
  function quotaCommands(credit: typeof unfundedCredit): Commands {
    return {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: null,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            deployment_credit: credit,
          };
        }
        return {};
      }),
      isConnected: () => true,
    } as unknown as Commands;
  }
  const dismiss = (screen: ReturnType<typeof view>) =>
    screen.queryByRole("button", { name: t("chat.quotaBanner.dismiss") });

  it("stays silent while loading, offline, or before the Model resolves", async () => {
    const loading = view({
      conversationLoaded: false,
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDep],
      commands: quotaCommands(unfundedCredit),
    });
    await Promise.resolve();
    flush();
    expect(dismiss(loading)).toBeNull();
    cleanup();

    const offline = view({
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDep],
      commands: {
        ...quotaCommands(unfundedCredit),
        isConnected: () => false,
      } as unknown as Commands,
    });
    await Promise.resolve();
    flush();
    expect(dismiss(offline)).toBeNull();
    cleanup();

    const unresolved = view({
      bot: { ...bot, model: "missing-id" },
      providers: [depProvider],
      models: [{ ...paidDep, is_default: false }],
      commands: quotaCommands(unfundedCredit),
    });
    await Promise.resolve();
    flush();
    expect(dismiss(unresolved)).toBeNull();
  });

  it("stays silent for a default-following Bot on a free Deployment Model with zero credit", async () => {
    const freeDep: Model = {
      ...chatModel("dm-free", "GPT-4o mini", false),
      provider: "dep",
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const screen = view({
      bot: { ...bot, model: null },
      providers: [depProvider],
      models: [freeDep],
      commands: quotaCommands(unfundedCredit),
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await Promise.resolve();
    flush();
    expect(dismiss(screen)).toBeNull();
  });

  it("shows paused for a default-following Bot when global_paused drops is_default", async () => {
    const screen = view({
      bot: { ...bot, model: null },
      providers: [depProvider],
      models: [{ ...paidDep, is_default: false }],
      commands: quotaCommands({ ...unfundedCredit, global_paused: true }),
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() =>
      expect(screen.container.textContent).toContain(t("chat.quotaBanner.creditPausedAdmin")),
    );
    expect(screen.container.textContent).not.toContain(t("chat.quotaBanner.creditUnfundedAdmin"));
  });

  it("classifies the zero paused fallback as paused before unfunded", async () => {
    const screen = view({
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDep],
      commands: quotaCommands({ ...unfundedCredit, global_paused: true }),
    });
    await waitFor(() =>
      expect(screen.container.textContent).toContain(t("chat.quotaBanner.creditPausedAdmin")),
    );
    expect(screen.container.textContent).not.toContain(t("chat.quotaBanner.creditUnfundedAdmin"));
  });

  it("offers an executable next action for unfunded and exhausted credit", async () => {
    const onOpenModelsSettings = vi.fn();
    const admin = view({
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDep],
      commands: quotaCommands(unfundedCredit),
      onOpenModelsSettings,
    });
    const connect = await waitFor(() =>
      admin.getByRole<HTMLButtonElement>("button", {
        name: t("chat.quotaBanner.connectProvider"),
      }),
    );
    fireEvent.click(connect);
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
    cleanup();

    const onOpenPersonalModelsSettings = vi.fn();
    const member = view({
      account: { ...account, is_admin: false, role: "member" },
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDep],
      allowPersonalProviders: true,
      commands: quotaCommands({
        ...unfundedCredit,
        granted_micro_usd: 10_000_000,
        spent_micro_usd: 10_000_000,
        remaining_micro_usd: 0,
      }),
      onOpenPersonalModelsSettings,
    });
    const personal = await waitFor(() =>
      member.getByRole<HTMLButtonElement>("button", {
        name: t("chat.quotaBanner.connectPersonal"),
      }),
    );
    fireEvent.click(personal);
    expect(onOpenPersonalModelsSettings).toHaveBeenCalledTimes(1);
  });

  it("suppresses the quota banner when a connection problem owns the top slot", async () => {
    const screen = view({
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDep],
      commands: quotaCommands(unfundedCredit),
      error: "The Space connection dropped.",
    });
    await waitFor(() => expect(screen.getByText("The Space connection dropped.")).toBeTruthy());
    expect(dismiss(screen)).toBeNull();
  });
});

describe("ChatView cold failure and single top slot", () => {
  const paidDep: Model = {
    ...chatModel("dm-paid", "GPT-4o", true),
    scope: "deployment",
    pricing: { input: 2_500_000, output: 10_000_000 },
  };
  const unfunded = {
    granted_micro_usd: 0,
    spent_micro_usd: 0,
    compute_spent_micro_usd: 0,
    model_spent_micro_usd: 0,
    remaining_micro_usd: 0,
    low_credit: false,
    exhausted: true,
    suspended: false,
    global_paused: false,
  };
  function quotaCommands(): Commands {
    return {
      command: vi.fn(async (name: string) =>
        name === "quota_status"
          ? {
              member: {
                month_key: "2026-12",
                spent_micro_usd: 0,
                limit_micro_usd: null,
                mode: "default",
                resets_at: "2027-01-01T00:00:00Z",
                low_quota: false,
                exhausted: false,
              },
              allow_personal_providers: true,
              deployment_credit: unfunded,
            }
          : {},
      ),
      isConnected: () => true,
    } as unknown as Commands;
  }

  it("shows the centred failure title and one retry instead of an empty Chat", async () => {
    const retry = vi.fn();
    const screen = view({
      conversationLoadState: "failed",
      conversationLoaded: false,
      onRetryConversation: retry,
      error: "The read failed.",
      readFailed: true,
      commands: quotaCommands(),
    });
    await Promise.resolve();
    flush();
    const button = screen.getByRole<HTMLButtonElement>("button", { name: t("boot.retry") });
    const failure = button.closest<HTMLElement>('[role="status"]');
    if (!failure) throw new Error("no failure status block");
    expect(failure.getAttribute("aria-live")).toBe("polite");
    expect(screen.getByText(t("chat.loadFailed.title"))).toBeTruthy();
    expect(screen.queryByText(t("chat.empty.greeting"))).toBeNull();
    expect(screen.queryByText(t("chat.loading"))).toBeNull();
    // Top is cleared for a cold failure: no error or quota banner stacks on it.
    expect(screen.queryByText("The read failed.")).toBeNull();
    expect(screen.queryByRole("button", { name: t("chat.quotaBanner.dismiss") })).toBeNull();
    // The composer stays usable and the retry never steals its focus.
    const input = screen.getByRole<HTMLTextAreaElement>("textbox");
    expect(input.disabled).toBe(false);
    input.focus();
    expect(document.activeElement).toBe(input);
    flush(() => fireEvent.click(button));
    expect(retry).toHaveBeenCalledTimes(1);
  });

  it("no longer hides a load failure behind needs_setup", () => {
    const screen = view({
      models: [],
      providers: [],
      error: "This refresh did not finish.",
      readFailed: true,
    });
    expect(screen.container.textContent).toContain("This refresh did not finish.");
  });

  it("keeps a connection problem as the only top slot", async () => {
    const screen = view({
      bot: { ...bot, model: "dm-paid" },
      models: [paidDep],
      error: "The connection dropped.",
      commands: {
        ...quotaCommands(),
        isConnected: () => false,
      } as unknown as Commands,
    });
    await Promise.resolve();
    flush();
    expect(screen.queryByText("The connection dropped.")).toBeNull();
    expect(screen.queryByRole("button", { name: t("chat.quotaBanner.dismiss") })).toBeNull();
  });
});

describe("ChatView queued Run controls", () => {
  it("opens the shared active work from a busy-elsewhere queue row", async () => {
    const onStop = vi.fn();
    const onOpenActiveWork = vi.fn();
    const activeWork = {
      bot: "b1",
      executing_main: 3,
      max_concurrent_runs_per_bot: 3,
      queued_main: 4,
      waiting_main: 1,
      opaque_busy_count: 0,
      runs: [],
    };
    const screen = view({
      status: "working",
      busy: true,
      canStop: true,
      queuedOnly: true,
      queue: { status: "queued", position: 1, busyElsewhere: true },
      activeWork,
      onStop,
      onOpenActiveWork,
    });
    const queueRow = await waitFor(() => screen.getByRole("button", { name: "Queued · 3/3" }));
    expect(queueRow.classList.contains("composer__queue")).toBe(true);
    expect(screen.container.querySelector('[data-jobline="work"]')).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop work in this chat" })).toBeNull();
    fireEvent.click(queueRow);
    expect(onOpenActiveWork).toHaveBeenCalledWith(expect.any(HTMLElement), "b1");
    expect(onStop).not.toHaveBeenCalled();

    // With a running predecessor the main Stop still stops that Run while
    // the queue row names the requests ahead and opens the shared worklist.
    screen.unmount();
    const mixedStop = vi.fn();
    const mixedOpen = vi.fn();
    const mixed = view({
      status: "working",
      busy: true,
      canStop: true,
      queue: { status: "queued", position: 2 },
      activeWork,
      onStop: mixedStop,
      onOpenActiveWork: mixedOpen,
    });
    const mixedRow = await waitFor(() => mixed.getByRole("button", { name: "Queued · 1 ahead" }));
    const mixedJobline = mixed.container.querySelector<HTMLElement>('[data-jobline="work"]');
    expect(mixedJobline?.textContent).toContain("Working");
    expect(mixedJobline?.textContent).not.toContain("Queued · 1 ahead");
    fireEvent.click(mixed.getByRole("button", { name: "Stop work in this chat" }));
    expect(mixedStop).toHaveBeenCalledTimes(1);
    expect(mixedOpen).not.toHaveBeenCalled();
    fireEvent.click(mixedRow);
    expect(mixedOpen).toHaveBeenCalledWith(expect.any(HTMLElement), "b1");
  });

  it("shows the queue row as offline while the connection is uncertain", async () => {
    const onOpenActiveWork = vi.fn();
    const screen = view({
      status: "idle",
      busy: true,
      canStop: false,
      queuedOnly: false,
      connectionUncertain: true,
      queue: { status: "queued", position: 1, busyElsewhere: true },
      onOpenActiveWork,
    });
    const row = await waitFor(() => screen.getByRole("button", { name: "Offline" }));
    expect(screen.container.querySelector('[data-jobline="work"]')).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop work in this chat" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Cancel queued" })).toBeNull();
    fireEvent.click(row);
    expect(onOpenActiveWork).toHaveBeenCalledWith(expect.any(HTMLElement), "b1");
  });

  it("keeps a queued-only main Run from masking background work", async () => {
    const screen = view({
      status: "working",
      busy: true,
      canStop: true,
      queuedOnly: true,
      queue: { status: "queued", position: 1, busyElsewhere: true },
      activeWork: {
        bot: "b1",
        executing_main: 3,
        max_concurrent_runs_per_bot: 3,
        queued_main: 4,
        waiting_main: 1,
        opaque_busy_count: 0,
        runs: [],
      },
      background: [
        { subagent: "s1", title: "Research", status: "running", run: "r-bg1", can_stop: false },
      ],
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-work-tone="running"]')).toBeTruthy(),
    );
    const row = element<HTMLElement>(screen.container, '[data-jobline="work"]');
    expect(row.getAttribute("data-work-tone")).toBe("running");
    expect(row.textContent).toContain("Working…");
  });
});

describe("ChatView work progress", () => {
  const entries = [
    { title: "Read request", state: "done" as const },
    { title: "Research", state: "done" as const },
    { title: "Write report", state: "doing" as const },
    { title: "Send report", state: "pending" as const },
  ];

  it("shows the dock bar from the shared store and opens the non-modal panel", async () => {
    const store = createWorkPlanStore();
    store.seedPlan("h1", null, { entries, updated_at: "2026-01-01T10:00:00.000Z" });
    flush();
    const screen = view({
      chat: { id: "h1", bot: "b1" } as Chat,
      workPlans: store,
      status: "working",
      busy: true,
      canStop: true,
      activity: {
        run: "r1",
        bot: "b1",
        step: 1,
        actions: [],
        files: [],
        error: null,
        usage: null,
        acting: "u1",
      } as RunActivity,
    });
    const dock = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, "[data-work-progress-dock]"),
    );
    expect(dock.textContent).toContain("2/4");
    expect(dock.textContent).toContain("Working on: Write report");
    expect(dock.textContent).toContain("2 steps left");
    expect(dock.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(dock));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>("[data-work-progress-panel]");
      if (!found) throw new Error("no progress panel");
      return found;
    });
    expect(panel.getAttribute("role")).toBe("dialog");
    expect(panel.getAttribute("aria-modal")).toBeNull();
    expect(panel.textContent).toContain("Work progress");
    expect(panel.textContent).toContain("Write report");
    expect(panel.querySelectorAll("[data-work-progress-step]")).toHaveLength(4);
    expect(panel.textContent).toContain("View run details");

    closeShortcutLayer();
    flush();
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeNull());
    screen.unmount();
  });

  it("renders persisted progress updates in event order in the stream", async () => {
    const store = createWorkPlanStore();
    store.applyEvent({
      seq: "2",
      kind: "neha.work_plan.updated",
      at: "2026-01-01T10:00:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", entries: entries.slice(0, 2) },
    } as unknown as RecordEvent);
    store.applyEvent({
      seq: "3",
      kind: "neha.work_plan.updated",
      at: "2026-01-01T10:05:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", entries },
    } as unknown as RecordEvent);
    flush();
    expect(store.updatesOf("h1", null)).toHaveLength(2);
    const screen = view({
      workPlans: store,
      chat: { id: "h1", bot: "b1" } as Chat,
      status: "working",
      messages: [
        {
          ...message("Please write the report", "user", "2026-01-01T09:59:00.000Z", "m1"),
          seq: "1",
        },
        { ...message("Report ready", "bot", "2026-01-01T10:10:00.000Z", "m4"), seq: "4" },
      ],
    });
    const updates = await waitFor(() => {
      const found = [
        ...screen.container.querySelectorAll<HTMLElement>("[data-work-progress-update]"),
      ];
      if (found.length !== 2) throw new Error(`expected 2 updates, got ${found.length}`);
      return found;
    });
    expect(updates[0]?.textContent).toContain("Progress update");
    expect(updates[1]?.textContent).toContain("Progress update");
    // Updates sit between the request at seq 1 and the reply at seq 4.
    const rows = [...screen.container.querySelectorAll("[data-message]")];
    expect(rows).toHaveLength(2);
    const follows = (after: Node, before: Node) =>
      (after.compareDocumentPosition(before) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    expect(follows(rows[0]!, updates[0]!)).toBe(true);
    expect(follows(updates[1]!, rows[1]!)).toBe(true);

    flush(() =>
      fireEvent.click(
        updates[0]!.querySelector<HTMLButtonElement>("[data-work-progress-update-toggle]")!,
      ),
    );
    expect(updates[0]?.textContent).toContain("2 changes");
    flush(() =>
      fireEvent.click(
        updates[0]!.querySelector<HTMLButtonElement>("[data-work-progress-update-jump]")!,
      ),
    );
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeTruthy());
    closeShortcutLayer();
    flush();
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeNull());
    screen.unmount();
  });

  it("clears a pinned idle plan through work_plan_clear and hides the dock", async () => {
    const store = createWorkPlanStore();
    store.seedPlan("h1", null, { entries, updated_at: "2026-01-01T10:00:00.000Z" });
    flush();
    const command = vi.fn(async (name: string) => {
      if (name === "work_plan_clear") return {};
      return {};
    });
    const screen = view({
      chat: { id: "h1", bot: "b1" } as Chat,
      workPlans: store,
      status: "idle",
      commands: { command } as unknown as Commands,
    });
    const dock = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, "[data-work-progress-dock]"),
    );
    flush(() => fireEvent.click(dock));
    const clear = await waitFor(() => {
      const panel = document.querySelector<HTMLElement>("[data-work-progress-panel]");
      if (!panel) throw new Error("no progress panel");
      return within(panel).getByRole<HTMLButtonElement>("button", { name: "Clear progress" });
    });
    flush(() => fireEvent.click(clear));
    const confirm = await waitFor(() => {
      const footer = document.querySelector<HTMLElement>("[data-work-progress-confirm]");
      if (!footer) throw new Error("no clear confirmation");
      return within(footer).getByRole<HTMLButtonElement>("button", { name: "Clear" });
    });
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(command).toHaveBeenCalledWith("work_plan_clear", { chat: "h1" }));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-work-progress-dock]")).toBeNull(),
    );
    expect(store.summaryOf("h1", null)).toBeNull();
    screen.unmount();
  });

  it("hides updates older than the first visible Message and keeps earlier counts", async () => {
    const store = createWorkPlanStore();
    const first: RecordEvent = {
      seq: "0",
      kind: "neha.work_plan.updated",
      at: "2026-01-01T09:58:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: {
        chat: "h1",
        entries: [
          { title: "Read request", state: "done" },
          { title: "Research", state: "pending" },
          { title: "Write report", state: "pending" },
          { title: "Send report", state: "pending" },
        ],
      },
    } as unknown as RecordEvent;
    store.applyEvent(first);
    store.applyEvent({
      ...first,
      seq: "2",
      at: "2026-01-01T10:00:00.000Z",
      data: { chat: "h1", entries },
    } as unknown as RecordEvent);
    store.applyEvent({
      ...first,
      seq: "3",
      at: "2026-01-01T10:05:00.000Z",
      data: { chat: "h1", entries: entries.map((entry) => ({ ...entry, state: "done" })) },
    } as unknown as RecordEvent);
    flush();
    const screen = view({
      workPlans: store,
      chat: { id: "h1", bot: "b1" } as Chat,
      status: "working",
      messages: [
        {
          ...message("Please write the report", "user", "2026-01-01T09:59:00.000Z", "m1"),
          seq: "1",
        },
        { ...message("Report ready", "bot", "2026-01-01T10:10:00.000Z", "m4"), seq: "4" },
      ],
    });
    const updates = await waitFor(() => {
      const found = [
        ...screen.container.querySelectorAll<HTMLElement>("[data-work-progress-update]"),
      ];
      if (found.length !== 2) throw new Error(`expected 2 updates, got ${found.length}`);
      return found;
    });
    flush(() =>
      fireEvent.click(
        updates[0]!.querySelector<HTMLButtonElement>("[data-work-progress-update-toggle]")!,
      ),
    );
    expect(updates[0]?.querySelector("[data-work-progress-delta]")?.textContent).toBe("1/4 → 2/4");
    screen.unmount();
  });

  it("removes historical jump controls after clear and does not auto-open on a later plan", async () => {
    const store = createWorkPlanStore();
    store.applyEvent({
      seq: "2",
      kind: "neha.work_plan.updated",
      at: "2026-01-01T10:00:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", entries },
    } as unknown as RecordEvent);
    flush();
    const screen = view({
      workPlans: store,
      chat: { id: "h1", bot: "b1" } as Chat,
      status: "working",
      messages: [
        {
          ...message("Please write the report", "user", "2026-01-01T09:59:00.000Z", "m1"),
          seq: "1",
        },
        { ...message("Report ready", "bot", "2026-01-01T10:10:00.000Z", "m4"), seq: "4" },
      ],
    });
    const update = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-work-progress-update]");
      if (!found) throw new Error("no progress update");
      return found;
    });
    const jump = update.querySelector<HTMLButtonElement>("[data-work-progress-update-jump]");
    expect(jump).toBeTruthy();
    flush(() => fireEvent.click(jump!));
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeTruthy());

    store.applyEvent({
      seq: "3",
      kind: "neha.work_plan.updated",
      at: "2026-01-01T10:05:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", entries: [] },
    } as unknown as RecordEvent);
    flush();
    await waitFor(() => expect(document.querySelector("[data-work-progress-panel]")).toBeNull());
    expect(update.querySelector("[data-work-progress-update-jump]")).toBeNull();

    store.applyEvent({
      seq: "4",
      kind: "neha.work_plan.updated",
      at: "2026-01-01T10:10:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", entries },
    } as unknown as RecordEvent);
    flush();
    await waitFor(() =>
      expect(screen.container.querySelector("[data-work-progress-dock]")).toBeTruthy(),
    );
    expect(document.querySelector("[data-work-progress-panel]")).toBeNull();
    screen.unmount();
  });

  it("ignores a late chat_open answer after a live progress event", async () => {
    const store = createWorkPlanStore();
    store.seedSummary("h1", null, {
      done: 1,
      total: 4,
      doing_count: 1,
      current_title: "Research",
      updated_at: "2026-01-01T10:00:00.000Z",
    });
    flush();
    let resolveOpen!: (value: unknown) => void;
    const command = vi.fn((name: string) => {
      if (name === "chat_open") {
        return new Promise((resolve) => {
          resolveOpen = resolve;
        });
      }
      return Promise.resolve({});
    });
    const screen = view({
      chat: { id: "h1", bot: "b1" } as Chat,
      workPlans: store,
      status: "working",
      commands: { command } as unknown as Commands,
    });
    const dock = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, "[data-work-progress-dock]"),
    );
    flush(() => fireEvent.click(dock));
    await waitFor(() => expect(command).toHaveBeenCalledWith("chat_open", { bot: "b1" }));
    const live = entries.map((entry, index) => ({
      ...entry,
      state: index < 3 ? ("done" as const) : ("doing" as const),
    }));
    store.applyEvent({
      seq: "2",
      kind: "neha.work_plan.updated",
      at: "2026-01-01T10:05:00.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", entries: live },
    } as unknown as RecordEvent);
    flush();
    resolveOpen({
      chat: {
        id: "h1",
        bot: "b1",
        work_plan_summary: {
          done: 1,
          total: 4,
          doing_count: 1,
          updated_at: "2026-01-01T10:01:00.000Z",
        },
      },
      work_plan: { entries, updated_at: "2026-01-01T10:01:00.000Z" },
      user: "u1",
      created: false,
    });
    await waitFor(() => expect(store.planOf("h1", null)?.entries).toEqual(live));
    expect(store.planOf("h1", null)?.updated_at).toBe("2026-01-01T10:05:00.000Z");
    screen.unmount();
  });
});
