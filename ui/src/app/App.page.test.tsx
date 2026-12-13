// A Page in the Chat: the Page Card reads the Page's metadata without its
// content, the viewer loads the current version sandboxed, and the owner's
// rename, sharing, and deletion reach every surface that shows it.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Card, Message } from "@/shared/api";
import { pageOf, space } from "@/test/fakeSpace";
import {
  button,
  element,
  maybeButton,
  mobile,
  openChat,
  openComputerPanel,
  record,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// A Page the fake Space holds and the Page Card a Bot's first save leaves in
// the Chat. The Card names the version its Message showed; the Page may have
// moved on since.
function showPage(page = pageOf(), cardVersion = page.current_version) {
  space.pages = [page];
  space.showPageCard({ page: page.id, version: cardVersion }, page);
}

// The open Chat with its Page Card ready.
async function openPageCard(page = pageOf(), cardVersion = page.current_version): Promise<View> {
  showPage(page, cardVersion);
  const view = await openChat();
  await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
  return view;
}

// The open Chat with the Page viewer over it.
async function openPageViewer(page = pageOf(), cardVersion = page.current_version): Promise<View> {
  const view = await openPageCard(page, cardVersion);
  flush(() => fireEvent.click(element(view, "button.page-card")));
  await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
  return view;
}

// The request paths the client's HTTP layer asked for, so a test can say what
// was never loaded.
function recordRequests(): string[] {
  const requests: string[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    requests.push(new URL(url, "http://space.test").pathname);
    return new Response("not found", { status: 404 });
  });
  return requests;
}

// The Page viewer's Share and Delete dialogs are DialogShells, so they render
// in the document portal rather than inside the Chat's view container.
function portal<T extends Element>(selector: string): T {
  const found = document.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the portal`);
  return found;
}

function portalButton(text: string): HTMLButtonElement {
  const found = Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the portal`);
  return found;
}

describe("the Page Card", () => {
  it("shows the current title and version, and never loads the HTML", async () => {
    const requests = recordRequests();
    const page = pageOf({ current_version: 3 });
    const view = await openPageCard(page, 3);

    expect(element(view, ".page-card__title").textContent).toBe("Q3 report");
    expect(element(view, ".page-card__kind").textContent).toBe("Page");
    expect(element(view, ".page-card__version").textContent).toBe("Version 3");
    expect(view.container.querySelector(".page-card__updates")).toBeNull();
    // The Card is a control that opens the current version; the content route
    // is the viewer's alone.
    expect(element(view, "button.page-card").getAttribute("data-page")).toBe("pg1");
    expect(view.container.querySelector("iframe")).toBeNull();
    expect(requests.filter((path) => path.startsWith("/api/pages/"))).toEqual([]);
  });

  it("says New updates available when the Page moved past the Card's version", async () => {
    const view = await openPageCard(pageOf({ current_version: 4 }), 2);
    expect(element(view, ".page-card__version").textContent).toBe("Version 4");
    expect(element(view, ".page-card__updates").textContent).toBe("New updates available");
    // Opening it reads the current version, never the version the Card names.
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() =>
      expect(element(view, ".page-viewer__meta").textContent).toContain("Version 4"),
    );
    expect(element<HTMLIFrameElement>(view, ".page-viewer__frame").getAttribute("src")).toBe(
      "/api/pages/pg1/content?v=4",
    );
  });

  it("shows a generic private Card without a title and requests no content", async () => {
    const requests = recordRequests();
    const secret = pageOf({ title: "Secret plan" });
    space.pages = [secret];
    space.pagePrivate[secret.id] = true;
    space.showPageCard({ page: secret.id, version: 1 }, secret);
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, ".page-card--private").textContent).toContain("Private page"),
    );

    // The reader learns nothing about the Page: no title, version, or Card
    // action, and the content route is never touched.
    expect(view.container.textContent).not.toContain("Secret plan");
    expect(view.container.querySelector(".page-card__title")).toBeNull();
    expect(view.container.querySelector(".page-card__version")).toBeNull();
    expect(view.container.querySelector(".page-card__updates")).toBeNull();
    expect(view.container.querySelector("button.page-card")).toBeNull();
    expect(view.container.querySelector("iframe")).toBeNull();
    expect(requests.filter((path) => path.startsWith("/api/pages/"))).toEqual([]);
  });

  it("treats a malformed Page reference as an unknown Card", async () => {
    const malformed: Message = {
      id: "m-page-bad",
      chat: space.chat.id,
      author: { kind: "bot", id: space.bot.id },
      acting: "u1",
      text: "",
      at: "2026-01-01T00:00:01.000Z",
      seq: "9",
      run: null,
      file: null,
      // A Page Card names a Page and a positive version; this one names no
      // version, so it cannot be opened.
      card: { kind: "page", input: { page: "pg1" } } as Card,
    };
    space.pages = [pageOf()];
    space.messages = [malformed];
    const view = await openChat();

    await waitFor(() =>
      expect(element(view, ".card-placeholder").textContent).toContain(
        "This card cannot be shown.",
      ),
    );
    expect(view.container.querySelector("button.page-card")).toBeNull();
    expect(space.pageShows).toEqual([]);
  });
});

describe("the Page viewer", () => {
  it("keeps the roster beside the Page on a wide viewport", async () => {
    const view = await openPageViewer();
    // The viewer is an overlay inside the main area, not a route or a
    // client-wide surface: the roster stays mounted and usable beside it.
    expect(element(view, ".main").contains(element(view, ".page-viewer"))).toBe(true);
    expect(element(view, ".roster")).toBeTruthy();
    expect(element(view, ".page-viewer__head").classList.contains("page__head")).toBe(true);
    expect(element(view, ".page-viewer__head")).toBeTruthy();
    // Everything the viewer covers in its own surface is inert; the Roster
    // outside that surface keeps the keyboard.
    expect(element(view, ".page-viewer").parentElement?.querySelector("[inert]")).toBeTruthy();
    expect(element(view, ".roster").hasAttribute("inert")).toBe(false);
  });

  it("makes the covered Computer panel inert with the Chat", async () => {
    flush(() => setViewWidth(1440));
    space.bot.computer = space.hostedComputer.id;
    const view = await openPageCard();
    openComputerPanel(view);
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    const screen = view.container.querySelector<HTMLElement>(".computer__screen--button");
    expect(screen).toBeTruthy();
    expect(screen?.closest("[inert]")).toBeTruthy();
    expect(element(view, ".roster").hasAttribute("inert")).toBe(false);
  });

  it("fills the Chat with the current version in a sandboxed frame", async () => {
    const view = await openPageViewer(pageOf({ current_version: 2 }));
    const frame = element<HTMLIFrameElement>(view, ".page-viewer__frame");

    // The route serves the current version, and the frame runs no origin of
    // its own: scripts only, no forms, popups, or top-level navigation.
    expect(frame.getAttribute("src")).toBe("/api/pages/pg1/content?v=2");
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.hasAttribute("srcdoc")).toBe(false);
    expect(frame.getAttribute("title")).toBe("Q3 report");
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    expect(element(view, ".page-viewer__meta").textContent).toContain("Version 2");
    expect(element(view, ".page-viewer__meta").textContent).toContain("Only you");
    // The Chat stays mounted underneath, so closing the viewer returns to the
    // same conversation.
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(element(view, "form.composer")).toBeTruthy();

    // Escape closes it through the client's one keyboard layer.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    expect(element(view, "form.composer")).toBeTruthy();
  });

  it("returns to the Chat with Back, on a phone as on a wide screen", async () => {
    const view = await openPageViewer();
    // The phone keeps the same full-screen viewer over the Chat.
    mobile();
    expect(element(view, ".page-viewer")).toBeTruthy();
    flush(() => fireEvent.click(element(view, ".page-viewer__head .icon-btn")));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
  });

  it("shows an unavailable state, without content, when the Page cannot be read", async () => {
    showPage(pageOf());
    space.pagePrivate.pg1 = true;
    const view = await openChat();
    await waitFor(() =>
      expect(element(view, ".page-card--private").textContent).toContain("Private page"),
    );
    // A Card the reader cannot read offers no way in, so the viewer stays shut.
    expect(view.container.querySelector(".page-viewer")).toBeNull();
    expect(view.container.querySelector("iframe")).toBeNull();
  });

  it("offers Rename, Share, and Delete only to the Page's owner", async () => {
    const view = await openPageViewer(pageOf({ owner: "u2", access: { kind: "space" } }));
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    expect(element(view, ".page-viewer__meta").textContent).toContain("Shared");
    expect(maybeButton(view, "Rename")).toBeNull();
    expect(maybeButton(view, "Share")).toBeNull();
    expect(maybeButton(view, "Delete")).toBeNull();
    expect(view.container.querySelector(".page-share")).toBeNull();
  });
});

describe("the owner's Page controls", () => {
  it("renames the Page and updates the viewer's title", async () => {
    const view = await openPageViewer(pageOf({ current_version: 2 }));
    flush(() => fireEvent.click(button(view, "Rename")));
    const input = element<HTMLInputElement>(view, 'input[name="page_title"]');
    expect(input.value).toBe("Q3 report");
    flush(() => fireEvent.input(input, { target: { value: "Q4 report" } }));
    flush(() => fireEvent.submit(element(view, ".page-viewer__rename")));

    await waitFor(() =>
      expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q4 report"),
    );
    expect(space.pageRenames).toEqual([{ page: "pg1", title: "Q4 report" }]);
  });

  it("shares the Page with Private, People, or the whole Space", async () => {
    const view = await openPageViewer();
    const sharePanel = async (): Promise<HTMLElement> => {
      flush(() => fireEvent.click(button(view, "Share")));
      await waitFor(() => expect(portal(".page-share")).toBeTruthy());
      return portal(".page-share");
    };

    // The three choices are the whole access surface: no public link and no
    // Group sharing in this release.
    const panel = await sharePanel();
    expect(panel.textContent).toContain("Private");
    expect(panel.textContent).toContain("People");
    expect(panel.textContent).toContain("Space");
    expect(panel.textContent).not.toContain("Link");
    expect(panel.textContent).not.toContain("Group");
    expect(portal<HTMLInputElement>('input[value="owner_only"]').checked).toBe(true);

    // People lists the Space's other Users and never the owner or a Group.
    flush(() => fireEvent.click(portal('input[value="people"]')));
    await waitFor(() => expect(portal('input[name="page_person_u2"]')).toBeTruthy());
    expect(document.querySelector('input[name="page_person_u1"]')).toBeNull();
    flush(() => fireEvent.click(portal('input[name="page_person_u2"]')));
    flush(() => fireEvent.click(portalButton("Save")));
    await waitFor(() =>
      expect(space.pageSharings.at(-1)?.access).toEqual({
        kind: "people",
        users: ["u2"],
      }),
    );
    await waitFor(() => expect(document.querySelector(".page-share")).toBeNull());
    expect(element(view, ".page-viewer__meta").textContent).toContain("Shared");

    // The whole Space reads it.
    await sharePanel();
    flush(() => fireEvent.click(portal('input[value="space"]')));
    flush(() => fireEvent.click(portalButton("Save")));
    await waitFor(() => expect(space.pageSharings.at(-1)?.access).toEqual({ kind: "space" }));

    // Private takes the share back.
    await sharePanel();
    flush(() => fireEvent.click(portal('input[value="owner_only"]')));
    flush(() => fireEvent.click(portalButton("Save")));
    await waitFor(() =>
      expect(space.pageSharings.at(-1)?.access).toEqual({
        kind: "owner_only",
      }),
    );
    await waitFor(() =>
      expect(element(view, ".page-viewer__meta").textContent).toContain("Only you"),
    );
  });

  it("deletes the Page after confirmation, and its Card turns generic", async () => {
    const view = await openPageViewer();
    flush(() => fireEvent.click(button(view, "Delete")));
    await waitFor(() => expect(portal(".page-viewer__confirm")).toBeTruthy());
    expect(portal(".page-viewer__confirm").textContent).toContain("Delete this page?");
    flush(() => fireEvent.click(portalButton("Delete page")));

    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    expect(space.pageDeletes).toEqual(["pg1"]);
    // The Page is gone: its Card says only that it is unavailable.
    await waitFor(() =>
      expect(element(view, ".page-card--private").textContent).toContain("Private page"),
    );
    expect(view.container.textContent).not.toContain("Q3 report");
  });

  it("opens Share and Delete as the standard dialog, Cancel before the action", async () => {
    const view = await openPageViewer();
    const shareButton = button(view, "Share");
    shareButton.focus();
    flush(() => fireEvent.click(shareButton));
    await waitFor(() => expect(portal(".dialog.page-share")).toBeTruthy());
    const share = portal(".dialog.page-share");
    // Opening the dialog puts the keyboard inside it.
    await waitFor(() => expect(document.activeElement).toBe(share.querySelector(".dialog__close")));
    expect(share.querySelector(".dialog__head .dialog__title")?.textContent).toBe(
      "Who can read this page",
    );
    expect(
      [...share.querySelectorAll<HTMLButtonElement>(".dialog__foot .btn")].map((known) =>
        known.textContent?.trim(),
      ),
    ).toEqual(["Cancel", "Save"]);
    // Escape closes the dialog and puts focus back on the control that opened it.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector(".page-share")).toBeNull());
    expect(document.activeElement).toBe(shareButton);

    flush(() => fireEvent.click(button(view, "Delete")));
    await waitFor(() => expect(portal(".dialog.page-viewer__confirm")).toBeTruthy());
    const confirm = portal(".page-viewer__confirm");
    expect(confirm.getAttribute("aria-describedby")).toBe(portal(".page-viewer__confirm-text").id);
    expect(
      [...confirm.querySelectorAll<HTMLButtonElement>(".dialog__foot .btn")].map((known) =>
        known.textContent?.trim(),
      ),
    ).toEqual(["Cancel", "Delete page"]);
  });
});

describe("a Page change from the record", () => {
  it("refreshes the Card and the open viewer, and closes it when access is lost", async () => {
    const page = pageOf({ current_version: 1 });
    const view = await openPageCard(page, 1);
    expect(element(view, ".page-card__version").textContent).toBe("Version 1");

    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    expect(element(view, ".page-viewer__meta").textContent).toContain("Version 1");
    expect(element<HTMLIFrameElement>(view, ".page-viewer__frame").getAttribute("src")).toBe(
      "/api/pages/pg1/content?v=1",
    );

    // A later save moves the Page on: the open viewer reloads its frame at the
    // new version, and the Card still names the version its Message showed, so
    // it says there are updates.
    space.pages = [{ ...page, current_version: 2 }];
    record("neha.page.saved", {
      page: page.id,
      version: 2,
      sha256: "aa".repeat(32),
      size: 200,
      media_type: "text/html",
    });
    await waitFor(() =>
      expect(element(view, ".page-viewer__meta").textContent).toContain("Version 2"),
    );
    await waitFor(() =>
      expect(element<HTMLIFrameElement>(view, ".page-viewer__frame").getAttribute("src")).toBe(
        "/api/pages/pg1/content?v=2",
      ),
    );
    await waitFor(() => expect(element(view, ".page-card__version").textContent).toBe("Version 2"));
    expect(element(view, ".page-card__updates").textContent).toBe("New updates available");

    // A rename reaches the open viewer and the Card behind it.
    space.pages = [{ ...page, current_version: 2, title: "Q4 report" }];
    record("neha.page.renamed", { page: page.id, title: "Q4 report" });
    await waitFor(() =>
      expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q4 report"),
    );
    await waitFor(() => expect(element(view, ".page-card__title").textContent).toBe("Q4 report"));

    // Losing access closes the viewer, and the Card becomes generic at once.
    space.pagePrivate[page.id] = true;
    record("neha.page.access.changed", {
      page: page.id,
      previous: { kind: "owner_only" },
      access: { kind: "owner_only" },
    });
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    await waitFor(() =>
      expect(element(view, ".page-card--private").textContent).toContain("Private page"),
    );
    expect(view.container.textContent).not.toContain("Q4 report");
  });
});
