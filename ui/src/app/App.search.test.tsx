// The search surface and the keyboard layer that opens it.
//
// The Space's own matching, grouping, and widening are tested where they live,
// against a real record. These tests read the surface the client shows for one
// answer, and the keyboard that reaches it: one registry, one Escape, and no
// shortcut that fires where the User is typing.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { BoardView, Group, Message, SearchResults } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { pageOf, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  mobile,
  openBotPanel,
  openChat,
  openSettingsSurface,
  renderApp,
  rosterRow,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// One search answer that names every kind the surface shows.
function groupedAnswer(): SearchResults {
  return {
    groups: [
      {
        kind: "message",
        more: true,
        results: [
          {
            id: "m1",
            place: "h1",
            message: "m1",
            snippet: "the budget is approved",
            author: { kind: "user", id: "u1" },
            acting: null,
            at: "2026-11-20T09:00:00.000Z",
          },
          {
            id: "m2",
            place: "h2",
            message: "m2",
            snippet: "a budget note from Quill",
            author: { kind: "bot", id: "b2" },
            acting: null,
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
            message: "m3",
            title: "budget.xlsx",
            snippet: "the sheet is attached",
            author: { kind: "user", id: "u1" },
            acting: null,
            at: "2026-11-22T09:00:00.000Z",
          },
        ],
      },
      {
        kind: "bot",
        more: false,
        results: [
          {
            id: "b3",
            place: "h3",
            title: "Sage",
            at: "2026-11-01T09:00:00.000Z",
          },
        ],
      },
    ],
  };
}

// One recorded Message, so a Chat opened at it has a row to find.
function messageOf(id: string, chat: string, text: string, file: string | null = null): Message {
  return {
    id,
    chat,
    author: { kind: "user", id: "u1" },
    acting: null,
    text,
    at: "2026-11-20T09:00:00.000Z",
    seq: "1",
    run: null,
    file,
  };
}

// The words every test types into the field, advancing the search debounce
// without waiting on real wall-clock time.
async function type(view: View, text: string): Promise<void> {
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

// Presses a key on the page, as a shortcut reaches the client.
function press(key: string, init: KeyboardEventInit = {}) {
  flush(() => fireEvent.keyDown(document, { key, ...init }));
}

// Presses a key on one element, as a shortcut reaches a field.
function pressOn(target: Element, key: string, init: KeyboardEventInit = {}) {
  flush(() => fireEvent.keyDown(target, { key, ...init }));
}

// Opens the search surface from the roster entry and waits for its field.
async function openSearch(view: View): Promise<HTMLButtonElement> {
  const entry = Array.from(view.baseElement.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === "Search",
  );
  if (!entry) throw new Error("no Search entry in the roster");
  entry.focus();
  flush(() => fireEvent.click(entry));
  await waitFor(() => expect(element(view, ".search-input__field")).toBeTruthy());

  return entry;
}

// The last search command the client sent, with its arguments.
function lastSearch(): Record<string, unknown> {
  const asked = space.searches.at(-1);
  if (asked === undefined) throw new Error("the client sent no search command");

  return asked;
}

// The search results on screen, by the words each row shows.
function headings(view: View): string[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>(".search__heading")).map(
    (known) => known.textContent ?? "",
  );
}

function rows(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>(".search__row"));
}

describe("the search surface", () => {
  it("opens a Group Message result in its Thread", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-11-01T09:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    const root: Message = {
      ...messageOf("t1", "g1", "Search Thread"),
      author: { kind: "user", id: "u1" },
    };
    const reply: Message = {
      ...messageOf("r1", "g1", "Search reply"),
      author: { kind: "bot", id: "b1" },
      thread_id: "t1",
    };
    space.groups = [group];
    space.groupMessages = [root, reply];
    space.groupThreads = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: root.author,
          preview: root.text,
          created: root.at,
          created_seq: root.seq,
          reply_count: 1,
          latest: {
            author: reply.author,
            preview: reply.text,
            at: reply.at,
            seq: reply.seq,
          },
          participants: [root.author, reply.author],
          last_activity: reply.at,
          last_activity_seq: reply.seq,
        },
        status: "idle",
      },
    ];
    space.searchAnswers.thread = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "r1",
              place: "g1",
              message: "r1",
              snippet: "Search reply",
              author: reply.author,
              acting: null,
              at: reply.at,
            },
          ],
        },
      ],
    };
    const view = await openChat();
    await openSearch(view);
    await type(view, "thread");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    expect(view.baseElement.querySelector('.thread-view [data-message="r1"]')).toBeTruthy();
  });

  it("narrows by Group and opens a Group result", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-11-01T09:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    space.groups = [group];
    space.searchAnswers.launch = {
      groups: [
        {
          kind: "group",
          more: false,
          results: [
            {
              id: "g1",
              place: "g1",
              title: "Launch",
              at: "2026-11-01T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    await openSearch(view);
    await type(view, "launch");
    await waitFor(() => expect(headings(view)).toContain("Groups"));
    // The scope picker names the current narrowing.
    const scope = screen.getByRole("button", { name: "Scope: All scopes" });
    expect(scope.getAttribute("aria-label")).toBe("Scope: All scopes");
    const result = rows(view).find((row) => row.textContent?.includes("Launch"))!;
    flush(() => fireEvent.click(result));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    expect(view.baseElement.querySelector(".search")).toBeNull();

    await openSearch(view);
    await type(view, "launch");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Scope: All scopes" })));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Scope" })).toBeTruthy());
    const menu = screen.getByRole("dialog", { name: "Scope" });
    // The searchable menu keeps the kinds apart under their headings.
    expect(within(menu).getByRole("group", { name: "Groups" })).toBeTruthy();
    flush(() => fireEvent.click(within(menu).getByRole("option", { name: "Launch" })));
    await waitFor(() => expect(lastSearch().chat).toBe("g1"));
  });

  it("names a deleted Bot author from a Group tombstone", async () => {
    space.chats = [space.otherChat];
    space.groups = [
      {
        id: "g1",
        owner: "u1",
        name: "Launch",
        created: "2026-11-01T09:00:00.000Z",
        members: [{ member: { kind: "user", id: "u1" } }],
        status: "idle",
        active_runs: [],
        deleted_bots: [{ bot: "b1", name: "Scout" }],
      },
    ];
    space.searchAnswers.deleted = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "m-deleted",
              place: "g1",
              message: "m-deleted",
              snippet: "an earlier answer",
              author: { kind: "bot", id: "b1" },
              at: "2026-11-02T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    await openSearch(view);
    await type(view, "deleted");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    expect(rows(view)[0]?.textContent).toContain("Scout (deleted)");
  });

  it("names a Canvas result and opens it as the Group's Canvas view", async () => {
    const group: Group = {
      id: "g-canvas",
      owner: "u1",
      name: "Launch",
      created: "2026-11-01T09:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
      canvas: {
        revision: 2,
        content: "# Shared notes",
        updated_at: "2026-11-02T09:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
    };
    space.groups = [group];
    space.searchAnswers.notes = {
      groups: [
        {
          kind: "canvas",
          more: false,
          results: [
            {
              id: "g-canvas",
              place: "g-canvas",
              message: null,
              title: "Launch",
              snippet: "shared notes",
              author: { kind: "user", id: "u1" },
              acting: null,
              at: "2026-11-02T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    await openSearch(view);
    await type(view, "notes");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    expect(headings(view)).toContain("Canvas");
    const shown = rows(view)[0]?.textContent ?? "";
    expect(shown).toContain("Launch");
    expect(shown).toContain("shared notes");
    expect(shown).toContain("You");
    // The Canvas keeps its own mark rather than borrowing Messages' or Files'.
    expect(rows(view)[0]?.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-book");

    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() => expect(view.baseElement.querySelector(".group-canvas")).toBeTruthy());
    expect(element(view, ".chat__name--group").textContent).toContain("Launch");
    expect(view.baseElement.querySelector(".search")).toBeNull();
    // The result carries an explicit in-memory Canvas request; the Group does
    // not remember the chosen view for the next visit.
    expect(localStorage.getItem("neha.group_view.g-canvas")).toBeNull();
    // The list entry carries no body: the panel reads it with group_show.
    await waitFor(() =>
      expect(view.baseElement.querySelector(".group-canvas__read")?.textContent).toContain(
        "Shared notes",
      ),
    );
  });

  it("opens the Canvas from a search result when storage refuses writes", async () => {
    const original = Storage.prototype.setItem;
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (
      this: Storage,
      key: string,
      value: string,
    ) {
      if (key.startsWith("neha.group_view.")) throw new Error("storage is full");
      return original.call(this, key, value);
    });
    const group: Group = {
      id: "g-canvas",
      owner: "u1",
      name: "Launch",
      created: "2026-11-01T09:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
      canvas: {
        revision: 2,
        content: "# Shared notes",
        updated_at: "2026-11-02T09:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
    };
    space.groups = [group];
    space.searchAnswers.notes = {
      groups: [
        {
          kind: "canvas",
          more: false,
          results: [
            {
              id: "g-canvas",
              place: "g-canvas",
              title: "Launch",
              snippet: "shared notes",
              author: { kind: "user", id: "u1" },
              at: "2026-11-02T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    await openSearch(view);
    await type(view, "notes");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    flush(() => fireEvent.click(rows(view)[0]!));
    // The in-memory request names the Group and view itself, so the Canvas
    // opens even though the preference could not be stored.
    await waitFor(() => expect(view.baseElement.querySelector(".group-canvas")).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".group-canvas__read")?.textContent).toContain(
        "Shared notes",
      ),
    );
  });

  it("opens the Canvas in place when the searched Group is already on screen", async () => {
    const group: Group = {
      id: "g-canvas",
      owner: "u1",
      name: "Launch",
      created: "2026-11-01T09:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
      canvas: {
        revision: 2,
        content: "# Shared notes",
        updated_at: "2026-11-02T09:00:00.000Z",
        updated_by: { kind: "user", id: "u1" },
      },
    };
    space.groups = [group];
    space.searchAnswers.notes = {
      groups: [
        {
          kind: "canvas",
          more: false,
          results: [
            {
              id: "g-canvas",
              place: "g-canvas",
              title: "Launch",
              snippet: "shared notes",
              author: { kind: "user", id: "u1" },
              at: "2026-11-02T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    expect(view.baseElement.querySelector(".group-canvas")).toBeNull();

    await openSearch(view);
    await type(view, "notes");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() => expect(view.baseElement.querySelector(".group-canvas")).toBeTruthy());
  });

  it("opens from the roster and from Cmd/Ctrl+K, and Escape closes it", async () => {
    const view = await openChat();
    const entry = await openSearch(view);
    // The entry is a button that names the surface it opens, not a field that
    // takes a query; the surface itself reads the query.
    expect(entry.getAttribute("aria-haspopup")).toBe("dialog");
    expect(entry.getAttribute("aria-keyshortcuts")).toBe("Meta+K Control+K");
    expect(document.activeElement).toBe(element(view, ".search-input__field"));

    press("Escape");
    await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
    expect(document.activeElement).toBe(entry);

    // The shortcut opens it from a field too: Cmd/Ctrl+K is the app's search.
    const composer = element<HTMLTextAreaElement>(view, "textarea");
    composer.focus();
    pressOn(composer, "k", { metaKey: true });
    await waitFor(() => expect(element(view, ".search-input__field")).toBeTruthy());
  });

  it("closes from the Cancel beside the field and returns to the entry with the draft intact", async () => {
    space.searchAnswers.budget = groupedAnswer();
    const view = await openChat();
    const composer = element<HTMLTextAreaElement>(view, "textarea");
    composer.focus();
    flush(() => fireEvent.input(composer, { target: { value: "unsent words" } }));
    const entry = await openSearch(view);
    await type(view, "budget");
    await waitFor(() => expect(rows(view)).toHaveLength(4));
    // The surface has one close control: the word beside the field, not a
    // cross in the corner.
    expect(view.baseElement.querySelector(".search .dialog__close")).toBeNull();

    flush(() => fireEvent.click(button(view, "Cancel")));
    await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
    expect(document.activeElement).toBe(entry);
    expect(composer.value).toBe("unsent words");
  });

  it("groups the answer by kind, with where, who, when, and the words", async () => {
    space.chats = [space.chat, space.otherChat, space.thirdChat];
    space.searchAnswers.budget = groupedAnswer();
    const view = await openChat();
    await openSearch(view);
    await type(view, "budget");
    await waitFor(() => expect(rows(view)).toHaveLength(4));

    expect(headings(view)).toEqual(["Messages", "Files", "Bots"]);
    expect(lastSearch()).toEqual({ query: "budget" });
    const shown = rows(view).map((row) => row.textContent ?? "");
    // A Message says what it says, the Chat it is in, who wrote it, and when.
    expect(shown[0]).toContain("the budget is approved");
    // A Message's words appear once: the row is the snippet.
    expect(shown[0]?.match(/the budget is approved/g) ?? []).toHaveLength(1);
    expect(shown[0]).toContain("Scout");
    expect(shown[0]).toContain("You");
    expect(shown[1]).toContain("a budget note from Quill");
    expect(shown[1]).toContain("Quill");
    // A File names its File, and opens at the Message that carried it.
    expect(shown[2]).toContain("budget.xlsx");
    expect(shown[2]).not.toContain("the sheet is attached");
    // A Bot names itself.
    expect(shown[3]).toContain("Sage");

    // The day speaks the language the User chose.
    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(rows(view)[0]?.textContent).toContain("11月20日"));
    expect(rows(view)[0]?.textContent).toContain("我");
  });

  it("holds the keyboard while it is open: Tab stays in, an outside focus comes back", async () => {
    const view = await openChat();
    await openSearch(view);
    const field = element<HTMLInputElement>(view, ".search-input__field");
    expect(document.activeElement).toBe(field);

    const dialog = element(view, ".search");
    const items = Array.from(
      dialog.querySelectorAll<HTMLElement>(
        "button:not([disabled]), input:not([disabled]), select:not([disabled])",
      ),
    );
    const first = items[0]!;
    const last = items[items.length - 1]!;

    // When the field loses focus, the next Tab still belongs to the dialog.
    (document.activeElement as HTMLElement | null)?.blur();
    flush(() => fireEvent.keyDown(document.body, { key: "Tab" }));
    expect(document.activeElement).toBe(first);

    // Tab from the last control wraps to the first, and Shift+Tab back.
    last.focus();
    flush(() => fireEvent.keyDown(last, { key: "Tab" }));
    expect(document.activeElement).toBe(first);
    first.focus();
    flush(() => fireEvent.keyDown(first, { key: "Tab", shiftKey: true }));
    expect(document.activeElement).toBe(last);

    // A focus outside the open dialog comes back to its field.
    element<HTMLTextAreaElement>(view, "textarea").focus();
    expect(document.activeElement).toBe(field);
  });

  it("keeps a kind this build does not know neutral, never as Group", async () => {
    // A newer Space may group matches under a kind this build cannot label.
    space.searchAnswers.release = {
      groups: [
        {
          kind: "widget",
          more: false,
          results: [
            {
              id: "w1",
              place: "h1",
              title: "Release notes",
              snippet: "the widget that matched",
              at: "2026-11-23T09:00:00.000Z",
            },
          ],
        },
      ],
    } as unknown as SearchResults;
    const view = await openChat();
    await openSearch(view);
    await type(view, "release");
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    // The unknown kind falls back to the client's neutral word, and its row
    // never claims to be a Bot or a Group.
    expect(headings(view)).toEqual(["Other"]);
    expect(rows(view)[0]?.textContent).not.toContain("Group");
    expect(rows(view)[0]?.textContent).toContain("the widget that matched");
  });

  it("narrows with a Bot, a File, and a time range, and loads older matches by cursor", async () => {
    space.chats = [space.chat, space.otherChat, space.thirdChat];
    space.searchAnswers.budget = {
      ...groupedAnswer(),
      next_cursor: {
        message: { seq: "1", id: "m2" },
        file: { seq: "1", id: "f1" },
        bot: { at: "2026-11-01T09:00:00.000Z", id: "b3" },
      },
    };
    space.searchOlderAnswers.budget = {
      groups: [
        {
          kind: "message",
          more: false,
          results: [
            {
              id: "m0",
              place: "h1",
              message: "m0",
              snippet: "an older budget note",
              author: { kind: "user", id: "u1" },
              acting: null,
              at: "2026-11-19T09:00:00.000Z",
            },
          ],
        },
      ],
    };
    const view = await openChat();
    await openSearch(view);
    await type(view, "budget");
    await waitFor(() => expect(rows(view)).toHaveLength(4));

    // The Bot narrowing names one Bot's Chat from the searchable scope picker.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Scope: All scopes" })));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Scope" })).toBeTruthy());
    const menu = screen.getByRole("dialog", { name: "Scope" });
    flush(() => fireEvent.click(within(menu).getByRole("option", { name: space.otherBot.name })));
    await waitFor(() => expect(lastSearch()).toMatchObject({ bot: "b2" }));

    // The File narrowing names Messages that carry a File.
    flush(() => fireEvent.click(button(view, "With a File")));
    await waitFor(() => expect(lastSearch()).toMatchObject({ file: true }));
    expect(button(view, "With a File").getAttribute("aria-pressed")).toBe("true");

    // A time range reaches back from now.
    flush(() =>
      fireEvent.change(screen.getByRole("combobox", { name: "Time" }), {
        target: { value: "day" },
      }),
    );
    await waitFor(() => {
      const since = lastSearch().since;
      expect(typeof since).toBe("string");
      expect(Number.isNaN(Date.parse(String(since)))).toBe(false);
    });

    // The answer names a cursor; Load more asks for the older matches with it
    // and appends them to the rows already on screen.
    await waitFor(() => expect(button(view, "Load more")).toBeTruthy());
    await waitFor(() => expect(button(view, "Load more").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Load more")));
    await waitFor(() =>
      expect(lastSearch()).toMatchObject({
        query: "budget",
        before: { message: { seq: "1", id: "m2" } },
      }),
    );
    await waitFor(() => expect(rows(view)).toHaveLength(5));
    expect(element(view, ".search__body").textContent).toContain("an older budget note");
  });

  it("offers recent visits when Search reopens after opening a result", async () => {
    space.chats = [space.chat, space.otherChat, space.thirdChat];
    space.extraBots = [space.thirdBot];
    space.searchAnswers.budget = groupedAnswer();
    const view = await openChat();
    await openSearch(view);
    await type(view, "budget");
    await waitFor(() => expect(rows(view)).toHaveLength(4));
    flush(() => fireEvent.click(rows(view)[3]!));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Sage"));

    await openSearch(view);
    const recent = screen.getByRole("listbox", { name: "Recent visits" });
    expect(recent.textContent).toContain("Recent visits");
    expect(recent.textContent).toContain("Sage");
    // The old conversation shortcuts are gone; the visits are the whole
    // blank surface.
    expect(headings(view)).toEqual(["Recent visits"]);
    const visit = within(recent).getByRole("option");
    flush(() => fireEvent.click(visit));
    await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
  });

  it("returns to the phone roster instead of reopening Search after choosing a Bot", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [space.chat, space.thirdChat];
    space.extraBots = [space.thirdBot];
    space.searchAnswers.budget = groupedAnswer();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Sage")).toBeTruthy());
    await openSearch(view);
    await type(view, "budget");
    await waitFor(() => expect(rows(view)).toHaveLength(4));
    flush(() => fireEvent.click(rows(view)[3]!));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Sage"));
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
    expect(view.baseElement.querySelector(".search")).toBeNull();
  });

  it("closes the scope picker on a phone's Back before the search itself", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [space.chat, space.otherChat, space.thirdChat];
    space.extraBots = [space.thirdBot];
    space.searchAnswers.budget = groupedAnswer();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Sage")).toBeTruthy());
    await openSearch(view);
    await type(view, "budget");
    await waitFor(() => expect(rows(view)).toHaveLength(4));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Scope: All scopes" })));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Scope" })).toBeTruthy());

    // The picker's own step leaves first, with the search words and matches
    // still underneath.
    history.back();
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Scope" })).toBeNull());
    expect(view.baseElement.querySelector(".search")).toBeTruthy();
    expect(element<HTMLInputElement>(view, ".search-input__field").value).toBe("budget");
    expect(rows(view)).toHaveLength(4);
  });

  it("opens each result at its place", async () => {
    space.chats = [space.chat, space.otherChat, space.thirdChat];
    space.extraBots = [space.thirdBot];
    space.messages.push(messageOf("m3", "h1", "the sheet is attached", "f1"));
    space.otherMessages.push(messageOf("m2", "h2", "a budget note from Quill"));
    space.searchAnswers.budget = groupedAnswer();
    const scrolled: (string | null)[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
      scrolled.push(this.getAttribute("data-message"));
    };
    const view = await openChat();
    try {
      await openSearch(view);
      await type(view, "budget");
      await waitFor(() => expect(rows(view)).toHaveLength(4));

      // A Message opens its Chat at that Message.
      flush(() => fireEvent.click(rows(view)[1]!));
      await waitFor(() =>
        expect(element(view, ".chat__name-text").textContent).toBe(space.otherBot.name),
      );
      await waitFor(() => expect(scrolled).toContain("m2"));
      expect(view.baseElement.querySelector(".search")).toBeNull();

      // A File opens the Chat at the Message that carried it.
      await openSearch(view);
      await type(view, "budget");
      await waitFor(() => expect(rows(view)).toHaveLength(4));
      flush(() => fireEvent.click(rows(view)[2]!));
      await waitFor(() =>
        expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name),
      );
      await waitFor(() => expect(scrolled).toContain("m3"));

      // A Bot opens its Chat.
      await openSearch(view);
      await type(view, "budget");
      await waitFor(() => expect(rows(view)).toHaveLength(4));
      flush(() => fireEvent.click(rows(view)[3]!));
      await waitFor(() =>
        expect(element(view, ".chat__name-text").textContent).toBe(space.thirdBot.name),
      );
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
  });
});

describe("a Page result", () => {
  // The search answer for one Page, found by its title and named with the
  // Chat, Group, or Board it was authored in.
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

  it("is listed under Pages with where it is and when it changed, and opens in its Chat", async () => {
    space.pages = [pageOf({ id: "pg1", chat: "h1", title: "Q3 report", current_version: 3 })];
    pageAnswer("pg1", "h1");
    const view = await openChat();
    await openSearch(view);
    await type(view, "report");
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    expect(headings(view)).toEqual(["Pages"]);
    expect(rows(view)[0]?.textContent).toContain("Q3 report");
    expect(rows(view)[0]?.textContent).toContain(space.bot.name);
    expect(rows(view)[0]?.textContent).not.toContain("Group");

    // The Page opens in the viewer over its own Chat, at its current version.
    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    expect(element<HTMLIFrameElement>(view, ".page-viewer__frame").getAttribute("src")).toBe(
      "/api/pages/pg1/content?v=3",
    );
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
  });

  it("opens in its Group's Chat", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-11-01T09:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "idle",
      active_runs: [],
    };
    space.groups = [group];
    space.groupMessages = [];
    space.pages = [pageOf({ id: "pg1", chat: "g1", title: "Q3 report" })];
    pageAnswer("pg1", "g1");
    const view = await openChat();
    await openSearch(view);
    await type(view, "report");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    expect(rows(view)[0]?.textContent).toContain("Launch");

    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
  });

  it("opens in its Board's Library", async () => {
    const board: BoardView = {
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
    const page = pageOf({ id: "pg1", chat: "board1", title: "Q3 report" });
    space.boards = [board];
    space.pages = [page];
    space.boardLibraries = {
      board1: { pages: [{ ...page, shared: false }], files: [], pins: [] },
    };
    pageAnswer("pg1", "board1");
    const view = await openChat();
    await openSearch(view);
    await type(view, "report");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    expect(rows(view)[0]?.textContent).toContain("Launch Board");

    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() => expect(element(view, ".board-library")).toBeTruthy());
    // The Board opens on Library, and the Page opens in the viewer above it.
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    expect(view.baseElement.querySelector(".search")).toBeNull();
  });

  it("opens in the shell's viewer when its own Chat, Group, and Board are gone", async () => {
    space.pages = [pageOf({ id: "pg1", chat: "gone", title: "Q3 report" })];
    pageAnswer("pg1", null);
    const view = await openChat();
    await openSearch(view);
    await type(view, "report");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    expect(rows(view)[0]?.textContent).not.toContain(space.bot.name);

    // No result is a dead link: the Page opens over the main area.
    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() => expect(view.baseElement.querySelector(".search")).toBeNull());
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    expect(element(view, ".main").contains(element(view, ".page-viewer"))).toBe(true);
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);

    // Escape closes it like any reader.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());

    // A place that is no Chat, Group, or Board this page knows is the same case.
    pageAnswer("pg1", "gone");
    await openSearch(view);
    await type(view, "report");
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    flush(() => fireEvent.click(rows(view)[0]!));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
  });
});

describe("the keyboard layer", () => {
  it("starts a new Bot, opens roster rows, and walks the Chats", async () => {
    space.chats = [space.chat, space.otherChat, space.thirdChat];
    const view = await openChat();

    // Cmd/Ctrl+Alt+N: Chrome, Firefox, and Safari reserve Cmd/Ctrl+N for a new
    // window before the page sees it, so the app's shortcut takes the extra
    // Alt and the browser keeps its own.
    press("n", { metaKey: true, altKey: true });
    await waitFor(() => expect(document.querySelector(".dialog.roster-create")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        Array.from(document.querySelectorAll<HTMLButtonElement>(".roster-create button")).find(
          (known) => known.textContent?.trim() === "Cancel",
        )!,
      ),
    );
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());

    // The browser's own chord is not ours: Cmd/Ctrl+N only opens a window.
    press("n", { metaKey: true });
    await drain();
    expect(document.querySelector(".roster-create")).toBeNull();

    // Cmd/Ctrl+1–9 opens the row at that place in the roster.
    press("3", { metaKey: true });
    await waitFor(() =>
      expect(element(view, ".chat__name-text").textContent).toBe(space.thirdBot.name),
    );

    // Alt+↑ and Alt+↓ walk the roster's order.
    press("ArrowUp", { altKey: true });
    await waitFor(() =>
      expect(element(view, ".chat__name-text").textContent).toBe(space.otherBot.name),
    );
    press("ArrowDown", { altKey: true });
    await waitFor(() =>
      expect(element(view, ".chat__name-text").textContent).toBe(space.thirdBot.name),
    );
  });

  it("does not fire in a text field, except for Cmd/Ctrl+K", async () => {
    space.chats = [space.chat, space.otherChat, space.thirdChat];
    const view = await openChat();
    const composer = element<HTMLTextAreaElement>(view, "textarea");
    composer.focus();
    const opened = element(view, ".chat__name-text").textContent;

    // A numbered row, a new Bot, and a walk all wait for the field to be left.
    pressOn(composer, "1", { metaKey: true });
    pressOn(composer, "n", { metaKey: true, altKey: true });
    pressOn(composer, "ArrowDown", { altKey: true });
    await drain();
    expect(element(view, ".chat__name-text").textContent).toBe(opened);
    expect(document.querySelector(".roster-create")).toBeNull();

    // The search shortcut is the browser convention: it fires from the field.
    pressOn(composer, "k", { ctrlKey: true });
    await waitFor(() => expect(element(view, ".search-input__field")).toBeTruthy());
  });

  it("closes the surface that covers the others, one Escape at a time", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openSettingsSurface(view);

    // The Settings dialog covers the Bot panel, so it leaves first.
    press("Escape");
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(element(view, ".bot-panel")).toBeTruthy();

    press("Escape");
    await waitFor(() => expect(view.baseElement.querySelector(".bot-panel")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
  });
});
