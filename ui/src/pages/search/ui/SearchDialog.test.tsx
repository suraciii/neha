import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";
import type { SearchResults } from "@/shared/api";
import SearchDialog from "./SearchDialog";

const match: SearchResults = {
  groups: [{ kind: "message", more: false, results: [{ id: "m1", snippet: "budget report" }] }],
};

function openSearch() {
  vi.useFakeTimers();
  const onSearch = vi.fn<(query: string) => Promise<SearchResults>>().mockResolvedValue(match);
  render(() => (
    <SearchDialog
      account={{ id: "u1", display_name: "Ada", is_admin: true, role: "owner" }}
      bots={[]}
      groups={[]}
      boards={[]}
      users={[]}
      onSearch={onSearch}
      onOpen={() => true}
      onClose={() => {}}
    />
  ));
  const field = screen.getByRole("searchbox");
  const type = (value: string) => flush(() => fireEvent.input(field, { target: { value } }));
  return { field, type, onSearch };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

it("removes previous matches on edit and restores the empty hint immediately on clear", async () => {
  const { type, onSearch } = openSearch();
  const results = screen.getByRole("region");
  const hint = results.textContent;
  type("budget");
  await vi.runAllTimersAsync();
  expect(screen.getByRole("button", { name: /budget report/ })).toBeTruthy();

  type("plan");
  expect(screen.queryByRole("button", { name: /budget report/ })).toBeNull();
  type("  ");
  expect(results.textContent).toBe(hint);
  await vi.runAllTimersAsync();
  expect(onSearch).toHaveBeenCalledTimes(1);
});

it("labels a Board match as a Board instead of a Group and opens it", async () => {
  const onOpen = vi.fn(() => true);
  const onSearch = vi.fn<(query: string) => Promise<SearchResults>>().mockResolvedValue({
    groups: [{ kind: "board", more: false, results: [{ id: "b1", title: "Launch board" }] }],
  });
  render(() => (
    <SearchDialog
      account={{ id: "u1", display_name: "Ada", is_admin: true, role: "owner" }}
      bots={[]}
      groups={[]}
      boards={[]}
      users={[]}
      onSearch={onSearch}
      onOpen={onOpen}
      onClose={() => {}}
    />
  ));
  vi.useFakeTimers();
  const field = screen.getByRole("searchbox");
  flush(() => fireEvent.input(field, { target: { value: "launch" } }));
  await vi.runAllTimersAsync();

  const results = screen.getByRole("dialog").querySelector(".search__body");
  expect(results?.textContent).toContain("Boards");
  expect(results?.textContent).not.toContain("Groups");
  flush(() => fireEvent.click(screen.getByRole("button", { name: /Launch board/ })));
  expect(onOpen).toHaveBeenCalledWith("board", expect.objectContaining({ id: "b1" }));
});

it.each(["match", "error"])("ignores a late %s during debounce", async (outcome) => {
  const { type, onSearch } = openSearch();
  let finish!: () => void;
  onSearch.mockReturnValueOnce(
    new Promise((resolve, reject) => {
      finish = () => (outcome === "match" ? resolve(match) : reject(new Error()));
    }),
  );
  type("budget");
  await vi.runAllTimersAsync();
  type("forecast");
  finish();
  await vi.advanceTimersByTimeAsync(0);
  expect(onSearch).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("button", { name: /budget report/ })).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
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

it("moves between the field and the current results across groups in both directions", async () => {
  const { field, type, onSearch } = openSearch();
  onSearch.mockResolvedValueOnce({
    groups: [
      ...match.groups,
      { kind: "file", more: true, results: [{ id: "f1", title: "budget.xlsx" }] },
    ],
  });
  type("budget");
  await vi.runAllTimersAsync();
  const first = screen.getByRole("button", { name: /budget report/ });
  const last = screen.getByRole("button", { name: /budget.xlsx/ });
  const press = (key: string) =>
    fireEvent.keyDown(document.activeElement ?? document.body, { key });

  for (const target of [first, last, field]) {
    press("ArrowDown");
    expect(document.activeElement).toBe(target);
  }
  for (const target of [last, first, field]) {
    press("ArrowUp");
    expect(document.activeElement).toBe(target);
  }

  type("report");
  expect(fireEvent.keyDown(field, { key: "ArrowDown" })).toBe(true);
  await vi.runAllTimersAsync();
  fireEvent.keyDown(field, { key: "ArrowUp" });
  expect(document.activeElement).toBe(screen.getByRole("button", { name: /budget report/ }));
  expect(press("Enter")).toBe(true);
});

it("leaves arrow keys to the input method, text selection and filters", async () => {
  const { field, type } = openSearch();
  type("budget");
  await vi.runAllTimersAsync();
  expect(fireEvent.keyDown(field, { key: "ArrowDown", isComposing: true })).toBe(true);
  expect(fireEvent.keyDown(field, { key: "ArrowUp", shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(field);

  const filter = screen.getByRole("combobox");
  filter.focus();
  expect(fireEvent.keyDown(filter, { key: "ArrowDown" })).toBe(true);
  expect(document.activeElement).toBe(filter);
});
