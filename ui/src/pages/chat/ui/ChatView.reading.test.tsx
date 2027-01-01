import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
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
  RunActivity,
  RunSummary,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { setTimeZonePreference, timeOfDay } from "@/shared/lib/format";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { stubClipboard, stubMatchMedia } from "@/test/browserEnv";
import { fileOf } from "@/test/builders";
import {
  domRect,
  installStreamLayout,
  mockScrollIntoView,
  type StreamLayout,
} from "@/test/readingLayout";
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
  testGroup,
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

describe("ChatView reading layout, dates, and touch actions", () => {
  const phoneChat = { id: "h1", bot: "b1", bot_usable: true } as Chat;
  const phoneTime = "2026-01-02T09:42:00.000Z";

  function phonePointer(
    type: string,
    init: {
      pointerType?: string;
      pointerId?: number;
      isPrimary?: boolean;
      clientX?: number;
      clientY?: number;
    } = {},
  ): MouseEvent {
    const event = new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      button: 0,
      clientX: init.clientX ?? 20,
      clientY: init.clientY ?? 20,
    });
    Object.defineProperties(event, {
      pointerType: { value: init.pointerType ?? "touch" },
      pointerId: { value: init.pointerId ?? 1 },
      isPrimary: { value: init.isPrimary ?? true },
    });
    return event;
  }

  function botWithRun(id: string, text: string, at = phoneTime): Message {
    return {
      ...message(text, "bot", at, id),
      run: "r1",
      run_summary: {
        run: "r1",
        action_count: 2,
        has_details: true,
      } as unknown as RunSummary,
    };
  }

  function triggerOf(container: HTMLElement, messageId: string): HTMLButtonElement {
    const article = element<HTMLElement>(container, `article[data-message="${messageId}"]`);
    return within(article).getByRole("button", { name: /message actions:/i });
  }

  function dividerTimes(container: HTMLElement): HTMLTimeElement[] {
    return [...container.querySelectorAll<HTMLTimeElement>("time[datetime]")];
  }

  it("labels today, yesterday, ordinary dates, and cross-year dates in the reader's zone", () => {
    const old = new Date(2025, 11, 27, 9, 10, 0).toISOString();
    const yesterday = new Date(2026, 0, 1, 18, 6, 0).toISOString();
    const today = new Date(2026, 0, 2, 9, 42, 0).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(2026, 0, 2, 12, 0, 0) });
    try {
      const screen = view({
        chat: phoneChat,
        messages: [
          message("old", "user", old, "m1"),
          message("yesterday", "bot", yesterday, "m2"),
          message("today", "user", today, "m3"),
        ],
      });
      const times = dividerTimes(screen.container);
      expect(times.map((node) => node.textContent)).toEqual([
        `Dec 27, 2025 ${timeOfDay(old)}`,
        `Yesterday ${timeOfDay(yesterday)}`,
        `Today ${timeOfDay(today)}`,
      ]);
      const time = times[0]!;
      expect(time.getAttribute("datetime")).toBe(old);
      expect(time.getAttribute("aria-label")).toContain("2025");
      expect(time.querySelectorAll("span")).toHaveLength(2);

      flush(() => setLocale("zh-CN"));
      const zh = view({
        chat: phoneChat,
        messages: [message("today", "user", today, "m4")],
      });
      expect(dividerTimes(zh.container).map((node) => node.textContent)).toEqual([
        `今天 ${timeOfDay(today)}`,
      ]);
      zh.unmount();
    } finally {
      setLocale("en-US");
      vi.useRealTimers();
    }
  });

  it("opens a same-day time divider at five minutes, not at 4:59", () => {
    const t0 = new Date(2026, 0, 2, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 2, 9, 4, 59).toISOString();
    const t2 = new Date(2026, 0, 2, 9, 5, 0).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(2026, 0, 2, 12, 0, 0) });
    try {
      const four = view({
        chat: phoneChat,
        messages: [message("one", "user", t0, "m1"), message("burst", "bot", t1, "m2")],
      });
      expect(dividerTimes(four.container).map((node) => node.textContent)).toEqual([
        `Today ${timeOfDay(t0)}`,
      ]);
      four.unmount();

      const five = view({
        chat: phoneChat,
        messages: [message("one", "user", t0, "m3"), message("lull", "bot", t2, "m4")],
      });
      const times = dividerTimes(five.container);
      expect(times.map((node) => node.textContent)).toEqual([
        `Today ${timeOfDay(t0)}`,
        timeOfDay(t2),
      ]);
      expect(times[1]?.getAttribute("datetime")).toBe(t2);
      expect(times[1]?.getAttribute("aria-label")).toContain(timeOfDay(t2));
    } finally {
      vi.useRealTimers();
    }
  });

  it("uses the chosen display time zone for day and time groups", () => {
    const before = "2026-01-01T23:00:00.000Z";
    const after = "2026-01-02T01:00:00.000Z";
    vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-01-02T12:00:00.000Z") });
    try {
      flush(() => setTimeZonePreference("Asia/Shanghai"));
      const shanghai = view({
        chat: phoneChat,
        messages: [message("before", "user", before, "m1"), message("after", "bot", after, "m2")],
      });
      expect(dividerTimes(shanghai.container).map((node) => node.textContent)).toEqual([
        "Today 07:00",
        "09:00",
      ]);
      shanghai.unmount();

      flush(() => setTimeZonePreference("UTC"));
      const utc = view({
        chat: phoneChat,
        messages: [message("before", "user", before, "m3"), message("after", "bot", after, "m4")],
      });
      expect(dividerTimes(utc.container).map((node) => node.textContent)).toEqual([
        "Yesterday 23:00",
        "Today 01:00",
      ]);
    } finally {
      flush(() => setTimeZonePreference("system"));
      vi.useRealTimers();
    }
  });

  it("merges the unread note with the day or time divider under one outer spacing", () => {
    const t0 = new Date(2026, 0, 2, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 2, 9, 10, 0).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(2026, 0, 2, 12, 0, 0) });
    try {
      const screen = view({
        chat: phoneChat,
        openReadSeq: "1",
        messages: [
          { ...message("first", "user", t0, "m1"), seq: "1" },
          { ...message("second", "bot", t1, "m2"), seq: "2" },
        ],
      });
      const row = element<HTMLElement>(screen.container, 'article[data-message="m2"]')
        .parentElement!;
      const unread = element<HTMLElement>(row, '[role="note"]');
      const divider = unread.parentElement!;
      const times = [...divider.querySelectorAll<HTMLTimeElement>("time[datetime]")];
      expect(times).toHaveLength(1);
      expect(times[0]?.textContent).toBe(timeOfDay(t1));
      expect(unread.textContent).toBe(t("chat.message.unreadDivider"));
      expect(unread.getAttribute("role")).toBe("note");
      const order = times[0] && unread ? times[0].compareDocumentPosition(unread) : 0;
      expect(order & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect(row.querySelectorAll('[role="note"]')).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("teaches a Group reader once, only after 48px of eligible touch scrolling", () => {
    stubMatchMedia({ width: 390 });
    const group = testGroup();
    const [status, setStatus] = createSignal<ChatStatus>("waiting");
    const screen = view({
      group,
      conversationId: group.id,
      mobile: true,
      bots: [bot],
      chat: null,
      status,
      messages: [{ ...message("An earlier reply", "bot", phoneTime, "m1"), chat: group.id }],
    });
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    const input = screen.getByRole<HTMLTextAreaElement>("combobox");
    const label = input.getAttribute("aria-label");
    const baseline = input.placeholder;
    const scroll = (distance: number) => {
      flush(() => stream.dispatchEvent(phonePointer("pointerdown")));
      flush(() => stream.dispatchEvent(phonePointer("pointermove", { clientY: 20 + distance })));
      stream.scrollTop += distance;
      flush(() => stream.dispatchEvent(new Event("scroll")));
      flush(() => stream.dispatchEvent(phonePointer("pointerup")));
    };
    scroll(48);
    flush(() => setStatus("idle"));
    expect(input.placeholder).toBe(baseline);
    flush(() => input.focus());
    scroll(48);
    flush(() => fireEvent.input(input, { target: { value: "Draft" } }));
    flush(() => input.blur());
    scroll(48);
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    scroll(47);
    expect(input.placeholder).toBe(baseline);
    expect(localStorage.getItem("neha.chat.hold-lesson")).toBeNull();

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      scroll(48);
      expect(input.placeholder).toBe(t("chat.message.holdHint"));
      expect(input.getAttribute("aria-label")).toBe(label);
      expect(localStorage.getItem("neha.chat.hold-lesson")).toBe("1");
      flush(() => vi.advanceTimersByTime(4_999));
      expect(input.placeholder).toBe(t("chat.message.holdHint"));
      flush(() => vi.advanceTimersByTime(1));
      expect(input.placeholder).toBe(baseline);
      scroll(48);
      expect(input.placeholder).toBe(baseline);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows the hold hint once after a touch scroll, clears it on focus, and keeps the accessible name", async () => {
    stubMatchMedia({ width: 390 });
    const screen = view({
      chat: phoneChat,
      messages: [
        message("Hello from Scout", "bot", "2026-01-02T09:00:00.000Z", "m1"),
        message("My follow-up", "user", "2026-01-02T09:01:00.000Z", "m2"),
      ],
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const stream = element<HTMLElement>(screen.container, 'article[data-message="m1"]')
      .parentElement!.parentElement!;
    Object.defineProperty(stream, "scrollTop", { configurable: true, writable: true, value: 0 });
    const input = element<HTMLTextAreaElement>(screen.container, "textarea");
    const baseline = input.placeholder;
    const label = input.getAttribute("aria-label");
    expect(baseline).not.toBe(t("chat.message.holdHint"));

    flush(() => stream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })));
    stream.scrollTop = 20;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(input.placeholder).toBe(baseline);

    flush(() => stream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })));
    flush(() => stream.dispatchEvent(phonePointer("pointermove", { clientX: 20, clientY: 40 })));
    stream.scrollTop = 80;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    await waitFor(() => expect(input.placeholder).toBe(t("chat.message.holdHint")));
    expect(input.getAttribute("aria-label")).toBe(label);
    expect(localStorage.getItem("neha.chat.hold-lesson")).toBe("1");

    flush(() => fireEvent.focus(input));
    await waitFor(() => expect(input.placeholder).toBe(baseline));

    // The lesson is remembered, so another scroll does not show it again.
    flush(() => stream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })));
    stream.scrollTop = 160;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(input.placeholder).toBe(baseline);
  });

  it("guides a phone reader from the header menu into picking and opens the same Sheet on a tap", async () => {
    stubMatchMedia({ width: 390 });
    const screen = view({
      chat: phoneChat,
      messages: [
        message("Earlier answer", "bot", "2026-01-02T09:00:00.000Z", "m1"),
        botWithRun("m2", "The answer to copy."),
      ],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    const header = element<HTMLElement>(screen.container, "header");
    const more = within(header).getByRole("button", { name: t("chat.more") });
    flush(() => fireEvent.click(more));
    const guide = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-phone-action="pick-message"]');
      if (!found) throw new Error("no pick guide");
      return found;
    });
    expect(guide.textContent).toContain(t("chat.message.pickGuide"));
    expect(guide.textContent).toContain(t("chat.message.pickGuideHint"));
    flush(() => fireEvent.click(guide));
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(true));
    expect(within(header).getByText(t("chat.message.pickingTitle"))).toBeTruthy();
    const cancel = within(header).getByRole("button", { name: t("common.cancel") });
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(false));
    await waitFor(() => expect(document.activeElement).toBe(more));

    // Starting again and tapping an ordinary bubble opens its Sheet and exits
    // picking mode.
    flush(() => fireEvent.click(more));
    const guideAgain = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-phone-action="pick-message"]');
      if (!found) throw new Error("no pick guide again");
      return found;
    });
    flush(() => fireEvent.click(guideAgain));
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(true));
    const target = element<HTMLElement>(
      screen.container,
      'article[data-message="m2"]',
    ).querySelector("p")!;
    flush(() => fireEvent.click(target));
    const sheet = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-message-menu="m2"]');
      if (!found) throw new Error("no Sheet in picking mode");
      return found;
    });
    expect(sheet.querySelector("[data-message-menu-cancel]")).toBeTruthy();
    expect(header.classList.contains("chat__head--picking")).toBe(false);
    expect(closeShortcutLayer()).toBe(true);
  });

  it("keeps the picking guide and triggers off a desktop one-to-one Chat", async () => {
    stubMatchMedia({ width: 1200 });
    const screen = view({
      chat: phoneChat,
      messages: [botWithRun("m1", "Desktop answer.")],
      onQuote: vi.fn(),
    });
    await waitFor(() => expect(screen.getByText("Desktop answer.")).toBeTruthy());
    expect(screen.queryByRole("button", { name: /message actions:/i })).toBeNull();
    expect(screen.queryByRole("button", { name: t("chat.more") })).toBeNull();
    expect(screen.queryByText(t("chat.message.pickGuide"))).toBeNull();
    expect(screen.getByRole("button", { name: "Copy message" })).toBeTruthy();
  });

  it("selects text from the Sheet, retries a refused copy, and restores the message trigger", async () => {
    stubMatchMedia({ width: 390 });
    const writeText = vi
      .fn<(text: string) => Promise<void>>()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValue(undefined);
    stubClipboard({ writeText });
    const screen = view({
      chat: phoneChat,
      messages: [botWithRun("m1", "First paragraph to copy.\n\nSecond paragraph stays.")],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(screen.container, 'article[data-message="m1"]');
    const trigger = within(article).getByRole("button", { name: /message actions/i });
    flush(() => fireEvent.click(trigger));
    const select = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="selectText"]',
      );
      if (!found) throw new Error("no Select text row");
      return found;
    });
    flush(() => fireEvent.click(select));
    const bar = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-selection-bar]");
      if (!found) throw new Error("no selection bar");
      return found;
    });
    expect(document.querySelector("[data-message-menu]")).toBeNull();
    expect(article.getAttribute("data-selecting-text")).toBe("true");
    expect(window.getSelection()?.toString()).toBe("First paragraph to copy.");
    expect(
      element<HTMLButtonElement>(bar, '[data-selection-action="adjust"]').getAttribute(
        "aria-pressed",
      ),
    ).toBe("false");
    const copy = element<HTMLButtonElement>(bar, '[data-selection-action="copy"]');
    expect(copy.disabled).toBe(false);
    flush(() => fireEvent.click(copy));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    expect(writeText).toHaveBeenLastCalledWith("First paragraph to copy.");
    const retry = await waitFor(() => {
      const found = bar.querySelector<HTMLButtonElement>('[data-selection-action="copy"]');
      if (!found || found.textContent !== t("chat.selection.retryCopy")) {
        throw new Error("no retry copy button");
      }
      return found;
    });
    expect(article.getAttribute("data-selecting-text")).toBe("true");
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.container.querySelector("[data-selection-bar]")).toBeNull());
    expect(element<HTMLElement>(screen.container, "[data-chat-receipt]").textContent).toBe(
      t("chat.selection.copied"),
    );
    expect(article.hasAttribute("data-selecting-text")).toBe(false);
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("builds a two-tap range in selection mode and exits on system copy or Escape", async () => {
    stubMatchMedia({ width: 390 });
    const writeText = stubClipboard().writeText;
    const screen = view({
      chat: phoneChat,
      messages: [botWithRun("m1", "Hello world")],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(screen.container, 'article[data-message="m1"]');
    const trigger = within(article).getByRole("button", { name: /message actions/i });
    async function enterSelection() {
      flush(() => fireEvent.click(trigger));
      const select = await waitFor(() => {
        const found = document.querySelector<HTMLButtonElement>(
          '[data-message-menu-action="selectText"]',
        );
        if (!found) throw new Error("no Select text row");
        return found;
      });
      flush(() => fireEvent.click(select));
      return waitFor(() => {
        const found = screen.container.querySelector<HTMLElement>("[data-selection-bar]");
        if (!found) throw new Error("no selection bar");
        return found;
      });
    }

    const paragraph = article.querySelector("p")!;
    const node = paragraph.firstChild as Text;
    const originalCaret = Object.getOwnPropertyDescriptor(document, "caretRangeFromPoint");
    Object.defineProperty(document, "caretRangeFromPoint", {
      configurable: true,
      value: (x: number) => {
        const range = document.createRange();
        range.setStart(node, x < 30 ? 0 : 10);
        range.collapse(true);
        return range;
      },
    });
    try {
      const bar = await enterSelection();
      const adjust = element<HTMLButtonElement>(bar, '[data-selection-action="adjust"]');
      flush(() => fireEvent.click(adjust));
      expect(adjust.getAttribute("aria-pressed")).toBe("true");
      expect(adjust.textContent).toBe(t("chat.selection.firstChar"));
      flush(() =>
        paragraph.dispatchEvent(
          new MouseEvent("click", { bubbles: true, cancelable: true, clientX: 5, clientY: 5 }),
        ),
      );
      expect(adjust.textContent).toBe(t("chat.selection.lastChar"));
      flush(() =>
        paragraph.dispatchEvent(
          new MouseEvent("click", { bubbles: true, cancelable: true, clientX: 60, clientY: 5 }),
        ),
      );
      expect(window.getSelection()?.toString()).toBe("Hello world");
      flush(() =>
        fireEvent.click(element<HTMLButtonElement>(bar, '[data-selection-action="copy"]')),
      );
      await waitFor(() => expect(writeText).toHaveBeenCalledWith("Hello world"));
      await waitFor(() =>
        expect(screen.container.querySelector("[data-selection-bar]")).toBeNull(),
      );
      expect(document.activeElement).toBe(trigger);

      await enterSelection();
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() =>
        expect(screen.container.querySelector("[data-selection-bar]")).toBeNull(),
      );
      expect(article.hasAttribute("data-selecting-text")).toBe(false);
      await waitFor(() => expect(document.activeElement).toBe(trigger));

      await enterSelection();
      flush(() => document.dispatchEvent(new Event("copy", { bubbles: true })));
      await waitFor(() =>
        expect(screen.container.querySelector("[data-selection-bar]")).toBeNull(),
      );
      expect(article.hasAttribute("data-selecting-text")).toBe(false);
      expect(writeText).toHaveBeenCalledTimes(1);
    } finally {
      if (originalCaret) Object.defineProperty(document, "caretRangeFromPoint", originalCaret);
      else Reflect.deleteProperty(document, "caretRangeFromPoint");
    }
  });

  it("hides the transient failed row's trigger and gap when its ActivityCard owns the error", async () => {
    stubMatchMedia({ width: 390 });
    const onOpenRun = vi.fn();
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 1,
      actions: [],
      plan: [],
      files: [],
      error: "boom",
      failed: true,
      usage: null,
    };
    const failedBot = {
      ...botWithRun("m2", "boom"),
      seq: "2",
    };
    const screen = view({
      chat: phoneChat,
      status: "failed",
      activity,
      messages: [message("go", "user", phoneTime, "m1"), failedBot],
      onOpenRun,
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(screen.container, 'article[data-message="m2"]');
    expect(article.querySelector("[data-quote-source]")).toBeNull();
    expect(within(article).queryByText("boom")).toBeNull();
    expect(within(article).queryAllByRole("button", { name: /message actions:/i })).toHaveLength(0);
    expect(article.querySelectorAll("button")).toHaveLength(0);
    expect(
      within(article).queryByRole("button", { name: /attachments|files|附件|文件/i }),
    ).toBeNull();
    expect(article.querySelector("[data-dm-last-block]")).toBeNull();
    expect(within(article).queryByRole("button", { name: "Message actions" })).toBeNull();
    const row = article.parentElement!;
    expect(row.classList.contains("chat-row--empty")).toBe(true);
  });

  it("routes a deduplicated detailed failure through Activity without a ghost Tab stop", async () => {
    stubMatchMedia({ width: 390 });
    const error = "boom";
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 2,
      actions: [
        {
          action: "a1",
          step: 1,
          tool: "shell",
          server: null,
          computer: null,
          status: "succeeded",
          summary: "Export proof",
          error: null,
          image: null,
        },
        {
          action: "a2",
          step: 2,
          tool: "shell",
          server: null,
          computer: null,
          status: "failed",
          summary: "Sync folder",
          error,
          image: null,
        },
      ],
      plan: [],
      files: [],
      error,
      failed: true,
      usage: null,
    };
    for (const hasDetails of [true, false]) {
      const onOpenRun = vi.fn();
      const failedBot = {
        ...botWithRun("m2", error),
        seq: "2",
        run_summary: {
          run: "r1",
          action_count: 2,
          has_details: hasDetails,
        } as unknown as RunSummary,
      };
      const screen = view({
        chat: phoneChat,
        status: "failed",
        activity,
        messages: [message("go", "user", phoneTime, "m1"), failedBot],
        onOpenRun,
      });
      await waitFor(() =>
        expect(screen.container.querySelector('article[data-message="m2"]')).toBeTruthy(),
      );
      const article = element<HTMLElement>(screen.container, 'article[data-message="m2"]');
      expect(article.querySelectorAll("button")).toHaveLength(0);
      expect(
        within(article).queryByRole("button", { name: /attachments|files|附件|文件/i }),
      ).toBeNull();

      const activityEl = await waitFor(() => {
        const found = screen.container.querySelector<HTMLElement>('[data-run="r1"]');
        if (!found) throw new Error("no failed Activity");
        return found;
      });
      const head = element<HTMLButtonElement>(activityEl, "button[aria-expanded]");
      expect(head.getAttribute("aria-expanded")).toBe("false");
      expect(within(activityEl).queryByRole("button", { name: /view full process/i })).toBeNull();
      head.focus();
      expect(document.activeElement).toBe(head);
      flush(() => fireEvent.click(head));
      const viewFull = await waitFor(() =>
        within(activityEl).getByRole("button", { name: /view full process/i }),
      );
      flush(() => fireEvent.click(viewFull));
      expect(onOpenRun).toHaveBeenCalledTimes(1);
      expect(onOpenRun.mock.calls[0]?.[0]).toBe("r1");
      expect(onOpenRun.mock.calls[0]?.[1]).toBe(viewFull);
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      expect(document.querySelector("[data-message-menu]")).toBeNull();
      expect(document.activeElement).not.toBe(document.body);
      expect(
        document.activeElement?.getAttribute("aria-label") ??
          document.activeElement?.textContent?.trim(),
      ).toBeTruthy();
      cleanup();
    }
  });

  it("passes a pure-File row's real trigger to Run details and returns focus to it", async () => {
    stubMatchMedia({ width: 390 });
    const files = {
      f1: fileOf({
        id: "f1",
        chat: "h1",
        name: "proposal.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const onOpenRun = vi.fn();
    const summary = { run: "r1", action_count: 2, has_details: true } as unknown as RunSummary;
    const screen = view({
      chat: phoneChat,
      files,
      messages: [
        {
          ...message("", "bot", phoneTime, "m1"),
          run: "r1",
          seq: "1",
          file: "f1",
          files: ["f1"],
          run_summary: summary,
        },
      ],
      onOpenRun,
    });
    await waitFor(() => expect(screen.container.querySelector("[data-file]")).toBeTruthy());
    const trigger = within(screen.container).getByRole("button", { name: /message actions/i });
    flush(() => fireEvent.click(trigger));
    const sheet = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-message-menu="m1"]');
      if (!found) throw new Error("no pure-file Sheet");
      return found;
    });
    flush(() =>
      fireEvent.click(
        sheet.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    const process = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="process"]',
      );
      if (!found) throw new Error("no process item");
      return found;
    });
    flush(() => fireEvent.click(process));
    await waitFor(() => expect(onOpenRun).toHaveBeenCalledTimes(1));
    expect(onOpenRun).toHaveBeenCalledWith("r1", trigger);
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    trigger.focus();
    expect(document.activeElement).toBe(trigger);
  });

  it("surfaces a failed copy at the current position and retries the original target", async () => {
    stubMatchMedia({ width: 390 });
    const codeSource = "Intro.\n\n```ts\nconst x = 1;\n```";
    const writeText = vi
      .fn<(text: string) => Promise<void>>()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValue(undefined);
    stubClipboard({ writeText });
    const screen = view({
      chat: phoneChat,
      messages: [
        message("Copy me", "user", phoneTime, "u1"),
        {
          ...message(codeSource, "bot", phoneTime, "m1"),
          seq: "2",
          run: "r1",
          run_summary: {
            run: "r1",
            action_count: 1,
            has_details: true,
          } as unknown as RunSummary,
        },
      ],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(screen.container, 'article[data-message="m1"]');
    const trigger = within(article).getByRole("button", { name: /message actions:/i });
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[data-message-menu="m1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    const copyCode = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="copyCode"]',
      );
      if (!found) throw new Error("no copy-code item");
      return found;
    });
    flush(() => fireEvent.click(copyCode));
    const alert = await waitFor(() => screen.getByRole("alert"));
    expect(alert.getAttribute("role")).toBe("alert");
    const banner = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-copy-failure-banner]");
      if (!found) throw new Error("no current-position retry entry");
      return found;
    });
    expect(banner.textContent).toContain(t("chat.message.copyFailedDetail"));
    expect(banner.getAttribute("role")).toBeNull();
    const alerts = [...screen.container.querySelectorAll('[role="alert"]')].filter((node) =>
      node.textContent?.includes(t("chat.message.copyFailedDetail")),
    );
    expect(alerts).toHaveLength(1);
    flush(() =>
      fireEvent.click(within(banner).getByRole("button", { name: t("chat.message.retry") })),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(2));
    expect(writeText.mock.calls[1]?.[0]).toBe("const x = 1;");
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    await waitFor(() =>
      expect(screen.container.querySelector("[data-chat-receipt]")?.textContent).toBe(
        t("chat.message.copiedCode"),
      ),
    );
  });

  it("steps the current-position failure entry aside while the row's Retry is readable, and can be dismissed", async () => {
    stubMatchMedia({ width: 390 });
    const codeSource = "Intro.\n\n```ts\nconst x = 1;\n```";
    const writeText = vi
      .fn<(text: string) => Promise<void>>()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValue(undefined);
    stubClipboard({ writeText });
    const screen = view({
      chat: phoneChat,
      messages: [
        {
          ...message(codeSource, "bot", phoneTime, "m1"),
          seq: "1",
          run: "r1",
          run_summary: {
            run: "r1",
            action_count: 1,
            has_details: true,
          } as unknown as RunSummary,
        },
      ],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const article = element<HTMLElement>(screen.container, 'article[data-message="m1"]');
    const trigger = within(article).getByRole("button", { name: /message actions:/i });
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[data-message-menu="m1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    const copyCode = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="copyCode"]',
      );
      if (!found) throw new Error("no copy-code item");
      return found;
    });
    flush(() => fireEvent.click(copyCode));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    stream.getBoundingClientRect = () => domRect(54, 700);
    let retryTop = 900;
    const inlineAlert = element<HTMLElement>(screen.container, '[data-copy-failure-inline="m1"]');
    const inlineRetry = within(inlineAlert).getByRole("button", { name: t("chat.message.retry") });
    inlineRetry.getBoundingClientRect = () => domRect(retryTop, 44, 44);
    document.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    // The inline retry scrolls into the readable stream: the banner yields and
    // the row's alert remains the sole failure announcement.
    retryTop = 300;
    document.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    expect(inlineAlert.getAttribute("role")).toBe("alert");
    // Scrolling it away again brings the current-position entry back.
    retryTop = 900;
    document.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: t("chat.message.dismissCopyFailure") })),
    );
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    expect(inlineAlert.getAttribute("role")).toBe("alert");
    // Dismissal sticks for this failure until the next action; the row's own
    // Retry still recovers the original code block.
    retryTop = 300;
    document.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    flush(() => fireEvent.click(inlineRetry));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(2));
    expect(writeText.mock.calls[1]?.[0]).toBe("const x = 1;");
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
  });

  it("lets another message's copy success take over the failure slot while keeping the old inline error", async () => {
    stubMatchMedia({ width: 1440 });
    const writeText = vi
      .fn<(text: string) => Promise<void>>()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValueOnce(undefined);
    stubClipboard({ writeText });
    const screen = view({
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [
        message("第一条：复制会失败的文字。", "bot", phoneTime, "m1"),
        message("第二条：复制会成功的文字。", "bot", phoneTime, "m2"),
      ],
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m2"]')).toBeTruthy(),
    );
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    stream.getBoundingClientRect = () => domRect(54, 700);
    const firstCopy = within(
      element<HTMLElement>(screen.container, 'article[data-message="m1"]'),
    ).getByRole("button", { name: t("chat.message.copy") });
    flush(() => fireEvent.click(firstCopy));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    const retry = within(
      element<HTMLElement>(screen.container, '[data-copy-failure-inline="m1"]'),
    ).getByRole("button", { name: t("chat.message.retry") });
    // Keep the first row's inline error outside the readable viewport.
    retry.getBoundingClientRect = () => domRect(900, 44, 44);
    const secondCopy = within(
      element<HTMLElement>(screen.container, 'article[data-message="m2"]'),
    ).getByRole("button", { name: t("chat.message.copy") });
    flush(() => fireEvent.click(secondCopy));
    await waitFor(() => expect(secondCopy.getAttribute("data-state")).toBe("copied"));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    expect(screen.container.querySelector('[data-copy-failure-inline="m1"]')).toBeTruthy();
    expect(
      screen.container.querySelector('[data-copy-failure-inline="m1"]')?.getAttribute("role"),
    ).toBe("alert");
    expect(writeText.mock.calls[1]?.[0]).toContain("第二条");
    // A later refusal on the old row still recovers through its own retry and
    // restores the current-position entry pointing at that row.
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    expect(
      screen.container
        .querySelector("[data-copy-failure-banner]")
        ?.getAttribute("data-copy-failure-message"),
    ).toBe("m1");
    flush(() =>
      fireEvent.click(
        within(element<HTMLElement>(screen.container, "[data-copy-failure-banner]")).getByRole(
          "button",
          { name: t("chat.message.retry") },
        ),
      ),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(4));
    expect(writeText.mock.calls[3]?.[0]).toContain("第一条");
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    await waitFor(() =>
      expect(screen.container.querySelector('[data-copy-failure-inline="m1"]')).toBeNull(),
    );
  });

  it("hands the failure slot to text selection and only retries the selected text", async () => {
    stubMatchMedia({ width: 390 });
    let allow = false;
    const written: string[] = [];
    const writeText = vi.fn(async (text: string) => {
      if (!allow) throw new Error("denied");
      written.push(text);
    });
    stubClipboard({ writeText });
    const codeSource = "Intro.\n\n```ts\nconst x = 1;\n```";
    const screen = view({
      chat: phoneChat,
      messages: [
        message("就用这张。帮我检查一下封面。", "user", phoneTime, "b1"),
        { ...botWithRun("a1", codeSource), seq: "2" },
      ],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="a1"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(triggerOf(screen.container, "a1")));
    await waitFor(() => expect(document.querySelector('[data-message-menu="a1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    const copyCode = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="copyCode"]',
      );
      if (!found) throw new Error("no copy-code item");
      return found;
    });
    flush(() => fireEvent.click(copyCode));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    const inlineAlert = element<HTMLElement>(screen.container, '[data-copy-failure-inline="a1"]');
    expect(inlineAlert.getAttribute("role")).toBe("alert");

    // Entering selection on another Message takes over the slot at once; the
    // old row keeps its inline error and Retry.
    flush(() => fireEvent.click(triggerOf(screen.container, "b1")));
    const select = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="selectText"]',
      );
      if (!found) throw new Error("no Select text row");
      return found;
    });
    flush(() => fireEvent.click(select));
    const bar = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-selection-bar]");
      if (!found) throw new Error("no selection bar");
      return found;
    });
    expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull();
    expect(inlineAlert.isConnected).toBe(true);
    const copySelected = () => element<HTMLButtonElement>(bar, '[data-selection-action="copy"]');
    flush(() => fireEvent.click(copySelected()));
    await waitFor(() => expect(copySelected().textContent).toBe(t("chat.selection.retryCopy")));
    expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull();
    expect(inlineAlert.isConnected).toBe(true);
    expect(written).toEqual([]);

    allow = true;
    flush(() => fireEvent.click(copySelected()));
    await waitFor(() => expect(screen.container.querySelector("[data-selection-bar]")).toBeNull());
    expect(written).toEqual(["就用这张。帮我检查一下封面。"]);
    expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull();
    expect(inlineAlert.isConnected).toBe(true);
    document.dispatchEvent(new Event("scroll"));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull();

    // The earlier row still recovers its own code copy at its inline Retry.
    flush(() =>
      fireEvent.click(within(inlineAlert).getByRole("button", { name: t("chat.message.retry") })),
    );
    await waitFor(() => expect(written).toEqual(["就用这张。帮我检查一下封面。", "const x = 1;"]));
  });

  it("does not revive an old copy failure after selection ends by cancel or system copy", async () => {
    stubMatchMedia({ width: 390 });
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    stubClipboard({ writeText });
    const codeSource = "Intro.\n\n```ts\nconst x = 1;\n```";
    const screen = view({
      chat: phoneChat,
      messages: [
        message("就用这张。帮我检查一下封面。", "user", phoneTime, "b1"),
        { ...botWithRun("a1", codeSource), seq: "2" },
      ],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="a1"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(triggerOf(screen.container, "a1")));
    await waitFor(() => expect(document.querySelector('[data-message-menu="a1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    const copyCode = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="copyCode"]',
      );
      if (!found) throw new Error("no copy-code item");
      return found;
    });
    flush(() => fireEvent.click(copyCode));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    const inlineAlert = element<HTMLElement>(screen.container, '[data-copy-failure-inline="a1"]');
    async function enterSelection() {
      flush(() => fireEvent.click(triggerOf(screen.container, "b1")));
      const select = await waitFor(() => {
        const found = document.querySelector<HTMLButtonElement>(
          '[data-message-menu-action="selectText"]',
        );
        if (!found) throw new Error("no Select text row");
        return found;
      });
      flush(() => fireEvent.click(select));
      return waitFor(() => {
        const found = screen.container.querySelector<HTMLElement>("[data-selection-bar]");
        if (!found) throw new Error("no selection bar");
        return found;
      });
    }
    async function expectNoRevival() {
      document.dispatchEvent(new Event("scroll"));
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull();
      expect(inlineAlert.isConnected).toBe(true);
    }

    const bar = await enterSelection();
    flush(() => fireEvent.click(element<HTMLButtonElement>(bar, '[data-selection-action="done"]')));
    await waitFor(() => expect(screen.container.querySelector("[data-selection-bar]")).toBeNull());
    await expectNoRevival();

    await enterSelection();
    flush(() => document.dispatchEvent(new Event("copy", { bubbles: true })));
    await waitFor(() => expect(screen.container.querySelector("[data-selection-bar]")).toBeNull());
    await expectNoRevival();
  });

  it("returns keyboard dismissal focus to a visible source control and leaves touch focus alone", async () => {
    stubMatchMedia({ width: 320 });
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    stubClipboard({ writeText });
    const codeSource = "Intro.\n\n```ts\nconst x = 1;\n```";
    const screen = view({
      chat: phoneChat,
      messages: [{ ...botWithRun("m1", codeSource), seq: "1" }],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    stream.getBoundingClientRect = () => domRect(54, 600, 390);
    Object.defineProperty(stream, "scrollTop", {
      configurable: true,
      writable: true,
      value: 0,
    });
    const trigger = triggerOf(screen.container, "m1");
    trigger.getBoundingClientRect = () => domRect(120, 44, 44);
    async function failCopy() {
      flush(() => fireEvent.click(trigger));
      await waitFor(() => expect(document.querySelector('[data-message-menu="m1"]')).toBeTruthy());
      flush(() =>
        fireEvent.click(
          document.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
        ),
      );
      const copyCode = await waitFor(() => {
        const found = document.querySelector<HTMLButtonElement>(
          '[data-message-menu-action="copyCode"]',
        );
        if (!found) throw new Error("no copy-code item");
        return found;
      });
      flush(() => fireEvent.click(copyCode));
      return waitFor(() => {
        const found = screen.container.querySelector<HTMLElement>("[data-copy-failure-banner]");
        if (!found) throw new Error("no failure banner");
        return found;
      });
    }

    let banner = await failCopy();
    const inlineRetryNow = () => {
      const alert = element<HTMLElement>(screen.container, '[data-copy-failure-inline="m1"]');
      return within(alert).getByRole("button", { name: t("chat.message.retry") });
    };
    const offscreenRetry = () => {
      const retry = inlineRetryNow();
      retry.getBoundingClientRect = () => domRect(1058.59, 44, 44);
      return retry;
    };
    const firstRetry = offscreenRetry();

    // Keyboard dismissal moves focus to the visible message trigger, never to
    // the off-screen Retry; activating it opens the Sheet, not a retry.
    const dismiss = within(banner).getByRole("button", {
      name: t("chat.message.dismissCopyFailure"),
    });
    dismiss.focus();
    flush(() => fireEvent.click(dismiss, { detail: 0 }));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    expect(document.activeElement).toBe(trigger);
    expect(document.activeElement).not.toBe(firstRetry);
    expect(stream.scrollTop).toBe(0);
    const writesBeforeEnter = writeText.mock.calls.length;
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[data-message-menu="m1"]')).toBeTruthy());
    expect(writeText.mock.calls.length).toBe(writesBeforeEnter);
    expect(stream.scrollTop).toBe(0);
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[data-message-menu="m1"]')).toBeNull());

    // A touch dismissal never moves focus to the off-screen Retry.
    banner = await failCopy();
    const touchRetry = offscreenRetry();
    (document.activeElement as HTMLElement | null)?.blur();
    const touchDismiss = within(banner).getByRole("button", {
      name: t("chat.message.dismissCopyFailure"),
    });
    flush(() => fireEvent.click(touchDismiss, { detail: 1 }));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    expect(document.activeElement).not.toBe(touchRetry);
    expect(stream.scrollTop).toBe(0);

    // Focus inside the floating entry follows the row into view when the
    // inline Retry becomes fully readable.
    banner = await failCopy();
    const readableRetry = inlineRetryNow();
    within(banner)
      .getByRole("button", { name: t("chat.message.retry") })
      .focus();
    readableRetry.getBoundingClientRect = () => domRect(300, 44, 44);
    document.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    await waitFor(() => expect(document.activeElement).toBe(readableRetry));
  });

  it("returns keyboard dismissal focus to a visible continuation control instead of the stream", async () => {
    stubMatchMedia({ width: 1440 });
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    stubClipboard({ writeText });
    const group = testGroup();
    const screen = view({
      group,
      chat: null,
      conversationId: group.id,
      bots: [bot],
      messages: [
        {
          ...message("First line.", "bot", phoneTime, "g1"),
          chat: group.id,
          thread_id: "g1",
          seq: "1",
        },
        {
          ...message("Second line.", "bot", "2026-01-02T09:43:00.000Z", "g2"),
          chat: group.id,
          thread_id: "g2",
          seq: "2",
        },
      ],
    });
    const continued = await waitFor(() => {
      const found = screen.container.querySelector<HTMLButtonElement>(
        'article[data-message="g2"] .chat__continued-menu',
      );
      if (!found) throw new Error("no continuation control");
      return found;
    });
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    stream.getBoundingClientRect = () => domRect(0, 700, 600);
    continued.getBoundingClientRect = () => domRect(120, 44, 44);
    flush(() => fireEvent.click(continued));
    const copy = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-message-menu-action="copy"]');
      if (!found) throw new Error("no copy item");
      return found;
    });
    flush(() => fireEvent.click(copy));
    // Leave focus outside the conversation so dismissal must resolve the
    // visible source control from the failed Message itself.
    (document.activeElement as HTMLElement | null)?.blur();
    const banner = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-copy-failure-banner]");
      if (!found) throw new Error("no failure banner");
      return found;
    });
    const inlineAlert = element<HTMLElement>(screen.container, '[data-copy-failure-inline="g2"]');
    const retry = within(inlineAlert).getByRole("button", { name: t("chat.message.retry") });
    retry.getBoundingClientRect = () => domRect(900, 44, 44);
    document.dispatchEvent(new Event("scroll"));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeTruthy(),
    );
    const dismiss = within(banner).getByRole("button", {
      name: t("chat.message.dismissCopyFailure"),
    });
    dismiss.focus();
    flush(() => fireEvent.click(dismiss, { detail: 0 }));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-copy-failure-banner]")).toBeNull(),
    );
    expect(document.activeElement).toBe(continued);
    expect(document.activeElement).not.toBe(stream);
    expect(stream.scrollTop).toBe(0);
  });

  it("separates multiple file names in the trigger label by locale", async () => {
    stubMatchMedia({ width: 390 });
    const files = {
      f1: fileOf({
        id: "f1",
        chat: "h1",
        name: "one.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
      f2: fileOf({
        id: "f2",
        chat: "h1",
        name: "two.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const summary = { run: "r1", action_count: 2, has_details: true } as unknown as RunSummary;
    flush(() => setLocale("zh-CN"));
    try {
      const screen = view({
        chat: phoneChat,
        files,
        messages: [
          {
            ...message("", "bot", phoneTime, "m1"),
            run: "r1",
            seq: "1",
            file: "f1",
            files: ["f1", "f2"],
            run_summary: summary,
          },
        ],
        onOpenRun: vi.fn(),
      });
      const trigger = await waitFor(() => {
        const found = within(screen.container).getByRole("button", {
          name: /message actions|消息操作/i,
        });
        if (!found) throw new Error("no pure-file trigger");
        return found;
      });
      expect(trigger.getAttribute("aria-label")).toContain("one.pdf、two.pdf");
      flush(() => setLocale("en-US"));
      await waitFor(() => expect(trigger.getAttribute("aria-label")).toContain("one.pdf, two.pdf"));
      expect(trigger.getAttribute("aria-label")).not.toContain("、");
    } finally {
      flush(() => setLocale("en-US"));
    }
  });

  it("anchors the only desktop entry on the last created-Bot card", async () => {
    stubMatchMedia({ width: 1200 });
    const createdBot = { ...bot, id: "b2", name: "Researcher", chat: "h2" };
    const onOpenRun = vi.fn();
    const onCreatedBot = vi.fn();
    const summary = { run: "r1", action_count: 2, has_details: true } as unknown as RunSummary;
    const created = {
      ...message("Created Researcher.", "bot", phoneTime, "m1"),
      run: "r1",
      seq: "1",
      run_summary: {
        ...summary,
        created_bots: [{ bot: "b2", instructions_failed: false }],
      } as unknown as RunSummary,
    };
    const screen = view({
      chat: phoneChat,
      bots: [bot, createdBot],
      messages: [created],
      onOpenRun,
      onCreatedBot,
    });
    await waitFor(() =>
      expect(within(screen.container).getByRole("button", { name: /Researcher/ })).toBeTruthy(),
    );
    const article = element<HTMLElement>(screen.container, 'article[data-message="m1"]');
    expect(article.querySelectorAll("[data-dm-last-block]")).toHaveLength(1);
    const lastBlock = element<HTMLElement>(article, "[data-dm-last-block='created']");
    expect(lastBlock.contains(within(article).getByRole("button", { name: /Researcher/ }))).toBe(
      true,
    );
    expect(within(article).getAllByRole("button", { name: "Message actions" })).toHaveLength(1);
    const menu = within(lastBlock).getByRole("button", { name: "Message actions" });
    flush(() => fireEvent.click(menu));
    const process = await waitFor(() => {
      const found = [...document.querySelectorAll<HTMLButtonElement>("[role='menuitem']")].find(
        (item) =>
          (item.getAttribute("aria-label") ?? item.textContent ?? "").includes("View process"),
      );
      if (!found) throw new Error("no process item");
      return found;
    });
    flush(() => fireEvent.click(process));
    expect(onOpenRun).toHaveBeenCalledWith("r1", menu);
  });

  it("opens a pure-File Bot's Sheet from the picking guide without hijacking normal file taps", async () => {
    stubMatchMedia({ width: 390 });
    const files = {
      f1: fileOf({
        id: "f1",
        chat: "h1",
        name: "proposal.pdf",
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    };
    const onOpenRun = vi.fn();
    const summary = { run: "r1", action_count: 2, has_details: true } as unknown as RunSummary;
    const screen = view({
      chat: phoneChat,
      files,
      messages: [
        {
          ...message("", "bot", phoneTime, "m1"),
          run: "r1",
          seq: "1",
          file: "f1",
          files: ["f1"],
          run_summary: summary,
        },
      ],
      onOpenRun,
    });
    await waitFor(() => expect(screen.container.querySelector("[data-file]")).toBeTruthy());
    const fileButton = element<HTMLButtonElement>(
      screen.container,
      'article[data-message="m1"] [data-file] button[aria-label*="proposal.pdf"]',
    );
    // A normal tap is the file's own preview/preview entry, never a Sheet.
    flush(() => fireEvent.click(fileButton));
    expect(document.querySelector('[data-message-menu="m1"]')).toBeNull();

    const header = element<HTMLElement>(screen.container, "header");
    const more = within(header).getByRole("button", { name: t("chat.more") });
    flush(() => fireEvent.click(more));
    const guide = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-phone-action="pick-message"]');
      if (!found) throw new Error("no pick guide");
      return found;
    });
    flush(() => fireEvent.click(guide));
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(true));
    flush(() => fireEvent.click(fileButton));
    const sheet = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-message-menu="m1"]');
      if (!found) throw new Error("no Sheet from the guide on a file row");
      return found;
    });
    expect(sheet.querySelector("[data-message-menu-cancel]")).toBeTruthy();
    expect(header.classList.contains("chat__head--picking")).toBe(false);
    expect(closeShortcutLayer()).toBe(true);
  });

  it("keeps a completed expanded activity with the unread and time divider in one zone beside compaction", async () => {
    stubMatchMedia({ width: 390 });
    const t0 = "2026-01-02T08:30:00.000Z";
    const t1 = "2026-01-02T09:42:00.000Z";
    const t2 = "2026-01-02T09:50:00.000Z";
    const live: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 1,
      actions: [
        {
          step: 1,
          action: "act1",
          tool: "shell",
          status: "succeeded",
          error: null,
          image: null,
        } as RunActivity["actions"][number],
      ],
      plan: [],
      files: [],
      error: null,
      usage: null,
    };
    const [activity, setActivity] = createSignal<RunActivity | null>(live);
    const [status, setStatus] = createSignal<ChatStatus>("working");
    const [messages, setMessages] = createSignal<Message[]>([
      {
        ...message("Older answer", "bot", t0, "m0"),
        seq: "1",
        compacted: true,
        compacted_summary: "the summary",
      },
      { ...message("go", "user", t1, "m1"), seq: "2" },
    ]);
    const screen = view({
      chat: phoneChat,
      activity,
      status,
      messages,
      openReadSeq: "2",
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-run="r1"] button[aria-expanded]')).toBeTruthy(),
    );
    const liveHead = element<HTMLButtonElement>(
      screen.container,
      '[data-run="r1"] button[aria-expanded]',
    );
    flush(() => fireEvent.click(liveHead));
    expect(liveHead.getAttribute("aria-expanded")).toBe("true");

    flush(() => {
      setMessages((known) => [
        ...known,
        { ...message("The answer", "bot", t2, "m2"), seq: "3", run: "r1" } as Message,
      ]);
      setActivity(null);
      setStatus("idle");
    });
    const note = await waitFor(() => within(screen.container).getByRole("note"));
    const divider = note.parentElement!;
    const time = element<HTMLTimeElement>(divider, "time[datetime]");
    expect(time.textContent).toContain(timeOfDay(t2));
    expect(note.textContent).toBe(t("chat.message.unreadDivider"));
    expect(time.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    const activityEl = element<HTMLElement>(screen.container, '[data-run="r1"]');
    expect(activityEl.querySelector("ol")).toBeTruthy();
    const replyArticle = element<HTMLElement>(screen.container, 'article[data-message="m2"]');
    expect(
      divider.compareDocumentPosition(activityEl) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      activityEl.compareDocumentPosition(replyArticle) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(replyArticle.parentElement?.querySelector("time[datetime]")).toBeNull();
    expect(
      within(screen.container).getByRole("button", { name: t("chat.compacted") }),
    ).toBeTruthy();
  });

  it("quotes an own message, recalls it from the draft, and recalls it after sending", async () => {
    stubMatchMedia({ width: 390 });
    const [quote, setQuote] = createSignal<ChatViewProps["quote"]>(null);
    const [quoteRevision, setQuoteRevision] = createSignal(0);
    const [messages, setMessages] = createSignal<Message[]>([
      { ...message("My own visible words", "user", phoneTime, "u1"), seq: "1" },
    ]);
    const onSend = vi.fn<ChatViewProps["onSend"]>(async () => "sent" as const);
    const screen = view({
      chat: phoneChat,
      messages,
      quote,
      quoteRevision,
      onSend,
      onQuote: (next) => {
        setQuote(next);
        if (next !== null) setQuoteRevision((value) => value + 1);
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="u1"]')).toBeTruthy(),
    );
    const original = screen.container.querySelector<HTMLElement>(
      'article[data-message="u1"] [data-quote-source]',
    )!;
    expect(original.getAttribute("data-quote-source")).toBe("u1");
    const trigger = within(
      screen.container.querySelector<HTMLElement>('article[data-message="u1"]')!,
    ).getByRole("button", { name: /message actions/i });
    flush(() => fireEvent.click(trigger));
    const quoteItem = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-message-menu-action="quote"]');
      if (!found) throw new Error("no Quote item on own Sheet");
      return found;
    });
    flush(() => fireEvent.click(quoteItem));
    await waitFor(() => expect(quote()?.messageId).toBe("u1"));
    expect(quote()).toMatchObject({ messageId: "u1", text: "My own visible words" });
    const draftQuote = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-composer-quote]");
      if (!found) throw new Error("no draft quote");
      return found;
    });
    expect(draftQuote.textContent).toContain("My own visible words");

    const originalRange = Range.prototype.getBoundingClientRect;
    Object.defineProperty(Range.prototype, "getBoundingClientRect", {
      configurable: true,
      value: function rect(this: Range) {
        return {
          x: 0,
          y: 0,
          top: 0,
          left: 0,
          right: 20,
          bottom: 12,
          width: 20,
          height: 12,
          toJSON: () => ({}),
        } as DOMRect;
      },
    });
    try {
      flush(() => fireEvent.click(element<HTMLButtonElement>(draftQuote, "[data-quote-open]")));
      await waitFor(() => expect(original.getAttribute("data-located")).toBe("true"));
      expect(screen.container.textContent).not.toContain(t("chat.quote.missing"));

      const field = element<HTMLTextAreaElement>(screen.container, "textarea");
      flush(() => fireEvent.input(field, { target: { value: "Reply body" } }));
      flush(() =>
        fireEvent.click(element<HTMLButtonElement>(screen.container, 'button[type="submit"]')),
      );
      await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
      const sentText = String(onSend.mock.calls[0]?.[0] ?? "");
      expect(sentText).toBe("> My own visible words\n\nReply body");
      flush(() => {
        setQuote(null);
        setMessages((known) => [
          ...known,
          {
            ...message(sentText, "user", phoneTime, "u2"),
            seq: "2",
            reply_to: "u1",
          } as Message,
        ]);
      });
      const sentQuote = await waitFor(() => {
        const found = screen.container.querySelector<HTMLButtonElement>(
          'article[data-message="u2"] [data-quote-sent]',
        );
        if (!found) throw new Error("no sent quote");
        return found;
      });
      flush(() => fireEvent.click(sentQuote));
      await waitFor(() => expect(original.getAttribute("data-located")).toBe("true"));
      expect(screen.container.textContent).not.toContain(t("chat.quote.missing"));
    } finally {
      if (originalRange) {
        Object.defineProperty(Range.prototype, "getBoundingClientRect", {
          configurable: true,
          value: originalRange,
        });
      } else {
        Reflect.deleteProperty(Range.prototype, "getBoundingClientRect");
      }
    }
  });

  it("clears picking and its announcement on Escape, returns focus, and clears picking/hint on conversation switch", async () => {
    stubMatchMedia({ width: 390 });
    const screen = view({
      chat: phoneChat,
      messages: [botWithRun("m1", "Pick me.")],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const header = element<HTMLElement>(screen.container, "header");
    const more = within(header).getByRole("button", { name: t("chat.more") });
    flush(() => fireEvent.click(more));
    const guide = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-phone-action="pick-message"]');
      if (!found) throw new Error("no pick guide");
      return found;
    });
    flush(() => fireEvent.click(guide));
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(true));
    expect(within(header).getByText(t("chat.message.pickingAnnounce"))).toBeTruthy();
    const cancel = within(header).getByRole("button", { name: t("common.cancel") });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(false));
    await waitFor(() => expect(document.activeElement).toBe(more));
  });

  it("does not show the hold hint for wheel, programmatic scroll, overlays, or a blocked placeholder", async () => {
    stubMatchMedia({ width: 390 });
    localStorage.removeItem("neha.chat.hold-lesson");
    const baseMessages = [
      message("Hello from Scout", "bot", "2026-01-02T09:00:00.000Z", "m1"),
      message("My follow-up", "user", "2026-01-02T09:01:00.000Z", "m2"),
    ];
    const screen = view({ chat: phoneChat, messages: baseMessages });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const stream = element<HTMLElement>(screen.container, 'article[data-message="m1"]')
      .parentElement!.parentElement!;
    Object.defineProperty(stream, "scrollTop", { configurable: true, writable: true, value: 0 });
    const input = element<HTMLTextAreaElement>(screen.container, "textarea");
    const baseline = input.placeholder;

    // A quick tap plus a programmatic scroll (no touch move) is not reading.
    flush(() => stream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })));
    flush(() => stream.dispatchEvent(phonePointer("pointerup", { clientX: 20, clientY: 20 })));
    stream.scrollTop = 80;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(input.placeholder).toBe(baseline);

    // A wheel scroll is ignored as well.
    flush(() => stream.dispatchEvent(new WheelEvent("wheel", { bubbles: true, deltaY: 80 })));
    stream.scrollTop = 140;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    expect(input.placeholder).toBe(baseline);
    expect(localStorage.getItem("neha.chat.hold-lesson")).toBeNull();
    screen.unmount();
    cleanup();

    // An open overlay blocks the hint and does not consume the lesson.
    localStorage.removeItem("neha.chat.hold-lesson");
    const overlay = view({
      chat: phoneChat,
      messages: baseMessages,
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(overlay.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const overlayDialog = document.createElement("div");
    overlayDialog.setAttribute("role", "dialog");
    overlayDialog.setAttribute("aria-label", "Open overlay");
    document.body.append(overlayDialog);
    const overlayStream = element<HTMLElement>(overlay.container, 'article[data-message="m1"]')
      .parentElement!.parentElement!;
    Object.defineProperty(overlayStream, "scrollTop", {
      configurable: true,
      writable: true,
      value: 0,
    });
    const overlayInput = element<HTMLTextAreaElement>(overlay.container, "textarea");
    flush(() =>
      overlayStream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })),
    );
    flush(() =>
      overlayStream.dispatchEvent(phonePointer("pointermove", { clientX: 20, clientY: 40 })),
    );
    overlayStream.scrollTop = 80;
    flush(() => overlayStream.dispatchEvent(new Event("scroll")));
    expect(overlayInput.placeholder).not.toBe(t("chat.message.holdHint"));
    expect(localStorage.getItem("neha.chat.hold-lesson")).toBeNull();
    overlayDialog.remove();
    overlay.unmount();
    cleanup();

    // A blocked Model placeholder keeps its own explanation and does not
    // consume the one-time lesson.
    localStorage.removeItem("neha.chat.hold-lesson");
    const blocked = view({ chat: phoneChat, messages: baseMessages, models: [] });
    await waitFor(() =>
      expect(blocked.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const blockedStream = element<HTMLElement>(blocked.container, 'article[data-message="m1"]')
      .parentElement!.parentElement!;
    Object.defineProperty(blockedStream, "scrollTop", {
      configurable: true,
      writable: true,
      value: 0,
    });
    const blockedInput = element<HTMLTextAreaElement>(blocked.container, "textarea");
    const blockedPlaceholder = blockedInput.placeholder;
    expect(blockedPlaceholder).not.toBe(t("chat.message.holdHint"));
    flush(() =>
      blockedStream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })),
    );
    flush(() =>
      blockedStream.dispatchEvent(phonePointer("pointermove", { clientX: 20, clientY: 40 })),
    );
    blockedStream.scrollTop = 80;
    flush(() => blockedStream.dispatchEvent(new Event("scroll")));
    expect(blockedInput.placeholder).toBe(blockedPlaceholder);
    expect(localStorage.getItem("neha.chat.hold-lesson")).toBeNull();
  });

  it("shows one visible receipt and one live announcement for phone Sheet copy, code, and Markdown", async () => {
    stubMatchMedia({ width: 390 });
    const writeText = stubClipboard().writeText;
    const codeSource = "Here is the block.\n\n```ts\nconst x = 1;\n```";
    const screen = view({
      chat: phoneChat,
      messages: [
        { ...message("Copy me", "user", phoneTime, "u1"), seq: "1" },
        {
          ...message(codeSource, "bot", phoneTime, "m1"),
          seq: "2",
          run: "r1",
          run_summary: { run: "r1", action_count: 1, has_details: true } as unknown as RunSummary,
        },
      ],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelectorAll("article[data-message]")).toHaveLength(2),
    );
    const openSheet = async (id: string) => {
      const article = element<HTMLElement>(screen.container, `article[data-message="${id}"]`);
      const trigger = within(article).getByRole("button", { name: /message actions/i });
      flush(() => fireEvent.click(trigger));
      await waitFor(() =>
        expect(document.querySelector(`[data-message-menu="${id}"]`)).toBeTruthy(),
      );
      return trigger;
    };
    const receipts = () =>
      [...screen.container.querySelectorAll<HTMLElement>("[data-chat-receipt]")].map(
        (node) => node.textContent,
      );
    const liveCopyTexts = (text: string) =>
      [...screen.container.querySelectorAll<HTMLElement>('[role="status"]')].filter(
        (node) => node.textContent === text,
      );

    // Whole-message copy from an own Sheet.
    await openSheet("u1");
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-action="copy"]')!,
      ),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("Copy me"));
    await waitFor(() => expect(receipts()).toEqual([t("chat.message.copied")]));
    expect(screen.container.querySelector("[data-chat-receipt]")?.getAttribute("aria-hidden")).toBe(
      "true",
    );
    expect(liveCopyTexts(t("chat.message.copied"))).toHaveLength(1);

    // Copy code from the Bot Sheet's More page.
    await openSheet("m1");
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-action="copyCode"]')!,
      ),
    );
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("const x = 1;"));
    await waitFor(() => expect(receipts()).toEqual([t("chat.message.copiedCode")]));
    expect(liveCopyTexts(t("chat.message.copiedCode"))).toHaveLength(1);

    // Copy Markdown from the same More page.
    await openSheet("m1");
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-submenu="more"]')!,
      ),
    );
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-message-menu-action="copyMarkdown"]')!,
      ),
    );
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith(codeSource));
    await waitFor(() => expect(receipts()).toEqual([t("chat.message.copiedMarkdown")]));
    expect(liveCopyTexts(t("chat.message.copiedMarkdown"))).toHaveLength(1);
  });

  it("clears picking and the hold hint when the conversation changes", async () => {
    stubMatchMedia({ width: 390 });
    const [conversationId, setConversationId] = createSignal("h1");
    const screen = view({
      chat: phoneChat,
      conversationId,
      messages: [
        message("Hello from Scout", "bot", "2026-01-02T09:00:00.000Z", "m1"),
        message("My follow-up", "user", "2026-01-02T09:01:00.000Z", "m2"),
      ],
      onQuote: vi.fn(),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const header = element<HTMLElement>(screen.container, "header");
    const more = within(header).getByRole("button", { name: t("chat.more") });
    flush(() => fireEvent.click(more));
    const guide = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-phone-action="pick-message"]');
      if (!found) throw new Error("no pick guide");
      return found;
    });
    flush(() => fireEvent.click(guide));
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(true));
    flush(() => setConversationId("h2"));
    await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(false));

    // A shown hint also clears rather than crossing into another conversation.
    localStorage.removeItem("neha.chat.hold-lesson");
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const stream = element<HTMLElement>(screen.container, 'article[data-message="m1"]')
      .parentElement!.parentElement!;
    Object.defineProperty(stream, "scrollTop", { configurable: true, writable: true, value: 0 });
    const input = element<HTMLTextAreaElement>(screen.container, "textarea");
    flush(() => stream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })));
    flush(() => stream.dispatchEvent(phonePointer("pointermove", { clientX: 20, clientY: 40 })));
    stream.scrollTop = 80;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    await waitFor(() => expect(input.placeholder).toBe(t("chat.message.holdHint")));
    flush(() => setConversationId("h3"));
    await waitFor(() => expect(input.placeholder).not.toBe(t("chat.message.holdHint")));
  });

  it("keeps the hold lesson in page memory when storage is blocked and clears on input focus", async () => {
    stubMatchMedia({ width: 390 });
    const getItem = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    try {
      const screen = view({
        chat: phoneChat,
        messages: [
          message("Hello from Scout", "bot", "2026-01-02T09:00:00.000Z", "m1"),
          message("My follow-up", "user", "2026-01-02T09:01:00.000Z", "m2"),
        ],
      });
      await waitFor(() =>
        expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
      );
      const stream = element<HTMLElement>(screen.container, 'article[data-message="m1"]')
        .parentElement!.parentElement!;
      Object.defineProperty(stream, "scrollTop", {
        configurable: true,
        writable: true,
        value: 0,
      });
      const input = element<HTMLTextAreaElement>(screen.container, "textarea");
      flush(() => stream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })));
      flush(() => stream.dispatchEvent(phonePointer("pointermove", { clientX: 20, clientY: 40 })));
      stream.scrollTop = 80;
      flush(() => stream.dispatchEvent(new Event("scroll")));
      await waitFor(() => expect(input.placeholder).toBe(t("chat.message.holdHint")));
      flush(() => fireEvent.focus(input));
      await waitFor(() => expect(input.placeholder).not.toBe(t("chat.message.holdHint")));

      // The in-page memory still suppresses a second hint.
      flush(() => stream.dispatchEvent(phonePointer("pointerdown", { clientX: 20, clientY: 20 })));
      flush(() => stream.dispatchEvent(phonePointer("pointermove", { clientX: 20, clientY: 40 })));
      stream.scrollTop = 160;
      flush(() => stream.dispatchEvent(new Event("scroll")));
      expect(input.placeholder).not.toBe(t("chat.message.holdHint"));
    } finally {
      getItem.mockRestore();
      setItem.mockRestore();
    }
  });
});
