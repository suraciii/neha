import { createRoot, createSignal, createStore } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  CatalogStatus,
  CatalogVendor,
  Commands,
  Computer,
  Invitation,
  RecordEvent,
  SubscriptionHandlers,
  User,
  VaultEntry,
  VaultList,
  VaultRequest,
} from "@/shared/api";
import { createChatRuntime, type VaultRefreshResult } from "../../chat/model/runtime";
import { emptyChatState } from "../../chat/model/store";
import { createSettings, type SettingsDeps, type SettingsSection } from "./settings";
import { type AdminComputer, type DirectoryMember, emptySettingsState } from "./store";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const member: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "member" };
const user: User = { id: "u2", display_name: "Grace", role: "member", authenticator: false };
const invitation: Invitation = {
  id: "i1",
  label: "Grace",
  created_at: "2026-11-01T09:00:00.000Z",
  expires_at: "2026-11-02T09:00:00.000Z",
};
const vaultEntry: VaultEntry = {
  entry: "e1",
  kind: "secret",
  name: "site-api-key",
  label: "Site API key",
  hint: "Sign in to the site.",
  bots: "all",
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
  workspace: "/workspace/work",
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
};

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
        hosted: false,
        your_spaces_url: null,
        welcome_bot: true,
        standing_work_paused: false,
      };
    case "session_list":
      return [];
    case "computer_capabilities":
      return {
        desktops: false,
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
    hosted?: boolean | null;
  } = {},
) {
  const [state, setState] = createStore({
    ...emptySettingsState(),
    hosted: options.hosted === undefined ? false : options.hosted,
  });
  const [chatState, setChatState] = createStore(emptyChatState());
  const [computerEvents, setComputerEvents] = createSignal(0);
  const command = vi.fn(async (name: string) => answer(name));
  const subscribe = vi.fn<Commands["subscribe"]>(async () => {});
  const commands = {
    command,
    subscribe,
    supportsStandingWork: () => true,
  } as unknown as Commands;
  const refreshVault =
    options.refreshVault ?? vi.fn(async (): Promise<VaultRefreshResult> => "ready");
  let viewer = options.viewer ?? account;
  const setComputers = vi.fn();
  const setProvidersModels = vi.fn();
  const route: { open: boolean; section: SettingsSection | null } = {
    open: false,
    section: null,
  };
  let settings!: ReturnType<typeof createSettings>;
  let runtime: ReturnType<typeof createChatRuntime> | undefined;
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
      });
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
      peopleEvents: () => 0,
      providerEvents: () => 0,
      computerEvents,
      loadMutes: vi.fn(async () => {}),
      readInFlightMode: vi.fn(async () => {}),
      writeInFlightMode: vi.fn(async () => {}),
      open: () => route.open,
      section: () => route.section,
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

function hostedMember(
  id: string,
  role: "owner" | "admin" | "member",
  overrides: Partial<DirectoryMember> = {},
): DirectoryMember {
  return {
    local_user_id: id,
    display_name: id === "u1" ? "Ada" : "Grace",
    email: `${id}@example.test`,
    username: null,
    role,
    is_owner: role === "owner",
    is_operator: false,
    has_authenticator: false,
    ...overrides,
  };
}

// The Hosted Settings directory answers over same-origin HTTP. A route with an
// undefined body is a 204 write; an unknown route is a 404.
function directoryFetch(routes: Record<string, unknown>) {
  return vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const key = `${init?.method ?? "GET"} ${path}`;
    if (!(key in routes)) {
      return {
        ok: false,
        status: 404,
        json: async () => ({ code: "not_found", message: "no route" }),
      };
    }
    const body = routes[key];
    if (body === undefined) return { ok: true, status: 204, json: async () => ({}) };
    return { ok: true, status: 200, json: async () => body };
  });
}

describe("Settings read state", () => {
  it("starts without assuming whether the Space is Hosted", () => {
    const state = emptySettingsState();
    expect(state.hosted).toBeNull();
    expect(state.yourSpacesUrl).toBeNull();
  });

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

  it("keeps known members on failure and retries the same read", async () => {
    const { settings, state, setState, command } = harness();
    setState((draft) => {
      draft.users = [user];
      draft.usersStatus = "ready";
    });
    command.mockRejectedValueOnce(new Error("offline"));

    await settings.refreshPeople();
    expect(state.usersStatus).toBe("error");
    expect(state.users).toEqual([user]);

    command.mockResolvedValueOnce([{ ...user, display_name: "Updated" }]);
    await settings.refreshPeople();
    expect(state.usersStatus).toBe("ready");
    expect(state.users[0]?.display_name).toBe("Updated");
  });

  it("refreshes Space policies with the People event path", async () => {
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        return { welcome_bot: false, standing_work_paused: true };
      }
      return answer(name);
    });

    await settings.refreshPeople();

    expect(state.welcomeBot).toBe(false);
    expect(state.standingWorkPaused).toBe(true);
    expect(state.spaceSettingsLoaded).toBe(true);
  });

  it("retries only the Users read without policy or invitation side effects", async () => {
    const { settings, state, setState, command } = harness();
    setState((draft) => {
      draft.users = [user];
      draft.usersStatus = "ready";
    });
    command.mockRejectedValueOnce(new Error("offline"));

    await settings.refreshUsers();
    expect(state.usersStatus).toBe("error");
    expect(state.users).toEqual([user]);
    expect(state.manageError).toBeNull();
    expect(command.mock.calls.map(([name]) => name)).toEqual(["user_list"]);

    command.mockClear();
    command.mockResolvedValueOnce([{ ...user, display_name: "Updated" }]);
    await settings.refreshUsers();
    expect(state.usersStatus).toBe("ready");
    expect(state.users[0]?.display_name).toBe("Updated");
    expect(command.mock.calls.map(([name]) => name)).toEqual(["user_list"]);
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
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "user_list") throw new Error("offline");
      return answer(name);
    });

    await settings.loadSettings();

    expect(state.usersStatus).toBe("error");
    expect(state.computersStatus).toBe("ready");
    expect(state.catalogLoadStatus).toBe("ready");
    expect(state.providersStatus).toBe("ready");
    expect(state.managing).toBe(false);
  });

  it("waits for the deployment before reading Users and Invitations", async () => {
    const { settings, state, command } = harness({ hosted: null });
    const pending = deferred<{
      hosted: boolean;
      your_spaces_url: string | null;
      welcome_bot: boolean;
      standing_work_paused: boolean;
    }>();
    command.mockImplementation(async (name: string) =>
      name === "space_settings" ? pending.promise : answer(name),
    );

    const opening = settings.loadSettings();
    // The deployment decides whether People come from the Record or the
    // Control Plane directory, so neither read starts before its answer.
    expect(command.mock.calls.map(([name]) => name)).not.toContain("user_list");
    expect(command.mock.calls.map(([name]) => name)).not.toContain("invitation_list");

    pending.resolve({
      hosted: false,
      your_spaces_url: null,
      welcome_bot: true,
      standing_work_paused: false,
    });
    await opening;
    expect(command.mock.calls.map(([name]) => name)).toContain("user_list");
    expect(command.mock.calls.map(([name]) => name)).toContain("invitation_list");
    expect(state.hosted).toBe(false);
  });

  it("keeps Members ready when General fails and retries Invitations without rereading Users", async () => {
    const { settings, state, command } = harness({ hosted: null });
    let failGeneral = true;
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        if (failGeneral) throw new Error("General unavailable");
        return {
          hosted: false,
          your_spaces_url: null,
          welcome_bot: true,
          standing_work_paused: false,
        };
      }
      return answer(name);
    });

    await settings.loadSettings();

    expect(state.usersStatus).toBe("ready");
    expect(state.policiesStatus).toBe("error");
    expect(command.mock.calls.map(([name]) => name)).not.toContain("invitation_list");
    const userReads = command.mock.calls.filter(([name]) => name === "user_list").length;

    failGeneral = false;
    expect(await settings.refreshGeneral()).toBe(true);

    expect(state.policiesStatus).toBe("ready");
    expect(command.mock.calls.filter(([name]) => name === "user_list")).toHaveLength(userReads);
    expect(command.mock.calls.filter(([name]) => name === "invitation_list")).toHaveLength(1);
  });

  it("does not reread Invitations on General Retry once Local is known", async () => {
    const { settings, command } = harness({ hosted: false });
    command.mockClear();

    expect(await settings.refreshGeneral()).toBe(true);

    expect(command.mock.calls.map(([name]) => name)).toEqual(["space_settings"]);
  });

  it("reads Hosted Members and Invitations from the directory and skips Sessions", async () => {
    const expires = 1_700_086_400_000_000;
    const fetch = directoryFetch({
      "GET /api/space/members": [
        hostedMember("u2", "member", { has_authenticator: false }),
        hostedMember("u1", "owner", { is_owner: true, is_operator: true }),
      ],
      "GET /api/space/invitations": [
        {
          id: "i9",
          created_at: 1_700_000_000_000_000,
          expires_at: expires,
          status: "pending",
          label: "Grace",
        },
        {
          id: "i8",
          created_at: 1_699_000_000_000_000,
          expires_at: 1_699_086_400_000_000,
          status: "revoked",
          label: "Linus",
        },
      ],
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        return {
          hosted: true,
          your_spaces_url: "https://neha.test",
          welcome_bot: true,
          standing_work_paused: false,
        };
      }
      if (name === "invitation_list" || name === "session_list") {
        throw new Error("a Hosted Space reads this outside the Record");
      }
      return answer(name);
    });

    await settings.loadSettings();
    await settings.refreshSessions();
    await settings.refreshPeople();

    expect(state.hosted).toBe(true);
    expect(state.yourSpacesUrl).toBe("https://neha.test");
    expect(state.directoryMembers.map((member) => member.local_user_id)).toEqual(["u2", "u1"]);
    expect(state.users.map((member) => member.id)).toEqual(["u2", "u1"]);
    expect(state.invitations).toHaveLength(1);
    expect(state.invitations[0]?.id).toBe("i9");
    expect(state.invitations[0]?.status).toBe("pending");
    expect(state.invitations[0]?.expires_at).toBe(new Date(expires / 1_000).toISOString());
    expect(state.invitationsStatus).toBe("ready");
    expect(state.sessions).toEqual([]);
    expect(state.sessionsStatus).toBe("idle");
    expect(command.mock.calls.map(([name]) => name)).not.toContain("invitation_list");
    expect(command.mock.calls.map(([name]) => name)).not.toContain("session_list");
    expect(fetch.mock.calls.map(([input]) => String(input))).toContain("/api/space/members");
    expect(fetch.mock.calls.map(([input]) => String(input))).toContain("/api/space/invitations");
  });

  it("removes and resets a Hosted Member through the directory and rereads the list", async () => {
    const impact = {
      owned_bots: 2,
      shared_bots: 0,
      affected_other_standing_work: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
    };
    const fetch = directoryFetch({
      "GET /api/space/members/u2/remove-impact": impact,
      "POST /api/space/members/u2/remove": undefined,
      "POST /api/space/members/u2/reset-authenticator": undefined,
      "GET /api/space/members": [hostedMember("u1", "owner", { is_owner: true })],
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state } = harness({ hosted: true });

    expect(await settings.memberRemoveImpact("u2")).toEqual(impact);
    expect(await settings.removeMember("u2")).toBe(true);
    expect(await settings.resetAuthenticator("u2")).toBe(true);

    expect(fetch.mock.calls.map(([input, init]) => `${init?.method} ${String(input)}`)).toEqual([
      "GET /api/space/members/u2/remove-impact",
      "POST /api/space/members/u2/remove",
      "GET /api/space/members",
      "POST /api/space/members/u2/reset-authenticator",
      "GET /api/space/members",
    ]);
    expect(state.directoryMembers.map((member) => member.local_user_id)).toEqual(["u1"]);
  });

  it("treats a committed cleanup_pending removal as done and keeps the row gone", async () => {
    const fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = new URL(String(input), "http://localhost").pathname;
      const method = init?.method ?? "GET";
      if (method === "POST" && path === "/api/space/members/u2/remove") {
        return {
          ok: false,
          status: 503,
          json: async () => ({ code: "cleanup_pending", message: "cleanup continues" }),
        };
      }
      if (method === "GET" && path === "/api/space/members") {
        return {
          ok: true,
          status: 200,
          json: async () => [hostedMember("u1", "owner", { is_owner: true })],
        };
      }
      return { ok: false, status: 404, json: async () => ({ code: "not_found" }) };
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state } = harness({ hosted: true });

    expect(await settings.removeMember("u2")).toBe(true);
    expect(state.managePending).toBe(true);
    expect(state.manageError).toBeNull();
    expect(state.directoryMembers.map((member) => member.local_user_id)).toEqual(["u1"]);
  });

  it("keeps a committed removal out of the list when the roster refresh fails", async () => {
    let members = [hostedMember("u1", "owner", { is_owner: true }), hostedMember("u2", "member")];
    let failReads = false;
    const fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = new URL(String(input), "http://localhost").pathname;
      const method = init?.method ?? "GET";
      if (method === "GET" && path === "/api/space/members") {
        if (failReads)
          return { ok: false, status: 500, json: async () => ({ code: "unavailable" }) };
        return { ok: true, status: 200, json: async () => members };
      }
      if (method === "POST" && path === "/api/space/members/u2/remove") {
        members = [hostedMember("u1", "owner", { is_owner: true })];
        failReads = true;
        return {
          ok: false,
          status: 503,
          json: async () => ({ code: "cleanup_pending", message: "cleanup continues" }),
        };
      }
      return { ok: false, status: 404, json: async () => ({ code: "not_found" }) };
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state } = harness({ hosted: true });

    await settings.refreshUsers();
    expect(state.users.map((user) => user.id)).toEqual(["u1", "u2"]);
    expect(await settings.removeMember("u2")).toBe(true);

    expect(state.users.map((user) => user.id)).toEqual(["u1"]);
    expect(state.directoryMembers.map((member) => member.local_user_id)).toEqual(["u1"]);
    expect(state.usersStatus).toBe("error");
    expect(state.managePending).toBe(true);
  });

  it("never admits a Hosted invitation with an unknown status", async () => {
    const fetch = vi.fn(async (input: RequestInfo | URL) => {
      const path = new URL(String(input), "http://localhost").pathname;
      if (path === "/api/space/invitations") {
        return {
          ok: true,
          status: 200,
          json: async () => [
            {
              id: "i9",
              created_at: 1_700_000_000_000_000,
              expires_at: 1_700_086_400_000_000,
              status: "unknown",
              label: "Grace",
            },
          ],
        };
      }
      return { ok: false, status: 404, json: async () => ({ code: "not_found" }) };
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state, command } = harness({ hosted: true });
    command.mockImplementation(async (name: string) => answer(name));

    await settings.refreshInvitations();
    expect(state.invitations).toEqual([]);
  });

  it("refuses a directory creation answer that is not pending", async () => {
    const fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = new URL(String(input), "http://localhost").pathname;
      if ((init?.method ?? "GET") === "POST" && path === "/api/space/invitations") {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            url: "https://neha.test/invite#secret",
            invitation: {
              id: "i9",
              created_at: 1_700_000_000_000_000,
              expires_at: 1_700_086_400_000_000,
            },
          }),
        };
      }
      if (path === "/api/space/invitations") {
        return { ok: true, status: 200, json: async () => [] };
      }
      return { ok: false, status: 404, json: async () => ({ code: "not_found" }) };
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state, command } = harness({ hosted: true });
    command.mockImplementation(async (name: string) => answer(name));

    expect(await settings.createInvitation("")).toBeNull();
    expect(state.invitations).toEqual([]);
  });

  it("reads directory Members when General Retry reveals a Hosted Space", async () => {
    const fetch = directoryFetch({
      "GET /api/space/members": [hostedMember("u1", "owner", { is_owner: true })],
      "GET /api/space/invitations": [],
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state, command } = harness({ hosted: null });
    let failGeneral = true;
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        if (failGeneral) throw new Error("General unavailable");
        return {
          hosted: true,
          your_spaces_url: "https://neha.test",
          welcome_bot: true,
          standing_work_paused: false,
        };
      }
      return answer(name);
    });

    await settings.loadSettings();
    failGeneral = false;
    expect(await settings.refreshGeneral()).toBe(true);

    expect(state.hosted).toBe(true);
    expect(fetch.mock.calls.map(([input]) => String(input))).toContain("/api/space/members");
    expect(state.directoryMembers.map((member) => member.local_user_id)).toEqual(["u1"]);
    expect(state.users.map((member) => member.id)).toEqual(["u1"]);
  });

  it("drops an invitation that a refresh reports as revoked", async () => {
    let revoked = false;
    const fetch = vi.fn(async (input: RequestInfo | URL) => {
      const path = new URL(String(input), "http://localhost").pathname;
      if (path === "/api/space/invitations") {
        const rows = revoked
          ? [
              {
                id: "i9",
                created_at: 1_700_000_000_000_000,
                expires_at: 1_700_086_400_000_000,
                status: "revoked",
                label: "Grace",
              },
            ]
          : [
              {
                id: "i9",
                created_at: 1_700_000_000_000_000,
                expires_at: 1_700_086_400_000_000,
                status: "pending",
                label: "Grace",
              },
            ];
        return { ok: true, status: 200, json: async () => rows };
      }
      return { ok: false, status: 404, json: async () => ({ code: "not_found" }) };
    });
    vi.stubGlobal("fetch", fetch);
    const { settings, state, command } = harness({ hosted: true });
    command.mockImplementation(async (name: string) => answer(name));

    await settings.refreshInvitations();
    expect(state.invitations.map((invitation) => invitation.id)).toEqual(["i9"]);
    revoked = true;
    await settings.refreshInvitations();
    expect(state.invitations).toEqual([]);
  });

  it("does not read Sessions before the deployment answer is known", async () => {
    const { settings, state, command } = harness({ hosted: null });
    command.mockClear();

    await settings.refreshSessions();

    expect(command).not.toHaveBeenCalled();
    expect(state.sessions).toEqual([]);
    expect(state.sessionsStatus).toBe("idle");
  });

  it("keeps General's last policies on failure and clears only its status on retry", async () => {
    const { settings, state, setState, command } = harness();
    expect(state.policiesStatus).toBe("idle");
    setState((draft) => {
      draft.welcomeBot = false;
      draft.standingWorkPaused = true;
      draft.spaceSettingsLoaded = true;
      draft.policiesStatus = "ready";
    });
    const pending = deferred<{ welcome_bot: boolean; standing_work_paused: boolean }>();
    command.mockReturnValueOnce(pending.promise);

    const read = settings.refreshSpacePolicies();
    await Promise.resolve();
    expect(state.policiesStatus).toBe("loading");
    pending.reject(new Error("offline"));
    expect(await read).toBe(false);
    expect(state.policiesStatus).toBe("error");
    expect(state.welcomeBot).toBe(false);
    expect(state.standingWorkPaused).toBe(true);
    expect(state.spaceSettingsLoaded).toBe(true);
    expect(state.manageError).toBeNull();

    command.mockResolvedValueOnce({ welcome_bot: true, standing_work_paused: false });
    expect(await settings.refreshSpacePolicies()).toBe(true);
    expect(state.policiesStatus).toBe("ready");
    expect(state.welcomeBot).toBe(true);
    expect(state.standingWorkPaused).toBe(false);
  });

  it("does not let a Computer capability failure fail General", async () => {
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "computer_capabilities") throw new Error("offline");
      return answer(name);
    });

    await settings.loadSettings();

    expect(state.policiesStatus).toBe("ready");
    expect(state.spaceSettingsLoaded).toBe(true);
    expect(state.manageError).toBeNull();
  });

  it("starts General and Vault reads without waiting for a slow catalog", async () => {
    const { settings, state, command } = harness({ sharedVault: true });
    const pendingCatalog = deferred<CatalogStatus>();
    command.mockImplementation(async (name: string) => {
      if (name === "catalog_status") return pendingCatalog.promise;
      return answer(name);
    });

    const opening = settings.loadSettings();
    await vi.waitFor(() => {
      expect(state.policiesStatus).toBe("ready");
      expect(state.vaultStatus).toBe("ready");
    });
    expect(state.spaceSettingsLoaded).toBe(true);
    expect(command.mock.calls.filter(([name]) => name === "vault_list")).toHaveLength(1);
    expect(state.catalogLoadStatus).toBe("loading");

    pendingCatalog.resolve(catalog);
    await opening;
    expect(state.catalogLoadStatus).toBe("ready");
    expect(state.managing).toBe(false);
  });

  it("drops an older Space policy answer after a newer retry lands", async () => {
    const { settings, state, command } = harness();
    const old = deferred<{ welcome_bot: boolean; standing_work_paused: boolean }>();
    const current = deferred<{ welcome_bot: boolean; standing_work_paused: boolean }>();
    command.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise);

    const first = settings.refreshSpacePolicies();
    const second = settings.refreshSpacePolicies();
    current.resolve({ welcome_bot: false, standing_work_paused: true });
    await second;
    old.resolve({ welcome_bot: true, standing_work_paused: false });
    await first;

    expect(state.policiesStatus).toBe("ready");
    expect(state.welcomeBot).toBe(false);
    expect(state.standingWorkPaused).toBe(true);
  });

  it("keeps the last invitations on failure and retries the Admin read", async () => {
    const { settings, state, setState, command } = harness();
    expect(state.invitationsStatus).toBe("idle");
    const pending = deferred<Invitation[]>();
    command.mockReturnValueOnce(pending.promise);

    const read = settings.refreshInvitations();
    await Promise.resolve();
    expect(state.invitationsStatus).toBe("loading");
    pending.resolve([invitation]);
    await read;
    expect(state.invitationsStatus).toBe("ready");
    expect(state.invitations).toEqual([invitation]);

    const known = { ...invitation, id: "known", label: "Known" };
    setState((draft) => {
      draft.invitations = [known];
    });
    command.mockRejectedValueOnce(new Error("offline"));
    await settings.refreshInvitations();
    expect(state.invitationsStatus).toBe("error");
    expect(state.invitations).toEqual([known]);
    expect(state.manageError).toBeNull();

    command.mockResolvedValueOnce([{ ...invitation, label: "Updated" }]);
    await settings.refreshInvitations();
    expect(state.invitationsStatus).toBe("ready");
    expect(state.invitations).toEqual([{ ...invitation, label: "Updated" }]);
  });

  it("never reads invitations for a Member and resets the section to idle", async () => {
    const { settings, state, setState, command } = harness({ viewer: member });
    setState((draft) => {
      draft.invitations = [invitation];
      draft.invitationsStatus = "error";
    });
    command.mockClear();

    await settings.refreshInvitations();
    expect(state.invitationsStatus).toBe("idle");
    expect(state.invitations).toEqual([]);
    expect(command).not.toHaveBeenCalled();

    await settings.refreshPeople();
    expect(command.mock.calls.map(([name]) => name)).not.toContain("invitation_list");
    expect(state.invitationsStatus).toBe("idle");
    expect(state.invitations).toEqual([]);
  });

  it("drops an older invitation answer after a newer retry lands", async () => {
    const { settings, state, command } = harness();
    const old = deferred<Invitation[]>();
    const current = deferred<Invitation[]>();
    command.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise);

    const first = settings.refreshInvitations();
    const second = settings.refreshInvitations();
    const fresh = { ...invitation, label: "Current" };
    current.resolve([fresh]);
    await second;
    old.resolve([{ ...invitation, label: "Stale" }]);
    await first;

    expect(state.invitationsStatus).toBe("ready");
    expect(state.invitations).toEqual([fresh]);
  });

  it.each(["create", "revoke"] as const)(
    "rereads invitations after a %s so an older list cannot restore stale rows",
    async (write) => {
      const { settings, state, setState, command } = harness();
      setState((draft) => {
        draft.invitations = [invitation];
      });
      const old = deferred<Invitation[]>();
      const fresh = deferred<Invitation[]>();
      command
        .mockReturnValueOnce(old.promise)
        .mockResolvedValueOnce(
          write === "create" ? { invitation, user: "u1", secret: "one-time-secret" } : undefined,
        )
        .mockReturnValueOnce(fresh.promise);

      const first = settings.refreshInvitations();
      const changed =
        write === "create"
          ? settings.createInvitation("")
          : settings.revokeInvitation(invitation.id);
      const answer = await changed;
      expect(answer).toEqual(
        write === "create" ? { invitation, user: "u1", secret: "one-time-secret" } : true,
      );
      expect(state.managing).toBe(false);
      expect(state.invitations).toEqual(write === "create" ? [invitation] : []);

      fresh.resolve(write === "create" ? [invitation] : []);
      old.resolve([{ ...invitation, id: "stale", label: "Stale" }]);
      await first;
      await vi.waitFor(() => expect(state.invitationsStatus).toBe("ready"));

      expect(state.invitationsStatus).toBe("ready");
      expect(state.invitations).toEqual(write === "create" ? [invitation] : []);
      expect(command.mock.calls.map(([name]) => name)).toEqual([
        "invitation_list",
        write === "create" ? "invitation_create" : "invitation_revoke",
        "invitation_list",
      ]);
    },
  );

  it("returns only the newest concurrent create and ignores an older late answer", async () => {
    const { settings, state, command } = harness();
    const firstWrite = deferred<{ invitation: Invitation; user: string; secret: string }>();
    const secondWrite = deferred<{ invitation: Invitation; user: string; secret: string }>();
    const firstList = deferred<Invitation[]>();
    const secondList = deferred<Invitation[]>();
    command
      .mockReturnValueOnce(firstWrite.promise)
      .mockReturnValueOnce(secondWrite.promise)
      .mockReturnValueOnce(firstList.promise)
      .mockReturnValueOnce(secondList.promise);
    const firstInvitation = { ...invitation, id: "first", label: "First" };
    const secondInvitation = { ...invitation, id: "second", label: "Second" };

    const first = settings.createInvitation("First");
    const second = settings.createInvitation("Second");
    secondWrite.resolve({ invitation: secondInvitation, user: "u1", secret: "second-secret" });
    expect(await second).toEqual({
      invitation: secondInvitation,
      user: "u1",
      secret: "second-secret",
    });
    expect(state.invitations).toEqual([secondInvitation]);

    firstWrite.resolve({ invitation: firstInvitation, user: "u1", secret: "first-secret" });
    expect(await first).toBeNull();
    expect(state.invitations).toEqual([secondInvitation]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();

    secondList.resolve([secondInvitation]);
    firstList.resolve([firstInvitation]);
    await vi.waitFor(() => expect(state.invitationsStatus).toBe("ready"));
    expect(state.invitations).toEqual([secondInvitation]);
  });

  it("does not publish an older create failure while the newest write is pending", async () => {
    const { settings, state, command } = harness();
    const firstWrite = deferred<{ invitation: Invitation; user: string; secret: string }>();
    const secondWrite = deferred<{ invitation: Invitation; user: string; secret: string }>();
    const firstList = deferred<Invitation[]>();
    const secondList = deferred<Invitation[]>();
    command
      .mockReturnValueOnce(firstWrite.promise)
      .mockReturnValueOnce(secondWrite.promise)
      .mockReturnValueOnce(firstList.promise)
      .mockReturnValueOnce(secondList.promise);

    const first = settings.createInvitation("First");
    const second = settings.createInvitation("Second");
    firstWrite.reject(new Error("offline"));
    expect(await first).toBeNull();
    expect(state.managing).toBe(true);
    expect(state.manageError).toBeNull();

    const current = { ...invitation, id: "current", label: "Current" };
    secondWrite.resolve({ invitation: current, user: "u1", secret: "current-secret" });
    expect(await second).toEqual({ invitation: current, user: "u1", secret: "current-secret" });
    expect(state.managing).toBe(false);
    expect(state.invitations).toEqual([current]);

    secondList.resolve([current]);
    firstList.resolve([]);
    await vi.waitFor(() => expect(state.invitationsStatus).toBe("ready"));
    expect(state.invitations).toEqual([current]);
  });

  it("does not apply an older revoke after a newer revoke landed", async () => {
    const { settings, state, setState, command } = harness();
    const secondInvitation = { ...invitation, id: "i2", label: "Second" };
    setState((draft) => {
      draft.invitations = [invitation, secondInvitation];
    });
    const firstWrite = deferred<void>();
    const secondWrite = deferred<void>();
    const firstList = deferred<Invitation[]>();
    const secondList = deferred<Invitation[]>();
    command
      .mockReturnValueOnce(firstWrite.promise)
      .mockReturnValueOnce(secondWrite.promise)
      .mockReturnValueOnce(firstList.promise)
      .mockReturnValueOnce(secondList.promise);

    const first = settings.revokeInvitation(invitation.id);
    const second = settings.revokeInvitation(secondInvitation.id);
    secondWrite.resolve();
    expect(await second).toBe(true);
    expect(state.invitations).toEqual([invitation]);

    firstWrite.resolve();
    expect(await first).toBe(false);
    expect(state.invitations).toEqual([invitation]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();

    secondList.resolve([invitation]);
    firstList.resolve([]);
    await vi.waitFor(() => expect(state.invitationsStatus).toBe("ready"));
    expect(state.invitations).toEqual([invitation]);
  });

  it.each([
    ["create", "success"],
    ["create", "failure"],
    ["revoke", "success"],
    ["revoke", "failure"],
  ] as const)("drops a %s %s after the Admin was demoted", async (write, outcome) => {
    const { settings, state, setState, setViewer, command } = harness();
    setState((draft) => {
      draft.invitations = [invitation];
    });
    const pending = deferred<unknown>();
    command.mockReturnValueOnce(pending.promise);

    const changed =
      write === "create" ? settings.createInvitation("") : settings.revokeInvitation(invitation.id);
    setViewer(member);
    if (outcome === "success") {
      pending.resolve(
        write === "create" ? { invitation, user: "u1", secret: "secret" } : undefined,
      );
    } else {
      pending.reject(new Error("offline"));
    }

    expect(await changed).toBe(write === "create" ? null : false);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
    expect(state.invitations).toEqual([]);
    expect(state.invitationsStatus).toBe("idle");
    expect(command.mock.calls.map(([name]) => name)).toEqual([
      write === "create" ? "invitation_create" : "invitation_revoke",
    ]);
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

  it("rereads the Vault through the same entrance after every entry write", async () => {
    const { settings, state, command } = harness({ sharedVault: true });

    expect(await settings.removeVaultEntry("e1")).toBe(true);
    expect(await settings.updateVaultEntry({ entry: "e1", label: "Updated" })).toBe(true);
    expect(await settings.replaceVaultValue("e1", "secret")).toBe(true);

    expect(command.mock.calls.filter(([name]) => name === "vault_list")).toHaveLength(3);
    expect(state.vaultStatus).toBe("ready");
    expect(state.manageError).toBeNull();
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

  it.each(["settings", "event"] as const)(
    "shares Vault arbitration when a %s read is superseded",
    async (first) => {
      const { settings, state, command, runtime } = harness({ sharedVault: true });
      const old = deferred<VaultList>();
      const current = deferred<VaultList>();
      command.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise);

      let stale: Promise<void> | null = null;
      let fresh: Promise<void> | null = null;
      if (first === "settings") {
        stale = settings.refreshVaultRead();
        runtime?.handleRecordEvent(vaultUpdated);
      } else {
        runtime?.handleRecordEvent(vaultUpdated);
        fresh = settings.refreshVaultRead();
      }
      current.resolve(vaultList("Current"));
      if (fresh) await fresh;
      else await vi.waitFor(() => expect(state.vaultStatus).toBe("ready"));

      if (first === "settings") old.resolve(vaultList("Stale"));
      else old.reject(new Error("offline"));
      if (stale) await stale;
      else {
        await old.promise.catch(() => undefined);
        await Promise.resolve();
        await Promise.resolve();
      }

      expect(state.vaultStatus).toBe("ready");
      expect(state.vault).toEqual(vaultList("Current").entries);
      expect(command).toHaveBeenCalledTimes(2);
    },
  );

  it.each(["calibration", "settings"] as const)(
    "arbitrates calibration and ordinary Vault reads when %s starts first",
    async (first) => {
      const { settings, state, command, runtime, subscribe, chatState, setChatState } = harness({
        sharedVault: true,
      });
      if (!runtime) throw new Error("the shared runtime is present");
      setChatState((draft) => {
        draft.requests[oldVaultRequest.request] = { ...oldVaultRequest };
      });
      const calibrationRead = deferred<VaultList>();
      const ordinaryRead = deferred<VaultList>();
      const reads =
        first === "calibration" ? [calibrationRead, ordinaryRead] : [ordinaryRead, calibrationRead];
      let index = 0;
      command.mockImplementation(async (name: string) => {
        if (name === "vault_list") {
          const read = reads[index++];
          if (!read) throw new Error("an unexpected Vault read");
          return read.promise;
        }
        return answer(name);
      });
      const startCalibration = async () => {
        let handlers: SubscriptionHandlers | undefined;
        subscribe.mockImplementationOnce(async (next) => {
          handlers = next;
        });
        await runtime.startFollowing();
        handlers?.onSnapshot?.([], "0", false);
      };

      let ordinary: Promise<void> | null = null;
      if (first === "calibration") {
        await startCalibration();
        await vi.waitFor(() => expect(index).toBe(1));
        ordinary = settings.refreshVaultRead();
      } else {
        ordinary = settings.refreshVaultRead();
        await vi.waitFor(() => expect(index).toBe(1));
        await startCalibration();
        await vi.waitFor(() => expect(index).toBe(2));
      }

      if (first === "calibration") {
        ordinaryRead.resolve(vaultList("Current", [newVaultRequest]));
        await ordinary;
        await vi.waitFor(() => expect(state.vaultStatus).toBe("ready"));
        calibrationRead.resolve(vaultList("Stale"));
        await vi.waitFor(() => {
          expect(chatState.requests[oldVaultRequest.request]).toBeUndefined();
          expect(chatState.requests[newVaultRequest.request]).toBeDefined();
        });
      } else {
        calibrationRead.resolve(vaultList("Current"));
        await vi.waitFor(() => {
          expect(state.vaultStatus).toBe("ready");
          expect(chatState.requests[oldVaultRequest.request]).toBeUndefined();
        });
        ordinaryRead.resolve(vaultList("Stale"));
        await ordinary;
      }

      expect(state.vaultStatus).toBe("ready");
      expect(state.vault).toEqual(vaultList("Current").entries);
      expect(chatState.requests[oldVaultRequest.request]).toBeUndefined();
      if (first === "calibration") {
        expect(chatState.requests[newVaultRequest.request]).toBeDefined();
      }
      expect(command.mock.calls.filter(([name]) => name === "vault_list")).toHaveLength(2);
    },
  );
});
