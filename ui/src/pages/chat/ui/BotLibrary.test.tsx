import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Bot, Commands, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fileOf } from "@/test/fakeSpace";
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
function renderLibrary(shown = bot) {
  const [current, setCurrent] = createSignal(shown);
  const view = render(() => (
    <BotLibrary
      bot={current()}
      account={account}
      users={[] as User[]}
      boards={[] as BoardView[]}
      commands={commands}
      pageEvents={0}
      fileEvents={0}
    />
  ));
  return { view, setCurrent };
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
