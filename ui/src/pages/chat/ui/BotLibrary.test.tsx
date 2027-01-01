import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  FileSummary,
  Message,
  PageSummary,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fileOf, pageOf } from "@/test/builders";
import {
  blobUrls,
  convertedPdf,
  forgetBlobUrls,
  spaceConvertsDocuments,
} from "@/test/documentPreview";
import type { LibraryOrigin } from "../model/libraryOrigin";
import BotLibrary from "./BotLibrary";

const file = fileOf({ name: "report.html" });

const commands = {
  command: vi.fn(async (name: string, args: { bot: string }) => {
    expect(name).toBe("page_library");
    return { bot: args.bot, pages: [], files: [file] };
  }),
} as unknown as Commands;

const account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
} as unknown as Account;
const bot = { id: "b1", name: "Sage", computer: "p1" } as unknown as Bot;
const otherBot = { id: "b2", name: "Robin", computer: "p1" } as unknown as Bot;

// The Library can swap its Bot while it is on screen, so the test renders the
// Bot through a signal the case controls.
function renderLibrary(
  shown = bot,
  source: Commands = commands,
  extra: {
    chatId?: string | null;
    messages?: Message[] | (() => Message[]);
    onLocate?: (origin: LibraryOrigin) => void;
  } = {},
) {
  const [current, setCurrent] = createSignal(shown);
  const view = render(() => (
    <BotLibrary
      bot={current()}
      account={account}
      users={[] as User[]}
      boards={[] as BoardView[]}
      commands={source}
      pageEvents={0}
      fileEvents={0}
      chatId={extra.chatId}
      messages={typeof extra.messages === "function" ? extra.messages() : extra.messages}
      onLocate={extra.onLocate}
    />
  ));
  return { view, setCurrent };
}

function docMessage(id: string, fileIds: string[], overrides: Partial<Message> = {}): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at: "2026-01-01T00:00:00.000Z",
    seq: id,
    run: "r1",
    file: fileIds[0] ?? null,
    files: fileIds,
    ...overrides,
  };
}

function libraryCommands(files: FileSummary[], pages: PageSummary[] = []): Commands {
  return {
    command: vi.fn(async (name: string, args: { bot: string }) => {
      expect(name).toBe("page_library");
      return { bot: args.bot, pages, files };
    }),
  } as unknown as Commands;
}

// The desktop shell the case needs, with the answers a File action reads.
function desktopShell(answers: { open?: unknown; save?: unknown } = {}) {
  const shell = {
    openSpaces: () => {},
    openSpaceFile: vi.fn(async () => answers.open ?? { ok: true }),
    saveSpaceFileAs: vi.fn(async () => answers.save ?? { ok: true }),
  };
  Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
  return shell;
}

// The desktop File row reads as one Open control for the whole line, with a
// compact save control beside it.
function rowControls(view: { container: HTMLElement }): {
  open: HTMLButtonElement;
  save: HTMLButtonElement;
} {
  const row = view.container.querySelector<HTMLElement>("[data-library-file]");
  if (!row) throw new Error("no File row");
  const open = row.querySelector<HTMLButtonElement>(".bot-library__open");
  const save = row.querySelector<HTMLButtonElement>(".bot-library__save");
  if (!open || !save) throw new Error("no File controls");
  return { open, save };
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  localStorage.clear();
  Reflect.deleteProperty(window, "nehaDesktop");
  forgetBlobUrls();
  spaceConvertsDocuments(undefined);
});

describe("the Bot Library's File rows", () => {
  it("a browser keeps the row's download link", async () => {
    const { view } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const row = view.container.querySelector<HTMLAnchorElement>("[data-library-file]");
    expect(row?.tagName).toBe("A");
    expect(row?.download).toBe("report.html");
    expect(view.queryByRole("button", { name: "Open report.html" })).toBeNull();
    expect(view.queryByRole("button", { name: "Save report.html as…" })).toBeNull();
  });

  it("the desktop shell opens from the row and saves from the side control", async () => {
    const shell = desktopShell();
    const { view } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const { open, save } = rowControls({ container: view.container });
    expect(view.container.querySelector("a[download]")).toBeNull();
    expect(open.getAttribute("aria-label")).toBe("Open report.html");
    expect(save.getAttribute("aria-label")).toBe("Save report.html as…");
    expect(save.getAttribute("title")).toBeNull();

    fireEvent.click(open);
    await waitFor(() => expect(shell.openSpaceFile).toHaveBeenCalledWith("lf1", "report.html"));

    // The open action's busy lock must lift before the side control takes a
    // press, so the case waits for the controls to rest again.
    await waitFor(() => expect(save.disabled).toBe(false));
    fireEvent.click(save);
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledWith("lf1", "report.html"));
    expect(view.container.textContent).not.toContain("Showed the file");
  });

  it("a revealed executable leaves one quiet line", async () => {
    desktopShell({ open: { ok: true, revealed: true } });
    const { view } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const { open } = rowControls({ container: view.container });
    fireEvent.click(open);
    await waitFor(() =>
      expect(view.container.textContent).toContain("Showed the file in the file manager"),
    );
  });

  it("a refused open says what ran into", async () => {
    desktopShell({ open: { ok: false, error: "the disk is not connected" } });
    const { view } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const { open } = rowControls({ container: view.container });
    fireEvent.click(open);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Couldn't open this file: the disk is not connected",
      ),
    );
  });

  it("a refused save says what ran into, a dismissal stays quiet", async () => {
    desktopShell({ save: { ok: false, error: "the folder is read-only" } });
    const { view } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const { save } = rowControls({ container: view.container });
    fireEvent.click(save);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Couldn't save this file: the folder is read-only",
      ),
    );

    cleanup();
    const dismissed = desktopShell({ save: { ok: true, canceled: true } });
    const second = renderLibrary();
    await waitFor(() =>
      expect(second.view.container.querySelector("[data-library-file]")).toBeTruthy(),
    );
    const controls = rowControls({ container: second.view.container });
    fireEvent.click(controls.save);
    await waitFor(() => expect(dismissed.saveSpaceFileAs).toHaveBeenCalledTimes(1));
    expect(second.view.container.textContent).not.toContain("Couldn't save");
  });

  it("a second press while the shell works cannot stack a second action", async () => {
    let release: (() => void) | undefined;
    const shell = desktopShell({
      open: new Promise<unknown>((resolve) => {
        release = () => resolve({ ok: true });
      }),
    });
    const { view } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const { open, save } = rowControls({ container: view.container });
    fireEvent.click(open);
    await waitFor(() => expect(open.disabled).toBe(true));
    expect(save.disabled).toBe(true);
    fireEvent.click(save);
    release?.();
    await waitFor(() => expect(open.disabled).toBe(false));
    expect(shell.openSpaceFile).toHaveBeenCalledTimes(1);
    expect(shell.saveSpaceFileAs).not.toHaveBeenCalled();
  });

  it("a late answer from the previous Bot cannot unlock or speak for the next one", async () => {
    let releaseOld: (() => void) | undefined;
    let releaseNext: (() => void) | undefined;
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi
        .fn()
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseOld = () => resolve({ ok: false, error: "the old bot failed" });
            }),
        )
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseNext = () => resolve({ ok: true });
            }),
        ),
      saveSpaceFileAs: vi.fn(async () => ({ ok: true })),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    const { view, setCurrent } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const first = rowControls({ container: view.container });
    fireEvent.click(first.open);
    await waitFor(() => expect(first.open.disabled).toBe(true));

    setCurrent(otherBot);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("page_library", { bot: "b2" }),
    );
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const next = rowControls({ container: view.container });
    await waitFor(() => expect(next.open.disabled).toBe(false));
    fireEvent.click(next.open);
    await waitFor(() => expect(next.open.disabled).toBe(true));

    releaseOld?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(next.open.disabled, "the old answer must not unlock the next Bot").toBe(true);
    expect(view.container.textContent).not.toContain("the old bot failed");

    releaseNext?.();
    await waitFor(() => expect(next.open.disabled).toBe(false));
    expect(view.container.textContent).not.toContain("the old bot failed");
  });

  it("another Bot's Library starts without the last one's note", async () => {
    desktopShell({ open: { ok: true, revealed: true } });
    const { view, setCurrent } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const { open } = rowControls({ container: view.container });
    fireEvent.click(open);
    await waitFor(() =>
      expect(view.container.textContent).toContain("Showed the file in the file manager"),
    );

    setCurrent(otherBot);
    await waitFor(() => expect(view.container.querySelector('[role="status"]')).toBeNull());
    expect(view.container.textContent).not.toContain("Showed the file");
    expect(view.container.querySelector(".bot-library__open")).not.toBeNull();
  });

  it("reads the next Bot's pins while the previous Bot's pin write is on its way", async () => {
    const fileOne = fileOf({ id: "f1", name: "one.txt", author: { kind: "bot", id: "b1" } });
    const fileTwo = fileOf({ id: "f2", name: "two.txt", author: { kind: "bot", id: "b2" } });
    let releasePin: (() => void) | undefined;
    const command = vi.fn(async (name: string, args: { bot?: string; scope?: string }) => {
      if (name === "page_library") {
        const target = args.bot;
        return {
          bot: target,
          pages: [],
          files: [target === "b1" ? fileOne : fileTwo],
          pins: target === "b2" ? [{ item_kind: "file", item_id: "f2" }] : [],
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
    const staged = { command } as unknown as Commands;
    const { view, setCurrent } = renderLibrary(bot, staged);
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="f1"]')).toBeTruthy(),
    );

    const pin = view.container.querySelector<HTMLButtonElement>('[data-pin-key="file:f1"]');
    if (!pin) throw new Error("no pin control on the first Bot's row");
    flush(() => fireEvent.click(pin));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("library_pin_set", {
        scope: "b1",
        item_kind: "file",
        item_id: "f1",
        pinned: true,
      }),
    );

    // The next Bot's Library reads its own pins while the first Bot's write is
    // still in flight: the old write must not swallow them.
    setCurrent(otherBot);
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="f2"]')).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        view.container
          .querySelector<HTMLButtonElement>('[data-pin-key="file:f2"]')
          ?.getAttribute("aria-pressed"),
      ).toBe("true"),
    );
    expect(
      [...view.container.querySelectorAll<HTMLElement>(".bot-library__group-title")].map(
        (known) => known.textContent,
      ),
    ).toContain("Pinned");

    // The first Bot's write landing changes nothing about the Bot on screen.
    releasePin?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(
      view.container
        .querySelector<HTMLButtonElement>('[data-pin-key="file:f2"]')
        ?.getAttribute("aria-pressed"),
    ).toBe("true");
  });
});

function pageSummary(overrides: Partial<PageSummary> = {}): PageSummary {
  return {
    id: "pg1",
    chat: "h1",
    title: "Lesson",
    current_version: 1,
    owner: "u1",
    bot: "b1",
    access: { kind: "owner_only" },
    shared: false,
    updated: "2026-01-01T00:00:00.000Z",
    ...overrides,
  };
}

function pageCard(page: string): NonNullable<Message["card"]> {
  return { kind: "page", input: { page, version: 1 } };
}

describe("the Bot Library's way to a loaded conversation row", () => {
  it("offers a named locate entry for one exact File reference beside the row's own controls", async () => {
    const onLocate = vi.fn();
    const { view } = renderLibrary(bot, libraryCommands([file], []), {
      chatId: "h1",
      messages: [docMessage("m1", ["lf1"])],
      onLocate,
    });
    const locate = await waitFor(() =>
      view.getByRole("button", { name: "Show report.html in conversation" }),
    );
    const entry = view.container.querySelector<HTMLElement>('[data-library-locate="file:lf1"]');
    expect(entry).toBe(locate);
    // The entry is a sibling of the row control, never nested inside a link or
    // button that would mix its action with opening the File.
    expect(entry?.closest("a, button")).toBe(entry);
    expect(entry?.closest("[data-library-file]")).toBeNull();
    expect(view.container.querySelector("a[download]")).toBeTruthy();
    expect(view.getByRole("button", { name: "Pin report.html" })).toBeTruthy();

    flush(() => fireEvent.click(locate));
    expect(onLocate).toHaveBeenCalledWith({
      kind: "file",
      chatId: "h1",
      messageId: "m1",
      fileId: "lf1",
      name: "report.html",
    });
  });

  it("updates the entry as loaded Messages change and hides it when the reference is not unique or not loaded", async () => {
    const [messages, setMessages] = createSignal<Message[]>([docMessage("m1", ["lf1"])]);
    const { view } = renderLibrary(bot, libraryCommands([file], []), {
      chatId: "h1",
      messages,
      onLocate: vi.fn(),
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-locate="file:lf1"]')).toBeTruthy(),
    );
    flush(() => setMessages([docMessage("m1", ["lf1"]), docMessage("m2", ["lf1"])]));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-locate="file:lf1"]')).toBeNull(),
    );
    flush(() => setMessages([docMessage("m2", ["lf1"])]));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-locate="file:lf1"]')).toBeTruthy(),
    );
    // Another Chat's Message, a stored-only File, and a Message in a Thread
    // never produce an entry.
    for (const messagesInChat of [
      [docMessage("m1", ["lf1"], { chat: "h2" })],
      [],
      [docMessage("m1", ["lf1"], { thread_id: "root" })],
    ] as const) {
      flush(() => setMessages([...messagesInChat] as Message[]));
      expect(view.container.querySelector("[data-library-locate]")).toBeNull();
    }
  });

  it("resolves a Page only by one Page Card naming it, and keeps Page opening separate", async () => {
    const onLocate = vi.fn();
    const page = pageSummary();
    const { view } = renderLibrary(bot, libraryCommands([], [page]), {
      chatId: "h1",
      messages: [docMessage("m1", [], { card: pageCard("pg1") })],
      onLocate,
    });
    const locate = await waitFor(() =>
      view.getByRole("button", { name: "Show Lesson in conversation" }),
    );
    expect(locate.getAttribute("data-library-locate")).toBe("page:pg1");
    expect(view.container.querySelector('[data-library-page="pg1"]')).toBeTruthy();
    flush(() => fireEvent.click(locate));
    expect(onLocate).toHaveBeenCalledWith({
      kind: "page",
      chatId: "h1",
      messageId: "m1",
      pageId: "pg1",
      name: "Lesson",
    });
    expect(view.container.querySelector(".page-viewer")).toBeNull();

    // A second Page Card for the same Page is ambiguous; no entry.
    view.unmount();
    const ambiguous = renderLibrary(bot, libraryCommands([], [page]), {
      chatId: "h1",
      messages: [
        docMessage("m1", [], { card: pageCard("pg1") }),
        docMessage("m2", [], { card: pageCard("pg1") }),
      ],
      onLocate: vi.fn(),
    });
    await waitFor(() =>
      expect(ambiguous.view.container.querySelector('[data-library-page="pg1"]')).toBeTruthy(),
    );
    expect(ambiguous.view.container.querySelector("[data-library-locate]")).toBeNull();
  });

  it("shows no locate entry when the Library is opened without a single Chat context", async () => {
    const { view } = renderLibrary(bot, libraryCommands([file], [pageSummary()]), {
      chatId: null,
      messages: [docMessage("m1", ["lf1"], { card: pageCard("pg1") })],
      onLocate: vi.fn(),
    });
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    expect(view.container.querySelector("[data-library-locate]")).toBeNull();
  });
});

describe("the Bot Library's search", () => {
  it("names the current Bot in an empty Library when switching Bots or languages", async () => {
    const { view, setCurrent } = renderLibrary(bot, libraryCommands([]));
    await view.findByText("Files and Pages from Sage will appear here.");
    expect(view.queryByRole("searchbox")).toBeNull();
    expect(view.queryByRole("button", { name: "All" })).toBeNull();
    flush(() => setCurrent(otherBot));
    flush(() => setLocale("zh-CN"));
    await view.findByText("Robin 发来的文件和页面会出现在这里。");
  });
});

describe("the Bot Library's row menus", () => {
  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
    Reflect.deleteProperty(window, "nehaDesktop");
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

  function menuActions(): string[] {
    return [...document.querySelectorAll<HTMLElement>("[data-row-menu-action]")].map(
      (item) => item.dataset.rowMenuAction ?? "",
    );
  }

  function menuItem(id: string): HTMLButtonElement {
    const item = document.querySelector<HTMLButtonElement>(`[data-row-menu-action="${id}"]`);
    if (!item) throw new Error(`no menu item ${id}`);
    return item;
  }

  async function openRowMenu(target: Element): Promise<void> {
    flush(() => rightClick(target));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
  }

  function pageDownloads(answer: (url: string) => Response | undefined) {
    const requests: string[] = [];
    const saved: Array<{ href: string; name: string }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      requests.push(url);
      return answer(url) ?? new Response("not found", { status: 404 });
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

  const pdfFile = () => fileOf({ id: "lf1", name: "report.pdf", media_type: "application/pdf" });
  const sheetFile = () =>
    fileOf({
      id: "lf2",
      name: "budget.xlsx",
      media_type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    });

  it("offers preview, download, locate, and pin on a browser File row", async () => {
    const pdf = pdfFile();
    const onLocate = vi.fn();
    const command = vi.fn(
      async (
        name: string,
        args: { bot?: string; scope?: string; item_kind?: string; item_id?: string },
      ) => {
        if (name === "page_library") return { bot: args.bot, pages: [], files: [pdf], pins: [] };
        if (name === "library_pin_set") return {};
        throw new Error(`unexpected ${name}`);
      },
    );
    const { view } = renderLibrary(bot, { command } as unknown as Commands, {
      chatId: "h1",
      messages: [docMessage("m1", ["lf1"])],
      onLocate,
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="lf1"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLElement>('[data-library-file="lf1"]');
    const preview = view.container.querySelector<HTMLButtonElement>(
      '[data-library-preview="file:lf1"]',
    );
    expect(preview?.getAttribute("aria-label")).toBe("View PDF report.pdf");

    await openRowMenu(row!);
    expect(menuActions()).toEqual(["preview", "download", "locate", "pin"]);
    flush(() => fireEvent.click(menuItem("preview")));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog.querySelector("iframe")?.getAttribute("src")).toBe("/api/files/lf1?inline=1");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close preview" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    await openRowMenu(row!);
    flush(() => fireEvent.click(menuItem("locate")));
    expect(onLocate).toHaveBeenCalledWith({
      kind: "file",
      chatId: "h1",
      messageId: "m1",
      fileId: "lf1",
      name: "report.pdf",
    });

    const clicked: Array<{ href: string; name: string }> = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      clicked.push({ href: this.href, name: this.download });
    });
    await openRowMenu(row!);
    flush(() => fireEvent.click(menuItem("download")));
    expect(clicked).toHaveLength(1);
    expect(new URL(clicked[0]?.href ?? "").pathname).toBe("/api/files/lf1");
    expect(clicked[0]?.name).toBe("report.pdf");

    await openRowMenu(row!);
    flush(() => fireEvent.click(menuItem("pin")));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("library_pin_set", {
        scope: "b1",
        item_kind: "file",
        item_id: "lf1",
        pinned: true,
      }),
    );
  });

  it("previews an Office document row through the document reader and names its substituted fonts", async () => {
    const fetch = vi.spyOn(globalThis, "fetch").mockResolvedValue(convertedPdf(["SimSun"]));
    blobUrls();
    const { view } = renderLibrary(bot, libraryCommands([sheetFile()], []));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="lf2"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLElement>('[data-library-file="lf2"]');
    const preview = view.container.querySelector<HTMLButtonElement>(
      '[data-library-preview="file:lf2"]',
    );
    expect(preview?.getAttribute("aria-label")).toBe("View document budget.xlsx");

    await openRowMenu(row!);
    expect(menuActions()).toEqual(["preview", "download", "pin"]);
    expect(menuItem("preview").getAttribute("aria-label")).toBe("View document budget.xlsx");
    flush(() => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    fireEvent.click(preview!, { detail: 1 });
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(fetch).toHaveBeenCalledWith("/api/files/lf2/preview", expect.anything());
    await waitFor(() => expect(dialog.querySelector("iframe")?.getAttribute("src")).toBe("blob:1"));
    expect(dialog.querySelector(".pdf-preview__fonts")?.textContent).toBe(
      "Some document fonts are not installed on this device and were substituted: SimSun. Layout may differ slightly from Microsoft Office.",
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close preview" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("keeps an Office document row a download while the Space has no document engine", async () => {
    spaceConvertsDocuments(false);
    const { view } = renderLibrary(bot, libraryCommands([sheetFile()], []));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="lf2"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLElement>('[data-library-file="lf2"]');
    expect(row?.tagName).toBe("A");
    expect(row?.getAttribute("href")).toBe("/api/files/lf2");
    expect(row?.getAttribute("download")).toBe("budget.xlsx");
    expect(view.container.querySelector('[data-library-preview="file:lf2"]')).toBeNull();
    await openRowMenu(row!);
    expect(menuActions()).toEqual(["download", "pin"]);
    flush(() => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    // A Space that predates the field, or one with an engine, keeps the reader.
    flush(() => spaceConvertsDocuments(undefined));
    expect(
      view.container
        .querySelector<HTMLButtonElement>('[data-library-preview="file:lf2"]')
        ?.getAttribute("aria-label"),
    ).toBe("View document budget.xlsx");
  });

  it("previews an image row, keeps native menu on the thumbnail, and offers the File menu on the row text", async () => {
    const photo = fileOf({ id: "img1", name: "photo.png", media_type: "image/png" });
    const { view } = renderLibrary(bot, libraryCommands([photo], []));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="img1"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLElement>('[data-library-file="img1"]');
    const preview = view.container.querySelector<HTMLButtonElement>(
      '[data-library-preview="file:img1"]',
    );
    expect(preview?.getAttribute("aria-label")).toBe("View image photo.png");
    expect(preview?.querySelector("img")?.getAttribute("src")).toBe(
      "/api/files/img1?inline=1&thumb=sm",
    );

    // Right-clicking the rendered thumbnail keeps the browser's image menu.
    const thumbEvent = rightClick(preview!.querySelector("img")!);
    expect(thumbEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();

    // Right-clicking the row text (no <img>) opens the short-label File menu.
    await openRowMenu(row!);
    expect(menuActions()).toEqual(["preview", "download", "pin"]);
    expect(menuItem("preview").textContent?.trim()).toBe("Preview");
    expect(menuItem("preview").getAttribute("aria-label")).toBe("View image photo.png");
    expect(menuItem("pin").textContent?.trim()).toBe("Pin");
    expect(menuItem("pin").getAttribute("aria-label")).toBe("Pin photo.png");
    flush(() => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());

    flush(() => fireEvent.click(preview!, { detail: 1 }));
    await waitFor(() => expect(document.querySelector(".file-lightbox__image")).toBeTruthy());
    expect(
      document.querySelector<HTMLImageElement>(".file-lightbox__image")?.getAttribute("src"),
    ).toBe("/api/files/img1?inline=1");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close image" })));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
  });

  it("steps through the visible image rows in one lightbox", async () => {
    const first = fileOf({
      id: "img1",
      name: "one.png",
      media_type: "image/png",
      at: "2026-01-01T00:02:00.000Z",
    });
    const second = fileOf({
      id: "img2",
      name: "two.png",
      media_type: "image/png",
      at: "2026-01-01T00:01:00.000Z",
    });
    const { view } = renderLibrary(bot, libraryCommands([first, second], []));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="img1"]')).toBeTruthy(),
    );
    const preview = view.container.querySelector<HTMLButtonElement>(
      '[data-library-preview="file:img1"]',
    );
    flush(() => fireEvent.click(preview!, { detail: 1 }));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(within(dialog).getByText("1 of 2")).toBeTruthy();
    flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/img2?inline=1");
    expect(within(dialog).getByText("2 of 2")).toBeTruthy();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close image" })));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
  });

  it("runs desktop open and save from the File row menu and rests while busy", async () => {
    let release: (() => void) | undefined;
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi.fn(
        () =>
          new Promise((resolve) => {
            release = () => resolve({ ok: true });
          }),
      ),
      saveSpaceFileAs: vi.fn(async () => ({ ok: true })),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    const { view } = renderLibrary(bot, libraryCommands([pdfFile()], []));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-file="lf1"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLElement>('[data-library-file="lf1"]');
    const open = row!.querySelector<HTMLButtonElement>(".bot-library__open");
    if (!open) throw new Error("no desktop File row control");

    await openRowMenu(open);
    expect(menuActions()).toEqual(["preview", "open", "save", "pin"]);
    flush(() => fireEvent.click(menuItem("open")));
    await waitFor(() => expect(shell.openSpaceFile).toHaveBeenCalledWith("lf1", "report.pdf"));
    await waitFor(() => expect(open.disabled).toBe(true));

    await openRowMenu(open);
    expect(menuItem("open").disabled).toBe(true);
    expect(menuItem("save").disabled).toBe(true);
    release?.();
    await waitFor(() => expect(menuItem("open").disabled).toBe(false));
    flush(() => fireEvent.click(menuItem("save")));
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledWith("lf1", "report.pdf"));
  });

  it("opens a Page row menu with open, export, locate, and pin, and exports its current version", async () => {
    const page = pageSummary({ id: "pg1", title: "Lesson", current_version: 3 });
    const onLocate = vi.fn();
    const command = vi.fn(
      async (
        name: string,
        args: { bot?: string; page?: string; scope?: string; item_kind?: string; item_id?: string },
      ) => {
        if (name === "page_library") {
          return { bot: args.bot, pages: [page], files: [], pins: [] };
        }
        if (name === "library_pin_set") return {};
        if (name === "page_show") {
          return pageOf({ id: "pg1", title: "Lesson", current_version: 3 });
        }
        throw new Error(`unexpected ${name}`);
      },
    );
    const download = pageDownloads((url) =>
      url.endsWith("/content?v=3")
        ? new Response("<html>offline</html>", { status: 200 })
        : undefined,
    );
    const { view } = renderLibrary(bot, { command } as unknown as Commands, {
      chatId: "h1",
      messages: [docMessage("m1", [], { card: pageCard("pg1") })],
      onLocate,
    });
    const pageRow = () => view.container.querySelector<HTMLElement>('[data-library-page="pg1"]');
    await waitFor(() => expect(pageRow()).toBeTruthy());

    await openRowMenu(pageRow()!);
    expect(menuActions()).toEqual(["open", "export", "locate", "pin"]);
    flush(() => fireEvent.click(menuItem("locate")));
    expect(onLocate).toHaveBeenCalledWith({
      kind: "page",
      chatId: "h1",
      messageId: "m1",
      pageId: "pg1",
      name: "Lesson",
    });

    await openRowMenu(pageRow()!);
    flush(() => fireEvent.click(menuItem("export")));
    await waitFor(() => expect(download.saved).toHaveLength(1));
    expect(download.requests).toEqual(["/api/pages/pg1/download", "/api/pages/pg1/content?v=3"]);
    expect(download.saved[0]?.name).toBe("Lesson.html");

    await openRowMenu(pageRow()!);
    flush(() => fireEvent.click(menuItem("pin")));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("library_pin_set", {
        scope: "b1",
        item_kind: "page",
        item_id: "pg1",
        pinned: true,
      }),
    );

    await waitFor(() => expect(pageRow()).toBeTruthy());
    await openRowMenu(pageRow()!);
    flush(() => fireEvent.click(menuItem("open")));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeTruthy());
  });

  it("shows a refused Page export in the Library's error banner", async () => {
    const download = pageDownloads(() => undefined);
    const { view } = renderLibrary(bot, libraryCommands([], [pageSummary()]));
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-page="pg1"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLElement>('[data-library-page="pg1"]');
    await openRowMenu(row!);
    flush(() => fireEvent.click(menuItem("export")));
    await waitFor(() =>
      expect(view.container.textContent).toContain("The page could not be downloaded."),
    );
    expect(download.requests).toEqual(["/api/pages/pg1/download", "/api/pages/pg1/content?v=1"]);
  });

  it("closes a Page and clears its history step when popstate never arrives", async () => {
    const page = pageSummary({ id: "pg1", title: "Lesson" });
    const command = vi.fn(async (name: string, args: { bot?: string }) => {
      if (name === "page_library") return { bot: args.bot, pages: [page], files: [] };
      if (name === "page_show") return pageOf({ id: "pg1", title: "Lesson", current_version: 3 });
      throw new Error(`unexpected ${name}`);
    });
    const { view } = renderLibrary(bot, { command } as unknown as Commands);
    await waitFor(() =>
      expect(view.container.querySelector('[data-library-page="pg1"]')).toBeTruthy(),
    );
    const row = view.container.querySelector<HTMLButtonElement>('[data-library-page="pg1"]');
    if (!row) throw new Error("no Page row");
    history.replaceState({ view: "bot-overview" }, "");
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(view.getByRole("dialog", { name: "Lesson" })).toBeTruthy());
    const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
    vi.useFakeTimers();
    try {
      flush(() => fireEvent.click(view.getByRole("button", { name: "Back" })));
      expect(back).toHaveBeenCalledTimes(1);
      expect(view.getByRole("dialog", { name: "Lesson" })).toBeTruthy();
      await vi.advanceTimersByTimeAsync(300);
      flush();
      expect(view.queryByRole("dialog", { name: "Lesson" })).toBeNull();
      expect((history.state as { libraryPage?: unknown } | null)?.libraryPage).toBeNull();
    } finally {
      vi.useRealTimers();
      history.replaceState(null, "");
    }
  });
});
