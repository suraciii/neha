import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account as AccountType,
  Approval,
  Bot,
  Chat,
  ChatStatus,
  Commands,
  Group,
  Message,
  QuestionView,
  RecordEvent,
  VaultRequest,
} from "@/shared/api";
import { stubMatchMedia } from "@/test/browserEnv";
import { messageOf } from "@/test/builders";
import type { NextPromptController, NextPromptDeps } from "../../model/nextPrompt";
import { createNextPromptController, notifyNextPromptRunFinished } from "../../model/nextPrompt";
import type { RecordHost } from "../../model/recordHost";
import Composer from "./Composer";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createChatIdentity } from "./identity";
import { createChatStatus } from "./status";
import { createComposer } from "./useComposer";

const NOW_ISO = "2026-01-01T09:00:00.000Z";
const NOW_MS = Date.parse(NOW_ISO);

const account = {
  id: "u1",
  display_name: "Mira",
  is_admin: true,
  role: "owner",
} as unknown as AccountType;

const baseBot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "chat1",
  created: NOW_ISO,
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: {},
  skills: [],
  mcps: [],
} as unknown as Bot;

const baseChat = { id: "chat1", bot: "b1", owner: "u1" } as unknown as Chat;
const baseGroup = {
  id: "g1",
  name: "Crew",
  owner: "u1",
  everyone: "post",
  members: [],
  deleted_bots: [],
  waiting: null,
  archived: false,
} as unknown as Group;

const userMessage = messageOf({
  id: "m1",
  chat: "chat1",
  author: { kind: "user", id: "u1" },
  acting: "u1",
  text: "帮我写总结",
  at: NOW_ISO,
  seq: "1",
});
const botMessage = messageOf({
  id: "m2",
  chat: "chat1",
  author: { kind: "bot", id: "b1" },
  acting: "u1",
  text: "总结写好了。",
  at: NOW_ISO,
  seq: "2",
  run: "run1",
});

interface MountOptions {
  narrow?: boolean;
  group?: boolean;
  thread?: string | null;
  holdHint?: string;
  deferred?: boolean;
  reply?: string;
  chat?: string;
  messages?: Message[];
}

async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  flush(() => {});
}

function keyDown(target: Element, key: string, options: KeyboardEventInit = {}): KeyboardEvent {
  const event = new KeyboardEvent("keydown", {
    key,
    bubbles: true,
    cancelable: true,
    ...options,
  });
  target.dispatchEvent(event);
  flush(() => {});
  return event;
}

function mount(options: MountOptions = {}) {
  stubMatchMedia({ width: options.narrow ? 700 : 1200 });
  const group = options.group === true ? baseGroup : null;
  const chat = options.chat ?? (group ? group.id : "chat1");
  const [draft, setDraft] = createSignal("", { ownedWrite: true });
  const [messages] = createSignal<Message[]>(
    options.messages ?? [
      { ...userMessage, chat },
      { ...botMessage, chat },
    ],
  );
  const [holdHint, setHoldHint] = createSignal(options.holdHint ?? "", { ownedWrite: true });
  const [enabled] = createSignal(true);
  const [supports] = createSignal(true);
  const [now] = createSignal(NOW_MS);
  const defer = options.deferred ?? false;
  let pendingResolve: ((value: unknown) => void) | null = null;
  const command = vi.fn((name: string, _args?: unknown) => {
    if (name === "chat_next_prompt") {
      if (defer) {
        return new Promise((resolve) => {
          pendingResolve = resolve;
        });
      }
      return Promise.resolve({
        message: options.reply === undefined ? "再画一张竖版封面" : options.reply,
      });
    }
    if (name === "chat_next_prompt_cancel") return Promise.resolve({ cancelled: true });
    return Promise.reject(new Error(`unexpected command ${name}`));
  });
  const onSend = vi.fn(async () => "sent" as const);
  const onOpenModelsSettings = vi.fn();
  const onOpenPersonalModelsSettings = vi.fn();
  const edits = { count: 0 };
  const commands = {
    command,
    supportsChatNextPrompt: () => supports(),
    supportsVoiceInput: () => false,
    supportsVoiceSession: () => false,
    connectionRevision: () => 0,
  } as unknown as Commands;
  let controller!: NextPromptController;

  const view = render(() => {
    const identity = createChatIdentity({
      account,
      bot: baseBot,
      chat: baseChat,
      group,
      bots: [baseBot],
      users: [],
    });
    const status = createChatStatus(
      {
        account,
        group,
        bot: baseBot,
        chat: baseChat,
        approvals: [] as Approval[],
        credentials: [] as VaultRequest[],
        questions: {} as Record<string, QuestionView>,
        status: "idle" as ChatStatus,
        queue: null,
        waiting: null,
        waitingRun: null,
      } as Parameters<typeof createChatStatus>[0],
      identity,
    );
    const composer = createComposer(
      {
        group,
        bot: baseBot,
        submitting: false,
        get draft() {
          return draft();
        },
        get edits() {
          return edits.count;
        },
        onDraft: setDraft,
        onEdit: (text: string) => {
          edits.count += 1;
          setDraft(text);
        },
        onSend,
        messages: [],
      },
      identity,
      () => {},
    );
    const deps: NextPromptDeps = {
      commands,
      accountId: () => "u1",
      chatId: () => chat,
      thread: () => options.thread ?? null,
      messages: () => messages(),
      group: () => group,
      archived: () => false,
      busy: () => false,
      approvals: () => [],
      credentials: () => [],
      questions: () => ({}),
      draft: () => draft(),
      attachmentsCount: () => composer.attachments().length,
      mentionOpen: () => composer.mentionOpen(),
      now: () => now(),
      locale: () => "en-US",
      enabled: () => enabled(),
      supports: () => supports(),
      visible: () => true,
    };
    controller = createNextPromptController(deps);
    const flat = {
      account,
      conversationId: options.thread ?? chat,
      status: "idle",
      bot: baseBot,
      chat: baseChat,
      group,
      models: [],
      providers: [],
      vendors: [],
      groups: group ? [baseGroup] : [],
      submitting: false,
      get draft() {
        return draft();
      },
      mobile: options.narrow === true,
      busy: false,
      canStop: false,
      inFlightMode: "steer",
      error: null,
      onRefreshConversation: undefined,
      onBotModel: undefined,
      onOpenModelsSettings,
      onOpenPersonalModelsSettings,
      commands,
      featureFlags: {},
      screenOpen: false,
      onScreenToggle: vi.fn(),
      retiring: false,
    };
    return (
      <ChatViewProvider value={chatPortsFromFlat(flat)}>
        <Composer
          identity={identity}
          status={status}
          composer={composer}
          submitting={false}
          holdHint={holdHint()}
          onHoldHintDismiss={() => setHoldHint("")}
          nextPrompt={controller}
        />
      </ChatViewProvider>
    );
  });

  function trigger() {
    const thread = options.thread ?? null;
    const host = {
      activeId: () => chat,
      activeThreadId: () => thread,
      isBoardConversation: () => false,
      readsConversation: () => true,
      accountId: () => "u1",
      registry: {
        chatOf: (id: string) => (id === "run1" ? chat : undefined),
        botOf: () => "b1",
        threadOf: (id: string) => (id === "run1" && thread !== null ? thread : undefined),
      },
      chat: {
        get messages() {
          return messages();
        },
      },
      retention: {
        withCards: (_conversation: string, listed: readonly Message[]) => listed,
      },
      threadCache:
        thread === null
          ? undefined
          : {
              getThread: () => ({ messages: messages() }),
            },
    } as unknown as RecordHost;
    const event = {
      kind: "neha.run.finished",
      data: { status: "succeeded", reply: "m2" },
      at: NOW_ISO,
    } as unknown as RecordEvent;
    flush(() => notifyNextPromptRunFinished(host, event, "run1"));
  }

  return {
    view,
    controller: () => controller,
    command,
    onSend,
    setDraft: (value: string) => flush(() => setDraft(value)),
    trigger,
    settle,
    resolvePending: async (value: unknown = { message: "再画一张竖版封面" }) => {
      pendingResolve?.(value);
      await settle();
    },
    input: () => view.container.querySelector("textarea"),
    ghost: () => view.container.querySelector<HTMLElement>('[data-next-prompt="ghost"]'),
    chip: () => view.queryByRole<HTMLButtonElement>("button", { name: /Insert suggestion/ }),
    send: () => view.getByRole<HTMLButtonElement>("button", { name: "Send Message" }),
  };
}

afterEach(() => {
  cleanup();
  flush(() => {});
});

describe("Composer next prompt", () => {
  it("shows the desktop Ghost Text with one Tab hint, empty placeholder, and disabled Send", async () => {
    const view = mount();
    view.trigger();
    await view.settle();

    const ghost = view.ghost();
    expect(ghost).not.toBeNull();
    expect(ghost?.getAttribute("aria-hidden")).toBe("true");
    expect(ghost?.textContent).toContain("再画一张竖版封面");
    expect(ghost?.textContent).toContain("Tab");
    expect(ghost?.textContent).toContain("Insert");
    expect(view.input()?.placeholder).toBe("");
    expect(view.send()?.disabled).toBe(true);
    const srHint = view.view.getByText("Press Tab or Right Arrow to insert. Does not send.");
    expect(view.input()?.getAttribute("aria-describedby")?.split(" ")).toContain(srHint.id);
    expect(view.chip()).toBeNull();
  });

  it("fills the draft on Tab or ArrowRight without sending", async () => {
    const view = mount();
    view.trigger();
    await view.settle();
    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.focus(input);
    fireEvent.keyDown(input, { key: "Tab" });
    flush(() => {});
    await Promise.resolve();
    await Promise.resolve();
    flush(() => {});
    expect(view.controller().acceptedText()).toBeNull();
    expect(input.value).toBe("再画一张竖版封面");
    expect(input.selectionStart).toBe(input.value.length);
    expect(input.selectionEnd).toBe(input.value.length);
    expect(view.onSend).not.toHaveBeenCalled();
    expect(view.ghost()).toBeNull();
    expect(view.send()?.disabled).toBe(false);

    const second = mount();
    second.trigger();
    await second.settle();
    const secondInput = second.input();
    if (!secondInput) throw new Error("no input");
    fireEvent.keyDown(secondInput, { key: "ArrowRight" });
    flush(() => {});
    expect(secondInput.value).toBe("再画一张竖版封面");
    expect(second.onSend).not.toHaveBeenCalled();
  });

  it("dismisses on Escape and stays hidden when the draft clears", async () => {
    const view = mount();
    view.trigger();
    await view.settle();
    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.keyDown(input, { key: "Escape" });
    flush(() => {});
    expect(view.ghost()).toBeNull();
    expect(view.controller().suggestion()).toBeNull();

    view.setDraft("x");
    view.setDraft("");
    expect(view.ghost()).toBeNull();
  });

  it("keeps the Ghost Text behind an active hold hint", async () => {
    const view = mount({ holdHint: "Long-press a message to copy or select text" });
    view.trigger();
    await view.settle();
    expect(view.ghost()).toBeNull();
    expect(view.input()?.placeholder).toBe("Long-press a message to copy or select text");

    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.focus(input);
    flush(() => {});
    expect(view.ghost()).not.toBeNull();
    expect(view.input()?.placeholder).toBe("");
  });

  it("keeps the Group stream lesson out of Thread suggestions and clears it on focus", async () => {
    const holdHint = "Long-press a message to copy or select text";
    const stream = mount({ group: true, narrow: true, holdHint });
    stream.trigger();
    await stream.settle();
    const input = stream.view.getByRole<HTMLTextAreaElement>("combobox");
    expect(input.placeholder).toBe(holdHint);
    expect(stream.command).not.toHaveBeenCalledWith("chat_next_prompt", expect.anything());
    flush(() => input.focus());
    expect(stream.controller().focused()).toBe(true);
    expect(input.placeholder).toBe(input.getAttribute("aria-label"));
    expect(stream.chip()).toBeNull();
    stream.view.unmount();

    const thread = mount({ group: true, thread: "thread-1", narrow: true, holdHint });
    thread.trigger();
    await thread.settle();
    const reply = thread.view.getByRole<HTMLTextAreaElement>("combobox");
    expect(reply.placeholder).not.toBe(holdHint);
    expect(thread.chip()).not.toBeNull();
    flush(() => reply.focus());
    expect(thread.chip()).toBeNull();
    flush(() => reply.blur());
    expect(thread.chip()).not.toBeNull();
  });

  it("queues Tab during an in-flight request and clears it on blur", async () => {
    const focused = mount({ deferred: true });
    focused.trigger();
    flush(() => {});
    const input = focused.input();
    if (!input) throw new Error("no input");
    fireEvent.focus(input);
    flush(() => {});
    fireEvent.keyDown(input, { key: "Tab" });
    flush(() => {});
    expect(input.value).toBe("");
    await focused.resolvePending({ message: "继续下一步" });
    flush(() => {});
    expect(input.value).toBe("继续下一步");
    expect(focused.onSend).not.toHaveBeenCalled();

    const blurred = mount({ deferred: true });
    blurred.trigger();
    flush(() => {});
    const blurredInput = blurred.input();
    if (!blurredInput) throw new Error("no input");
    fireEvent.focus(blurredInput);
    flush(() => {});
    fireEvent.keyDown(blurredInput, { key: "Tab" });
    flush(() => {});
    fireEvent.blur(blurredInput);
    flush(() => {});
    await blurred.resolvePending({ message: "继续下一步" });
    flush(() => {});
    expect(blurredInput.value).toBe("");
    expect(blurred.ghost()?.textContent).toContain("继续下一步");
  });

  it("cancels an in-flight request on typing, drops the late answer, and restores after clearing", async () => {
    const view = mount();
    view.trigger();
    await view.settle();
    expect(view.ghost()).not.toBeNull();

    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.input(input, { target: { value: "再画" } });
    flush(() => {});
    expect(view.ghost()).toBeNull();
    fireEvent.input(input, { target: { value: "" } });
    flush(() => {});
    expect(view.ghost()?.textContent).toContain("再画一张竖版封面");
    expect(view.command.mock.calls.filter(([name]) => name === "chat_next_prompt")).toHaveLength(1);

    const pending = mount({ deferred: true });
    pending.trigger();
    flush(() => {});
    const pendingInput = pending.input();
    if (!pendingInput) throw new Error("no input");
    fireEvent.input(pendingInput, { target: { value: "x" } });
    flush(() => {});
    expect(
      pending.command.mock.calls.filter(([name]) => name === "chat_next_prompt_cancel"),
    ).toHaveLength(1);
    await pending.resolvePending({ message: "迟到的建议" });
    flush(() => {});
    expect(pendingInput.value).toBe("x");
    expect(pending.ghost()).toBeNull();
  });

  it("avoids IME composition and the Group mention menu", async () => {
    const view = mount();
    view.trigger();
    await view.settle();
    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.compositionStart(input);
    flush(() => {});
    expect(view.ghost()).toBeNull();
    fireEvent.compositionEnd(input);
    flush(() => {});

    const group = mount({ group: true, thread: "thread-1" });
    group.trigger();
    await group.settle();
    expect(group.ghost()).not.toBeNull();
    const groupInput = group.input();
    if (!groupInput) throw new Error("no group input");
    fireEvent.input(groupInput, { target: { value: "@" } });
    flush(() => {});
    expect(group.view.getByRole("listbox")).toBeTruthy();
    expect(group.ghost()).toBeNull();
    fireEvent.keyDown(groupInput, { key: "Tab" });
    flush(() => {});
    expect(groupInput.value).toBe("@");
  });

  it("fills and consumes on send, never restoring the suggestion afterwards", async () => {
    const view = mount();
    view.trigger();
    await view.settle();
    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.keyDown(input, { key: "Tab" });
    flush(() => {});
    expect(input.value).toBe("再画一张竖版封面");
    fireEvent.keyDown(input, { key: "Enter" });
    await settle();
    expect(view.onSend).toHaveBeenCalledTimes(1);
    expect(input.value).toBe("");
    expect(view.ghost()).toBeNull();
  });

  it("does not intercept keys while the hold hint hides the suggestion", async () => {
    const view = mount({ holdHint: "Long-press a message to copy or select text" });
    view.trigger();
    await view.settle();
    const input = view.input();
    if (!input) throw new Error("no input");
    expect(view.ghost()).toBeNull();
    expect(keyDown(input, "Tab").defaultPrevented).toBe(false);
    expect(keyDown(input, "ArrowRight").defaultPrevented).toBe(false);
    expect(keyDown(input, "Escape").defaultPrevented).toBe(false);
    expect(input.value).toBe("");
    expect(view.controller().suggestion()).toBe("再画一张竖版封面");
  });

  it("does not intercept keys on a narrow focused field without visible controls", async () => {
    const view = mount({ narrow: true });
    view.trigger();
    await view.settle();
    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.focus(input);
    flush(() => {});
    expect(view.chip()).toBeNull();
    expect(keyDown(input, "Tab").defaultPrevented).toBe(false);
    expect(keyDown(input, "ArrowRight").defaultPrevented).toBe(false);
    expect(keyDown(input, "Escape").defaultPrevented).toBe(false);
    expect(input.value).toBe("");
    expect(view.controller().suggestion()).toBe("再画一张竖版封面");
  });

  it("does not intercept Tab, ArrowRight, or Escape without a suggestion or flight", async () => {
    const view = mount();
    const input = view.input();
    if (!input) throw new Error("no input");
    expect(keyDown(input, "Tab").defaultPrevented).toBe(false);
    expect(keyDown(input, "ArrowRight").defaultPrevented).toBe(false);
    expect(keyDown(input, "Escape").defaultPrevented).toBe(false);
    expect(input.value).toBe("");
  });

  it("does not intercept modified or repeated keys for a visible suggestion", async () => {
    const view = mount();
    view.trigger();
    await view.settle();
    const input = view.input();
    if (!input) throw new Error("no input");
    expect(view.ghost()).not.toBeNull();
    expect(keyDown(input, "Tab", { shiftKey: true }).defaultPrevented).toBe(false);
    expect(keyDown(input, "Tab", { ctrlKey: true }).defaultPrevented).toBe(false);
    expect(keyDown(input, "ArrowRight", { altKey: true }).defaultPrevented).toBe(false);
    expect(keyDown(input, "Tab", { repeat: true }).defaultPrevented).toBe(false);
    expect(input.value).toBe("");
    expect(view.ghost()).not.toBeNull();
  });

  it("shows one phone suggestion above the pill, hides it on focus, and restores it on blur", async () => {
    const view = mount({ narrow: true });
    view.trigger();
    await view.settle();
    const chip = view.chip();
    expect(chip).not.toBeNull();
    expect(chip?.tagName).toBe("BUTTON");
    expect(chip?.getAttribute("type")).toBe("button");
    expect(chip?.getAttribute("aria-label")).toBe(
      "Insert suggestion: 再画一张竖版封面. Does not send.",
    );
    expect(chip?.textContent).toContain("再画一张竖版封面");
    expect(chip?.textContent).toContain("Insert");
    expect(view.ghost()).toBeNull();
    expect(view.view.queryByText("Press Tab or Right Arrow to insert. Does not send.")).toBeNull();

    const input = view.input();
    if (!input) throw new Error("no input");
    fireEvent.focus(input);
    flush(() => {});
    expect(view.chip()).toBeNull();

    fireEvent.blur(input);
    flush(() => {});
    const restored = view.chip();
    expect(restored).not.toBeNull();

    fireEvent.click(restored as HTMLButtonElement);
    flush(() => {});
    expect(input.value).toBe("再画一张竖版封面");
    expect(view.onSend).not.toHaveBeenCalled();
    expect(view.chip()).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(input));
  });
});
