import { createRoot, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Approval,
  Chat,
  Commands,
  RecordEvent,
  SubscriptionHandlers,
  VaultList,
} from "@/shared/api";
import { createChatRuntime } from "./runtime";
import { emptyChatState } from "./store";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const chat = {
  id: "c1",
  bot: "b1",
  bot_usable: false,
  status: "idle",
  active_run: "r1",
} as Chat;
const approval = {
  approval: "a1",
  seq: "4",
  chat: "c1",
  run: "r1",
  bot: "b1",
} as Approval;

const disposers: (() => void)[] = [];

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function event(kind: RecordEvent["kind"], data: Record<string, unknown>, seq = "2"): RecordEvent {
  return {
    seq,
    kind,
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "bot", id: "b1" },
    data,
  } as unknown as RecordEvent;
}

describe("calibration across a sign-out", () => {
  it("does not restore the old account's approvals after the session ends", async () => {
    let handlers = {} as SubscriptionHandlers;
    let resolveVault!: (value: VaultList) => void;
    let vaultAsked!: () => void;
    const asked = new Promise<void>((resolve) => {
      vaultAsked = resolve;
    });
    const command = vi.fn(async (name: string) => {
      if (name === "notification_list") return { mutes: [] };
      if (name === "presence_report") return {};
      if (name === "chat_list") return [chat];
      if (name === "group_list") return [];
      if (name === "approval_list") return [approval];
      if (name === "vault_list") {
        vaultAsked();
        return new Promise<VaultList>((resolve) => {
          resolveVault = resolve;
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const commands = {
      command,
      subscribe: vi.fn(async (value: SubscriptionHandlers) => {
        handlers = value;
      }),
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

    await value.startFollowing();
    handlers.onSnapshot?.([], "1", false);
    await asked;

    // The User signs out while the Vault read still waits: session.ts resets the
    // runtime and then clears the stores.
    value.resetSession();
    setChatState(() => emptyChatState());
    resolveVault({ entries: [], requests: [] });

    await vi.waitFor(() => {
      expect(command).toHaveBeenCalledWith("vault_list", {});
    });
    // Yield past every microtask the deferred read's answer releases.
    await new Promise((resolve) => setImmediate(resolve));
    flush();
    expect(chatState.pending).toEqual({});
    expect(chatState.approvals).toEqual([]);
    expect(value.focus()).toBeNull();
    // The page still owns the event route after the reset.
    value.handleRecordEvent(event("neha.notification.muted", {}));
  });
});
