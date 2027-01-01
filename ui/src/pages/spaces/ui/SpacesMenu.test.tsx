// The Spaces picker the desktop shell shows over a chip: the list it reads, the
// row actions it asks before taking, the address it refuses to send, and the
// keyboard that opens and closes it.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DesktopUpdaterBridge, RemoteLoginOutcome, SpaceEntry } from "@/shared/desktop";
import { setLocale, t } from "@/shared/i18n";
import SpacesMenu from "./SpacesMenu";

const spaces: SpaceEntry[] = [
  {
    key: "local",
    label: "This computer",
    host: "localhost",
    kind: "local",
    active: true,
    waiting: 0,
    online: true,
  },
  {
    key: "https://acme.example",
    label: "Acme",
    host: "acme.example",
    kind: "remote",
    active: false,
    waiting: 2,
    online: true,
  },
  {
    key: "https://old.example",
    label: "Old Space",
    host: "old.example",
    kind: "remote",
    active: false,
    waiting: 0,
    online: false,
  },
];

// The bridge the shell hands the picker.
function picker(listed: SpaceEntry[] = spaces) {
  const api = {
    list: vi.fn().mockResolvedValue({ spaces: listed, last: null }),
    open: vi.fn().mockResolvedValue(undefined),
    add: vi.fn().mockResolvedValue({ ok: true }),
    remove: vi.fn().mockResolvedValue({ ok: true }),
    rename: vi.fn().mockResolvedValue({ ok: true }),
    sync: vi.fn().mockResolvedValue({ ok: true, changed: true }),
    hostedRoot: vi.fn().mockResolvedValue("https://acme.example"),
    openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
    close: vi.fn(),
    onChanged: vi.fn(() => () => {}),
  };
  (window as Window).nehaSpaces = api;
  return api;
}

// The trusted launcher bridge the picker shares with the launcher page.
function launcher() {
  const chooseLocal = vi.fn().mockResolvedValue({ ok: true });
  const waitRemoteLogin = vi.fn<() => Promise<RemoteLoginOutcome>>();
  const cancelRemoteLogin = vi.fn<() => Promise<RemoteLoginOutcome>>();
  waitRemoteLogin.mockResolvedValue({ status: "approved" });
  cancelRemoteLogin.mockResolvedValue({ status: "cancelled" });
  (window as Window).nehaDesktop = {
    chooseLocal,
    connectRemote: vi.fn().mockResolvedValue({ ok: true }),
    waitRemoteLogin,
    cancelRemoteLogin,
    platform: "linux",
  };
  return { chooseLocal, waitRemoteLogin, cancelRemoteLogin };
}

function rows(view: ReturnType<typeof render>): HTMLButtonElement[] {
  return Array.from(view.container.querySelectorAll<HTMLButtonElement>(".spacelist__open"));
}

function action(view: ReturnType<typeof render>, label: string): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`);
  if (!found) throw new Error(`no ${label} action in the picker`);
  return found;
}

function button(view: ReturnType<typeof render>, text: string): HTMLButtonElement {
  const found = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the picker`);
  return found;
}

afterEach(() => {
  cleanup();
  delete (window as { nehaSpaces?: unknown }).nehaSpaces;
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  delete window.nehaUpdater;
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("the Spaces picker", () => {
  it("lists every Space and names the current one", async () => {
    picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    expect(rows(view).map((row) => row.querySelector(".spacelist__name")?.textContent)).toEqual([
      "This computer",
      "Acme",
      "Old Space",
    ]);
    expect(
      Array.from(view.container.querySelectorAll(".spacelist__group-title"), (title) =>
        title.textContent?.trim(),
      ),
    ).toEqual(["On this computer", "Hosted Spaces"]);
    // A local Space shows a quiet semantic subtitle instead of an internal
    // loopback hostname; remote Spaces show their host under the name.
    expect(rows(view)[0]?.querySelector(".spacelist__host")?.textContent).toBe("Local");
    expect(rows(view)[1]?.querySelector(".spacelist__host")?.textContent).toBe("acme.example");
    expect(rows(view)[1]?.querySelector(".spacelist__waiting")?.textContent).toBe("2 waiting");
    expect(rows(view)[2]?.querySelector(".spacelist__offline")?.textContent).toBe("Offline");
    // The current Space reads as the current one.
    expect(rows(view)[0]?.getAttribute("aria-current")).toBe("true");
    // The picker opens on its first row.
    await waitFor(() => expect(document.activeElement).toBe(rows(view)[0]));
  });

  it("marks the Spaces this computer serves in the picker", async () => {
    picker([
      { ...spaces[0]!, thisComputer: true, computerOnline: true },
      { ...spaces[1]!, thisComputer: true, computerOnline: true },
      { ...spaces[2]!, thisComputer: false },
    ]);
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    // The Local Space keeps its name and a quiet dot; the remote Space this
    // machine was added to names the relationship; the other stays unmarked.
    expect(rows(view)[0]?.querySelector(".spacelist__computer-label")).toBeNull();
    expect(rows(view)[0]?.querySelector(".spacelist__computer .sr-only")?.textContent).toBe(
      t("settings.computers.thisComputer"),
    );
    expect(rows(view)[1]?.querySelector(".spacelist__computer-label")?.textContent).toBe(
      t("settings.computers.thisComputer"),
    );
    expect(rows(view)[2]?.querySelector(".spacelist__computer")).toBeNull();
  });

  it("reports when a sync changed no Space", async () => {
    const api = picker();
    api.sync.mockResolvedValue({ ok: true, changed: false });
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    fireEvent.click(action(view, "Sync deployments"));
    await waitFor(() => expect(view.container.textContent).toContain("No new Spaces found."));
  });

  it("syncs every saved deployment from the header", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    fireEvent.click(action(view, "Sync deployments"));
    await waitFor(() => expect(api.sync).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(view.container.textContent).toContain("Spaces updated."));
  });

  it("localizes a sync refusal and a missing deployment root", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    await waitFor(() => expect(button(view, "Your Spaces")).toBeTruthy());

    const rawSync = "could not read the deployments";
    // The shell has no sync-specific refusal code; an unknown code from a
    // newer shell still falls back to the localized sync message.
    api.sync.mockResolvedValueOnce({ ok: false, code: "spaces.sync.unknown", message: rawSync });
    flush(() => fireEvent.click(action(view, "Sync deployments")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.sync.failed"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawSync);

    api.sync.mockResolvedValueOnce({ ok: false, message: rawSync });
    flush(() => fireEvent.click(action(view, "Sync deployments")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.sync.failed"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawSync);

    const rawRoot = "this app has no deployment root";
    api.openYourSpaces.mockResolvedValueOnce({
      ok: false,
      code: "spaces.root.missing",
      message: rawRoot,
    });
    flush(() => fireEvent.click(button(view, "Your Spaces")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.root.missing"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawRoot);

    api.openYourSpaces.mockResolvedValueOnce({ ok: false, message: rawRoot });
    flush(() => fireEvent.click(button(view, "Your Spaces")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.add.yourSpacesFailed"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawRoot);
  });

  it("does not add a group heading when only Hosted Spaces are saved", async () => {
    picker(spaces.filter((space) => space.kind === "remote"));
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(2));

    expect(view.container.querySelector(".spacelist__group-title")).toBeNull();
    expect(rows(view).map((row) => row.querySelector(".spacelist__name")?.textContent)).toEqual([
      "Acme",
      "Old Space",
    ]);
  });

  it("closes on Escape", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(api.close).toHaveBeenCalledTimes(1);
  });

  it.each(["pointerDown", "touchStart", "mouseDown"] as const)(
    "closes when %s lands on the transparent backdrop outside the panel, not inside it",
    async (eventName) => {
      const api = picker();
      const view = render(() => <SpacesMenu />);
      await waitFor(() => expect(rows(view)).toHaveLength(3));

      const panel = view.container.querySelector<HTMLElement>(".spaces");
      const backdrop = view.container.querySelector<HTMLElement>(".spaces-backdrop");
      if (!panel || !backdrop) throw new Error("missing spaces backdrop or panel");

      flush(() => fireEvent[eventName](panel));
      expect(api.close).not.toHaveBeenCalled();

      flush(() => fireEvent[eventName](backdrop));
      expect(api.close).toHaveBeenCalledTimes(1);
      flush(() => fireEvent.click(backdrop));
      expect(api.close).toHaveBeenCalledTimes(1);
    },
  );

  it("keeps the picker open when a drag from the add input releases on the backdrop", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    const backdrop = view.container.firstElementChild as HTMLElement | null;
    if (!field || !backdrop) throw new Error("missing add input or spaces backdrop");
    flush(() => fireEvent.pointerDown(field));
    flush(() => fireEvent.mouseDown(field));
    flush(() => fireEvent.click(backdrop));
    expect(api.close).not.toHaveBeenCalled();
  });

  it("still closes with Escape after a backdrop dismissal when the page stays mounted", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    const backdrop = view.container.firstElementChild as HTMLElement | null;
    if (!backdrop) throw new Error("missing spaces backdrop");
    flush(() => fireEvent.pointerDown(backdrop));
    expect(api.close).toHaveBeenCalledTimes(1);
    await new Promise((resolve) => setTimeout(resolve, 60));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(api.close).toHaveBeenCalledTimes(2);
  });

  it("tracks panel position updates pushed from the desktop shell", async () => {
    let pushLayout:
      | ((layout: { x: number; y: number; width: number; height: number }) => void)
      | null = null;
    const api = {
      ...picker(),
      onLayout: vi.fn((cb) => {
        pushLayout = cb;
        return () => {};
      }),
    };
    (window as Window).nehaSpaces = api;
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => pushLayout?.({ x: 48, y: 54, width: 320, height: 420 }));
    const panel = view.container.querySelector<HTMLElement>(".spaces");
    expect(panel?.style.left).toBe("48px");
    expect(panel?.style.top).toBe("54px");
    expect(panel?.style.width).toBe("320px");
    expect(panel?.style.maxHeight).toBe("420px");
  });

  it("moves between rows with the arrow keys and opens the row it lands on", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.keyDown(rows(view)[0]!, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(rows(view)[1]);
    flush(() => fireEvent.keyDown(rows(view)[1]!, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(rows(view)[2]);
    flush(() => fireEvent.keyDown(rows(view)[2]!, { key: "ArrowUp" }));
    expect(document.activeElement).toBe(rows(view)[1]);

    // The row is a button, so Enter and Space are its own press.
    flush(() => fireEvent.click(rows(view)[1]!));
    expect(api.open).toHaveBeenCalledWith("https://acme.example");
  });

  it("asks before removing a Space, and says what Remove leaves alone", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(action(view, "Remove Acme")));
    // The first press only arms the row: nothing is removed yet.
    expect(api.remove).not.toHaveBeenCalled();
    const confirm = view.container.querySelector(".inline-confirm");
    expect(confirm?.querySelector(".inline-confirm__hint")?.textContent).toBe(
      "Remove Acme from this app? This stops this Space's Local Computer and forgets its local pairing, removes the Space from this app, and signs this computer out when the Space answers. It does not leave or delete the Space.",
    );
    const cancel = confirm?.querySelector<HTMLButtonElement>(
      ".inline-confirm__actions .btn--quiet",
    );
    expect(cancel?.textContent).toBe("Cancel");
    // The confirmation takes the keyboard, and Escape gives it back to the row.
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    flush(() => fireEvent.keyDown(cancel!, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".inline-confirm")).toBeNull());
    await waitFor(() =>
      expect((document.activeElement as HTMLElement).classList.contains("spacelist__open")).toBe(
        true,
      ),
    );
    flush(() => fireEvent.click(action(view, "Remove Acme")));

    flush(() => fireEvent.click(button(view, "Remove from this app")));
    await waitFor(() => expect(api.remove).toHaveBeenCalledWith("https://acme.example"));
    // The row leaves with the answer.
    await waitFor(() => expect(rows(view)).toHaveLength(2));
  });

  it("offers neither Rename nor Remove on the Local Space", async () => {
    picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    // The Local Space is this app's own: its row only opens it.
    const localRow = rows(view)[0]!.parentElement!;
    expect(localRow.querySelector(".spacelist__actions")).toBeNull();
    expect(localRow.querySelector('[aria-label="Rename This computer"]')).toBeNull();
    expect(localRow.querySelector('[aria-label="Remove This computer"]')).toBeNull();
    // A Hosted Space still carries both actions.
    expect(rows(view)[1]!.parentElement!.querySelector(".spacelist__actions")).toBeTruthy();
    expect(action(view, "Rename Acme")).toBeTruthy();
  });

  it("renames a Space in the row it names", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(action(view, "Rename Acme")));
    const field = view.container.querySelector<HTMLInputElement>(".spacelist__rename-input");
    expect(field?.value).toBe("Acme");
    expect(document.activeElement).toBe(field);

    flush(() => fireEvent.input(field!, { target: { value: "Acme Studio" } }));
    flush(() => fireEvent.click(action(view, "Save name")));
    await waitFor(() =>
      expect(api.rename).toHaveBeenCalledWith("https://acme.example", "Acme Studio"),
    );
    await waitFor(() =>
      expect(rows(view)[1]?.querySelector(".spacelist__name")?.textContent).toBe("Acme Studio"),
    );
  });

  it("localizes rename and remove refusals and falls back for an older shell", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    // Rename: a known code names its copy; an older shell's sentence never shows.
    const rawRename = "the name could not be saved";
    api.rename.mockResolvedValueOnce({
      ok: false,
      code: "spaces.rename.local",
      message: rawRename,
    });
    flush(() => fireEvent.click(action(view, "Rename Acme")));
    const field = view.container.querySelector<HTMLInputElement>(".spacelist__rename-input");
    flush(() => fireEvent.input(field!, { target: { value: "Acme Studio" } }));
    flush(() => fireEvent.click(action(view, "Save name")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.rename.local"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawRename);

    api.rename.mockResolvedValueOnce({ ok: false, message: rawRename });
    flush(() => fireEvent.click(action(view, "Save name")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.rename.failed"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawRename);
    flush(() => fireEvent.keyDown(field!, { key: "Escape" }));
    await waitFor(() =>
      expect(view.container.querySelector(".spacelist__rename-input")).toBeNull(),
    );

    // Remove: a cleanup failure keeps its exact code, an older shell its fallback.
    const rawRemove = "the pairing table could not be cleaned up";
    api.remove.mockResolvedValueOnce({
      ok: false,
      code: "spaces.remove.cleanup_failed",
      message: rawRemove,
    });
    flush(() => fireEvent.click(action(view, "Remove Acme")));
    flush(() => fireEvent.click(button(view, "Remove from this app")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.remove.cleanupFailed"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawRemove);
    expect(view.container.querySelectorAll(".spacelist__row")).toHaveLength(3);

    api.remove.mockResolvedValueOnce({ ok: false, message: rawRemove });
    flush(() => fireEvent.click(button(view, "Remove from this app")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.remove.failed"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawRemove);
  });

  it("cancels only the row edit on Escape, not the picker", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(action(view, "Rename Acme")));
    const field = view.container.querySelector<HTMLInputElement>(".spacelist__rename-input");
    expect(field).toBeTruthy();

    flush(() => fireEvent.keyDown(field!, { key: "Escape" }));
    await waitFor(() =>
      expect(view.container.querySelector(".spacelist__rename-input")).toBeNull(),
    );
    // The edit is gone, the Space keeps its name, and the window stays open.
    expect(api.rename).not.toHaveBeenCalled();
    expect(api.close).not.toHaveBeenCalled();
    expect(rows(view)[1]?.querySelector(".spacelist__name")?.textContent).toBe("Acme");

    // With no edit in the way, Escape still closes the picker.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(api.close).toHaveBeenCalledTimes(1);
  });

  it("does not send an address the page cannot read", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    expect(field).toBeTruthy();
    flush(() => fireEvent.input(field!, { target: { value: "not an address" } }));
    flush(() => fireEvent.click(button(view, "Connect")));

    expect(api.add).not.toHaveBeenCalled();
    expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
      "Enter a Space address, a direct connect code, or a link the Space served.",
    );
  });

  it("adds a Space from a readable address", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    expect(view.container.querySelector(".field__hint")?.textContent).toBe(
      "Paste a Space address, a direct connect code, or a link that Space served. To join another Space on a multi-Space deployment, use Your Spaces below.",
    );
    flush(() => fireEvent.input(field!, { target: { value: "https://new.example" } }));
    flush(() => fireEvent.click(button(view, "Connect")));

    await waitFor(() => expect(api.add).toHaveBeenCalledWith("https://new.example"));
  });

  it("adds a direct Space from a connect code or a link carrying #p2p=", async () => {
    const api = picker();
    const code = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
    const link = `https://space.example.com/#p2p=${encodeURIComponent(code)}`;
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = () => view.container.querySelector<HTMLInputElement>('input[name="space_url"]')!;
    flush(() => fireEvent.input(field(), { target: { value: ` ${code} ` } }));
    flush(() => fireEvent.click(button(view, "Connect")));
    await waitFor(() => expect(api.add).toHaveBeenCalledWith(code));

    await waitFor(() => expect(button(view, "Add a Space…")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Add a Space…")));
    await waitFor(() => expect(field()).toBeTruthy());
    flush(() => fireEvent.input(field(), { target: { value: link } }));
    flush(() => fireEvent.click(button(view, "Connect")));
    await waitFor(() => expect(api.add).toHaveBeenLastCalledWith(link));
  });

  it("localizes add and local-start refusals and falls back for an older shell", async () => {
    const api = picker(spaces.filter((space) => space.kind !== "local"));
    const shell = launcher();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(2));

    // Add: a browser-open refusal maps to its code; an older shell falls back.
    const rawAdd = "the browser did not open";
    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    flush(() => fireEvent.input(field!, { target: { value: "https://new.example" } }));
    api.add.mockResolvedValueOnce({
      ok: false,
      code: "spaces.add.browser_failed",
      message: rawAdd,
    });
    flush(() => fireEvent.click(button(view, "Connect")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__add [role='alert']")?.textContent).toBe(
        t("spaces.add.browserFailed"),
      ),
    );
    expect(view.container.querySelector(".spaces__add [role='alert']")?.textContent).not.toContain(
      rawAdd,
    );

    api.add.mockResolvedValueOnce({ ok: false, message: rawAdd });
    flush(() => fireEvent.click(button(view, "Connect")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__add [role='alert']")?.textContent).toBe(
        t("spaces.add.failed"),
      ),
    );
    expect(view.container.querySelector(".spaces__add [role='alert']")?.textContent).not.toContain(
      rawAdd,
    );

    // The local start: a known code and an older shell both stay localized.
    const rawStart = "the child exited before listening";
    shell.chooseLocal.mockResolvedValueOnce({
      ok: false,
      code: "local.start_failed",
      message: rawStart,
    });
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>(".spaces__local")!),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("desktop.error.local"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawStart);

    shell.chooseLocal.mockResolvedValueOnce({ ok: false, message: rawStart });
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>(".spaces__local")!),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("desktop.error.local"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain(rawStart);
  });

  it.each(["close", "backdrop", "Escape"] as const)(
    "cancels a late browser wait when %s closes the picker during the Space add",
    async (way) => {
      const api = picker();
      let resolveAdd!: (result: { ok: false; waiting: true; host: string }) => void;
      api.add.mockImplementation(
        () =>
          new Promise((resolve) => {
            resolveAdd = resolve;
          }),
      );
      const shell = launcher();
      const view = render(() => <SpacesMenu />);
      await waitFor(() => expect(rows(view)).toHaveLength(3));

      flush(() => fireEvent.click(button(view, "Add a Space…")));
      const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
      if (!field) throw new Error("no Space address field in the picker");
      flush(() => fireEvent.input(field, { target: { value: "https://acme.example" } }));
      flush(() => fireEvent.click(button(view, "Connect")));
      await waitFor(() => expect(api.add).toHaveBeenCalledWith("https://acme.example"));

      if (way === "close") {
        flush(() => fireEvent.click(action(view, t("spaces.close"))));
      } else if (way === "backdrop") {
        const backdrop = view.container.querySelector<HTMLElement>(".spaces-backdrop");
        if (!backdrop) throw new Error("missing spaces backdrop");
        flush(() => fireEvent.pointerDown(backdrop));
      } else {
        flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      }
      expect(api.close).toHaveBeenCalledTimes(1);
      field.blur();

      resolveAdd({ ok: false, waiting: true, host: "acme.example" });
      await waitFor(() => expect(shell.cancelRemoteLogin).toHaveBeenCalledTimes(1));
      expect(view.container.querySelector(".spaces__waiting")).toBeNull();
      expect(shell.waitRemoteLogin).not.toHaveBeenCalled();
      expect(document.activeElement).not.toBe(field);
    },
  );

  it("waits in the browser for a remote Space sign-in and keeps the address on Escape", async () => {
    const api = picker();
    api.add.mockResolvedValue({ ok: false, waiting: true, host: "acme.example" });
    let resolveWait!: (outcome: RemoteLoginOutcome) => void;
    const wait = new Promise<RemoteLoginOutcome>((resolve) => {
      resolveWait = resolve;
    });
    const shell = launcher();
    shell.waitRemoteLogin.mockImplementation(() => wait);
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    flush(() => fireEvent.input(field!, { target: { value: "https://acme.example" } }));
    flush(() => fireEvent.click(button(view, "Connect")));

    await waitFor(() =>
      expect(view.container.querySelector(".spaces__waiting")?.textContent).toBe(
        "Continue in your browser",
      ),
    );
    expect(view.container.querySelector(".spaces__waiting-host")?.textContent).toBe("acme.example");
    expect(view.container.querySelector(".spaces__waiting-hint")?.textContent).toBe(
      t("spaces.add.waitingHint"),
    );
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Cancel")));
    expect(api.add).toHaveBeenCalledWith("https://acme.example");
    expect(api.close).not.toHaveBeenCalled();

    // The first Escape cancels only the browser wait and keeps the address.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".spaces__waiting")).toBeNull());
    expect(shell.cancelRemoteLogin).toHaveBeenCalledTimes(1);
    expect(api.close).not.toHaveBeenCalled();
    expect(view.container.querySelector<HTMLInputElement>('input[name="space_url"]')?.value).toBe(
      "https://acme.example",
    );

    // A late refusal from the cancelled wait must not return as an error.
    resolveWait({ status: "denied" });
    await waitFor(() => expect(shell.waitRemoteLogin).toHaveBeenCalledTimes(1));
    await Promise.resolve();
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
  });

  it("reports a refused browser sign-in in the picker", async () => {
    const api = picker();
    api.add.mockResolvedValue({ ok: false, waiting: true, host: "acme.example" });
    const shell = launcher();
    shell.waitRemoteLogin.mockResolvedValue({ status: "denied" });
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    flush(() => fireEvent.input(field!, { target: { value: "https://acme.example" } }));
    flush(() => fireEvent.click(button(view, "Connect")));

    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "That sign-in was declined. Connect again to retry.",
      ),
    );
    expect(view.container.querySelector(".spaces__waiting")).toBeNull();
    expect(view.container.querySelector<HTMLInputElement>('input[name="space_url"]')?.value).toBe(
      "https://acme.example",
    );
  });

  it("leaves an approved browser sign-in for the shell to open", async () => {
    const api = picker();
    api.add.mockResolvedValue({ ok: false, waiting: true, host: "acme.example" });
    const shell = launcher();
    shell.waitRemoteLogin.mockResolvedValue({ status: "approved" });
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    flush(() => fireEvent.input(field!, { target: { value: "https://acme.example" } }));
    flush(() => fireEvent.click(button(view, "Connect")));

    await waitFor(() =>
      expect(view.container.querySelector(".spaces__waiting")?.textContent).toBe(
        "Continue in your browser",
      ),
    );
    await Promise.resolve();
    expect(shell.cancelRemoteLogin).not.toHaveBeenCalled();
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
  });

  it("cancels an open browser wait when the picker closes", async () => {
    const api = picker();
    api.add.mockResolvedValue({ ok: false, waiting: true, host: "acme.example" });
    const shell = launcher();
    shell.waitRemoteLogin.mockImplementation(() => new Promise(() => {}));
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Add a Space…")));
    const field = view.container.querySelector<HTMLInputElement>('input[name="space_url"]');
    flush(() => fireEvent.input(field!, { target: { value: "https://acme.example" } }));
    flush(() => fireEvent.click(button(view, "Connect")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__waiting")?.textContent).toBe(
        "Continue in your browser",
      ),
    );

    flush(() => fireEvent.click(action(view, t("spaces.close"))));
    expect(api.close).toHaveBeenCalledTimes(1);
    expect(shell.cancelRemoteLogin).toHaveBeenCalledTimes(1);
  });

  it("shares the desktop update foot on the trusted picker", async () => {
    picker();
    const updater: DesktopUpdaterBridge = {
      state: async () => ({
        status: "ready",
        currentVersion: "0.2.0",
        availableVersion: "0.2.1",
        progress: 100,
        dismissedVersion: null,
        receiveBeta: false,
        autoInstall: false,
        autoInstallFailedVersion: null,
        autoInstallBlockedReason: null,
        manual: true,
        error: null,
        releaseUrl: "https://github.com/suraciii/neha/releases/tag/v0.2.1",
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
    const view = render(() => <SpacesMenu />);
    await waitFor(() =>
      expect(view.container.querySelector(".desktop-update")?.textContent).toContain(
        "Neha v0.2.1 is ready",
      ),
    );
  });

  it("opens Your Spaces when the shell knows a deployment root", async () => {
    const api = picker();
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    await waitFor(() => expect(button(view, "Your Spaces")).toBeTruthy());

    flush(() => fireEvent.click(button(view, "Your Spaces")));
    await waitFor(() => expect(api.openYourSpaces).toHaveBeenCalledTimes(1));
  });

  it("reports when Your Spaces cannot open", async () => {
    const api = picker();
    api.openYourSpaces.mockResolvedValue({ ok: false, message: "nope" });
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    await waitFor(() => expect(button(view, "Your Spaces")).toBeTruthy());

    flush(() => fireEvent.click(button(view, "Your Spaces")));
    await waitFor(() =>
      expect(view.container.querySelector(".spaces__error")?.textContent).toBe(
        t("spaces.add.yourSpacesFailed"),
      ),
    );
    expect(view.container.querySelector(".spaces__error")?.textContent).not.toContain("nope");
  });

  it("hides Your Spaces when the shell knows no deployment root", async () => {
    const api = picker();
    api.hostedRoot.mockResolvedValue(null);
    const view = render(() => <SpacesMenu />);
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    await waitFor(() => expect(api.hostedRoot).toHaveBeenCalledTimes(1));

    expect(view.queryByRole("button", { name: "Your Spaces" })).toBeNull();
  });

  it("says when the page is not the shell's picker", () => {
    const view = render(() => <SpacesMenu />);
    expect(view.container.querySelector(".spaces__note")?.textContent).toBe(
      "Open Neha from the desktop app to choose a Space.",
    );
  });
});
