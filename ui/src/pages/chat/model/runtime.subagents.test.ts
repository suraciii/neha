import { createRoot, createStore } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type { Account, Commands } from "@/shared/api";
import { createChatRuntime } from "./runtime";
import { emptyChatState } from "./store";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const disposers: (() => void)[] = [];

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function runtime() {
  const command = vi.fn(async (name: string) => {
    if (name === "subagent_show") {
      return {
        subagent: "s1",
        title: "Research",
        status: "running",
        acting: "u1",
        chat: "h1",
        run: "sub1",
        started_at: "2026-01-01T09:30:00.000Z",
        steps: 2,
        plan: 1,
        output: "hello",
        error: null,
      };
    }
    if (name === "subagent_stop") {
      return { subagent: "s1", status: "cancelled", runs: ["sub1", "sub1b"] };
    }
    if (name === "subagent_list") {
      return {
        subagents: [{ subagent: "s1", title: "Research", status: "running", runs: 2 }],
      };
    }
    throw new Error(`unexpected command ${name}`);
  });
  const commands = {
    command,
    subscribe: vi.fn(async () => {}),
    supportsStandingWork: () => true,
  } as unknown as Commands;
  const [chatState, setChatState] = createStore(emptyChatState());
  let value!: ReturnType<typeof createChatRuntime>;
  let record!: ReturnType<typeof createRecordFeed>;
  const dispose = createRoot((end) => {
    value = createChatRuntime({
      account: () => account,
      adoptVaultEntries: vi.fn(),
      chatState,
      commands,
      errorText: () => null,
      isMobile: () => false,
      providers: () => [],
      readComputers: async () => [],
      remember: vi.fn(),
      screenOf: () => ({ chat: null }),
      setChatState,
      setLibraryEvents: vi.fn(),
      setPeopleEvents: vi.fn(),
      setProviderEvents: vi.fn(),
      setComputerEvents: vi.fn(),
      setTaskEvents: vi.fn(),
      setBoardEvents: vi.fn(),
      setBoardContentEvents: vi.fn(),
      isBoardConversation: () => false,
      setView: vi.fn(),
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat: vi.fn(),
      updateSettings: vi.fn(),
      updateShell: vi.fn(),
      view: () => "chats",
      record: () => record,
    });
    record = createRecordFeed(value.recordHooks);
    return () => {
      value.dispose();
      end();
    };
  });
  disposers.push(dispose);
  return { value, command };
}

describe("the runtime's Subagent commands", () => {
  it("reads one Subagent through subagent_show", async () => {
    const { value, command } = runtime();
    await expect(value.subagentShow("s1")).resolves.toMatchObject({
      subagent: "s1",
      run: "sub1",
      output: "hello",
    });
    expect(command).toHaveBeenCalledWith("subagent_show", { subagent: "s1" });
  });

  it("stops one Subagent through subagent_stop", async () => {
    const { value, command } = runtime();
    await expect(value.subagentStop("s1")).resolves.toEqual({
      subagent: "s1",
      status: "cancelled",
      runs: ["sub1", "sub1b"],
    });
    expect(command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" });
  });

  it("lists the Conversation's active and recent Subagents", async () => {
    const { value, command } = runtime();
    await expect(value.subagentList("h1")).resolves.toEqual([
      { subagent: "s1", title: "Research", status: "running", runs: 2 },
    ]);
    expect(command).toHaveBeenCalledWith("subagent_list", { chat: "h1" });
  });
});
