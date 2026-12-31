import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Approval,
  Bot,
  Chat,
  ChatStatus,
  Commands,
  Message,
  Model,
  Provider,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { installStreamLayout, mockScrollIntoView, type StreamLayout } from "@/test/readingLayout";
import type { ChatLocateRequest } from "../model/libraryOrigin";
import ChatView from "./ChatView";
import {
  account,
  bot,
  type ChatViewProps,
  chatModel,
  commands,
  computer,
  docMessage,
  element,
  fileMap,
  firstUse,
  message,
  modelChoices,
  modelProviders,
  useChatViewHooks,
  view,
} from "./ChatView.testkit";
import { chatPortsFromFlat } from "./chat/chatPorts.testkit";

useChatViewHooks();

describe("ChatView reading, welcome, and quotas", () => {
  it("opens an empty Chat with its greeting, icon-led prompts and a draft-only focus", () => {
    const onSend = vi.fn<ChatViewProps["onSend"]>();
    const screen = view({ onSend });
    expect(element(screen.container, ".chat__empty-avatar .bav")).toBeTruthy();
    expect(element(screen.container, ".chat__empty h2").textContent).toBe("Hi, I'm Scout");
    expect(element(screen.container, ".chat__empty-greeting").textContent).toBe(
      "What would you like me to help with today?",
    );
    const prompts = [
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ];
    const labels = () =>
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      );
    expect(labels()).toEqual(prompts);
    expect(labels().join(" ")).not.toContain("Create a research assistant");
    // Each row leads with a kind icon and ends with the diagonal arrow; the
    // whole row is one button whose accessible name is just its sentence.
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-icon use")].map((node) =>
        node.getAttribute("href"),
      ),
    ).toEqual(["/sprite.svg#i-edit", "/sprite.svg#i-sparkles", "/sprite.svg#i-calendar"]);
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-arrow use")].map((node) =>
        node.getAttribute("href"),
      ),
    ).toEqual([
      "/sprite.svg#i-arrow-up-right",
      "/sprite.svg#i-arrow-up-right",
      "/sprite.svg#i-arrow-up-right",
    ]);
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-text")].map(
        (node) => node.textContent,
      ),
    ).toEqual(prompts);
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My unfinished message" } }));
    expect(screen.container.querySelector(".chat__empty button")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    flush(() => fireEvent.click(screen.getByRole("button", { name: prompts[0] })));
    expect(input.value).toBe(prompts[0]);
    expect(document.activeElement).toBe(input);
    expect(onSend).not.toHaveBeenCalled();
  });

  it("shows privacy reassurance on a shared Bot's empty Chat and skipped recommended plugins after import", () => {
    const shared = view({
      bot: { ...bot, owner: "u2" },
      users: [
        { id: "u1", display_name: "Me", role: "member", authenticator: false },
        { id: "u2", display_name: "Ada", role: "owner", authenticator: false },
      ],
    });
    expect(shared.container.querySelector("[data-shared-bot-privacy]")?.textContent).toContain(
      "Shared by Ada · Your conversation is private to you.",
    );
    expect(shared.container.querySelector("[data-imported-skipped-plugins]")).toBeNull();
    cleanup();

    const sharedUnknownOwner = view({
      bot: { ...bot, owner: "u9" },
      users: [{ id: "u1", display_name: "Me", role: "member", authenticator: false }],
    });
    expect(
      sharedUnknownOwner.container.querySelector("[data-shared-bot-privacy]")?.textContent,
    ).toContain("Your conversation is private to you.");
    cleanup();

    const imported = view({
      skippedTemplatePlugins: ["Office", "Mail"],
    });
    expect(imported.container.querySelector("[data-shared-bot-privacy]")).toBeNull();
    expect(imported.container.querySelector("[data-imported-skipped-plugins]")?.textContent).toBe(
      "This template also recommends Office, Mail. Ask a Space Admin to enable them if needed.",
    );
  });

  it("shows a template Bot's starter prompts without a Model or a suggestion command", async () => {
    const command = vi.fn(async () => ({}));
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const [providers, _setProviders] = createSignal<Provider[]>([]);
    const prompts = ["Compare two headphones.", "Check prices daily."];
    const screen = view({
      bot: { ...bot, starter_prompts: prompts },
      models,
      providers,
      commands: { command } as unknown as Commands,
    });
    const labels = () =>
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      );

    // The Model list has not loaded, and then the Space has no default Model:
    // the template's own prompts stay in place without onboarding or a request.
    expect(labels()).toEqual(prompts);
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-icon use")].map((node) =>
        node.getAttribute("href"),
      ),
    ).toEqual(["/sprite.svg#i-message", "/sprite.svg#i-book"]);
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    flush(() => setModels([]));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull(),
    );
    expect(labels()).toEqual(prompts);
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.click(screen.getByRole("button", { name: prompts[0] })));
    expect(input.value).toBe(prompts[0]);
  });

  it("keeps the composer and its draft when the first Model disappears", async () => {
    const [models, setModels] = createSignal<Model[] | undefined>(modelChoices);
    const [providers, setProviders] = createSignal<Provider[]>(modelProviders);
    const screen = view({ models, providers });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Keep this draft" } }));
    expect(input.value).toBe("Keep this draft");
    flush(() => {
      setProviders([]);
      setModels([]);
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    // Losing the Model must not discard an existing draft.
    expect(element<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe(
      "Keep this draft",
    );
  });

  it("can still check an unconfirmed first Message after losing Model access", async () => {
    const [connected, setConnected] = createSignal(true);
    const refresh = vi.fn(async () => {});
    const { container } = view({
      models: () => (connected() ? modelChoices : []),
      providers: () => (connected() ? modelProviders : []),
      onSend: async () => "unknown",
      onRefreshConversation: refresh,
    });
    const input = element<HTMLTextAreaElement>(container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Check the invitation" } }));
    fireEvent.submit(element<HTMLFormElement>(container, ".composer"));
    await waitFor(() => expect(container.querySelector(".composer__check")).toBeTruthy());
    expect(input.value).toBe("");
    flush(() => setConnected(false));
    await waitFor(() =>
      expect(container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(container, ".composer__check"));
    expect(refresh).toHaveBeenCalledOnce();
  });

  it("keeps the Model onboarding path for an empty Chat whose Bot has no starter prompts", async () => {
    const command = vi.fn(async () => ({}));
    const screen = view({
      bot: { ...bot, starter_prompts: [] },
      models: [],
      providers: [],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    expect(screen.container.querySelector(".chat__suggestion")).toBeNull();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());
  });

  it("clears template prompts on drafts and messages and follows Bot changes", async () => {
    const command = vi.fn(async (name: string) =>
      name === "chat_suggestions"
        ? { suggestions: ["Model one", "Model two", "Model three"], from_model: true }
        : {},
    );
    const starterBot = { ...bot, starter_prompts: ["Template one", "Template two"] };
    const plainBot = { ...bot, starter_prompts: [] };
    const [activeBot, setActiveBot] = createSignal<Bot>(starterBot);
    const [messages, setMessages] = createSignal<Message[]>([]);
    const screen = view({
      bot: activeBot,
      messages,
      commands: { command } as unknown as Commands,
    });
    const labels = () =>
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      );
    expect(labels()).toEqual(["Template one", "Template two"]);
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My draft" } }));
    expect(screen.container.querySelector(".chat__suggestion")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(labels()).toEqual(["Template one", "Template two"]);

    flush(() => setMessages([message("Earlier", "user", "2026-01-01T00:00:00.000Z", "m1")]));
    await waitFor(() => expect(screen.container.textContent).toContain("Earlier"));
    expect(screen.container.querySelector(".chat__suggestion")).toBeNull();
    flush(() => setMessages([]));
    await waitFor(() => expect(labels()).toEqual(["Template one", "Template two"]));

    flush(() => setActiveBot(plainBot));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    await waitFor(() => expect(labels()).toEqual(["Model one", "Model two", "Model three"]));

    const calls = command.mock.calls.filter(([name]) => name === "chat_suggestions").length;
    flush(() => setActiveBot(starterBot));
    await waitFor(() => expect(labels()).toEqual(["Template one", "Template two"]));
    expect(command.mock.calls.filter(([name]) => name === "chat_suggestions")).toHaveLength(calls);
  });

  it("opens the empty chat at once and discards suggestions that arrive after a draft", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const screen = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const staticPrompts = [
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ];
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    // The composer is live before the Model answers.
    flush(() => fireEvent.input(input, { target: { value: "My unfinished message" } }));
    expect(input.value).toBe("My unfinished message");
    resolveAnswer({
      suggestions: ["Dynamic one", "Dynamic two", "Dynamic three"],
      from_model: true,
    });
    await Promise.resolve();
    await Promise.resolve();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeNull();
  });

  it("fades in model suggestions without stealing focus, and fills the composer without sending", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const onSend = vi.fn<ChatViewProps["onSend"]>();
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const screen = view({
      onSend,
      models: modelChoices,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    const before = document.activeElement;
    resolveAnswer({
      suggestions: ["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"],
      from_model: true,
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Plan the launch checklist" })).toBeTruthy(),
    );
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
    expect(document.activeElement).toBe(before);
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Plan the launch checklist" })));
    expect(input.value).toBe("Plan the launch checklist");
    expect(document.activeElement).toBe(input);
    expect(onSend).not.toHaveBeenCalled();
  });

  it("keeps live suggestions across a Bot refresh and reconnect without resending", async () => {
    const [currentBot, setBot] = createSignal<Bot | null>({ ...bot });
    const [revision, setRevision] = createSignal(1);
    const command = vi.fn(async (name: string) => {
      if (name === "chat_suggestions") {
        return {
          suggestions: [
            "Plan the launch checklist",
            "Tidy the local files",
            "Set a weekly check-in",
          ],
          from_model: true,
        };
      }
      return {};
    });
    const transport = {
      command,
      connectionRevision: () => revision(),
      supportsChatSuggestions: () => true,
    } as unknown as Commands;
    const screen = view({
      bot: currentBot,
      models: modelChoices,
      providers: modelProviders,
      commands: transport,
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Plan the launch checklist" })).toBeTruthy(),
    );
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
    const calls = () => command.mock.calls.filter(([name]) => name === "chat_suggestions").length;
    expect(calls()).toBe(1);

    // A refreshed Bot reference and a WS reconnect with the same answer must
    // not flash the static copy back, drop the draft, or ask the Model again.
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My unfinished message" } }));
    flush(() => setBot({ ...bot, name: "Scout", description: "refreshed" }));
    flush(() => setRevision(2));
    await Promise.resolve();
    await Promise.resolve();
    expect(calls()).toBe(1);
    expect(input.value).toBe("My unfinished message");
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"]);
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
  });

  it("keeps focus on the suggestion row when model suggestions replace the static copy", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const screen = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    const firstStatic = screen.getByRole<HTMLButtonElement>("button", {
      name: "Help me pick the one thing to finish today.",
    });
    firstStatic.focus();
    expect(document.activeElement).toBe(firstStatic);
    resolveAnswer({
      suggestions: ["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"],
      from_model: true,
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Plan the launch checklist" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(document.activeElement?.textContent).toContain("Plan the launch checklist"),
    );
  });

  it("keeps the static prompts when suggestions fail or are not model answers", async () => {
    const staticPrompts = [
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ];
    const rejected = vi.fn(async (name: string) => {
      if (name === "chat_suggestions") throw new Error("offline");
      return {};
    });
    const first = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command: rejected } as unknown as Commands,
    });
    await waitFor(() => expect(rejected).toHaveBeenCalled());
    await Promise.resolve();
    expect(
      [...first.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    expect(first.container.querySelector(".chat__suggestions--live")).toBeNull();
    cleanup();

    const fallback = vi.fn(async (name: string) =>
      name === "chat_suggestions"
        ? { suggestions: ["Server fallback one", "Server fallback two", "Server fallback three"] }
        : {},
    );
    const second = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command: fallback } as unknown as Commands,
    });
    await waitFor(() => expect(fallback).toHaveBeenCalled());
    await Promise.resolve();
    expect(
      [...second.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    expect(second.container.querySelector(".chat__suggestions--live")).toBeNull();
  });

  it("waits for a loaded Model list and a Space that speaks the command", async () => {
    const command = vi.fn(async () => ({}));
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const [revision, setRevision] = createSignal(0);
    const transport = {
      command,
      connectionRevision: () => revision(),
      supportsChatSuggestions: () => revision() >= 1,
    } as unknown as Commands;
    view({ models, providers: modelProviders, commands: transport });

    // No Model list yet and no accepted hello: nothing is asked.
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());
    flush(() => setModels(modelChoices));
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    // A greeting at the compatible protocol makes the request leave at once.
    flush(() => setRevision(1));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
  });

  it("skips suggestions for an empty chat that already holds a draft", async () => {
    const command = vi.fn(async () => ({}));
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const screen = view({
      models,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My draft" } }));
    flush(() => setModels(modelChoices));
    await Promise.resolve();
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());
  });

  it("keeps a draft and focus through late suggestions, a Model readback, and a reconnect", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const [revision, setRevision] = createSignal(0);
    const transport = {
      command,
      connectionRevision: () => revision(),
      supportsChatSuggestions: () => revision() >= 1,
    } as unknown as Commands;
    const screen = view({ models, providers: modelProviders, commands: transport });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    // The Model list reads back and the connection greets; only then may the
    // one suggestion request leave.
    flush(() => setModels(modelChoices));
    flush(() => setRevision(1));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    input.focus();
    flush(() => fireEvent.input(input, { target: { value: "My draft stays" } }));
    // A reconnect while the answer is in flight must not ask again, replace
    // the draft, or pull focus away from the composer.
    flush(() => setRevision(2));
    resolveAnswer({
      suggestions: ["Late one", "Late two", "Late three"],
      from_model: true,
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(input.value).toBe("My draft stays");
    expect(document.activeElement).toBe(input);
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual([
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ]);
    expect(command.mock.calls.filter(([name]) => name === "chat_suggestions")).toHaveLength(1);
  });

  it("keeps the welcome panel out of a loading Chat and out of a Chat with history", () => {
    const loading = view({ conversationLoaded: false });
    expect(loading.container.querySelector(".chat__stream--loading")).toBeTruthy();
    expect(loading.container.querySelector(".chat__empty-greeting")).toBeNull();
    expect(loading.container.querySelector(".chat__empty-ready")).toBeNull();
    expect(loading.container.querySelectorAll(".chat__suggestion")).toHaveLength(0);
    cleanup();

    const history = view({
      messages: [message("Earlier note", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    expect(history.container.querySelector(".chat__empty")).toBeNull();
    expect(history.container.querySelector(".chat__empty-greeting")).toBeNull();
    expect(history.container.querySelector(".chat__suggestion")).toBeNull();
    expect(history.container.textContent).toContain("Earlier note");
  });

  it("recovers at the foot of existing history instead of showing the welcome screen", async () => {
    const [models, setModels] = createSignal<Model[]>([]);
    const [providers, setProviders] = createSignal<Provider[]>([]);
    const screen = view({
      bot: { ...bot, model: null },
      models,
      providers,
      messages: [message("Earlier note", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    // The missing Model waits inline under the history; the first-run
    // welcome card, its avatar, and the empty block stay out of the stream.
    expect(screen.container.querySelector(".chat-onboarding--inline")).toBeTruthy();
    expect(screen.container.querySelector(".chat-onboarding--empty")).toBeNull();
    expect(screen.container.querySelector(".chat-welcome__avatar")).toBeNull();
    expect(element(screen.container, ".chat-welcome__title").textContent).toBe(
      "Model not ready yet",
    );
    expect(element(screen.container, ".chat-welcome__copy").textContent).toContain(
      "Connect a model and we can start chatting.",
    );
    expect(screen.container.querySelector(".chat__empty")).toBeNull();
    // Another client connects a Space Provider with a default Model.
    flush(() => {
      setProviders(modelProviders);
      setModels(modelChoices);
    });
    await waitFor(() =>
      expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull(),
    );
    expect(element(screen.container, ".chat-onboarding__ready-note").textContent).toBe(
      "Model is ready — you can continue chatting.",
    );
    expect(screen.container.querySelector(".chat__empty")).toBeNull();
    expect(screen.container.textContent).toContain("Earlier note");
  });

  // A Chat the reader opens at a named Message holds at that Message: the
  // newest reply does not pull the stream to the foot underneath them.
  it("holds at the Message it was opened at until the reader sends", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const [focusMessage, setFocusMessage] = createSignal<string | null>(null);
    const [draft, setDraft] = createSignal("");
    const [edits, _setEdits] = createSignal(0);
    const scrolled: (string | null)[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
      scrolled.push(this.getAttribute("data-message"));
    };
    try {
      const screen = render(() => {
        const ports = chatPortsFromFlat({
          conversationId: "h1",
          conversationLoaded: true,
          account: account,
          users: [],
          commands: commands,
          pageEvents: 0,
          bot: bot,
          models: modelChoices,
          providers: modelProviders,
          computer: computer,
          get messages() {
            return messages();
          },
          files: {},
          approvals: [],
          credentials: [],
          questions: {},
          decidingQuestion: null,
          answering: null,
          submitting: false,
          status: "idle",
          inFlightMode: "steer",
          queue: null,
          busy: false,
          canStop: false,
          stopping: false,
          onStop: () => undefined,
          activity: null,
          stopped: null,
          focus: null,
          get focusMessage() {
            return focusMessage();
          },
          onFocused: () => setFocusMessage(null),
          deciding: null,
          error: null,
          onSaveCredential: () => undefined,
          onGrantCredential: () => undefined,
          onDeclineCredential: () => undefined,
          onDecide: () => undefined,
          onDecideQuestion: () => undefined,
          onAllowAll: () => undefined,
          onBack: () => undefined,
          onBot: () => undefined,
          screenOpen: false,
          onScreenToggle: () => undefined,
          waiting: null,
          waitingRun: null,
          claim: false,
          onClaimed: () => undefined,
          controlRequestPending: false,
          onControlRequest: () => undefined,
          get draft() {
            return draft();
          },
          get edits() {
            return edits();
          },
          onDraft: (text: string) => setDraft(text),
          onEdit: (text: string) => setDraft(text),
          onSend: async () => "sent",
        });
        return <ChatView {...ports} />;
      });
      const stream = element<HTMLElement>(screen.container, ".chat__stream");
      Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });

      // The Chat opens at the newest Message.
      await waitFor(() => expect(stream.scrollTop).toBe(1000));

      // A Message the page opens the Chat at takes the scroll and holds it.
      setFocusMessage("m1");
      await waitFor(() => expect(scrolled).toContain("m1"));
      stream.scrollTop = 300;
      setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
      // Solid flushes the update and the stream's own scroll on deferred turns.
      // Drain both before reading where the stream sits, so a missing guard is
      // caught rather than read a moment before the foot-scroll lands.
      await new Promise((resolve) => setTimeout(resolve, 0));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(stream.scrollTop).toBe(300);

      // Sending joins the conversation at the foot again.
      flush(() =>
        fireEvent.input(element(screen.container, ".composer__input"), {
          target: { value: "hello" },
        }),
      );
      fireEvent.submit(element(screen.container, ".composer"));
      await waitFor(() => expect(draft()).toBe(""));
      setMessages((sent) => [...sent, message("fourth", "bot", "2026-01-01T00:03:00.000Z", "m4")]);
      await waitFor(() => expect(stream.scrollTop).toBe(1000));
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
  });

  it("follows new Messages only while the reader is at the foot", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const screen = render(() => {
      const ports = chatPortsFromFlat({
        conversationId: "h1",
        conversationLoaded: true,
        account: account,
        users: [],
        commands: commands,
        pageEvents: 0,
        bot: bot,
        models: modelChoices,
        providers: modelProviders,
        computer: computer,
        get messages() {
          return messages();
        },
        files: {},
        approvals: [],
        credentials: [],
        questions: {},
        decidingQuestion: null,
        answering: null,
        submitting: false,
        status: "idle",
        inFlightMode: "steer",
        queue: null,
        busy: false,
        canStop: false,
        stopping: false,
        onStop: () => undefined,
        activity: null,
        stopped: null,
        focus: null,
        get focusMessage() {
          return null;
        },
        onFocused: () => undefined,
        deciding: null,
        error: null,
        onSaveCredential: () => undefined,
        onGrantCredential: () => undefined,
        onDeclineCredential: () => undefined,
        onDecide: () => undefined,
        onDecideQuestion: () => undefined,
        onAllowAll: () => undefined,
        onBack: () => undefined,
        onBot: () => undefined,
        screenOpen: false,
        onScreenToggle: () => undefined,
        waiting: null,
        waitingRun: null,
        claim: false,
        onClaimed: () => undefined,
        controlRequestPending: false,
        onControlRequest: () => undefined,
        draft: "",
        get edits() {
          return 0;
        },
        onDraft: () => undefined,
        onEdit: () => undefined,
        onSend: async () => "sent",
      });
      return <ChatView {...ports} />;
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));

    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);

    stream.scrollTop = 600;
    fireEvent.scroll(stream);
    setMessages((held) => [...held, message("fourth", "bot", "2026-01-01T00:03:00.000Z", "m4")]);
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("offers one latest entry away from the foot and turns it into new messages without moving", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const screen = view({ messages });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    expect(screen.container.querySelector("[data-chat-return]")).toBeNull();

    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    await waitFor(() =>
      expect(element(screen.container, '[data-chat-return="latest"]').textContent).toContain(
        "Back to latest",
      ),
    );
    expect(
      element(screen.container, '[data-chat-return="latest"]').getAttribute("aria-label"),
    ).toBe("Back to latest");

    setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
    await waitFor(() =>
      expect(element(screen.container, '[data-chat-return="new"]').textContent).toContain(
        "New messages",
      ),
    );
    const entry = element<HTMLButtonElement>(screen.container, '[data-chat-return="new"]');
    expect(entry.getAttribute("data-chat-return-state")).toBe("new");
    expect(entry.getAttribute("aria-label")).toBe("New messages — back to latest");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);

    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    await waitFor(() => expect(screen.container.querySelector("[data-chat-return]")).toBeNull());
    setMessages((held) => [...held, message("fourth", "bot", "2026-01-01T00:03:00.000Z", "m4")]);
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("does not count an older page or a height change as new messages", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const screen = view({ messages });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    await waitFor(() =>
      expect(element(screen.container, '[data-chat-return="latest"]')).toBeTruthy(),
    );

    // Loading an older page prepends a Message; the latest Message is the same.
    setMessages((held) => [message("older", "user", "2025-12-31T23:00:00.000Z", "m0"), ...held]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(element(screen.container, "[data-chat-return]").getAttribute("data-chat-return")).toBe(
      "latest",
    );
    expect(stream.scrollTop).toBe(300);

    // An image loading changes the content height but is not a new Message or
    // a reason to drag the reader.
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1400 });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);
    expect(element(screen.container, "[data-chat-return]").getAttribute("data-chat-return")).toBe(
      "latest",
    );

    // Near the foot the entry retracts and new Messages follow again.
    stream.scrollTop = 990;
    fireEvent.scroll(stream);
    await waitFor(() => expect(screen.container.querySelector("[data-chat-return]")).toBeNull());
    setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
    await waitFor(() => expect(stream.scrollTop).toBe(1400));
  });

  it("locates a folded document row and returns to the first place after folding only auto-opened groups", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4", "g1", "g2", "g3", "g4"]);
    const [messages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"], { run: "r1" }),
      docMessage("m3", "3", ["g1", "g2", "g3", "g4"], {
        run: "r2",
        at: "2026-01-01T00:02:00.000Z",
      }),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() =>
      expect(screen.container.querySelectorAll(".message-docs__head")).toHaveLength(2),
    );
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1600,
      clientHeight: 400,
      tops: { m1: 320, m2: 520, m3: 1100 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Keep my draft" } }));
    const heads = Array.from(
      screen.container.querySelectorAll<HTMLButtonElement>(".message-docs__head"),
    );
    // The reader manually opens the second group before locating anything.
    flush(() => fireEvent.click(heads[1]!, { detail: 1 }));
    await waitFor(() => expect(heads[1]?.getAttribute("aria-expanded")).toBe("true"));

    const scrolled: Element[] = [];
    const restore = mockScrollIntoView((target) => {
      scrolled.push(target);
      layout.scrollTop = 700;
    });
    try {
      flush(() =>
        setLocate({ request: 1, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() => {
        const row = screen.container.querySelector<HTMLElement>(
          '[data-file="f3"][data-source-message="m2"]',
        );
        expect(row?.getAttribute("data-located")).toBe("true");
      });
      const row = element<HTMLElement>(
        screen.container,
        '[data-file="f3"][data-source-message="m2"]',
      );
      expect(row.hidden).toBe(false);
      expect(row.getAttribute("data-locate-highlight")).toBe("true");
      expect(row.contains(document.activeElement)).toBe(true);
      expect(heads[0]?.getAttribute("aria-expanded")).toBe("true");
      expect(element(screen.container, '[data-chat-return="previous"]').textContent).toContain(
        "Back to where I was",
      );
      expect(scrolled.at(-1)).toBe(row);

      // A second locate keeps the first return point.
      flush(() =>
        setLocate({ request: 2, chatId: "h1", kind: "file", messageId: "m2", fileId: "f4" }),
      );
      await waitFor(() =>
        expect(
          element<HTMLElement>(
            screen.container,
            '[data-file="f4"][data-source-message="m2"]',
          ).getAttribute("data-located"),
        ).toBe("true"),
      );

      // The layout reflows before the return. The original Message and its
      // offset still place the reader, not the old absolute scrollTop.
      layout.tops.m1 = 360;
      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(340));
      await waitFor(() =>
        expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull(),
      );
      await waitFor(() => expect(heads[0]?.getAttribute("aria-expanded")).toBe("false"));
      expect(heads[1]?.getAttribute("aria-expanded")).toBe("true");
      await waitFor(() => expect(row.hidden).toBe(true));
      expect(document.activeElement).toBe(element(screen.container, 'article[data-message="m1"]'));
      expect(input.value).toBe("Keep my draft");
    } finally {
      restore();
    }
  });

  it("returns to the foot and follows when the reader was at the foot", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [messages, setMessages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"]),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() => expect(screen.container.querySelector(".message-docs__head")).toBeTruthy());
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 1200,
      scrollHeight: 1200,
      clientHeight: 400,
      tops: { m1: 900, m2: 1000 },
    };
    installStreamLayout(stream, layout);
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 400;
    });
    try {
      flush(() =>
        setLocate({ request: 3, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() =>
        expect(
          element<HTMLElement>(screen.container, '[data-file="f3"]').getAttribute("data-located"),
        ).toBe("true"),
      );
      expect(element(screen.container, '[data-chat-return="previous"]')).toBeTruthy();
      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(1200));
      await waitFor(() =>
        expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull(),
      );
      layout.scrollHeight = 1400;
      setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
      await waitFor(() => expect(layout.scrollTop).toBe(1400));
      expect(screen.container.querySelector("[data-chat-return]")).toBeNull();
    } finally {
      restore();
    }
  });

  it("keeps one action when new messages arrive with a return point, and keeps the news after returning", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [messages, setMessages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"]),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() => expect(screen.container.querySelector(".message-docs__head")).toBeTruthy());
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1600,
      clientHeight: 400,
      tops: { m1: 320, m2: 520 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 700;
    });
    try {
      flush(() =>
        setLocate({ request: 4, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() =>
        expect(element(screen.container, '[data-chat-return="previous"]')).toBeTruthy(),
      );
      setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
      await waitFor(() =>
        expect(screen.container.querySelector('[data-chat-return-state="new"]')).toBeTruthy(),
      );
      const entries = screen.container.querySelectorAll("[data-chat-return]");
      expect(entries).toHaveLength(1);
      expect(entries[0]?.getAttribute("data-chat-return")).toBe("previous");
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(layout.scrollTop).toBe(700);

      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() =>
        expect(element(screen.container, '[data-chat-return="new"]').textContent).toContain(
          "New messages",
        ),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(300));
    } finally {
      restore();
    }
  });

  it("keeps the reading place when the anchor or target is gone", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [messages, setMessages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"]),
      message("later", "bot", "2026-01-01T00:02:00.000Z", "m3"),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() => expect(screen.container.querySelector(".message-docs__head")).toBeTruthy());
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1600,
      clientHeight: 400,
      tops: { m1: 320, m2: 520, m3: 1200 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 700;
    });
    try {
      // A locate request for another Chat is dropped without touching the view.
      flush(() =>
        setLocate({ request: 5, chatId: "h2", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(layout.scrollTop).toBe(300);
      expect(screen.container.querySelector("[data-located]")).toBeNull();
      expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull();

      // A target that disappeared from the loaded Messages changes nothing.
      flush(() =>
        setLocate({ request: 6, chatId: "h1", kind: "file", messageId: "m2", fileId: "gone" }),
      );
      await waitFor(() =>
        expect(screen.container.textContent).toContain(
          "That item is no longer in this conversation.",
        ),
      );
      expect(layout.scrollTop).toBe(300);
      expect(screen.container.querySelector("[data-located]")).toBeNull();

      // Locate for real, then remove the anchor Message; returning stays put,
      // says so, and offers the way to the latest Message.
      flush(() =>
        setLocate({ request: 7, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() =>
        expect(
          element<HTMLElement>(screen.container, '[data-file="f3"]').getAttribute("data-located"),
        ).toBe("true"),
      );
      setMessages((held) => held.filter((known) => known.id !== "m1"));
      await new Promise((resolve) => setTimeout(resolve, 0));
      const before = layout.scrollTop;
      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() =>
        expect(screen.container.textContent).toContain("Your earlier place is no longer here."),
      );
      expect(layout.scrollTop).toBe(before);
      expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull();
      expect(screen.container.querySelector('[data-chat-return="latest"]')).toBeTruthy();
    } finally {
      restore();
    }
  });

  it("lands a deep link on the real row of an empty continuation Message", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [focusMessage, setFocusMessage] = createSignal<string | null>("m2");
    const onFocused = vi.fn(() => setFocusMessage(null));
    const screen = view({
      files,
      messages: [
        docMessage("m1", "1", ["f1", "f2"], { run: "r1" }),
        docMessage("m2", "2", ["f3", "f4"], {
          run: "r1",
          at: "2026-01-01T00:02:00.000Z",
        }),
      ],
      focusMessage,
      onFocused,
    });
    const restore = mockScrollIntoView(() => {});
    try {
      await waitFor(() => expect(onFocused).toHaveBeenCalled());
      const row = element<HTMLElement>(
        screen.container,
        '[data-file="f3"][data-source-message="m2"]',
      );
      expect(row.hidden).toBe(false);
      expect(element(screen.container, ".message-docs__head").getAttribute("aria-expanded")).toBe(
        "true",
      );
      expect(row.contains(document.activeElement)).toBe(true);
    } finally {
      restore();
    }
  });

  it("does not jump to the foot before a deep-linked Card takes focus", async () => {
    const scrolled: (string | null)[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
      scrolled.push(this.getAttribute("data-approval"));
    };
    try {
      const screen = view({ approvals: [firstUse], focus: "a1" });
      const stream = element<HTMLElement>(screen.container, ".chat__stream");
      Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
      await waitFor(() => expect(scrolled).toContain("a1"));
      expect(stream.scrollTop).toBe(0);
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
  });

  it("follows a Card appended by a status change only at the foot", async () => {
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const [status, setStatus] = createSignal<ChatStatus>("idle");
    const screen = view({
      approvals,
      status,
      messages: [message("first", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));

    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    setStatus("waiting");
    setApprovals([firstUse]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);

    stream.scrollTop = 600;
    fireEvent.scroll(stream);
    setApprovals([{ ...firstUse, approval: "a2", action: "act2" }]);
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("releases a missing deep-link target after the authoritative read", async () => {
    const [focus, setFocus] = createSignal<string | null>("missing");
    const screen = view({
      focus,
      onFocused: () => setFocus(null),
      messages: [
        message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
        message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
      ],
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
    await waitFor(() => expect(focus()).toBeNull());
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("waits for the first Run card before landing the stream", async () => {
    const [ready, setReady] = createSignal(false);
    const screen = view({
      conversationLoaded: ready,
      messages: [message("first", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
    // The calm spinner waits out the short grace so a fast read never flashes.
    expect(screen.queryByText(t("chat.loading"))).toBeNull();
    expect(stream.classList.contains("chat__stream--loading")).toBe(true);
    // Loading is its own exclusive branch: no rows render before the stream is ready.
    expect(screen.container.querySelector(".chat-row")).toBeNull();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(0);
    await waitFor(() => expect(screen.getByText(t("chat.loading"))).toBeTruthy());

    setReady(true);
    await waitFor(() => expect(screen.container.querySelector(".chat-row")).toBeTruthy());
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    expect(screen.container.querySelector(".chat__loading")).toBeNull();
  });

  it("shows the calm loading spinner only after 300ms and clears it when ready", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const [state, setState] = createSignal<"loading" | "ready">("loading");
      const screen = view({
        conversationLoadState: state,
        conversationLoaded: () => state() === "ready",
        messages: [],
      });
      flush();
      expect(screen.queryByText(t("chat.loading"))).toBeNull();
      await vi.advanceTimersByTimeAsync(299);
      flush();
      expect(screen.queryByText(t("chat.loading"))).toBeNull();
      await vi.advanceTimersByTimeAsync(1);
      flush();
      const loading = screen.getByText(t("chat.loading")).parentElement;
      expect(loading).toBeTruthy();
      expect(loading?.children).toHaveLength(2);
      expect(loading?.firstElementChild?.getAttribute("aria-hidden")).toBe("true");

      setState("ready");
      flush();
      expect(screen.queryByText(t("chat.loading"))).toBeNull();

      // A later load starts a fresh 300ms wait; an earlier timer cannot reopen it.
      setState("loading");
      flush();
      await vi.advanceTimersByTimeAsync(299);
      flush();
      expect(screen.queryByText(t("chat.loading"))).toBeNull();
      await vi.advanceTimersByTimeAsync(1);
      flush();
      expect(screen.getByText(t("chat.loading"))).toBeTruthy();
      setState("ready");
      flush();
      await vi.advanceTimersByTimeAsync(500);
      flush();
      expect(screen.queryByText(t("chat.loading"))).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows background work in the work row instead of a Chat header pill", () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
      waiting: null,
      background: [
        {
          subagent: "s1",
          title: "Research",
          status: "running",
          run: "r1",
        },
      ],
    } as Chat;
    const screen = view({ chat, background: chat.background });
    expect(screen.getByText("Working…")).toBeTruthy();
    expect(screen.queryByText("Research · Working")).toBeNull();
    expect(screen.container.querySelector("header")?.textContent).not.toContain("Research");
  });

  it("shows a dismissible low-quota banner in Chat when monthly quota is below 20%", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 9_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: true,
              exhausted: false,
            },
            allow_personal_providers: true,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    const screen = view({ commands });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain("$9.00"),
    );
    const dismiss = screen.getByRole<HTMLButtonElement>("button", { name: "Dismiss" });
    expect(dismiss).toBeTruthy();
    expect(dismiss.classList.contains("icon-btn")).toBe(true);
    expect(dismiss.classList.contains("icon-btn--xs")).toBe(true);
    expect(dismiss.getAttribute("aria-label")).toBe("Dismiss");
    fireEvent.click(dismiss);
    await waitFor(() => expect(screen.container.querySelector(".chat__quota-banner")).toBeNull());
  });

  it("warns about paused Hosted Compute even when the Bot runs a Personal Model", async () => {
    // Personal Models bypass Space quota, but a billed Hosted Computer does
    // not: its pause stops the Chat whatever Model answers the Step.
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: true,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: true,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "personal" }],
      computer: { ...computer, kind: "hosted", space: true },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Hosted Compute is paused",
      ),
    );
  });

  // Hosted Compute belongs to the Computer's owner: a viewer of a shared Bot
  // pays nothing for it, so the banner must not dress the viewer's own quota up
  // as the reason the Computer stops.
  it("shows a shared Computer's owner limit without the viewer's own amount", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 9_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: true,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer has reached its owner's monthly Space spending limit; ask the Computer's owner or a Space Admin",
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.computeOwnerLimit"),
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner")?.textContent ?? "";
    expect(banner).toContain("Files in its working directory are kept");
    expect(banner).not.toContain("$9.00");
    expect(banner).not.toContain("Monthly Space quota is low");
  });

  it("does not report an unverifiable Hosted Compute quota as the owner's limit", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason: "cannot verify Hosted Compute spending quota right now; please try again",
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.computeUnavailable"),
      ),
    );
    expect(screen.container.querySelector(".chat__quota-banner")?.textContent).not.toContain(
      "owner's monthly Space spending limit",
    );
  });

  it("shows the owner their own amount on their billed Computer", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 10_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: true,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.memberExhaustedAdmin", {
          spent: "$10.00",
          limit: "$10.00",
        }),
      ),
    );
    expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain("$10.00");
    cleanup();

    const memberScreen = view({
      commands,
      account: { ...account, is_admin: false, role: "member" },
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(memberScreen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.memberExhausted", {
          spent: "$10.00",
          limit: "$10.00",
        }),
      ),
    );
  });

  it("keeps a billed Computer's Chat quiet when only managed Models are paused", async () => {
    // A Models-only pause leaves Space and Personal Models running and the
    // credit balance intact. The Computer still bills, but nothing here is
    // paused or spent, so the header shows no banner.
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 100_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 99_000_000,
              suspended: false,
              global_paused: true,
              low_credit: false,
              // A Model-only pause folds into `exhausted` on the wire.
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    for (const scope of ["space", "personal"] as const) {
      const screen = view({
        commands,
        models: [{ ...chatModel("m1", "GPT-5", true), scope }],
        computer: { ...computer, kind: "hosted" },
      });
      // Apply the resolved quota and capability answers.
      await Promise.resolve();
      flush();
      expect(screen.container.querySelector(".chat__quota-banner")).toBeNull();
      cleanup();
    }
  });

  it("still names spent credit on a billed Computer", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [chatModel("m1", "GPT-5", true)],
      computer: { ...computer, kind: "hosted" },
    });
    const quotaBanner = await waitFor(() => {
      const found = screen.container.querySelector(".chat__quota-banner");
      expect(found?.textContent).toContain("Your Account Credits are used up");
      return found;
    });
    expect(quotaBanner?.classList.contains("banner--warning")).toBe(true);
    const banner = screen.container.querySelector(".chat__quota-banner")?.textContent ?? "";
    expect(banner).toContain(
      "The Hosted Computer stopped; files in its working directory are kept",
    );
    expect(banner).not.toContain("Space Admin");
    expect(banner).toContain("Check Credits in Console");
    expect(screen.container.querySelector(".chat__quota-banner a")).toBeNull();
  });

  it("offers the Operator support link to a Space Owner or Admin", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      allowPersonalProviders: true,
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Your Account Credits are used up",
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner");
    expect(banner?.textContent).not.toContain("Space Admin");
    expect(banner?.textContent).toContain("You can also switch to your own model.");
    const link = banner?.querySelector<HTMLAnchorElement>(".banner__action a");
    expect(link?.textContent).toBe("Request more credits");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
    expect(link?.getAttribute("target")).toBe("_blank");
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    expect(screen.getByRole("button", { name: "Dismiss" })).toBeTruthy();
  });

  it("keeps a Free Deployment Model quiet and ready at zero credits (J1/J2)", async () => {
    const freeModel: Model = {
      ...chatModel("m-free", "GPT-4o mini", true),
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 0,
              spent_micro_usd: 0,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [freeModel],
      messages: [],
    });
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("button", { name: "Dismiss" })).toBeNull();
    expect(screen.getByRole("textbox")).toBeTruthy();
  });

  it("suppresses the top quota banner on an empty Space first-run welcome (Single Voice)", async () => {
    const paidModel: Model = {
      ...chatModel("m-paid", "GPT-4o", false),
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 0,
              spent_micro_usd: 0,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [paidModel],
      providers: [{ ...modelProviders[0]!, scope: "deployment" }],
      messages: [],
    });
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("button", { name: "Dismiss" })).toBeNull();
  });

  it("offers Switch model in the quota banner when a Free Deployment Model can replace a pinned paid one (J6a)", async () => {
    const paidModel: Model = {
      ...chatModel("m-paid", "GPT-4o", false),
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const freeModel: Model = {
      ...chatModel("m-free", "GPT-4o mini", true),
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      bot: { ...bot, model: "m-paid" },
      models: [paidModel, freeModel],
      onBotModel: vi.fn(async () => true),
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "Switch model" })).toBeTruthy());
  });

  it("shows paused rather than exhausted when global_paused drops the default Deployment Model (J7)", async () => {
    const paidModel: Model = {
      ...chatModel("m-paid", "GPT-4o", false),
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: true,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [paidModel],
      providers: [{ ...modelProviders[0]!, scope: "deployment" }],
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() => expect(screen.getByText(/Deployment Models are paused/i)).toBeTruthy());
    expect(screen.queryByText(/Your Account Credits are used up/i)).toBeNull();
  });

  it("uses compute-only credit wording when a Free Deployment Model runs on an owned billed Computer (J8)", async () => {
    const freeModel: Model = {
      ...chatModel("m-free", "GPT-4o mini", true),
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 10_000_000,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [freeModel],
      computer: { ...computer, kind: "hosted" },
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() =>
      expect(screen.getByText(t("chat.quotaBanner.computeExhausted"))).toBeTruthy(),
    );
    expect(screen.queryByText(/switch to your own model/i)).toBeNull();
    cleanup();

    // A 0-credit user on a Free Deployment Model still sees another User's drained Hosted Computer banner.
    const sharedDrained = view({
      commands,
      models: [freeModel],
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer cannot run because its owner's Deployment credit is exhausted; ask the Computer's owner or run on a Local Computer",
      },
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() =>
      expect(
        sharedDrained.getByText(t("chat.quotaBanner.computeOwnerCredit"), { exact: false }),
      ).toBeTruthy(),
    );
  });

  it("does not offer a personal Model when the Space does not allow one", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: false,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      allowPersonalProviders: false,
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Your Account Credits are used up",
      ),
    );
    expect(screen.container.querySelector(".chat__quota-banner")?.textContent).not.toContain(
      "switch to your own model",
    );
  });

  it("guides a Member to Credits in Console and shows the Operator credit link", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      account: { ...account, is_admin: false, role: "member" },
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Your Account Credits are used up",
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner");
    expect(banner?.textContent).not.toContain("Contact the Space Owner");
    expect(banner?.textContent).not.toContain("Space Admin");
    expect(banner?.querySelector<HTMLAnchorElement>(".banner__action a")?.textContent).toBe(
      "Request more credits",
    );
  });

  it("explains a quota failure in a Bot Message with the reader's role", async () => {
    const raw =
      "I could not answer: your Account Deployment credit is exhausted ($1.00 / $2.00); check Billing in Console or switch to a Space or Personal Model";
    const memberView = view({
      account: { ...account, is_admin: false, role: "member" },
      messages: [docMessage("m1", "1", [], { text: raw })],
    });
    await waitFor(() =>
      expect(memberView.container.textContent).toContain(
        t("chat.failure.quota.deployment_credit_member"),
      ),
    );
    expect(memberView.container.textContent).not.toContain("Contact the Space Owner");
    cleanup();

    const ownerView = view({
      messages: [docMessage("m1", "1", [], { text: raw })],
    });
    await waitFor(() =>
      expect(ownerView.container.textContent).toContain(
        t("chat.failure.quota.deployment_credit_admin"),
      ),
    );
    expect(ownerView.container.textContent).not.toContain("Space Admin");
  });

  it("names suspended access instead of spent credit alongside a Model pause", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 100_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 99_000_000,
              suspended: true,
              global_paused: true,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [chatModel("m1", "GPT-5", true)],
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.creditSuspendedAdmin"),
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner");
    expect(banner?.textContent).not.toContain("credit is used up");
    const link = banner?.querySelector<HTMLAnchorElement>(".banner__action a");
    expect(link?.textContent).toBe("Contact Operator");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
  });

  it("names only managed Models when a Deployment Model is paused", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 100_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 99_000_000,
              suspended: false,
              global_paused: true,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Deployment Models are paused",
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner")?.textContent ?? "";
    expect(banner).not.toContain("Hosted Computers");
  });

  // A shared Bot's Space Model spend still counts against the viewer's own
  // monthly limit, even though the Computer it runs on belongs to another
  // User; a Deployment Model draws from Account credit instead.
  it("evaluates the viewer's own Space limit only for Space Models on another User's billed Computer", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 10_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: true,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const spaceScreen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: { ...computer, kind: "hosted", owner: "u2" },
    });
    await waitFor(() =>
      expect(
        spaceScreen.getByText(
          t("chat.quotaBanner.memberExhaustedAdmin", {
            spent: "$10.00",
            limit: "$10.00",
          }),
          { exact: false },
        ),
      ).toBeTruthy(),
    );
    cleanup();

    const depScreen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      computer: { ...computer, kind: "hosted", owner: "u2" },
    });
    await Promise.resolve();
    flush();
    expect(depScreen.queryByRole("button", { name: "Dismiss" })).toBeNull();
    cleanup();
  });

  it("hides the viewer's own Deployment credit on another User's Hosted Computer and shows owner-safe drain wording", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: true,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    // Without a drain on the owner's Computer, a Space Model on another User's
    // billed Computer must not display the viewer's own exhausted/suspended credit.
    const healthyOther = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: { ...computer, kind: "hosted", owner: "u2" },
    });
    await Promise.resolve();
    flush();
    expect(healthyOther.queryByRole("button", { name: "Dismiss" })).toBeNull();
    cleanup();

    // When the owner's Computer drains for exhausted credit, show owner-safe wording.
    const creditDrained = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer cannot run because its owner's Deployment credit is exhausted; ask the Computer's owner or run on a Local Computer",
      },
    });
    await waitFor(() =>
      expect(
        creditDrained.getByText(t("chat.quotaBanner.computeOwnerCredit"), { exact: false }),
      ).toBeTruthy(),
    );
    cleanup();

    // When the owner's free or billed Computer drains for suspension, show owner-safe wording.
    const suspendedDrained = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer is suspended by the Deployment Operator; ask the Computer's owner or run on a Local Computer",
      },
    });
    await waitFor(() =>
      expect(
        suspendedDrained.getByText(t("chat.quotaBanner.computeOwnerSuspended"), { exact: false }),
      ).toBeTruthy(),
    );
    cleanup();
  });

  it("warns the owner of a free Hosted Computer when their Account is suspended", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 0,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 10_000_000,
              suspended: true,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 0,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "personal" }],
      computer: { ...computer, kind: "hosted", owner: "u1" },
    });
    await waitFor(() =>
      expect(
        screen.getByText(t("chat.quotaBanner.creditSuspendedAdmin"), { exact: false }),
      ).toBeTruthy(),
    );
  });

  it("does not show Space monthly limit exhaustion for Deployment Models or multi-Space billed Compute", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 10_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: true,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 50_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 49_000_000,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: false,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    for (const scope of ["deployment", "personal"] as const) {
      const screen = view({
        commands,
        models: [{ ...chatModel("m1", "GPT-5", true), scope }],
        computer: { ...computer, kind: "hosted", owner: "u1" },
      });
      await Promise.resolve();
      flush();
      expect(screen.queryByRole("button", { name: "Dismiss" })).toBeNull();
      cleanup();
    }
  });

  // The capability read can still hold the state from when the Computer was
  // opened; the per-round quota read is the one that sees a new pause.
  it("warns about a paused free Hosted Computer when only the quota read knows", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: true,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 0,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [chatModel("m1", "GPT-5", true)],
      computer: { ...computer, kind: "hosted", space: true },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Hosted Compute is paused",
      ),
    );
  });

  it("waits for the authoritative read before releasing a missing cached Card focus", async () => {
    const [revalidating, setRevalidating] = createSignal(true);
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const [focus, setFocus] = createSignal<string | null>("a2");
    const onFocused = vi.fn(() => setFocus(null));
    const screen = view({
      conversationLoaded: true,
      conversationRevalidating: revalidating,
      focus,
      approvals,
      onFocused,
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(onFocused).not.toHaveBeenCalled();
    expect(focus()).toBe("a2");
    setApprovals([{ ...firstUse, approval: "a2" }]);
    setRevalidating(false);
    await waitFor(() => expect(onFocused).toHaveBeenCalled());
    expect(focus()).toBeNull();
    expect(screen.container.querySelector('[data-approval="a2"]')).toBeTruthy();
  });
});

describe("ChatView offline send", () => {
  it("keeps the draft and shows the unsent note without adding history or resending after reconnect", async () => {
    const onSend = vi.fn<ChatViewProps["onSend"]>(async () => "sent");
    const screen = view({ onSend });
    const input = screen.getByRole<HTMLTextAreaElement>("textbox");
    const form = input.closest("form");
    if (!form) throw new Error("no composer form");
    flush(() => fireEvent.input(input, { target: { value: "Keep this draft" } }));
    flush(() => window.dispatchEvent(new Event("offline")));
    flush(() => fireEvent.submit(form));
    await Promise.resolve();
    flush();

    expect(onSend).not.toHaveBeenCalled();
    expect(input.value).toBe("Keep this draft");
    const note = screen.getByText(t("chat.send.offline"));
    expect(note.textContent).toBe(t("chat.send.offline"));
    expect(input.getAttribute("aria-describedby")).toContain(note.id);
    expect(screen.queryByRole("article")).toBeNull();

    // Reconnecting does not send on the reader's behalf; the note stays until
    // the reader edits or sends again.
    flush(() => window.dispatchEvent(new Event("online")));
    await Promise.resolve();
    flush();
    expect(onSend).not.toHaveBeenCalled();
    expect(screen.queryByText(t("chat.send.offline"))).toBeTruthy();
    expect(input.value).toBe("Keep this draft");

    flush(() => fireEvent.input(input, { target: { value: "Keep this draft edited" } }));
    flush();
    expect(screen.queryByText(t("chat.send.offline"))).toBeNull();
    flush(() => fireEvent.submit(form));
    await Promise.resolve();
    flush();
    expect(onSend).toHaveBeenCalledTimes(1);
  });

  it("keeps the short grace in-flight send before three seconds of disconnect and blocks after", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const onSend = vi.fn<ChatViewProps["onSend"]>(async () => "sent");
      const disconnected = {
        command: vi.fn(async () => ({})),
        isConnected: () => false,
      } as unknown as Commands;
      const screen = view({ commands: disconnected, onSend });
      flush();
      const input = screen.getByRole<HTMLTextAreaElement>("textbox");
      const form = input.closest("form");
      if (!form) throw new Error("no composer form");

      flush(() => fireEvent.input(input, { target: { value: "within grace" } }));
      flush(() => fireEvent.submit(form));
      await Promise.resolve();
      flush();
      expect(onSend).toHaveBeenCalledTimes(1);

      flush(() => fireEvent.input(input, { target: { value: "after grace" } }));
      await vi.advanceTimersByTimeAsync(3_000);
      flush();
      flush(() => fireEvent.submit(form));
      await Promise.resolve();
      flush();
      expect(onSend).toHaveBeenCalledTimes(1);
      expect(input.value).toBe("after grace");
      expect(screen.getByText(t("chat.send.offline")).textContent).toBe(t("chat.send.offline"));
    } finally {
      vi.useRealTimers();
    }
  });
});
