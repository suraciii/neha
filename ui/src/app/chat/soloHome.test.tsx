// The single Primary Bot Space home across the shell: phone 1a → 1b → v2 as
// containers and Bots come and go, desktop 1a, the write dock's one-time
// Composer focus, and the real Models settings hand-off.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { type BoardView, type Group, ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { drain, mobile, record, renderApp, rosterRow, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function groupFixture(overrides: Partial<Group> = {}): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
    ...overrides,
  };
}

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

function ancestorWithClass(element: Element, className: string): HTMLElement | null {
  for (let node = element.parentElement; node !== null; node = node.parentElement) {
    if (node.classList.contains(className)) return node;
  }
  return null;
}

function rosterAside(view: View): HTMLElement {
  const aside = view.container.querySelector<HTMLElement>("aside#bot-roster");
  if (!aside) throw new Error("missing roster aside");
  return aside;
}

function dock(view: View): HTMLButtonElement | null {
  return within(rosterAside(view)).queryByRole<HTMLButtonElement>("button", {
    name: t("chat.placeholder", { name: "Scout" }),
  });
}

function setupButton(view: View): HTMLButtonElement | null {
  return within(rosterAside(view)).queryByRole<HTMLButtonElement>("button", {
    name: t("chat.onboarding.openModels"),
  });
}

function stage(view: View): HTMLButtonElement {
  return within(rosterAside(view)).getByRole<HTMLButtonElement>("button", {
    name: `${t("roster.openChat")} · Scout`,
  });
}

function primaryRow(view: View): HTMLButtonElement | null {
  return rosterAside(view).querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
}

function composer(view: View): HTMLTextAreaElement | null {
  return within(view.container).queryByRole<HTMLTextAreaElement>("textbox", {
    name: /Scout/,
  });
}

describe("the single Primary Bot home in the shell", () => {
  it("moves a phone from 1a to 1b to v2 as containers and Bots come and go", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(stage(view)).toBeTruthy());
    const aside = rosterAside(view);
    expect(aside.classList.contains("roster--solo-primary")).toBe(true);
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(false);
    expect(ancestorWithClass(stage(view), "roster__solo-canvas")).toBeTruthy();
    expect(dock(view)).toBeTruthy();
    expect(stage(view).textContent).toContain("Scout");
    await waitFor(() =>
      expect(view.container.querySelector('[data-solo-greeting="true"]')?.textContent).toBe(
        t("chat.empty.greeting"),
      ),
    );

    // A Group turns 1a into 1b; the dock goes away and the Group row follows
    // the hero in the roster's own scroll.
    space.groups = [groupFixture()];
    record("neha.group.created", { group: "g1", owner: "u1", name: "Launch" });
    await waitFor(() =>
      expect(aside.classList.contains("roster--solo-with-containers")).toBe(true),
    );
    expect(aside.classList.contains("roster--solo-primary")).toBe(false);
    expect(dock(view)).toBeNull();
    const groupRow = await waitFor(() => {
      const row = view.container.querySelector<HTMLElement>('[data-group-row="g1"]');
      if (!row) throw new Error("no group row");
      return row;
    });
    const lane = ancestorWithClass(stage(view), "roster__solo-lane");
    if (!lane) throw new Error("missing solo lane");
    expect(lane.compareDocumentPosition(groupRow) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    // A Board keeps 1b; archiving it still counts as a container.
    const board = boardFixture();
    space.boards = [board];
    record("neha.board.created", {
      board: board.board,
      owner: "u1",
      name: board.name,
      claimants: [],
      tags: [],
      standalone: true,
    });
    await waitFor(() =>
      expect(view.container.querySelector('[data-board-row="board1"]')).toBeTruthy(),
    );
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(true);

    space.boards = [{ ...board, archived: true }];
    record("neha.board.archived", { board: "board1", archived: true });
    await waitFor(() =>
      expect(view.container.querySelector('[data-board-row="board1"]')).toBeNull(),
    );
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(true);

    // Deleting the Board leaves the Group holding 1b.
    space.boards = [];
    record("neha.board.deleted", { board: "board1" });
    await drain();
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(true);

    // Removing the last Group returns 1a with its dock.
    space.groups = [];
    record("neha.group.deleted", { group: "g1", deleted_by: "u1", members: ["u1"] });
    await waitFor(() => expect(aside.classList.contains("roster--solo-primary")).toBe(true));
    expect(ancestorWithClass(stage(view), "roster__solo-canvas")).toBeTruthy();
    expect(dock(view)).toBeTruthy();

    // A second Bot returns the v2 roster.
    space.extraBots = [space.otherBot];
    space.chats = [space.chat, space.otherChat];
    record("neha.bot.created", {
      bot: "b2",
      owner: "u1",
      name: "Quill",
      computer: "p1",
      chat: "h2",
    });
    await waitFor(() => expect(rosterRow(view, "Quill")).toBeTruthy());
    expect(aside.classList.contains("roster--solo-primary")).toBe(false);
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(false);
    expect(ancestorWithClass(primaryRow(view)!, "roster__solo-canvas")).toBeNull();
    expect(dock(view)).toBeNull();
    expect(aside.querySelectorAll("[data-bot-row]")).toHaveLength(2);

    // Deleting that second Bot returns the solo home.
    space.extraBots = [];
    space.chats = [space.chat];
    record("neha.bot.deleted", { bot: "b2", deleted_by: "u1", groups: [] });
    await waitFor(() => expect(aside.classList.contains("roster--solo-primary")).toBe(true));
    expect(dock(view)).toBeTruthy();
  });

  it("keeps the desktop 1a stage in the sidebar without a dock or a fake input", async () => {
    const view = renderApp();
    await waitFor(() => expect(stage(view)).toBeTruthy());
    const aside = rosterAside(view);
    expect(aside.classList.contains("roster--solo-primary")).toBe(true);
    expect(ancestorWithClass(stage(view), "roster__solo-canvas")).toBeTruthy();
    expect(dock(view)).toBeNull();
    expect(setupButton(view)).toBeNull();
    expect(aside.querySelector("input, textarea")).toBeNull();
    expect(stage(view).querySelector("[data-avatar-engine]")).toBeTruthy();
    await waitFor(() => expect(composer(view)).toBeTruthy());

    // Desktop 1b does not get the phone hero: containers fall back to v2.
    space.groups = [groupFixture()];
    record("neha.group.created", { group: "g1", owner: "u1", name: "Launch" });
    await waitFor(() => expect(aside.classList.contains("roster--solo-primary")).toBe(false));
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(false);
    expect(ancestorWithClass(primaryRow(view)!, "roster__solo-canvas")).toBeNull();
    expect(view.container.querySelector('[data-group-row="g1"]')).toBeTruthy();
  });

  it("focuses the real Composer from the dock once, while a stage tap opens reading", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(dock(view)).toBeTruthy());

    flush(() => fireEvent.click(dock(view)!));
    const input = await waitFor(() => {
      const field = composer(view);
      if (!field || field.disabled) throw new Error("composer not ready");
      return field;
    });
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(history.state?.chat).toBe(space.chat.id);

    // Back to the roster, then tap the stage: the same Chat opens for reading
    // without focusing the Composer.
    input.blur();
    history.back();
    await waitFor(() => expect(stage(view)).toBeTruthy());
    flush(() => fireEvent.click(stage(view)));
    await waitFor(() => expect(composer(view)).toBeTruthy());
    await drain();
    expect(document.activeElement).not.toBe(composer(view));
  });

  it("does not enter 1a while board_list is pending, then enters 1b when it answers", async () => {
    history.replaceState(null, "");
    mobile();
    space.boards = [boardFixture()];
    const release = space.holdCommand("board_list");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector('[data-bot-row="b1"]')).toBeTruthy());
    const aside = rosterAside(view);
    expect(aside.classList.contains("roster--solo-primary")).toBe(false);
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(false);
    expect(view.container.querySelector("[data-solo-entry]")).toBeNull();
    release();
    await waitFor(() =>
      expect(aside.classList.contains("roster--solo-with-containers")).toBe(true),
    );
    expect(view.container.querySelector('[data-board-row="board1"]')).toBeTruthy();
  });

  it("does not fall back to 1a when board_list fails without cached Boards", async () => {
    history.replaceState(null, "");
    mobile();
    space.boards = [boardFixture()];
    space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector('[data-bot-row="b1"]')).toBeTruthy());
    await drain();
    const aside = rosterAside(view);
    expect(aside.classList.contains("roster--solo-primary")).toBe(false);
    expect(aside.classList.contains("roster--solo-with-containers")).toBe(false);
    expect(view.container.querySelector("[data-solo-entry]")).toBeNull();
  });

  it("wires the model-not-ready dock to the real Models settings", async () => {
    history.replaceState(null, "");
    mobile();
    space.models = [];
    space.providers = [];
    const view = renderApp();
    await waitFor(() => expect(setupButton(view)).toBeTruthy());
    expect(dock(view)).toBeNull();
    expect(view.container.querySelector('[data-solo-state="model"]')?.textContent).toBe(
      t("chat.onboarding.resumeTitle"),
    );
    flush(() => fireEvent.click(setupButton(view)!));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog).toBeTruthy();
    await waitFor(() =>
      expect(
        within(dialog).getAllByRole("heading", { name: t("settings.section.models") }).length,
      ).toBeGreaterThan(0),
    );
  });
});
