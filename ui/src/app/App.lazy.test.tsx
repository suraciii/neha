// The shell's cold pages load on first open, never with the Space entry: the
// route gates each lazy page, so a surface that has not been asked for has not
// imported its chunk yet.
import { fireEvent, waitFor } from "@solidjs/testing-library";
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
import { chooseWorkspace } from "@/test/workspace";

// Each factory runs the first time the page's lazy import is executed. The
// spaces module is imported only through the page barrel, so a false flag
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
    space.runTraces.r1 = runTraceResult(runListItem());
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await waitFor(() => expect(element(view, ".chat__run-action")).toBeTruthy());
    expect(loaded).toEqual({
      settings: false,
      vault: false,
      library: false,
      boards: false,
      boardForm: false,
      automations: false,
      botPanel: false,
      runDetails: false,
    });

    // The Run reader opens from the reply's entry and closes back to the Chat.
    flush(() => fireEvent.click(element(view, ".chat__run-action")));
    await waitFor(() => expect(element(view, ".run-details")).toBeTruthy());
    expect(loaded.runDetails).toBe(true);
    flush(() => fireEvent.click(element(view, ".run-details__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());

    // Settings loads on open; the Vault section keeps its own separate chunk.
    await openSettingsSurface(view);
    expect(loaded.settings).toBe(true);
    expect(loaded.vault).toBe(false);
    flush(() => fireEvent.click(settingsSection(view, "Vault")));
    await waitFor(() => expect(element(view, "[data-settings-vault]")).toBeTruthy());
    expect(loaded.vault).toBe(true);
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());

    // Plugins loads on open and unmounts its frame when left.
    await openPlugins(view);
    expect(loaded.library).toBe(true);
    flush(() => fireEvent.click(element(view, "[data-plugins-close]")));
    await waitFor(() => expect(view.baseElement.querySelector(".library")).toBeNull());

    // Boards loads on open; its form chunk belongs to the same page.
    await chooseWorkspace(view, "Boards");
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    expect(loaded.boards).toBe(true);
    flush(() => fireEvent.click(button(view, "New Board")));
    await waitFor(() => expect(view.baseElement.querySelector(".board-form")).toBeTruthy());
    expect(loaded.boardForm).toBe(true);
    flush(() => fireEvent.click(element(view, ".board-form .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".board-form")).toBeNull());

    await chooseWorkspace(view, "Automations");
    await waitFor(() => expect(element(view, ".automations-page")).toBeTruthy());
    expect(loaded.automations).toBe(true);

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
    await openBotPanel(view);
    expect(loaded.botPanel).toBe(true);
  });
});
