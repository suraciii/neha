import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { buildCodingDirectory, type CodingDirectoryOptions } from "@/shared/lib/computers";
import { setTimeZonePreference } from "@/shared/lib/format";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { mockScrollIntoView } from "@/test/readingLayout";
import CodingDirectory, { type CodingDirectoryProps } from "./CodingDirectory";
import { CodingSummaryBar } from "./CodingSummaryBar";

type Item = Parameters<typeof buildCodingDirectory>[0][number] & {
  origin_message?: string;
  ended_at?: string;
};

const AT = "2026-05-01T09:00:00.000Z";
const AT_MS = Date.parse(AT);

function at(minutes: number): string {
  return new Date(AT_MS + minutes * 60_000).toISOString();
}

function item(overrides: Partial<Item> = {}): Item {
  return {
    session_id: "turn-1",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: AT,
    can_inspect: true,
    can_stop: true,
    chat: "c1",
    agent_tool: "dsh",
    label: "Work",
    ...overrides,
  };
}

function directoryOf(items: Item[], options: Partial<CodingDirectoryOptions> = {}) {
  return buildCodingDirectory(items, { chat: "c1", group: false, ...options });
}

function rows(): HTMLButtonElement[] {
  return Array.from(document.querySelectorAll<HTMLButtonElement>(".coding-dir__row"));
}

function rowFor(key: string): HTMLButtonElement | undefined {
  return rows().find((row) => row.dataset.codingKey === key);
}

function rowTitle(row: HTMLButtonElement | undefined): string | undefined {
  return row?.querySelector(".coding-dir__title")?.textContent ?? undefined;
}

function requireElement<T extends Element>(value: T | null | undefined, name: string): T {
  if (value === null || value === undefined) throw new Error(`expected ${name}`);
  return value;
}

function rowTitles(): Array<string | undefined> {
  return rows().map((row) => rowTitle(row));
}

function groupTitles(): Array<string | null> {
  return Array.from(document.querySelectorAll(".coding-dir__group-title")).map(
    (element) => element.textContent,
  );
}

function dialog(): HTMLElement {
  const found = document.querySelector<HTMLElement>(".coding-dir");
  if (found === null) throw new Error("the coding directory is not open");
  return found;
}

let restoreScroll = () => {};

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-05-01T12:00:00.000Z") });
  setLocale("en-US");
  setTimeZonePreference("UTC");
});

afterEach(() => {
  cleanup();
  history.replaceState(null, "", "/");
  forgetShortcutLayers();
  restoreScroll();
  restoreScroll = () => {};
  vi.restoreAllMocks();
  vi.useRealTimers();
  setLocale("en-US");
  setTimeZonePreference("system");
});

function renderDirectory(
  props: Partial<CodingDirectoryProps> & { directory: CodingDirectoryProps["directory"] },
) {
  return render(() => (
    <CodingDirectory mode="browse" group={false} onSelect={vi.fn()} onClose={vi.fn()} {...props} />
  ));
}

describe("CodingDirectory", () => {
  it("groups active rows by real topic, folds history, and marks and focuses the selected row", async () => {
    const scrolled: Element[] = [];
    restoreScroll = mockScrollIntoView((element) => scrolled.push(element));
    const items = [
      item({ session_id: "a", thread: "t1", label: "Active one", started_at: at(0) }),
      item({ session_id: "b", thread: "t2", label: "Active two", started_at: at(1), bot: "b2" }),
      item({
        session_id: "c",
        thread: "t1",
        label: "Ended one",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
        bot: "b3",
      }),
    ];
    const directory = directoryOf(items, {
      group: true,
      topicTitle: (thread) => (thread === "t1" ? "Images" : "Design"),
      botName: (bot) => (bot === "b1" ? "Neha Dev" : bot === "b2" ? "Scout" : "Dev"),
    });
    const selected = directory.active[0];
    if (selected === undefined) throw new Error("expected an active conversation");
    const onSelect = vi.fn();
    render(() => (
      <CodingDirectory
        directory={directory}
        mode="browse"
        group={true}
        selectedKey={selected.key}
        onSelect={onSelect}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Coding chats");
    expect(groupTitles()).toEqual(["Images", "Design"]);
    expect(rowTitles()).toEqual(["Active one", "Active two"]);

    const selectedRow = rowFor(selected.key);
    expect(selectedRow).toBeTruthy();
    expect(selectedRow?.getAttribute("aria-current")).toBe("true");
    expect(selectedRow?.getAttribute("aria-label")).toContain("Currently reading");
    expect(selectedRow?.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    const otherRow = rowFor(directory.active[1]?.key ?? "");
    expect(otherRow?.getAttribute("aria-current")).toBeNull();
    expect(otherRow?.querySelector("use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-chevron-right",
    );
    await waitFor(() => expect(document.activeElement).toBe(selectedRow));
    await waitFor(() => expect(scrolled).toContain(selectedRow));

    // Group rows carry the Bot and its avatar; the selected row is reached
    // without scrolling the page.
    expect(selectedRow?.querySelector(".coding-dir__avatar")).toBeTruthy();
    expect(selectedRow?.querySelector(".coding-dir__bot")?.textContent).toBe("Neha Dev");
    expect(selectedRow?.querySelector(".coding-dir__tool")?.textContent).toBe("dsh");
    expect(selectedRow?.querySelector(".coding-dir__status")?.textContent).toMatch(/^Running /);

    const fold = requireElement(
      document.querySelector<HTMLButtonElement>(".coding-dir__fold"),
      "history fold",
    );
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    expect(rowFor(directory.ended[0]?.key ?? "")).toBeUndefined();
    fireEvent.click(fold);
    await waitFor(() => expect(fold.getAttribute("aria-expanded")).toBe("true"));
    const endedRow = rowFor(directory.ended[0]?.key ?? "");
    expect(endedRow).toBeTruthy();
    expect(rowTitle(endedRow)).toBe("Ended one");
    expect(endedRow?.querySelector(".coding-dir__status")?.textContent).toMatch(/^Ended /);
  });

  it("names a local directory by its topic or source and repeats no group heading", async () => {
    const items = [
      item({ session_id: "a", thread: "t1", label: "Active one", started_at: at(0) }),
      item({
        session_id: "b",
        thread: "t1",
        label: "Active two",
        started_at: at(1),
        status: "exited",
        ended_at: at(5),
      }),
    ];
    const threadDirectory = directoryOf(items, {
      group: true,
      thread: "t1",
      topicTitle: () => "Plan the release",
    });
    renderDirectory({ directory: threadDirectory, group: true });
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Plan the release");
    expect(groupTitles()).toEqual([]);
    // A local scope opens its history by default, so both rows are shown and
    // no heading repeats the title the dialog already carries.
    expect(rowTitles()).toEqual(["Active one", "Active two"]);
    expect(document.querySelector(".coding-dir__fold")?.getAttribute("aria-expanded")).toBe("true");

    cleanup();
    const fallbackThread = directoryOf([item({ session_id: "c", thread: "t2", label: "Work" })], {
      group: true,
      thread: "t2",
    });
    renderDirectory({ directory: fallbackThread, group: true });
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Thread");

    cleanup();
    const sourceDirectory = directoryOf(
      [item({ session_id: "d", origin_message: "m1", label: "Source work" })],
      { originMessage: "m1" },
    );
    renderDirectory({ directory: sourceDirectory });
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Source work");

    cleanup();
    const twoSources = directoryOf(
      [
        item({ session_id: "e", origin_message: "m1", label: "First" }),
        item({ session_id: "f", origin_message: "m1", label: "Second", started_at: at(1) }),
      ],
      { originMessage: "m1" },
    );
    renderDirectory({ directory: twoSources });
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Coding chat");
  });

  it("opens history for a selected ended conversation in the switch picker", async () => {
    const items = [
      item({ session_id: "a", label: "Active", started_at: at(0) }),
      item({
        session_id: "b",
        label: "Ended",
        started_at: at(0),
        status: "exited",
        ended_at: at(5),
      }),
    ];
    const directory = directoryOf(items);
    const selected = directory.ended[0];
    if (selected === undefined) throw new Error("expected an ended conversation");
    renderDirectory({ directory, mode: "switch", selectedKey: selected.key });
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Switch conversation");
    const fold = document.querySelector<HTMLButtonElement>(".coding-dir__fold");
    expect(fold?.getAttribute("aria-expanded")).toBe("true");
    const selectedRow = rowFor(selected.key);
    expect(rowTitle(selectedRow)).toBe("Ended");
    expect(selectedRow?.getAttribute("aria-current")).toBe("true");
  });

  it("renders a single chat without a Bot row and selects on row press", async () => {
    const items = [
      item({ session_id: "solo", label: "Solo work", bot: "b1" }),
      item({
        session_id: "solo-done",
        label: "Solo ended",
        bot: "b1",
        status: "exited",
        ended_at: undefined,
      }),
    ];
    const directory = directoryOf(items, { botName: () => "Neha Dev" });
    const onSelect = vi.fn();
    renderDirectory({ directory, onSelect });
    await waitFor(() => expect(dialog()).toBeTruthy());
    const active = rowFor(directory.active[0]?.key ?? "");
    expect(active).toBeTruthy();
    expect(active?.querySelector(".coding-dir__avatar")).toBeNull();
    expect(active?.querySelector(".coding-dir__bot")).toBeNull();
    expect(active?.querySelector(".coding-dir__sub")?.textContent).toMatch(/^dsh · Running /);
    expect(active?.getAttribute("aria-label")).not.toContain("Neha Dev");

    const fold = requireElement(
      document.querySelector<HTMLButtonElement>(".coding-dir__fold"),
      "history fold",
    );
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(fold);
    await waitFor(() => expect(fold.getAttribute("aria-expanded")).toBe("true"));
    const ended = rowFor(directory.ended[0]?.key ?? "");
    expect(ended?.querySelector(".coding-dir__status")?.textContent).toBe("Ended");

    fireEvent.click(requireElement(active, "active row"));
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onSelect.mock.calls[0]?.[0]).toBe(directory.active[0]);
  });

  it("shows a history-only directory flat, with no fold and an unknown end time", async () => {
    const directory = directoryOf([
      item({
        session_id: "solo-done",
        label: "Solo ended",
        status: "exited",
        ended_at: undefined,
      }),
    ]);
    renderDirectory({ directory });
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(document.querySelector(".coding-dir__fold")).toBeNull();
    const ended = rowFor(directory.ended[0]?.key ?? "");
    expect(rowTitle(ended)).toBe("Solo ended");
    expect(ended?.querySelector(".coding-dir__status")?.textContent).toBe("Ended");
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Recent coding chats");
  });

  it("keeps rows in place while open, flips a row to ended, appends new rows, and drops vanished ones", async () => {
    const initial = [
      item({ session_id: "a", label: "Alpha", started_at: at(0) }),
      item({ session_id: "b", label: "Beta", started_at: at(10) }),
      item({
        session_id: "d",
        label: "Delta",
        started_at: at(0),
        status: "exited",
        ended_at: at(1),
      }),
    ];
    const [items, setItems] = createSignal<Item[]>(initial);
    const directory = () => directoryOf(items());
    render(() => (
      <CodingDirectory
        directory={directory()}
        mode="browse"
        group={false}
        onSelect={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(dialog()).toBeTruthy());
    const alphaBefore = document.querySelectorAll<HTMLButtonElement>(".coding-dir__row")[0];
    expect(rowTitles()).toEqual(["Alpha", "Beta"]);
    expect(rowFor(directory().active[0]?.key ?? "")).toBe(alphaBefore);

    setItems([
      item({
        session_id: "a",
        label: "Alpha",
        started_at: at(0),
        status: "exited",
        ended_at: undefined,
      }),
      item({ session_id: "b", label: "Beta", started_at: at(10) }),
      item({ session_id: "c", label: "Gamma", started_at: at(-10) }),
      item({
        session_id: "d",
        label: "Delta",
        started_at: at(0),
        status: "exited",
        ended_at: at(1),
      }),
      item({
        session_id: "e",
        label: "Epsilon",
        started_at: at(0),
        status: "exited",
        ended_at: at(100),
      }),
    ]);
    await waitFor(() => expect(rowTitles()).toEqual(["Alpha", "Beta", "Gamma"]));
    // The row itself survives the update; only its state changes.
    expect(document.querySelectorAll<HTMLButtonElement>(".coding-dir__row")[0]).toBe(alphaBefore);
    expect(
      rowFor(
        directory().entries.find((entry) => entry.title === "Alpha")?.key ?? "",
      )?.querySelector(".coding-dir__status")?.textContent,
    ).toBe("Ended");
    expect(
      rowFor(directory().entries.find((entry) => entry.title === "Beta")?.key ?? "")?.querySelector(
        ".coding-dir__status",
      )?.textContent,
    ).toMatch(/^Running /);

    const fold = requireElement(
      document.querySelector<HTMLButtonElement>(".coding-dir__fold"),
      "history fold",
    );
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(fold);
    await waitFor(() => expect(fold.getAttribute("aria-expanded")).toBe("true"));
    const history = rows().slice(3);
    expect(history.map((row) => rowTitle(row))).toEqual(["Delta", "Epsilon"]);

    // Removing an entry removes its row at once and leaves the rest in place.
    setItems((current) => current.filter((item) => item.session_id !== "b"));
    await waitFor(() => expect(rowTitles()).toEqual(["Alpha", "Gamma", "Delta", "Epsilon"]));
    expect(document.querySelectorAll<HTMLButtonElement>(".coding-dir__row")[0]).toBe(alphaBefore);
  });

  it("drops rows immediately when access is denied and never shows a retry there", async () => {
    const items = [
      item({ session_id: "a", label: "Alpha" }),
      item({ session_id: "b", label: "Beta", started_at: at(1) }),
    ];
    const [failure, setFailure] = createSignal<"offline" | "denied" | null>(null);
    render(() => (
      <CodingDirectory
        directory={directoryOf(items)}
        mode="browse"
        group={false}
        failure={failure()}
        onSelect={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(rows()).toHaveLength(2));

    setFailure("denied");
    await waitFor(() => expect(rows()).toHaveLength(0));
    expect(document.querySelector(".coding-dir__empty")?.textContent).toBe(
      "These coding chats are no longer readable.",
    );
    expect(document.querySelector(".coding-dir__retry")).toBeNull();
    expect(document.querySelector(".coding-dir__fold")).toBeNull();
  });

  it("shows loading first, then empty, offline with kept rows and retry, and denied", async () => {
    const [items, setItems] = createSignal<Item[]>([]);
    const [loading, setLoading] = createSignal(true);
    const [failure, setFailure] = createSignal<"offline" | "denied" | null>(null);
    const onRetry = vi.fn();
    render(() => (
      <CodingDirectory
        directory={directoryOf(items())}
        mode="browse"
        group={false}
        loading={loading()}
        failure={failure()}
        onRetry={onRetry}
        onSelect={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.querySelector(".loading-state")).toBeTruthy());
    expect(document.querySelector(".coding-dir__empty")).toBeNull();
    expect(dialog().querySelector(".dialog__title")?.textContent).toBe("Recent coding chats");

    setLoading(false);
    await waitFor(() =>
      expect(document.querySelector(".coding-dir__empty")?.textContent).toBe(
        "No coding chats to show.",
      ),
    );
    expect(document.querySelector(".loading-state")).toBeNull();

    setFailure("offline");
    await waitFor(() => expect(document.querySelector(".coding-dir__notice")).toBeTruthy());
    expect(document.querySelector(".coding-dir__notice")?.textContent).toContain(
      "Coding chats cannot be read right now.",
    );
    expect(document.querySelector(".coding-dir__empty")).toBeNull();
    fireEvent.click(
      requireElement(
        document.querySelector<HTMLButtonElement>(".coding-dir__retry"),
        "retry button",
      ),
    );
    expect(onRetry).toHaveBeenCalledTimes(1);

    // Offline with old rows keeps them on screen above the notice.
    setItems([item({ session_id: "kept", label: "Kept" })]);
    await waitFor(() => expect(rows()).toHaveLength(1));
    expect(document.querySelector(".coding-dir__notice")).toBeTruthy();
    expect(rowTitle(rows()[0])).toBe("Kept");

    setFailure("denied");
    await waitFor(() => expect(rows()).toHaveLength(0));
    expect(document.querySelector(".coding-dir__notice")).toBeNull();
    expect(document.querySelector(".coding-dir__empty")?.textContent).toBe(
      "These coding chats are no longer readable.",
    );
  });

  it("offers a retry with no rows when offline and the directory is empty", async () => {
    const onRetry = vi.fn();
    renderDirectory({ directory: directoryOf([]), failure: "offline", onRetry });
    await waitFor(() => expect(document.querySelector(".coding-dir__notice")).toBeTruthy());
    expect(document.querySelector(".coding-dir__notice")?.textContent).toContain(
      "Coding chats cannot be read right now.",
    );
    expect(document.querySelector(".coding-dir__empty")).toBeNull();
    expect(rows()).toHaveLength(0);
    fireEvent.click(
      requireElement(
        document.querySelector<HTMLButtonElement>(".coding-dir__retry"),
        "retry button",
      ),
    );
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("gives a phone directory one history step and closes only that step on Back", async () => {
    history.replaceState({ room: "keep" }, "");
    const pushState = vi.spyOn(history, "pushState");
    const onClose = vi.fn();
    const directory = directoryOf([item({ session_id: "a", label: "Alpha" })]);
    renderDirectory({ directory, mobile: true, onClose });
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(pushState).toHaveBeenCalled();
    expect(history.state).toMatchObject({
      room: "keep",
      nehaDialog: true,
      nehaCodingDirectory: true,
    });

    history.back();
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(history.state).toMatchObject({ room: "keep" });
    expect(history.state.nehaCodingDirectory).toBeUndefined();
  });

  it("keeps group title with stripped shared prefix, avoids duplicating tool when Bot is unknown, and keeps frozen rows stable on late session id", async () => {
    const items = [
      item({
        session_id: "a",
        bot: "unknown-bot",
        thread: "t1",
        origin_message: "m1",
        label: "Auth rollout · part 1",
        started_at: at(0),
      }),
      item({
        session_id: "b",
        bot: "unknown-bot",
        thread: "t1",
        origin_message: "m1",
        label: "Auth rollout · part 2",
        started_at: at(1),
      }),
    ];
    const [liveItems, setLiveItems] = createSignal(items);
    render(() => (
      <CodingDirectory
        directory={buildCodingDirectory(liveItems(), {
          chat: "c1",
          group: true,
          botName: () => null,
          computerName: () => "Laptop",
          topicTitle: () => "Release thread",
        })}
        mode="browse"
        group
        onSelect={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(rows()).toHaveLength(2));
    // Group header preserves both topic title and stripped common prefix.
    expect(dialog().textContent).toContain("Release thread · Auth rollout · dsh");
    // Unknown Bot shows only tool (never "dsh · dsh").
    expect(rows()[0]?.textContent).not.toContain("dsh · dsh");
    expect(rows()[0]?.textContent).toContain("dsh");

    // Late agent_session_id re-roots row "a" as it exits; the frozen open
    // directory keeps row "a" in place and updates its status to Ended.
    const rowKeysBefore = rows().map((row) => row.dataset.codingKey);
    const [firstItem, secondItem] = items;
    if (!firstItem || !secondItem) throw new Error("expected two items");
    setLiveItems([
      { ...firstItem, status: "exited", ended_at: at(1), agent_session_id: "late-a" },
      secondItem,
    ]);
    await waitFor(() => expect(rows()[0]?.textContent).toContain("Ended"));
    expect(rows().map((row) => row.dataset.codingKey)).toEqual(rowKeysBefore);
  });

  it("names a message-scoped local picker from the origin message preview", async () => {
    const items = [
      item({
        session_id: "a",
        origin_message: "m1",
        label: "Auth rollout · part 1",
        started_at: at(0),
      }),
      item({
        session_id: "b",
        origin_message: "m1",
        label: "Auth rollout · part 2",
        started_at: at(1),
      }),
    ];
    render(() => (
      <CodingDirectory
        directory={buildCodingDirectory(items, {
          chat: "c1",
          group: false,
          originMessage: "m1",
          messagePreview: () => "Please fix login redirect",
        })}
        mode="browse"
        group={false}
        onSelect={vi.fn()}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(within(dialog()).getByRole("heading", { level: 2 }).textContent).toBe(
        "Please fix login redirect",
      ),
    );
  });
});

describe("CodingSummaryBar", () => {
  it("renders nothing when no coding conversation is running", () => {
    const view = render(() => (
      <CodingSummaryBar entries={[]} onOpen={vi.fn()} onOpenEntry={vi.fn()} />
    ));
    expect(view.container.querySelector("button")).toBeNull();
  });

  it("opens the single running conversation directly", async () => {
    const entry = directoryOf([item({ session_id: "solo", label: "Solo work" })]).active[0];
    if (entry === undefined) throw new Error("expected an active entry");
    const onOpen = vi.fn();
    const onOpenEntry = vi.fn();
    const view = render(() => (
      <CodingSummaryBar entries={[entry]} onOpen={onOpen} onOpenEntry={onOpenEntry} />
    ));
    const button = view.container.querySelector<HTMLButtonElement>(".coding-summary");
    expect(button).toBeTruthy();
    expect(button?.textContent).toContain("Coding chat");
    expect(button?.textContent).toContain("Solo work");
    expect(button?.textContent).toContain("Running");
    expect(button?.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-coding");
    fireEvent.click(requireElement(button, "summary button"));
    expect(onOpenEntry).toHaveBeenCalledTimes(1);
    expect(onOpenEntry).toHaveBeenCalledWith(entry);
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("opens the directory for several running conversations", async () => {
    const entries = directoryOf([
      item({ session_id: "a", label: "Alpha", started_at: at(0) }),
      item({ session_id: "b", label: "Beta", started_at: at(1) }),
    ]).active;
    const onOpen = vi.fn();
    const onOpenEntry = vi.fn();
    const view = render(() => (
      <CodingSummaryBar entries={entries} onOpen={onOpen} onOpenEntry={onOpenEntry} />
    ));
    const button = view.container.querySelector<HTMLButtonElement>(".coding-summary");
    expect(button?.textContent).toContain("Coding chat");
    expect(button?.textContent).toContain("2 running");
    expect(button?.querySelector(".coding-summary__title")).toBeNull();
    expect(button?.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-coding");
    fireEvent.click(requireElement(button, "summary button"));
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(onOpenEntry).not.toHaveBeenCalled();
  });

  it("shows Notifies on exit when a single running conversation has no silence watch armed", () => {
    const exitOnly = directoryOf([
      item({
        session_id: "quiet-1",
        label: "Long build",
        watch_armed: false,
        notify_on_exit: true,
      }),
    ]).active[0];
    if (exitOnly === undefined) throw new Error("expected an active entry");
    const view = render(() => (
      <CodingSummaryBar entries={[exitOnly]} onOpen={vi.fn()} onOpenEntry={vi.fn()} />
    ));
    const button = view.getByRole("button");
    expect(button.textContent).toContain("Notifies on exit");
    expect(button.textContent).not.toContain("Running");

    cleanup();
    setLocale("zh-CN");
    const zhView = render(() => (
      <CodingSummaryBar entries={[exitOnly]} onOpen={vi.fn()} onOpenEntry={vi.fn()} />
    ));
    expect(zhView.getByRole("button").textContent).toContain("结束后通知");

    cleanup();
    setLocale("en-US");
    const watched = directoryOf([
      item({
        session_id: "watched-1",
        label: "Watched build",
        watch_armed: true,
        notify_on_exit: true,
      }),
    ]).active[0];
    if (watched === undefined) throw new Error("expected a watched entry");
    const watchedView = render(() => (
      <CodingSummaryBar entries={[watched]} onOpen={vi.fn()} onOpenEntry={vi.fn()} />
    ));
    expect(watchedView.getByRole("button").textContent).toContain("Running");
    expect(watchedView.getByRole("button").textContent).not.toContain("Notifies on exit");

    cleanup();
    const detached = directoryOf([
      item({
        session_id: "detached-1",
        label: "Detached build",
        watch_armed: false,
        notify_on_exit: false,
      }),
    ]).active[0];
    if (detached === undefined) throw new Error("expected a detached entry");
    const detachedView = render(() => (
      <CodingSummaryBar entries={[detached]} onOpen={vi.fn()} onOpenEntry={vi.fn()} />
    ));
    expect(detachedView.getByRole("button").textContent).toContain("Running");
    expect(detachedView.getByRole("button").textContent).not.toContain("Notifies on exit");
  });
});

describe("CodingDirectory history paging", () => {
  it("offers Load earlier only while the Space holds older ended processes", async () => {
    const directory = directoryOf([item({ session_id: "a", label: "Active" })]);
    const onLoadEarlier = vi.fn();
    renderDirectory({ directory, hasEarlier: true, onLoadEarlier });
    const button = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("button", {
        name: "Load earlier coding chats",
      }),
    );
    fireEvent.click(button);
    expect(onLoadEarlier).toHaveBeenCalledTimes(1);

    cleanup();
    renderDirectory({ directory, hasEarlier: false, onLoadEarlier });
    await waitFor(() => expect(rows()).toHaveLength(1));
    expect(
      within(document.body).queryByRole("button", { name: "Load earlier coding chats" }),
    ).toBeNull();
  });
});
