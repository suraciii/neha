import { createRoot, createSignal, createStore } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, CatalogStatus, CatalogVendor, Commands, Computer, User } from "@/shared/api";
import { createSettings, type SettingsDeps, type SettingsSection } from "./settings";
import { type AdminComputer, emptySettingsState } from "./store";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const user: User = { id: "u2", display_name: "Grace", role: "member", authenticator: false };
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

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((yes) => (resolve = yes));
  return { promise, resolve };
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
    case "provider_list":
    case "model_list":
      return [];
    case "space_settings":
      return { welcome_bot: true, standing_work_paused: false };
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

function harness(readComputers?: () => Promise<Computer[] | null>) {
  const [state, setState] = createStore(emptySettingsState());
  const [computerEvents, setComputerEvents] = createSignal(0);
  const command = vi.fn(async (name: string) => answer(name));
  const setComputers = vi.fn();
  const setProvidersModels = vi.fn();
  const route: { open: boolean; section: SettingsSection | null } = {
    open: false,
    section: null,
  };
  let settings!: ReturnType<typeof createSettings>;
  const dispose = createRoot((end) => {
    settings = createSettings({
      commands: { command } as unknown as Commands,
      state,
      setState,
      account: () => account,
      setAccount: vi.fn(),
      setComputers,
      readComputers,
      setProvidersModels,
      refreshVault: vi.fn(async () => {}),
      peopleEvents: () => 0,
      providerEvents: () => 0,
      computerEvents,
      loadMutes: vi.fn(async () => {}),
      readInFlightMode: vi.fn(async () => {}),
      writeInFlightMode: vi.fn(async () => {}),
      open: () => route.open,
      section: () => route.section,
    } satisfies SettingsDeps);
    return end;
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

  it("reads again when the shared Computer reader was superseded", async () => {
    const readComputers = vi
      .fn<() => Promise<Computer[] | null>>()
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce([computer]);
    const { settings, state, setComputers } = harness(readComputers);

    await settings.refreshComputers();
    await vi.waitFor(() => expect(state.computersStatus).toBe("ready"));
    expect(readComputers).toHaveBeenCalledTimes(2);
    expect(setComputers).not.toHaveBeenCalled();
  });

  it("publishes a shared Computer read failure without a second write", async () => {
    const readComputers = vi
      .fn<() => Promise<Computer[] | null>>()
      .mockRejectedValue(new Error("offline"));
    const { settings, state, setComputers } = harness(readComputers);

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
});
