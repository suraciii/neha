// A Bot's Library: the overview lists the Pages it hosts and the Files it
// delivered, narrowed by kind, grouped by when the Space reported them, with
// this viewer's own pins and the Page viewer behind each Page row.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { pinStorageKey } from "@/pages/chat/model/library";
import type { PageView } from "@/shared/api";
import { fileOf, pageOf, space } from "@/test/fakeSpace";
import {
  button,
  desktop,
  element,
  mobile,
  openChat,
  openComputerPanel,
  record,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// Mid-week noon UTC keeps Today (Thu), This week (Tue), and Older in the same
// Monday-first buckets across every time zone without midnight drift.
const FIXED_NOW = "2026-06-18T12:00:00.000Z";
const THIS_WEEK = "2026-06-16T12:00:00.000Z";
const OLDER = "2026-05-01T12:00:00.000Z";

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"], now: new Date(FIXED_NOW) });
  // A pin is a browser preference: each test starts with a fresh viewer.
  localStorage.clear();
});

afterEach(() => {
  vi.useRealTimers();
});

// One Page the Library lists, last changed at the pinned clock unless overridden.
function page(overrides: Partial<PageView> = {}): PageView {
  return pageOf({ updated: FIXED_NOW, ...overrides });
}

// Library belongs to the overview and needs no settings read.
async function openLibrary(): Promise<View> {
  const view = await openChat();
  openComputerPanel(view);
  flush(() => fireEvent.click(view.getByRole("tab", { name: "Library" })));
  return view;
}

// The groups the Library draws, in order.
function groupTitles(view: View): string[] {
  return Array.from(view.container.querySelectorAll<HTMLElement>(".bot-library__group-title")).map(
    (title) => title.textContent ?? "",
  );
}

// One group's row keys, page:<id> or file:<id>.
function groupKeys(view: View, title: string): string[] {
  const group = Array.from(
    view.container.querySelectorAll<HTMLElement>(".bot-library__group"),
  ).find((known) => known.querySelector(".bot-library__group-title")?.textContent === title);
  if (!group) throw new Error(`no ${title} group in the Library`);
  return Array.from(
    group.querySelectorAll<HTMLElement>("[data-library-page], [data-library-file]"),
  ).map((row) => {
    const pageId = row.getAttribute("data-library-page");
    return pageId !== null ? `page:${pageId}` : `file:${row.getAttribute("data-library-file")}`;
  });
}

describe("the Bot's Library tab", () => {
  it("closes a Page before the Library on phone Back", async () => {
    mobile();
    history.replaceState({ chat: space.chat.id, view: "chats" }, "");
    space.pages = [page({ id: "pg1", title: "Report" })];
    const view = await openLibrary();
    const row = await waitFor(() => element(view, '[data-library-page="pg1"]'));
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer__frame")).toBeNull());
    expect(view.getByRole("tab", { name: "Library" }).getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(row);
  });

  it("opens the sidebar Library on demand and returns from a Page without losing the Chat draft", async () => {
    desktop();
    space.pages = [page({ id: "pg1", title: "Report" })];
    const view = await openChat();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Review this" } }));
    openComputerPanel(view);
    expect(space.asked).not.toContain("page_library");
    const activity = view.getByRole("tab", { name: "Activity" });
    flush(() => fireEvent.keyDown(activity, { key: "ArrowRight" }));
    expect(document.activeElement).toBe(view.getByRole("tab", { name: "Library" }));
    const row = await view.findByRole("button", { name: /Open.*Report/ });
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(input.closest("[inert]")).toBeTruthy();
    space.pages = [page({ id: "pg1", title: "Revised report" })];
    record("neha.page.renamed", { page: "pg1", title: "Revised report" });
    await waitFor(() =>
      expect(element(view, ".bot-library__name").textContent).toBe("Revised report"),
    );
    expect(element(view, '[data-library-page="pg1"]').closest("[inert]")).toBeTruthy();
    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view, '[data-library-page="pg1"]')),
    );
    expect(input.value).toBe("Review this");
    expect(input.closest("[inert]")).toBeNull();
  });

  it("lists the Bot's Pages and the Files it delivered", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report", current_version: 2 })];
    space.files = [fileOf({ id: "lf1", name: "report.html", size: 2048 })];
    const view = await openLibrary();

    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());
    expect(element(view, '[data-library-page="pg1"] .bot-library__name').textContent).toBe(
      "Q3 report",
    );
    const pageMeta = element(view, '[data-library-page="pg1"] .bot-library__meta').textContent;
    expect(pageMeta).toContain("Page");
    expect(pageMeta).toContain("Version 2");
    expect(pageMeta).not.toContain("Shared");

    const link = element<HTMLAnchorElement>(view, '[data-library-file="lf1"]');
    expect(link.getAttribute("href")).toBe("/api/files/lf1");
    expect(link.getAttribute("download")).toBe("report.html");
    expect(link.textContent).toContain("2.0 KiB");
    // The row carries the time the record reported the File.
    expect(link.textContent).toContain("Today");
    expect(view.container.querySelector(".bot-panel")).toBeNull();
  });

  it("narrows to All, Pages, Files, or Shared", async () => {
    space.pages = [
      page({ id: "own", title: "Own report" }),
      page({ id: "shared", title: "Shared report", owner: "u2", access: { kind: "space" } }),
    ];
    space.files = [fileOf({ id: "lf1" })];
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="own"]')).toBeTruthy());

    // Shared is marked on the row the reader does not own.
    const sharedMeta = element(view, '[data-library-page="shared"] .bot-library__meta').textContent;
    expect(sharedMeta).toContain("Shared");

    flush(() => fireEvent.click(button(view, "Pages")));
    expect(element(view, '[data-library-page="own"]')).toBeTruthy();
    expect(view.container.querySelector('[data-library-file="lf1"]')).toBeNull();

    flush(() => fireEvent.click(button(view, "Files")));
    expect(view.container.querySelector('[data-library-page="own"]')).toBeNull();
    expect(element(view, '[data-library-file="lf1"]')).toBeTruthy();
    // The kind switcher is the shared SegmentedControl: the chosen view
    // carries aria-pressed="true", and the others do not.
    expect(button(view, "Files").classList.contains("segmented__item")).toBe(true);
    expect(button(view, "Files").getAttribute("aria-pressed")).toBe("true");
    expect(button(view, "Pages").getAttribute("aria-pressed")).toBe("false");

    flush(() => fireEvent.click(button(view, "Shared")));
    expect(element(view, '[data-library-page="shared"]')).toBeTruthy();
    expect(view.container.querySelector('[data-library-page="own"]')).toBeNull();
    // Shared is a Page narrowing: no File survives it.
    expect(view.container.querySelector('[data-library-file="lf1"]')).toBeNull();

    flush(() => fireEvent.click(button(view, "All")));
    expect(element(view, '[data-library-page="own"]')).toBeTruthy();
    expect(element(view, '[data-library-file="lf1"]')).toBeTruthy();
  });

  it("pins an item into its own group through the Space without repeating it in a time group", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" })];
    space.files = [fileOf({ id: "lf1", name: "report.html" })];
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());

    const pin = element<HTMLButtonElement>(view, 'button[aria-label="Pin Q3 report"]');
    expect(pin.getAttribute("aria-pressed")).toBe("false");
    pin.focus();
    flush(() => fireEvent.click(pin));

    // The row moves at once, and the Space is asked to keep the pin.
    await waitFor(() => expect(groupTitles(view)[0]).toBe("Pinned"));
    await waitFor(() =>
      expect(space.libraryPinSets).toEqual([
        { scope: "b1", item_kind: "page", item_id: "pg1", pinned: true },
      ]),
    );
    // The row moves to another group; the keyboard follows the same pin.
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("aria-label")).toBe("Unpin Q3 report"),
    );
    expect(groupKeys(view, "Pinned")).toEqual(["page:pg1"]);
    expect(groupKeys(view, "Today")).not.toContain("page:pg1");
    // The pinned row appears once, not again under Today.
    expect(view.container.querySelectorAll('[data-library-page="pg1"]')).toHaveLength(1);
    expect(
      view.container
        .querySelector<HTMLButtonElement>('button[aria-label="Unpin Q3 report"]')
        ?.getAttribute("aria-pressed"),
    ).toBe("true");
    // The Space keeps the pin; this browser keeps nothing of its own.
    expect(localStorage.getItem(pinStorageKey("u1", "b1"))).toBeNull();

    // Pressing it again returns the row to its time group.
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(view, 'button[aria-label="Unpin Q3 report"]')),
    );
    await waitFor(() => expect(groupTitles(view)).not.toContain("Pinned"));
    await waitFor(() =>
      expect(space.libraryPinSets.at(-1)).toEqual({
        scope: "b1",
        item_kind: "page",
        item_id: "pg1",
        pinned: false,
      }),
    );
    expect(groupKeys(view, "Today")).toContain("page:pg1");
  });

  it("shows the pins the Space keeps for this reader, from whatever device they were set", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" }), page({ id: "pg2", title: "Notes" })];
    space.files = [fileOf({ id: "lf1", name: "report.html" })];
    // A pin set on another device, and one for an item this Library no longer
    // lists, which the Space does not name.
    space.libraryPins["u1:b1"] = [
      { item_kind: "file", item_id: "lf1" },
      { item_kind: "page", item_id: "gone" },
    ];
    const view = await openLibrary();
    await waitFor(() => expect(groupTitles(view)[0]).toBe("Pinned"));
    expect(groupKeys(view, "Pinned")).toEqual(["file:lf1"]);
    expect(groupKeys(view, "Today")).toEqual(["page:pg1", "page:pg2"]);
    expect(space.libraryPinSets).toEqual([]);
  });

  it("puts a pin back when the Space refuses it, and says so", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" })];
    space.refuse.library_pin_set = new Error("the Space is busy");
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());

    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(view, 'button[aria-label="Pin Q3 report"]')),
    );
    // The row moved at once, then returned with the refusal.
    await waitFor(() =>
      expect(view.container.textContent).toContain("The Space cannot complete this request."),
    );
    await waitFor(() => expect(groupTitles(view)).not.toContain("Pinned"));
    expect(
      element<HTMLButtonElement>(view, 'button[aria-label="Pin Q3 report"]').getAttribute(
        "aria-pressed",
      ),
    ).toBe("false");
  });

  it("hands an earlier build's browser pins to the Space once, then forgets them", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" }), page({ id: "pg2", title: "Notes" })];
    space.files = [fileOf({ id: "lf1", name: "report.html" })];
    localStorage.setItem(
      pinStorageKey("u1", "b1"),
      JSON.stringify(["page:pg1", "file:lf1", "page:gone", "note:x1"]),
    );
    const view = await openLibrary();
    await waitFor(() => expect(groupTitles(view)[0]).toBe("Pinned"));
    // Every kind the Space knows is handed over, the gone Page included; the
    // Space refuses that one and the odd key is never asked for.
    await waitFor(() =>
      expect(space.libraryPinSets).toEqual([
        { scope: "b1", item_kind: "page", item_id: "pg1", pinned: true },
        { scope: "b1", item_kind: "file", item_id: "lf1", pinned: true },
        { scope: "b1", item_kind: "page", item_id: "gone", pinned: true },
      ]),
    );
    // The read that follows the carry-over names both pins.
    await waitFor(() => expect(groupKeys(view, "Pinned")).toEqual(["file:lf1", "page:pg1"]));
    expect(localStorage.getItem(pinStorageKey("u1", "b1"))).toBeNull();
    // The next open asks for nothing: the Space already keeps them.
    await waitFor(() => expect(view.container.textContent).not.toContain("Loading Library"));
    expect(space.libraryPinSets).toHaveLength(3);
  });

  it("keeps an earlier build's pins in the browser when the Space cannot answer the carry-over", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" })];
    localStorage.setItem(pinStorageKey("u1", "b1"), JSON.stringify(["page:pg1"]));
    space.refuse.library_pin_set = new Error("the Space is busy");
    await openLibrary();
    await waitFor(() => expect(space.asked).toContain("library_pin_set"));
    expect(localStorage.getItem(pinStorageKey("u1", "b1"))).toBe(JSON.stringify(["page:pg1"]));
  });

  it("finds rows by their Page title or File name as the reader types, and hides the search when empty", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" }), page({ id: "pg2", title: "Notes" })];
    space.files = [fileOf({ id: "lf1", name: "report.html" })];
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());

    const search = element<HTMLInputElement>(view, ".bot-library__search .search-input__field");
    flush(() => fireEvent.input(search, { target: { value: "REP" } }));
    expect(view.container.querySelector('[data-library-page="pg1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-library-page="pg2"]')).toBeNull();
    expect(view.container.querySelector('[data-library-file="lf1"]')).toBeTruthy();
    expect(groupTitles(view)).toEqual(["Today"]);

    // The kind narrowing stays on: Files keeps the matching File alone.
    flush(() => fireEvent.click(button(view, "Files")));
    expect(view.container.querySelector('[data-library-page="pg1"]')).toBeNull();
    expect(view.container.querySelector('[data-library-file="lf1"]')).toBeTruthy();
    flush(() => fireEvent.input(search, { target: { value: "notes" } }));
    expect(element(view, ".bot-library__empty").textContent).toBe(
      "Nothing here matches your search.",
    );

    // Clearing the words restores the groups for the narrowing in force.
    flush(() => fireEvent.input(search, { target: { value: "" } }));
    expect(view.container.querySelector('[data-library-file="lf1"]')).toBeTruthy();
    flush(() => fireEvent.click(button(view, "All")));
    expect(element(view, '[data-library-page="pg2"]')).toBeTruthy();
  });

  it("keeps the search out of an empty Library", async () => {
    const view = await openLibrary();
    await waitFor(() =>
      expect(element(view, ".bot-library__empty").textContent).toBe("This Library is empty."),
    );
    expect(view.container.querySelector(".bot-library__search")).toBeNull();
  });

  it("groups the remaining rows into Today, This week, and Older", async () => {
    space.pages = [
      page({ id: "today" }),
      page({ id: "week", title: "Weekly notes", updated: THIS_WEEK }),
    ];
    space.files = [fileOf({ id: "older", at: OLDER })];
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="today"]')).toBeTruthy());

    expect(groupTitles(view)).toEqual(["Today", "This week", "Older"]);
    expect(groupKeys(view, "Today")).toEqual(["page:today"]);
    expect(groupKeys(view, "This week")).toEqual(["page:week"]);
    expect(groupKeys(view, "Older")).toEqual(["file:older"]);
  });

  it("opens a Page row in the viewer and returns to the Library", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report", current_version: 3 })];
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());
    const row = element<HTMLButtonElement>(view, '[data-library-page="pg1"]');
    row.focus();
    flush(() => fireEvent.click(row));

    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    expect(element<HTMLIFrameElement>(view, ".page-viewer__frame").getAttribute("src")).toBe(
      "/api/pages/pg1/content?v=3",
    );

    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    // Back returns to the Library tab it was opened from, with its row in
    // place and the keyboard on that row again.
    expect(view.getByRole("tab", { name: "Library" }).getAttribute("aria-selected")).toBe("true");
    expect(element(view, '[data-library-page="pg1"]')).toBeTruthy();
    expect(document.activeElement).toBe(row);
  });

  it("says when the Library or a narrowing is empty", async () => {
    const view = await openLibrary();
    await waitFor(() =>
      expect(element(view, ".bot-library__empty").textContent).toBe("This Library is empty."),
    );

    // A File the Bot delivers while the Library is open comes from the record.
    space.files = [fileOf({ id: "lf1", name: "report.html" })];
    record("neha.file.added", {
      file: "lf1",
      chat: "h1",
      name: "report.html",
      media_type: "text/html",
      size: 1200,
      sha256: "ab".repeat(32),
    });
    await waitFor(() => expect(element(view, '[data-library-file="lf1"]')).toBeTruthy());

    flush(() => fireEvent.click(button(view, "Pages")));
    expect(element(view, ".bot-library__empty").textContent).toBe(
      "Nothing here matches this filter.",
    );
  });

  it("refreshes on a Page event and closes the viewer when access is lost", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" })];
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());

    // Another client renames the Page: the row reads its answer again.
    space.pages = [page({ id: "pg1", title: "Q4 report" })];
    record("neha.page.renamed", { page: "pg1", title: "Q4 report" });
    await waitFor(() => expect(element(view, ".bot-library__name").textContent).toBe("Q4 report"));

    flush(() => fireEvent.click(element(view, '[data-library-page="pg1"]')));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());

    // Access is revoked while the viewer is open: the viewer closes, and the
    // next answer no longer lists the Page.
    space.pagePrivate.pg1 = true;
    record("neha.page.access.changed", {
      page: "pg1",
      previous: { kind: "space" },
      access: { kind: "owner_only" },
    });
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-page="pg1"]')).toBeNull(),
    );
    expect(element(view, ".bot-library__empty").textContent).toBe("This Library is empty.");
  });

  it("reads while the Library opens, and tries again after a failed read", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" })];
    space.refuse.page_library = new Error("the Space failed");
    const view = await openLibrary();
    await waitFor(() =>
      expect(element(view, ".bot-library .banner--error").textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
    // A refusal is not an answer: the Library does not claim to be empty.
    expect(view.container.querySelector(".bot-library__empty")).toBeNull();

    delete space.refuse.page_library;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());
  });

  it("keeps the rows it already read when a refresh is refused", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" })];
    const view = await openLibrary();
    await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());

    // Another client renames the Page while the Space starts refusing reads:
    // the refusal is news beside the rows, not a reason to drop them.
    space.pages = [page({ id: "pg1", title: "Q4 report" })];
    space.refuse.page_library = new Error("the Space failed");
    record("neha.page.renamed", { page: "pg1", title: "Q4 report" });
    await waitFor(() => expect(element(view, ".bot-library .banner--error")).toBeTruthy());
    expect(element(view, '[data-library-page="pg1"]').textContent).toContain("Q3 report");
  });

  it("says it is loading until the first answer lands", async () => {
    space.pages = [page({ id: "pg1", title: "Q3 report" })];
    let release = () => {};
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    space.pageLibraryDelay = () => held;
    try {
      const view = await openLibrary();
      await waitFor(() =>
        expect(element(view, ".bot-library .rows__empty").textContent).toBe("Loading Library…"),
      );
      release();
      await waitFor(() => expect(element(view, '[data-library-page="pg1"]')).toBeTruthy());
    } finally {
      release();
      space.pageLibraryDelay = null;
    }
  });
});
