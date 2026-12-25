import { createRoot, createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import {
  type Account,
  ApiError,
  api,
  type CatalogStatus,
  type CatalogVendor,
  type Commands,
  type Computer,
  type RecordEvent,
  type SpaceInvitation,
  type SpaceMember,
  type SubscriptionHandlers,
  type User,
  type VaultEntry,
  type VaultList,
  type VaultRequest,
} from "@/shared/api";
import { createChatRuntime, type VaultRefreshResult } from "../../chat/model/runtime";
import { emptyChatState } from "../../chat/model/store";
import type { SettingsSection } from "./route";
import { createSettings, type SettingsDeps } from "./settings";
import { type AdminComputer, emptySettingsState } from "./store";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const member: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "member" };
const user: User = { id: "u2", display_name: "Grace", role: "member", authenticator: false };
const invitation: SpaceInvitation = {
  id: "i1",
  label: "Grace",
  created_at: 1_700_000_000_000_000,
  expires_at: 1_700_086_400_000_000,
  status: "pending",
  max_uses: 0,
  use_count: 0,
};
const vaultEntry: VaultEntry = {
  entry: "e1",
  kind: "secret",
  name: "site-api-key",
  label: "Site API key",
  hint: "Sign in to the site.",
  bots: "all",
  values: {},
  variables: [],
  readable: true,
  last_used: null,
  owner: "u1",
};
const oldVaultRequest: VaultRequest = {
  request: "old-request",
  run: "old-run",
  chat: "old-chat",
  bot: "b1",
  kind: "secret",
  name: "old-key",
  label: "Old key",
  purpose: "Old request",
  saved: false,
  declined: false,
};
const newVaultRequest: VaultRequest = {
  ...oldVaultRequest,
  request: "new-request",
  run: "new-run",
  chat: "new-chat",
  name: "new-key",
  label: "New key",
  purpose: "New request",
};
const computer: Computer = {
  id: "c1",
  owner: "u1",
  kind: "hosted",
  online: true,
  working_dir: "/workspace/work",
  name: "Work",
  sharing: "exclusive",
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
  sandboxed: true,
};
const catalog: CatalogStatus = {
  source: "https://catalog.example",
  builtin: false,
  etag: null,
  fetched_at: 1,
  checked_at: 2,
  age_seconds: 3,
  stale: false,
  provider_count: 1,
  model_count: 1,
  cache_path: "/cache/catalog.json",
};
const vendor: CatalogVendor = {
  id: "openai",
  name: "OpenAI",
  npm: "@ai-sdk/openai",
  protocol: "openai_responses",
  selectable: true,
  api: "https://api.openai.com/v1",
  env: [],
  doc: null,
  model_count: 1,
};
const inventory: AdminComputer = {
  id: "a1",
  owner: "u1",
  owner_name: "Ada",
  name: "Ada Box",
  space: false,
  online: true,
  screen: false,
  asleep: false,
  starting: false,
  bots: [],
};
const vaultUpdated: RecordEvent = {
  seq: "1",
  kind: "neha.vault.updated",
  version: 1,
  at: "2026-11-01T09:00:00.000Z",
  author: { kind: "user", id: "u1" },
  data: { entry: "e1", owner: "u1" },
} as unknown as RecordEvent;

function vaultList(label: string, requests: VaultRequest[] = []): VaultList {
  return { entries: [{ ...vaultEntry, label }], requests };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

function answer(name: string): unknown {
  switch (name) {
    case "catalog_list":
      return [vendor];
    case "catalog_status":
      return catalog;
    case "catalog_refresh":
      return { status: catalog, changed: false };
    case "computer_list":
      return [computer];
    case "computer_admin_inventory":
      return { computers: [] };
    case "user_list":
      return [user];
    case "invitation_list":
      return [];
    case "invitation_create":
    case "invitation_create_labeled":
      return { invitation, user: "u1", secret: "one-time-secret" };
    case "invitation_revoke":
      return undefined;
    case "vault_list":
      return { entries: [], requests: [] };
    case "vault_remove":
      return undefined;
    case "vault_update":
    case "vault_replace":
      return { entry: "e1", user: "u1" };
    case "provider_list":
    case "model_list":
    case "chat_list":
    case "group_list":
    case "approval_list":
      return [];
    case "notification_list":
      return { mutes: [] };
    case "presence_report":
      return undefined;
    case "space_settings":
      return {
        your_spaces_url: null,
        welcome_bot: true,
        automations_paused: false,
        default_thinking: "low",
      };
    case "session_list":
      return [];
    case "computer_capabilities":
      return {
        hosted_computers: false,
        limit: 0,
        used: 0,
        space_limit: 0,
        space_used: 0,
        always_on: false,
      };
    default:
      throw new Error(`unexpected command ${name}`);
  }
}

const disposers: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function harness(
  options: {
    readComputers?: () => Promise<Computer[] | null>;
    viewer?: Account;
    refreshVault?: () => Promise<VaultRefreshResult>;
    sharedVault?: boolean;
    open?: boolean;
    section?: SettingsSection | null;
  } = {},
) {
  const [state, setState] = createStore(emptySettingsState());
  const [chatState, setChatState] = createStore(emptyChatState());
  const [computerEvents, setComputerEvents] = createSignal(0);
  const spaceBootstrap = vi
    .spyOn(api, "spaceBootstrap")
    .mockRejectedValue(new ApiError(404, "not_found", "not found"));
  const deploymentConfig = vi
    .spyOn(api, "deploymentConfig")
    .mockRejectedValue(new ApiError(404, "not_found", "not found"));
  const spaceMembers = vi.spyOn(api, "spaceMembers").mockResolvedValue([
    {
      local_user_id: user.id,
      display_name: user.display_name,
      role: user.role,
      has_authenticator: user.authenticator,
    } as SpaceMember,
  ]);
  const spaceInvitations = vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
  const command = vi.fn(async (name: string) => answer(name));
  const subscribe = vi.fn<Commands["subscribe"]>(async () => {});
  const commands = {
    command,
    subscribe,
    supportsAutomations: () => true,
  } as unknown as Commands;
  const refreshVault =
    options.refreshVault ?? vi.fn(async (): Promise<VaultRefreshResult> => "ready");
  let viewer = options.viewer ?? account;
  const setComputers = vi.fn();
  const setProvidersModels = vi.fn();
  const route: { open: boolean; section: SettingsSection | null } = {
    open: options.open === true,
    section: options.section ?? null,
  };
  let settings!: ReturnType<typeof createSettings>;
  let runtime: ReturnType<typeof createChatRuntime> | undefined;
  let record: ReturnType<typeof createRecordFeed> | undefined;
  const dispose = createRoot((end) => {
    if (options.sharedVault) {
      runtime = createChatRuntime({
        account: () => viewer,
        adoptVaultEntries: (entries) =>
          setState((draft) => {
            draft.vault = entries;
          }),
        chatState,
        commands,
        errorText: () => null,
        isMobile: () => false,
        providers: () => [],
        readComputers: options.readComputers ?? (async () => []),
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
        settingsOpen: () => route.open,
        searchOpen: () => false,
        updateChat: vi.fn(),
        updateSettings: (patch) =>
          setState((draft) => {
            Object.assign(draft, patch);
          }),
        updateShell: vi.fn(),
        view: () => "chats",
        record: () => {
          if (!record) throw new Error("the record feed is created after the runtime");
          return record;
        },
      });
      record = createRecordFeed(runtime.recordHooks);
    }
    settings = createSettings({
      commands,
      state,
      setState,
      account: () => viewer,
      setAccount: vi.fn(),
      setComputers,
      readComputers: options.readComputers,
      setProvidersModels,
      refreshVault: runtime?.refreshVault ?? refreshVault,
      computerEvents,
      ruleEvents: () => 0,
      loadMutes: vi.fn(async () => {}),
      readInFlightMode: vi.fn(async () => {}),
      writeInFlightMode: vi.fn(async () => {}),
      readApprovalMode: vi.fn(async () => {}),
      writeApprovalMode: vi.fn(async () => {}),
      writeReviewModel: vi.fn(async () => {}),
      open: () => route.open,
      section: () => route.section,
      soloLocal: () => false,
    } satisfies SettingsDeps);
    return () => {
      runtime?.dispose();
      end();
    };
  });
  disposers.push(dispose);
  return {
    settings,
    state,
    setState,
    command,
    spaceBootstrap,
    deploymentConfig,
    spaceMembers,
    spaceInvitations,
    setComputers,
    setProvidersModels,
    setComputerEvents,
    route,
    refreshVault,
    runtime,
    subscribe,
    chatState,
    setChatState,
    setViewer: (next: Account) => {
      viewer = next;
    },
  };
}

describe("Settings read state", () => {
  it("keeps the Computer list on failure and clears the error on retry", async () => {
    const { settings, state, setState, command, setComputers } = harness();
    setState((draft) => {
      draft.computersStatus = "ready";
    });
    command.mockRejectedValueOnce(new Error("offline"));

    await settings.refreshComputers();
    expect(state.computersStatus).toBe("error");
    expect(setComputers).not.toHaveBeenCalled();

    await settings.refreshComputers();
    expect(state.computersStatus).toBe("ready");
    expect(setComputers).toHaveBeenCalledWith([computer]);
  });

  it("drops an older Computer answer after a newer retry lands", async () => {
    const { settings, state, command, setComputers } = harness();
    const old = deferred<Computer[]>();
    const current = deferred<Computer[]>();
    command.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise);

    const first = settings.refreshComputers();
    const second = settings.refreshComputers();
    current.resolve([{ ...computer, id: "new" }]);
    await second;
    old.resolve([{ ...computer, id: "old" }]);
    await first;

    expect(state.computersStatus).toBe("ready");
    expect(setComputers).toHaveBeenCalledOnce();
    expect(setComputers).toHaveBeenCalledWith([{ ...computer, id: "new" }]);
  });

  it("drops a Settings Computer answer made stale by a record event", async () => {
    const { settings, state, command, setComputers, setComputerEvents } = harness();
    const stale = deferred<Computer[]>();
    const fresh = deferred<Computer[]>();
    command.mockReturnValueOnce(stale.promise).mockReturnValueOnce(fresh.promise);

    const first = settings.refreshComputers();
    setComputerEvents(1);
    setComputers([{ ...computer, id: "runtime" }]);
    stale.resolve([{ ...computer, id: "stale" }]);
    await first;

    expect(setComputers).toHaveBeenCalledOnce();
    expect(setComputers).toHaveBeenLastCalledWith([{ ...computer, id: "runtime" }]);
    expect(command).toHaveBeenCalledTimes(2);

    fresh.resolve([{ ...computer, id: "fresh" }]);
    await vi.waitFor(() => expect(state.computersStatus).toBe("ready"));
    expect(setComputers).toHaveBeenLastCalledWith([{ ...computer, id: "fresh" }]);
  });

  it("rereads an open Personal Computers list when a Computer event arrives", async () => {
    const readComputers = vi.fn(async () => [computer]);
    const { state, route, setComputerEvents, command } = harness({
      readComputers,
      open: true,
      section: "computers",
    });
    const inventoryReads = () =>
      command.mock.calls.filter(([name]) => name === "computer_admin_inventory").length;
    await vi.waitFor(() => expect(state.computersStatus).toBe("ready"));
    await vi.waitFor(() => expect(state.adminComputersStatus).toBe("ready"));
    // Opening Settings reads the list once; the event effect's mount run adds
    // no duplicate read.
    expect(readComputers).toHaveBeenCalledTimes(1);
    expect(inventoryReads()).toBe(1);

    // A Computer created elsewhere, such as a machine that redeemed a pairing
    // token, refreshes the list the open section shows.
    setComputerEvents(1);
    await vi.waitFor(() => expect(readComputers).toHaveBeenCalledTimes(2));
    await vi.waitFor(() => expect(inventoryReads()).toBe(2));

    // An event on another section leaves the Personal Computers list alone.
    route.section = "models";
    setComputerEvents(2);
    flush();
    await Promise.resolve();
    await Promise.resolve();
    expect(readComputers).toHaveBeenCalledTimes(2);
    expect(inventoryReads()).toBe(2);
  });

  it("refreshes both lists on a direct Space Computers address event", async () => {
    const readComputers = vi.fn(async () => [computer]);
    const { state, setComputerEvents, command } = harness({
      readComputers,
      open: true,
      section: "space-computers",
    });
    const inventoryReads = () =>
      command.mock.calls.filter(([name]) => name === "computer_admin_inventory").length;
    await vi.waitFor(() => expect(state.adminComputersStatus).toBe("ready"));
    expect(readComputers).toHaveBeenCalledTimes(1);
    expect(inventoryReads()).toBe(1);

    setComputerEvents(1);
    await vi.waitFor(() => expect(inventoryReads()).toBe(2));
    await vi.waitFor(() => expect(readComputers).toHaveBeenCalledTimes(2));
  });

  it("reads again when the shared Computer reader was superseded", async () => {
    const readComputers = vi
      .fn<() => Promise<Computer[] | null>>()
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce([computer]);
    const { settings, state, setComputers } = harness({ readComputers });

    await settings.refreshComputers();
    await vi.waitFor(() => expect(state.computersStatus).toBe("ready"));
    expect(readComputers).toHaveBeenCalledTimes(2);
    expect(setComputers).not.toHaveBeenCalled();
  });

  it("publishes a shared Computer read failure without a second write", async () => {
    const readComputers = vi
      .fn<() => Promise<Computer[] | null>>()
      .mockRejectedValue(new Error("offline"));
    const { settings, state, setComputers } = harness({ readComputers });

    await settings.refreshComputers();
    expect(state.computersStatus).toBe("error");
    expect(setComputers).not.toHaveBeenCalled();
  });

  it("keeps the last catalog on failure and exposes a successful read retry", async () => {
    const { settings, state, setState, command } = harness();
    setState((draft) => {
      draft.catalog = catalog;
      draft.vendors = [vendor];
      draft.catalogLoadStatus = "ready";
    });
    command.mockRejectedValueOnce(new Error("offline"));

    expect(await settings.refreshCatalogRead()).toBe(false);
    expect(state.catalogLoadStatus).toBe("error");
    expect(state.catalog).toEqual(catalog);
    expect(state.vendors).toEqual([vendor]);

    expect(await settings.refreshCatalogRead()).toBe(true);
    expect(state.catalogLoadStatus).toBe("ready");
  });

  it("releases a failed write without publishing it on the next section", async () => {
    const { settings, state, command, route } = harness();
    flush();
    route.open = true;
    route.section = "models";
    const pending = deferred<never>();
    command.mockReturnValueOnce(pending.promise);
    const refresh = settings.refreshCatalog();
    flush();
    expect(state.managing).toBe(true);
    route.section = "account";
    pending.reject(new Error("catalog offline"));
    expect(await refresh).toBe(false);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("keeps a catalog write failure separate from its last read status", async () => {
    const { settings, state, setState, command } = harness();
    setState((draft) => {
      draft.catalog = catalog;
      draft.vendors = [vendor];
      draft.catalogLoadStatus = "ready";
    });
    const failure = new Error("refresh refused");
    command.mockRejectedValueOnce(failure);

    expect(await settings.refreshCatalog()).toBe(false);
    expect(state.catalogLoadStatus).toBe("ready");
    expect(state.catalog).toEqual(catalog);
    expect(state.manageError).toBe(failure);
    expect(state.managing).toBe(false);

    command.mockClear();
    expect(await settings.refreshCatalog()).toBe(true);
    expect(command.mock.calls.map(([name]) => name)).toEqual([
      "catalog_refresh",
      "catalog_list",
      "catalog_status",
    ]);
    expect(state.catalogLoadStatus).toBe("ready");
    expect(state.manageError).toBeNull();
  });

  it("keeps the Provider read error local and retries without clearing shell data", async () => {
    const { settings, state, command, setProvidersModels } = harness();
    command.mockRejectedValueOnce(new Error("offline"));

    await settings.refreshProviders();
    expect(state.providersStatus).toBe("error");
    expect(setProvidersModels).not.toHaveBeenCalled();

    await settings.refreshProviders();
    expect(state.providersStatus).toBe("ready");
    expect(setProvidersModels).toHaveBeenCalledWith([], []);
  });

  it("reads the default thinking level with the Provider list", async () => {
    const { settings, state } = harness();
    await settings.refreshProviders();
    await Promise.resolve();
    await Promise.resolve();
    expect(state.defaultThinking).toBe("low");
  });

  it("preserves inventory across failure and ignores an older successful answer", async () => {
    const { settings, state, setState, command, route } = harness();
    route.open = true;
    route.section = "space-computers";
    setState((draft) => {
      draft.adminComputers = [inventory];
      draft.adminComputersStatus = "ready";
    });
    command.mockRejectedValueOnce(new Error("offline"));
    await settings.refreshAdminComputers();
    expect(state.adminComputersStatus).toBe("error");
    expect(state.adminComputers).toEqual([inventory]);

    const old = deferred<{ computers: AdminComputer[] }>();
    const current = deferred<{ computers: AdminComputer[] }>();
    command.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise);
    const first = settings.refreshAdminComputers();
    const second = settings.refreshAdminComputers();
    current.resolve({ computers: [{ ...inventory, id: "new" }] });
    await second;
    old.resolve({ computers: [{ ...inventory, id: "old" }] });
    await first;

    expect(state.adminComputersStatus).toBe("ready");
    expect(state.adminComputers).toEqual([{ ...inventory, id: "new" }]);
  });

  it("lets one failed Settings list keep the other reads ready", async () => {
    const { settings, state, spaceMembers } = harness();
    spaceMembers.mockRejectedValueOnce(new Error("offline"));

    await settings.loadSettings();

    expect(state.usersStatus).toBe("error");
    expect(state.computersStatus).toBe("ready");
    expect(state.catalogLoadStatus).toBe("ready");
    expect(state.providersStatus).toBe("ready");
    expect(state.managing).toBe(false);
  });

  it("never reads invitations for a Member and resets the section to idle", async () => {
    const { settings, state, setState, command, spaceInvitations } = harness({ viewer: member });
    setState((draft) => {
      draft.invitations = [invitation];
      draft.invitationsStatus = "error";
    });
    command.mockClear();
    spaceInvitations.mockClear();

    await settings.refreshInvitations();
    expect(state.invitationsStatus).toBe("idle");
    expect(state.invitations).toEqual([]);
    expect(command).not.toHaveBeenCalled();
    expect(spaceInvitations).not.toHaveBeenCalled();

    await settings.refreshPeople();
    expect(command.mock.calls.map(([name]) => name)).not.toContain("invitation_list");
    expect(spaceInvitations).not.toHaveBeenCalled();
    expect(state.invitationsStatus).toBe("idle");
    expect(state.invitations).toEqual([]);
  });

  it("keeps the last Vault on failure and retries through the shared reader", async () => {
    const pending = deferred<void>();
    const { settings, state, setState, command } = harness({ sharedVault: true });
    command.mockImplementationOnce(async () => {
      await pending.promise;
      throw new Error("offline");
    });
    expect(state.vaultStatus).toBe("idle");
    setState((draft) => {
      draft.vault = [vaultEntry];
      draft.vaultStatus = "ready";
    });

    const read = settings.refreshVaultRead();
    await Promise.resolve();
    expect(state.vaultStatus).toBe("loading");
    pending.resolve();
    await read;
    expect(state.vaultStatus).toBe("error");
    expect(state.vault).toEqual([vaultEntry]);
    expect(state.manageError).toBeNull();

    await settings.refreshVaultRead();
    expect(state.vaultStatus).toBe("ready");

    command.mockClear();
    await settings.loadSettings();
    expect(command.mock.calls.filter(([name]) => name === "vault_list")).toHaveLength(1);
  });

  it("does not overwrite a newer Vault read's loading status", async () => {
    const pending = deferred<VaultRefreshResult>();
    let publish!: (status: "loading" | "ready" | "error") => void;
    const refreshVault = vi.fn(async (): Promise<VaultRefreshResult> => {
      publish("loading");
      const result = await pending.promise;
      // The runtime has settled this read, and a newer event read has started
      // before Settings' awaiting continuation runs.
      publish("loading");
      return result;
    });
    const { settings, state, setState } = harness({ refreshVault });
    publish = (status) =>
      setState((draft) => {
        draft.vaultStatus = status;
      });

    const read = settings.refreshVaultRead();
    await Promise.resolve();
    expect(state.vaultStatus).toBe("loading");
    pending.resolve("ready");
    await read;
    expect(state.vaultStatus).toBe("loading");
  });
});
