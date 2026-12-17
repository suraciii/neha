import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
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

function renderLibrary() {
  return render(() => (
    <BotLibrary
      bot={bot}
      account={account}
      users={[] as User[]}
      boards={[] as BoardView[]}
      commands={commands}
      pageEvents={0}
      fileEvents={0}
    />
  ));
}

// The desktop shell the case needs, with the answers a File action reads.
function desktopShell(answers: { open?: unknown } = {}) {
  const shell = {
    openSpaces: () => {},
    openSpaceFile: vi.fn(async () => answers.open ?? { ok: true }),
    saveSpaceFileAs: vi.fn(async () => ({ ok: true })),
  };
  Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
  return shell;
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("the Bot Library's File rows", () => {
  it("a browser keeps the row's download link", async () => {
    const view = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const row = view.container.querySelector<HTMLAnchorElement>("[data-library-file]");
    expect(row?.tagName).toBe("A");
    expect(row?.download).toBe("report.html");
    expect(view.queryByRole("button", { name: "Open" })).toBeNull();
  });

  it("the desktop shell offers open and save instead", async () => {
    const shell = desktopShell();
    const view = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    const row = view.container.querySelector<HTMLElement>("[data-library-file]");
    expect(row?.querySelector("a[download]")).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Open" }));
    await waitFor(() => expect(shell.openSpaceFile).toHaveBeenCalledWith("lf1", "report.html"));

    fireEvent.click(view.getByRole("button", { name: "Save as…" }));
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledWith("lf1", "report.html"));
    expect(view.container.textContent).not.toContain("Showed the file");
  });

  it("a revealed executable leaves one quiet line", async () => {
    desktopShell({ open: { ok: true, revealed: true } });
    const view = renderLibrary();
    await waitFor(() => expect(view.container.querySelector("[data-library-file]")).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Open" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Showed the file in the file manager"),
    );
  });
});
