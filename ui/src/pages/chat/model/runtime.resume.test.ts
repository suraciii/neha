import { createRoot, createStore } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Commands, SubscriptionHandlers } from "@/shared/api";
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
    if (name === "notification_list") return { mutes: [] };
    if (name === "presence_report") return {};
    throw new Error(`unexpected command ${name}`);
  });
  let handlers!: SubscriptionHandlers;
  const commands = {
    command,
    subscribe: vi.fn(async (value: SubscriptionHandlers) => {
      handlers = value;
    }),
    supportsStandingWork: () => true,
  } as unknown as Commands;
  const readComputers = vi.fn(async () => []);
  const [chatState, setChatState] = createStore(emptyChatState());
  let value!: ReturnType<typeof createChatRuntime>;
  const dispose = createRoot((end) => {
    value = createChatRuntime({
      account: () => account,
      adoptVaultEntries: vi.fn(),
      chatState,
      commands,
      errorText: () => null,
      isMobile: () => false,
      providers: () => [],
      readComputers,
      remember: vi.fn(),
      screenOf: () => ({ chat: null }),
      setChatState,
      setLibraryEvents: vi.fn(),
      setPeopleEvents: vi.fn(),
      setProviderEvents: vi.fn(),
      setComputerEvents: vi.fn(),
      setTaskEvents: vi.fn(),
      setView: vi.fn(),
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat: vi.fn(),
      updateSettings: vi.fn(),
      updateShell: vi.fn(),
      view: () => "chats",
    });
    return () => {
      value.dispose();
      end();
    };
  });
  disposers.push(dispose);
  return { value, command, readComputers, handlers: () => handlers };
}

describe("the runtime's resumed subscription", () => {
  it("refreshes Computer state and notification mutes after a tail resume", async () => {
    const { value, command, readComputers, handlers } = runtime();
    await value.startFollowing();
    expect(command).toHaveBeenCalledWith("notification_list");
    command.mockClear();
    readComputers.mockClear();

    handlers().onSnapshot?.([], "321", true);
    await vi.waitFor(() => {
      expect(readComputers).toHaveBeenCalledTimes(1);
      expect(command).toHaveBeenCalledWith("notification_list");
    });
  });

  it("does not repeat the resume refresh for the opening tail snapshot", async () => {
    const { value, command, readComputers, handlers } = runtime();
    await value.startFollowing();
    command.mockClear();
    readComputers.mockClear();

    handlers().onSnapshot?.([], "0", false);
    await Promise.resolve();
    expect(readComputers).not.toHaveBeenCalled();
    expect(command).not.toHaveBeenCalledWith("notification_list");
  });
});
