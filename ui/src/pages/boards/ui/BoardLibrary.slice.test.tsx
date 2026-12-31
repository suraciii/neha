// BoardLibrary slice tests backed by an isolated fake Space.

import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { BoardView as Board, Commands, User } from "@/shared/api";
import { MAX_FILE_BYTES } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { createFakeSpace, fileOf, pageOf } from "@/test/fakeSpace";
import { stubApi, useView } from "@/test/view";
import BoardLibrary from "./BoardLibrary";

const fake = createFakeSpace();
useView(fake.space);

function boardFixture(overrides: Partial<Board> = {}): Board {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: ["b2"],
    tags: ["launch"],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
    ],
    archived: false,
    ...overrides,
  };
}

function renderLibrary(board: Board = boardFixture()) {
  stubApi({ space: fake.space });
  fake.serveFiles();
  fake.space.boards = [board];
  const commands = fake.createCommands() as unknown as Commands;
  const [events, setEvents] = createSignal(0);
  const view = render(() => (
    <BoardLibrary
      board={board}
      boards={[board]}
      account={fake.space.account}
      users={fake.space.users as unknown as User[]}
      commands={commands}
      events={events}
      pageEvents={0}
    />
  ));
  return { view, bumpEvents: () => setEvents((count) => count + 1) };
}

describe("BoardLibrary slice", () => {
  it("lists its Pages and Files in Library and opens a Page", async () => {
    const page = pageOf({ id: "pg1", chat: "board1", title: "Launch plan", current_version: 2 });
    fake.space.pages = [page];
    fake.space.boardLibraries = {
      board1: {
        pages: [{ ...page, shared: false }],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
    };
    const { view } = renderLibrary();

    const pageRow = await waitFor(() =>
      view.getByRole("button", { name: "Open Page Launch plan" }),
    );
    expect(pageRow.textContent).toContain("Launch plan");
    expect(view.container.textContent).toContain("plan.html");
    expect(view.container.textContent).toContain("Version 2");

    flush(() => fireEvent.click(pageRow));
    const frame = await waitFor(() => {
      const found = document.querySelector<HTMLIFrameElement>("iframe");
      if (!found) throw new Error("no PageViewer iframe");
      return found;
    });
    expect(frame.src).toContain("/api/pages/pg1/content");
  });

  it("searches Board Library rows by name and keeps pins through the Space", async () => {
    const plan = pageOf({ id: "pg1", chat: "board1", title: "Launch plan" });
    const notes = pageOf({ id: "pg2", chat: "board1", title: "Notes" });
    fake.space.pages = [plan, notes];
    fake.space.boardLibraries = {
      board1: {
        pages: [
          { ...plan, shared: false },
          { ...notes, shared: false },
        ],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
    };
    const { view } = renderLibrary();
    const search = await waitFor(() => view.getByRole<HTMLInputElement>("searchbox"));

    // Case-insensitive search narrows both Pages and Files at once.
    flush(() => fireEvent.input(search, { target: { value: "PLAN" } }));
    expect(view.getAllByRole("button", { name: /^Open Page / })).toHaveLength(1);
    expect(view.getByRole("button", { name: "Open Page Launch plan" })).toBeTruthy();
    expect(view.container.querySelector('[data-file="lf1"]')).toBeTruthy();

    flush(() => fireEvent.input(search, { target: { value: "notes" } }));
    expect(view.getByRole("button", { name: "Open Page Notes" })).toBeTruthy();
    expect(view.container.querySelector("[data-file]")).toBeNull();

    flush(() => fireEvent.input(search, { target: { value: "nothing" } }));
    expect(view.container.textContent).toContain("Nothing here matches your search.");

    // Clearing also clears the search words.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Clear filters" })));
    expect(search.value).toBe("");
    expect(view.getAllByRole("button", { name: /^Open Page / })).toHaveLength(2);

    // The pin control sits beside the row's own button, never inside it.
    const pin = view.getByRole<HTMLButtonElement>("button", { name: "Pin Launch plan" });
    const pageRow = view.getByRole<HTMLButtonElement>("button", { name: "Open Page Launch plan" });
    expect(pin.getAttribute("aria-pressed")).toBe("false");
    expect(pageRow.contains(pin)).toBe(false);

    flush(() => fireEvent.click(pin));
    await waitFor(() =>
      expect(fake.space.libraryPinSets).toEqual([
        { scope: "board1", item_kind: "page", item_id: "pg1", pinned: true },
      ]),
    );

    // A pinned item moves to the Pinned group and appears once.
    await waitFor(() =>
      expect(
        view.getAllByRole("heading", { level: 2 }).map((heading) => heading.textContent),
      ).toEqual(["Pinned", "Pages", "Files"]),
    );
    expect(view.getAllByRole("button", { name: "Open Page Launch plan" })).toHaveLength(1);
    const pinnedSection = view.getByRole("region", { name: "Pinned" });
    expect(
      within(pinnedSection).getByRole("button", { name: "Open Page Launch plan" }),
    ).toBeTruthy();
  });

  it("shows the pins the Space keeps for this reader in Board Library", async () => {
    const page = pageOf({ id: "pg1", chat: "board1", title: "Launch plan" });
    fake.space.pages = [page];
    fake.space.libraryPins["u1:board1"] = [
      { item_kind: "file", item_id: "lf1" },
      { item_kind: "page", item_id: "gone" },
    ];
    fake.space.boardLibraries = {
      board1: {
        pages: [{ ...page, shared: false }],
        files: [fileOf({ id: "lf1", chat: "board1", name: "plan.html" })],
        pins: [],
      },
    };
    const { view } = renderLibrary();

    await waitFor(() =>
      expect(
        view.getAllByRole("heading", { level: 2 }).map((heading) => heading.textContent),
      ).toEqual(["Pinned", "Pages"]),
    );
    // Only the File is pinned, and it appears once: under Pinned, not Files.
    expect(view.container.querySelectorAll('[data-file="lf1"]')).toHaveLength(1);
    const pinButton = view.container.querySelector<HTMLButtonElement>('[data-pin-key="file:lf1"]');
    expect(pinButton?.getAttribute("aria-pressed")).toBe("true");
    expect(fake.space.libraryPinSets).toEqual([]);
  });

  it("lists Library Pages and Files as one row each, with one download action, lightbox, and focus return", async () => {
    const page = pageOf({ id: "pg1", chat: "board1", title: "Launch plan", current_version: 2 });
    fake.space.pages = [page];
    fake.space.boardLibraries = {
      board1: {
        pages: [{ ...page, shared: false }],
        pins: [],
        files: [
          fileOf({
            id: "lf1",
            chat: "board1",
            name: "notes.md",
            media_type: "text/markdown",
            author: { kind: "user", id: "u1" },
          }),
          fileOf({
            id: "lf2",
            chat: "board1",
            name: "photo.png",
            media_type: "image/png",
            author: { kind: "user", id: "u1" },
          }),
        ],
      },
    };
    const { view } = renderLibrary();

    // The whole Page row is its one button and the verb lives inside it.
    const pageRow = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Open Page Launch plan" }),
    );
    expect(pageRow.textContent).toContain("Open");
    expect(pageRow.querySelectorAll("button")).toHaveLength(0);

    // A regular File downloads from exactly one labelled anchor.
    const notes = view.container.querySelector<HTMLElement>('[data-file="lf1"]')!;
    const notesDownload = notes.querySelectorAll<HTMLAnchorElement>("a[download]");
    expect(notesDownload).toHaveLength(1);
    expect(notesDownload[0]!.getAttribute("href")).toBe("/api/files/lf1");
    expect(notesDownload[0]!.download).toBe("notes.md");
    expect(notesDownload[0]!.getAttribute("aria-label")).toContain("Download");
    expect(notes.querySelectorAll("a")).toHaveLength(1);

    // A safe raster preview keeps its lightbox and still has one download.
    const photo = view.container.querySelector<HTMLElement>('[data-file="lf2"]')!;
    const preview = within(photo).getAllByRole<HTMLButtonElement>("button", {
      name: "View image photo.png",
    })[0]!;
    flush(() => fireEvent.click(preview));
    await waitFor(() => expect(within(document.body).getByRole("dialog")).toBeTruthy());
    expect(document.querySelector('[role="dialog"] img')).toBeTruthy();
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(preview));
    expect(photo.querySelectorAll("a[download]")).toHaveLength(1);

    // A preview that fails to load falls back to the plain row with one download.
    const img = photo.querySelector("img")!;
    flush(() => fireEvent.error(img));
    await waitFor(() => expect(photo.querySelector("img")).toBeNull());
    expect(photo.querySelectorAll("a[download]")).toHaveLength(1);

    // Opening the Page returns focus to the row it came from on history Back.
    flush(() => fireEvent.click(pageRow));
    await waitFor(() => expect(document.querySelector("iframe")).toBeTruthy());
    history.back();
    await waitFor(() => expect(document.querySelector("iframe")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(pageRow));
  });

  it("uploads and removes Files in Board Library with role boundaries and confirmation", async () => {
    const ownFile = fileOf({
      id: "lf1",
      chat: "board1",
      name: "spec.pdf",
      author: { kind: "user", id: "u1" },
    });
    const otherFile = fileOf({
      id: "lf2",
      chat: "board1",
      name: "brief.txt",
      author: { kind: "user", id: "u2" },
    });
    const uploadedFile = fileOf({
      id: "lf3",
      chat: "board1",
      name: "notes.md",
      author: { kind: "user", id: "u1" },
    });
    fake.space.boardLibraries = {
      board1: {
        pages: [],
        files: [ownFile, otherFile],
        pins: [],
      },
    };
    const uploadSpy = vi.spyOn(api, "uploadFile").mockImplementation(async (chat) => {
      fake.space.boardLibraries[chat] = {
        pages: [],
        files: [...(fake.space.boardLibraries[chat]?.files ?? []), uploadedFile],
        pins: [],
      };
      return uploadedFile;
    });

    const board = boardFixture({
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
    });
    const { view } = renderLibrary(board);
    await waitFor(() => expect(view.container.querySelectorAll("[data-file]")).toHaveLength(2));

    // Post member sees Remove only on their own upload, never on another member's File.
    const ownRow = view.container.querySelector<HTMLElement>('[data-file="lf1"]')!;
    const otherRow = view.container.querySelector<HTMLElement>('[data-file="lf2"]')!;
    expect(within(ownRow).getByRole("button", { name: "Remove spec.pdf" })).toBeTruthy();
    expect(within(otherRow).getByRole("button", { name: "Pin brief.txt" })).toBeTruthy();
    expect(within(otherRow).queryByRole("button", { name: /Remove/ })).toBeNull();

    // Upload via file input calls uploadFile against the Board and refreshes the list.
    const input = view.container.querySelector<HTMLInputElement>('input[type="file"]')!;
    const file = new File(["# Notes"], "notes.md", { type: "text/markdown" });
    flush(() => fireEvent.change(input, { target: { files: [file] } }));
    await waitFor(() =>
      expect(uploadSpy).toHaveBeenCalledWith(
        "board1",
        file,
        "notes.md",
        "text/markdown",
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      ),
    );
    await waitFor(() => expect(view.container.querySelectorAll("[data-file]")).toHaveLength(3));

    // Removing a File arms InlineConfirm first (Cancel on left, Remove on right).
    const liveOwnRow = () => view.container.querySelector<HTMLElement>('[data-file="lf1"]')!;
    flush(() =>
      fireEvent.click(within(liveOwnRow()).getByRole("button", { name: "Remove spec.pdf" })),
    );
    const confirm = await waitFor(() => {
      const fieldset = liveOwnRow().querySelector("fieldset");
      if (!fieldset) throw new Error("no inline confirmation");
      return fieldset;
    });
    const confirmButtons = within(confirm).getAllByRole("button");
    expect(confirmButtons.map((btn) => btn.textContent?.trim())).toEqual(["Cancel", "Remove"]);
    expect(fake.space.boardFileDeletes).toEqual([]);
    flush(() => fireEvent.click(confirmButtons[1]!));
    await waitFor(() =>
      expect(fake.space.boardFileDeletes).toEqual([{ board: "board1", file: "lf1" }]),
    );
    await waitFor(() => expect(view.container.querySelector('[data-file="lf1"]')).toBeNull());

    // An upload refused as too large keeps the Library usable and surfaces the error.
    uploadSpy.mockRejectedValueOnce(new ApiError(413, "invalid_argument", "too large"));
    const big = new File(["x"], "huge.bin", { type: "application/octet-stream" });
    flush(() => fireEvent.change(input, { target: { files: [big] } }));
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("100 MB"));
  });

  it("filters BoardLibrary by kind and closes its PageViewer on history Back", async () => {
    const page = pageOf({ id: "pg1", title: "Launch plan", current_version: 2 });
    const file = fileOf({ id: "f1", name: "plan.html" });
    fake.space.pages = [page];
    fake.space.boardLibraries = {
      board1: { pages: [{ ...page, shared: false }], files: [file], pins: [] },
    };
    const { view } = renderLibrary();

    const filters = await waitFor(() =>
      view.getByRole("group", { name: t("boards.library.filters") }),
    );

    // Filter to Pages only -> Files section disappears.
    flush(() => fireEvent.click(within(filters).getByRole("button", { name: /Pages/ })));
    await waitFor(() => expect(view.container.querySelector('[data-file="f1"]')).toBeNull());
    expect(view.getByRole("button", { name: "Open Page Launch plan" })).toBeTruthy();

    // Filter to Files only -> Pages section disappears.
    flush(() => fireEvent.click(within(filters).getByRole("button", { name: /Files/ })));
    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Open Page Launch plan" })).toBeNull(),
    );
    expect(view.container.querySelector('[data-file="f1"]')).toBeTruthy();

    // Back to All -> open PageViewer and close via browser history Back.
    flush(() => fireEvent.click(within(filters).getByRole("button", { name: /All/ })));
    const pageRow = await waitFor(() =>
      view.getByRole("button", { name: "Open Page Launch plan" }),
    );
    flush(() => fireEvent.click(pageRow));
    await waitFor(() => expect(document.querySelector("iframe")).toBeTruthy());
    history.back();
    await waitFor(() => expect(document.querySelector("iframe")).toBeNull());
    expect(view.getByRole("region", { name: "Library" })).toBeTruthy();
  });

  it("handles oversized files, concurrent upload and delete, and live delete events in BoardLibrary", async () => {
    const fileA = fileOf({
      id: "lf1",
      chat: "board1",
      name: "a.txt",
      author: { kind: "user", id: "u1" },
    });
    const fileB = fileOf({
      id: "lf2",
      chat: "board1",
      name: "b.txt",
      author: { kind: "user", id: "u1" },
    });
    const uploaded = fileOf({
      id: "lf3",
      chat: "board1",
      name: "c.txt",
      author: { kind: "user", id: "u1" },
    });
    fake.space.boardLibraries = { board1: { pages: [], files: [fileA, fileB], pins: [] } };

    let releaseUpload!: () => void;
    const uploadSpy = vi.spyOn(api, "uploadFile").mockImplementation(
      (chat) =>
        new Promise((resolve) => {
          releaseUpload = () => {
            fake.space.boardLibraries[chat] = {
              pages: [],
              files: [...(fake.space.boardLibraries[chat]?.files ?? []), uploaded],
              pins: [],
            };
            resolve(uploaded);
          };
        }),
    );

    const { view, bumpEvents } = renderLibrary();
    await waitFor(() => expect(view.container.querySelectorAll("[data-file]")).toHaveLength(2));

    // Client-side size check rejects before calling api.uploadFile.
    const input = view.container.querySelector<HTMLInputElement>('input[type="file"]')!;
    const oversized = new File(["x"], "too-big.bin", { type: "application/octet-stream" });
    Object.defineProperty(oversized, "size", { value: MAX_FILE_BYTES + 1 });
    flush(() => fireEvent.change(input, { target: { files: [oversized] } }));
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("100 MB"));
    expect(uploadSpy).not.toHaveBeenCalled();

    // Start an upload, then remove an existing File while the upload is in flight.
    const small = new File(["ok"], "c.txt", { type: "text/plain" });
    flush(() => fireEvent.change(input, { target: { files: [small] } }));
    await waitFor(() => expect(uploadSpy).toHaveBeenCalledTimes(1));
    expect(view.getByRole<HTMLButtonElement>("button", { name: /Uploading/ }).disabled).toBe(true);

    const rowA = () => view.container.querySelector<HTMLElement>('[data-file="lf1"]')!;
    flush(() => fireEvent.click(within(rowA()).getByRole("button", { name: "Remove a.txt" })));
    const confirm = await waitFor(() => {
      const fieldset = rowA().querySelector("fieldset");
      if (!fieldset) throw new Error("no inline confirmation");
      return fieldset;
    });
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Remove" })));
    await waitFor(() =>
      expect(fake.space.boardFileDeletes).toEqual([{ board: "board1", file: "lf1" }]),
    );
    await waitFor(() => expect(view.container.querySelector('[data-file="lf1"]')).toBeNull());

    // Release the overlapping upload; uploading resets cleanly instead of deadlocking.
    releaseUpload();
    await waitFor(() => expect(view.container.querySelector('[data-file="lf3"]')).toBeTruthy());
    await waitFor(() =>
      expect(view.getByRole<HTMLButtonElement>("button", { name: "Upload file" }).disabled).toBe(
        false,
      ),
    );

    // Live delete from another client refreshes the Library list.
    fake.space.boardLibraries.board1 = {
      pages: [],
      files: [uploaded],
      pins: [],
    };
    flush(() => bumpEvents());
    await waitFor(() => expect(view.container.querySelector('[data-file="lf2"]')).toBeNull());
    expect(view.container.querySelector('[data-file="lf3"]')).toBeTruthy();
  });
});
