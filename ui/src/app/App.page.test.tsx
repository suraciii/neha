// A Page in the Chat: the Page Card reads the Page's metadata without its
// content, the viewer loads the current version sandboxed, and the owner's
// rename, sharing, and deletion reach every surface that shows it.
import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Card, Group, Message, SpaceBootstrap } from "@/shared/api";
import { pageOf, space } from "@/test/fakeSpace";
import { dispatchPageLink, resolveEntity } from "@/test/threadNavigation";
import {
  desktop,
  element,
  maybeButton,
  mobile,
  openChat,
  openComputerPanel,
  record,
  rosterRow,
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

// The open Chat with its Page Card ready. The bootstrap names the fields the
// Space's own bootstrap answers beyond the harness's own.
async function openPageCard(
  page = pageOf(),
  cardVersion = page.current_version,
  bootstrap?: Partial<SpaceBootstrap>,
): Promise<View> {
  showPage(page, cardVersion);
  const view = await openChat({ bootstrap });
  await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
  return view;
}

// The open Chat with the Page viewer over it.
async function openPageViewer(
  page = pageOf(),
  cardVersion = page.current_version,
  bootstrap?: Partial<SpaceBootstrap>,
): Promise<View> {
  const view = await openPageCard(page, cardVersion, bootstrap);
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
    expect(element(view, ".page-card__version").textContent).toBe("Page · Version 3");
    expect(view.container.querySelector(".page-card__updates")).toBeNull();
    // The Card is a control that opens the current version; the content route
    // is the viewer's alone.
    expect(element(view, "button.page-card").getAttribute("data-page")).toBe("pg1");
    expect(view.container.querySelector("iframe")).toBeNull();
    expect(requests.filter((path) => path.startsWith("/api/pages/"))).toEqual([]);
  });

  it("says New updates available when the Page moved past the Card's version", async () => {
    const view = await openPageCard(pageOf({ current_version: 4 }), 2);
    expect(element(view, ".page-card__version").textContent).toBe("Page · Version 4");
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
    await openComputerPanel(view);
    // The Computer panel takes the third column's room, so a Page over this
    // Chat covers it instead of docking beside it: the viewer reads the room
    // the Chat has left, and the harness answers from the viewport alone.
    flush(() => setViewWidth(1024));
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    const screen = view.container.querySelector<HTMLElement>(".computer__machine-head--action");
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

  it("closes a same-Chat PageViewer link to its own Bot without pushing history", async () => {
    const botId = "0190a5b0-1234-7abc-8def-1234567890ae";
    const originalBot = space.bot.id;
    const originalChatBot = space.chat.bot;
    space.bot.id = botId;
    space.chat.bot = botId;
    try {
      desktop();
      const page = pageOf({ id: "pg-bot-link", chat: "h1", title: "Bot report", bot: botId });
      resolveEntity({ id: botId, kind: "bot", title: space.bot.name, navigable: true });
      const view = await openPageViewer(page);
      const push = vi.spyOn(window.history, "pushState");
      try {
        await dispatchPageLink(page.id, `neha:bot/${botId}`);
        await waitFor(() => expect(view.container.querySelector("[data-page-viewer]")).toBeNull());
        await waitFor(() => expect(history.state?.nehaOverlay).toBeUndefined());
        expect(history.state).toMatchObject({ chat: "h1", view: "chats" });
        expect(push).not.toHaveBeenCalled();
      } finally {
        push.mockRestore();
      }
    } finally {
      space.bot.id = originalBot;
      space.chat.bot = originalChatBot;
    }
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

  it("offers the owner's controls only to the Page's owner", async () => {
    const view = await openPageViewer(pageOf({ owner: "u2", access: { kind: "space" } }));
    expect(element(view, ".page-viewer__head .page__titles h1").textContent).toBe("Q3 report");
    expect(element(view, ".page-viewer__meta").textContent).toContain("Shared");
    // Every reader can export or present the Page, but only its owner can
    // rename, delete, or change sharing.
    expect(element(view, '[aria-label="Export"]')).toBeTruthy();
    expect(element(view, '[aria-label="Fullscreen"]')).toBeTruthy();
    expect(maybeButton(view, "Rename")).toBeNull();
    expect(maybeButton(view, "Delete")).toBeNull();
    expect(view.container.querySelector('[aria-label="Share & export"]')).toBeNull();
    expect(view.container.querySelector('[aria-label="More actions"]')).toBeNull();
    expect(view.container.querySelector(".page-share")).toBeNull();
    flush(() => fireEvent.click(element(view, '[aria-label="Export"]')));
    await waitFor(() => expect(portal(".page-export")).toBeTruthy());
    expect(portal(".page-export").textContent).toContain("Download HTML");
    expect(portal(".page-export").textContent).toContain("Print or save as PDF");
    expect(portal(".page-export").textContent).not.toContain("Who can read this page");
    expect(portal(".page-export").textContent).not.toContain("Public read-only link");
  });

  it("presents the Page over everything, and Escape steps out before closing", async () => {
    const view = await openPageViewer();
    const viewer = element(view, ".page-viewer");
    flush(() => fireEvent.click(element(view, '[aria-label="Fullscreen"]')));
    await waitFor(() => expect(viewer.classList.contains("page-viewer--presenting")).toBe(true));
    expect(viewer.getAttribute("aria-modal")).toBe("true");
    // The head is gone and the floating exit is the keyboard's landing place.
    expect(element(view, ".page-viewer__present-exit")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("aria-label")).toBe("Exit fullscreen"),
    );

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(viewer.classList.contains("page-viewer--presenting")).toBe(false));
    expect(view.container.querySelector(".page-viewer")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("aria-label")).toBe("Fullscreen"),
    );

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
  });
});

describe("the owner's Page controls", () => {
  it("renames the Page and updates the viewer's title", async () => {
    const view = await openPageViewer(pageOf({ current_version: 2 }));
    flush(() => fireEvent.click(element(view, '[aria-label="More actions"]')));
    await waitFor(() => expect(portal('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(portalButton("Rename")));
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
    // Sharing lives in the Share & export popover, behind its one way in.
    const sharePanel = async (): Promise<HTMLElement> => {
      flush(() => fireEvent.click(element(view, '[aria-label="Share & export"]')));
      await waitFor(() => expect(portal(".page-export")).toBeTruthy());
      flush(() => fireEvent.click(portalButton("Change")));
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
    flush(() => fireEvent.click(element(view, '[aria-label="More actions"]')));
    await waitFor(() => expect(portal('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(portalButton("Delete")));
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

  it("offers the public link only where the Space's bootstrap serves public Pages", async () => {
    const view = await openPageViewer();
    flush(() => fireEvent.click(element(view, '[aria-label="Share & export"]')));
    await waitFor(() => expect(portal(".page-export")).toBeTruthy());
    // The default Space answers no public Pages: the popover stops at the
    // exports and the way into sharing.
    expect(document.querySelector(".page-link")).toBeNull();
    cleanup();

    const serving = await openPageViewer(pageOf(), 1, {
      public_pages_enabled: true,
    } as Partial<SpaceBootstrap>);
    flush(() => fireEvent.click(element(serving, '[aria-label="Share & export"]')));
    await waitFor(() => expect(portal(".page-link")).toBeTruthy());
    expect(portal(".page-link").textContent).toContain("Enable public link");
  });

  it("opens Share and Delete as the standard dialog, Cancel before the action", async () => {
    const view = await openPageViewer();
    const shareButton = element<HTMLButtonElement>(view, '[aria-label="Share & export"]');
    shareButton.focus();
    flush(() => fireEvent.click(shareButton));
    await waitFor(() => expect(portal(".page-export")).toBeTruthy());
    // The popover is not a modal: Escape hands the keyboard back to the
    // trigger without touching the viewer.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector(".page-export")).toBeNull());
    expect(document.activeElement).toBe(shareButton);
    flush(() => fireEvent.click(shareButton));
    await waitFor(() => expect(portal(".page-export")).toBeTruthy());
    flush(() => fireEvent.click(portalButton("Change")));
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

    flush(() => fireEvent.click(element(view, '[aria-label="More actions"]')));
    await waitFor(() => expect(portal('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(portalButton("Delete")));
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

describe("the Page beside the Chat", () => {
  // A Group whose stream carries the Page Card, so a Page opens from a Chat
  // that also has a Members sheet and Threads.
  function groupOf(id: string): Group {
    return {
      id,
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "user", id: "u3" }, role: "read" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u1",
          role: "post",
          subscription: "mentions",
        },
      ],
      status: "idle",
      active_runs: [],
    };
  }

  it("docks beside the Chat on a wide viewport and refreshes from the record without touching the draft", async () => {
    desktop();
    const page = pageOf({ current_version: 1 });
    const view = await openPageViewer(page, 1);

    // The viewer is a pane, not a cover: the conversation keeps its keyboard
    // and the composer is the same control it was.
    expect(element(view, ".chat").classList.contains("chat--page")).toBe(true);
    expect(element(view, ".page-viewer").classList.contains("page-viewer--docked")).toBe(true);
    expect(element(view, ".page-viewer").getAttribute("aria-modal")).toBeNull();
    expect(element(view, ".chat__conversation").hasAttribute("inert")).toBe(false);
    const form = element(view, "form.composer");
    const draft = form.querySelector<HTMLTextAreaElement>("textarea");
    if (!draft) throw new Error("no composer field in the view");
    flush(() => fireEvent.input(draft, { target: { value: "keep this draft" } }));
    expect(draft.value).toBe("keep this draft");

    // A save the record reports moves the docked Page on: the viewer reads it
    // again and reloads its frame, and the Chat never remounts.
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
    expect(element(view, "form.composer")).toBe(form);
    expect(form.querySelector("textarea")).toBe(draft);
    expect(draft.value).toBe("keep this draft");

    // Escape leaves the viewer and nothing else; the draft is where it was.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    expect(element(view, ".chat").classList.contains("chat--page")).toBe(false);
    expect(element<HTMLTextAreaElement>(view, "form.composer textarea").value).toBe(
      "keep this draft",
    );
  });

  it("presents a docked Page over the whole main area and restores the non-inert pane", async () => {
    desktop();
    const view = await openPageViewer();
    const viewer = element(view, ".page-viewer");
    const composer = element(view, "form.composer");
    expect(viewer.classList.contains("page-viewer--docked")).toBe(true);
    expect(element(view, ".chat__conversation").hasAttribute("inert")).toBe(false);

    flush(() => fireEvent.click(element(view, '[aria-label="Fullscreen"]')));
    await waitFor(() => expect(viewer.classList.contains("page-viewer--presenting")).toBe(true));
    // The docked class remains, while presentation's CSS override removes the
    // pane width/border and its cover makes the Chat inert.
    expect(viewer.classList.contains("page-viewer--docked")).toBe(true);
    expect(viewer.getAttribute("aria-modal")).toBe("true");
    expect(element(view, ".chat__conversation").closest("[inert]")).toBeTruthy();
    expect(composer.closest("[inert]")).toBeTruthy();

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(viewer.classList.contains("page-viewer--presenting")).toBe(false));
    expect(viewer.classList.contains("page-viewer--docked")).toBe(true);
    expect(viewer.getAttribute("aria-modal")).toBeNull();
    expect(element(view, ".chat__conversation").hasAttribute("inert")).toBe(false);
    expect(composer.closest("[inert]")).toBeNull();
    expect(element(view, "form.composer")).toBe(composer);
  });

  it("lets a Group sheet open over the docked Page, and gives a Thread the pane's place", async () => {
    desktop();
    space.groups = [groupOf("g1")];
    space.pages = [pageOf()];
    const card: Message = {
      id: "gm-page",
      chat: "g1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "",
      at: "2026-01-01T09:00:00.000Z",
      seq: "2",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
      file: null,
      card: { kind: "page", input: { page: "pg1", version: 1 } } as Card,
    };
    space.groupMessages = [card];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer--docked")).toBeTruthy());

    // The Chat beside the Page still answers its own header: the Members
    // sheet opens over the Page and closes back onto it.
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());
    expect(element(view, ".page-viewer--docked")).toBeTruthy();

    // A Thread needs the pane's place: the Page gives way to it, and closing
    // the Thread returns to the Chat with no Page left open.
    flush(() => fireEvent.click(element(view, '[data-message="gm-page"] .chat__reply')));
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
    await waitFor(() => expect(element(view, ".thread-view")).toBeTruthy());
    // Closing the Thread returns to the Chat with no Page left open.
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.container.querySelector(".thread-view")).toBeNull());
    expect(view.container.querySelector(".page-viewer")).toBeNull();
    expect(element(view, ".chat").classList.contains("chat--page")).toBe(false);
  });
});

describe("a Page change from the record", () => {
  it("refreshes the Card and the open viewer, and closes it when access is lost", async () => {
    const page = pageOf({ current_version: 1 });
    const view = await openPageCard(page, 1);
    expect(element(view, ".page-card__version").textContent).toBe("Page · Version 1");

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
    await waitFor(() =>
      expect(element(view, ".page-card__version").textContent).toBe("Page · Version 2"),
    );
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
