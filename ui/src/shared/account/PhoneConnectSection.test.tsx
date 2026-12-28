import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import PhoneConnectSection from "./PhoneConnectSection";

const config: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: "https://space.test",
  registration_mode: "invite_only",
  default_space_quota: 0,
  email_otp_enabled: false,
  domain: "space.test",
  password_login: true,
  external_providers: [],
  deployment_mode: "local",
  external_origin: "https://phone.space.test",
  connect_enabled: true,
  account: null,
};

const local: DeploymentConfig = { ...config, external_origin: "https://phone.space.test" };
// A self-hosted Space started with `--direct` and no web address: the direct
// code is its only pairing.
const directOnly: DeploymentConfig = {
  ...config,
  external_origin: undefined,
  connect_enabled: false,
  direct_access: true,
};
const DIRECT_CODE =
  "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAAAAAAAAAGMBBAoAAAIE0g";
const paired = {
  nonce: "nonce-1",
  connect_url: "https://phone.space.test/connect?pair=nonce-1",
  expires_in: 300,
};
const directPair = { code: DIRECT_CODE, expires_in: 600, pair_id: "pair-1" };

const approval: { account: HostAccount; already_bound: boolean } = {
  account: {
    id: "a1",
    email: null,
    username: "ada",
    email_verified: false,
    display_name: "Ada",
    is_operator: false,
    space_quota: 0,
    status: "active",
    created_at: 0,
  },
  already_bound: false,
};

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  Reflect.deleteProperty(navigator, "clipboard");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("PhoneConnectSection", () => {
  it("renders nothing on a multi-Space or older answer", () => {
    const multi = render(() => (
      <PhoneConnectSection
        deployment={{
          ...config,
          deployment_mode: "standalone",
          address_mode: "subdomain",
          external_origin: undefined,
          connect_enabled: false,
        }}
      />
    ));
    expect(multi.container.textContent).toBe("");
    cleanup();

    const older = render(() => (
      <PhoneConnectSection
        deployment={{ ...config, deployment_mode: undefined, connect_enabled: undefined }}
      />
    ));
    expect(older.container.textContent).toBe("");
    cleanup();

    const unknown = render(() => <PhoneConnectSection deployment={null} />);
    expect(unknown.container.textContent).toBe("");
  });

  it("falls back to the CLI hint without the desktop bridge", () => {
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...config, external_origin: undefined, connect_enabled: false }}
      />
    ));

    expect(view.getByText(/Remote access is off/)).toBeTruthy();
    expect(view.container.textContent).toContain("neha serve --domain <host>");
    expect(view.container.textContent).toContain("neha serve --relay <url>");
    expect(view.container.textContent).not.toContain("Chat on WeChat or Telegram");
    expect(view.queryByRole("button", { name: /Connect phone/ })).toBeNull();
  });

  it("opens Remote Access settings from the Local Space desktop hint", async () => {
    const openRemoteAccess = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { nehaDesktop: unknown }).nehaDesktop = {
      openSpaces: vi.fn(),
      isLocalSpace: true,
      spaceOpenRemoteAccess: openRemoteAccess,
    };
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...config, external_origin: undefined, connect_enabled: false }}
      />
    ));

    expect(view.getByText(/Remote access is off/)).toBeTruthy();
    expect(view.container.textContent).not.toContain("neha serve --domain");
    expect(view.getByText(/Open Remote Access settings and turn it on/)).toBeTruthy();
    const button = view.getByRole("button", { name: "Open Remote Access settings" });
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(openRemoteAccess).toHaveBeenCalledOnce());
  });

  it("keeps the old CLI hint when an older desktop bridge has no settings opener", () => {
    (window as unknown as { nehaDesktop: unknown }).nehaDesktop = {
      openSpaces: vi.fn(),
      isLocalSpace: true,
    };
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...config, external_origin: undefined, connect_enabled: false }}
      />
    ));

    expect(view.container.textContent).toContain("neha serve --domain <host>");
    expect(view.container.textContent).toContain("neha serve --relay <url>");
    expect(view.queryByRole("button", { name: "Open Remote Access settings" })).toBeNull();
  });

  it("does not offer the settings button for another computer's Space", () => {
    const openRemoteAccess = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { nehaDesktop: unknown }).nehaDesktop = {
      openSpaces: vi.fn(),
      isLocalSpace: false,
      spaceOpenRemoteAccess: openRemoteAccess,
    };
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...config, external_origin: undefined, connect_enabled: false }}
      />
    ));

    expect(view.getByText(/Remote access is off/)).toBeTruthy();
    expect(view.container.textContent).toContain("neha serve --domain <host>");
    expect(view.container.textContent).toContain("neha serve --relay <url>");
    expect(view.queryByRole("button", { name: "Open Remote Access settings" })).toBeNull();
    expect(openRemoteAccess).not.toHaveBeenCalled();
  });

  it("offers the QR entry on a Hosted single-Space deployment", () => {
    const view = render(() => (
      <PhoneConnectSection
        deployment={{
          ...config,
          deployment_mode: "standalone",
          external_origin: undefined,
          connect_enabled: true,
        }}
      />
    ));

    expect(view.getByRole("button", { name: /Connect phone/ })).toBeTruthy();
    expect(view.queryByText(/Remote access is off/)).toBeNull();
  });

  it("offers the normal entry on a direct-only Space instead of the off fold", () => {
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    expect(view.getByRole("button", { name: /Connect phone/ })).toBeTruthy();
    expect(view.getByText(/Scan the code with the Neha app on your phone/)).toBeTruthy();
    expect(view.queryByText(/Remote access is off/)).toBeNull();
    expect(view.container.querySelector("details")).toBeNull();
  });

  it("closes the web pairing before opening Channels", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    vi.spyOn(api, "connectPairState").mockResolvedValue({ state: "idle", expires_in: 300 });
    const [open, setOpen] = createSignal(false);
    const events: string[] = [];
    const view = render(() => (
      <PhoneConnectSection
        deployment={local}
        open={open()}
        onOpenChange={(next) => {
          events.push(next ? "open" : "close");
          setOpen(next);
        }}
        onOpenChannels={() => events.push("channels")}
      />
    ));

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: "Chat on WeChat or Telegram" })),
    );

    expect(events).toEqual(["open", "close", "channels"]);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("offers the same shortcut beside a direct connection code", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    vi.spyOn(api, "directPairState").mockResolvedValue({ state: "waiting", expires_in: 590 });
    const onOpenChannels = vi.fn();
    const view = render(() => (
      <PhoneConnectSection deployment={directOnly} onOpenChannels={onOpenChannels} />
    ));

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: "Chat on WeChat or Telegram" })),
    );

    expect(onOpenChannels).toHaveBeenCalledOnce();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("offers the shortcut from the Local Remote Access fallback", () => {
    const onOpenChannels = vi.fn();
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...config, external_origin: undefined, connect_enabled: false }}
        onOpenChannels={onOpenChannels}
      />
    ));

    const summary = view.container.querySelector("summary");
    if (!summary) throw new Error("no Remote Access fallback disclosure");
    flush(() => fireEvent.click(summary));
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: "Chat on WeChat or Telegram" })),
    );
    expect(onOpenChannels).toHaveBeenCalledOnce();
  });

  it("falls back to the off fold when neither web nor direct access is available", () => {
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...directOnly, direct_access: false, connect_enabled: false }}
      />
    ));

    expect(view.getByText(/Remote access is off/)).toBeTruthy();
    expect(view.queryByRole("button", { name: /Connect phone/ })).toBeNull();
  });

  it("mints one direct code, copies it, and follows it to connected", async () => {
    vi.useFakeTimers();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const mint = vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    const webPair = vi.spyOn(api, "connectPair");
    const state = vi
      .spyOn(api, "directPairState")
      .mockResolvedValueOnce({ state: "waiting", expires_in: 480 })
      .mockResolvedValue({ state: "paired", expires_in: 0 });
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(mint).toHaveBeenCalledOnce();
    expect(mint).toHaveBeenCalledWith(false);
    // No web origin exists, so the web pairing is never asked for one.
    expect(webPair).not.toHaveBeenCalled();
    const qr = screen.getByRole("img", { name: "Direct connection code" });
    expect(qr.closest(".phone-connect__qr")).toBeTruthy();
    expect(
      screen.getByText("Scan with the Neha app on your phone or another computer."),
    ).toBeTruthy();
    expect(screen.getByText("This code works once and expires in 10 minutes.")).toBeTruthy();
    // The code is the thing to copy: not a link, and the typed eight-character
    // approval of the web pairing has no place here.
    expect(screen.getByText(DIRECT_CODE)).toBeTruthy();
    expect(screen.queryByText(/https:\/\/phone\.space\.test/)).toBeNull();
    expect(screen.queryByLabelText("Or type the code from the phone")).toBeNull();
    expect(screen.queryByText("Can't scan?")).toBeNull();
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();

    const copy = screen.getByRole("button", { name: "Copy connection code" });
    fireEvent.click(copy);
    await vi.advanceTimersByTimeAsync(0);
    expect(writeText).toHaveBeenCalledWith(DIRECT_CODE);
    expect(copy.getAttribute("aria-label")).toBe("Connection code copied");

    // The state is read on the same cadence as the web pairing.
    expect(state).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(2_000);
    expect(state).toHaveBeenCalledWith("pair-1");
    expect(screen.getByText(DIRECT_CODE)).toBeTruthy();

    await vi.advanceTimersByTimeAsync(2_000);
    expect(screen.getByText("Device connected")).toBeTruthy();
    expect(screen.getByText("It can now open this Space from the Neha app.")).toBeTruthy();
    // A redeemed code is spent: it leaves the view and nothing polls again.
    expect(screen.queryByText(DIRECT_CODE)).toBeNull();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(state).toHaveBeenCalledTimes(2);
  });

  it("folds the Android installer under a direct code, and leaves it out when downloads are off", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    vi.spyOn(api, "directPairState").mockResolvedValue({ state: "waiting", expires_in: 480 });
    const downloads = {
      source: "hosted" as const,
      android_qr_url: "https://phone.space.test/downloads/android",
      android_apk: "https://phone.space.test/downloads/Neha-2026.12.1-release.apk",
    };
    const view = render(() => (
      <PhoneConnectSection deployment={{ ...directOnly, client_downloads: downloads }} />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    // The pairing code stays the first thing to scan; the installer waits folded.
    const fold = screen
      .getByText("No Android app yet? Scan to download", { selector: ".disclosure__summary" })
      .closest("details");
    if (!(fold instanceof HTMLDetailsElement)) throw new Error("no installer fold");
    expect(fold.open).toBe(false);
    expect(fold.previousElementSibling?.classList.contains("phone-connect__qr")).toBe(true);
    fireEvent.click(fold.querySelector("summary") as HTMLElement);
    flush();
    expect(fold.open).toBe(true);
    const download = screen.getByRole("img", { name: "Scan to download the Android app" });
    expect(download.closest(".phone-connect__fallback-body")).toBeTruthy();
    // The compact redirect is the one address a phone can always reach.
    const link = screen.getByRole("link", { name: "Download the Android app" });
    expect(link.getAttribute("href")).toBe("https://phone.space.test/downloads/android");
    expect(link.getAttribute("target")).toBeNull();
    expect(screen.getByRole("img", { name: "Direct connection code" })).toBeTruthy();
    cleanup();

    vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    vi.spyOn(api, "directPairState").mockResolvedValue({ state: "waiting", expires_in: 480 });
    const off = render(() => (
      <PhoneConnectSection
        deployment={{ ...directOnly, client_downloads: downloads, client_downloads_disabled: true }}
      />
    ));
    flush(() => fireEvent.click(off.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(screen.getByRole("img", { name: "Direct connection code" })).toBeTruthy();
    expect(
      screen.queryByText("No Android app yet? Scan to download", {
        selector: ".disclosure__summary",
      }),
    ).toBeNull();
    expect(screen.queryByRole("link", { name: "Download the Android app" })).toBeNull();
    expect(screen.queryByText("Scan to download the Android app")).toBeNull();
  });

  it("folds the Android installer and the Home Screen step under the web pairing code", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    const apk = "https://phone.space.test/downloads/Neha-2026.12.1-release.apk";
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...local, client_downloads: { source: "hosted", android_apk: apk } }}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    // The web scan stays the main path; the installer and the iOS step sit
    // quietly under it, after the typed-code fold.
    expect(screen.getByRole("img", { name: "Connection QR code" })).toBeTruthy();
    expect(screen.getByText("Add this page to your Home Screen in Safari.")).toBeTruthy();
    const fold = screen
      .getByText("Download the Android app", { selector: ".disclosure__summary" })
      .closest("details");
    if (!(fold instanceof HTMLDetailsElement)) throw new Error("no installer fold");
    expect(fold.open).toBe(false);
    expect(screen.getByText("Can't scan?").closest("details")?.compareDocumentPosition(fold)).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    // The iPhone step sits outside the installer fold: it is about the other
    // phone the reader may hold, and does not need an Android installer.
    expect(
      screen.getByText("Add this page to your Home Screen in Safari.").closest("details"),
    ).toBeNull();
    fireEvent.click(fold.querySelector("summary") as HTMLElement);
    flush();
    expect(fold.open).toBe(true);
    // With no compact redirect, the file itself is what the phone scans and opens.
    expect(
      screen.getByRole("link", { name: "Download the Android app" }).getAttribute("href"),
    ).toBe(apk);
    expect(screen.getByRole("img", { name: "Scan to download the Android app" })).toBeTruthy();
  });

  it("shows the expired code with a new one on request", async () => {
    vi.useFakeTimers();
    const mint = vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    const state = vi
      .spyOn(api, "directPairState")
      .mockResolvedValue({ state: "expired", expires_in: 0 });
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    expect(screen.getByText("This QR code expired")).toBeTruthy();
    expect(screen.queryByText(DIRECT_CODE)).toBeNull();
    expect(screen.queryByRole("img", { name: "Direct connection code" })).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "New code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(mint).toHaveBeenCalledTimes(2);
    expect(screen.getByText(DIRECT_CODE)).toBeTruthy();
    expect(screen.queryByText("This QR code expired")).toBeNull();
  });

  it("reads a code the Space no longer knows as expired", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    vi.spyOn(api, "directPairState").mockRejectedValue(
      new ApiError(404, "not_found", "no such pairing"),
    );
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    expect(screen.getByText("This QR code expired")).toBeTruthy();
    expect(screen.queryByText(DIRECT_CODE)).toBeNull();
  });

  it("keeps a live code through a failed state read and expires it on its own clock", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    const state = vi
      .spyOn(api, "directPairState")
      .mockRejectedValueOnce(new ApiError(500, "internal", "the Space hiccuped"))
      .mockResolvedValue({ state: "waiting", expires_in: 300 });
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    const note = screen.getByText(
      "The Space could not be asked whether the device connected. Checking again.",
    );
    expect(note.closest('[role="alert"]')).toBeTruthy();
    expect(screen.getByText(DIRECT_CODE)).toBeTruthy();

    // The next read answers, so the note leaves and the code stays.
    await vi.advanceTimersByTimeAsync(2_000);
    expect(screen.queryByText(/could not be asked whether the device connected/)).toBeNull();
    expect(screen.getByText(DIRECT_CODE)).toBeTruthy();

    // Ten minutes pass without a redeem: the code is spent even though the
    // Space never said so, and the old code leaves the view.
    await vi.advanceTimersByTimeAsync(600_000);
    expect(screen.getByText("This QR code expired")).toBeTruthy();
    expect(screen.queryByText(DIRECT_CODE)).toBeNull();
    // A spent code is no longer asked about.
    const reads = state.mock.calls.length;
    await vi.advanceTimersByTimeAsync(60_000);
    expect(state.mock.calls.length).toBe(reads);
  });

  it("ignores an older code's answer after a new one is minted", async () => {
    vi.useFakeTimers();
    const mint = vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    let settleOld!: (value: { state: "paired"; expires_in: number }) => void;
    const state = vi
      .spyOn(api, "directPairState")
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            settleOld = resolve;
          }),
      )
      .mockResolvedValue({ state: "waiting", expires_in: 590 });
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(state).toHaveBeenCalledOnce();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "New code" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(mint).toHaveBeenCalledTimes(2);

    // The first code's read lands after it was retired: it describes a code
    // the reader no longer holds.
    settleOld({ state: "paired", expires_in: 0 });
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(screen.queryByText("Device connected")).toBeNull();
    expect(screen.getByText(DIRECT_CODE)).toBeTruthy();

    await vi.advanceTimersByTimeAsync(2_000);
    expect(state).toHaveBeenCalledTimes(2);
  });

  it("stops following the code when the dialog closes", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    const state = vi
      .spyOn(api, "directPairState")
      .mockResolvedValue({ state: "waiting", expires_in: 590 });
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await vi.advanceTimersByTimeAsync(10_000);
    flush();

    expect(state).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows a failed mint with a new attempt", async () => {
    vi.useFakeTimers();
    const mint = vi
      .spyOn(api, "directPair")
      .mockRejectedValueOnce(new ApiError(429, "rate_limited", "slow down"))
      .mockResolvedValue(directPair);
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(screen.getByText("Too many attempts. Try again shortly.")).toBeTruthy();
    expect(screen.queryByRole("img", { name: "Direct connection code" })).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "New code" })));
    await vi.advanceTimersByTimeAsync(0);
    expect(mint).toHaveBeenCalledTimes(2);
    expect(screen.getByText(DIRECT_CODE)).toBeTruthy();
  });

  it("notes the browser alternative and opens Remote Access from the Desktop shell", async () => {
    vi.useFakeTimers();
    const openRemoteAccess = vi.fn().mockResolvedValue({ ok: true });
    const bridge = {
      openSpaces: vi.fn(),
      isLocalSpace: true,
      spaceOpenRemoteAccess: openRemoteAccess,
    };
    (window as unknown as { nehaDesktop: unknown }).nehaDesktop = bridge;
    vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    vi.spyOn(api, "directPairState").mockResolvedValue({ state: "waiting", expires_in: 590 });
    const view = render(() => <PhoneConnectSection deployment={directOnly} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(
      screen.getByText(
        "To open this Space in a phone browser instead, add a web address under Remote Access.",
      ),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: "Open Remote Access settings" })),
    );
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(openRemoteAccess).toHaveBeenCalledOnce();
    cleanup();

    // A browser or an older shell gets the same note without a dead button.
    (window as unknown as { nehaDesktop: unknown }).nehaDesktop = {
      openSpaces: vi.fn(),
      isLocalSpace: true,
    };
    const plain = render(() => <PhoneConnectSection deployment={directOnly} />);
    flush(() => fireEvent.click(plain.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(screen.getByText(/add a web address under Remote Access/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Open Remote Access settings" })).toBeNull();
  });

  it("keeps the web pairing, with the direct code appended, when both are available", async () => {
    vi.useFakeTimers();
    const mint = vi.spyOn(api, "directPair").mockResolvedValue(directPair);
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    const directState = vi.spyOn(api, "directPairState");
    const webState = vi
      .spyOn(api, "connectPairState")
      .mockResolvedValue({ state: "idle", expires_in: 300 });
    const view = render(() => (
      <PhoneConnectSection deployment={{ ...local, direct_access: true }} />
    ));

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    expect(mint).toHaveBeenCalledWith(false);
    expect(screen.getByText(`${paired.connect_url}#p2p=${DIRECT_CODE}`)).toBeTruthy();
    expect(screen.getByLabelText("Or type the code from the phone")).toBeTruthy();
    expect(webState).toHaveBeenCalledWith("nonce-1");
    // The direct code rides the web link; the web pairing owns the state.
    expect(directState).not.toHaveBeenCalled();
    expect(screen.queryByText("Copy connection code")).toBeNull();
  });

  it("shows the QR code, then approves the waiting phone's normalized code", async () => {
    vi.useFakeTimers();
    const pair = vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    const state = vi.spyOn(api, "connectPairState").mockResolvedValue({
      state: "waiting",
      code: "abcd-1234",
      client: "Phone",
      expires_in: 280,
    });
    const approve = vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = render(() => <PhoneConnectSection deployment={local} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(pair).toHaveBeenCalledOnce();
    const qr = screen.getByRole("img", { name: "Connection QR code" });
    expect(qr).toBeTruthy();
    expect(
      screen.getByText("Scan with your phone's camera or the Neha Android app, not WeChat."),
    ).toBeTruthy();
    const details = screen.getByText("Can't scan?").closest("details");
    if (!details) throw new Error("no scan fallback details");
    expect(details.open).toBe(false);
    const fallbackSummary = details.querySelector("summary");
    expect(fallbackSummary?.querySelector("svg.icon use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-chevron-down",
    );
    expect(qr.closest(".phone-connect__qr")).toBeTruthy();
    expect(qr.compareDocumentPosition(details) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(details.textContent).toContain(paired.connect_url);
    expect(screen.getByLabelText("Or type the code from the phone")).toBeTruthy();
    expect(screen.getByText(paired.connect_url)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Chat on WeChat or Telegram" })).toBeNull();
    expect(state).not.toHaveBeenCalled();

    flush(() => fireEvent.click(screen.getByText("Can't scan?")));
    expect(details.open).toBe(true);

    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    expect(state).toHaveBeenCalledWith("nonce-1");
    expect(screen.getByText("Approve the request from Phone.")).toBeTruthy();
    expect(screen.getByText("ABCD-1234")).toBeTruthy();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Approve" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(approve).toHaveBeenCalledWith("ABCD-1234");
    expect(screen.getByText("Phone connected")).toBeTruthy();

    await vi.advanceTimersByTimeAsync(10_000);
    expect(state).toHaveBeenCalledOnce();
  });

  it("keeps a declined pairing on the dialog with a new code", async () => {
    vi.useFakeTimers();
    const pair = vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    vi.spyOn(api, "connectPairState").mockResolvedValue({ state: "denied", expires_in: 0 });
    const view = render(() => <PhoneConnectSection deployment={local} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    expect(screen.getByText("Request declined")).toBeTruthy();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "New code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(pair).toHaveBeenCalledTimes(2);
  });

  it("previews a typed code before approving it", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    vi.spyOn(api, "connectPairState").mockResolvedValue({ state: "idle", expires_in: 300 });
    const preview = vi
      .spyOn(api, "devicePreview")
      .mockResolvedValue({ client: "iPhone Safari", expires_in: 280 });
    const approve = vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = render(() => <PhoneConnectSection deployment={local} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    flush(() => fireEvent.click(screen.getByText("Can't scan?")));
    flush(() =>
      fireEvent.input(screen.getByLabelText("Or type the code from the phone"), {
        target: { value: "abcd1234" },
      }),
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Check code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(preview).toHaveBeenCalledWith("ABCD1234");
    expect(screen.getByText("The code is for iPhone Safari.")).toBeTruthy();
    expect(screen.getByText("ABCD-1234")).toBeTruthy();
    expect(approve).not.toHaveBeenCalled();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Approve code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(approve).toHaveBeenCalledWith("ABCD1234");
    expect(screen.getByText("Phone connected")).toBeTruthy();
    // The approval points at the Sessions list the reader can manage below.
    expect(screen.getByText("The phone is signed in and listed under Sessions.")).toBeTruthy();
  });

  it("keeps the typed-code path available while a scanned request waits", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    vi.spyOn(api, "connectPairState").mockResolvedValue({
      state: "waiting",
      code: "wxyz1234",
      client: "Phone",
      expires_in: 280,
    });
    const preview = vi
      .spyOn(api, "devicePreview")
      .mockResolvedValue({ client: "Tablet", expires_in: 200 });
    const approve = vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = render(() => <PhoneConnectSection deployment={local} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    expect(screen.getByText("Approve the request from Phone.")).toBeTruthy();
    flush(() =>
      fireEvent.input(screen.getByLabelText("Or type the code from the phone"), {
        target: { value: "lmno5678" },
      }),
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Check code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(preview).toHaveBeenCalledWith("LMNO5678");
    expect(screen.getByText("The code is for Tablet.")).toBeTruthy();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Approve code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(approve).toHaveBeenCalledWith("LMNO5678");
    expect(screen.getByText("Phone connected")).toBeTruthy();
  });

  it("keeps a waiting QR alive when a typed code expires after its preview", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    const state = vi.spyOn(api, "connectPairState").mockResolvedValue({
      state: "waiting",
      code: "wxyz1234",
      client: "Phone",
      expires_in: 280,
    });
    vi.spyOn(api, "devicePreview").mockResolvedValue({ client: "Tablet", expires_in: 200 });
    const approve = vi
      .spyOn(api, "deviceApprove")
      .mockRejectedValueOnce(new ApiError(404, "not_found", "the typed code is gone"))
      .mockResolvedValue(approval);
    const view = render(() => <PhoneConnectSection deployment={local} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();
    expect(screen.getByText("Approve the request from Phone.")).toBeTruthy();
    expect(state).toHaveBeenCalledTimes(1);

    flush(() =>
      fireEvent.input(screen.getByLabelText("Or type the code from the phone"), {
        target: { value: "lmno5678" },
      }),
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Check code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Approve code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    // The typed code failed alone: the scanned request still waits and polls,
    // and its pane never turns into the QR's expired state.
    expect(screen.getByText("That code is not valid or has expired.")).toBeTruthy();
    expect(screen.getByText("Approve the request from Phone.")).toBeTruthy();
    expect(screen.queryByText("This QR code expired")).toBeNull();
    await vi.advanceTimersByTimeAsync(2_000);
    flush();
    expect(state).toHaveBeenCalledTimes(2);

    // A later successful manual approval still ends the dialog and its timer.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Check code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Approve code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(approve).toHaveBeenCalledTimes(2);
    expect(screen.getByText("Phone connected")).toBeTruthy();

    await vi.advanceTimersByTimeAsync(10_000);
    expect(state).toHaveBeenCalledTimes(2);
  });

  it("shows the expired state with a new code", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    vi.spyOn(api, "connectPairState").mockResolvedValue({ state: "expired", expires_in: 0 });
    const view = render(() => <PhoneConnectSection deployment={local} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(2_000);
    flush();

    expect(screen.getByText("This QR code expired")).toBeTruthy();
    expect(screen.getByRole("button", { name: "New code" })).toBeTruthy();
  });

  it("stops polling when the dialog closes", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectPair").mockResolvedValue(paired);
    const state = vi
      .spyOn(api, "connectPairState")
      .mockResolvedValue({ state: "idle", expires_in: 300 });
    const view = render(() => <PhoneConnectSection deployment={local} />);

    flush(() => fireEvent.click(view.getByRole("button", { name: /Connect phone/ })));
    await vi.advanceTimersByTimeAsync(0);
    flush();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await vi.advanceTimersByTimeAsync(10_000);
    flush();

    expect(state).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
