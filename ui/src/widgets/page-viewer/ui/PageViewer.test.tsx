import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  BoardView,
  Commands,
  Group,
  PageView,
  ResolvedEntity,
  User,
} from "@/shared/api";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  modalStackDepth,
  setTheme,
  shortcutFor,
} from "@/shared/lib/interaction";
import { EntityRefProvider, type EntityRefResolver } from "@/shared/ui/Markdown";
import PageViewer from "./PageViewer";

const ENTITY_ID = "0190a5b0-1234-7abc-8def-1234567890ab";

function withUserActivation(active: boolean | undefined): () => void {
  const original = Object.getOwnPropertyDescriptor(navigator, "userActivation");
  if (active === undefined) {
    Reflect.deleteProperty(navigator, "userActivation");
  } else {
    Object.defineProperty(navigator, "userActivation", {
      configurable: true,
      value: { isActive: active },
    });
  }
  return () => {
    if (original) Object.defineProperty(navigator, "userActivation", original);
    else Reflect.deleteProperty(navigator, "userActivation");
  };
}

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const users: User[] = [{ id: "u2", display_name: "Bo", role: "member", authenticator: false }];

// The public link the Space answers with once the owner enables it. The wire
// type carries it after the next `just wire-types`; the viewer reads it
// through that shape, so the test builds the view the same way.
const publicLink = { url: "https://pages.example.test/p/abc123", enabled_at: "2026-01-01" };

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

function group(overrides: Partial<Group> = {}): Group {
  return {
    id: "group1",
    owner: "u1",
    name: "Design",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
    status: "idle",
    active_runs: [],
    deleted_bots: [],
    ...overrides,
  } as unknown as Group;
}

interface Options {
  boards?: BoardView[];
  groups?: Group[];
  soloLocal?: boolean;
  publicPagesEnabled?: boolean;
  docked?: boolean;
}

function setup(start: PageView, answer: Answer, options: Options = {}) {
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
  const [page, setPage] = createSignal(start.id);
  // A sibling stands in for the Chat the viewer covers or stands beside.
  const view = render(() => (
    <div>
      <div data-sibling />
      <PageViewer
        page={page()}
        commands={commands}
        account={account}
        users={users}
        groups={options.groups ?? [group()]}
        boards={options.boards ?? [board()]}
        soloLocal={options.soloLocal}
        publicPagesEnabled={options.publicPagesEnabled}
        docked={options.docked}
        pageEvents={0}
        onClose={onClose}
      />
    </div>
  ));
  return { view, commands, onClose, setPage };
}

function element<T extends Element>(container: ParentNode, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

// The Page viewer's Share dialog, its Delete confirmation, and its export
// popover render in the document portal, so the test looks for them there.
function sheet(selector: string): HTMLElement | null {
  return document.querySelector<HTMLElement>(selector);
}

function requiredSheet(selector: string): HTMLElement {
  const found = sheet(selector);
  if (!found) throw new Error(`no ${selector} in the portal`);
  return found;
}

function button(container: ParentNode, label: string): HTMLButtonElement {
  const found = [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button in the view`);
  return found;
}

// The owner's one Share & export trigger, named by its accessible label.
function exportTrigger(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = [
    ...view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__actions button"),
  ].find((known) => known.getAttribute("aria-haspopup") === "dialog");
  if (!found) throw new Error("no Share & export trigger in the view");
  return found;
}

// The owner's overflow menu, named by its accessible label.
function moreTrigger(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = [
    ...view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__actions button"),
  ].find((known) => known.getAttribute("aria-haspopup") === "menu");
  if (!found) throw new Error("no more-actions trigger in the view");
  return found;
}

async function openExport(view: ReturnType<typeof render>): Promise<HTMLElement> {
  fireEvent.click(exportTrigger(view));
  await waitFor(() => expect(sheet(".page-export")).toBeTruthy());
  return requiredSheet(".page-export");
}

// The Share dialog opens from the export popover's one way into it.
async function openShare(view: ReturnType<typeof render>): Promise<void> {
  await openExport(view);
  fireEvent.click(button(requiredSheet(".page-export"), "Change"));
  await waitFor(() => expect(sheet(".page-share")).toBeTruthy());
}

async function openRename(view: ReturnType<typeof render>): Promise<HTMLInputElement> {
  fireEvent.click(moreTrigger(view));
  await waitFor(() => expect(sheet(".action-menu")).toBeTruthy());
  fireEvent.click(button(requiredSheet(".action-menu"), "Rename"));
  return waitFor(() => element<HTMLInputElement>(view.container, 'input[name="page_title"]'));
}

// The Page's HTML as the fake Space serves it, and the record of every
// request and every download the viewer made.
function downloads(answer: (url: string) => Response | undefined) {
  const requests: Array<{ url: string; init?: RequestInit }> = [];
  const saved: Array<{ href: string; name: string }> = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    requests.push({ url, init });
    return answer(url) ?? new Response("not found", { status: 404 });
  });
  Object.defineProperty(URL, "createObjectURL", {
    configurable: true,
    value: vi.fn(() => "blob:page-html"),
  });
  const revoke = vi.fn();
  Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
    this: HTMLAnchorElement,
  ) {
    saved.push({ href: this.href, name: this.download });
  });
  return { requests, saved, revoke };
}

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

function printResponse(status = 200) {
  return vi
    .spyOn(globalThis, "fetch")
    .mockImplementation(async () => new Response("print document", { status }));
}

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  for (const listener of keyListeners) document.removeEventListener("keydown", listener);
  keyListeners.clear();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
  flush(() => setTheme("light"));
});

describe("PageViewer", () => {
  it("keeps a Group Page's access when Save changes nothing", async () => {
    const groupPage = page({ chat: "group1", access: { kind: "group" } });
    const h = setup(groupPage, (name) => (name === "page_sharing" ? groupPage : groupPage));
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    await openShare(h.view);
    // Save returns Group access unchanged instead of narrowing the Page.
    expect(
      document.querySelector<HTMLInputElement>(".page-share input[value=group]")?.checked,
    ).toBe(true);
    fireEvent.click(button(document, "Save"));

    await waitFor(() =>
      expect(h.commands.command).toHaveBeenCalledWith("page_sharing", {
        page: "pg1",
        access: { kind: "group" },
      }),
    );
    await waitFor(() => expect(sheet(".page-share")).toBeNull());
  });

  it("names a Group Page's Group and restores its sharing", async () => {
    const ownerOnly = page({ chat: "group1", access: { kind: "owner_only" } });
    const h = setup(ownerOnly, (name) => (name === "page_sharing" ? ownerOnly : ownerOnly));
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    await openShare(h.view);
    const choice = document.querySelector<HTMLInputElement>(".page-share input[value=group]");
    expect(choice?.checked).toBe(false);
    expect(sheet(".page-share")?.textContent).toContain("Everyone in this Group");
    expect(sheet(".page-share")?.textContent).toContain("Anyone who can read Design");
    fireEvent.change(element<HTMLInputElement>(document, ".page-share input[value=group]"), {
      target: { checked: true },
    });
    await waitFor(() => expect(button(document, "Save").disabled).toBe(false));
    fireEvent.click(button(document, "Save"));
    await waitFor(() =>
      expect(h.commands.command).toHaveBeenCalledWith("page_sharing", {
        page: "pg1",
        access: { kind: "group" },
      }),
    );
    await waitFor(() => expect(sheet(".page-share")).toBeNull());
  });

  it("narrows a Group Page's sharing away from its Group", async () => {
    const shared = page({ chat: "group1", access: { kind: "group" } });
    const visible = setup(shared, () => shared);
    await waitFor(() =>
      expect(element(visible.view.container, ".page-viewer__meta").textContent).toContain(
        "Shared with Design",
      ),
    );
    await openShare(visible.view);
    fireEvent.change(element<HTMLInputElement>(document, ".page-share input[value=owner_only]"), {
      target: { checked: true },
    });
    await waitFor(() => expect(button(document, "Save").disabled).toBe(false));
    fireEvent.click(button(document, "Save"));
    await waitFor(() =>
      expect(visible.commands.command).toHaveBeenCalledWith("page_sharing", {
        page: "pg1",
        access: { kind: "owner_only" },
      }),
    );
  });

  it("names a Board Page's Board and switches its sharing away", async () => {
    const boardPage = page({ chat: "board1", access: { kind: "board" } });
    const h = setup(boardPage, () => boardPage);
    await waitFor(() =>
      expect(element(h.view.container, ".page-viewer__meta").textContent).toContain(
        "Shared with Launch",
      ),
    );

    await openShare(h.view);
    const choice = document.querySelector<HTMLInputElement>(".page-share input[value=board]");
    expect(choice?.checked).toBe(true);
    expect(choice?.disabled).toBe(false);
    // Switching away is a real choice, so Save is available.
    fireEvent.change(element<HTMLInputElement>(document, ".page-share input[value=owner_only]"), {
      target: { checked: true },
    });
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

    await openShare(h.view);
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

    fireEvent.click(moreTrigger(h.view));
    await waitFor(() => expect(sheet(".action-menu")).toBeTruthy());
    fireEvent.click(button(requiredSheet(".action-menu"), "Delete"));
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

  it("gives the owner three controls: Share & export, the presentation, and one more menu", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    const actions = [
      ...h.view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__actions button"),
    ].map((known) => known.getAttribute("aria-label"));
    expect(actions).toEqual(["Share & export", "Fullscreen", "More actions"]);

    // Rename and Delete live in the menu, Delete last.
    fireEvent.click(moreTrigger(h.view));
    await waitFor(() => expect(sheet(".action-menu")).toBeTruthy());
    const items = [
      ...requiredSheet(".action-menu").querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
    ];
    expect(items.map((known) => known.textContent?.trim())).toEqual(["Rename", "Delete"]);
    expect(items[1]?.classList.contains("action-menu__item--danger")).toBe(true);
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(sheet(".action-menu")).toBeNull());

    // The popover names the exports and the way into sharing, and no public
    // link where the Space serves none.
    const popover = await openExport(h.view);
    expect(popover.getAttribute("role")).toBe("dialog");
    expect(popover.querySelector(".page-export__title")?.textContent).toBe("Share & export");
    expect(popover.textContent).toContain("Download HTML");
    expect(popover.textContent).toContain("Print or save as PDF");
    expect(popover.textContent).toContain("Who can read this page");
    expect(popover.textContent).toContain("Only you");
    expect(popover.textContent).not.toContain("Public read-only link");

    // Escape closes the popover and puts focus back on its trigger; a second
    // Escape closes the viewer.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(sheet(".page-export")).toBeNull());
    expect(document.activeElement).toBe(exportTrigger(h.view));
    expect(h.onClose).not.toHaveBeenCalled();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
  });

  it.each([false, true])(
    "gives a shared reader exports and presentation, but no owner controls (soloLocal=%s)",
    async (soloLocal) => {
      const shared = page({ owner: "u2", access: { kind: "space" } });
      const h = setup(shared, () => shared, { soloLocal, publicPagesEnabled: true });
      await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
      const actions = [
        ...h.view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__actions button"),
      ].map((known) => known.getAttribute("aria-label"));
      expect(actions).toEqual(["Export", "Fullscreen"]);
      expect(h.view.container.querySelector('[aria-haspopup="menu"]')).toBeNull();

      const popover = await openExport(h.view);
      expect(popover.querySelector(".page-export__title")?.textContent).toBe("Export");
      expect(popover.textContent).toContain("Download HTML");
      expect(popover.textContent).toContain("Print or save as PDF");
      expect(popover.textContent).not.toContain("Who can read this page");
      expect(popover.textContent).not.toContain("Public read-only link");
      expect(popover.querySelector(".page-link")).toBeNull();
    },
  );

  it("drops Share and the access label in a personal Local Deployment", async () => {
    const h = setup(page({ access: { kind: "owner_only" } }), () => page(), {
      soloLocal: true,
      publicPagesEnabled: true,
    });
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    const actions = [...h.view.container.querySelectorAll<HTMLButtonElement>("header button")].map(
      (known) => known.getAttribute("aria-label"),
    );
    expect(actions).toEqual(["Back", "Export", "Fullscreen", "More actions"]);
    const popover = await openExport(h.view);
    expect(popover.textContent).toContain("Download HTML");
    expect(popover.textContent).not.toContain("Who can read this page");
    expect(popover.textContent).not.toContain("Public read-only link");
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
    await openShare(view);

    flush(() => setSolo(true));
    await waitFor(() => expect(sheet(".page-share")).toBeNull());
  });

  it("opens the Share dialog from the popover as the standard dialog, Cancel before Save", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const trigger = exportTrigger(h.view);
    trigger.focus();
    await openShare(h.view);
    const share = sheet(".dialog.page-share");
    expect(share).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(share?.querySelector(".dialog__close")),
    );
    if (!share) throw new Error("no Share dialog in the view");
    expect(
      [...share.querySelectorAll<HTMLButtonElement>(".dialog__foot .btn")].map((known) =>
        known.textContent?.trim(),
      ),
    ).toEqual(["Cancel", "Save"]);
    // Escape closes the dialog and puts focus back on the control that led
    // into it.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(sheet(".page-share")).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });
});

describe("changing the open Page", () => {
  it("clears A's editor and shows unavailable when B cannot be read", async () => {
    const first = page();
    const second = page({ id: "pg2", title: "B" });
    let current = first;
    const h = setup(first, (name) => {
      if (name !== "page_show") return current;
      return current.id === second.id ? Promise.reject(new Error("unreadable")) : current;
    });
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const input = await openRename(h.view);
    flush(() => fireEvent.input(input, { target: { value: "A's unfinished title" } }));

    current = second;
    flush(() => h.setPage(second.id));

    await waitFor(() =>
      expect(element(h.view.container, ".page-viewer__state").textContent).toContain(
        "This page is unavailable.",
      ),
    );
    expect(h.view.container.querySelector(".page-viewer__frame")).toBeNull();
    expect(h.view.container.querySelector(".page-viewer__rename")).toBeNull();
    expect(h.view.container.querySelector(".page-viewer__actions")).toBeNull();
    expect(h.view.container.querySelector(".page-viewer__head h1")?.textContent).toBe(
      "This page is unavailable.",
    );
    expect(h.view.container.textContent).not.toContain("Q3 report");
    expect(h.view.container.textContent).not.toContain("unfinished title");
  });

  it("ignores a late read for A after B has loaded", async () => {
    const first = page();
    const second = page({ id: "pg2", title: "B" });
    let release: ((value: PageView) => void) | undefined;
    const firstRead = new Promise<PageView>((resolve) => {
      release = resolve;
    });
    let current = first;
    let reads = 0;
    const h = setup(first, (name) => {
      if (name !== "page_show") return current;
      reads += 1;
      return reads === 1 ? firstRead : current;
    });
    current = second;
    flush(() => h.setPage(second.id));
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    expect(element(h.view.container, ".page-viewer__head h1")?.textContent).toBe("B");

    release?.(first);
    await flush();

    expect(element(h.view.container, ".page-viewer__head h1")?.textContent).toBe("B");
    expect(
      element<HTMLIFrameElement>(h.view.container, ".page-viewer__frame").getAttribute("src"),
    ).toBe("/api/pages/pg2/content?v=2");
  });

  it("leaves presentation and restores the docked pane when the Page changes", async () => {
    const first = page();
    const second = page({ id: "pg2", title: "B" });
    let current = first;
    const h = setup(first, () => current, { docked: true });
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const root = element(h.view.container, ".page-viewer");
    fireEvent.click(element<HTMLButtonElement>(h.view.container, '[aria-label="Fullscreen"]'));
    await waitFor(() => expect(root.classList.contains("page-viewer--presenting")).toBe(true));
    expect(h.view.container.querySelector("[data-sibling]")?.hasAttribute("inert")).toBe(true);

    current = second;
    flush(() => h.setPage(second.id));

    await waitFor(() =>
      expect(
        element<HTMLIFrameElement>(h.view.container, ".page-viewer__frame").getAttribute("src"),
      ).toBe("/api/pages/pg2/content?v=2"),
    );
    expect(root.classList.contains("page-viewer--presenting")).toBe(false);
    expect(root.classList.contains("page-viewer--docked")).toBe(true);
    expect(root.getAttribute("aria-modal")).toBeNull();
    expect(h.view.container.querySelector("[data-sibling]")?.hasAttribute("inert")).toBe(false);
    expect(h.view.container.querySelector(".page-viewer__present-exit")).toBeNull();
  });

  it.each(["rename", "share"] as const)(
    "ignores a late %s answer from A after B has loaded",
    async (action) => {
      const first = page({ title: "A" });
      const second = page({ id: "pg2", title: "B" });
      let current = first;
      let release: ((value: PageView) => void) | undefined;
      const write = new Promise<PageView>((resolve) => {
        release = resolve;
      });
      const command = action === "rename" ? "page_rename" : "page_sharing";
      const h = setup(first, (name) => {
        if (name === "page_show") return current;
        if (name === command) return write;
        return current;
      });
      await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
      if (action === "rename") {
        const input = await openRename(h.view);
        flush(() => fireEvent.input(input, { target: { value: "Late A" } }));
        flush(() => fireEvent.submit(element(h.view.container, ".page-viewer__rename")));
      } else {
        await openShare(h.view);
        fireEvent.click(button(document, "Save"));
      }
      await waitFor(() =>
        expect(h.commands.command).toHaveBeenCalledWith(command, expect.anything()),
      );

      current = second;
      flush(() => h.setPage(second.id));
      await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
      release?.({ ...first, title: "Late A" });
      await flush();

      expect(element(h.view.container, ".page-viewer__head h1")?.textContent).toBe("B");
      expect(
        element<HTMLIFrameElement>(h.view.container, ".page-viewer__frame").getAttribute("src"),
      ).toBe("/api/pages/pg2/content?v=2");
      expect(h.view.container.querySelector(".page-viewer__rename")).toBeNull();
      expect(sheet(".page-share")).toBeNull();
    },
  );

  it.each(["rename", "share"] as const)(
    "keeps the public link when a %s answer omits it",
    async (action) => {
      const linked = page({ ...({ public_link: publicLink } as Partial<PageView>) });
      const h = setup(
        linked,
        (name) => {
          if (name !== "page_rename" && name !== "page_sharing") return linked;
          const next = { ...linked };
          delete next.public_link;
          if (name === "page_rename") next.title = "Q4 report";
          return next;
        },
        { publicPagesEnabled: true },
      );
      await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
      if (action === "rename") {
        const input = await openRename(h.view);
        expect(input.value).toBe("Q3 report");
        flush(() => fireEvent.input(input, { target: { value: "Q4 report" } }));
        flush(() => fireEvent.submit(element(h.view.container, ".page-viewer__rename")));
        await waitFor(() =>
          expect(element(h.view.container, ".page-viewer__head h1")?.textContent).toBe("Q4 report"),
        );
        expect(h.commands.command).toHaveBeenCalledWith("page_rename", {
          page: "pg1",
          title: "Q4 report",
        });
      } else {
        await openShare(h.view);
        fireEvent.click(button(document, "Save"));
        await waitFor(() => expect(sheet(".page-share")).toBeNull());
      }

      const popover = await openExport(h.view);
      expect(element(popover, ".page-link__address").textContent).toBe(publicLink.url);
    },
  );
});

describe("PageViewer host bridge", () => {
  function bridgeView(
    answer: (
      id: string,
      kind: "thread" | "task" | "group" | "board" | "page" | "file" | "bot",
    ) => Promise<ResolvedEntity | null>,
    opened: ResolvedEntity[],
    options: {
      onClose?: () => void | Promise<void>;
      switchPageInPlace?: boolean;
      keepOpenForNavigation?: (entity: ResolvedEntity) => boolean;
    } = {},
  ) {
    const shown = page();
    const commands = {
      command: vi.fn(async () => shown),
    } as unknown as Commands;
    const resolver: EntityRefResolver = {
      lookup: () => ({ status: "loading" }),
      resolve: vi.fn(answer),
      open: (entity) => opened.push(entity),
    };
    const onClose = vi.fn(options.onClose ?? (() => {}));
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <PageViewer
          page={shown.id}
          commands={commands}
          account={account}
          users={users}
          groups={[group()]}
          boards={[board()]}
          pageEvents={0}
          switchPageInPlace={options.switchPageInPlace}
          keepOpenForNavigation={options.keepOpenForNavigation}
          onClose={onClose}
        />
      </EntityRefProvider>
    ));
    return { view, resolver, onClose };
  }

  function dispatchFromFrame(
    frame: HTMLIFrameElement,
    data: Record<string, unknown>,
    source: Window | null = frame.contentWindow,
  ) {
    window.dispatchEvent(
      new MessageEvent("message", {
        source,
        origin: "null",
        data,
      }),
    );
  }

  it("opens an entity link from its frame only after source validation and closes the viewer", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(
        async (id, kind) => ({ id, kind, title: "Topic title", navigable: true }),
        opened,
      );
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));

      dispatchFromFrame(frame, { neha: "page-open-link", url: `neha:thread/${ENTITY_ID}` }, window);
      expect(opened).toEqual([]);
      expect(h.onClose).not.toHaveBeenCalled();

      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:thread/${ENTITY_ID}`,
        }),
      );
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "thread", title: "Topic title", navigable: true },
        ]),
      );
      expect(h.resolver.resolve).toHaveBeenCalledWith(ENTITY_ID, "thread");
      expect(h.onClose).toHaveBeenCalledTimes(1);
    } finally {
      restoreActivation();
    }
  });

  it("shows the neutral unavailable notice for a missing PageViewer entity link", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(async () => null, opened);
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:page/${ENTITY_ID}`,
        }),
      );
      await waitFor(() => expect(h.view.getByText("This link isn't available")).toBeTruthy());
      expect(opened).toEqual([]);
      expect(h.onClose).not.toHaveBeenCalled();
    } finally {
      restoreActivation();
    }
  });

  it("swaps a Page link in place when the host opts in without closing the viewer", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(
        async (id, kind) => ({ id, kind, title: "Other page", navigable: true }),
        opened,
        { switchPageInPlace: true },
      );
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:page/${ENTITY_ID}`,
        }),
      );
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "page", title: "Other page", navigable: true },
        ]),
      );
      expect(h.onClose).not.toHaveBeenCalled();
      expect(h.view.queryByText("This link isn't available")).toBeNull();
    } finally {
      restoreActivation();
    }
  });

  it("closes the viewer before opening another Page by default", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      let finishClose!: () => void;
      const closing = new Promise<void>((resolve) => {
        finishClose = resolve;
      });
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(
        async (id, kind) => ({ id, kind, title: "Other page", navigable: true }),
        opened,
        { onClose: () => closing },
      );
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:page/${ENTITY_ID}`,
        }),
      );
      await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
      expect(opened).toEqual([]);
      finishClose();
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "page", title: "Other page", navigable: true },
        ]),
      );
    } finally {
      restoreActivation();
    }
  });

  it("waits for an async host close before opening a non-Page entity", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      let finishClose!: () => void;
      const closing = new Promise<void>((resolve) => {
        finishClose = resolve;
      });
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(
        async (id, kind) => ({ id, kind, title: "Topic title", navigable: true }),
        opened,
        { onClose: () => closing },
      );
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:thread/${ENTITY_ID}`,
        }),
      );
      await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
      expect(opened).toEqual([]);
      finishClose();
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "thread", title: "Topic title", navigable: true },
        ]),
      );
    } finally {
      restoreActivation();
    }
  });

  it("closes an independent overlay before opening another Page", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      let finishClose!: () => void;
      const closing = new Promise<void>((resolve) => {
        finishClose = resolve;
      });
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(
        async (id, kind) => ({ id, kind, title: "Other page", navigable: true }),
        opened,
        { onClose: () => closing, switchPageInPlace: false },
      );
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:page/${ENTITY_ID}`,
        }),
      );
      await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
      expect(opened).toEqual([]);
      finishClose();
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "page", title: "Other page", navigable: true },
        ]),
      );
    } finally {
      restoreActivation();
    }
  });

  it("keeps presentation for an unavailable link and exits it directly before a successful open", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(
        async (id, kind) =>
          id === ENTITY_ID && kind === "page"
            ? null
            : { id, kind, title: "Topic title", navigable: true },
        opened,
      );
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
      flush(() => fireEvent.click(h.view.getByRole("button", { name: "Fullscreen" })));
      const dialog = () => h.view.container.querySelector("[role='dialog']");
      expect(dialog()?.classList.contains("page-viewer--presenting")).toBe(true);

      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:page/${ENTITY_ID}`,
        }),
      );
      await waitFor(() => expect(h.view.getByText("This link isn't available")).toBeTruthy());
      expect(dialog()?.classList.contains("page-viewer--presenting")).toBe(true);
      expect(h.onClose).not.toHaveBeenCalled();

      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:thread/${ENTITY_ID}`,
        }),
      );
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "thread", title: "Topic title", navigable: true },
        ]),
      );
      expect(dialog()?.classList.contains("page-viewer--presenting")).toBe(false);
      expect(h.onClose).toHaveBeenCalledTimes(1);
    } finally {
      restoreActivation();
    }
  });

  it("keeps a Chat PageViewer open for a cross-container Thread while still closing it for other links", async () => {
    const restoreActivation = withUserActivation(true);
    try {
      const opened: ResolvedEntity[] = [];
      const h = bridgeView(
        async (id, kind) => ({ id, kind, title: "Topic title", navigable: true }),
        opened,
        { keepOpenForNavigation: (entity) => entity.kind === "thread" },
      );
      const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
      flush(() => fireEvent.click(h.view.getByRole("button", { name: "Fullscreen" })));
      const dialog = () => h.view.container.querySelector("[role='dialog']");
      expect(dialog()?.classList.contains("page-viewer--presenting")).toBe(true);

      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:thread/${ENTITY_ID}`,
        }),
      );
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "thread", title: "Topic title", navigable: true },
        ]),
      );
      expect(dialog()?.classList.contains("page-viewer--presenting")).toBe(false);
      expect(h.onClose).not.toHaveBeenCalled();

      flush(() =>
        dispatchFromFrame(frame, {
          neha: "page-open-link",
          url: `neha:page/${ENTITY_ID}`,
        }),
      );
      await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
    } finally {
      restoreActivation();
    }
  });

  it("keeps external links behind the plaintext confirmation bar and rejects other protocols", async () => {
    const opened: ResolvedEntity[] = [];
    const h = bridgeView(async () => null, opened);
    const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
    for (const bad of [
      `neha://thread/${ENTITY_ID}`,
      "javascript:alert(1)",
      "data:text/html,hi",
      "mailto:user@example.com",
      "http://evil.example/phish",
    ]) {
      flush(() => dispatchFromFrame(frame, { neha: "page-open-link", url: bad }));
    }
    expect(h.view.queryByRole("link", { name: "Open link" })).toBeNull();
    expect(h.view.queryByText("This link isn't available")).toBeNull();

    flush(() =>
      dispatchFromFrame(frame, {
        neha: "page-open-link",
        url: "https://example.com/report",
      }),
    );
    const link = (await waitFor(() =>
      h.view.getByRole("link", { name: "Open link" }),
    )) as HTMLAnchorElement;
    expect(link.getAttribute("href")).toBe("https://example.com/report");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toBe("noopener noreferrer");
    expect(h.view.container.textContent).toContain("https://example.com/report");
    flush(() => fireEvent.click(link));
    expect(h.view.queryByRole("link", { name: "Open link" })).toBeNull();
  });

  it("syncs the live theme into its sandboxed Page frame", async () => {
    const opened: ResolvedEntity[] = [];
    const h = bridgeView(async () => null, opened);
    const frame = await waitFor(() => element<HTMLIFrameElement>(h.view.container, "iframe"));
    const frameWindow = frame.contentWindow;
    if (!frameWindow) throw new Error("frame contentWindow missing");
    const postMessage = vi.spyOn(frameWindow, "postMessage");
    flush(() => fireEvent.load(frame));
    expect(postMessage).toHaveBeenCalledWith({ type: "neha-theme", theme: "light" }, "*");
    postMessage.mockClear();
    flush(() => setTheme("dark"));
    await waitFor(() =>
      expect(postMessage).toHaveBeenCalledWith({ type: "neha-theme", theme: "dark" }, "*"),
    );
  });
});

describe("the Page exports", () => {
  it("downloads the Page's current HTML under its title", async () => {
    const titled = page({ title: "Q3 report: results/partial?" });
    const h = setup(titled, () => titled);
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const record = downloads(
      (_url) =>
        new Response("<html>offline</html>", {
          status: 200,
          headers: { "content-type": "text/html" },
        }),
    );

    await openExport(h.view);
    fireEvent.click(button(requiredSheet(".page-export"), "Download HTML"));

    await waitFor(() => expect(record.saved).toHaveLength(1));
    expect(record.requests).toEqual([
      { url: "/api/pages/pg1/download", init: { credentials: "same-origin" } },
    ]);
    // A file system refuses the separators and marks in the title.
    expect(record.saved[0]).toEqual({
      href: "blob:page-html",
      name: "Q3 report results partial.html",
    });
    await waitFor(() => expect(record.revoke).toHaveBeenCalledWith("blob:page-html"));
    // The popover closes on the choice; a clean download says nothing.
    await waitFor(() => expect(sheet(".page-export")).toBeNull());
    expect(h.view.container.querySelector(".page-viewer__error")).toBeNull();
  });

  it("reads an older Space's content route when it has no download route", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const record = downloads((url) =>
      url.endsWith("/content?v=2")
        ? new Response("<html>offline</html>", { status: 200 })
        : undefined,
    );

    await openExport(h.view);
    fireEvent.click(button(requiredSheet(".page-export"), "Download HTML"));

    await waitFor(() => expect(record.saved).toHaveLength(1));
    expect(record.requests.map((known) => known.url)).toEqual([
      "/api/pages/pg1/download",
      "/api/pages/pg1/content?v=2",
    ]);
    expect(record.saved[0]?.name).toBe("Q3 report.html");
  });

  it("shows a refused download in the viewer's own banner", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    downloads(() => undefined);

    await openExport(h.view);
    fireEvent.click(button(requiredSheet(".page-export"), "Download HTML"));

    await waitFor(() =>
      expect(element(h.view.container, ".page-viewer__error").textContent).toBe(
        "The page could not be downloaded.",
      ),
    );
  });

  it("prints the Space's print document for the Page in one frame, and leaves once its print dialog reports done", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const request = printResponse();

    await openExport(h.view);
    fireEvent.click(button(requiredSheet(".page-export"), "Print or save as PDF"));

    const layer = await waitFor(() => {
      const found = element<HTMLElement>(h.view.container, ".page-print");
      expect(found.getAttribute("role")).toBe("dialog");
      return found;
    });
    // One frame carries the Page's whole document from the Space's own print
    // route: the viewer's sandbox plus only the modals its print trigger
    // needs, and nothing of the Page in the client's document.
    const frame = await waitFor(() => element<HTMLIFrameElement>(layer, ".page-print__frame"));
    expect(request).toHaveBeenCalledWith(
      "/api/pages/pg1/print?v=2",
      expect.objectContaining({ credentials: "same-origin", signal: expect.any(AbortSignal) }),
    );
    expect(layer.querySelectorAll("iframe")).toHaveLength(1);
    expect(frame.getAttribute("src")).toBe("/api/pages/pg1/print?v=2");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts allow-modals");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("title")).toBe("Q3 report");
    // The close control is where the keyboard starts.
    expect(document.activeElement).toBe(layer.querySelector(".page-print__bar .icon-btn"));

    // Messages from another window, a malformed payload, or a done report
    // before the document is ready say nothing about this Page.
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "neha.page-print.ready" },
        origin: "null",
        source: window,
      }),
    );
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "neha.page-print.done" },
        origin: "null",
        source: frame.contentWindow,
      }),
    );
    window.dispatchEvent(
      new MessageEvent("message", {
        data: "neha.page-print.ready",
        origin: "null",
        source: frame.contentWindow,
      }),
    );
    await flush();
    expect(h.view.container.querySelector(".page-print")).toBeTruthy();

    // The sandboxed print document posts readiness from inside the frame;
    // only that frame's own message marks it ready.
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "neha.page-print.ready" },
        origin: "null",
        source: frame.contentWindow,
      }),
    );
    await flush();
    // A report from the frame's window under the host's origin is not the
    // sandboxed print document: its opaque origin serializes as "null".
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "neha.page-print.done" },
        origin: window.location.origin,
        source: frame.contentWindow,
      }),
    );
    await flush();
    expect(h.view.container.querySelector(".page-print")).toBeTruthy();
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "neha.page-print.done" },
        origin: "null",
        source: frame.contentWindow,
      }),
    );
    await waitFor(() => expect(h.view.container.querySelector(".page-print")).toBeNull());
    expect(h.view.container.querySelector(".page-viewer__error")).toBeNull();
  });

  it("ignores print messages once its frame is gone", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    printResponse();

    await openExport(h.view);
    fireEvent.click(button(requiredSheet(".page-export"), "Print or save as PDF"));
    const layer = await waitFor(() => element<HTMLElement>(h.view.container, ".page-print"));
    const frame = await waitFor(() => element<HTMLIFrameElement>(layer, ".page-print__frame"));
    // A frame whose window is gone no longer has a source to identify itself by.
    Object.defineProperty(frame, "contentWindow", { configurable: true, value: null });

    // A detached frame has no contentWindow: a message with no source is not
    // this Page's report, and must not mark the layer ready or close it.
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "neha.page-print.ready" },
        origin: "null",
        source: null,
      }),
    );
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "neha.page-print.done" },
        origin: "null",
        source: null,
      }),
    );
    await flush();
    expect(h.view.container.querySelector(".page-print")).toBeTruthy();
    expect(h.onClose).not.toHaveBeenCalled();
  });

  it("says so when the print document never arrives", async () => {
    vi.useFakeTimers();
    try {
      const h = setup(page(), () => page());
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy();
      const request = printResponse();

      // A route that never answers leaves the layer on its own with the
      // reason, and its Escape layer goes with it.
      request.mockImplementationOnce(() => new Promise<Response>(() => {}));
      fireEvent.click(exportTrigger(h.view));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(sheet(".page-export")).toBeTruthy();
      fireEvent.click(button(requiredSheet(".page-export"), "Print or save as PDF"));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(h.view.container.querySelector(".page-print")).toBeTruthy();
      await vi.advanceTimersByTimeAsync(15_000);
      flush();
      expect(element(h.view.container, ".page-viewer__error").textContent).toBe(
        "Printing could not start. Download the page and print it from your computer instead.",
      );
      expect(h.view.container.querySelector(".page-print")).toBeNull();
      expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy();
      fireEvent.keyDown(document, { key: "Escape" });
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(h.onClose).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows the print failure for an HTTP error without mounting its document", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const request = printResponse(500);

    await openExport(h.view);
    fireEvent.click(button(requiredSheet(".page-export"), "Print or save as PDF"));

    await waitFor(() =>
      expect(element(h.view.container, ".page-viewer__error").textContent).toBe(
        "Printing could not start. Download the page and print it from your computer instead.",
      ),
    );
    expect(request).toHaveBeenCalledWith(
      "/api/pages/pg1/print?v=2",
      expect.objectContaining({ credentials: "same-origin" }),
    );
    expect(h.view.container.querySelector(".page-print")).toBeNull();
    expect(h.view.container.querySelector(".page-print__frame")).toBeNull();
    expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
  });

  it("closes during preflight and ignores the late print response", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    let release: ((value: Response) => void) | undefined;
    vi.spyOn(globalThis, "fetch").mockImplementation(
      () =>
        new Promise<Response>((resolve) => {
          release = resolve;
        }),
    );

    await openExport(h.view);
    fireEvent.click(button(requiredSheet(".page-export"), "Print or save as PDF"));
    const layer = await waitFor(() => element<HTMLElement>(h.view.container, ".page-print"));
    fireEvent.click(element(layer, ".page-print__bar .icon-btn"));
    await waitFor(() => expect(h.view.container.querySelector(".page-print")).toBeNull());
    release?.(new Response("print document", { status: 200 }));
    await flush();

    expect(h.view.container.querySelector(".page-print")).toBeNull();
    expect(h.view.container.querySelector(".page-viewer__error")).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
  });
});

describe("the Page's public link", () => {
  const linked = page({ ...({ public_link: publicLink } as Partial<PageView>) });

  it("enables the link, reads the Page again, and shows the address the Space made with a QR code", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    setClipboard(writeText);
    // The write's own answer carries no link: the Space keeps the address out
    // of every stored answer, and the `page_show` that follows names it.
    let enabled = false;
    const h = setup(
      page(),
      (name) => {
        if (name === "page_public_link_enable") {
          enabled = true;
          return { ...page(), user: "u1" };
        }
        return enabled ? linked : page();
      },
      { publicPagesEnabled: true },
    );
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    const popover = await openExport(h.view);
    const section = element(popover, ".page-link");
    expect(section.textContent).toContain("Public read-only link");
    expect(section.textContent).toContain("Anyone with this link can read the page");
    fireEvent.click(button(section, "Enable public link"));

    await waitFor(() =>
      expect(h.commands.command).toHaveBeenCalledWith("page_public_link_enable", { page: "pg1" }),
    );
    await waitFor(() =>
      expect(h.commands.command).toHaveBeenLastCalledWith("page_show", { page: "pg1" }),
    );
    await waitFor(() =>
      expect(element(popover, ".page-link__address").textContent).toBe(publicLink.url),
    );
    // The code is drawn as a module grid a phone can scan.
    const qr = element<SVGSVGElement>(popover, ".page-link__qr");
    expect(qr.getAttribute("role")).toBe("img");
    expect(qr.querySelector("path")?.getAttribute("d")).toMatch(/^M\d+ \d+h1v1h-1z/);
    // Copy writes the address the Space named.
    fireEvent.click(element(popover, ".page-link .copy-button"));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(publicLink.url));
    await waitFor(() =>
      expect(element(popover, ".page-link .copy-button").getAttribute("aria-label")).toBe(
        "Link copied",
      ),
    );
  });

  it("revokes the link only after a second step, then reads the Page again", async () => {
    let enabled = true;
    const h = setup(
      linked,
      (name) => {
        if (name === "page_public_link_revoke") {
          enabled = false;
          return { ...page(), user: "u1" };
        }
        return enabled ? linked : page();
      },
      { publicPagesEnabled: true },
    );
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    const popover = await openExport(h.view);
    expect(element(popover, ".page-link__address").textContent).toBe(publicLink.url);
    fireEvent.click(button(popover, "Revoke public link"));
    // The first press only arms the action; the Space hears nothing yet.
    await waitFor(() =>
      expect(popover.textContent).toContain("The link stops working for everyone who has it."),
    );
    expect(h.commands.command).not.toHaveBeenCalledWith(
      "page_public_link_revoke",
      expect.anything(),
    );

    fireEvent.click(button(popover, "Revoke link"));
    await waitFor(() =>
      expect(h.commands.command).toHaveBeenCalledWith("page_public_link_revoke", { page: "pg1" }),
    );
    await waitFor(() =>
      expect(h.commands.command).toHaveBeenLastCalledWith("page_show", { page: "pg1" }),
    );
    await waitFor(() => expect(button(popover, "Enable public link")).toBeTruthy());
    expect(popover.querySelector(".page-link__address")).toBeNull();
  });

  it("keeps a refused write beside the link's control", async () => {
    const h = setup(
      page(),
      (name) => {
        if (name === "page_public_link_enable") throw new Error("refused");
        return page();
      },
      { publicPagesEnabled: true },
    );
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    const popover = await openExport(h.view);
    fireEvent.click(button(popover, "Enable public link"));

    await waitFor(() =>
      expect(element(popover, ".page-link__error").textContent).toBe(
        "The public link could not be changed.",
      ),
    );
    // The popover stays open with the way to try again.
    expect(button(popover, "Enable public link")).toBeTruthy();
  });

  it("offers no public link where the Space serves none, nor in a personal Local Deployment", async () => {
    const h = setup(linked, () => linked);
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const popover = await openExport(h.view);
    expect(popover.querySelector(".page-link")).toBeNull();
    cleanup();

    const local = setup(linked, () => linked, { soloLocal: true, publicPagesEnabled: true });
    await waitFor(() => expect(element(local.view.container, ".page-viewer__frame")).toBeTruthy());
    expect((await openExport(local.view)).querySelector(".page-link")).toBeNull();
  });

  it("names the Space range and the public link separately on the Page and in Share", async () => {
    const h = setup(linked, () => linked, { publicPagesEnabled: true });
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const meta = element(h.view.container, ".page-viewer__meta").textContent ?? "";
    expect(meta).toContain("In this Space: Only you");
    expect(meta).toContain("Public link on");

    await openShare(h.view);
    expect(document.querySelector(".page-share__public-note")?.textContent).toContain(
      "stays active",
    );
  });

  it("does not report a missing public link status to a Page reader", async () => {
    const shared = page({ owner: "u2", access: { kind: "space" } });
    const h = setup(shared, () => shared, { publicPagesEnabled: true });
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const meta = element(h.view.container, ".page-viewer__meta").textContent ?? "";
    expect(meta).toContain("In this Space");
    expect(meta).not.toContain("Public link");
  });
});

describe("the presentation and the docked pane", () => {
  it("presents the Page alone over the viewport, and Escape steps out before closing", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const root = element(h.view.container, ".page-viewer");

    fireEvent.click(element<HTMLButtonElement>(h.view.container, '[aria-label="Fullscreen"]'));
    await waitFor(() => expect(root.classList.contains("page-viewer--presenting")).toBe(true));
    expect(root.getAttribute("aria-modal")).toBe("true");
    // The head is out of the way; the floating exit takes the keyboard.
    expect(h.view.container.querySelector(".page-viewer__present-exit")).toBeTruthy();
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Exit fullscreen");
    // The same frame stays mounted, so the Page's document survives.
    expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(root.classList.contains("page-viewer--presenting")).toBe(false));
    expect(h.onClose).not.toHaveBeenCalled();
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Fullscreen");
    expect(root.getAttribute("aria-modal")).toBeNull();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
  });

  it("covers its siblings as an overlay and stands beside them when docked", async () => {
    const covered = setup(page(), () => page());
    await waitFor(() =>
      expect(covered.view.container.querySelector("[data-sibling]")?.hasAttribute("inert")).toBe(
        true,
      ),
    );
    expect(element(covered.view.container, ".page-viewer").getAttribute("role")).toBe("dialog");
    cleanup();
    forgetShortcutLayers();

    const docked = setup(page(), () => page(), { docked: true });
    await waitFor(() => expect(element(docked.view.container, ".page-viewer__frame")).toBeTruthy());
    expect(docked.view.container.querySelector("[data-sibling]")?.hasAttribute("inert")).toBe(
      false,
    );
    const root = element(docked.view.container, ".page-viewer");
    expect(root.classList.contains("page-viewer--docked")).toBe(true);
    // The pane is a dialog that is not modal: the Chat beside it keeps the
    // keyboard.
    expect(root.getAttribute("role")).toBe("dialog");
    expect(root.getAttribute("aria-modal")).toBeNull();

    const fullscreen = await waitFor(() =>
      element<HTMLButtonElement>(docked.view.container, '[aria-label="Fullscreen"]'),
    );
    fireEvent.click(fullscreen);
    await waitFor(() => expect(root.classList.contains("page-viewer--presenting")).toBe(true));
    expect(root.classList.contains("page-viewer--docked")).toBe(true);
    expect(root.getAttribute("aria-modal")).toBe("true");
    expect(docked.view.container.querySelector("[data-sibling]")?.hasAttribute("inert")).toBe(true);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(root.classList.contains("page-viewer--presenting")).toBe(false));
    expect(root.classList.contains("page-viewer--docked")).toBe(true);
    expect(root.getAttribute("aria-modal")).toBeNull();
    expect(docked.view.container.querySelector("[data-sibling]")?.hasAttribute("inert")).toBe(
      false,
    );
  });

  it("registers a modal layer only while it covers the Chat", async () => {
    const docked = setup(page(), () => page(), { docked: true });
    await waitFor(() => expect(element(docked.view.container, "[data-page-viewer]")).toBeTruthy());
    expect(modalStackDepth()).toBe(0);

    const fullscreenAgain = await waitFor(() =>
      element<HTMLButtonElement>(docked.view.container, '[aria-label="Fullscreen"]'),
    );
    fireEvent.click(fullscreenAgain);
    await waitFor(() =>
      expect(element(docked.view.container, "[data-page-viewer]").getAttribute("aria-modal")).toBe(
        "true",
      ),
    );
    expect(modalStackDepth()).toBe(1);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(
        element(docked.view.container, "[data-page-viewer]").getAttribute("aria-modal"),
      ).toBeNull(),
    );
    expect(modalStackDepth()).toBe(0);

    fireEvent.click(element<HTMLButtonElement>(docked.view.container, '[aria-label="Fullscreen"]'));
    await waitFor(() => expect(modalStackDepth()).toBe(1));
    docked.view.unmount();
    flush();
    expect(modalStackDepth()).toBe(0);

    const covered = setup(page(), () => page());
    await waitFor(() => expect(element(covered.view.container, "[data-page-viewer]")).toBeTruthy());
    expect(modalStackDepth()).toBe(1);
    covered.view.unmount();
    flush();
    expect(modalStackDepth()).toBe(0);
  });
});
