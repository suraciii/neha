import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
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
import { fileOf } from "@/test/fakeSpace";
import { pinStorageKey } from "../model/library";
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
    expect(save.getAttribute("title")).toBe("Save report.html as…");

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

  it("sends no page_library after it unmounts while carrying legacy pins", async () => {
    localStorage.setItem(pinStorageKey(account.id, bot.id), JSON.stringify(["file:f1"]));
    const pageReads: string[] = [];
    let pinWrites = 0;
    let releasePin: (() => void) | undefined;
    const command = vi.fn(async (name: string, args: { bot?: string }) => {
      if (name === "page_library") {
        pageReads.push(args.bot ?? "");
        return { bot: args.bot, pages: [], files: [file], pins: [] };
      }
      if (name === "library_pin_set") {
        pinWrites += 1;
        await new Promise<void>((resolve) => {
          releasePin = resolve;
        });
        return {};
      }
      throw new Error(`unexpected ${name}`);
    });
    const staged = { command } as unknown as Commands;
    const { view } = renderLibrary(bot, staged);

    await waitFor(() => expect(pageReads).toHaveLength(1));
    await waitFor(() => expect(pinWrites).toBe(1));
    // The reader leaves while the legacy pin write is still on its way: the
    // read that follows that write belongs to no mounted Library.
    cleanup();
    releasePin?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(pageReads).toEqual(["b1"]);
    expect(pinWrites).toBe(1);
    expect(view.container.querySelector("[data-library-file]")).toBeNull();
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
  it("stacks a full-width search over the kind filters once the Library has rows, and hides it when empty", async () => {
    const { view } = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    // The search and the filters are one column: the search never squeezes
    // the four-way control beside it in the narrow drawer.
    const tools = view.container.querySelector(".bot-library__tools");
    expect(tools).toBeTruthy();
    expect(tools?.children[0]?.classList.contains("bot-library__search")).toBe(true);
    expect(tools?.children[1]?.classList.contains("bot-library__filters")).toBe(true);
    expect(tools?.querySelector(".search-input--sm")).toBeTruthy();

    // An empty Library keeps its quiet state with nothing to search.
    const empty = {
      command: vi.fn(async (name: string, args: { bot: string }) => ({
        bot: args.bot,
        pages: [],
        files: [],
        pins: [],
      })),
    } as unknown as Commands;
    const bare = render(() => (
      <BotLibrary
        bot={bot}
        account={account}
        users={[] as User[]}
        boards={[] as BoardView[]}
        commands={empty}
        pageEvents={0}
        fileEvents={0}
      />
    ));
    await waitFor(() => expect(bare.container.querySelector(".bot-library__empty")).toBeTruthy());
    expect(bare.container.querySelector(".bot-library__search")).toBeNull();
  });
});
