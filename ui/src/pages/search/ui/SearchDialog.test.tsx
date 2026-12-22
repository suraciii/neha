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
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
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
      results: [{ id: "m1", title: "Budget report", snippet: "the budget is approved" }],
    },
    {
      kind: "file",
      more: false,
      results: [{ id: "f1", title: "budget.xlsx", snippet: "the sheet is attached" }],
    },
  ],
};

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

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
      users={[]}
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

function rowTexts(): string[] {
  return [...document.querySelectorAll<HTMLElement>(".search__row")].map(
    (row) => row.textContent ?? "",
  );
}

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.useRealTimers();
  vi.restoreAllMocks();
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
    const { type } = openSearch({ onSearch });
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
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenCalledTimes(2);

    finishForecast?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(rowTexts()).toHaveLength(1);
    expect(rowTexts()[0]).toContain("forecast draft");
    expect(rowTexts()[0]).not.toContain("budget report");
  });

  it("keeps the legacy older-results control when an older Space names no cursor", async () => {
    const legacy: SearchResults = {
      groups: [
        {
          kind: "message",
          more: true,
          results: [{ id: "m1", title: "Budget report", snippet: "budget report" }],
        },
      ],
    };
    const wider: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            { id: "m1", title: "Budget report", snippet: "budget report" },
            { id: "m2", title: "Older budget", snippet: "older budget" },
          ],
        },
      ],
    };
    const onSearch = vi.fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>(
      async (_query, filters) => (filters.older ? wider : legacy),
    );
    const { type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Show older results" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ older: true }));
    expect(rowTexts()).toHaveLength(2);
    expect(screen.queryByRole("button", { name: "Show older results" })).toBeNull();
  });

  it("retries the legacy older-results widening after a failure", async () => {
    const legacy: SearchResults = {
      groups: [
        {
          kind: "message",
          more: true,
          results: [{ id: "m1", title: "Budget report", snippet: "budget report" }],
        },
      ],
    };
    const wider: SearchResults = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            { id: "m1", title: "Budget report", snippet: "budget report" },
            { id: "m2", title: "Older budget", snippet: "older budget" },
          ],
        },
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
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Show older results" })));
    await vi.advanceTimersByTimeAsync(0);

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenCalledTimes(3);
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ older: true }));
    expect(rowTexts()).toHaveLength(2);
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
    const range = document.querySelector<HTMLSelectElement>("#search-range");
    if (!range) throw new Error("no time range chip");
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
    const range = document.querySelector<HTMLSelectElement>("#search-range");
    if (!range) throw new Error("no time range chip");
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

  it("opens the first match on Enter before any arrow is pressed", async () => {
    const onOpen = vi.fn(() => true);
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(twoKinds);
    const { field, type } = openSearch({ onSearch, onOpen });
    type("budget");
    await vi.runAllTimersAsync();
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(onOpen).toHaveBeenCalledWith(
      "message",
      expect.objectContaining({ id: "m1", title: "Budget report" }),
    );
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

    const filter = document.querySelector<HTMLSelectElement>(".search__select");
    if (!filter) throw new Error("no filter select");
    filter.focus();
    expect(fireEvent.keyDown(filter, { key: "ArrowDown" })).toBe(true);
    expect(document.activeElement).toBe(filter);
  });

  it("marks the typed words in titles and snippets without changing the row text", async () => {
    const onSearch = vi.fn(async () => twoKinds);
    const { type } = openSearch({ onSearch });
    type("budget");
    await vi.runAllTimersAsync();
    const first = document.querySelector<HTMLElement>(".search__row");
    if (!first) throw new Error("no result row");
    const marks = [...first.querySelectorAll("mark.search__mark")].map((mark) => mark.textContent);
    expect(marks).toEqual(["Budget", "budget"]);
    expect(first.textContent).toContain("the budget is approved");
    expect(first.textContent?.match(/budget/gi) ?? []).toHaveLength(2);
  });

  it("shows each narrowing as a chip that says its value, merges the kinds into one Scope, and clears in one press", async () => {
    const bots = [{ id: "b1", name: "Scout" } as unknown as Bot];
    const groups = [{ id: "g1", name: "Launch" } as unknown as Group];
    const boards = [{ board: "bd1", name: "Roadmap" } as unknown as BoardView];
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(match);
    const { field, type } = openSearch({ onSearch, bots, groups, boards });
    type("budget");
    await vi.runAllTimersAsync();
    // Scope is the first chip, Time the second; Bot/Group/Board no longer
    // occupy three separate mutually-exclusive controls.
    const selects = [...document.querySelectorAll<HTMLSelectElement>(".search__select")];
    expect(selects).toHaveLength(2);
    // Both chips are the shared Field Select under the chip surface.
    expect(selects.every((select) => select.classList.contains("select"))).toBe(true);
    const [scope, range] = selects;
    if (!scope || !range) throw new Error("no filter selects");
    const values = [...scope.options].map((option) => option.value);
    expect(values).toEqual(["all", "bot:b1", "group:g1", "board:bd1"]);
    // A chip says the value alone; the kind is the heading above it in the
    // select's own list, and each chip keeps its accessible name.
    expect(scope.textContent).toContain("Launch");
    expect(scope.textContent).not.toContain("Group:");
    expect([...scope.querySelectorAll("optgroup")].map((group) => group.label)).toEqual([
      "Bots",
      "Groups",
      "Boards",
    ]);
    expect(scope.getAttribute("aria-label")).toBe("Scope");
    expect(range.getAttribute("aria-label")).toBe("Time");
    expect(scope.classList.contains("is-active")).toBe(false);
    expect(range.classList.contains("is-active")).toBe(false);

    flush(() => fireEvent.change(scope, { target: { value: "bot:b1" } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenLastCalledWith("budget", {
      bot: "b1",
      group: null,
      board: null,
      file: false,
      since: null,
    });
    expect(scope.classList.contains("is-active")).toBe(true);

    // Changing the Scope replaces the previous entity rather than stacking.
    flush(() => fireEvent.change(scope, { target: { value: "group:g1" } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenLastCalledWith(
      "budget",
      expect.objectContaining({ bot: null, group: "g1", board: null }),
    );

    flush(() => fireEvent.click(screen.getByRole("button", { name: "With a File" })));
    flush(() => fireEvent.change(range, { target: { value: "day" } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(range.classList.contains("is-active")).toBe(true);
    expect(onSearch).toHaveBeenLastCalledWith(
      "budget",
      expect.objectContaining({
        group: "g1",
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
    expect(scope.value).toBe("all");
    expect(scope.classList.contains("is-active")).toBe(false);
    expect(range.classList.contains("is-active")).toBe(false);
    expect(document.activeElement).toBe(field);
  });

  it("shows recent visits above the conversations to narrow to, and opens one visit", () => {
    const recent: RecentSearchVisit[] = [
      {
        kind: "message",
        result: { id: "m9", place: "h1", message: "m9", snippet: "the last note" },
      },
    ];
    const bots = [{ id: "b1", name: "Scout" } as unknown as Bot];
    const { onOpen, onClose } = openSearch({ recent, bots });
    const section = document.querySelector(".search__recent");
    expect(section?.getAttribute("aria-label")).toBe("Recent visits");
    expect(section?.textContent).toContain("Recent visits");
    // The conversations follow the visits under their own heading.
    const scopes = document.querySelector(".search__scopes");
    expect(scopes?.getAttribute("aria-label")).toBe("Search in a conversation");
    expect(scopes?.textContent).toContain("Search in a conversation");
    expect(scopes?.textContent).toContain("Scout");
    const row = section?.querySelector<HTMLButtonElement>(".search__row");
    if (!row) throw new Error("no recent row");
    expect(row.getAttribute("role")).toBeNull();
    expect(row.textContent).toContain("the last note");

    flush(() => fireEvent.click(row));
    expect(onOpen).toHaveBeenCalledWith(
      "message",
      expect.objectContaining({ id: "m9", snippet: "the last note" }),
    );
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("narrows to a conversation from the blank surface and hands the keyboard back", async () => {
    const bots = [
      { id: "b1", name: "Scout" },
      { id: "b2", name: "Quill" },
    ] as unknown as Bot[];
    const groups = [{ id: "g1", name: "Launch" }] as unknown as Group[];
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(match);
    const { field, type } = openSearch({ onSearch, bots, groups });
    expect(document.querySelector(".search__recent")).toBeNull();
    const shortcuts = [
      ...document.querySelectorAll<HTMLButtonElement>(".search__scopes .search__row"),
    ];
    expect(shortcuts.map((row) => row.textContent)).toEqual(["Scout", "Quill", "Launch"]);
    expect(shortcuts[0]?.getAttribute("aria-label")).toBe("Search in Scout");
    expect(shortcuts[0]?.getAttribute("aria-current")).toBeNull();

    // The press lands on the row, so the keyboard is on it: only the
    // shortcut's own focus hand-off brings it back to the field.
    shortcuts[0]?.focus();
    expect(document.activeElement).toBe(shortcuts[0]);
    flush(() => fireEvent.click(shortcuts[0] as HTMLButtonElement));
    await vi.advanceTimersByTimeAsync(0);
    // No words were asked for: the chip alone already says the scope.
    expect(onSearch).not.toHaveBeenCalled();
    const scope = document.querySelector<HTMLSelectElement>("#search-scope");
    expect(scope?.value).toBe("bot:b1");
    expect(scope?.classList.contains("is-active")).toBe(true);
    expect(shortcuts[0]?.getAttribute("aria-current")).toBe("true");
    expect(document.activeElement).toBe(field);

    type("budget");
    await vi.runAllTimersAsync();
    expect(onSearch).toHaveBeenLastCalledWith("budget", expect.objectContaining({ bot: "b1" }));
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
    const scope = document.querySelector<HTMLSelectElement>("#search-scope");
    if (!scope) throw new Error("no scope chip");
    flush(() => fireEvent.change(scope, { target: { value: "bot:b1" } }));
    type("zzz");
    await vi.runAllTimersAsync();
    expect(body().textContent).toContain("No matches for “zzz”.");
    expect(body().textContent).toContain("Try widening the search.");
    flush(() => fireEvent.click(within(body()).getByRole("button", { name: "Clear filters" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(field.value).toBe("zzz");
    expect(scope.value).toBe("all");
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

  it("lists keyboard hints in the footer with Kbd caps", () => {
    openSearch();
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

  it("names the keyboard caps in the reader's language", () => {
    try {
      flush(() => setLocale("zh-CN"));
      openSearch();
      const labels = [...document.querySelectorAll(".search__foot kbd")].map((kbd) =>
        kbd.getAttribute("aria-label"),
      );
      expect(labels).toEqual(["上方向键", "下方向键", "Enter", "Esc 键"]);
    } finally {
      flush(() => setLocale("en-US"));
    }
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
});
