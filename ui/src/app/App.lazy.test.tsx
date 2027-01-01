// The shell's cold pages load on first open, never with the Space entry: the
// route gates each lazy page, so a surface that has not been asked for has not
// imported its chunk yet.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Message } from "@/shared/api";
import { runListItem, runTraceResult, space } from "@/test/fakeSpace";
import {
  button,
  element,
  openBotPanel,
  openPlugins,
  openSettingsSurface,
  renderApp,
  rosterRow,
  settingsSection,
  useView,
} from "@/test/view";

// Each factory runs the first time the page's lazy import is executed. The
// page modules are imported only through each page barrel, so a false flag
// after the workspace paints proves the route's gate kept the chunk unloaded.
const loaded = vi.hoisted(() => ({
  settings: false,
  vault: false,
  library: false,
  boards: false,
  boardForm: false,
  automations: false,
  botPanel: false,
  runDetails: false,
  signedOutRoutes: false,
  searchPage: false,
  boardRequests: false,
  chatSidebar: false,
  computerPanel: false,
  pageViewer: false,
  groupCanvas: false,
  newBotForm: false,
  getAppsDialog: false,
}));

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/pages/chat/ui/AutomationsPage", async (importOriginal) => {
  loaded.automations = true;
  return importOriginal();
});
vi.mock("@/pages/chat/ui/BotPanel", async (importOriginal) => {
  loaded.botPanel = true;
  return importOriginal();
});
vi.mock("@/pages/chat/ui/RunDetailsView", async (importOriginal) => {
  loaded.runDetails = true;
  return importOriginal();
});
vi.mock("@/pages/boards/ui/BoardsPage", async (importOriginal) => {
  loaded.boards = true;
  return importOriginal();
});
vi.mock("@/pages/boards/ui/BoardFormSheet", async (importOriginal) => {
  loaded.boardForm = true;
  return importOriginal();
});
vi.mock("@/pages/library/ui/LibraryPage", async (importOriginal) => {
  loaded.library = true;
  return importOriginal();
});
vi.mock("@/pages/settings/ui/SettingsPage", async (importOriginal) => {
  loaded.settings = true;
  return importOriginal();
});
vi.mock("@/pages/vault/ui/VaultPage", async (importOriginal) => {
  loaded.vault = true;
  return importOriginal();
});
vi.mock("@/app/entry/SignedOutRoutes", async (importOriginal) => {
  loaded.signedOutRoutes = true;
  return importOriginal();
});
vi.mock("@/pages/search/ui/SearchPage", async (importOriginal) => {
  loaded.searchPage = true;
  return importOriginal();
});
vi.mock("@/app/shell/BoardRequestsSheet", async (importOriginal) => {
  loaded.boardRequests = true;
  return importOriginal();
});
vi.mock("@/pages/chat/ui/ChatSidebar", async (importOriginal) => {
  loaded.chatSidebar = true;
  return importOriginal();
});
vi.mock("@/pages/chat/ui/ComputerPanel", async (importOriginal) => {
  loaded.computerPanel = true;
  return importOriginal();
});
vi.mock("@/widgets/page-viewer/ui/PageViewer", async (importOriginal) => {
  loaded.pageViewer = true;
  return importOriginal();
});
vi.mock("@/pages/chat/ui/GroupCanvas", async (importOriginal) => {
  loaded.groupCanvas = true;
  return importOriginal();
});
vi.mock("@/app/shell/NewBotForm", async (importOriginal) => {
  loaded.newBotForm = true;
  return importOriginal();
});
vi.mock("@/shared/client-apps/GetAppsDialog", async (importOriginal) => {
  loaded.getAppsDialog = true;
  return importOriginal();
});

function reply(): Message {
  return {
    id: "m2",
    chat: space.chat.id,
    author: { kind: "bot", id: space.bot.id },
    acting: space.account.id,
    text: "Done.",
    at: "2026-01-01T00:00:01.000Z",
    seq: "2",
    run: "r1",
    file: null,
    run_summary: { run: "r1", action_count: 1, has_reasoning: false, has_details: true },
  };
}

describe("cold pages", () => {
  useView();

  it("loads each lazy page only when the route first opens it", async () => {
    space.messages = [reply()];
    space.boards = [
      {
        board: "board1",
        owner: "u1",
        name: "Launch Board",
        claimants: [],
        tags: [],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [],
        archived: false,
      },
    ];
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    const trigger = await view.findByRole("button", { name: "Message actions" });
    expect(trigger).toBeTruthy();
    const none = {
      settings: false,
      vault: false,
      library: false,
      boards: false,
      boardForm: false,
      automations: false,
      botPanel: false,
      runDetails: false,
      signedOutRoutes: false,
      searchPage: false,
      boardRequests: false,
      chatSidebar: false,
      computerPanel: false,
      pageViewer: false,
      groupCanvas: false,
      newBotForm: false,
      getAppsDialog: false,
    };
    expect(loaded).toEqual(none);

    // The Run reader opens from the reply's menu and closes back to the Chat.
    flush(() => fireEvent.click(trigger));
    const process = await screen.findByRole("menuitem", { name: /View process/ });
    flush(() => fireEvent.click(process));
    await waitFor(() => expect(element(view, ".run-details")).toBeTruthy());
    expect(loaded).toEqual({ ...none, runDetails: true });
    flush(() => fireEvent.click(element(view, ".run-details__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());

    // Settings loads on open; the Vault section keeps its own separate chunk.
    await openSettingsSurface(view);
    expect(loaded).toEqual({ ...none, runDetails: true, settings: true });
    flush(() => fireEvent.click(settingsSection(view, "Vault")));
    await waitFor(() => expect(element(view, "[data-settings-vault]")).toBeTruthy());
    expect(loaded).toEqual({ ...none, runDetails: true, settings: true, vault: true });
    flush(() => fireEvent.click(element(view, 'button[aria-label="Close Settings"]')));
    await waitFor(() => expect(view.baseElement.querySelector("[role=dialog]")).toBeNull());

    // Plugins loads on open inside Settings and leaves with the dialog.
    await openPlugins(view);
    expect(loaded).toEqual({
      ...none,
      runDetails: true,
      settings: true,
      vault: true,
      library: true,
    });
    flush(() => fireEvent.click(element(view, 'button[aria-label="Close Settings"]')));
    await waitFor(() => expect(view.baseElement.querySelector("[role=dialog]")).toBeNull());

    // A Board loads its page on open; the New Board form loads on demand.
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    expect(loaded).toEqual({
      ...none,
      runDetails: true,
      settings: true,
      vault: true,
      library: true,
      boards: true,
    });
    flush(() => fireEvent.click(view.getByRole("button", { name: "New" })));
    const newBoardItem = await waitFor(() =>
      within(view.baseElement).getByRole("menuitem", { name: /New Board/ }),
    );
    flush(() => fireEvent.click(newBoardItem));
    await waitFor(() => expect(view.baseElement.querySelector(".board-form")).toBeTruthy());
    expect(loaded).toEqual({
      ...none,
      runDetails: true,
      settings: true,
      vault: true,
      library: true,
      boards: true,
      boardForm: true,
    });
    flush(() => fireEvent.click(element(view, ".board-form .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".board-form")).toBeNull());

    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Automations", "automations")));
    await waitFor(() => expect(element(view, ".automations-page")).toBeTruthy());
    expect(loaded).toEqual({
      ...none,
      runDetails: true,
      settings: true,
      vault: true,
      library: true,
      boards: true,
      boardForm: true,
      automations: true,
    });
    flush(() => fireEvent.click(element(view, 'button[aria-label="Close Settings"]')));
    await waitFor(() => expect(view.baseElement.querySelector("[role=dialog]")).toBeNull());

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
    await openBotPanel(view);
    expect(loaded).toEqual({
      ...none,
      settings: true,
      vault: true,
      library: true,
      boards: true,
      boardForm: true,
      automations: true,
      botPanel: true,
      runDetails: true,
      chatSidebar: true,
      computerPanel: true,
    });
  });
});
