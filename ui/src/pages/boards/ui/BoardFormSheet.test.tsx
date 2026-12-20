// The create Board form grants and claims Bots by ID. Two Bots named alike
// must read apart before the write names one, or the User cannot tell which
// joins the Board.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Commands, Computer, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botUsageOf } from "@/test/fakeSpace";
import BoardFormSheet from "./BoardFormSheet";

const account: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "owner" };

const localComputer: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
  name: "Workstation",
  sharing: "shared",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix",
};

const hostedComputer: Computer = {
  ...localComputer,
  id: "p5",
  kind: "hosted",
  name: "Space Computer",
};

function botOf(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    name,
    computer: "p1",
    chat: `h-${id}`,
    created: "2026-01-01T00:00:00.000Z",
    access: { kind: "owner_only" },
    computer_access: {},
    manage_bots: false,
    full_access: false,
    grants: [],
    read_grants: [],
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
  };
}

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

describe("BoardFormSheet", () => {
  it("claims the Bot whose ID the User chose, not one sharing its name", async () => {
    const command = vi.fn(async () => ({ board: "board1" }));
    const onCreated = vi.fn();
    render(() => (
      <BoardFormSheet
        account={account}
        bots={[botOf("bot-1", "Scout"), botOf("bot-2", "Scout")]}
        users={[]}
        computers={[]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onCreated={onCreated}
      />
    ));

    const labelsOf = (prefix: string) =>
      [...document.querySelectorAll<HTMLInputElement>(`input[name^="${prefix}"]`)].map(
        (input) => input.closest("label")?.textContent?.trim() ?? "",
      );
    for (const prefix of ["board_bot_", "board_claimant_"]) {
      const labels = labelsOf(prefix);
      expect(labels).toHaveLength(2);
      expect(labels.every((label) => label.includes("Scout"))).toBe(true);
      // Two options reading "Scout" would leave the choice to record order.
      expect(new Set(labels).size).toBe(2);
    }

    const name = document.querySelector<HTMLInputElement>('input[name="board_name"]');
    const claimant = document.querySelector<HTMLInputElement>('input[name="board_claimant_bot-2"]');
    if (!name || !claimant) throw new Error("no Board form fields");
    flush(() => fireEvent.input(name, { target: { value: "Launch" } }));
    flush(() => fireEvent.click(claimant));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Board form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_create",
        expect.objectContaining({ bots: ["bot-2"], claimants: ["bot-2"] }),
      ),
    );
    expect(onCreated).toHaveBeenCalledWith("board1");
  });

  it("sends the trimmed one-line description with the new Board", async () => {
    const command = vi.fn(async () => ({ board: "board1" }));
    render(() => (
      <BoardFormSheet
        account={account}
        bots={[]}
        users={[]}
        computers={[]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onCreated={() => {}}
      />
    ));

    const name = document.querySelector<HTMLInputElement>('input[name="board_name"]');
    const description = document.querySelector<HTMLInputElement>('input[name="board_description"]');
    if (!name || !description) throw new Error("no Board description field");
    flush(() => fireEvent.input(name, { target: { value: "Launch" } }));
    flush(() => fireEvent.input(description, { target: { value: " Ships launch work. " } }));
    const form = document.querySelector("form");
    if (!form) throw new Error("no Board form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_create",
        expect.objectContaining({ name: "Launch", description: "Ships launch work." }),
      ),
    );
  });

  it("warns gently only when a selected Local Bot joins a shared Board", () => {
    const view = render(() => (
      <BoardFormSheet
        account={account}
        bots={[botOf("bot-1", "Scout")]}
        users={[{ id: "u2", display_name: "Grace" } as User]}
        computers={[localComputer]}
        commands={{ command: vi.fn(async () => ({ board: "board1" })) } as unknown as Commands}
        onClose={() => {}}
        onCreated={() => {}}
      />
    ));

    // Selecting the Local Bot alone is not sharing yet.
    const botChoice = document.querySelector<HTMLInputElement>('input[name="board_bot_bot-1"]');
    const publicChoice = document.querySelector<HTMLInputElement>('input[name="board_public"]');
    if (!botChoice || !publicChoice) throw new Error("no Board form choices");
    flush(() => fireEvent.click(botChoice));
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();

    // Opening the Board to Everyone adds the note, once.
    flush(() => fireEvent.click(publicChoice));
    const note = document.querySelector("[data-local-bot-note]");
    expect(note?.textContent).toBe(t("collaboration.localBotNote"));

    // Choosing another User as a member shares the Board too.
    flush(() => fireEvent.click(publicChoice));
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
    const userChoice = document.querySelector<HTMLInputElement>('input[name="board_user_u2"]');
    if (!userChoice) throw new Error("no Board user choice");
    flush(() => fireEvent.click(userChoice));
    expect(document.querySelector("[data-local-bot-note]")).not.toBeNull();
    view.unmount();
  });

  it("keeps the Local Bot note off a Hosted Bot's Board", () => {
    const hostedBot = { ...botOf("bot-2", "Quill"), computer: "p5" };
    render(() => (
      <BoardFormSheet
        account={account}
        bots={[hostedBot]}
        users={[]}
        computers={[localComputer, hostedComputer]}
        commands={{ command: vi.fn(async () => ({ board: "board1" })) } as unknown as Commands}
        onClose={() => {}}
        onCreated={() => {}}
      />
    ));
    const botChoice = document.querySelector<HTMLInputElement>('input[name="board_bot_bot-2"]');
    const publicChoice = document.querySelector<HTMLInputElement>('input[name="board_public"]');
    if (!botChoice || !publicChoice) throw new Error("no Board form choices");
    flush(() => fireEvent.click(botChoice));
    flush(() => fireEvent.click(publicChoice));
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();
  });

  it("notes shared memory and a Personal Model only when the Board is shared", () => {
    const saved: Bot = {
      ...botOf("bot-1", "Scout"),
      owner_memory_count: 2,
      uses_personal_model: true,
    };
    const onOpenBotMemory = vi.fn();
    const onOpenBotModel = vi.fn();
    const view = render(() => (
      <BoardFormSheet
        account={account}
        bots={[saved]}
        users={[{ id: "u2", display_name: "Grace" } as User]}
        computers={[localComputer]}
        commands={{ command: vi.fn(async () => ({ board: "board1" })) } as unknown as Commands}
        onOpenBotMemory={onOpenBotMemory}
        onOpenBotModel={onOpenBotModel}
        onClose={() => {}}
        onCreated={() => {}}
      />
    ));

    const botChoice = document.querySelector<HTMLInputElement>('input[name="board_bot_bot-1"]');
    const publicChoice = document.querySelector<HTMLInputElement>('input[name="board_public"]');
    if (!botChoice || !publicChoice) throw new Error("no Board form choices");
    flush(() => fireEvent.click(botChoice));
    expect(document.querySelector("[data-shared-memory-note]")).toBeNull();
    expect(document.querySelector("[data-shared-personal-model-note]")).toBeNull();

    flush(() => fireEvent.click(publicChoice));
    const note = document.querySelector("[data-shared-memory-note]");
    expect(note?.textContent).toContain(t("bot.share.memoryNote", { count: 2 }));
    const personal = document.querySelector("[data-shared-personal-model-note]");
    expect(personal?.textContent).toContain(t("bot.share.personalModelNote"));

    const memoryAction = [...(note?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent?.trim() === t("bot.share.memoryAction"),
    );
    if (!memoryAction) throw new Error("no memory action");
    flush(() => fireEvent.click(memoryAction));
    expect(onOpenBotMemory).toHaveBeenCalledWith("bot-1");

    const switchModel = [...(personal?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent?.trim() === t("bot.share.switchModel"),
    );
    if (!switchModel) throw new Error("no switch model action");
    flush(() => fireEvent.click(switchModel));
    expect(onOpenBotModel).toHaveBeenCalledWith("bot-1");
    view.unmount();
  });

  it("drops human sharing controls in a personal Local Deployment", async () => {
    const command = vi.fn(async () => ({ board: "board1" }));
    render(() => (
      <BoardFormSheet
        account={account}
        soloLocal
        bots={[botOf("bot-1", "Scout")]}
        users={[{ id: "u2", display_name: "Grace" } as User]}
        computers={[localComputer]}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
        onCreated={() => {}}
      />
    ));

    expect(document.querySelector('input[name="board_user_u2"]')).toBeNull();
    expect(document.querySelector('input[name="board_public"]')).toBeNull();
    // The Board's own choices, its Bots and claimants, stay.
    const botChoice = document.querySelector<HTMLInputElement>('input[name="board_bot_bot-1"]');
    const claimant = document.querySelector<HTMLInputElement>('input[name="board_claimant_bot-1"]');
    if (!botChoice || !claimant) throw new Error("no Board form choices");
    flush(() => fireEvent.click(botChoice));
    flush(() => fireEvent.click(claimant));
    expect(document.querySelector("[data-local-bot-note]")).toBeNull();

    const name = document.querySelector<HTMLInputElement>('input[name="board_name"]');
    const form = document.querySelector("form");
    if (!name || !form) throw new Error("no Board form");
    flush(() => fireEvent.input(name, { target: { value: "Personal board" } }));
    fireEvent.submit(form);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "board_create",
        expect.objectContaining({
          name: "Personal board",
          users: [],
          bots: ["bot-1"],
          claimants: ["bot-1"],
          public: false,
        }),
      ),
    );
  });
});
