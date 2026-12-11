// The desktop launcher: the Spaces this computer remembers, the address that
// adds one, and the one Local Space it can start. The list is the same component
// the picker uses, so a Space reads the same on both trusted pages.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  DesktopUpdaterBridge,
  RemoteAccessConfig,
  RemoteAccessView,
  SpaceEntry,
} from "@/shared/desktop";
import { setLocale, t } from "@/shared/i18n";
import { declValue, findRules } from "@/test/cssAudit";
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
  const localSettings = vi
    .fn()
    .mockResolvedValue({ localComputer: false, isolatedComputers: false });
  const setIsolatedComputers = vi.fn().mockResolvedValue({ ok: true });
  const list = vi.fn().mockResolvedValue({ spaces, last: null });
  const open = vi.fn().mockResolvedValue(undefined);
  (window as Window).nehaDesktop = {
    chooseLocal,
    connectRemote,
    localSettings,
    setIsolatedComputers,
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
  return { chooseLocal, connectRemote, list, open, localSettings, setIsolatedComputers };
}

// The same trusted page with the Remote Access bridge a newer shell adds.
function remoteBridges(view: Partial<RemoteAccessView> = {}) {
  const shell = bridges();
  const current: RemoteAccessView = {
    enabled: false,
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    localOrigin: "http://127.0.0.1:7337",
    running: true,
    ...view,
  };
  const remoteAccess = vi.fn().mockResolvedValue(current);
  const setRemoteAccess = vi.fn().mockImplementation(async (config: RemoteAccessConfig) => ({
    ok: true,
    view: { ...current, ...config },
  }));
  const testRemoteAccess = vi.fn().mockResolvedValue({ ok: true, latencyMs: 42 });
  (window as Window).nehaDesktop = {
    chooseLocal: shell.chooseLocal,
    connectRemote: shell.connectRemote,
    localSettings: shell.localSettings,
    setIsolatedComputers: shell.setIsolatedComputers,
    platform: "linux",
    remoteAccess,
    setRemoteAccess,
    testRemoteAccess,
  };
  return { ...shell, remoteAccess, setRemoteAccess, testRemoteAccess, current };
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
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the launcher`);
  return found;
}

/** The checkbox of the consent whose title reads `title`. */
function consentInput(view: ReturnType<typeof render>, title: string): HTMLInputElement {
  const found = Array.from(
    view.container.querySelectorAll<HTMLLabelElement>(".desktop__consent"),
  ).find((label) => label.querySelector(".desktop__consent-title")?.textContent === title);
  const input = found?.querySelector<HTMLInputElement>("input");
  if (!input) throw new Error(`no ${title} consent in the launcher`);
  return input;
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

    flush(() => fireEvent.click(rows[1]!));
    expect(shell.open).toHaveBeenCalledWith("https://acme.example");
  });

  it("hides the empty list on a first run and says to add a Space", async () => {
    bridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".auth__hint")?.textContent).toBe(
        "Add the address of a Space you already run.",
      ),
    );
    expect(view.container.querySelector(".spacelist")).toBeNull();
    expect(view.container.querySelector(".desktop__divider")).toBeNull();
    // The address field is already out, and This computer sits under it.
    expect(field(view)).toBeTruthy();
    expect(view.container.querySelector(".desktop__choice")).toBeTruthy();
  });

  it("starts a Local Space without the Local Computer by default", async () => {
    const shell = bridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(view.container.querySelector(".desktop__choice")).toBeTruthy());

    flush(() => fireEvent.click(view.container.querySelector(".desktop__choice")!));
    await waitFor(() => expect(shell.chooseLocal).toHaveBeenCalledWith(false, false));
  });

  it("passes explicit consent for the Local Computer", async () => {
    const shell = bridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(view.container.querySelector(".desktop__consent")).toBeTruthy());

    flush(() => fireEvent.click(view.container.querySelector(".desktop__consent input")!));
    flush(() => fireEvent.click(view.container.querySelector(".desktop__choice")!));
    await waitFor(() => expect(shell.chooseLocal).toHaveBeenCalledWith(true, false));
  });

  it("starts isolated Hosted Computers only when their own checkbox is on", async () => {
    const shell = bridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelectorAll(".desktop__consent")).toHaveLength(2),
    );
    // The choice is the User's: it starts off, says what it needs, and stands
    // apart from the Local Computer's consent.
    const isolated = consentInput(view, t("desktop.isolated.title"));
    expect(isolated.checked).toBe(false);
    expect(isolated.closest(".desktop__consent")?.textContent).toContain(
      "Needs a Docker-compatible engine",
    );
    expect(consentInput(view, t("desktop.localComputer.title")).checked).toBe(false);

    flush(() => fireEvent.click(isolated));
    flush(() => fireEvent.click(view.container.querySelector(".desktop__choice")!));
    await waitFor(() => expect(shell.chooseLocal).toHaveBeenCalledWith(false, true));
    expect(consentInput(view, t("desktop.localComputer.title")).checked).toBe(false);
  });

  it.each(["darwin", "win32"] as const)(
    "says what the Local Computer is for on %s",
    async (platform) => {
      const shell = bridges([], platform);
      const view = render(() => <DesktopLauncher />);
      await waitFor(() =>
        expect(view.container.querySelector(".desktop__consent-note")).toBeTruthy(),
      );
      expect(view.container.querySelector(".desktop__consent-note")?.textContent).toBe(
        t("desktop.localComputer.hostedNote"),
      );
      const consent = view.container.querySelector<HTMLInputElement>(".desktop__consent input");
      expect(consent?.checked).toBe(false);

      // The note explains the consent; it does not make the choice for the User.
      flush(() => fireEvent.click(consent!));
      flush(() => fireEvent.click(view.container.querySelector(".desktop__choice")!));
      await waitFor(() => expect(shell.chooseLocal).toHaveBeenCalledWith(true, false));
    },
  );

  it("does not say a Local Space has no Hosted Computer on Linux", async () => {
    bridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(view.container.querySelector(".desktop__consent")).toBeTruthy());
    expect(view.container.querySelector(".desktop__consent-note")).toBeNull();
  });

  it("offers This computer while this computer has no Local Space, and not after", async () => {
    // A computer with no Local Space starts one from Here.
    bridges();
    const without = render(() => <DesktopLauncher />);
    await waitFor(() => expect(without.container.querySelector(".desktop__choice")).toBeTruthy());
    expect(without.container.querySelector(".desktop__consent")).toBeTruthy();
    cleanup();

    // Once a Local Space is saved it opens from the list, so a second This
    // computer action would only clear the consent the saved one made.
    bridges([local]);
    const withLocal = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(withLocal.container.querySelectorAll(".spacelist__open")).toHaveLength(1),
    );
    expect(withLocal.container.querySelector(".spacelist__group-title")).toBeNull();
    expect(withLocal.container.querySelector(".desktop__choice")).toBeNull();
    // The saved Local Space keeps a settings section instead of the start
    // action, so its Docker choice stays reachable after the first run.
    await waitFor(() => expect(withLocal.container.querySelector(".desktop__saved")).toBeTruthy());
  });

  it("changes a saved Local Space's isolated choice for the next start", async () => {
    const shell = bridges([local]);
    shell.localSettings.mockResolvedValue({ localComputer: false, isolatedComputers: true });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(view.container.querySelector(".desktop__saved")).toBeTruthy());

    // The saved choice is read back rather than guessed unchecked.
    const saved = consentInput(view, t("desktop.isolated.title"));
    expect(saved.checked).toBe(true);
    expect(view.container.querySelector(".desktop__saved")?.textContent).toContain("next time");
    // The note is explicit that the two backends keep separate files.
    expect(view.container.querySelector(".desktop__saved")?.textContent).toContain(
      "does not move files",
    );

    flush(() => fireEvent.click(saved));
    await waitFor(() => expect(shell.setIsolatedComputers).toHaveBeenCalledWith(false));
    expect(view.container.querySelector(".desktop__saved")?.textContent).toContain("next time");
  });

  it("connects a Space from an address it can read", async () => {
    const shell = bridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(field(view)).toBeTruthy());

    flush(() => fireEvent.input(field(view), { target: { value: "https://new.example" } }));
    flush(() => fireEvent.click(button(view, "Connect")));
    await waitFor(() => expect(shell.connectRemote).toHaveBeenCalledWith("https://new.example"));
  });

  it("refuses an address the page cannot read without calling the shell", async () => {
    const shell = bridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(field(view)).toBeTruthy());

    flush(() => fireEvent.input(field(view), { target: { value: "space.example" } }));
    flush(() => fireEvent.click(button(view, "Connect")));

    expect(shell.connectRemote).not.toHaveBeenCalled();
    expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
      "Enter a Space address such as https://space.example.com.",
    );
  });

  it("reports a refused local start", async () => {
    const shell = bridges();
    shell.chooseLocal.mockResolvedValue({ ok: false });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(view.container.querySelector(".desktop__choice")).toBeTruthy());

    flush(() => fireEvent.click(view.container.querySelector(".desktop__choice")!));
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "The local Space could not start. Check the desktop logs.",
      ),
    );
  });

  it("sends a browser window to the desktop app", () => {
    const view = render(() => <DesktopLauncher />);
    expect(view.container.querySelector(".banner")?.textContent).toBe(
      "Open Neha from the desktop app to choose a Space.",
    );
  });

  it("keeps the entry head on one line above a 440px card", () => {
    const view = render(() => <DesktopLauncher />);
    const head = view.container.querySelector(".launcher__head");
    expect(head?.querySelector(".brand__word")?.textContent).toBe("Neha");
    expect(head?.querySelector(".locale-switch")).toBeTruthy();
    expect([...(head?.children ?? [])]).toHaveLength(2);
    const headRule = findRules(".launcher__head", {
      path: "pages/desktop-launcher/ui/DesktopLauncher.css",
    })[0];
    if (!headRule) throw new Error("no .launcher__head rule");
    expect(declValue(headRule, "flex-wrap")).toBe("nowrap");
    const cardRule = findRules(".launcher__card", {
      path: "pages/desktop-launcher/ui/DesktopLauncher.css",
    })[0];
    if (!cardRule) throw new Error("no .launcher__card rule");
    expect(declValue(cardRule, "width")).toBe("min(100%, 440px)");
  });

  it("draws a failure as the danger banner rather than a grey box", async () => {
    const shell = bridges();
    shell.chooseLocal.mockResolvedValue({ ok: false });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() => expect(view.container.querySelector(".desktop__choice")).toBeTruthy());

    flush(() => fireEvent.click(view.container.querySelector(".desktop__choice")!));
    await waitFor(() =>
      expect(view.container.querySelector(".banner--error")?.textContent).toBe(
        "The local Space could not start. Check the desktop logs.",
      ),
    );
  });

  it("shares the desktop update foot on the trusted launcher", async () => {
    bridges();
    const updater: DesktopUpdaterBridge = {
      state: async () => ({
        status: "idle",
        currentVersion: "0.2.0",
        availableVersion: null,
        progress: 0,
        dismissedVersion: null,
        receiveBeta: false,
        manual: false,
        error: null,
        releaseUrl: "https://github.com/suraciii/neha/releases",
        supported: true,
        reason: null,
      }),
      check: async () => ({ ok: true }),
      download: async () => ({ ok: true }),
      setReceiveBeta: async () => ({ ok: true }),
      install: async () => ({ ok: true }),
      dismiss: async () => ({ ok: true }),
      openReleaseNotes: async () => ({ ok: true }),
      onChanged: () => () => {},
    };
    window.nehaUpdater = updater;
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop-update")?.textContent).toContain("Neha v0.2.0"),
    );
    expect(button(view, "Check for updates")).toBeTruthy();
  });

  it("hides Remote Access on a shell without the trusted bridge methods", async () => {
    bridges();
    const older = render(() => <DesktopLauncher />);
    await waitFor(() => expect(older.container.querySelector(".desktop__choice")).toBeTruthy());
    expect(older.container.querySelector(".desktop__remote-access")).toBeNull();
    expect(older.container.textContent).not.toContain("Remote access");
    cleanup();

    // A browser window has neither bridge, so it has no settings section.
    const browser = render(() => <DesktopLauncher />);
    expect(browser.container.querySelector(".desktop__remote-access")).toBeNull();
  });

  it("shows the Remote Access defaults the shell reports", async () => {
    remoteBridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    expect(
      (view.getByRole("switch", { name: "Enable Remote Access" }) as HTMLInputElement).checked,
    ).toBe(false);
    expect(
      (
        view.getByRole("switch", {
          name: "Keep this computer awake while Remote Access is on",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    const port = view.container.querySelector<HTMLInputElement>('input[name="remote_access_port"]');
    expect(port?.value).toBe("7337");
    const origin = view.container.querySelector<HTMLInputElement>(
      'input[name="remote_access_origin"]',
    );
    expect(origin?.placeholder).toBe("https://my-pc.tailnet.ts.net");
    expect(view.container.textContent).toContain(
      "Adds an external HTTPS origin beside the loopback origin",
    );
    expect(view.container.textContent).toContain("docs/remote-access.md");

    // Advanced stays folded until the reader asks for the trusted proxies.
    expect(view.container.querySelector('input[name="remote_access_proxies"]')).toBeNull();
    flush(() => fireEvent.click(button(view, "Advanced")));
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="remote_access_proxies"]')?.value,
    ).toBe("127.0.0.1,::1");
  });

  it("shows the shell's refusal to save verbatim", async () => {
    const shell = remoteBridges();
    shell.setRemoteAccess.mockResolvedValue({
      ok: false,
      message: "The external origin must be HTTPS.",
    });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".desktop__remote-access .banner--error")?.textContent,
      ).toBe("The external origin must be HTTPS."),
    );
  });

  it("reports a successful connection probe with its latency", async () => {
    const shell = remoteBridges();
    shell.testRemoteAccess.mockResolvedValue({ ok: true, latencyMs: 87.6 });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() =>
      fireEvent.input(
        view.container.querySelector<HTMLInputElement>('input[name="remote_access_origin"]')!,
        { target: { value: "https://pc.example" } },
      ),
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
    const shell = remoteBridges();
    shell.testRemoteAccess.mockResolvedValue({ ok: false, reason });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() => fireEvent.click(button(view, "Test connection")));
    await waitFor(() =>
      expect(
        view.container.querySelector(".desktop__remote-access [role='alert']")?.textContent,
      ).toBe(message),
    );
  });

  it("interpolates the port into every tunnel command and copies them", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    remoteBridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    const port = view.container.querySelector<HTMLInputElement>(
      'input[name="remote_access_port"]',
    )!;
    flush(() => fireEvent.input(port, { target: { value: "8123" } }));
    flush(() => fireEvent.click(button(view, "Run a tunnel")));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".command-snippet__code")).toHaveLength(4),
    );

    const commands = Array.from(
      view.container.querySelectorAll<HTMLElement>(".command-snippet__code"),
    ).map((node) => node.textContent ?? "");
    expect(commands[0]).toBe("http://127.0.0.1:8123");
    expect(commands[1]).toBe("tailscale serve --bg --https=443 http://127.0.0.1:8123");
    expect(commands[2]).toContain("ssh -N -T -o ExitOnForwardFailure=yes");
    expect(commands[2]).toContain("127.0.0.1:8123:127.0.0.1:8123");
    expect(commands[3]).toBe("cloudflared tunnel --url http://127.0.0.1:8123");

    const copies = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".command-snippet__copy"),
    );
    flush(() => fireEvent.click(copies[3]!));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("cloudflared tunnel --url http://127.0.0.1:8123"),
    );
  });

  it("saves the prevent-sleep choice with the rest of the form", async () => {
    const shell = remoteBridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    const preventSleep = view.getByRole("switch", {
      name: "Keep this computer awake while Remote Access is on",
    }) as HTMLInputElement;
    expect(preventSleep.checked).toBe(true);
    flush(() => fireEvent.click(preventSleep));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));

    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({
          enabled: false,
          port: 7337,
          preventSleep: false,
          trustedProxies: "127.0.0.1,::1",
        }),
      ),
    );
  });

  it("uses the returned view after a save and says the Local Space restarts", async () => {
    const shell = remoteBridges({ running: true });
    shell.setRemoteAccess.mockImplementation(async (config: RemoteAccessConfig) => ({
      ok: true,
      view: { ...shell.current, ...config, running: false, localOrigin: null },
    }));
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() => fireEvent.click(view.getByRole("switch", { name: "Enable Remote Access" })));
    flush(() =>
      fireEvent.input(
        view.container.querySelector<HTMLInputElement>('input[name="remote_access_origin"]')!,
        { target: { value: "https://pc.example" } },
      ),
    );
    flush(() => fireEvent.click(button(view, "Save Remote Access")));

    await waitFor(() =>
      expect(view.getByText("Applied; the Local Space is restarting.")).toBeTruthy(),
    );
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="remote_access_origin"]')?.value,
    ).toBe("https://pc.example");
    expect(shell.setRemoteAccess).toHaveBeenCalledWith(
      expect.objectContaining({ enabled: true, externalOrigin: "https://pc.example" }),
    );
  });

  it("keeps an explicitly empty trusted-proxy list after saving and reopening", async () => {
    const shell = remoteBridges();
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() => fireEvent.click(button(view, "Advanced")));
    const proxies = remoteField(view, "remote_access_proxies");
    flush(() => fireEvent.input(proxies, { target: { value: "" } }));
    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() =>
      expect(shell.setRemoteAccess).toHaveBeenCalledWith(
        expect.objectContaining({ trustedProxies: "" }),
      ),
    );
    // The returned view renders the empty list as it came back.
    expect(proxies.value).toBe("");

    // Reopening the launcher reads the saved empty list, not the default.
    cleanup();
    shell.remoteAccess.mockResolvedValue({ ...shell.current, trustedProxies: "" });
    const reopened = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(reopened.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(reopened, "Advanced")));
    const reopenedProxies = remoteField(reopened, "remote_access_proxies");
    expect(reopenedProxies.value).toBe("");

    // Changing another field saves the still-empty list verbatim.
    flush(() =>
      fireEvent.click(
        reopened.getByRole("switch", {
          name: "Keep this computer awake while Remote Access is on",
        }),
      ),
    );
    flush(() => fireEvent.click(button(reopened, "Save Remote Access")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledTimes(2));
    expect(shell.setRemoteAccess.mock.calls[1]?.[0]).toEqual(
      expect.objectContaining({ preventSleep: false, trustedProxies: "" }),
    );
  });

  it.each(["1023", "65536", "7337abc", ""])(
    "refuses the port %j without calling the shell",
    async (value) => {
      const shell = remoteBridges();
      const view = render(() => <DesktopLauncher />);
      await waitFor(() =>
        expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
      );

      const port = remoteField(view, "remote_access_port");
      flush(() => fireEvent.input(port, { target: { value } }));
      flush(() => fireEvent.click(button(view, "Save Remote Access")));

      await waitFor(() =>
        expect(
          view.container.querySelector(".desktop__remote-access .field__error")?.textContent,
        ).toBe("Enter a whole port number from 1024 to 65535."),
      );
      expect(shell.setRemoteAccess).not.toHaveBeenCalled();
      // The draft the reader typed is preserved for the fix.
      expect(port.value).toBe(value);
    },
  );

  it("shows a save warning and retries the same draft", async () => {
    const shell = remoteBridges();
    const warning = "Saved, but the Local Space did not come back.";
    shell.setRemoteAccess
      .mockResolvedValueOnce({ ok: true, view: shell.current, warning })
      .mockResolvedValueOnce({ ok: true, view: shell.current });
    const view = render(() => <DesktopLauncher />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
    );

    flush(() => fireEvent.click(button(view, "Save Remote Access")));
    await waitFor(() => expect(view.getByText(warning)).toBeTruthy());
    const saved = shell.setRemoteAccess.mock.calls[0]?.[0] as RemoteAccessConfig;

    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(shell.setRemoteAccess).toHaveBeenCalledTimes(2));
    expect(shell.setRemoteAccess.mock.calls[1]?.[0]).toEqual(saved);
    await waitFor(() => expect(view.queryByText(warning)).toBeNull());
  });

  it("focuses Remote Access when the shell opens the page for it", async () => {
    history.replaceState({}, "", "/?remote-access=1");
    const scroll = vi.fn();
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scroll as unknown as typeof Element.prototype.scrollIntoView;
    try {
      remoteBridges();
      const view = render(() => <DesktopLauncher />);
      await waitFor(() =>
        expect(view.container.querySelector(".desktop__remote-access")).toBeTruthy(),
      );
      await waitFor(() =>
        expect(document.activeElement?.classList.contains("desktop__remote-title")).toBe(true),
      );
      expect(scroll).toHaveBeenCalled();
    } finally {
      if (original) Element.prototype.scrollIntoView = original;
      else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
    }
  });
});
