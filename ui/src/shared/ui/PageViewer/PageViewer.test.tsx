import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Commands, PageView, User } from "@/shared/api";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/shortcuts";
import PageViewer from "./PageViewer";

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

interface Options {
  boards?: BoardView[];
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
  // A sibling stands in for the Chat the viewer covers or stands beside.
  const view = render(() => (
    <div>
      <div data-sibling />
      <PageViewer
        page={start.id}
        commands={commands}
        account={account}
        users={users}
        boards={options.boards ?? [board()]}
        soloLocal={options.soloLocal}
        publicPagesEnabled={options.publicPagesEnabled}
        docked={options.docked}
        pageEvents={0}
        onClose={onClose}
      />
    </div>
  ));
  return { view, commands, onClose };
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
  return sheet(".page-export")!;
}

// The Share dialog opens from the export popover's one way into it.
async function openShare(view: ReturnType<typeof render>): Promise<void> {
  await openExport(view);
  fireEvent.click(button(sheet(".page-export")!, "Change"));
  await waitFor(() => expect(sheet(".page-share")).toBeTruthy());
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

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  for (const listener of keyListeners) document.removeEventListener("keydown", listener);
  keyListeners.clear();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("PageViewer", () => {
  it("keeps a Group Page's access when Save changes nothing", async () => {
    const groupPage = page({ access: { kind: "group" } });
    const h = setup(groupPage, (name) => (name === "page_sharing" ? groupPage : groupPage));
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    await openShare(h.view);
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

    await openShare(h.view);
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
    fireEvent.click(button(sheet(".action-menu")!, "Delete"));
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
      ...sheet(".action-menu")!.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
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

  it("leaves a reader with Back and the title alone", async () => {
    const shared = page({ owner: "u2", access: { kind: "space" } });
    const h = setup(shared, () => shared);
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    expect(h.view.container.querySelector(".page-viewer__actions")).toBeNull();
    expect(
      h.view.container.querySelectorAll<HTMLButtonElement>(".page-viewer__head button"),
    ).toHaveLength(1);
  });

  it("drops Share and the access label in a personal Local Deployment", async () => {
    const h = setup(page({ access: { kind: "owner_only" } }), () => page(), {
      soloLocal: true,
      publicPagesEnabled: true,
    });
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    expect(exportTrigger(h.view).getAttribute("aria-label")).toBe("Export");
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
    expect(
      [...share!.querySelectorAll<HTMLButtonElement>(".dialog__foot .btn")].map((known) =>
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

describe("the Page exports", () => {
  it("downloads the Page's current HTML under its title", async () => {
    const titled = page({ title: "Q3 report: results/partial?" });
    const h = setup(titled, () => titled);
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const record = downloads(
      (url) =>
        new Response("<html>offline</html>", {
          status: 200,
          headers: { "content-type": "text/html" },
        }),
    );

    await openExport(h.view);
    fireEvent.click(button(sheet(".page-export")!, "Download HTML"));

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
    fireEvent.click(button(sheet(".page-export")!, "Download HTML"));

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
    fireEvent.click(button(sheet(".page-export")!, "Download HTML"));

    await waitFor(() =>
      expect(element(h.view.container, ".page-viewer__error").textContent).toBe(
        "The page could not be downloaded.",
      ),
    );
  });

  it("prints the Space's print document for the Page in one frame, and leaves once the browser has printed", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

    await openExport(h.view);
    fireEvent.click(button(sheet(".page-export")!, "Print or save as PDF"));

    const layer = await waitFor(() => {
      const found = element<HTMLElement>(h.view.container, ".page-print");
      expect(found.getAttribute("role")).toBe("dialog");
      return found;
    });
    // One frame carries the Page's whole document from the Space's own print
    // route: the viewer's sandbox plus only the modals its print trigger
    // needs, and nothing of the Page in the client's document.
    const frame = element<HTMLIFrameElement>(layer, ".page-print__frame");
    expect(layer.querySelectorAll("iframe")).toHaveLength(1);
    expect(frame.getAttribute("src")).toBe("/api/pages/pg1/print?v=2");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts allow-modals");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("title")).toBe("Q3 report");
    // The close control is where the keyboard starts.
    expect(document.activeElement).toBe(layer.querySelector(".page-print__bar .icon-btn"));

    // Before the document has loaded, a print event or a returning focus
    // says nothing about this Page.
    window.dispatchEvent(new Event("afterprint"));
    window.dispatchEvent(new FocusEvent("focus"));
    expect(h.view.container.querySelector(".page-print")).toBeTruthy();
    frame.dispatchEvent(new Event("load"));

    // The frame shares no origin with the client, so the browser reports the
    // end of printing to the window: the dialog closing hands the focus back.
    window.dispatchEvent(new FocusEvent("focus"));
    await waitFor(() => expect(h.view.container.querySelector(".page-print")).toBeNull());
    expect(h.view.container.querySelector(".page-viewer__error")).toBeNull();
  });

  it("closes on the window's own print event, and says so when the print document never arrives", async () => {
    vi.useFakeTimers();
    try {
      const h = setup(page(), () => page());
      await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());

      await openExport(h.view);
      fireEvent.click(button(sheet(".page-export")!, "Print or save as PDF"));
      const layer = await waitFor(() => element<HTMLElement>(h.view.container, ".page-print"));
      element<HTMLIFrameElement>(layer, ".page-print__frame").dispatchEvent(new Event("load"));
      window.dispatchEvent(new Event("afterprint"));
      await waitFor(() => expect(h.view.container.querySelector(".page-print")).toBeNull());

      // A route that never answers leaves the layer on its own with the
      // reason, and its Escape layer goes with it.
      await openExport(h.view);
      fireEvent.click(button(sheet(".page-export")!, "Print or save as PDF"));
      await waitFor(() => expect(h.view.container.querySelector(".page-print")).toBeTruthy());
      vi.advanceTimersByTime(15_000);
      await waitFor(() =>
        expect(element(h.view.container, ".page-viewer__error").textContent).toBe(
          "Printing could not start. Download the page and print it from your computer instead.",
        ),
      );
      expect(h.view.container.querySelector(".page-print")).toBeNull();
      expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy();
      fireEvent.keyDown(document, { key: "Escape" });
      await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
    } finally {
      vi.useRealTimers();
    }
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
});

describe("the presentation and the docked pane", () => {
  it("presents the Page alone over the viewport, and Escape steps out before closing", async () => {
    const h = setup(page(), () => page());
    await waitFor(() => expect(element(h.view.container, ".page-viewer__frame")).toBeTruthy());
    const root = element(h.view.container, ".page-viewer");

    fireEvent.click(
      h.view.container.querySelector<HTMLButtonElement>('[aria-label="Fullscreen"]')!,
    );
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
  });
});
