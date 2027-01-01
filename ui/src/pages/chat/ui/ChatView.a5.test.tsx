import { fireEvent, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Chat, ChatStatus, Message } from "@/shared/api";
import { t } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { domRect, installStreamLayout } from "@/test/readingLayout";
import {
  bot,
  type ChatViewProps,
  message,
  testGroup,
  useChatViewHooks,
  view,
} from "./ChatView.testkit";

useChatViewHooks();

const chat = { id: "h1", bot: "b1" } as Chat;

function composerForm(container: HTMLElement): HTMLFormElement {
  const field = container.querySelector("textarea");
  const form = field?.closest("form");
  if (!form) throw new Error("missing composer form");
  return form;
}

describe("A5 phone chat", () => {
  it("keeps Stop and Send independent while work is busy and a draft is valid", async () => {
    stubMatchMedia({ width: 390 });
    const onStop = vi.fn();
    const onSend = vi.fn<NonNullable<ChatViewProps["onSend"]>>(async () => "sent" as const);
    const screen = view({
      mobile: true,
      chat,
      status: "working",
      busy: true,
      canStop: true,
      onStop,
      onSend,
    });
    const form = composerForm(screen.container);
    const stop = await waitFor(() =>
      screen.getByRole("button", { name: t("chat.work.stopChatAria") }),
    );
    expect(stop.closest("form")).toBe(form);
    expect(screen.queryByRole("button", { name: t("chat.send") })).toBeNull();
    expect(screen.container.querySelector("[data-chat-live]")).toBeNull();
    expect(
      screen.getByRole("button", { name: t("chat.composer.tools") }).getAttribute("aria-haspopup"),
    ).toBe("menu");

    flush(() => fireEvent.click(stop));
    expect(onStop).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();

    const field = screen.getByRole<HTMLTextAreaElement>("textbox");
    flush(() => fireEvent.input(field, { target: { value: "Follow up" } }));
    const send = await waitFor(() => screen.getByRole("button", { name: t("chat.send") }));
    expect(send).not.toBe(stop);
    expect(stop.isConnected).toBe(true);
    expect(form.matches('[class~="composer--split"]')).toBe(true);
    expect(send.closest("form")).toBe(form);

    flush(() => fireEvent.click(send));
    await waitFor(() => expect(onSend.mock.calls[0]?.[0]).toBe("Follow up"));
    expect(onStop).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.input(field, { target: { value: "   " } }));
    await waitFor(() => expect(screen.queryByRole("button", { name: t("chat.send") })).toBeNull());
    expect(form.matches('[class~="composer--split"]')).toBe(false);
    expect(screen.getByRole("button", { name: t("chat.work.stopChatAria") })).toBe(stop);

    flush(() => fireEvent.input(field, { target: { value: "" } }));
    await waitFor(() => expect(screen.queryByRole("button", { name: t("chat.send") })).toBeNull());
    expect(screen.getByRole("button", { name: t("chat.work.stopChatAria") })).toBe(stop);
  });

  it("shows Queue wording with a draft and hides Stop when the connection is uncertain", async () => {
    stubMatchMedia({ width: 390 });
    const queue = view({
      mobile: true,
      chat,
      status: "waiting" as ChatStatus,
      busy: true,
      canStop: true,
    });
    const field = queue.getByRole<HTMLTextAreaElement>("textbox");
    flush(() => fireEvent.input(field, { target: { value: "Queue this" } }));
    const queueButton = await waitFor(() =>
      queue.getByRole("button", { name: t("chat.composer.queue") }),
    );
    expect(queueButton.textContent).toContain(t("chat.composer.queue"));
    expect(queue.getByRole("button", { name: t("chat.work.stopChatAria") })).toBeTruthy();
    queue.unmount();

    const uncertain = view({
      mobile: true,
      chat,
      status: "working",
      busy: true,
      canStop: true,
      connectionUncertain: true,
    });
    const uncertainForm = composerForm(uncertain.container);
    expect(uncertainForm.querySelector(`[aria-label="${t("chat.work.stopChatAria")}"]`)).toBeNull();
    expect(uncertain.getByRole("button", { name: t("chat.composer.tools") })).toBeTruthy();
  });

  it("falls back to work stop when only canStopWork is available and ignores stray clicks", async () => {
    stubMatchMedia({ width: 390 });
    const onStop = vi.fn();
    const onStopWork = vi.fn();
    const screen = view({
      mobile: true,
      chat,
      status: "working",
      busy: true,
      canStop: false,
      canStopWork: true,
      onStop,
      onStopWork,
    });
    const stop = await waitFor(() =>
      screen.getByRole("button", { name: t("chat.work.stopChatAria") }),
    );
    // A double click or a click released from another control never fires Stop.
    flush(() => fireEvent.click(stop, { detail: 2 }));
    flush(() => fireEvent.pointerDown(stop, { isPrimary: true }));
    flush(() => fireEvent.pointerDown(screen.getByRole("textbox"), { isPrimary: true }));
    flush(() => fireEvent.click(stop, { detail: 1 }));
    expect(onStopWork).not.toHaveBeenCalled();
    expect(onStop).not.toHaveBeenCalled();
    // A press that started on Stop still fires it once.
    flush(() => fireEvent.pointerDown(stop, { isPrimary: true }));
    flush(() => fireEvent.click(stop, { detail: 1 }));
    expect(onStopWork).toHaveBeenCalledTimes(1);
    expect(onStop).not.toHaveBeenCalled();
  });

  it("returns focus to the tools button after closing the model chooser", async () => {
    stubMatchMedia({ width: 390 });
    const screen = view({ mobile: true, chat, onBotModel: vi.fn() });
    const tools = await waitFor(() =>
      screen.getByRole("button", { name: t("chat.composer.tools") }),
    );
    flush(() => fireEvent.click(tools));
    const modelItem = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-composer-tool="model"]');
      if (!found) throw new Error("no model tool");
      return found;
    });
    flush(() => fireEvent.click(modelItem));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no model chooser dialog");
      return found;
    });
    expect(dialog).toBeTruthy();
    flush(() => {
      closeShortcutLayer();
    });
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(tools));
  });

  it("opens the Message tools sheet from the plus button with the model and file entries", async () => {
    stubMatchMedia({ width: 390 });
    const screen = view({
      mobile: true,
      chat,
      onBotModel: vi.fn(),
    });
    const tools = await waitFor(() =>
      screen.getByRole("button", { name: t("chat.composer.tools") }),
    );
    expect(tools.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(tools));
    await waitFor(() => expect(tools.getAttribute("aria-expanded")).toBe("true"));
    const attach = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-composer-tool="attach"]');
      if (!found) throw new Error("no attach tool");
      return found;
    });
    expect(attach.textContent).toContain(t("chat.attach"));
    expect(document.querySelector('[data-composer-tool="model"]')?.textContent).toContain(
      t("chat.attachments.switchModel"),
    );
    const close = document.querySelector<HTMLButtonElement>('[data-composer-tool="close"]');
    if (!close) throw new Error("no close tool");
    expect(close.textContent).toContain(t("common.close"));
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(tools.getAttribute("aria-expanded")).toBe("false"));
    expect(document.querySelector('[data-composer-tool="attach"]')).toBeNull();
  });

  it("leaves the phone composer off for a 700px viewport and for the Group main stream", async () => {
    stubMatchMedia({ width: 700 });
    const narrow = view({
      mobile: true,
      chat,
      status: "working",
      busy: true,
      canStop: true,
    });
    expect(narrow.queryByRole("button", { name: t("chat.composer.tools") })).toBeNull();
    expect(narrow.getByRole("button", { name: t("chat.attach") })).toBeTruthy();
    narrow.unmount();

    stubMatchMedia({ width: 390 });
    const group = testGroup();
    const grouped = view({
      mobile: true,
      conversationId: group.id,
      group,
      bots: [bot],
      status: "working",
      busy: true,
      canStop: true,
    });
    await waitFor(() => expect(grouped.container.querySelector("header")).toBeTruthy());
    await waitFor(() => expect(grouped.container.querySelector("[data-chat-stream]")).toBeTruthy());
    flush();
    expect(grouped.queryByRole("button", { name: t("chat.work.stopChatAria") })).toBeNull();
    expect(grouped.container.querySelector("[data-chat-live]")).toBeNull();
    expect(grouped.queryByRole("button", { name: t("chat.composer.tools") })).toBeNull();
    expect(
      grouped.container.querySelector("header [aria-label='Stop work in this chat']"),
    ).toBeNull();
  });

  it("uses the 24/46% hysteresis for the dock arrow and keeps the draft and focus on return", async () => {
    stubMatchMedia({ width: 390 });
    const [messages, setMessages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const screen = view({ mobile: true, chat, messages });
    const stream = screen.container.querySelector<HTMLElement>("[data-chat-stream]");
    if (!stream) throw new Error("missing stream");
    const layout = {
      scrollTop: 0,
      scrollHeight: 1000,
      clientHeight: 400,
      tops: { m1: 0, m2: 300 },
    };
    installStreamLayout(stream, layout);
    await waitFor(() => expect(layout.scrollTop).toBe(1000));

    // gap 180 is below max(96, 0.46 * 400) = 184: no arrow yet.
    layout.scrollTop = 420;
    fireEvent.scroll(stream);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.container.querySelector("[data-chat-return]")).toBeNull();

    // gap 300 crosses the first threshold.
    layout.scrollTop = 300;
    fireEvent.scroll(stream);
    const arrow = await waitFor(() => {
      const found = screen.container.querySelector<HTMLButtonElement>(
        '[data-chat-return="latest"]',
      );
      if (!found) throw new Error("no jump arrow");
      return found;
    });
    expect(arrow.textContent?.trim()).toBe("");
    expect(arrow.getAttribute("aria-label")).toBe(t("chat.follow.backToLatest"));
    expect(arrow.closest("[data-chat-dock]")).toBeTruthy();
    expect(arrow.closest("form")).toBeNull();

    // Hysteresis keeps it until the reader is back inside 24px of the foot.
    layout.scrollTop = 550;
    fireEvent.scroll(stream);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.container.querySelector('[data-chat-return="latest"]')).toBeTruthy();
    layout.scrollTop = 576;
    fireEvent.scroll(stream);
    await waitFor(() => expect(screen.container.querySelector("[data-chat-return]")).toBeNull());

    // New messages change the dot and accessible name without moving history.
    layout.scrollTop = 300;
    fireEvent.scroll(stream);
    await waitFor(() =>
      expect(screen.container.querySelector('[data-chat-return="latest"]')).toBeTruthy(),
    );
    setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
    const news = await waitFor(() => {
      const found = screen.container.querySelector<HTMLButtonElement>('[data-chat-return="new"]');
      if (!found) throw new Error("no new-message arrow");
      return found;
    });
    expect(news.getAttribute("aria-label")).toBe(t("chat.follow.newMessagesAria"));
    expect(news.getAttribute("data-chat-return-state")).toBe("new");
    expect(news.querySelector("[class~='chat__return-dot']")).toBeTruthy();
    expect(news.textContent?.trim()).toBe("");
    expect(layout.scrollTop).toBe(300);

    const field = screen.getByRole<HTMLTextAreaElement>("textbox");
    field.focus();
    flush(() => fireEvent.input(field, { target: { value: "Keep this draft" } }));
    flush(() => fireEvent.click(news));
    await waitFor(() => expect(layout.scrollTop).toBe(1000));
    await waitFor(() => expect(screen.container.querySelector("[data-chat-return]")).toBeNull());
    expect(field.value).toBe("Keep this draft");
    expect(stream.contains(document.activeElement) || document.activeElement === stream).toBe(true);
  });

  it("writes measured header and dock depths as the floating chrome changes", async () => {
    stubMatchMedia({ width: 390 });
    const observers: Array<{ target: Element; callback: ResizeObserverCallback }> = [];
    class FakeResizeObserver {
      constructor(private callback: ResizeObserverCallback) {}
      observe(target: Element) {
        observers.push({ target, callback: this.callback });
      }
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    const screen = view({
      mobile: true,
      chat,
      messages: [message("first", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    const dock = screen.container.querySelector<HTMLElement>("[data-chat-dock]");
    const root = dock?.parentElement;
    const head = root?.querySelector("header");
    if (!dock || !root || !head) throw new Error("missing chrome");
    root.getBoundingClientRect = () => domRect(0, 844, 390);
    head.getBoundingClientRect = () => domRect(8, 44, 390);
    let dockHeight = 64;
    dock.getBoundingClientRect = () => domRect(844 - dockHeight, dockHeight, 390);
    const fire = () => {
      for (const entry of [...observers]) {
        if (entry.target === head || entry.target === dock) {
          entry.callback([], entry as unknown as ResizeObserver);
        }
      }
    };
    fire();
    await waitFor(() => expect(root.style.getPropertyValue("--top-depth")).toBe("52px"));
    expect(root.style.getPropertyValue("--dock-depth")).toBe("64px");

    dockHeight = 118;
    fire();
    await waitFor(() => expect(root.style.getPropertyValue("--dock-depth")).toBe("118px"));
  });
});
