// A Page whose own Chat, Group, and Board are gone: Search opens it in the
// shell's own viewer. The viewer belongs to the screen it was chosen on, so
// Plugins gives way to the main shell, a phone's roster home shows the viewer
// alone, and moving to another surface leaves it.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { BoardView, Group } from "@/shared/api";
import { pageOf, space } from "@/test/fakeSpace";
import {
  element,
  mobile,
  openChat,
  openPlugins,
  openSettingsSurface,
  renderApp,
  rosterRow,
  settingsSection,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function pageAnswer(id: string, place: string | null, title = "Q3 report"): void {
  space.searchAnswers.report = {
    groups: [
      {
        kind: "page",
        more: false,
        results: [{ id, place, title, at: "2026-11-20T09:00:00.000Z" }],
      },
    ],
  };
}

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
    status: "idle",
    active_runs: [],
  };
}

function boardFixture(): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
  };
}

async function typeSearch(view: View, text: string): Promise<void> {
  vi.useFakeTimers();
  try {
    flush(() =>
      fireEvent.input(element<HTMLInputElement>(view, ".search .search-input__field"), {
        target: { value: text },
      }),
    );
    await vi.advanceTimersByTimeAsync(200);
    flush();
  } finally {
    vi.useRealTimers();
  }
}

async function openSearch(view: View): Promise<HTMLButtonElement> {
  const entry = Array.from(view.baseElement.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) =>
      known.getAttribute("aria-label") === "Search" || known.textContent?.trim() === "Search",
  );
  if (!entry) throw new Error("no Search entry in the roster");
  entry.focus();
  flush(() => fireEvent.click(entry));
  await waitFor(() => expect(element(view, ".search .search-input__field")).toBeTruthy());
  return entry;
}

function searchRows(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>(".search__row"));
}

async function openStrayPage(view: View): Promise<void> {
  await openSearch(view);
  await typeSearch(view, "report");
  await waitFor(() => expect(searchRows(view)).toHaveLength(1));
  const row = searchRows(view)[0];
  if (!row) throw new Error("no Page result in Search");
  flush(() => fireEvent.click(row));
  await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
  await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
}

describe("a stray Page in the shell viewer", () => {
  it("opens from the phone roster's Search over the home surface", async () => {
    history.replaceState(null, "");
    mobile();
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = renderApp();

    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await openSearch(view);
    await typeSearch(view, "report");
    await waitFor(() => expect(searchRows(view)).toHaveLength(1));
    const row = searchRows(view)[0];
    if (!row) throw new Error("no Page result in Search");
    flush(() => fireEvent.click(row));

    await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    // The phone shows one surface at a time: the viewer makes the main area
    // the detail surface over the roster's home screen.
    expect(element(view, ".app").className).toContain("app--detail");
    expect(element(view, ".main").contains(element(view, ".page-viewer"))).toBe(true);

    // Closing the viewer returns to the roster home.
    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".app").className).not.toContain("app--detail");
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("closes on the phone's Back and returns to the roster home", async () => {
    history.replaceState(null, "");
    mobile();
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    await openStrayPage(view);
    expect(element(view, ".app").className).toContain("app--detail");

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".app").className).not.toContain("app--detail");
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("leaves Plugins for the main shell when the viewer opens over it", async () => {
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openPlugins(view);
    expect(element(view, ".settings")).toBeTruthy();
    expect(view.container.inert).toBe(true);
    expect(element(view, ".library-frame")).toBeTruthy();

    await openStrayPage(view);
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(view.container.inert).toBe(false);
    expect(view.baseElement.querySelector(".library-frame")).toBeNull();
    expect(element(view, ".main").contains(element(view, ".page-viewer"))).toBe(true);
  });

  it("closes when the reader switches to another Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openStrayPage(view);

    await waitFor(() => expect(rosterRow(view, "Quill")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
  });

  it("closes when the reader opens a Group", async () => {
    space.groups = [groupFixture()];
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openStrayPage(view);

    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
  });

  it("closes when the reader opens a Board", async () => {
    space.boards = [boardFixture()];
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openStrayPage(view);

    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    await waitFor(() =>
      expect(element(view, ".board-view [data-board-scope-trigger]").textContent).toContain(
        "Launch Board",
      ),
    );
  });

  it("closes when the reader opens Automations", async () => {
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openStrayPage(view);
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Automations", "automations")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    await waitFor(() => expect(element(view, ".automations-page")).toBeTruthy());
  });

  it("closes when the reader opens Settings", async () => {
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openStrayPage(view);
    await openSettingsSurface(view);
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".settings")).toBeTruthy();
  });

  it("closes when the reader opens Plugins", async () => {
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openStrayPage(view);
    await openPlugins(view);
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".settings")).toBeTruthy();
  });

  it("closes when the reader opens Bot details", async () => {
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openStrayPage(view);
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, ".computer__settings")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".computer__settings")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-home]")).toBeTruthy());
  });
});
