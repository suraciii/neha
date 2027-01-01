// Shared fixtures and navigation probes for the cross-surface Thread back
// navigation scenarios. Kept beside the test harness so the App-level suites
// stay free of DOM class selectors while the probe details live in one place.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { expect, vi } from "vitest";
import type {
  BoardView,
  Group,
  Message,
  ResolvedEntity,
  SearchResults,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { element, renderApp, rosterRow, type View } from "@/test/view";

export const T1 = "0190a5b0-1234-7abc-8def-1234567890ab";
export const T2 = "01a2badf-226b-7770-9c89-89afef9eaf16";
export const T3 = "0190a5b0-1234-7abc-8def-1234567890ac";

const onScreen = ".chat-pane:not(.chat-pane--retiring)";

export function groupOf(id: string, name: string, overrides: Partial<Group> = {}): Group {
  return {
    id,
    owner: "u1",
    name,
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
    ...overrides,
  } as Group;
}

export function messageOf(
  id: string,
  chat: string,
  text: string,
  overrides: Partial<Message> = {},
): Message {
  return {
    id,
    chat,
    author: { kind: "bot", id: "b1" },
    acting: null,
    text,
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: null,
    file: null,
    ...overrides,
  } as Message;
}

export function userMessageOf(
  id: string,
  chat: string,
  text: string,
  overrides: Partial<Message> = {},
): Message {
  return messageOf(id, chat, text, { author: { kind: "user", id: "u1" }, ...overrides });
}

export function summaryOf(chat: string, id: string, preview: string): ThreadSummary {
  return {
    thread: {
      id,
      chat,
      author: { kind: "user", id: "u1" },
      preview,
      created: "2026-01-01T09:00:00.000Z",
      created_seq: id,
      reply_count: 0,
      latest: null,
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-01-01T09:00:00.000Z",
      last_activity_seq: id,
    },
    status: "idle",
  };
}

export function taskRefCard(
  id: string,
  chat: string,
  group: string,
  thread: string,
  task: string,
  title: string,
): Message {
  return messageOf(id, chat, "", {
    card: {
      kind: "task_ref",
      input: { task, group, thread, title, state: "draft" },
    } as Message["card"],
  });
}

export function resolveEntity(entity: ResolvedEntity): void {
  space.resolvedEntities[`${entity.kind}:${entity.id}`] = entity;
}

export function resolveThread(id: string, title: string, group = "g1"): void {
  resolveEntity({
    id,
    kind: "thread",
    title,
    container_id: group,
    container_kind: "group",
    navigable: true,
  });
}

export function seedGroupThread(
  chat: string,
  id: string,
  rootText: string,
  replies: Message[] = [],
): void {
  const root = messageOf(id, chat, rootText);
  const replyIds = new Set(replies.map((message) => message.id));
  const existing = space.groupMessages.filter(
    (message) => message.id !== id && !replyIds.has(message.id),
  );
  space.groupMessages = [...existing, root, ...replies];
  const existingThreads = space.groupThreads.filter((entry) => entry.thread.id !== id);
  space.groupThreads = [...existingThreads, summaryOf(chat, id, rootText)];
}

export function onScreenPane(view: View): HTMLElement {
  const pane = view.container.querySelector<HTMLElement>(onScreen);
  if (!pane) throw new Error("no on-screen chat pane");
  return pane;
}

export function draftValue(view: View): string {
  return onScreenPane(view).querySelector<HTMLTextAreaElement>("textarea")?.value ?? "";
}

export function typeDraft(view: View, text: string): void {
  const input = onScreenPane(view).querySelector<HTMLTextAreaElement>("textarea");
  if (!input) throw new Error("no composer textarea");
  flush(() => fireEvent.input(input, { target: { value: text } }));
}

export function threadPane(view: View): HTMLElement {
  const pane = view.container.querySelector<HTMLElement>("#thread-pane");
  if (!pane) throw new Error("no thread pane");
  return pane;
}

export function hasThreadPane(view: View): boolean {
  return view.container.querySelector("#thread-pane") !== null;
}

export function chatNameText(root: ParentNode = document): string | undefined {
  return root.querySelector(".chat__name-text")?.textContent ?? undefined;
}

export async function waitForChatName(view: View, name: string): Promise<void> {
  await waitFor(() => {
    const shown = chatNameText(view.container);
    if (shown === undefined || !shown.includes(name)) {
      throw new Error(`chat header is ${shown ?? "missing"}, expected ${name}`);
    }
  });
}

export async function waitForRoster(view: View, timeout = 1000): Promise<void> {
  await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeNull(), { timeout });
}

export async function clickThreadLink(view: View, title: string): Promise<void> {
  const pane = onScreenPane(view);
  const link = await waitFor(() => {
    const found = Array.from(pane.querySelectorAll<HTMLButtonElement>("button.md-ref")).find(
      (known) => (known.getAttribute("aria-label") ?? known.textContent ?? "").includes(title),
    );
    if (!found) throw new Error(`no entity reference ${title}`);
    return found;
  });
  flush(() => fireEvent.click(link));
  await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
}

export async function openScout(view?: View): Promise<View> {
  const current = view ?? renderApp();
  await waitFor(() => expect(rosterRow(current, "Scout")).toBeTruthy());
  if (chatNameText(current.container) !== "Scout") {
    flush(() => fireEvent.click(rosterRow(current, "Scout")));
  }
  await waitForChatName(current, "Scout");
  await waitFor(() => expect(current.container.querySelector("form.composer")).toBeTruthy());
  return current;
}

export async function openGroupThreads(view: View, name = "Launch"): Promise<HTMLElement> {
  const direct = view.container.querySelector<HTMLButtonElement>(
    '[aria-label="Group view"] [data-value="threads"]',
  );
  if (direct) flush(() => fireEvent.click(direct));
  else {
    const more =
      view.container.querySelector<HTMLButtonElement>(".chat__group-more") ??
      view.container.querySelector<HTMLButtonElement>("[data-group-menu]");
    if (!more) throw new Error("no group More menu");
    flush(() => fireEvent.click(more));
    const item = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-group-action="threads"]');
      if (!found) throw new Error("no Threads menu item");
      return found;
    });
    flush(() => fireEvent.click(item));
  }
  return waitFor(() => element(view, `[aria-label="Threads of ${name}"]`));
}

export async function openSearch(view: View): Promise<HTMLButtonElement> {
  const entry = Array.from(view.baseElement.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) =>
      known.getAttribute("aria-label") === "Search" || known.textContent?.trim() === "Search",
  );
  if (!entry) throw new Error("no Search entry in the roster");
  entry.focus();
  flush(() => fireEvent.click(entry));
  return waitFor(() => expect(element(view, ".search-input__field")).toBeTruthy()).then(
    () => entry,
  );
}

export async function typeSearch(view: View, text: string): Promise<void> {
  vi.useFakeTimers();
  try {
    flush(() =>
      fireEvent.input(element<HTMLInputElement>(view, ".search-input__field"), {
        target: { value: text },
      }),
    );
    await vi.advanceTimersByTimeAsync(200);
    flush();
  } finally {
    vi.useRealTimers();
  }
}

export function searchRows(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>(".search__row"));
}

export async function goBack(): Promise<void> {
  const popped = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
  });
  history.back();
  await Promise.race([popped, new Promise<void>((resolve) => setTimeout(resolve, 350))]);
  // jsdom completes its history traversal after dispatching popstate; let it
  // settle before a second sequential Back in the same test.
  await new Promise<void>((resolve) => setTimeout(resolve, 20));
}

export function installNotificationBridge(): {
  emit: (target: { chat: string; message?: string | null; thread?: string | null }) => void;
  restore: () => void;
} {
  let handler:
    | ((target: { chat: string; message?: string | null; thread?: string | null }) => void)
    | undefined;
  const previous = window.nehaDesktop;
  window.nehaDesktop = {
    openSpaces: vi.fn(),
    getSpaceLabel: async () => "Space",
    hostedRoot: async () => null,
    openYourSpaces: async () => ({ ok: true }),
    onSpaceAttention: () => () => {},
    onNotificationOpen: (callback) => {
      handler = callback;
      return () => {};
    },
  } as typeof window.nehaDesktop;
  return {
    emit: (target) => handler?.(target),
    restore: () => {
      window.nehaDesktop = previous;
    },
  };
}

export async function dispatchPageLink(page: string, url: string): Promise<void> {
  const descriptor = Object.getOwnPropertyDescriptor(navigator, "userActivation");
  Object.defineProperty(navigator, "userActivation", {
    configurable: true,
    value: { isActive: true },
  });
  try {
    const frame = await waitFor(() => {
      const found = document.querySelector<HTMLIFrameElement>(
        `[data-page-viewer="${page}"] iframe`,
      );
      if (!found) throw new Error(`no frame for ${page}`);
      return found;
    });
    flush(() =>
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: "null",
          data: { neha: "page-open-link", url },
        }),
      ),
    );
  } finally {
    if (descriptor) Object.defineProperty(navigator, "userActivation", descriptor);
    else Reflect.deleteProperty(navigator, "userActivation");
  }
}

export function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
    archived: false,
    ...overrides,
  };
}

export function taskFixture(overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: "task1",
    group: "board1",
    root_message: "m1",
    thread: "m1",
    title: "Board task",
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "m1",
    ...overrides,
  };
}

export function pageCardMessage(id: string, chat: string, page: string): Message {
  return messageOf(id, chat, "", {
    card: { kind: "page", input: { page, version: 1 } } as Message["card"],
  });
}

export async function clickPageCard(view: View): Promise<void> {
  const card = await waitFor(() => {
    const found = view.container.querySelector<HTMLButtonElement>("button.page-card");
    if (!found) throw new Error("no page card");
    return found;
  });
  flush(() => fireEvent.click(card));
}

export async function waitForThreadHeading(view: View, name: string): Promise<void> {
  await waitFor(() => {
    const heading = view.container.querySelector(
      ".thread-view__head h2, .thread-view__identity-name, .thread-view__source-title",
    );
    if (!heading?.textContent?.includes(name)) {
      throw new Error(`thread heading is ${heading?.textContent ?? "missing"}`);
    }
  });
}

export function resultOf(kind: string, result: Record<string, unknown>): SearchResults {
  return { groups: [{ kind, more: false, results: [result] } as never] };
}

export function searchDialog(view: View): HTMLElement | null {
  return view.baseElement.querySelector<HTMLElement>('[role="dialog"][aria-label="Search"]');
}

export function threadGroupLink(view: View, name: string): HTMLButtonElement {
  return within(view.baseElement).getByRole<HTMLButtonElement>("button", {
    name: `Go to ${name}`,
  });
}
