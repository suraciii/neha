import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  DesktopUpdaterBridge,
  LauncherBridge,
  RemoteAccessConfig,
  RemoteAccessView,
  SpaceEntry,
} from "@/shared/desktop";
import { setLocale, t } from "@/shared/i18n";
import DesktopLauncher from "./DesktopLauncher";

const local: SpaceEntry = {
  key: "local",
  label: "This computer",
  host: "localhost",
  kind: "local",
  active: false,
  waiting: 0,
  online: true,
};

const acme: SpaceEntry = {
  key: "https://acme.example",
  label: "Acme",
  host: "acme.example",
  kind: "remote",
  active: false,
  waiting: 2,
  online: true,
};

// The bridges the shell hands a trusted page.
function bridges(spaces: SpaceEntry[] = [], platform = "linux") {
  const chooseLocal = vi.fn().mockResolvedValue({ ok: true });
  const connectRemote = vi.fn().mockResolvedValue({ ok: true });
  const waitRemoteLogin = vi.fn().mockResolvedValue({ status: "approved" });
  const cancelRemoteLogin = vi.fn().mockResolvedValue({ status: "cancelled" });
  const list = vi.fn().mockResolvedValue({ spaces, last: null });
  const open = vi.fn().mockResolvedValue(undefined);
  (window as Window).nehaDesktop = {
    chooseLocal,
    connectRemote,
    waitRemoteLogin,
    cancelRemoteLogin,
    platform,
  };
  (window as Window).nehaSpaces = {
    list,
    open,
    add: vi.fn().mockResolvedValue({ ok: true }),
    remove: vi.fn().mockResolvedValue({ ok: true }),
    rename: vi.fn().mockResolvedValue({ ok: true }),
    sync: vi.fn().mockResolvedValue({ ok: true, changed: false }),
    hostedRoot: vi.fn().mockResolvedValue("https://acme.example"),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    close: vi.fn(),
    onChanged: vi.fn(() => () => {}),
  };
  return { chooseLocal, connectRemote, waitRemoteLogin, cancelRemoteLogin, list, open };
}

// The same trusted page with the Remote Access bridge a newer shell adds.
function remoteBridges(
  view: Partial<RemoteAccessView> = {},
  spaces: SpaceEntry[] = [local],
  options: { broadcast?: boolean; showPhonePairing?: boolean } = {},
) {
  const shell = bridges(spaces);
  const current: RemoteAccessView = {
    enabled: false,
    mode: "relay",
    relayUrl: "",
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    localOrigin: "http://127.0.0.1:7337",
    running: true,
    hasRelayToken: false,
    relayStatus: null,
    relayOrigin: null,
    relayLatencyMs: null,
    ...view,
  };
  const remoteAccess = vi.fn().mockResolvedValue(current);
  const setRemoteAccess = vi.fn().mockImplementation(async (config: RemoteAccessConfig) => {
    const { relayToken, clearRelayToken, ...saved } = config;
    return {
      ok: true,
      view: {
        ...current,
        ...saved,
        hasRelayToken:
          clearRelayToken === true
            ? false
            : current.hasRelayToken || (typeof relayToken === "string" && relayToken.trim() !== ""),
      },
    };
  });
  const testRemoteAccess = vi.fn().mockResolvedValue({ ok: true, latencyMs: 42 });
  const showPhonePairing = vi.fn().mockResolvedValue({ ok: true });
  const listeners = new Set<(next: RemoteAccessView) => void>();
  const onRemoteAccessChanged = vi.fn((callback: (next: RemoteAccessView) => void) => {
    listeners.add(callback);
    return vi.fn(() => {
      listeners.delete(callback);
    });
  });
  const bridge = {
    chooseLocal: shell.chooseLocal,
    connectRemote: shell.connectRemote,
    platform: "linux",
    remoteAccess,
    setRemoteAccess,
    testRemoteAccess,
    ...(options.showPhonePairing === false ? {} : { showPhonePairing }),
  };
  (window as Window).nehaDesktop =
    options.broadcast === false ? bridge : { ...bridge, onRemoteAccessChanged };
  const push = (next: RemoteAccessView) => {
    for (const listener of listeners) listener(next);
  };
  const pushWithoutPayload = () => {
    for (const listener of listeners) (listener as (next?: RemoteAccessView) => void)();
  };
  return {
    ...shell,
    remoteAccess,
    setRemoteAccess,
    testRemoteAccess,
    showPhonePairing,
    onRemoteAccessChanged,
    listeners,
    push,
    pushWithoutPayload,
    current,
  };
}

// A trusted page whose shell exposes the device-local power switches.
function powerBridges() {
  const shell = bridges([local]);
  let state = {
    keepAwake: true,
    preventAutoLock: false,
    onAc: true,
    keepAwakeActive: false,
    preventAutoLockActive: false,
    batteryPaused: false,
  };
  const listeners = new Set<(next: typeof state) => void>();
  const desktopPower = vi.fn(async () => state);
  const setDesktopPower = vi.fn(async (patch: Partial<typeof state>) => {
    state = {
      ...state,
      ...patch,
      keepAwakeActive: patch.keepAwake ?? state.keepAwakeActive,
      preventAutoLockActive: patch.preventAutoLock ?? state.preventAutoLockActive,
    };
    for (const listener of listeners) listener(state);
    return { ok: true, view: state };
  });
  const onDesktopPowerChanged = vi.fn((callback: (next: typeof state) => void) => {
    listeners.add(callback);
    return vi.fn(() => {
      listeners.delete(callback);
    });
  });
  (window as Window).nehaDesktop = {
    ...((window as Window).nehaDesktop ?? {}),
    desktopPower,
    setDesktopPower,
    onDesktopPowerChanged,
  } as LauncherBridge;
  return {
    ...shell,
    desktopPower,
    setDesktopPower,
    onDesktopPowerChanged,
    push(next: Partial<typeof state>) {
      state = { ...state, ...next };
      for (const listener of listeners) listener(state);
    },
  };
}

function field(view: ReturnType<typeof render>): HTMLInputElement {
  const found = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
  if (!found) throw new Error("no Space address field in the launcher");
  return found;
}

function remoteField(view: ReturnType<typeof render>, name: string): HTMLInputElement {
  const found = view.container.querySelector<HTMLInputElement>(`input[name="${name}"]`);
  if (!found) throw new Error(`no ${name} field in the launcher`);
  return found;
}

function button(view: ReturnType<typeof render>, text: string): HTMLButtonElement {
  const found = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) =>
      known.textContent?.trim() === text || known.getAttribute("aria-label")?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the launcher`);
  return found;
}

async function openRemoteAccessView(view: ReturnType<typeof render>) {
  await waitFor(() => expect(view.container.querySelector(".desktop__nav-row")).toBeTruthy());
  const nav = view.container.querySelector<HTMLButtonElement>(".desktop__nav-row");
  if (!nav) throw new Error("no Remote Access summary row");
  flush(() => fireEvent.click(nav));
  await waitFor(() => expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy());
}

const DIRECT_RELAY_TITLE = "Relay for access away from home (Optional)";

// The one fold under Direct access: the optional relay a self-hosted Space
// dials from other networks. Every other Remote Access field stays in the
// open form.
function directRelayFold(view: ReturnType<typeof render>): HTMLDetailsElement {
  const folds = Array.from(
    view.container.querySelectorAll<HTMLDetailsElement>(
      ".desktop__remote-access details.desktop__remote-direct",
    ),
  );
  if (folds.length !== 1) {
    throw new Error(`expected one direct-relay fold under Remote Access, saw ${folds.length}`);
  }
  const fold = folds[0];
  if (!fold) throw new Error("no direct relay fold in the launcher");
  return fold;
}

afterEach(() => {
  cleanup();
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  delete (window as { nehaSpaces?: unknown }).nehaSpaces;
  delete window.nehaUpdater;
  Reflect.deleteProperty(navigator, "clipboard");
  history.replaceState({}, "", "/");
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("DesktopLauncher", () => {
  it("uses the shared page header with the Brand and the language switch", () => {
    bridges();
    const view = render(() => <DesktopLauncher />);
    const head = view.container.querySelector("header.page__head.launcher__head");
    expect(head).toBeTruthy();
    expect(head?.querySelector(".brand")).toBeTruthy();
    expect(head?.querySelector(".locale-switch")).toBeTruthy();
  });

  it("lists the remembered Spaces and opens the one the User chooses", async () => {
    const shell = bridges([local, acme]);
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelectorAll(".spacelist__open")).toHaveLength(2),
    );

    const rows = Array.from(view.container.querySelectorAll<HTMLButtonElement>(".spacelist__open"));
    expect(rows.map((row) => row.querySelector(".spacelist__name")?.textContent)).toEqual([
      "This computer",
      "Acme",
    ]);
    expect(rows[1]?.querySelector(".spacelist__waiting")?.textContent).toBe("2 waiting");

    const acmeRow = rows[1];
    if (!acmeRow) throw new Error("no Acme row");
    flush(() => fireEvent.click(acmeRow));
    expect(shell.open).toHaveBeenCalledWith("https://acme.example");
  });

  it("marks the Spaces this computer serves in the list", async () => {
    const studio: SpaceEntry = {
      ...acme,
      key: "https://studio.example",
      label: "Studio",
      host: "studio.example",
      thisComputer: true,
      computerOnline: false,
    };
    bridges([
      { ...local, thisComputer: true, computerOnline: true },
      { ...acme, thisComputer: true, computerOnline: true },
      studio,
    ]);
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelectorAll(".spacelist__open")).toHaveLength(3),
    );

    const rows = Array.from(view.container.querySelectorAll<HTMLButtonElement>(".spacelist__open"));
    // The Local Space is already named "This computer", so its marker is the
    // quiet dot; the remote Spaces say the relationship in words.
    expect(rows[0]?.querySelector(".spacelist__computer-label")).toBeNull();
    expect(rows[0]?.querySelector(".spacelist__computer .sr-only")?.textContent).toBe(
      t("settings.computers.thisComputer"),
    );
    expect(rows[1]?.querySelector(".spacelist__computer-label")?.textContent).toBe(
      t("settings.computers.thisComputer"),
    );
    expect(rows[2]?.querySelector(".spacelist__computer-label")?.textContent).toBe(
      `${t("settings.computers.thisComputer")} · ${t("spaces.offline")}`,
    );
  });

  it("starts a Local Space from the welcome screen with Local Computer enabled", async () => {
    const shell = remoteBridges({}, []);
    const view = render(() => <DesktopLauncher />);
    const start = await view.findByRole("button", { name: t("desktop.local.start") });

    expect(view.getByRole("heading", { level: 1, name: t("desktop.welcome.title") })).toBeTruthy();
    expect(view.container.querySelector("form")).toBeNull();
    expect(view.queryByText(t("desktop.remoteAccess.title"))).toBeNull();

    flush(() => fireEvent.click(start));
    expect(shell.chooseLocal).toHaveBeenCalled();
  });

  it("offers Start on this computer when only Hosted Spaces are saved, and hides it once Local exists", async () => {
    const hostedOnly = bridges([acme]);
    const viewWithoutLocal = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(viewWithoutLocal.container.querySelectorAll(".spacelist__open")).toHaveLength(1),
    );
    const localBtn = viewWithoutLocal.getByRole("button", { name: t("desktop.local.start") });
    expect(viewWithoutLocal.container.querySelector(".desktop__nav-row")).toBeNull();
    flush(() => fireEvent.click(localBtn));
    await waitFor(() => expect(hostedOnly.chooseLocal).toHaveBeenCalled());
    cleanup();

    remoteBridges({}, [local]);
    const viewWithLocal = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(viewWithLocal.container.querySelectorAll(".spacelist__open")).toHaveLength(1),
    );
    expect(viewWithLocal.queryByRole("button", { name: t("desktop.local.start") })).toBeNull();
    // Returning users with a Local Space get one quiet summary row for Remote Access.
    await waitFor(() =>
      expect(viewWithLocal.container.querySelector(".desktop__nav-row")?.textContent).toContain(
        "Remote access",
      ),
    );
    expect(viewWithLocal.container.querySelector(".desktop__nav-status")?.textContent).toBe(
      "Direct",
    );
  });

  it("lets the User correct an invalid address and retry a refused connection", async () => {
    const shell = bridges();
    const refusal = "This Space is offline.";
    shell.connectRemote.mockResolvedValueOnce({
      ok: false,
      code: "spaces.add.browser_failed",
      message: refusal,
    });
    const view = render(() => <DesktopLauncher />);
    const remote = await view.findByRole("button", { name: t("desktop.remote.title") });
    flush(() => fireEvent.click(remote));
    await waitFor(() => expect(document.activeElement).toBe(field(view)));
    const input = field(view);
    const connect = () => button(view, t("spaces.add.connect"));
    expect(input.form).not.toBeNull();
    expect(connect().disabled).toBe(true);
    flush(() => fireEvent.input(input, { target: { value: "   " } }));
    expect(connect().disabled).toBe(true);

    flush(() => fireEvent.input(input, { target: { value: "space.example" } }));
    flush(() => fireEvent.click(connect()));
    expect(view.getByRole("alert").textContent).toBe(t("spaces.add.invalid"));
    expect(shell.connectRemote).not.toHaveBeenCalled();

    flush(() => fireEvent.input(input, { target: { value: "https://space.example" } }));
    expect(view.queryByRole("alert")).toBeNull();
    flush(() => fireEvent.click(connect()));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(t("spaces.add.browserFailed")),
    );
    expect(view.getByRole("alert").textContent).not.toContain(refusal);
    // An older shell without a code gets the localized fallback, never its
    // raw English sentence.
    shell.connectRemote.mockResolvedValueOnce({ ok: false, message: refusal });
    flush(() => fireEvent.click(connect()));
    await waitFor(() => expect(view.getByRole("alert").textContent).toBe(t("spaces.add.failed")));
    expect(view.getByRole("alert").textContent).not.toContain(refusal);
    expect(field(view).value).toBe("https://space.example");

    shell.list.mockResolvedValueOnce({ spaces: [acme], last: acme.key });
    flush(() => fireEvent.input(field(view), { target: { value: ` ${acme.key} ` } }));
    expect(view.queryByRole("alert")).toBeNull();
    flush(() => fireEvent.click(connect()));
    expect(shell.connectRemote).toHaveBeenLastCalledWith(acme.key);
    await view.findByText(acme.label);
  });

  it("connects a direct Space from a connect code or a link carrying #p2p= without a browser wait", async () => {
    const shell = bridges();
    const code = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
    const link = `https://space.example.com/#p2p=${encodeURIComponent(code)}`;
    shell.connectRemote.mockResolvedValue({ ok: true });
    const view = render(() => <DesktopLauncher />);
    const remote = await view.findByRole("button", { name: t("desktop.remote.title") });
    flush(() => fireEvent.click(remote));
    const input = field(view);
    const connect = () => button(view, t("spaces.add.connect"));

    flush(() => fireEvent.input(input, { target: { value: ` ${code} ` } }));
    flush(() => fireEvent.click(connect()));
    await waitFor(() => expect(shell.connectRemote).toHaveBeenCalledWith(code));
    expect(shell.waitRemoteLogin).not.toHaveBeenCalled();

    const again = await view.findByRole("button", { name: t("desktop.remote.title") });
    await waitFor(() => expect((again as HTMLButtonElement).disabled).toBe(false));
    flush(() => fireEvent.click(again));
    await waitFor(() => expect(field(view)).toBeTruthy());
    const inputAgain = field(view);
    flush(() => fireEvent.input(inputAgain, { target: { value: link } }));
    flush(() => fireEvent.click(connect()));
    await waitFor(() => expect(shell.connectRemote).toHaveBeenLastCalledWith(link));
    expect(shell.waitRemoteLogin).not.toHaveBeenCalled();
  });

  it("waits in place while the browser finishes a remote sign-in", async () => {
    const shell = bridges();
    let finish!: (outcome: { status: string }) => void;
    shell.connectRemote.mockResolvedValueOnce({
      ok: false,
      waiting: true,
      host: "acme.example",
    });
    shell.waitRemoteLogin.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    const view = render(() => <DesktopLauncher />);
    const remote = await view.findByRole("button", { name: t("desktop.remote.title") });
    flush(() => fireEvent.click(remote));
    flush(() => fireEvent.input(field(view), { target: { value: "https://acme.example" } }));
    flush(() => fireEvent.click(button(view, t("spaces.add.connect"))));

    await view.findByText(t("spaces.add.waiting"));
    expect(view.getByText("acme.example")).toBeTruthy();
    // The address stays on screen, read-only, while the browser waits.
    expect(view.container.querySelector("form")).not.toBeNull();
    expect(field(view).readOnly).toBe(true);

    flush(() => finish({ status: "denied" }));
    await waitFor(() => expect(view.getByRole("alert").textContent).toBe(t("spaces.add.denied")));
    expect(view.queryByText(t("spaces.add.waiting"))).toBeNull();
    expect(field(view).readOnly).toBe(false);
  });

  it("stops waiting for a browser sign-in on Escape", async () => {
    const shell = bridges();
    shell.connectRemote.mockResolvedValueOnce({
      ok: false,
      waiting: true,
      host: "acme.example",
    });
    shell.waitRemoteLogin.mockImplementation(() => new Promise(() => {}));
    const view = render(() => <DesktopLauncher />);
    const remote = await view.findByRole("button", { name: t("desktop.remote.title") });
    flush(() => fireEvent.click(remote));
    flush(() => fireEvent.input(field(view), { target: { value: "https://acme.example" } }));
    flush(() => fireEvent.click(button(view, t("spaces.add.connect"))));
    await view.findByText(t("spaces.add.waiting"));

    flush(() => fireEvent.keyDown(document.body, { key: "Escape" }));
    await waitFor(() => expect(shell.cancelRemoteLogin).toHaveBeenCalled());
    expect(view.queryByText(t("spaces.add.waiting"))).toBeNull();
  });

  it("explains a failed browser sign-in without calling it a refusal", async () => {
    const shell = bridges();
    shell.connectRemote.mockResolvedValueOnce({
      ok: false,
      waiting: true,
      host: "acme.example",
    });
    let finish!: (outcome: { status: string }) => void;
    shell.waitRemoteLogin.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    const view = render(() => <DesktopLauncher />);
    const remote = await view.findByRole("button", { name: t("desktop.remote.title") });
    flush(() => fireEvent.click(remote));
    flush(() => fireEvent.input(field(view), { target: { value: "https://acme.example" } }));
    flush(() => fireEvent.click(button(view, t("spaces.add.connect"))));
    await view.findByText(t("spaces.add.waiting"));
    flush(() => finish({ status: "failed" }));
    await waitFor(() => expect(view.getByRole("alert").textContent).toBe(t("spaces.add.failed")));
  });

  it.each(["Back", "Escape"])("discards the address and returns focus on %s", async (action) => {
    bridges();
    const view = render(() => <DesktopLauncher />);
    const remote = await view.findByRole("button", { name: t("desktop.remote.title") });
    flush(() => fireEvent.click(remote));
    flush(() => fireEvent.input(field(view), { target: { value: "space.example" } }));
    flush(() => fireEvent.click(button(view, t("spaces.add.connect"))));
    expect(view.getByRole("alert")).toBeTruthy();

    if (action === "Escape") {
      field(view).blur();
      flush(() => fireEvent.keyDown(document.body, { key: "Escape" }));
    } else {
      flush(() => fireEvent.click(view.getByRole("button", { name: t("common.back") })));
    }
    const restored = await view.findByRole("button", { name: t("desktop.remote.title") });
    await waitFor(() => expect(document.activeElement).toBe(restored));
    expect(view.container.querySelector("form")).toBeNull();
    flush(() => fireEvent.click(restored));
    expect(field(view).value).toBe("");
    expect(view.queryByRole("alert")).toBeNull();
  });

  it("opens the address form directly when only the Spaces bridge is available", async () => {
    bridges();
    delete window.nehaDesktop;
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(field(view)).toBeTruthy());
    expect(view.queryByRole("button", { name: t("desktop.local.start") })).toBeNull();
    flush(() => fireEvent.input(field(view), { target: { value: acme.key } }));
    flush(() => fireEvent.click(button(view, t("spaces.add.connect"))));
    expect(window.nehaSpaces?.add).toHaveBeenCalledWith(acme.key);
  });

  it("expands and cancels inline Add a Space when Spaces are already saved", async () => {
    bridges([local]);
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(button(view, t("spaces.add.button"))).toBeTruthy());

    flush(() => fireEvent.click(button(view, t("spaces.add.button"))));
    expect(field(view)).toBeTruthy();
    expect(button(view, "Cancel")).toBeTruthy();

    flush(() => fireEvent.click(button(view, "Cancel")));
    expect(view.container.querySelector('input[name="space_url"]')).toBeNull();
  });

  it("reports a refused local start as an error banner", async () => {
    const shell = bridges();
    shell.chooseLocal.mockResolvedValue({ ok: false });
    const view = render(() => <DesktopLauncher />);
    const choice = await view.findByRole("button", { name: t("desktop.local.start") });
    flush(() => fireEvent.click(choice));
    expect((await view.findByRole("alert")).textContent).toBe(t("desktop.error.local"));
  });

  it("sends a browser window to the desktop app", () => {
    const view = render(() => <DesktopLauncher />);
    expect(view.container.querySelector(".banner")?.textContent).toBe(
      "Open Neha from the desktop app to choose a Space.",
    );
  });

  it("offers desktop updates only after a Space is saved", async () => {
    bridges();
    const updater: DesktopUpdaterBridge = {
      state: async () => ({
        status: "idle",
        currentVersion: "0.2.0",
        availableVersion: null,
        progress: 0,
        dismissedVersion: null,
        receiveBeta: false,
        autoInstall: false,
        autoInstallFailedVersion: null,
        autoInstallBlockedReason: null,
        manual: false,
        error: null,
        releaseUrl: "https://github.com/suraciii/neha/releases",
        supported: true,
        reason: null,
        track: "release",
        nightlyRun: null,
      }),
      check: async () => ({ ok: true }),
      download: async () => ({ ok: true }),
      setReceiveBeta: async () => ({ ok: true }),
      setAutoInstall: async () => ({ ok: true }),
      install: async () => ({ ok: true }),
      dismiss: async () => ({ ok: true }),
      openReleaseNotes: async () => ({ ok: true }),
      onChanged: () => () => {},
    };
    window.nehaUpdater = updater;
    const welcome = render(() => <DesktopLauncher />);
    await welcome.findByRole("heading", { name: t("desktop.welcome.title") });
    expect(welcome.container.querySelector("footer")).toBeNull();
    cleanup();

    bridges([local]);
    const view = render(() => <DesktopLauncher />);
    await view.findByRole("button", { name: t("desktop.update.check") });
    expect(view.container.textContent).toContain("Neha v0.2.0");
  });

  it("hides Remote Access on a shell without the trusted bridge methods", async () => {
    bridges([local]);
    const older = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(older.container.querySelectorAll(".spacelist__open")).toHaveLength(1),
    );
    expect(older.container.querySelector(".desktop__nav-row")).toBeNull();
    expect(older.container.querySelector(".desktop__remote-access")).toBeNull();
    cleanup();

    const browser = render(() => <DesktopLauncher />);
    expect(browser.container.querySelector(".desktop__remote-access")).toBeNull();
  });

  it("keeps Remote Access fields folded while off and reveals them when toggled on", async () => {
    const shell = remoteBridges({ enabled: false });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const toggle = view.getByRole("checkbox", { name: "Enable Remote Access" }) as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    // While disabled and never saved on, no address input or Save CTA clutters the view.
    expect(view.container.querySelector('input[name="remote_access_relay_url"]')).toBeNull();
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
    expect(view.container.querySelector('button[type="submit"]')).toBeNull();
    expect(view.container.textContent).not.toContain("docs/remote-access.md");

    // Turning the checkbox on opens the default relay form: no prefilled relay
    // address, a password token field, keep-awake, and Save.
    flush(() => fireEvent.click(toggle));
    const relayUrl = remoteField(view, "remote_access_relay_url");
    expect(relayUrl.value).toBe("");
    expect(relayUrl.placeholder).toBe("relay.example.com");
    expect(view.container.textContent).toContain(
      "Use a Neha Relay address and invite token you run yourself or receive from an administrator. No official relay is built in yet.",
    );
    expect(view.container.textContent).toContain(
      "A relay or TLS proxy can see decrypted traffic and sign-in sessions. Use a relay or proxy you run or trust.",
    );
    const token = remoteField(view, "remote_access_relay_token");
    expect(token.type).toBe("password");
    expect(token.value).toBe("");
    expect(button(view, "Save Remote Access")).toBeTruthy();

    // The explicit connection-method switch starts on the relay service, and
    // the relay form stays free of proxy fields, test connection, and commands.
    const relayMode = button(view, "Relay service");
    const proxyMode = button(view, "Own HTTPS proxy");
    expect(relayMode.getAttribute("aria-pressed")).toBe("true");
    expect(proxyMode.getAttribute("aria-pressed")).toBe("false");
    expect(view.getByRole("group", { name: "Connection method" })).toBeTruthy();
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
    expect(view.container.querySelector('input[name="remote_access_port"]')).toBeNull();
    expect(view.container.querySelector('input[name="remote_access_proxies"]')).toBeNull();
    expect(view.queryByRole("button", { name: "Test connection" })).toBeNull();
    expect(view.container.querySelector(".command-snippet")).toBeNull();
    // Direct access keeps its own optional relay fold, closed; no retired
    // tunnel path is folded under the relay form.
    expect(directRelayFold(view).querySelector("summary")?.textContent).toContain(
      DIRECT_RELAY_TITLE,
    );
    expect(directRelayFold(view).open).toBe(false);
    expect(view.queryByRole("button", { name: "Neha Relay" })).toBeNull();

    // Choosing the own-proxy segment shows its fields, Tailscale Serve
    // guidance, the trust note, and no retired tunnel copy. The choice is a
    // draft: nothing is written to the shell until Save.
    flush(() => fireEvent.input(relayUrl, { target: { value: "relay.example.com" } }));
    flush(() => fireEvent.click(proxyMode));
    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("true");
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();
    expect(view.container.querySelector('input[name="remote_access_relay_url"]')).toBeNull();
    expect(remoteField(view, "remote_access_origin").value).toBe("");
    expect(remoteField(view, "remote_access_port").value).toBe("7337");
    expect(remoteField(view, "remote_access_proxies").value).toBe("127.0.0.1,::1");
    expect(button(view, "Test connection")).toBeTruthy();
    const commands = Array.from(
      view.container.querySelectorAll<HTMLElement>(".command-snippet__code"),
    ).map((node) => node.textContent ?? "");
    expect(commands).toEqual([
      "http://127.0.0.1:7337",
      "tailscale serve --bg --https=443 http://127.0.0.1:7337",
    ]);
    const text = view.container.textContent ?? "";
    expect(text).not.toContain("Cloudflare");
    expect(text).not.toContain("SSH");
    expect(text).not.toContain("cloudflared");
    expect(text).not.toContain("docs/remote-access.md");
    expect(text).toContain(
      "A relay or TLS proxy can see decrypted traffic and sign-in sessions. Use a relay or proxy you run or trust.",
    );

    // Choosing the relay segment returns to the relay form, with its draft
    // intact; neither choice changed what the shell holds.
    flush(() => fireEvent.click(button(view, "Relay service")));
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
    expect(button(view, "Relay service").getAttribute("aria-pressed")).toBe("true");
    expect(remoteField(view, "remote_access_relay_url").value).toBe("relay.example.com");
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();
  });

  it("keeps Direct access on by default and saves turning it off while Remote Access stays off", async () => {
    const shell = remoteBridges({ enabled: false }, [local]);
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const direct = view.getByRole("checkbox", { name: "Direct access" }) as HTMLInputElement;
    expect(direct.checked).toBe(true);
    // Direct is a saved default: opening the view alone has no Save action.
    expect(view.container.querySelector('button[type="submit"]')).toBeNull();
    expect(view.container.querySelector('input[name="remote_access_relay_url"]')).toBeNull();

    flush(() => fireEvent.click(direct));
    const save = button(view, "Save Remote Access");
    flush(() => fireEvent.click(save));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({ direct: false, enabled: false, mode: "relay" }),
      ),
    );
  });

  it("offers Connect a device under Direct access while Remote Access stays off", async () => {
    const shell = remoteBridges({ enabled: false, running: true }, [local]);
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    // Pure direct access needs no web address, so pairing is the primary
    // action as soon as the Space runs with it; no relay state is involved.
    const connect = button(view, "Connect a device");
    expect(connect.classList.contains("btn--primary")).toBe(true);
    expect(connect.type).toBe("button");
    expect(view.queryByRole("button", { name: "Show phone pairing QR" })).toBeNull();
    // The form itself stays clean: pairing saves nothing.
    expect(view.container.querySelector('button[type="submit"]')).toBeNull();

    flush(() => fireEvent.click(connect));
    await waitFor(() => expect(shell.showPhonePairing).toHaveBeenCalledOnce());
    cleanup();

    // A stopped Local Space has nothing to pair with, and Direct access off
    // removes the action with it.
    remoteBridges({ enabled: false, running: false }, [local]);
    const stopped = render(() => <DesktopLauncher />);
    await openRemoteAccessView(stopped);
    expect(stopped.queryByRole("button", { name: "Connect a device" })).toBeNull();
    cleanup();

    remoteBridges({ enabled: false, running: true, direct: false }, [local]);
    const off = render(() => <DesktopLauncher />);
    await openRemoteAccessView(off);
    expect(off.queryByRole("button", { name: "Connect a device" })).toBeNull();
    expect(off.container.querySelector('input[name="remote_access_direct_relay_url"]')).toBeNull();
    cleanup();

    // An older shell without the pairing opener explains itself in place.
    remoteBridges({ enabled: false, running: true }, [local], { showPhonePairing: false });
    const older = render(() => <DesktopLauncher />);
    await openRemoteAccessView(older);
    flush(() => fireEvent.click(button(older, "Connect a device")));
    await waitFor(() =>
      expect(
        older.getByText(
          "This desktop version cannot open the pairing dialog. Open Settings, then Connect phone.",
        ),
      ).toBeTruthy(),
    );
  });

  it("leaves the one pairing action to the relay panel once the relay is reachable", async () => {
    remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    // The relay panel's action opens the same dialog; a second button under
    // Direct access would only compete with it.
    expect(button(view, "Show phone pairing QR")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Connect a device" })).toBeNull();
  });

  it("keeps the direct relay fold closed and saves its address with a normalized fingerprint", async () => {
    const shell = remoteBridges({ enabled: false, running: true }, [local]);
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const fold = directRelayFold(view);
    expect(fold.open).toBe(false);
    const relayAddress = remoteField(view, "remote_access_direct_relay_url");
    const fingerprint = remoteField(view, "remote_access_direct_ca_sha256");
    expect(relayAddress.value).toBe("");
    expect(relayAddress.placeholder).toBe("https://relay.example.com");
    expect(fingerprint.value).toBe("");
    // The fingerprint names one relay, so it is explained only once an
    // address is in view.
    expect(
      view.getByText("Optional. Add a relay address first; the fingerprint applies only to it."),
    ).toBeTruthy();
    expect(view.container.querySelector('button[type="submit"]')).toBeNull();

    flush(() => fireEvent.click(fold.querySelector("summary") as HTMLElement));
    expect(fold.open).toBe(true);
    flush(() => fireEvent.input(relayAddress, { target: { value: "https://relay.example.com/" } }));
    expect(
      view.getByText(
        "Optional. When the relay uses your own certificate, enter the fingerprint of its certificate authority: 64 hexadecimal digits, in either case.",
      ),
    ).toBeTruthy();
    // The draft is the reader's until Save; nothing crosses the bridge yet.
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();
    expect(button(view, "Save Remote Access")).toBeTruthy();

    flush(() => fireEvent.input(fingerprint, { target: { value: "AB12" } }));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(
        view.getByText("Enter the fingerprint as 64 hexadecimal digits, or leave it empty."),
      ).toBeTruthy(),
    );
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();
    // A refused save leaves both fields as typed.
    expect(relayAddress.value).toBe("https://relay.example.com/");
    expect(fingerprint.value).toBe("AB12");

    const typed = "AB12CD34EF56AB12CD34EF56AB12CD34EF56AB12CD34EF56AB12CD34EF56AB12";
    flush(() => fireEvent.input(fingerprint, { target: { value: typed } }));
    expect(
      view.queryByText("Enter the fingerprint as 64 hexadecimal digits, or leave it empty."),
    ).toBeNull();
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith({
        direct: true,
        // The origin loses its trailing slash; the fingerprint is saved in
        // lower case whichever case the reader typed.
        directRelayUrl: "https://relay.example.com",
        directCaSha256: typed.toLowerCase(),
        enabled: false,
        mode: "relay",
        relayUrl: "",
        externalOrigin: "",
        port: 7337,
        preventSleep: true,
        trustedProxies: "127.0.0.1,::1",
      }),
    );
    await waitFor(() => expect(view.getByText("Applied; the Local Space restarted.")).toBeTruthy());
    expect(fingerprint.value).toBe(typed.toLowerCase());
  });

  it("refuses a direct relay address the Space would refuse and keeps the draft", async () => {
    const shell = remoteBridges({ enabled: false, running: true }, [local]);
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    const relayAddress = remoteField(view, "remote_access_direct_relay_url");

    for (const bad of [
      "http://relay.example.com",
      "https://relay.example.com/path",
      "relay.example.com",
    ]) {
      flush(() => fireEvent.input(relayAddress, { target: { value: bad } }));
      flush(() => fireEvent.click(button(view, "Save Remote Access")));
      await waitFor(() =>
        expect(
          view.getByText(
            "Enter an HTTPS relay address without a path, such as https://relay.example.com.",
          ),
        ).toBeTruthy(),
      );
      expect(relayAddress.value).toBe(bad);
    }
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();
  });

  it("clears the saved fingerprint together with the relay address", async () => {
    const saved = "ab".repeat(32);
    const shell = remoteBridges(
      {
        enabled: false,
        running: true,
        directRelayUrl: "https://relay.example.com",
        directCaSha256: saved,
      },
      [local],
    );
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    const relayAddress = remoteField(view, "remote_access_direct_relay_url");
    const fingerprint = remoteField(view, "remote_access_direct_ca_sha256");
    await waitFor(() => expect(relayAddress.value).toBe("https://relay.example.com"));
    expect(fingerprint.value).toBe(saved);

    // A bad fingerprint is refused while a relay is named...
    flush(() => fireEvent.input(fingerprint, { target: { value: "zz" } }));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(
        view.getByText("Enter the fingerprint as 64 hexadecimal digits, or leave it empty."),
      ).toBeTruthy(),
    );
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();

    // ...and stops mattering the moment the address is cleared: a fingerprint
    // pins one relay's certificate, and with no relay there is nothing to pin.
    flush(() => fireEvent.input(relayAddress, { target: { value: "" } }));
    expect(
      view.queryByText("Enter the fingerprint as 64 hexadecimal digits, or leave it empty."),
    ).toBeNull();
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({ directRelayUrl: "", directCaSha256: "" }),
      ),
    );
    await waitFor(() => expect(fingerprint.value).toBe(""));
    expect(relayAddress.value).toBe("");
  });

  it("shows the saved direct relay when Direct access comes back on", async () => {
    const saved = "ab".repeat(32);
    remoteBridges(
      {
        enabled: false,
        running: true,
        direct: false,
        directRelayUrl: "https://relay.example.com",
        directCaSha256: saved,
      },
      [local],
    );
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    // Direct access off: no fold, no pairing action, and the form is clean.
    expect(view.container.querySelector(".desktop__remote-access details")).toBeNull();
    expect(view.queryByRole("button", { name: "Connect a device" })).toBeNull();
    expect(view.container.querySelector('button[type="submit"]')).toBeNull();

    flush(() => fireEvent.click(view.getByRole("checkbox", { name: "Direct access" })));
    expect(remoteField(view, "remote_access_direct_relay_url").value).toBe(
      "https://relay.example.com",
    );
    expect(remoteField(view, "remote_access_direct_ca_sha256").value).toBe(saved);
  });

  it("folds web and relay settings behind the optional disclosure and keeps Save reachable", async () => {
    remoteBridges({ enabled: true, mode: "proxy", externalOrigin: "https://pc.example" }, [local]);
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    const disclosure = () => {
      const found = view.getByText(t("desktop.remoteAccess.web.title")).closest("summary");
      if (!found) throw new Error("missing web & relay disclosure trigger");
      return found;
    };

    expect(disclosure().getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeTruthy();
    flush(() => fireEvent.click(disclosure()));
    expect(disclosure().getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
    expect(button(view, "Save Remote Access")).toBeTruthy();
    flush(() => fireEvent.click(disclosure()));
    expect(disclosure().getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeTruthy();
  });

  it("starts a saved relay config without a prefilled address or retired tunnel paths", async () => {
    remoteBridges({ enabled: true, mode: "relay" });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const url = remoteField(view, "remote_access_relay_url");
    expect(url.value).toBe("");
    expect(url.placeholder).toBe("relay.example.com");
    expect(remoteField(view, "remote_access_relay_token").value).toBe("");
    expect(button(view, "Relay service").getAttribute("aria-pressed")).toBe("true");
    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("false");
    expect(directRelayFold(view).open).toBe(false);
    expect(view.queryByRole("button", { name: "Neha Relay" })).toBeNull();
    expect(view.container.querySelector('input[name="remote_access_relay_url"]')).toBeTruthy();
    expect(view.container.querySelector(".command-snippet")).toBeNull();
    expect(view.container.textContent).toContain(
      "Use a Neha Relay address and invite token you run yourself or receive from an administrator. No official relay is built in yet.",
    );
    expect(view.container.textContent).toContain(
      "A relay or TLS proxy can see decrypted traffic and sign-in sessions. Use a relay or proxy you run or trust.",
    );
    const text = view.container.textContent ?? "";
    expect(text).not.toContain("Cloudflare");
    expect(text).not.toContain("SSH");
    expect(text).not.toContain("cloudflared");
    expect(text).not.toContain("docs/remote-access.md");
  });

  it("localizes a refused save and never repeats the shell's message", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "http://bad.example",
    });
    const refusal = "The external origin must be HTTPS.";
    shell.setRemoteAccess.mockResolvedValueOnce({
      ok: false,
      code: "remote_access.port_invalid",
      message: refusal,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".desktop__remote-access .banner--error")?.textContent,
      ).toBe(t("desktop.remoteAccess.portError")),
    );
    expect(
      view.container.querySelector(".desktop__remote-access .banner--error")?.textContent,
    ).not.toContain(refusal);

    // An older shell that sends only its sentence gets the localized fallback.
    shell.setRemoteAccess.mockResolvedValueOnce({ ok: false, message: refusal });
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".desktop__remote-access .banner--error")?.textContent,
      ).toBe(t("desktop.remoteAccess.failed")),
    );
    expect(
      view.container.querySelector(".desktop__remote-access .banner--error")?.textContent,
    ).not.toContain(refusal);
  });

  it("reports a successful connection probe with its latency", async () => {
    const shell = remoteBridges({ enabled: true, mode: "proxy", externalOrigin: "" });
    shell.testRemoteAccess.mockResolvedValue({ ok: true, latencyMs: 87.6 });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://pc.example" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Test connection")));

    await waitFor(() => expect(view.getByText("Connected in 88 ms")).toBeTruthy());
    expect(shell.testRemoteAccess).toHaveBeenCalledWith("https://pc.example");
  });

  it.each([
    ["invalid", "Enter a canonical HTTPS address, such as https://my-pc.tailnet.ts.net."],
    ["tls", "The TLS certificate is not valid for this address."],
    ["host", "The proxy did not pass the original Host header (403/404)."],
    ["timeout", "The proxy did not answer in time."],
    ["unreachable", "The address does not answer, so the tunnel may not be running."],
  ] as const)("names the %s probe failure", async (reason, message) => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    shell.testRemoteAccess.mockResolvedValue({ ok: false, reason });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Test connection")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".desktop__remote-access [role='alert']")?.textContent,
      ).toBe(message),
    );
  });

  it("offers only the Tailscale Serve guide in the own HTTPS proxy settings", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    remoteBridges({ enabled: true, mode: "proxy", externalOrigin: "https://pc.example" });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_port"), { target: { value: "8123" } }),
    );
    await waitFor(() =>
      expect(view.container.querySelectorAll(".command-snippet__code")).toHaveLength(2),
    );

    const commands = Array.from(
      view.container.querySelectorAll<HTMLElement>(".command-snippet__code"),
    ).map((node) => node.textContent ?? "");
    expect(commands[0]).toBe("http://127.0.0.1:8123");
    expect(commands[1]).toBe("tailscale serve --bg --https=443 http://127.0.0.1:8123");
    expect(view.container.textContent).not.toContain("cloudflared");
    expect(view.container.textContent).not.toContain("ssh -N");

    const copies = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".command-snippet__copy"),
    );
    const tailscaleCopy = copies[1];
    if (!tailscaleCopy) throw new Error("no Tailscale copy button");
    flush(() => fireEvent.click(tailscaleCopy));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith(
        "tailscale serve --bg --https=443 http://127.0.0.1:8123",
      ),
    );
  });

  it("saves a relay config with a typed invite token without echoing it back", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.saved.example",
      externalOrigin: "https://proxy.example",
      port: 8123,
      trustedProxies: "10.0.0.1",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "https://relay.example.com/" },
      }),
    );
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_token"), {
        target: { value: "invite-secret" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));

    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "relay",
          relayUrl: "https://relay.example.com",
          relayToken: "invite-secret",
          externalOrigin: "https://proxy.example",
          port: 8123,
          trustedProxies: "10.0.0.1",
        }),
      ),
    );
    await waitFor(() => expect(remoteField(view, "remote_access_relay_token").value).toBe(""));
    expect(view.container.textContent).not.toContain("invite-secret");
    expect(view.getByText("Saved. Leave this blank to keep it.")).toBeTruthy();
    expect(remoteField(view, "remote_access_relay_token").type).toBe("password");

    // A later save with the field left blank omits the token entirely.
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledTimes(2));
    expect(shell.setRemoteAccess.mock.calls[1]?.[0]).not.toHaveProperty("relayToken");
    expect(shell.setRemoteAccess.mock.calls[1]?.[0]).toMatchObject({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
    });
  });

  it("accepts a bare relay hostname and saves its canonical HTTPS origin", async () => {
    const shell = remoteBridges({ enabled: true, mode: "relay" });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "relay.example.com" },
      }),
    );
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_token"), {
        target: { value: "invite-secret" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));

    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "relay",
          relayUrl: "https://relay.example.com",
          relayToken: "invite-secret",
        }),
      ),
    );
    await waitFor(() =>
      expect(remoteField(view, "remote_access_relay_url").value).toBe("https://relay.example.com"),
    );
  });

  it("validates the relay address and invite token before calling the shell", async () => {
    const shell = remoteBridges({ enabled: true, mode: "relay" });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(
        view.getByText(
          "Enter an HTTPS relay address without a path, such as relay.example.com or https://relay.example.com.",
        ),
      ).toBeTruthy(),
    );
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();

    for (const bad of [
      "http://relay.example.com",
      "https://127.0.0.1",
      "https://localhost",
      "https://relay.example.com/path",
      "https://relay.example.com?x=1",
      "https://user:pass@relay.example.com",
      "//relay.example.com",
    ]) {
      flush(() =>
        fireEvent.input(remoteField(view, "remote_access_relay_url"), {
          target: { value: bad },
        }),
      );
      flush(() => fireEvent.click(button(view, "Save Remote Access")));
      await waitFor(() =>
        expect(
          view.getByText(
            "Enter an HTTPS relay address without a path, such as relay.example.com or https://relay.example.com.",
          ),
        ).toBeTruthy(),
      );
      expect(shell.setRemoteAccess).not.toHaveBeenCalled();
    }

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "https://relay.example.com" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(view.getByText("Enter the relay invite token.")).toBeTruthy());
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();
  });

  it("shows only the saved hint for an existing relay token", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const token = remoteField(view, "remote_access_relay_token");
    expect(token.value).toBe("");
    expect(token.placeholder).toBe("");
    expect(view.getByText("Saved. Leave this blank to keep it.")).toBeTruthy();

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledOnce());
    expect(shell.setRemoteAccess.mock.calls[0]?.[0]).not.toHaveProperty("relayToken");
  });

  it("requires a new invite token when the relay address changes", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.saved.example",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const changedMessage =
      "The saved invite token belongs to another relay. Enter the invite token for this address.";
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "https://relay.new.example" },
      }),
    );
    // Changing the address warns before Save is attempted.
    expect(view.getAllByText(changedMessage).length).toBeGreaterThan(0);
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".desktop__remote-access .field__error")?.textContent,
      ).toBe(changedMessage),
    );
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_token"), {
        target: { value: "new-invite" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "relay",
          relayUrl: "https://relay.new.example",
          relayToken: "new-invite",
        }),
      ),
    );
  });

  it("clears the old invite token when the relay address changes while Remote Access is off", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.saved.example",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "https://relay.new.example" },
      }),
    );
    flush(() => fireEvent.click(view.getByRole("checkbox", { name: "Enable Remote Access" })));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: false,
          mode: "relay",
          relayUrl: "https://relay.new.example",
          clearRelayToken: true,
        }),
      ),
    );
    expect(shell.setRemoteAccess.mock.calls[0]?.[0]).not.toHaveProperty("relayToken");
  });

  it("clears a saved invite token and disables an enabled relay", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      externalOrigin: "https://proxy.example",
      port: 8123,
      trustedProxies: "10.0.0.1",
      running: true,
      relayStatus: "connected",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Clear saved invite token")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith({
        direct: true,
        directRelayUrl: "",
        directCaSha256: "",
        enabled: false,
        mode: "relay",
        relayUrl: "https://relay.example.com",
        externalOrigin: "https://proxy.example",
        port: 8123,
        preventSleep: true,
        trustedProxies: "10.0.0.1",
        clearRelayToken: true,
      }),
    );
    await waitFor(() =>
      expect(
        view.getByText("The saved invite token was cleared and Remote Access was turned off."),
      ).toBeTruthy(),
    );
    expect(view.queryByRole("button", { name: "Clear saved invite token" })).toBeNull();
    expect(
      (view.getByRole("checkbox", { name: "Enable Remote Access" }) as HTMLInputElement).checked,
    ).toBe(false);
  });

  it("clears a saved invite token while Remote Access is off", async () => {
    const shell = remoteBridges({
      enabled: false,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Clear saved invite token")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: false,
          mode: "relay",
          relayUrl: "https://relay.example.com",
          clearRelayToken: true,
        }),
      ),
    );
    await waitFor(() => expect(view.getByText("The saved invite token was cleared.")).toBeTruthy());
    expect(view.queryByRole("button", { name: "Clear saved invite token" })).toBeNull();
  });

  it("clears a saved invite token without turning off an own-proxy configuration", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      relayUrl: "https://relay.saved.example",
      hasRelayToken: true,
      externalOrigin: "https://pc.example",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Clear saved invite token")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "proxy",
          relayUrl: "https://relay.saved.example",
          externalOrigin: "https://pc.example",
          clearRelayToken: true,
        }),
      ),
    );
    expect(shell.setRemoteAccess.mock.calls[0]?.[0]).not.toHaveProperty("relayToken");
    await waitFor(() => expect(view.getByText("The saved invite token was cleared.")).toBeTruthy());
  });

  it("localizes a refused invite-token removal and hides the shell's message", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    const refusal = "The relay invite token could not be cleared.";
    shell.setRemoteAccess.mockResolvedValueOnce({
      ok: false,
      code: "remote_access.token_remove_failed",
      message: refusal,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Clear saved invite token")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".desktop__remote-access .banner--error")?.textContent,
      ).toBe(t("desktop.remoteAccess.tokenRemoveFailed")),
    );
    expect(
      view.container.querySelector(".desktop__remote-access .banner--error")?.textContent,
    ).not.toContain(refusal);
    expect(button(view, "Clear saved invite token")).toBeTruthy();
  });

  it("reports a restart when only the invite token is replaced", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_token"), {
        target: { value: "new-token" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(view.getByText("Applied; the Local Space restarted.")).toBeTruthy());
    expect(shell.setRemoteAccess).toHaveBeenCalledWith(
      expect.objectContaining({ relayToken: "new-token" }),
    );
  });

  it("treats a legacy view without mode as an external proxy", async () => {
    const shell = remoteBridges({ enabled: true, externalOrigin: "https://pc.example" });
    const legacy: Partial<RemoteAccessView> = { ...shell.current };
    delete legacy.mode;
    delete legacy.relayUrl;
    delete legacy.hasRelayToken;
    delete legacy.relayStatus;
    delete legacy.relayOrigin;
    delete legacy.relayLatencyMs;
    shell.remoteAccess.mockResolvedValue(legacy as RemoteAccessView);
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("true");
    expect(button(view, "Relay service").getAttribute("aria-pressed")).toBe("false");
    expect(remoteField(view, "remote_access_origin").value).toBe("https://pc.example");
    expect(view.container.querySelector('input[name="remote_access_relay_url"]')).toBeNull();

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "proxy",
          relayUrl: "",
          externalOrigin: "https://pc.example",
        }),
      ),
    );
  });

  it("opens a saved proxy config and keeps the saved relay address when saving proxy changes", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      relayUrl: "https://relay.saved.example",
      externalOrigin: "https://old.example",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("true");
    expect(remoteField(view, "remote_access_origin").value).toBe("https://old.example");
    // Choosing the relay segment shows the relay form, never a blank proxy
    // draft, and choosing the proxy segment restores the proxy draft.
    flush(() => fireEvent.click(button(view, "Relay service")));
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
    expect(remoteField(view, "remote_access_relay_url").value).toBe("https://relay.saved.example");
    flush(() => fireEvent.click(button(view, "Own HTTPS proxy")));
    expect(remoteField(view, "remote_access_origin").value).toBe("https://old.example");
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://new.example" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "proxy",
          relayUrl: "https://relay.saved.example",
          externalOrigin: "https://new.example",
        }),
      ),
    );
    expect(shell.setRemoteAccess.mock.calls[0]?.[0]).not.toHaveProperty("relayToken");
  });

  it("switches between relay and proxy without writing the mode until Save", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.saved.example",
      hasRelayToken: true,
      externalOrigin: "https://proxy.saved.example",
      port: 8123,
      trustedProxies: "10.0.0.1",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    expect(button(view, "Relay service").getAttribute("aria-pressed")).toBe("true");
    expect(remoteField(view, "remote_access_relay_url").value).toBe("https://relay.saved.example");
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();

    // Choosing the own-proxy segment shows the proxy form, keeping its draft.
    flush(() => fireEvent.click(button(view, "Own HTTPS proxy")));
    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("true");
    expect(view.container.querySelector('input[name="remote_access_relay_url"]')).toBeNull();
    expect(remoteField(view, "remote_access_origin").value).toBe("https://proxy.saved.example");
    expect(remoteField(view, "remote_access_port").value).toBe("8123");
    expect(remoteField(view, "remote_access_proxies").value).toBe("10.0.0.1");
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();

    // Switching back to relay shows the relay form with its draft intact.
    flush(() => fireEvent.click(button(view, "Relay service")));
    expect(button(view, "Relay service").getAttribute("aria-pressed")).toBe("true");
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
    expect(remoteField(view, "remote_access_relay_url").value).toBe("https://relay.saved.example");
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();

    // Choosing proxy again restores the proxy form, never a blank relay form
    // with a hidden proxy selection.
    flush(() => fireEvent.click(button(view, "Own HTTPS proxy")));
    expect(remoteField(view, "remote_access_origin").value).toBe("https://proxy.saved.example");
    expect(shell.setRemoteAccess).not.toHaveBeenCalled();
  });

  it("switches from relay to proxy and keeps the saved relay address", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.saved.example",
      hasRelayToken: true,
      externalOrigin: "https://proxy.saved.example",
      port: 8123,
      trustedProxies: "10.0.0.1",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    expect(button(view, "Relay service").getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(button(view, "Own HTTPS proxy")));
    expect(view.container.querySelector('input[name="remote_access_relay_url"]')).toBeNull();
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://proxy.new.example" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "proxy",
          relayUrl: "https://relay.saved.example",
          externalOrigin: "https://proxy.new.example",
          port: 8123,
          trustedProxies: "10.0.0.1",
        }),
      ),
    );
    expect(shell.setRemoteAccess.mock.calls[0]?.[0]).not.toHaveProperty("relayToken");
  });

  it("switches to relay and keeps the saved proxy fields", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      relayUrl: "https://relay.saved.example",
      externalOrigin: "https://proxy.saved.example",
      port: 8123,
      trustedProxies: "10.0.0.1",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    // An unsaved proxy draft is hidden when relay mode is chosen and must not
    // replace the saved proxy fields in the relay save.
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://proxy.draft.example" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Relay service")));
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "https://relay.new.example" },
      }),
    );
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_token"), {
        target: { value: "new-token" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: true,
          mode: "relay",
          relayUrl: "https://relay.new.example",
          relayToken: "new-token",
          externalOrigin: "https://proxy.saved.example",
          port: 8123,
          trustedProxies: "10.0.0.1",
        }),
      ),
    );
  });

  it("sends complete canonical fields when turning Remote Access off", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      externalOrigin: "https://proxy.example",
      port: 8123,
      trustedProxies: "10.0.0.1",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(view.getByRole("checkbox", { name: "Enable Remote Access" })));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith({
        direct: true,
        directRelayUrl: "",
        directCaSha256: "",
        enabled: false,
        mode: "relay",
        relayUrl: "https://relay.example.com",
        externalOrigin: "https://proxy.example",
        port: 8123,
        preventSleep: true,
        trustedProxies: "10.0.0.1",
      }),
    );
  });

  it("follows relay connection states and opens phone pairing once connected", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connecting",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    await waitFor(() => expect(view.getByText("Connecting to the relay…")).toBeTruthy());
    expect(view.queryByRole("button", { name: "Show phone pairing QR" })).toBeNull();
    flush(() => shell.push({ ...shell.current, relayStatus: "disconnected" }));
    await waitFor(() =>
      expect(view.getByText("The relay connection dropped. Reconnecting…")).toBeTruthy(),
    );
    expect(view.queryByRole("button", { name: "Show phone pairing QR" })).toBeNull();
    flush(() => shell.push({ ...shell.current, relayStatus: "connected", relayLatencyMs: 42.6 }));
    await waitFor(() => expect(view.getByText("Connected to the relay in 43 ms")).toBeTruthy());
    const pairing = button(view, "Show phone pairing QR");
    expect(pairing.classList.contains("btn--primary")).toBe(true);
    expect(
      view.getByText(
        "A relay or TLS proxy can see decrypted traffic and sign-in sessions. Use a relay or proxy you run or trust.",
      ),
    ).toBeTruthy();
    flush(() => fireEvent.click(pairing));
    await waitFor(() => expect(shell.showPhonePairing).toHaveBeenCalledOnce());
  });

  it("shows a checking state while the relay probe runs and offers pairing after it passes", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
      relayProbeStatus: "probing",
      relayProbeReason: null,
      relayLatencyMs: null,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    await waitFor(() => expect(view.getByText("Checking your relay address…")).toBeTruthy());
    expect(view.queryByRole("button", { name: "Show phone pairing QR" })).toBeNull();
    // While there is no pairing action, Save is the form's primary action.
    expect(button(view, "Save Remote Access").classList.contains("btn--primary")).toBe(true);

    flush(() =>
      shell.push({
        ...shell.current,
        relayProbeStatus: "ok",
        relayProbeReason: null,
        relayLatencyMs: 43,
      }),
    );
    await waitFor(() => expect(view.getByText("Connected to the relay in 43 ms")).toBeTruthy());
    const pairing = button(view, "Show phone pairing QR");
    expect(pairing.classList.contains("btn--primary")).toBe(true);
    expect(button(view, "Save Remote Access").classList.contains("btn--quiet")).toBe(true);
    flush(() => fireEvent.click(pairing));
    await waitFor(() => expect(shell.showPhonePairing).toHaveBeenCalledOnce());
  });

  it.each([
    [
      "tls",
      "The phone address's certificate is not valid. Check Caddy's certificate for the wildcard *.relay host, and turn off the Cloudflare proxy (grey cloud).",
    ],
    [
      "host",
      "The phone address returned a redirect or host error instead of this Space. Check the wildcard *.relay DNS record and the 443 and 80 ports.",
    ],
    [
      "timeout",
      "The phone address did not answer in time. Check the 443 and 80 ports and Caddy's on-demand certificate.",
    ],
    [
      "unreachable",
      "The phone address did not answer. Check the wildcard *.relay DNS record, the 443 and 80 ports, Caddy's on-demand certificate, and that Cloudflare is set to DNS only (grey cloud).",
    ],
  ] as const)(
    "shows an actionable relay probe failure for %s without a pairing action",
    async (reason, message) => {
      remoteBridges({
        enabled: true,
        mode: "relay",
        relayUrl: "https://relay.example.com",
        hasRelayToken: true,
        running: true,
        relayStatus: "connected",
        relayProbeStatus: "failed",
        relayProbeReason: reason,
        relayLatencyMs: null,
      });
      const view = render(() => <DesktopLauncher />);
      await openRemoteAccessView(view);

      await waitFor(() =>
        expect(
          view.getByText("The relay is connected, but phones cannot reach this Space yet."),
        ).toBeTruthy(),
      );
      expect(view.getByText(message)).toBeTruthy();
      expect(view.container.querySelector(".desktop__relay-probe")?.getAttribute("role")).toBe(
        "alert",
      );
      expect(view.queryByRole("button", { name: "Show phone pairing QR" })).toBeNull();
      expect(view.queryByText(/Connected to the relay/)).toBeNull();
    },
  );

  it("shows the first-time relay guide and trust note before connecting", async () => {
    remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connecting",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    await waitFor(() =>
      expect(
        view.getByText(
          "Use a Neha Relay address and invite token you run yourself or receive from an administrator. No official relay is built in yet.",
        ),
      ).toBeTruthy(),
    );
    const trust =
      "A relay or TLS proxy can see decrypted traffic and sign-in sessions. Use a relay or proxy you run or trust.";
    expect(view.getByText(trust)).toBeTruthy();
    flush(() => fireEvent.click(button(view, "Own HTTPS proxy")));
    // The trust boundary covers the own-proxy form too, before it is saved.
    expect(view.getByText(trust)).toBeTruthy();
    expect(remoteField(view, "remote_access_origin")).toBeTruthy();
  });

  it("names a refused invite token when the relay reports auth_failed", async () => {
    remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "auth_failed",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "The relay refused the invite token. Check the token and save again.",
      ),
    );
    expect(view.queryByRole("button", { name: "Show phone pairing QR" })).toBeNull();
  });

  it("says when a saved relay config is stopped or has not connected yet", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: false,
      relayStatus: null,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    await waitFor(() =>
      expect(view.getByText("Saved. The Local Space is not running.")).toBeTruthy(),
    );
    flush(() => shell.push({ ...shell.current, running: true, relayStatus: null }));
    await waitFor(() =>
      expect(view.getByText("Saved. The relay has not connected yet.")).toBeTruthy(),
    );
  });

  it("reports a failed or unavailable pairing dialog", async () => {
    remoteBridges(
      {
        enabled: true,
        mode: "relay",
        relayUrl: "https://relay.example.com",
        hasRelayToken: true,
        running: true,
        relayStatus: "connected",
      },
      [local],
      { showPhonePairing: false },
    );
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Show phone pairing QR")));
    await waitFor(() =>
      expect(
        view.getByText(
          "This desktop version cannot open the pairing dialog. Open Settings, then Connect phone.",
        ),
      ).toBeTruthy(),
    );
    cleanup();

    const failing = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    failing.showPhonePairing.mockResolvedValueOnce({ ok: false });
    const second = render(() => <DesktopLauncher />);
    await openRemoteAccessView(second);
    flush(() => fireEvent.click(button(second, "Show phone pairing QR")));
    await waitFor(() =>
      expect(second.getByText("The pairing dialog could not be opened. Try again.")).toBeTruthy(),
    );
  });

  it("localizes a pairing refusal and falls back for an older shell", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    const refusal = "The Local Space is not running.";
    shell.showPhonePairing.mockResolvedValueOnce({
      ok: false,
      code: "pairing.local_not_running",
      message: refusal,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Show phone pairing QR")));
    await waitFor(() =>
      expect(view.getByText(t("desktop.remoteAccess.pairingLocalNotRunning"))).toBeTruthy(),
    );
    expect(view.queryByText(refusal)).toBeNull();

    // An older shell without a code gets the localized pairing fallback.
    shell.showPhonePairing.mockResolvedValueOnce({ ok: false, message: refusal });
    flush(() => fireEvent.click(button(view, "Show phone pairing QR")));
    await waitFor(() =>
      expect(view.getByText(t("desktop.remoteAccess.pairingFailed"))).toBeTruthy(),
    );
    expect(view.queryByText(refusal)).toBeNull();
  });

  it("saves the local power switches from the returning card", async () => {
    const shell = powerBridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.getByRole("switch", { name: "Keep this computer awake" })).toBeTruthy(),
    );
    const keepAwake = view.getByRole("switch", {
      name: "Keep this computer awake",
    }) as HTMLInputElement;
    const preventAutoLock = view.getByRole("switch", {
      name: "Keep desktop unlocked while plugged in",
    }) as HTMLInputElement;
    expect(keepAwake.checked).toBe(true);
    expect(preventAutoLock.checked).toBe(false);

    flush(() => fireEvent.click(preventAutoLock));
    await waitFor(() =>
      expect(shell.setDesktopPower).toHaveBeenCalledWith({ preventAutoLock: true }),
    );
    await waitFor(() => expect(preventAutoLock.checked).toBe(true));

    // Battery pause is shown on the row while the owner's switch stays on.
    flush(() =>
      shell.push({
        onAc: false,
        preventAutoLockActive: false,
        batteryPaused: true,
      }),
    );
    await waitFor(() => expect(view.getByText("Paused on battery")).toBeTruthy());
    expect(preventAutoLock.checked).toBe(true);

    flush(() => fireEvent.click(keepAwake));
    await waitFor(() => expect(shell.setDesktopPower).toHaveBeenCalledWith({ keepAwake: false }));
    await waitFor(() => expect(keepAwake.checked).toBe(false));
  });

  it("keeps an explicitly empty trusted-proxy list after saving and reopening", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("true");
    const proxies = remoteField(view, "remote_access_proxies");
    flush(() => fireEvent.input(proxies, { target: { value: "" } }));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({ trustedProxies: "" }),
      ),
    );
    expect(proxies.value).toBe("");

    // Reopening with a saved empty proxy list expands Advanced automatically and preserves "".
    cleanup();
    shell.remoteAccess.mockResolvedValue({
      ...shell.current,
      enabled: true,
      externalOrigin: "https://pc.example",
      trustedProxies: "",
    });
    const reopened = render(() => <DesktopLauncher />);
    await openRemoteAccessView(reopened);
    const reopenedProxies = remoteField(reopened, "remote_access_proxies");
    expect(reopenedProxies.value).toBe("");

    flush(() => fireEvent.click(button(reopened, "Save Remote Access")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledTimes(2));
    expect(shell.setRemoteAccess.mock.calls[1]?.[0]).toEqual(
      expect.objectContaining({ trustedProxies: "" }),
    );
  });

  it.each(["1023", "65536", "7337abc", ""])(
    "refuses the port %j without calling the shell",
    async (value) => {
      const shell = remoteBridges({
        enabled: true,
        mode: "proxy",
        externalOrigin: "https://pc.example",
      });
      const view = render(() => <DesktopLauncher />);
      await openRemoteAccessView(view);

      const port = remoteField(view, "remote_access_port");
      flush(() => fireEvent.input(port, { target: { value } }));
      flush(() => fireEvent.click(button(view, "Save Remote Access")));

      await waitFor(() =>
        expect(
          view.container.querySelector(".desktop__remote-access .field__error")?.textContent,
        ).toBe("Enter a whole port number from 1024 to 65535."),
      );
      expect(shell.setRemoteAccess).not.toHaveBeenCalled();
      expect(port.value).toBe(value);
    },
  );

  it("shows a save warning and retries the same draft", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const warning = t("desktop.remoteAccess.startFailed");
    shell.setRemoteAccess
      .mockResolvedValueOnce({
        ok: true,
        view: shell.current,
        warningCode: "remote_access.start_warning_failed",
      })
      .mockResolvedValueOnce({ ok: true, view: shell.current });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(view.getByText(warning)).toBeTruthy());
    const saved = shell.setRemoteAccess.mock.calls[0]?.[0] as RemoteAccessConfig;

    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledTimes(2));
    expect(shell.setRemoteAccess.mock.calls[1]?.[0]).toEqual(saved);
    await waitFor(() => expect(view.queryByText(warning)).toBeNull());
  });

  it("localizes a port-in-use warning from its code instead of the shell's sentence", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const raw = "Port 7443 is already in use.";
    shell.setRemoteAccess.mockResolvedValueOnce({
      ok: true,
      view: shell.current,
      warning: raw,
      warningCode: "remote_access.start_warning_port_in_use",
      warningParams: { port: 7443 },
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    const warning = t("desktop.remoteAccess.portInUse", { port: 7443 });
    await waitFor(() => expect(view.getByText(warning)).toBeTruthy());
    expect(view.queryByText(raw)).toBeNull();
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  it("keeps an open proxy section and a save warning across unrelated pushes", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: null,
    });
    const rawWarning = "Saved, but the Local Space did not come back.";
    const warning = t("desktop.remoteAccess.startFailed");
    shell.setRemoteAccess.mockResolvedValueOnce({
      ok: true,
      view: { ...shell.current, running: false, relayStatus: null },
      warning: rawWarning,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(view.getByText(warning)).toBeTruthy());
    expect(view.queryByText(rawWarning)).toBeNull();
    flush(() => fireEvent.click(button(view, "Own HTTPS proxy")));
    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("true");
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeTruthy();

    // A latency, probe, or quit-on-close update is not a saved settings change.
    flush(() =>
      shell.push({
        ...shell.current,
        running: false,
        relayStatus: "connected",
        relayProbeStatus: "ok",
        relayLatencyMs: 12,
        quitOnClose: true,
      }),
    );
    await waitFor(() => expect(view.getByText(warning)).toBeTruthy());
    expect(button(view, "Own HTTPS proxy").getAttribute("aria-pressed")).toBe("true");
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeTruthy();
    expect(view.queryByRole("button", { name: "Reset" })).toBeTruthy();

    // A push that changes the saved configuration makes the warning stale.
    flush(() =>
      shell.push({
        ...shell.current,
        running: false,
        enabled: false,
        relayStatus: null,
        quitOnClose: true,
      }),
    );
    await waitFor(() => expect(view.queryByText(warning)).toBeNull());
  });

  it("retries a warned save without replaying the invite token", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.saved.example",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
    });
    const rawWarning = "Saved, but the Local Space did not come back.";
    const warning = t("desktop.remoteAccess.startFailed");
    shell.setRemoteAccess
      .mockResolvedValueOnce({
        ok: true,
        warning: rawWarning,
        view: {
          ...shell.current,
          mode: "relay",
          relayUrl: "https://relay.new.example",
          running: false,
          relayStatus: null,
        },
      })
      .mockResolvedValueOnce({
        ok: true,
        view: { ...shell.current, relayUrl: "https://relay.new.example" },
      });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "https://relay.new.example" },
      }),
    );
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_token"), {
        target: { value: "new-invite" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(view.getByText(warning)).toBeTruthy());
    expect(view.queryByText(rawWarning)).toBeNull();
    expect(shell.setRemoteAccess.mock.calls[0]?.[0]).toMatchObject({
      relayToken: "new-invite",
    });
    expect(view.container.textContent).not.toContain("new-invite");
    expect(remoteField(view, "remote_access_relay_token").value).toBe("");

    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledTimes(2));
    const retry = shell.setRemoteAccess.mock.calls[1]?.[0] as RemoteAccessConfig;
    expect(retry).not.toHaveProperty("relayToken");
    expect(retry).not.toHaveProperty("clearRelayToken");
    expect(retry).toMatchObject({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.new.example",
    });
    await waitFor(() => expect(view.queryByText(warning)).toBeNull());
  });

  it("clears the pending retry and save warning when the draft resets", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
    });
    const rawWarning = "Saved, but the Local Space did not come back.";
    const warning = t("desktop.remoteAccess.startFailed");
    shell.setRemoteAccess.mockResolvedValueOnce({
      ok: true,
      view: shell.current,
      warning: rawWarning,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(view.getByText(warning)).toBeTruthy());
    expect(view.queryByText(rawWarning)).toBeNull();
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_relay_url"), {
        target: { value: "https://other.example.com" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Reset")));
    await waitFor(() => expect(view.queryByText(warning)).toBeNull());
    expect(view.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(remoteField(view, "remote_access_relay_url").value).toBe("https://relay.example.com");
  });

  it("opens the dedicated Remote Access view directly when launched with ?remote-access=1", async () => {
    history.replaceState({}, "", "/?remote-access=1");
    const scroll = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll as unknown as typeof Element.prototype.scrollIntoView;
    try {
      remoteBridges({}, []);
      const view = render(() => <DesktopLauncher />);
      await waitFor(() =>
        expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
      );
      await waitFor(() =>
        expect(document.activeElement?.classList.contains("desktop__remote-title")).toBe(true),
      );
      expect(scroll).toHaveBeenCalled();

      flush(() => fireEvent.click(button(view, t("common.back"))));
      const title = await view.findByRole("heading", { name: t("desktop.welcome.title") });
      await waitFor(() => expect(document.activeElement).toBe(title));
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
      else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    }
  });

  it("returns to the Space that opened Remote Access without flashing the chooser", async () => {
    history.replaceState({}, "", "/?remote-access=1&return=https%3A%2F%2Facme.example");
    const shell = remoteBridges({}, [local, acme]);
    let resolveOpen!: () => void;
    shell.open.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveOpen = resolve;
        }),
    );
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() => fireEvent.click(button(view, t("common.back"))));
    expect(shell.open).toHaveBeenCalledWith("https://acme.example");
    // The chooser stays out of the way while the shell switches views.
    expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy();
    expect(view.container.querySelector(".desktop__nav-row")).toBeNull();

    resolveOpen();
    await Promise.resolve();
    expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy();
  });

  it("falls back to the chooser when the Space that opened Remote Access cannot open", async () => {
    history.replaceState({}, "", "/?remote-access=1&return=local");
    const shell = remoteBridges({}, [local]);
    shell.open.mockRejectedValueOnce(new Error("that Space is gone"));
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() => fireEvent.click(button(view, t("common.back"))));
    await waitFor(() => expect(view.container.querySelector(".desktop__remote-access")).toBeNull());
    expect(shell.open).toHaveBeenCalledWith("local");
    expect(window.location.search).toBe("");
    await waitFor(() => expect(view.container.querySelector(".desktop__nav-row")).toBeTruthy());
  });

  it("disables Remote Access even when an invalid draft port was typed before toggling off", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
      port: 7337,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_port"), { target: { value: "999" } }),
    );
    flush(() => fireEvent.click(view.getByRole("checkbox", { name: "Enable Remote Access" })));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));

    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({ enabled: false, port: 7337 }),
      ),
    );
  });

  it("clears the security hint when toggling Remote Access back off and restores focus on Back and Cancel", async () => {
    remoteBridges({ enabled: false, externalOrigin: "" });
    const view = render(() => <DesktopLauncher />);

    // Canceling inline Add a Space restores focus to the Add button.
    await waitFor(() => expect(button(view, t("spaces.add.button"))).toBeTruthy());
    flush(() => fireEvent.click(button(view, t("spaces.add.button"))));
    flush(() => fireEvent.click(button(view, "Cancel")));
    await waitFor(() =>
      expect(document.activeElement?.classList.contains("desktop__add")).toBe(true),
    );

    // Entering Remote Access focuses its heading; toggling on then off clears the security hint.
    await openRemoteAccessView(view);
    await waitFor(() =>
      expect(document.activeElement?.classList.contains("desktop__remote-title")).toBe(true),
    );
    const toggle = view.getByRole("checkbox", { name: "Enable Remote Access" });
    flush(() => fireEvent.click(toggle));
    expect(view.container.querySelector(".desktop__remote-security")).toBeTruthy();
    flush(() => fireEvent.click(toggle));
    expect(view.container.querySelector(".desktop__remote-security")).toBeNull();

    // Back restores focus to the Remote Access summary row.
    flush(() => fireEvent.click(button(view, "Back")));
    await waitFor(() =>
      expect(document.activeElement?.classList.contains("desktop__nav-row")).toBe(true),
    );
  });

  it("does not flash the returning Space card while the initial list read is pending", async () => {
    let resolveList!: (answer: { spaces: SpaceEntry[]; last: string | null }) => void;
    const shell = bridges();
    shell.list.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveList = resolve;
        }),
    );
    const view = render(() => <DesktopLauncher />);
    expect(view.queryByRole("heading", { name: t("desktop.spaces.title") })).toBeNull();
    expect(view.queryByRole("heading", { name: t("desktop.welcome.title") })).toBeNull();

    resolveList({ spaces: [], last: null });
    await view.findByRole("heading", { name: t("desktop.welcome.title") });
  });

  it("resets draft fields cleanly even when loading Remote Access initially failed", async () => {
    const shell = remoteBridges();
    shell.remoteAccess.mockRejectedValue(new Error("boom"));
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const toggle = view.getByRole("checkbox", { name: "Enable Remote Access" }) as HTMLInputElement;
    flush(() => fireEvent.click(toggle));
    expect(toggle.checked).toBe(true);
    flush(() => fireEvent.click(button(view, "Reset")));
    expect(toggle.checked).toBe(false);
    expect(view.container.querySelector('input[name="remote_access_origin"]')).toBeNull();
  });

  it("applies monospace only when showing a Remote Access host, not localized On", async () => {
    remoteBridges({ enabled: true, mode: "proxy", externalOrigin: "" });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__nav-status")?.textContent).toBe("On"),
    );
    expect(
      view.container
        .querySelector(".desktop__nav-status")
        ?.classList.contains("desktop__nav-status--host"),
    ).toBe(false);
  });

  it("keeps the restart note when the save's own push arrives first", async () => {
    const shell = remoteBridges({ running: true, mode: "proxy" });
    shell.setRemoteAccess.mockImplementation(async (config: RemoteAccessConfig) => {
      // The shell broadcasts the saved view before its invoke answer returns.
      shell.push({ ...shell.current, ...config, running: false, localOrigin: null });
      return {
        ok: true,
        view: { ...shell.current, ...config, running: false, localOrigin: null },
      };
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    flush(() => fireEvent.click(view.getByRole("checkbox", { name: "Enable Remote Access" })));
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://pc.example" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));

    await waitFor(() => expect(view.getByText("Applied; the Local Space restarted.")).toBeTruthy());
  });

  it("shows the keep-window-open note only when closing the window stops the Space", async () => {
    remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
      quitOnClose: false,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    expect(view.queryByText(/Keep the Neha window open/)).toBeNull();
    cleanup();

    remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
      quitOnClose: true,
    });
    const quitting = render(() => <DesktopLauncher />);
    await openRemoteAccessView(quitting);
    await waitFor(() => expect(quitting.getByText(/Keep the Neha window open/)).toBeTruthy());
  });

  it("submits the trusted-proxy draft on Enter", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    const proxies = remoteField(view, "remote_access_proxies");
    expect(proxies.form).not.toBeNull();
    flush(() => fireEvent.input(proxies, { target: { value: "10.0.0.5" } }));
    flush(() => fireEvent.keyDown(proxies, { key: "Enter" }));

    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({ trustedProxies: "10.0.0.5" }),
      ),
    );
  });

  it("turns off when the shell pushes a changed Remote Access view", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    const toggle = () =>
      view.getByRole("checkbox", { name: "Enable Remote Access" }) as HTMLInputElement;
    await waitFor(() => expect(toggle().checked).toBe(true));

    // The native menu's "Turn off Remote Access" broadcasts the saved view.
    const reads = shell.remoteAccess.mock.calls.length;
    flush(() => shell.push({ ...shell.current, enabled: false }));
    await waitFor(() => expect(toggle().checked).toBe(false));
    // The push is applied as it arrives; it must not trigger another read.
    expect(shell.remoteAccess).toHaveBeenCalledTimes(reads);
  });

  it("updates the chooser's summary row when the shell pushes a change", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__nav-status")?.textContent).toBe("pc.example"),
    );

    // The settings view is not mounted; the chooser's row still follows the
    // tray or menu's broadcast.
    flush(() => shell.push({ ...shell.current, enabled: false }));
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__nav-status")?.textContent).toBe("Direct"),
    );
    expect(view.container.querySelector(".desktop__nav-status--on")).toBeTruthy();
  });

  it("shows the relay host in the chooser's summary row", async () => {
    remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
    });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__nav-status")?.textContent).toBe(
        "relay.example.com",
      ),
    );
    expect(
      view.container
        .querySelector(".desktop__nav-status")
        ?.classList.contains("desktop__nav-status--host"),
    ).toBe(true);
  });

  it("updates the chooser's row after a push while the settings form is dirty", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    // An unsaved edit makes the form dirty, so the push keeps the draft fields.
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://draft.example" },
      }),
    );
    flush(() => shell.push({ ...shell.current, externalOrigin: "https://moved.example" }));

    flush(() => fireEvent.click(button(view, "Back")));
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__nav-status")?.textContent).toBe(
        "moved.example",
      ),
    );
  });

  it("works without the change subscription an older shell omits", async () => {
    const shell = remoteBridges(
      { enabled: true, mode: "proxy", externalOrigin: "https://pc.example" },
      [local],
      { broadcast: false },
    );
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    const bridge = (window as Window).nehaDesktop as LauncherBridge | undefined;
    expect(bridge?.onRemoteAccessChanged).toBeUndefined();

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledOnce());
  });

  it("unsubscribes from shell changes when the page closes", async () => {
    const shell = remoteBridges();
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    // The launcher's summary row and the open settings view each listen, so a
    // single page holds two subscriptions.
    await waitFor(() => expect(shell.onRemoteAccessChanged).toHaveBeenCalledTimes(2));
    const unsubscribes = shell.onRemoteAccessChanged.mock.results.map(
      (result) => result.value as () => void,
    );
    cleanup();
    for (const unsubscribe of unsubscribes) expect(unsubscribe).toHaveBeenCalledOnce();
  });

  it("reads the view again when a push carries no payload", async () => {
    const shell = remoteBridges();
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    await waitFor(() => expect(shell.remoteAccess).toHaveBeenCalled());
    const reads = shell.remoteAccess.mock.calls.length;

    flush(() => shell.pushWithoutPayload());
    await waitFor(() => expect(shell.remoteAccess).toHaveBeenCalledTimes(reads + 1));
  });

  it("says Saved when nothing that restarts the Local Space changed", async () => {
    remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    await waitFor(() =>
      expect(
        (view.getByRole("checkbox", { name: "Enable Remote Access" }) as HTMLInputElement).checked,
      ).toBe(true),
    );

    flush(() => fireEvent.click(button(view, "Save Remote Access")));

    await waitFor(() => expect(view.getByText("Saved.")).toBeTruthy());
    expect(view.queryByText("Applied; the Local Space restarted.")).toBeNull();
  });

  it("preserves a draft Enable checkbox when an unrelated shell preference changes", async () => {
    const shell = remoteBridges({ enabled: false, mode: "proxy", quitOnClose: false });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    const toggle = () =>
      view.getByRole("checkbox", { name: "Enable Remote Access" }) as HTMLInputElement;
    await waitFor(() => expect(toggle().checked).toBe(false));

    // User ticks the checkbox in draft and starts typing a URL.
    flush(() => fireEvent.click(toggle()));
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://draft.example" },
      }),
    );
    expect(toggle().checked).toBe(true);

    // Toggling Quit when window closes pushes an updated view whose saved
    // enabled state is still false; the unsaved Enable toggle must stay on.
    flush(() => shell.push({ ...shell.current, quitOnClose: true }));
    await waitFor(() =>
      expect(
        view.getByText("Keep the Neha window open while a phone uses the Space."),
      ).toBeTruthy(),
    );
    expect(toggle().checked).toBe(true);
    expect(remoteField(view, "remote_access_origin").value).toBe("https://draft.example");
  });

  it("turns off the Enable checkbox when the shell disables Remote Access while the form is dirty", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);
    const toggle = () =>
      view.getByRole("checkbox", { name: "Enable Remote Access" }) as HTMLInputElement;
    await waitFor(() => expect(toggle().checked).toBe(true));

    // User has an unsaved edit to the external origin.
    flush(() =>
      fireEvent.input(remoteField(view, "remote_access_origin"), {
        target: { value: "https://draft.example" },
      }),
    );

    // Clicking "Turn off Remote Access" in the native menu changes the saved
    // enabled state from true to false; the checkbox must follow while keeping
    // the unsaved URL draft.
    flush(() => shell.push({ ...shell.current, enabled: false }));
    await waitFor(() => expect(toggle().checked).toBe(false));
    flush(() => fireEvent.click(toggle()));
    expect(remoteField(view, "remote_access_origin").value).toBe("https://draft.example");
  });

  it("lets the User re-check a failed relay probe and recover to the QR action", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com",
      hasRelayToken: true,
      running: true,
      relayStatus: "connected",
      relayOrigin: "https://abc123.relay.example.com",
      relayProbeStatus: "failed",
      relayProbeReason: "tls",
    });
    shell.testRemoteAccess.mockImplementation(async () => {
      shell.push({
        ...shell.current,
        relayProbeStatus: "probing",
        relayProbeReason: null,
      });
      shell.push({
        ...shell.current,
        relayProbeStatus: "ok",
        relayProbeReason: null,
        relayLatencyMs: 39,
      });
      return { ok: true, latencyMs: 39 };
    });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    await waitFor(() => expect(view.getByRole("button", { name: "Check again" })).toBeTruthy());
    expect(view.queryByRole("button", { name: "Show phone pairing QR" })).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Check again" })));
    await waitFor(() => expect(shell.testRemoteAccess).toHaveBeenCalledWith());
    await waitFor(() => expect(view.getByText("Connected to the relay in 39 ms")).toBeTruthy());
    expect(view.getByRole("button", { name: "Show phone pairing QR" })).toBeTruthy();
  });

  it("keeps live test and pairing feedback across runtime pushes when the form is clean", async () => {
    const shell = remoteBridges({
      enabled: true,
      mode: "proxy",
      externalOrigin: "https://pc.example",
      quitOnClose: false,
    });
    shell.testRemoteAccess.mockResolvedValue({ ok: true, latencyMs: 51 });
    const view = render(() => <DesktopLauncher />);
    await openRemoteAccessView(view);

    await waitFor(() => expect(view.getByRole("button", { name: "Test connection" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
    await waitFor(() => expect(view.getByText("Connected in 51 ms")).toBeTruthy());

    // A runtime-only preference push (Quit when window closes) must not wipe
    // the clean form's live test result.
    flush(() => shell.push({ ...shell.current, quitOnClose: true }));
    await waitFor(() =>
      expect(
        view.getByText("Keep the Neha window open while a phone uses the Space."),
      ).toBeTruthy(),
    );
    expect(view.getByText("Connected in 51 ms")).toBeTruthy();
  });
});
