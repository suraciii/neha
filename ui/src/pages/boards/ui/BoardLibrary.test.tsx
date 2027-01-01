import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Commands, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fileOf, pageOf } from "@/test/builders";
import BoardLibrary from "./BoardLibrary";

const account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
} as unknown as Account;

function boardOf(board: string, name: string): BoardView {
  return {
    board,
    owner: "u1",
    name,
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
  };
}

const boardOne = boardOf("board1", "Launch Board");
const boardTwo = boardOf("board2", "Other Board");
const pageOne = pageOf({ id: "pg1", chat: "board1", title: "Plan" });
const pageTwo = pageOf({ id: "pg2", chat: "board2", title: "Notes" });

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("the Board Library's pins", () => {
  it("reads the next Board's pins while the previous Board's pin write is on its way", async () => {
    setLocale("en-US");
    let releasePin: (() => void) | undefined;
    const command = vi.fn(async (name: string, args: { board?: string; scope?: string }) => {
      if (name === "board_library") {
        const board = args.board;
        return {
          board,
          pages: [board === "board1" ? pageOne : pageTwo],
          files: [],
          pins: board === "board2" ? [{ item_kind: "page", item_id: "pg2" }] : [],
        };
      }
      if (name === "library_pin_set") {
        await new Promise<void>((resolve) => {
          releasePin = resolve;
        });
        return {};
      }
      throw new Error(`unexpected ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const [current, setCurrent] = createSignal(boardOne);
    const view = render(() => (
      <BoardLibrary
        board={current()}
        boards={[boardOne, boardTwo]}
        account={account}
        users={[] as User[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelector('[data-pin-key="page:pg1"]')).toBeTruthy(),
    );

    const pin = view.container.querySelector<HTMLButtonElement>('[data-pin-key="page:pg1"]');
    if (!pin) throw new Error("no pin control on the first Board's row");
    fireEvent.click(pin);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("library_pin_set", {
        scope: "board1",
        item_kind: "page",
        item_id: "pg1",
        pinned: true,
      }),
    );

    // The next Board's Library reads its own pins while the first Board's write
    // is still in flight: the old write must not swallow them.
    setCurrent(boardTwo);
    await waitFor(() =>
      expect(view.container.querySelector('[data-pin-key="page:pg2"]')).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        view.container
          .querySelector<HTMLButtonElement>('[data-pin-key="page:pg2"]')
          ?.getAttribute("aria-pressed"),
      ).toBe("true"),
    );
    expect(
      [...view.container.querySelectorAll<HTMLElement>(".board-library__title")].map(
        (known) => known.textContent,
      ),
    ).toContain("Pinned");

    // The first Board's write landing changes nothing about the Board on screen.
    releasePin?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(
      view.container
        .querySelector<HTMLButtonElement>('[data-pin-key="page:pg2"]')
        ?.getAttribute("aria-pressed"),
    ).toBe("true");
  });

  it("loads more regular pages and files from the cursors the Space named while the pinned area stays whole", async () => {
    setLocale("en-US");
    const pageTwo = pageOf({ id: "pg3", chat: "board1", title: "Older plan" });
    const fileOne = fileOf({ id: "f1", chat: "board1", name: "one.txt" });
    const fileTwo = fileOf({ id: "f2", chat: "board1", name: "older.txt" });
    const pinned = [{ item_kind: "page" as const, item_id: "pg1" }];
    const command = vi.fn(
      async (
        name: string,
        args: { board?: string; pages_cursor?: { page: string }; files_cursor?: string },
      ) => {
        if (name !== "board_library") throw new Error(`unexpected ${name}`);
        if (args.pages_cursor !== undefined) {
          return { pages: [pageOne, pageTwo], files: [fileOne], pins: pinned };
        }
        if (args.files_cursor !== undefined) {
          return { pages: [pageOne], files: [fileOne, fileTwo], pins: pinned };
        }
        return {
          pages: [pageOne],
          files: [fileOne],
          pins: pinned,
          next_pages_cursor: { updated: "2026-01-01T00:00:00.000Z", page: "pg1" },
          next_files_cursor: "5",
        };
      },
    );
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <BoardLibrary
        board={boardOne}
        boards={[boardOne]}
        account={account}
        users={[] as User[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
      />
    ));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Load more pages" })).toBeTruthy(),
    );
    expect(view.container.querySelectorAll('[data-pin-key="page:pg1"]')).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: "Load more pages" }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_library", {
        board: "board1",
        pages_cursor: { updated: "2026-01-01T00:00:00.000Z", page: "pg1" },
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Older plan"));
    // The pinned Page arrives in every answer and is never duplicated into
    // the regular rows or the pinned area.
    expect(view.container.querySelectorAll('[data-pin-key="page:pg1"]')).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Load more pages" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Load more files" }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_library", {
        board: "board1",
        files_cursor: "5",
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("older.txt"));
    expect(screen.queryByRole("button", { name: "Load more files" })).toBeNull();
  });
});

describe("the Board Library's row menus", () => {
  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
    Reflect.deleteProperty(URL, "createObjectURL");
    Reflect.deleteProperty(URL, "revokeObjectURL");
    window.getSelection()?.removeAllRanges();
    vi.restoreAllMocks();
  });

  function rightClick(target: Element): MouseEvent {
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 40,
      clientY: 30,
    });
    target.dispatchEvent(event);
    return event;
  }

  function actionsFor(attribute: "fileMenuAction" | "rowMenuAction"): string[] {
    return [...document.querySelectorAll<HTMLElement>(`[data-${kebab(attribute)}]`)].map(
      (item) => (item.dataset[attribute] as string | undefined) ?? "",
    );
  }

  function kebab(name: string): string {
    return name.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`);
  }

  function menuItem(attribute: "fileMenuAction" | "rowMenuAction", id: string): HTMLButtonElement {
    const item = document.querySelector<HTMLButtonElement>(`[data-${kebab(attribute)}="${id}"]`);
    if (!item) throw new Error(`no menu item ${id}`);
    return item;
  }

  async function openMenu(target: Element): Promise<void> {
    flush(() => rightClick(target));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
  }

  function pageDownloads(
    answer: (url: string) => Response | undefined | Promise<Response | undefined>,
  ) {
    const requests: string[] = [];
    const saved: Array<{ href: string; name: string }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      requests.push(url);
      return (await answer(url)) ?? new Response("not found", { status: 404 });
    });
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:page-html"),
    });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: vi.fn() });
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      saved.push({ href: this.href, name: this.download });
    });
    return { requests, saved };
  }

  function renderLibrary(
    commands: Commands,
    pages = [pageOne],
    files = [] as ReturnType<typeof fileOf>[],
  ) {
    return render(() => (
      <BoardLibrary
        board={boardOne}
        boards={[boardOne]}
        account={account}
        users={[] as User[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
      />
    ));
  }

  const pdfFile = () =>
    fileOf({
      id: "f1",
      chat: "board1",
      name: "report.pdf",
      media_type: "application/pdf",
      author: { kind: "user", id: "u1" },
    });

  it("steps through the visible image rows in one lightbox", async () => {
    setLocale("en-US");
    const first = fileOf({
      id: "img1",
      chat: "board1",
      name: "one.png",
      media_type: "image/png",
      author: { kind: "user", id: "u1" },
    });
    const second = fileOf({
      id: "img2",
      chat: "board1",
      name: "two.png",
      media_type: "image/png",
      author: { kind: "user", id: "u1" },
    });
    const command = vi.fn(async (name: string, args: { board?: string }) => {
      if (name === "board_library") {
        return { board: args.board, pages: [], files: [first, second], pins: [] };
      }
      throw new Error(`unexpected ${name}`);
    });
    const view = renderLibrary({ command } as unknown as Commands, [], [first, second]);
    await waitFor(() => expect(view.container.querySelector('[data-file="img1"]')).toBeTruthy());
    const firstRow = view.container.querySelector<HTMLElement>('[data-file="img1"]');
    const preview = firstRow?.querySelector<HTMLButtonElement>(
      'button[aria-label="View image one.png"]',
    );
    flush(() => fireEvent.click(preview!, { detail: 1 }));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(within(dialog).getByText("1 of 2")).toBeTruthy();
    flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/img2?inline=1");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close image" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("offers preview, download, pin, and a confirmed remove on a browser File row", async () => {
    setLocale("en-US");
    const pdf = pdfFile();
    const command = vi.fn(
      async (
        name: string,
        args: {
          board?: string;
          scope?: string;
          item_kind?: string;
          item_id?: string;
          file?: string;
        },
      ) => {
        if (name === "board_library") {
          return { board: args.board, pages: [], files: [pdf], pins: [] };
        }
        if (name === "library_pin_set") return {};
        if (name === "board_file_delete") {
          throw new Error("the Board is archived");
        }
        throw new Error(`unexpected ${name}`);
      },
    );
    const view = renderLibrary({ command } as unknown as Commands, [], [pdf]);
    await waitFor(() =>
      expect(view.container.querySelector('.board-library__file[data-file="f1"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLElement>('.board-library__file[data-file="f1"]');
    const nameControl = row!.querySelector<HTMLButtonElement>(".file-card-row__open");
    expect(nameControl?.getAttribute("aria-label")).toBe("View PDF report.pdf");

    await openMenu(nameControl!);
    expect(actionsFor("fileMenuAction")).toEqual(["preview", "download", "pin", "remove"]);
    flush(() => fireEvent.click(menuItem("fileMenuAction", "preview")));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog.querySelector("iframe")?.getAttribute("src")).toBe("/api/files/f1?inline=1");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close preview" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    await openMenu(nameControl!);
    flush(() => fireEvent.click(menuItem("fileMenuAction", "pin")));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("library_pin_set", {
        scope: "board1",
        item_kind: "file",
        item_id: "f1",
        pinned: true,
      }),
    );
    const pinned = await waitFor(() => {
      const control = view.container.querySelector<HTMLButtonElement>(
        '.board-library__file[data-file="f1"] .file-card-row__open',
      );
      if (!control) throw new Error("the pinned row is not shown");
      return control;
    });

    // Remove asks in the shared dialog; nothing is sent before the confirm.
    await openMenu(pinned);
    flush(() => fireEvent.click(menuItem("fileMenuAction", "remove")));
    const confirm = await waitFor(() => screen.getByRole("alertdialog"));
    expect(confirm.textContent).toContain("Remove report.pdf from this Board Library?");
    expect(command).not.toHaveBeenCalledWith("board_file_delete", expect.anything());
    const cancel = confirm.querySelector<HTMLButtonElement>(".dialog__foot .btn--quiet");
    if (!cancel) throw new Error("no Cancel in the confirmation dialog");
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());

    await openMenu(pinned);
    flush(() => fireEvent.click(menuItem("fileMenuAction", "remove")));
    const reopened = await waitFor(() => screen.getByRole("alertdialog"));
    flush(() => fireEvent.click(within(reopened).getByRole("button", { name: "Remove" })));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_file_delete", { board: "board1", file: "f1" }),
    );
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
  });

  it("opens a Page row menu with open, export, and pin, and exports its current HTML", async () => {
    setLocale("en-US");
    const page = pageOne;
    const command = vi.fn(
      async (
        name: string,
        args: {
          board?: string;
          scope?: string;
          item_kind?: string;
          item_id?: string;
          page?: string;
        },
      ) => {
        if (name === "board_library") {
          return { board: args.board, pages: [page], files: [], pins: [] };
        }
        if (name === "library_pin_set") return {};
        if (name === "page_show") {
          return pageOf({ id: "pg1", chat: "board1", title: "Plan" });
        }
        throw new Error(`unexpected ${name}`);
      },
    );
    const download = pageDownloads((url) =>
      url.endsWith("/download") ? new Response("<html>offline</html>", { status: 200 }) : undefined,
    );
    const view = renderLibrary({ command } as unknown as Commands);
    const pageRow = () => view.container.querySelector<HTMLButtonElement>(".board-library__row");
    await waitFor(() => expect(pageRow()).toBeTruthy());

    await openMenu(pageRow()!);
    expect(actionsFor("rowMenuAction")).toEqual(["open", "export", "pin"]);
    expect(menuItem("rowMenuAction", "pin").textContent?.trim()).toBe("Pin");
    expect(menuItem("rowMenuAction", "pin").getAttribute("aria-label")).toBe("Pin Plan");
    flush(() => fireEvent.click(menuItem("rowMenuAction", "export")));
    await waitFor(() => expect(download.saved).toHaveLength(1));
    expect(download.requests).toEqual(["/api/pages/pg1/download"]);
    expect(download.saved[0]?.name).toBe("Plan.html");

    await openMenu(pageRow()!);
    flush(() => fireEvent.click(menuItem("rowMenuAction", "pin")));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("library_pin_set", {
        scope: "board1",
        item_kind: "page",
        item_id: "pg1",
        pinned: true,
      }),
    );

    await openMenu(pageRow()!);
    flush(() => fireEvent.click(menuItem("rowMenuAction", "open")));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeTruthy());
  });

  it("shows a refused Page export in the Library's error banner", async () => {
    setLocale("en-US");
    const command = vi.fn(async (name: string, args: { board?: string }) => {
      if (name !== "board_library") throw new Error(`unexpected ${name}`);
      return { board: args.board, pages: [pageOne], files: [], pins: [] };
    });
    const download = pageDownloads(() => undefined);
    const view = renderLibrary({ command } as unknown as Commands);
    await waitFor(() => expect(view.container.querySelector(".board-library__row")).toBeTruthy());
    const pageRow = view.container.querySelector<HTMLButtonElement>(".board-library__row");
    await openMenu(pageRow!);
    flush(() => fireEvent.click(menuItem("rowMenuAction", "export")));
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
        "The page could not be downloaded.",
      ),
    );
    expect(download.requests).toEqual(["/api/pages/pg1/download", "/api/pages/pg1/content?v=1"]);
  });

  it("ignores overlapping Page export requests while one download is already in flight", async () => {
    setLocale("en-US");
    const command = vi.fn(async (name: string, args: { board?: string }) => {
      if (name !== "board_library") throw new Error(`unexpected ${name}`);
      return { board: args.board, pages: [pageOne], files: [], pins: [] };
    });
    let releaseDownload: ((response: Response) => void) | undefined;
    const download = pageDownloads(
      () =>
        new Promise<Response>((resolve) => {
          releaseDownload = resolve;
        }),
    );
    const view = renderLibrary({ command } as unknown as Commands);
    const pageRow = () => view.container.querySelector<HTMLButtonElement>(".board-library__row");
    await waitFor(() => expect(pageRow()).toBeTruthy());

    await openMenu(pageRow()!);
    flush(() => fireEvent.click(menuItem("rowMenuAction", "export")));
    expect(download.requests).toEqual(["/api/pages/pg1/download"]);

    await openMenu(pageRow()!);
    const exportItem = menuItem("rowMenuAction", "export");
    expect(exportItem.disabled).toBe(true);
    flush(() => fireEvent.click(exportItem));
    expect(download.requests).toEqual(["/api/pages/pg1/download"]);

    releaseDownload?.(new Response("<html>offline</html>", { status: 200 }));
    await waitFor(() => expect(download.saved).toHaveLength(1));
  });

  it("clears the upload progress and Cancel control before refreshing the Library after a cancelled multi-file upload", async () => {
    setLocale("en-US");
    vi.useFakeTimers();
    try {
      const { api } = await import("@/shared/http");
      let libraryReads = 0;
      let releaseRefresh: (() => void) | undefined;
      const command = vi.fn(async (name: string, args: { board?: string }) => {
        if (name !== "board_library") throw new Error(`unexpected ${name}`);
        libraryReads += 1;
        if (libraryReads > 1) {
          await new Promise<void>((resolve) => {
            releaseRefresh = resolve;
          });
        }
        return { board: args.board, pages: [pageOne], files: [], pins: [] };
      });
      let uploadCount = 0;
      vi.spyOn(api, "uploadFile").mockImplementation(async (_chat, file, name, _type, options) => {
        uploadCount += 1;
        if (uploadCount === 1) {
          options?.onProgress?.({ loaded: file.size, total: file.size });
          return fileOf({ id: "f-up-1", chat: "board1", name });
        }
        return await new Promise((_, reject) => {
          options?.signal?.addEventListener("abort", () => {
            reject(new DOMException("Aborted", "AbortError"));
          });
        });
      });

      const view = renderLibrary({ command } as unknown as Commands);
      await waitFor(() => expect(view.getByText("Plan")).toBeTruthy());

      const input = view.container.querySelector<HTMLInputElement>('input[type="file"]');
      if (!input) throw new Error("no file input");
      const first = new File(["one"], "one.txt", { type: "text/plain" });
      const second = new File(["two"], "two.txt", { type: "text/plain" });
      fireEvent.change(input, { target: { files: [first, second] } });

      // Advance past the 300ms progress delay so the Cancel button appears.
      await vi.advanceTimersByTimeAsync(350);
      flush();
      const cancel = screen.getByRole("button", { name: "Cancel" });
      fireEvent.click(cancel);

      // Flush the aborted second upload and enter the post-upload `load()` wait.
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      flush();

      expect(libraryReads).toBe(2);
      expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();

      releaseRefresh?.();
      await Promise.resolve();
      await Promise.resolve();
    } finally {
      vi.useRealTimers();
    }
  });
});
