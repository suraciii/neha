import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { flush } from "solid-js";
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

  it("restores the empty hint immediately on clear", async () => {
    const { type, onSearch } = openSearch();
    const hint = document.querySelector(".search__hint")?.textContent;
    expect(hint).toBe("Messages · Files · Pages · Bots · Groups · Boards · Canvas");
    type("budget");
    await vi.runAllTimersAsync();
    expect(rowTexts()).toHaveLength(1);

    type("  ");
    expect(rowTexts()).toHaveLength(0);
    expect(document.querySelector(".search__hint")?.textContent).toBe(hint);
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

  it("merges the mutually exclusive filters into one Scope and clears them in one press", async () => {
    const bots = [{ id: "b1", name: "Scout" } as unknown as Bot];
    const groups = [{ id: "g1", name: "Launch" } as unknown as Group];
    const boards = [{ board: "bd1", name: "Roadmap" } as unknown as BoardView];
    const onSearch = vi
      .fn<(query: string, filters: SearchFilters) => Promise<SearchResults>>()
      .mockResolvedValue(match);
    const { field, type } = openSearch({ onSearch, bots, groups, boards });
    type("budget");
    await vi.runAllTimersAsync();
    // Scope is the first select, Time the second; Bot/Group/Board no longer
    // occupy three separate mutually-exclusive controls.
    const selects = [...document.querySelectorAll<HTMLSelectElement>(".search__select")];
    expect(selects).toHaveLength(2);
    // Both filter selects are the shared Field Select, so their surface and
    // chevron match every other select in the client.
    expect(selects.every((select) => select.classList.contains("select"))).toBe(true);
    const [scope, range] = selects;
    if (!scope || !range) throw new Error("no filter selects");
    const values = [...scope.options].map((option) => option.value);
    expect(values).toEqual(["all", "bot:b1", "group:g1", "board:bd1"]);
    expect(scope.textContent).toContain("Group: Launch");

    flush(() => fireEvent.change(scope, { target: { value: "bot:b1" } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(onSearch).toHaveBeenLastCalledWith("budget", {
      bot: "b1",
      group: null,
      board: null,
      file: false,
      since: null,
      older: false,
    });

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
      older: false,
    });
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
    expect(scope.value).toBe("all");
    expect(document.activeElement).toBe(field);
  });

  it("shows recent visits in the empty state and opens one", () => {
    const recent: RecentSearchVisit[] = [
      {
        kind: "message",
        result: { id: "m9", place: "h1", message: "m9", snippet: "the last note" },
      },
    ];
    const { onOpen, onClose } = openSearch({ recent });
    const section = document.querySelector(".search__recent");
    expect(section?.getAttribute("aria-label")).toBe("Recent visits");
    expect(section?.textContent).toContain("Recent visits");
    const row = section?.querySelector<HTMLButtonElement>(".search__row");
    if (!row) throw new Error("no recent row");
    expect(row.getAttribute("role")).toBeNull();
    expect(row.textContent).toContain("the last note");
    expect(document.querySelector(".search__hint")).not.toBeNull();

    flush(() => fireEvent.click(row));
    expect(onOpen).toHaveBeenCalledWith(
      "message",
      expect.objectContaining({ id: "m9", snippet: "the last note" }),
    );
    expect(onClose).toHaveBeenCalledTimes(1);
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
