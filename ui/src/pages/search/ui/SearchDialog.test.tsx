import { cleanup, fireEvent, render, screen, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  BoardView,
  Bot,
  Group,
  SearchKind,
  SearchResult,
  SearchResults,
  User,
} from "@/shared/api";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import SearchDialog, { type RecentSearchVisit, type SearchFilters } from "./SearchDialog";

const match: SearchResults = {
  groups: [{ kind: "message", more: false, results: [{ id: "m1", snippet: "budget report" }] }],
};

const twoKinds: SearchResults = {
  groups: [
    {
      kind: "message",
      more: false,
      results: [{ id: "m1", snippet: "the budget is approved" }],
    },
    {
      kind: "file",
      more: false,
      results: [{ id: "f1", title: "budget.xlsx", snippet: "the sheet is attached" }],
    },
  ],
};

function messageMatches(count: number): SearchResult[] {
  return Array.from({ length: count }, (_, index) => ({
    id: `m${index + 1}`,
    place: "h1",
    message: `m${index + 1}`,
    snippet: `budget note ${index + 1}`,
    at: "2026-11-20T09:00:00.000Z",
  }));
}

function fileMatches(count: number): SearchResult[] {
  return Array.from({ length: count }, (_, index) => ({
    id: `f${index + 1}`,
    place: "h1",
    message: `m${index + 1}`,
    title: `budget-${index + 1}.xlsx`,
    at: "2026-11-20T09:00:00.000Z",
  }));
}

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const scout = { id: "b1", name: "Scout", chat: "h1" } as unknown as Bot;
const self = { kind: "user", id: "u1" } as const;
const grace: User = { id: "u2", display_name: "Grace", role: "admin", authenticator: false };

type SearchMock = ReturnType<
  typeof vi.fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>
>;

function openSearch(
  options: {
    recent?: RecentSearchVisit[];
    onSearch?: SearchMock;
    onOpen?: (kind: SearchKind, result: SearchResult) => boolean;
    onClose?: () => void;
    bots?: Bot[];
    groups?: Group[];
    boards?: BoardView[];
    users?: User[];
  } = {},
) {
  vi.useFakeTimers();
  const onSearch: SearchMock = options.onSearch ?? vi.fn(async () => match);
  const onOpen = vi.fn(options.onOpen ?? (() => true));
  const onClose = vi.fn(options.onClose ?? (() => undefined));
  render(() => (
    <SearchDialog
      account={account}
      bots={options.bots ?? []}
      groups={options.groups ?? []}
      boards={options.boards ?? []}
      users={options.users ?? []}
      recent={options.recent}
      onSearch={onSearch}
      onOpen={onOpen}
      onClose={onClose}
    />
  ));
  const field = document.querySelector<HTMLInputElement>(".search-input__field");
  if (!field) throw new Error("no search field");
  const type = (value: string) => flush(() => fireEvent.input(field, { target: { value } }));
  return { field, type, onSearch, onOpen, onClose };
}

// The rows the reader can open: the search answer or the recent visits, never
// the options inside a native select or a scope picker.
function resultOptions(): HTMLElement[] {
  const list =
    screen.queryByRole("listbox", { name: "Search results" }) ??
    screen.queryByRole("listbox", { name: "Recent visits" });
  return list ? within(list).queryAllByRole("option") : [];
}

function rowTexts(): string[] {
  return resultOptions().map((row) => row.textContent ?? "");
}

function searchGroups(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>(".search__group")];
}

function rowSources(group: ParentNode): (string | null | undefined)[] {
  return [...group.querySelectorAll<HTMLElement>(".search__row-meta")].map(
    (meta) => meta.querySelector(".search__row-source")?.textContent,
  );
}

function revealFilters(): void {
  const toggle = screen.getByRole("button", { name: "Narrow the search" });
  flush(() => fireEvent.click(toggle));
}

function scopeTrigger(): HTMLElement {
  return screen.getByRole("button", { name: /^Scope:/ });
}

function pickScope(name: string): void {
  const trigger = scopeTrigger();
  flush(() => fireEvent.click(trigger));
  const option = screen.getByRole("option", { name });
  flush(() => fireEvent.click(option));
}

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the command palette", () => {
  it("keeps the previous matches on screen while the next search is pending", async () => {
    let finishForecast: (() => void) | undefined;
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValueOnce(match)
      .mockReturnValueOnce(
        new Promise<SearchResults>((resolve) => {
          finishForecast = () =>
            resolve({
              groups: [
                {
                  kind: "message",
                  more: false,
                  results: [{ id: "m2", snippet: "forecast draft" }],
                },
              ],
            });
        }),
      );
    const { field, type, onOpen } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    expect(rowTexts()).toHaveLength(1);
    expect(rowTexts()[0]).toContain("budget report");

    // Typing the next words keeps the old answer visible instead of blinking
    // empty; no loading line replaces it.
    type("forecast");
    expect(rowTexts()).toHaveLength(1);
    expect(rowTexts()[0]).toContain("budget report");
    expect(screen.queryByText("Searching…")).toBeNull();
    // The old row is only a placeholder: Enter waits for the answer to match
    // the words in the field.
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).not.toHaveBeenCalled();
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenCalledTimes(2);
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).not.toHaveBeenCalled();

    finishForecast?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(rowTexts()).toHaveLength(1);
    expect(rowTexts()[0]).toContain("forecast draft");
    expect(rowTexts()[0]).not.toContain("budget report");
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).toHaveBeenCalledWith("message", expect.objectContaining({ id: "m2" }));
  });

  it("reveals older hits even when a legacy widening needed a retry from a folded group", async () => {
    const legacy: SearchResults = {
      groups: [
        { kind: "message", more: true, results: messageMatches(6) },
        { kind: "file", more: false, results: fileMatches(1) },
      ],
    };
    const wider: SearchResults = {
      groups: [
        { kind: "message", more: false, results: messageMatches(7) },
        { kind: "file", more: false, results: fileMatches(1) },
      ],
    };
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValueOnce(legacy)
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(wider);
    const { type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();
    expect(screen.getByRole("option", { name: "More messages" })).toBeTruthy();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Show older results" })));
    await vi.advanceTimersByTimeAsync(0);

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenCalledTimes(3);
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ older: true }));
    expect(rowTexts()).toHaveLength(8);
    expect(rowTexts()[6]).toContain("budget note 7");
  });

  it("keeps the answered time range fixed while older pages and retries continue it", async () => {
    const firstPage: SearchResults = {
      groups: [
        {
          kind: "message",
          more: true,
          results: [{ id: "m3", title: "Budget report", snippet: "budget report" }],
        },
      ],
      next_cursor: { message: { seq: "3", id: "m3" } },
    };
    const secondPage: SearchResults = {
      groups: [
        {
          kind: "message",
          more: true,
          results: [{ id: "m2", title: "Older budget", snippet: "older budget" }],
        },
      ],
    };
    const widerPage: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            { id: "m2", title: "Older budget", snippet: "older budget" },
            { id: "m1", title: "Oldest budget", snippet: "oldest budget" },
          ],
        },
      ],
    };
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValueOnce(firstPage)
      .mockResolvedValueOnce(secondPage)
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(widerPage);
    const { type } = openSearch({ onSearch });
    vi.setSystemTime(new Date("2026-01-01T00:00:00.000Z"));
    revealFilters();
    const range = screen.getByRole("combobox", { name: "Time" }) as HTMLSelectElement;
    expect(range.selectedOptions[0]?.textContent).toBe("Time");
    flush(() => fireEvent.change(range, { target: { value: "day" } }));
    await vi.advanceTimersByTimeAsync(0);

    type("budget");
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenCalledTimes(1);
    const since = onSearch.mock.calls[0]?.[1].since;
    if (typeof since !== "string") throw new Error("the ranged search sent no lower bound");

    // A cursor page asked for after the clock moved keeps the answered window.
    vi.setSystemTime(new Date("2026-01-03T00:00:00.000Z"));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Load more" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenCalledTimes(2);
    expect(onSearch.mock.calls[1]?.[1]).toMatchObject({
      since,
      before: { message: { seq: "3", id: "m3" } },
    });

    // The legacy widening and its retry continue the same answered window.
    vi.setSystemTime(new Date("2026-01-05T00:00:00.000Z"));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Show older results" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenCalledTimes(3);
    expect(onSearch.mock.calls[2]?.[1]).toMatchObject({ since, older: true });

    vi.setSystemTime(new Date("2026-01-07T00:00:00.000Z"));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenCalledTimes(4);
    expect(onSearch.mock.calls[3]?.[1]).toMatchObject({ since, older: true });
    expect(rowTexts()).toHaveLength(2);
  });

  it("computes a fresh time range lower bound for a new query", async () => {
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(match);
    const { type } = openSearch({ onSearch });
    vi.setSystemTime(new Date("2026-01-01T00:00:00.000Z"));
    revealFilters();
    const range = screen.getByRole("combobox", { name: "Time" }) as HTMLSelectElement;
    flush(() => fireEvent.change(range, { target: { value: "day" } }));
    await vi.advanceTimersByTimeAsync(0);

    type("budget");
    await vi.runAllTimersAsync();
    const firstSince = onSearch.mock.calls[0]?.[1].since;
    if (typeof firstSince !== "string") throw new Error("the ranged search sent no lower bound");

    vi.setSystemTime(new Date("2026-01-02T00:00:00.000Z"));
    type("forecast");
    await vi.runAllTimersAsync();
    const secondSince = onSearch.mock.calls[1]?.[1].since;
    if (typeof secondSince !== "string") throw new Error("the fresh search sent no lower bound");
    expect(secondSince).not.toBe(firstSince);
    expect(Date.parse(secondSince) - Date.parse(firstSince)).toBe(24 * 60 * 60 * 1000);
  });

  it("ignores a late answer that belongs to an earlier query", async () => {
    let finishForecast: (() => void) | undefined;
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValueOnce(match)
      .mockReturnValueOnce(
        new Promise<SearchResults>((resolve) => {
          finishForecast = () =>
            resolve({
              groups: [
                {
                  kind: "message",
                  more: false,
                  results: [{ id: "m2", snippet: "forecast draft" }],
                },
              ],
            });
        }),
      )
      .mockReturnValue(new Promise<SearchResults>(() => undefined));
    const { type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    type("forecast");
    await vi.runAllTimersAsync();
    type("another");
    await vi.runAllTimersAsync();
    finishForecast?.();
    await vi.advanceTimersByTimeAsync(0);
    // The answer the newer query superseded never paints.
    expect(rowTexts()[0]).toContain("budget report");
    expect(rowTexts()[0]).not.toContain("forecast draft");
  });

  it("restores the blank surface immediately on clear", async () => {
    const { type, onSearch } = openSearch();
    // The blank surface lists nothing: not what a search covers.
    expect(document.querySelector(".search__body")?.textContent).toBe("");
    type("budget");
    await vi.runAllTimersAsync();
    expect(rowTexts()).toHaveLength(1);

    type("  ");
    expect(document.querySelector(".search__list")).toBeNull();
    expect(rowTexts()).toHaveLength(0);
    expect(document.querySelector(".search__body")?.textContent).toBe("");
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenCalledTimes(1);
  });

  it("clears the query with the first Escape and closes only on the second", async () => {
    // The shell installs one document listener; this harness keeps the same
    // dispatch path the dialog's Escape layer is closed through.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (closeShortcutLayer()) event.preventDefault();
    };
    document.addEventListener("keydown", onKeyDown);
    try {
      const { field, type, onClose } = openSearch();
      type("budget");
      await vi.runAllTimersAsync();
      expect(field.value).toBe("budget");

      flush(() => fireEvent.keyDown(field, { key: "Escape" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(field.value).toBe("");
      expect(onClose).not.toHaveBeenCalled();
      expect(document.querySelector(".search")).not.toBeNull();

      flush(() => fireEvent.keyDown(field, { key: "Escape" }));
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      document.removeEventListener("keydown", onKeyDown);
    }
  });

  it("moves a virtual highlight with the arrows while focus stays in the field", async () => {
    const onSearch = vi.fn(async () => twoKinds);
    const { field, type, onOpen } = openSearch({ onSearch });
    field.focus();
    type("budget");
    await vi.runAllTimersAsync();

    const rows = () => [...document.querySelectorAll<HTMLButtonElement>(".search__row")];
    const selected = () => rows().findIndex((row) => row.getAttribute("aria-selected") === "true");
    expect(rows()).toHaveLength(2);
    expect(selected()).toBe(0);
    expect(field.getAttribute("role")).toBe("combobox");
    expect(field.getAttribute("aria-expanded")).toBe("true");
    expect(field.getAttribute("aria-controls")).toBe(document.querySelector(".search__list")?.id);
    expect(field.getAttribute("aria-activedescendant")).toBe(rows()[0]?.id);
    expect(rows()[0]?.getAttribute("role")).toBe("option");
    expect(rows()[0]?.getAttribute("tabindex")).toBe("-1");
    expect(document.activeElement).toBe(field);

    flush(() => fireEvent.keyDown(field, { key: "ArrowDown" }));
    expect(selected()).toBe(1);
    expect(field.getAttribute("aria-activedescendant")).toBe(rows()[1]?.id);
    expect(document.activeElement).toBe(field);

    flush(() => fireEvent.keyDown(field, { key: "ArrowDown" }));
    expect(selected()).toBe(0);
    flush(() => fireEvent.keyDown(field, { key: "ArrowUp" }));
    expect(selected()).toBe(1);
    expect(document.activeElement).toBe(field);

    flush(() => fireEvent.keyDown(field, { key: "Home" }));
    expect(selected()).toBe(0);
    expect(field.getAttribute("aria-activedescendant")).toBe(rows()[0]?.id);
    flush(() => fireEvent.keyDown(field, { key: "End" }));
    expect(selected()).toBe(1);
    expect(field.getAttribute("aria-activedescendant")).toBe(rows()[1]?.id);
    expect(document.activeElement).toBe(field);

    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).toHaveBeenCalledWith(
      "file",
      expect.objectContaining({ id: "f1", title: "budget.xlsx" }),
    );
  });

  it("keeps every group and its order, with files first only when With a File is on", async () => {
    const answer: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "m2",
              place: "h1",
              message: "m2",
              snippet: "the budget is approved",
              at: "2026-11-22T09:00:00.000Z",
            },
            {
              id: "m1",
              place: "h1",
              message: "m1",
              snippet: "older budget",
              at: "2026-11-21T09:00:00.000Z",
            },
          ],
        },
        {
          kind: "file",
          more: false,
          results: [
            {
              id: "f1",
              place: "h1",
              message: "m2",
              title: "budget.xlsx",
              snippet: "the sheet is attached",
              at: "2026-11-22T09:00:00.000Z",
            },
          ],
        },
        {
          kind: "bot",
          more: false,
          results: [{ id: "b3", title: "Sage", at: "2026-11-01T09:00:00.000Z" }],
        },
      ],
    };
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(answer);
    const onOpen = vi.fn(() => true);
    const { field, type } = openSearch({ onSearch, onOpen });
    type("budget");
    await vi.runAllTimersAsync();
    const headings = () =>
      [...document.querySelectorAll(".search__heading")].map((heading) => heading.textContent);
    expect(headings()).toEqual(["Messages", "Files", "Bots"]);
    expect(rowTexts()).toHaveLength(4);
    const listed = resultOptions();
    const second = listed[1];
    if (!second) throw new Error("no second result row");
    // A pointer resting where the second row appears does not take the
    // highlight when the answer lands: Enter still opens the newest Message.
    flush(() => fireEvent.mouseEnter(second));
    expect(listed[0]?.getAttribute("aria-selected")).toBe("true");
    // The same attachment is in both groups; with nothing moved, Enter opens
    // the newest Message.
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).toHaveBeenCalledWith("message", expect.objectContaining({ id: "m2" }));
    // Moving the pointer does choose a row.
    flush(() => fireEvent.mouseMove(second));
    expect(listed[1]?.getAttribute("aria-selected")).toBe("true");

    // With a File brings Files to the front without merging the groups.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "With a File" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ file: true }));
    expect(headings()).toEqual(["Files", "Messages", "Bots"]);
    expect(rowTexts()).toHaveLength(4);
    expect(rowTexts()[0]).toContain("budget.xlsx");
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).toHaveBeenLastCalledWith("file", expect.objectContaining({ id: "f1" }));

    flush(() => fireEvent.click(screen.getByRole("button", { name: "With a File" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(headings()).toEqual(["Messages", "Files", "Bots"]);
  });

  it("shows shared attribution once and keeps each option's own time and source accessible", async () => {
    vi.setSystemTime(new Date("2026-11-20T10:00:00.000Z"));
    const at = ["2026-11-20T09:50:00.000Z", "2026-11-20T09:50:30.000Z"];
    const olderAt = "2026-11-19T09:50:00.000Z";
    const previousHour = "2026-11-19T08:50:00.000Z";
    const answer: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: messageMatches(2).map((result, index) => ({
            ...result,
            author: self,
            at: at[index],
          })),
        },
        {
          kind: "file",
          more: false,
          results: fileMatches(2).map((result, index) => ({
            ...result,
            author: self,
            at: index === 0 ? previousHour : olderAt,
          })),
        },
      ],
    };
    const { type } = openSearch({ onSearch: vi.fn(async () => answer), bots: [scout] });
    type("budget");
    await vi.runAllTimersAsync();
    const [messages, files] = searchGroups();
    if (!messages || !files) throw new Error("no search groups");
    const rowsOf = (group: HTMLElement) => [...group.querySelectorAll<HTMLElement>(".search__row")];

    // Shared source, author, and displayed time; each row keeps its exact
    // instant in the time screen readers announce.
    expect(messages.querySelector(".search__group-context")?.textContent).toBe("Scout · You");
    expect(messages.querySelector(".search__group-time")?.textContent).toBeTruthy();
    const messageRows = rowsOf(messages);
    expect(messageRows.map((row) => row.querySelector(".search__row-meta"))).toEqual([null, null]);
    const exact = messageRows.map((row) => row.querySelector(".search__row-attribution time"));
    expect(exact.map((time) => time?.getAttribute("datetime"))).toEqual(at);
    expect(exact.every((time) => Boolean(time?.textContent))).toBe(true);

    // Two different hours can share a date label, not an instant.
    expect(files.querySelector(".search__group-context")?.textContent).toBe("Scout · You");
    expect(files.querySelector(".search__group-time")).toBeNull();
    const fileRows = rowsOf(files);
    const fileTimes = fileRows.map((row) => row.querySelector(".search__row-time"));
    expect(fileTimes.map((time) => time?.getAttribute("datetime"))).toEqual([
      previousHour,
      olderAt,
    ]);
    expect(fileTimes.every((time) => Boolean(time?.textContent))).toBe(true);
    expect(fileRows.every((row) => row.querySelector(".search__row-source") === null)).toBe(true);
    const attributions = [...document.querySelectorAll(".search__row-attribution")];
    expect(attributions).toHaveLength(4);
    expect(attributions.every((span) => span.textContent?.includes("Scout · You"))).toBe(true);
  });

  it("keeps per-row attribution for same-named identities and Group conversations", async () => {
    vi.setSystemTime(new Date("2026-11-20T10:00:00.000Z"));
    const answer: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: messageMatches(2).map((result, index) => ({
            ...result,
            place: index === 0 ? "h1" : "h2",
            author: self,
          })),
        },
        {
          kind: "file",
          more: false,
          results: fileMatches(2).map((result, index) => ({
            ...result,
            place: "h1",
            author: { kind: "bot" as const, id: index === 0 ? "b1" : "b2" },
          })),
        },
        {
          kind: "page",
          more: false,
          results: messageMatches(2).map((result) => ({ ...result, place: "g1", author: self })),
        },
      ],
    };
    const { type } = openSearch({
      onSearch: vi.fn(async () => answer),
      bots: [scout, { id: "b2", name: "Scout", chat: "h2" } as unknown as Bot],
      groups: [{ id: "g1", name: "Launch" } as unknown as Group],
    });
    type("budget");
    await vi.runAllTimersAsync();
    const groups = searchGroups();
    for (const group of groups) {
      expect(group.querySelector(".search__group-context")).toBeNull();
      expect(group.querySelector(".search__group-time")).toBeNull();
    }
    // Different Chat ids under one display name, different Bot ids under one
    // display name, and a shared Group each keep their row attribution.
    expect(groups.map(rowSources)).toEqual([
      ["Scout · You", "Scout · You"],
      ["Scout", "Scout · Scout"],
      ["Launch · You", "Launch · You"],
    ]);
  });

  it("takes shared attribution off the group head when an older page mixes it", async () => {
    vi.setSystemTime(new Date("2026-11-20T10:00:00.000Z"));
    const all = messageMatches(3).map((result, index) => ({
      ...result,
      author: index === 2 ? { kind: "user" as const, id: "u2" } : self,
    }));
    const recent: SearchResults = {
      groups: [{ kind: "message", more: true, results: all.slice(0, 2) }],
      next_cursor: { message: { seq: "1", id: "m1" } },
    };
    const older: SearchResults = {
      groups: [{ kind: "message", more: false, results: all.slice(2) }],
    };
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValueOnce(recent)
      .mockResolvedValueOnce(older);
    const { type } = openSearch({ onSearch, bots: [scout], users: [grace] });
    type("budget");
    await vi.runAllTimersAsync();
    const group = () => {
      const found = document.querySelector<HTMLElement>(".search__group");
      if (!found) throw new Error("no search group");
      return found;
    };
    expect(group().querySelector(".search__group-context")?.textContent).toBe("Scout · You");
    expect(group().querySelectorAll(".search__row-meta")).toHaveLength(0);

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Load more" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(group().querySelector(".search__group-context")).toBeNull();
    expect(rowSources(group())).toEqual(["Scout · You", "Scout · You", "Scout · Grace"]);
  });

  it("folds a long group with another group below it, expands from the tail, and keeps it open across pagination", async () => {
    const first: SearchResults = {
      groups: [
        { kind: "message", more: true, results: messageMatches(8) },
        { kind: "file", more: false, results: fileMatches(1) },
      ],
      next_cursor: { message: { seq: "1", id: "m8" } },
    };
    const older: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "old",
              place: "h1",
              message: "old",
              snippet: "an older budget note",
              at: "2026-11-10T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValueOnce(first)
      .mockResolvedValueOnce(older);
    const { field, type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    expect(rowTexts()).toHaveLength(5);
    const more = screen.getByRole("option", { name: "More messages" });
    expect(more.textContent).toContain("More messages");
    const rows = () => resultOptions();
    for (let press = 0; press < 3; press += 1) {
      flush(() => fireEvent.keyDown(field, { key: "ArrowDown" }));
    }
    expect(field.getAttribute("aria-activedescendant")).toBe(more.id);
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("option", { name: "More messages" })).toBeNull();
    expect(rows()).toHaveLength(9);
    // The first newly shown Message takes the highlight the tail held.
    expect(rows()[3]?.getAttribute("aria-selected")).toBe("true");
    expect(field.getAttribute("aria-activedescendant")).toBe(rows()[3]?.id);

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Load more" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenCalledTimes(2);
    expect(rows()).toHaveLength(10);
    expect(screen.queryByRole("option", { name: "More messages" })).toBeNull();
  });

  it("folds only the group with a group after it, and names the Files fold when files come first", async () => {
    const answer: SearchResults = {
      groups: [
        { kind: "message", more: false, results: messageMatches(8) },
        { kind: "file", more: false, results: fileMatches(8) },
      ],
    };
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(answer);
    const { type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    expect(rowTexts()).toHaveLength(3 + 1 + 8);
    expect(screen.getByRole("option", { name: "More messages" })).toBeTruthy();
    expect(screen.queryByRole("option", { name: "More files" })).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "With a File" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(
      [...document.querySelectorAll(".search__heading")].map((heading) => heading.textContent),
    ).toEqual(["Files", "Messages"]);
    expect(screen.getByRole("option", { name: "More files" })).toBeTruthy();
    expect(screen.queryByRole("option", { name: "More messages" })).toBeNull();
    expect(rowTexts()).toHaveLength(3 + 1 + 8);
  });

  it("leaves arrow keys to the input method, text selection, and filters", async () => {
    const onSearch = vi.fn(async () => twoKinds);
    const { field, type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    const first = document.querySelector(".search__row")?.id;
    expect(fireEvent.keyDown(field, { key: "ArrowDown", isComposing: true })).toBe(true);
    expect(fireEvent.keyDown(field, { key: "ArrowUp", shiftKey: true })).toBe(true);
    expect(field.getAttribute("aria-activedescendant")).toBe(first);

    const range = screen.getByRole("combobox", { name: "Time" }) as HTMLSelectElement;
    range.focus();
    expect(fireEvent.keyDown(range, { key: "ArrowDown" })).toBe(true);
    expect(document.activeElement).toBe(range);
  });

  it("marks the typed words in the Message excerpt and the File name", async () => {
    const onSearch = vi.fn(async () => twoKinds);
    const { type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    const [messageRow, fileRow] = resultOptions();
    if (!messageRow || !fileRow) throw new Error("no Message and File rows");
    const marksOf = (row: HTMLElement) => ({
      marks: [...row.querySelectorAll("mark.search__mark")].map((mark) => mark.textContent),
      text: row.textContent ?? "",
    });
    const message = marksOf(messageRow);
    expect(message.marks).toEqual(["budget"]);
    expect(message.text).toContain("the budget is approved");
    expect(message.text.match(/budget/gi) ?? []).toHaveLength(1);
    // A File row shows its name alone, not the carrier Message's text.
    const file = marksOf(fileRow);
    expect(file.marks).toEqual(["budget"]);
    expect(file.text).toContain("budget.xlsx");
    expect(file.text).not.toContain("the sheet is attached");
  });

  it("keeps the narrowing row out of the way until the icon or the words ask for it", () => {
    const { field, type } = openSearch();
    expect(screen.queryByRole("group", { name: "Narrow the search" })).toBeNull();
    const toggle = screen.getByRole("button", { name: "Narrow the search" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-controls")).toBeNull();

    flush(() => fireEvent.click(toggle));
    const filters = screen.getByRole("group", { name: "Narrow the search" });
    expect(toggle.getAttribute("aria-controls")).toBe(filters.id);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(toggle));
    expect(screen.queryByRole("group", { name: "Narrow the search" })).toBeNull();
    expect(toggle.getAttribute("aria-expanded")).toBe("false");

    // Words bring the row out and the icon steps aside.
    type("budget");
    expect(screen.getByRole("group", { name: "Narrow the search" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Narrow the search" })).toBeNull();
    // Words made only of spaces are still blank: neither the row nor the icon
    // stays in the way.
    type("  ");
    expect(screen.queryByRole("group", { name: "Narrow the search" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Narrow the search" })).toBeNull();
    flush(() => fireEvent.input(field, { target: { value: "" } }));
    expect(screen.getByRole("button", { name: "Narrow the search" })).toBeTruthy();
  });

  it("searches the scope names and chooses one without losing the words", async () => {
    const bots = [
      { id: "b1", name: "Scout" } as unknown as Bot,
      { id: "b2", name: "Quill" } as unknown as Bot,
    ];
    const groups = [{ id: "g1", name: "Launch" } as unknown as Group];
    const boards = [{ board: "bd1", name: "Roadmap" } as unknown as BoardView];
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(match);
    const { field, type } = openSearch({ onSearch, bots, groups, boards });
    revealFilters();
    const scope = scopeTrigger();
    expect(scope.getAttribute("aria-label")).toBe("Scope: All scopes");
    expect(scope.textContent).toContain("Scope");
    expect(scope.getAttribute("aria-haspopup")).toBe("dialog");
    expect(scope.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(scope));
    expect(scope.getAttribute("aria-expanded")).toBe("true");
    expect(scope.getAttribute("aria-controls")).toBe("search-scope-menu");
    const menu = screen.getByRole("dialog", { name: "Scope" });
    expect(menu.getAttribute("role")).toBe("dialog");
    expect(
      within(menu)
        .getAllByRole("group")
        .map((group) => group.getAttribute("aria-label")),
    ).toEqual(["Bots", "Groups", "Boards"]);
    const find = within(menu).getByRole("combobox", {
      name: "Find a Bot, Group, or Board",
    });
    await Promise.resolve();
    flush();
    expect(document.activeElement).toBe(find);
    expect(find.getAttribute("role")).toBe("combobox");
    expect(within(menu).getByRole("option", { name: "All scopes" })).toBeTruthy();

    flush(() => fireEvent.input(find, { target: { value: "lau" } }));
    const shown = within(menu).getAllByRole("option");
    expect(shown.map((option) => option.textContent?.trim())).toEqual(["Launch"]);
    flush(() => fireEvent.keyDown(find, { key: "Enter" }));
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("dialog", { name: "Scope" })).toBeNull();
    expect(scope.textContent).toContain("Launch");
    expect(scope.getAttribute("aria-label")).toBe("Scope: Launch");
    expect(scope.classList.contains("is-active")).toBe(true);
    expect(document.activeElement).toBe(scope);
    expect(onSearch).not.toHaveBeenCalled();

    type("budget");
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ group: "g1" }));

    // Escape closes the scope picker alone; the words and the dialog stay.
    flush(() => fireEvent.click(scope));
    await Promise.resolve();
    flush();
    const again = within(screen.getByRole("dialog", { name: "Scope" })).getByRole("combobox", {
      name: "Find a Bot, Group, or Board",
    });
    flush(() => fireEvent.keyDown(again, { key: "Escape" }));
    expect(screen.queryByRole("dialog", { name: "Scope" })).toBeNull();
    expect(document.querySelector(".search")).not.toBeNull();
    expect(field.value).toBe("budget");

    // Tab leaves the portaled list for the next filter, not the page behind it.
    flush(() => fireEvent.click(scope));
    const picker = screen.getByRole("dialog", { name: "Scope" });
    flush(() => fireEvent.keyDown(within(picker).getByRole("combobox"), { key: "Tab" }));
    expect(screen.queryByRole("dialog", { name: "Scope" })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "With a File" }));

    // All scopes removes the narrowing and asks again with the same words.
    pickScope("All scopes");
    await vi.advanceTimersByTimeAsync(0);
    expect(scope.textContent).toContain("Scope");
    expect(scope.getAttribute("aria-label")).toBe("Scope: All scopes");
    expect(scope.classList.contains("is-active")).toBe(false);
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ group: null }));
  });

  it("opens the scope picker without focusing its field on a touch screen", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(pointer: coarse)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => true,
    }));
    openSearch({ bots: [{ id: "b1", name: "Scout" } as unknown as Bot] });
    revealFilters();
    const scope = scopeTrigger();
    scope.focus();
    flush(() => fireEvent.click(scope));
    await Promise.resolve();
    flush();
    const menu = screen.getByRole("dialog", { name: "Scope" });
    expect(
      within(menu).getByRole("combobox", { name: "Find a Bot, Group, or Board" }),
    ).toBeTruthy();
    expect(document.activeElement).toBe(scope);
  });

  it("toggles files and the time range, and clears the conditions while keeping the words", async () => {
    const bots = [{ id: "b1", name: "Scout" } as unknown as Bot];
    const groups = [{ id: "g1", name: "Launch" } as unknown as Group];
    const boards = [{ board: "bd1", name: "Roadmap" } as unknown as BoardView];
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(match);
    const { field, type } = openSearch({ onSearch, bots, groups, boards });
    type("budget");
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenLastCalledWith("budget", {
      bot: null,
      group: null,
      board: null,
      file: false,
      since: null,
    });
    const scope = scopeTrigger();
    const range = screen.getByRole("combobox", { name: "Time" }) as HTMLSelectElement;
    expect(scope.id).toBe("search-scope");
    expect(range.id).toBe("search-range");
    expect(range.classList.contains("select")).toBe(true);
    expect(range.getAttribute("aria-label")).toBe("Time");
    expect(range.selectedOptions[0]?.textContent).toBe("Time");

    const file = screen.getByRole("button", { name: "With a File" });
    expect(file.getAttribute("aria-pressed")).toBe("false");
    flush(() => fireEvent.click(file));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ file: true }));
    expect(file.getAttribute("aria-pressed")).toBe("true");

    flush(() => fireEvent.change(range, { target: { value: "day" } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(range.classList.contains("is-active")).toBe(true);
    expect(onSearch).toHaveBeenLastCalledWith(
      "budget",
      expect.objectContaining({
        file: true,
        since: expect.any(String),
      }),
    );

    const clear = screen.getByRole("button", { name: "Clear filters" });
    flush(() => fireEvent.click(clear));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenLastCalledWith("budget", {
      bot: null,
      group: null,
      board: null,
      file: false,
      since: null,
    });
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
    expect(scope.textContent).toContain("Scope");
    expect(scope.classList.contains("is-active")).toBe(false);
    expect(range.classList.contains("is-active")).toBe(false);
    expect(range.selectedOptions[0]?.textContent).toBe("Time");
    expect(document.activeElement).toBe(field);
  });

  it("offers only recent visits before any words, and opens one from the keyboard or a press", () => {
    const recent: RecentSearchVisit[] = [
      {
        kind: "message",
        result: { id: "m9", place: "h1", message: "m9", snippet: "the last note" },
      },
      { kind: "bot", result: { id: "b1", title: "Scout" } },
    ];
    const bots = [
      { id: "b1", name: "Scout" },
      { id: "b2", name: "Quill" },
    ] as unknown as Bot[];
    const groups = [{ id: "g1", name: "Launch" }] as unknown as Group[];
    const { field, onOpen, onClose } = openSearch({ recent, bots, groups });

    const section = screen.getByRole("listbox", { name: "Recent visits" });
    expect(section.getAttribute("role")).toBe("listbox");
    expect(section.textContent).toContain("Recent visits");
    // The old conversation shortcuts are gone: with no words, the surface
    // offers only what the reader opened.
    expect(screen.queryByText("Search in a conversation")).toBeNull();
    const rows = within(section).getAllByRole("option");
    expect(rows).toHaveLength(2);
    expect(rows[0]?.getAttribute("role")).toBe("option");
    expect(rows[0]?.getAttribute("aria-selected")).toBe("true");
    expect(rows[0]?.textContent).toContain("the last note");

    flush(() => fireEvent.keyDown(field, { key: "ArrowDown" }));
    expect(rows[1]?.getAttribute("aria-selected")).toBe("true");
    expect(field.getAttribute("aria-activedescendant")).toBe(rows[1]?.id);
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).toHaveBeenCalledWith("bot", expect.objectContaining({ id: "b1" }));
    expect(onClose).toHaveBeenCalledTimes(1);

    const first = rows[0];
    if (!first) throw new Error("no first recent visit");
    flush(() => fireEvent.click(first));
    expect(onOpen).toHaveBeenLastCalledWith(
      "message",
      expect.objectContaining({ id: "m9", snippet: "the last note" }),
    );
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("hands the one reset that moves on from no matches", async () => {
    const bots = [{ id: "b1", name: "Scout" } as unknown as Bot];
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue({ groups: [] });
    const { field, type } = openSearch({ onSearch, bots });
    const body = () => {
      const found = document.querySelector<HTMLElement>(".search__body");
      if (!found) throw new Error("no search body");
      return found;
    };

    // Words alone: the reset clears the words.
    type("zzz");
    await vi.runAllTimersAsync();
    expect(body().textContent).toContain("No matches for “zzz”.");
    expect(body().textContent).toContain("Try different words.");
    expect(within(body()).queryByRole("button", { name: "Clear filters" })).toBeNull();
    flush(() => fireEvent.click(within(body()).getByRole("button", { name: "Clear search" })));
    expect(field.value).toBe("");
    expect(body().textContent).not.toContain("No matches");
    expect(document.activeElement).toBe(field);

    // Words under a narrowing: the reset clears the filters and keeps the
    // words.
    revealFilters();
    pickScope("Scout");
    const scope = scopeTrigger();
    expect(scope.classList.contains("is-active")).toBe(true);
    type("zzz");
    await vi.runAllTimersAsync();
    expect(body().textContent).toContain("No matches for “zzz”.");
    expect(body().textContent).toContain("Try widening the search.");
    flush(() => fireEvent.click(within(body()).getByRole("button", { name: "Clear filters" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(field.value).toBe("zzz");
    expect(scope.textContent).toContain("Scope");
    expect(scope.classList.contains("is-active")).toBe(false);
    expect(onSearch).toHaveBeenLastCalledWith("zzz", expect.objectContaining({ bot: null }));
    expect(document.activeElement).toBe(field);
  });

  it("closes from Cancel, the surface's one close control, and returns the focus", () => {
    const opener = document.createElement("button");
    opener.type = "button";
    document.body.append(opener);
    const [open, setOpen] = createSignal(true);
    const onClose = vi.fn(() => setOpen(false));
    opener.focus();
    render(() => (
      <Show when={open()}>
        <SearchDialog
          account={account}
          bots={[]}
          groups={[]}
          boards={[]}
          users={[]}
          onSearch={vi.fn(async () => match)}
          onOpen={() => true}
          onClose={onClose}
        />
      </Show>
    ));
    // No cross in the corner: Cancel beside the field is the way out.
    expect(document.querySelector(".search .dialog__close")).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Cancel" })));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(document.querySelector(".search")).toBeNull();
    expect(document.activeElement).toBe(opener);
    opener.remove();
  });

  it("shows keyboard hints only while there is a row to act on", async () => {
    const { type } = openSearch();
    expect(document.querySelector(".search__foot")).toBeNull();
    type("budget");
    await vi.runAllTimersAsync();
    const foot = document.querySelector(".search__foot");
    const keys = [...(foot?.querySelectorAll("kbd") ?? [])].map((kbd) => kbd.textContent);
    expect(keys).toEqual(["↑", "↓", "↵", "Esc"]);
    const labels = [...(foot?.querySelectorAll("kbd") ?? [])].map((kbd) =>
      kbd.getAttribute("aria-label"),
    );
    expect(labels).toEqual(["Up arrow", "Down arrow", "Enter", "Escape"]);
    expect(foot?.textContent).toContain("Navigate");
    expect(foot?.textContent).toContain("Open");
    expect(foot?.textContent).toContain("Clear or close");
  });

  it("labels a Board match as a Board instead of a Group and opens it", async () => {
    const onOpen = vi.fn(() => true);
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue({
        groups: [{ kind: "board", more: false, results: [{ id: "b1", title: "Launch board" }] }],
      });
    const { type } = openSearch({ onSearch, onOpen });
    type("launch");
    await vi.runAllTimersAsync();
    const results = screen.getByRole("dialog").querySelector(".search__body");
    expect(results?.textContent).toContain("Boards");
    expect(results?.textContent).not.toContain("Groups");
    const row = [...document.querySelectorAll<HTMLButtonElement>(".search__row")].find((known) =>
      known.textContent?.includes("Launch board"),
    );
    if (!row) throw new Error("no board row");
    flush(() => fireEvent.click(row));
    expect(onOpen).toHaveBeenCalledWith("board", expect.objectContaining({ id: "b1" }));
  });

  it("shows loading only without a previous answer and recovers from a failed search", async () => {
    let release: (() => void) | undefined;
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockReturnValueOnce(
        new Promise<SearchResults>((resolve) => {
          release = () => resolve({ groups: [] });
        }),
      );
    const { type } = openSearch({ onSearch });
    type("zzz");
    await vi.advanceTimersByTimeAsync(150);
    expect(document.querySelector(".search__body")?.textContent).toContain("Searching…");
    const loading = document.querySelector(".search__body .loading-state");
    expect(loading?.getAttribute("role")).toBe("status");
    expect(loading?.textContent).toContain("Searching…");
    release?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(document.querySelector(".search__body")?.textContent).toContain("No matches for “zzz”.");

    onSearch.mockRejectedValueOnce(new Error("the Space said no"));
    type("budget");
    await vi.runAllTimersAsync();
    expect(document.querySelector(".search__body [role='alert']")).toBeTruthy();

    onSearch.mockResolvedValueOnce(match);
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(rowTexts()).toHaveLength(1);
  });

  it("waits for composition to finish and searches only the committed text", async () => {
    const { field, type, onSearch } = openSearch();
    type("2026");
    fireEvent.compositionStart(field);
    type("2026 yusuan");
    await vi.runAllTimersAsync();
    expect(onSearch).not.toHaveBeenCalled();

    flush(() => fireEvent.compositionEnd(field, { target: { value: "2026 预算" } }));
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenCalledExactlyOnceWith("2026 预算", expect.anything());
  });

  it("marks only search rows that open an archived Thread", async () => {
    const answer: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            { id: "m1", snippet: "archived budget note", archived: true },
            { id: "m2", snippet: "active budget note" },
          ],
        },
        {
          kind: "file",
          more: false,
          results: [
            { id: "f1", title: "archived-budget.xlsx", archived: true },
            { id: "f2", title: "active-budget.xlsx" },
          ],
        },
      ],
    };
    const onOpen = vi.fn(() => true);
    const { type } = openSearch({ onSearch: vi.fn(async () => answer), onOpen });
    type("budget");
    await vi.runAllTimersAsync();
    const rows = resultOptions();
    expect(rows).toHaveLength(4);
    expect(within(rows[0]!).getByText("Archived")).toBeTruthy();
    expect(within(rows[1]!).queryByText("Archived")).toBeNull();
    expect(within(rows[2]!).getByText("Archived")).toBeTruthy();
    expect(within(rows[3]!).queryByText("Archived")).toBeNull();
    expect(rows[0]?.textContent).toContain("archived budget note");
    expect(rows[0]?.textContent).toContain("Archived");
    flush(() => fireEvent.click(rows[0]!));
    expect(onOpen).toHaveBeenCalledWith("message", expect.objectContaining({ id: "m1" }));
  });
});
