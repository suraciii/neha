import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Commands, PageView, User } from "@/shared/api";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/shortcuts";
import PageViewer from "./PageViewer";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const users: User[] = [{ id: "u2", display_name: "Bo", role: "member", authenticator: false }];

function page(overrides: Partial<PageView> = {}): PageView {
  return {
    id: "pg1",
    chat: "h1",
    owner: "u1",
    bot: "b1",
    title: "Q3 report",
    access: { kind: "owner_only" },
    read_only: false,
    current_version: 2,
    media_type: "text/html",
    size: 120,
    sha256: "ef".repeat(32),
    created: "2026-01-01T00:00:00.000Z",
    updated: "2026-01-01T00:00:00.000Z",
    seq: "5",
    ...overrides,
  };
}

type Answer = (name: string) => unknown | Promise<unknown>;

const keyListeners = new Set<(event: KeyboardEvent) => void>();

function board(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

function setup(
  start: PageView,
  answer: Answer,
  boards: BoardView[] = [board()],
  soloLocal = false,
) {
  const commands = {
    command: vi.fn(async (name: string) => answer(name)),
  } as unknown as Commands;
  const onClose = vi.fn();
  // The shell owns the Escape dispatch; keep the same path so the test checks
  // the viewer against the real shortcut layer.
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  keyListeners.add(onKeyDown);
  document.addEventListener("keydown", onKeyDown);
  const view = render(() => (
    <PageViewer
      page={start.id}
      commands={commands}
      account={account}
      users={users}
      boards={boards}
      soloLocal={soloLocal}
      pageEvents={0}
      onClose={onClose}
    />
  ));
  return { view, commands, onClose };
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

// The Page viewer's Share dialog is a DialogShell and its Delete confirmation
// is a ConfirmDialog; both render in the document portal, so the test looks
// for their controls there.
function sheet(selector: string): HTMLElement | null {
  return document.querySelector<HTMLElement>(selector);
}

function button(container: ParentNode, label: string): HTMLButtonElement {
  const found = [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button in the view`);
  return found;
}

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  for (const listener of keyListeners) document.removeEventListener("keydown", listener);
  keyListeners.clear();
  vi.restoreAllMocks();
});

describe("PageViewer", () => {
  it("keeps a Group Page's access when Save changes nothing", async () => {
    const groupPage = page({ access: { kind: "group" } });
    const h = setup(groupPage, (name) => (name === "page_sharing" ? groupPage : groupPage));
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    fireEvent.click(button(h.view.container, "Share"));
    await waitFor(() => expect(sheet(".page-share")).toBeTruthy());
    // Group access has no radio of its own; Save must return it unchanged
    // instead of narrowing the Page to its owner.
    fireEvent.click(button(document, "Save"));

    await waitFor(() =>
      expect(h.commands.command).toHaveBeenCalledWith("page_sharing", {
        page: "pg1",
        access: { kind: "group" },
      }),
    );
    await waitFor(() => expect(sheet(".page-share")).toBeNull());
  });

  it("names a Board Page's Board and switches its sharing away", async () => {
    const boardPage = page({ chat: "board1", access: { kind: "board" } });
    const h = setup(boardPage, () => boardPage);
    await waitFor(() =>
      expect(element(h.view.container, ".page-viewer__meta").textContent).toContain(
        "Shared with Launch",
      ),
    );

    fireEvent.click(button(h.view.container, "Share"));
    await waitFor(() => expect(sheet(".page-share")).toBeTruthy());
    const choice = document.querySelector<HTMLInputElement>(".page-share input[value=board]");
    expect(choice?.checked).toBe(true);
    expect(choice?.disabled).toBe(false);
    // Switching away is a real choice, so Save is available.
    fireEvent.change(
      document.querySelector<HTMLInputElement>(".page-share input[value=owner_only]")!,
      {
        target: { checked: true },
      },
    );
    await waitFor(() => expect(button(document, "Save").disabled).toBe(false));
    fireEvent.click(button(document, "Save"));
    await waitFor(() =>
      expect(h.commands.command).toHaveBeenCalledWith("page_sharing", {
        page: "pg1",
        access: { kind: "owner_only" },
      }),
    );
  });

  it("keeps the Share dialog open while the Space writes the choice", async () => {
    let finish: (value: PageView) => void = () => {};
    const writing = new Promise<PageView>((resolve) => {
      finish = resolve;
    });
    const shown = page();
    const h = setup(shown, (name) => (name === "page_sharing" ? writing : shown));
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    fireEvent.click(button(h.view.container, "Share"));
    await waitFor(() => expect(sheet(".page-share")).toBeTruthy());
    fireEvent.click(button(document, "Save"));
    await waitFor(() => expect(button(document, "Working…")).toBeTruthy());

    // Escape waits for the answer instead of dismissing a dialog whose write is
    // still in flight.
    fireEvent.keyDown(document, { key: "Escape" });
    expect(sheet(".page-share")).toBeTruthy();
    expect(h.onClose).not.toHaveBeenCalled();

    finish(shown);
    await waitFor(() => expect(sheet(".page-share")).toBeNull());
  });

  it("keeps the Delete confirmation open while the Space deletes", async () => {
    let finish: () => void = () => {};
    const deleting = new Promise<void>((resolve) => {
      finish = resolve;
    });
    const shown = page();
    const h = setup(shown, (name) => (name === "page_delete" ? deleting : shown));
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    fireEvent.click(button(h.view.container, "Delete"));
    await waitFor(() => expect(sheet(".page-viewer__confirm")).toBeTruthy());
    const confirmation = sheet(".page-viewer__confirm");
    expect(confirmation?.getAttribute("role")).toBe("alertdialog");
    expect(confirmation?.getAttribute("aria-describedby")).toBe(
      sheet(".page-viewer__confirm-text")?.id,
    );
    await waitFor(() => expect(document.activeElement).toBe(button(document, "Cancel")));
    fireEvent.click(button(document, "Delete page"));
    await waitFor(() => expect(button(document, "Working…")).toBeTruthy());

    fireEvent.keyDown(document, { key: "Escape" });
    expect(sheet(".page-viewer__confirm")).toBeTruthy();
    expect(h.onClose).not.toHaveBeenCalled();

    finish();
    await waitFor(() => expect(h.onClose).toHaveBeenCalled());
  });

  it("renders one head: a Back control, the title, and the Page's meta line", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const head = element(h.view.container, ".page-viewer__head");
    expect(head.classList.contains("page__head")).toBe(true);
    expect(head.querySelector(".page__head-inner--wide")).toBeTruthy();
    expect(head.querySelector("button.icon-btn")?.getAttribute("aria-label")).toBe("Back");
    expect(head.querySelector(".page__titles h1")?.textContent).toBe("Q3 report");
    expect(element(h.view.container, ".page-viewer__meta").textContent).toContain("Version 2");
  });

  it("drops Share and the access label in a personal Local Deployment", async () => {
    const h = setup(page({ access: { kind: "owner_only" } }), () => page(), [board()], true);
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    const actions = [
      ...h.view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__actions button"),
    ].map((known) => known.textContent?.trim());
    expect(actions).toEqual(["Rename", "Delete"]);
    expect(() => button(h.view.container, "Share")).toThrow();
    expect(sheet(".page-share")).toBeNull();

    // Kind and version stay, with no trailing access label or its separator.
    const meta = element(h.view.container, ".page-viewer__meta").textContent ?? "";
    expect(meta).toContain("Page");
    expect(meta).toContain("Version 2");
    expect(meta).not.toContain("Only you");
    expect(meta.split("·")).toHaveLength(2);
  });

  it("closes an open Share dialog when the Space becomes a personal Local one", async () => {
    const shown = page();
    const [solo, setSolo] = createSignal(false);
    const commands = {
      command: vi.fn(async () => shown),
    } as unknown as Commands;
    const view = render(() => (
      <PageViewer
        page={shown.id}
        commands={commands}
        account={account}
        users={users}
        boards={[board()]}
        soloLocal={solo()}
        pageEvents={0}
        onClose={() => {}}
      />
    ));
    await waitFor(() => expect(element(view.container, ".page-viewer__frame")).toBeTruthy());
    fireEvent.click(button(view.container, "Share"));
    await waitFor(() => expect(sheet(".page-share")).toBeTruthy());

    flush(() => setSolo(true));
    await waitFor(() => expect(sheet(".page-share")).toBeNull());
  });
});
