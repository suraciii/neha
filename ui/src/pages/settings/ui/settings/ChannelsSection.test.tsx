import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, ChannelAuthPoll, ChannelSummary, ChannelsResponse } from "@/shared/api";
import { api } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { botUsageOf } from "@/test/fakeSpace";
import ChannelsSection from "./ChannelsSection";

function botOf(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    name,
    computer: `c-${id}`,
    chat: `h-${id}`,
    created: "2026-01-01T00:00:00.000Z",
    access: { kind: "owner_only" },
    computer_access: {},
    manage_bots: false,
    full_access: false,
    grants: [],
    read_grants: [],
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
  };
}

const bots = [botOf("b1", "Scout"), botOf("b2", "Quill")];

function connected(overrides: Partial<ChannelSummary> = {}): ChannelSummary {
  return {
    kind: "weixin",
    connected: true,
    status: "active",
    sync_mode: "smart",
    target_bot_id: "b1",
    target_bot_name: "Scout",
    proactive_window_active: true,
    last_inbound_at: null,
    last_error: null,
    ...overrides,
  };
}

function renderSection(overrides: { bots?: Bot[] } = {}) {
  return render(() => <ChannelsSection shown bots={overrides.bots ?? bots} />);
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

describe("the WeChat channel section", () => {
  it("offers the connection when no WeChat account is linked", async () => {
    const read = vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
    const view = renderSection();

    await waitFor(() => expect(view.getByText("WeChat (ClawBot)")).toBeTruthy());
    expect(
      view.getByText(
        "Message your Bot, send and receive files, and answer approvals directly in WeChat.",
      ),
    ).toBeTruthy();
    expect(
      view.getByText(
        "First, on your phone, open WeChat 8.0.70 or later and enable WeChat ClawBot under Me → Settings → Plugins. Then scan to confirm.",
      ),
    ).toBeTruthy();
    expect(view.getByRole("button", { name: "Connect WeChat" })).toBeTruthy();
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("names the QR scan in the Settings head when the surface owns one", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
    vi.spyOn(api, "startChannelAuth").mockResolvedValue({
      auth_id: "a1",
      qrcode_content: "weixin://qr/a1",
      expires_in: 300,
    });
    vi.spyOn(api, "pollChannelAuth").mockResolvedValue({ status: "wait", connection: null });
    const heads: Array<{ title?: string; backLabel?: string; onBack?: () => void }> = [];
    const view = render(() => (
      <ChannelsSection
        shown
        bots={bots}
        onHead={(head) => {
          heads.push(head ?? {});
        }}
      />
    ));

    const connect = await waitFor(() => view.getByRole("button", { name: "Connect WeChat" }));
    fireEvent.click(connect);
    await waitFor(() => expect(document.body.textContent).toContain("Waiting for scan…"));
    const head = heads.at(-1);
    expect(head?.title).toBe("Connect WeChat");
    expect(head?.backLabel).toBe("Close");
    // The surface owns the head, so the scan page draws no second one.
    expect(view.container.querySelector(".subpage-head")).toBeNull();
    flush(() => head?.onBack?.());
    await waitFor(() => expect(view.getByRole("button", { name: "Connect WeChat" })).toBeTruthy());
    // The scan page replaced the opener, so the keyboard lands on the same
    // action's new control.
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Connect WeChat" })),
    );
  });

  it("states that the Space does not enable the channel", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: false, channels: [] });
    const view = renderSection();

    await waitFor(() =>
      expect(view.container.textContent).toContain("WeChat is not enabled for this Space."),
    );
    expect(view.queryByRole("button", { name: "Connect WeChat" })).toBeNull();
  });

  it("offers a retry when the channel read fails", async () => {
    const read = vi
      .spyOn(api, "channels")
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce({ enabled: true, channels: [] });
    const view = renderSection();

    await waitFor(() =>
      expect(view.getByText("The WeChat channel could not be read.")).toBeTruthy(),
    );
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(view.getByRole("button", { name: "Connect WeChat" })).toBeTruthy());
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("shows the reason when the QR code cannot be created", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
    vi.spyOn(api, "startChannelAuth").mockRejectedValue(new Error("offline"));
    const view = renderSection();

    fireEvent.click(await waitFor(() => view.getByRole("button", { name: "Connect WeChat" })));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "The QR code could not be created. Try again.",
      ),
    );
  });

  it("shows the QR code and waits for the scan", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
    const start = vi.spyOn(api, "startChannelAuth").mockResolvedValue({
      auth_id: "a1",
      qrcode_content: "weixin://qr/a1",
      expires_in: 300,
    });
    const poll = vi.spyOn(api, "pollChannelAuth").mockResolvedValue({
      status: "wait",
      connection: null,
    });
    const view = renderSection();

    const connect = await waitFor(() => view.getByRole("button", { name: "Connect WeChat" }));
    fireEvent.click(connect);

    await waitFor(() => expect(document.body.textContent).toContain("Waiting for scan…"));
    expect(start).toHaveBeenCalledWith({});
    expect(document.body.textContent).toContain(
      "First, on your phone, open WeChat 8.0.70 or later and enable WeChat ClawBot under Me → Settings → Plugins. Then scan to confirm.",
    );
    expect(document.body.textContent).toContain(
      "Messages and files pass through Tencent's WeChat servers. Vault keys are never sent through WeChat.",
    );
    const qr = document.querySelector('svg[role="img"][aria-label="WeChat connection QR code"]');
    expect(qr).toBeTruthy();
    // The first poll follows the two-second interval, not the start request.
    expect(poll).not.toHaveBeenCalled();
  });

  it("saves the shown code as a PNG for a single-phone scan", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
    vi.spyOn(api, "startChannelAuth").mockResolvedValue({
      auth_id: "a1",
      qrcode_content: "weixin://qr/a1",
      expires_in: 300,
    });
    vi.spyOn(api, "pollChannelAuth").mockResolvedValue({ status: "wait", connection: null });
    const context = { fillStyle: "", fillRect: vi.fn() };
    const getContext = vi
      .spyOn(HTMLCanvasElement.prototype, "getContext")
      .mockReturnValue(context as unknown as CanvasRenderingContext2D);
    const toBlob = vi
      .spyOn(HTMLCanvasElement.prototype, "toBlob")
      .mockImplementation((callback: BlobCallback) => {
        callback(new Blob(["png"], { type: "image/png" }));
      });
    const downloads: string[] = [];
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      downloads.push(this.download);
    });
    const createObjectURL = vi.fn(() => "blob:wechat-qr");
    const revokeObjectURL = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      value: createObjectURL,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      value: revokeObjectURL,
      configurable: true,
      writable: true,
    });
    try {
      const view = renderSection();
      fireEvent.click(await waitFor(() => view.getByRole("button", { name: "Connect WeChat" })));

      const save = await waitFor(() =>
        within(document.body).getByRole("button", { name: "Save QR code image" }),
      );
      fireEvent.click(save);

      expect(getContext).toHaveBeenCalled();
      expect(toBlob).toHaveBeenCalled();
      expect(createObjectURL).toHaveBeenCalledWith(expect.any(Blob));
      expect(downloads).toEqual(["wechat-clawbot-qr.png"]);
      expect(click).toHaveBeenCalled();
      await new Promise((done) => setTimeout(done, 0));
      expect(revokeObjectURL).toHaveBeenCalledWith("blob:wechat-qr");
    } finally {
      delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
      delete (URL as unknown as { revokeObjectURL?: unknown }).revokeObjectURL;
    }
  });

  it("keeps the dialog open and replaces an expired code after a refresh", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
      const refreshed = deferred<{
        auth_id: string;
        qrcode_content: string;
        expires_in: number;
      }>();
      const start = vi
        .spyOn(api, "startChannelAuth")
        .mockResolvedValueOnce({
          auth_id: "a1",
          qrcode_content: "weixin://qr/a1",
          expires_in: 2,
        })
        .mockReturnValueOnce(refreshed.promise);
      const poll = vi.spyOn(api, "pollChannelAuth");
      const view = renderSection();

      await vi.advanceTimersByTimeAsync(0);
      fireEvent.click(view.getByRole("button", { name: "Connect WeChat" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(document.body.textContent).toContain("Waiting for scan…");
      expect(document.querySelector(".channels-scan")).toBeTruthy();

      // The Space names the lifetime in seconds, so a two-second code expires
      // after two seconds rather than lasting two milliseconds.
      await vi.advanceTimersByTimeAsync(2_000);
      expect(document.body.textContent).toContain("The QR code expired. Refresh it to try again.");
      expect(
        within(document.body).queryByRole("button", { name: "Save QR code image" }),
      ).toBeNull();
      expect(poll).not.toHaveBeenCalled();

      fireEvent.click(within(document.body).getByRole("button", { name: "Refresh QR code" }));
      await vi.advanceTimersByTimeAsync(0);
      // The scan page never leaves while the new code is requested.
      expect(document.querySelector(".channels-scan")).toBeTruthy();
      expect(document.body.textContent).toContain("Creating QR code…");
      expect(start).toHaveBeenCalledTimes(2);
      expect(start).toHaveBeenLastCalledWith({});

      // The new code takes the old one's place in the same dialog.
      refreshed.resolve({ auth_id: "a2", qrcode_content: "weixin://qr/a2", expires_in: 300 });
      await vi.advanceTimersByTimeAsync(0);
      await waitFor(() =>
        expect(
          within(document.body).getByRole("button", { name: "Save QR code image" }),
        ).toBeTruthy(),
      );
      expect(document.body.textContent).not.toContain(
        "The QR code expired. Refresh it to try again.",
      );
      expect(document.body.textContent).toContain("Waiting for scan…");
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a connected channel with its target Bot and sync mode", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const patch = vi
      .spyOn(api, "patchChannel")
      .mockImplementation(async (_kind, values) => connected(values));
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Connected"));
    const target = view.container.querySelector<HTMLSelectElement>(
      'select[name="channel_target_bot"]',
    );
    if (!target) throw new Error("no target Bot select");
    expect(target.value).toBe("b1");

    fireEvent.change(target, { target: { value: "b2" } });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { target_bot_id: "b2" }));
    // A save keeps the row busy until the answer lands; the next change waits
    // for that same row to accept input again.
    await waitFor(() =>
      expect(
        view.container.querySelector<HTMLSelectElement>('select[name="channel_target_bot"]')
          ?.disabled,
      ).toBe(false),
    );

    const only = view.getByRole<HTMLInputElement>("radio", { name: /WeChat only/ });
    fireEvent.click(only);
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { sync_mode: "wechat_only" }));
    await waitFor(() =>
      expect(view.getByRole<HTMLInputElement>("radio", { name: /WeChat only/ }).checked).toBe(true),
    );
  });

  it("keeps same-named Bots apart in the target picker", async () => {
    const twins = [botOf("wx-1", "Scout"), botOf("wx-2", "Scout")];
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [connected({ target_bot_id: "wx-1", target_bot_name: "Scout" })],
    });
    const patch = vi
      .spyOn(api, "patchChannel")
      .mockImplementation(async (_kind, values) => connected(values));
    const view = renderSection({ bots: twins });

    const target = await waitFor(() => {
      const select = view.container.querySelector<HTMLSelectElement>(
        'select[name="channel_target_bot"]',
      );
      if (!select) throw new Error("no target Bot select");
      return select;
    });
    const labels = [...target.options].map((option) => option.textContent);
    expect(labels).toHaveLength(2);
    expect(labels.every((label) => label?.includes("Scout"))).toBe(true);
    // An indistinguishable pair would leave both options reading "Scout".
    expect(new Set(labels).size).toBe(2);

    fireEvent.change(target, { target: { value: "wx-2" } });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { target_bot_id: "wx-2" }));
  });

  it("marks a target Bot the Bot list no longer offers", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [connected({ target_bot_id: "wx-old", target_bot_name: "Scout" })],
    });
    const patch = vi
      .spyOn(api, "patchChannel")
      .mockImplementation(async (_kind, values) => connected(values));
    const view = renderSection({ bots: [botOf("wx-1", "Scout")] });

    const target = await waitFor(() => {
      const select = view.container.querySelector<HTMLSelectElement>(
        'select[name="channel_target_bot"]',
      );
      if (!select) throw new Error("no target Bot select");
      return select;
    });
    const stale = [...target.options].find((option) => option.value === "wx-old");
    const listed = [...target.options].find((option) => option.value === "wx-1");
    // Both Bots are called Scout, so the stale option says why it has no peer row.
    expect(stale?.textContent?.trim()).toBe(t("bot.notInList", { name: "Scout" }));
    expect(listed?.textContent?.trim()).toBe("Scout");

    // Choosing the listed Bot writes its own ID, never the stale target's.
    fireEvent.change(target, { target: { value: "wx-1" } });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { target_bot_id: "wx-1" }));
  });

  it("stops polling the login when the QR scan page closes", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
    vi.spyOn(api, "startChannelAuth").mockResolvedValue({
      auth_id: "a1",
      qrcode_content: "weixin://qr/a1",
      expires_in: 300,
    });
    vi.spyOn(api, "pollChannelAuth").mockResolvedValue({ status: "wait", connection: null });
    const view = renderSection();

    fireEvent.click(await waitFor(() => view.getByRole("button", { name: "Connect WeChat" })));
    await waitFor(() => expect(document.body.textContent).toContain("Waiting for scan…"));

    const close = document.querySelector<HTMLButtonElement>(
      ".channels-scan__head .subpage-head__back",
    );
    if (!close) throw new Error("no Back control on the QR scan page");
    const clear = vi.spyOn(globalThis, "clearInterval");
    fireEvent.click(close);

    await waitFor(() => expect(document.body.textContent).not.toContain("Waiting for scan…"));
    expect(clear).toHaveBeenCalled();
  });

  it("disarms a pending disconnect when the section leaves the screen", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const [shown, setShown] = createSignal(true);
    const view = render(() => <ChannelsSection shown={shown()} bots={bots} />);

    await waitFor(() => expect(view.getByRole("button", { name: "Disconnect" })).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Disconnect" }));
    await waitFor(() => expect(view.getByText(/Disconnect WeChat\?/)).toBeTruthy());

    flush(() => setShown(false));
    flush(() => setShown(true));
    await waitFor(() => expect(view.getByRole("button", { name: "Disconnect" })).toBeTruthy());
    expect(view.queryByText(/Disconnect WeChat\?/)).toBeNull();
  });

  it("shows the current target Bot read-only when the Bot list is unavailable", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const view = renderSection({ bots: [] });

    await waitFor(() => expect(view.container.textContent).toContain("Scout"));
    expect(view.container.querySelector('select[name="channel_target_bot"]')).toBeNull();
  });

  it("keeps a healthy connection green and leads the first step in WeChat", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [connected({ last_inbound_at: null, proactive_window_active: false })],
    });
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Connected"));
    const pill = view.container.querySelector(".state-pill");
    expect(pill?.className).toContain("state-pill--connected");
    expect(view.container.textContent).toContain(
      "Send “Hello” in WeChat ClawBot to start the conversation",
    );
    expect(view.container.textContent).not.toContain("Proactive push is asleep");
  });

  it("keeps an expired 24-hour window a quiet line under a connected pill", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({
          last_inbound_at: Date.now() * 1_000 - 25 * 60 * 60 * 1_000,
          proactive_window_active: false,
        }),
      ],
    });
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Connected"));
    const pill = view.container.querySelector(".state-pill");
    expect(pill?.className).toContain("state-pill--connected");
    expect(view.container.textContent).toContain(
      "Proactive push is asleep for now. Send any message in WeChat to restore delivery for the next 24 hours.",
    );
  });

  it("hides the 24-hour line when WeChat needs a new scan and leads with it", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({
          status: "reauth_required",
          last_inbound_at: Date.now() * 1_000 - 25 * 60 * 60 * 1_000,
          proactive_window_active: false,
        }),
      ],
    });
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Scan required"));
    expect(view.container.textContent).not.toContain("Proactive push is asleep");
    const rescan = view.getByRole("button", { name: "Scan again" });
    expect(rescan.className).toContain("btn--primary");
  });

  it("names a paused connection without borrowing the 24-hour words", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({
          status: "paused",
          last_inbound_at: Date.now() * 1_000 - 25 * 60 * 60 * 1_000,
          proactive_window_active: false,
        }),
      ],
    });
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Temporarily interrupted"));
    expect(view.container.textContent).not.toContain("Proactive push is asleep");
  });

  it("shows what each sync mode sends before the choice is made", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const patch = vi
      .spyOn(api, "patchChannel")
      .mockImplementation(async (_kind, values) => connected(values));
    const view = renderSection();

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Replies in WeChat, and sends scheduled work, waiting cards, and long computer runs when you are away.",
      ),
    );
    // Both consequences and the trip through Tencent's servers are visible
    // before the User switches anything.
    expect(view.container.textContent).toContain("Only replies in WeChat. Nothing else is sent.");
    expect(view.container.textContent).toContain(
      "Messages and files go through WeChat servers; Vault keys never do.",
    );

    fireEvent.click(view.getByRole("radio", { name: /WeChat only/ }));
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { sync_mode: "wechat_only" }));
  });

  it("names the last error the Space recorded", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [connected({ last_error: "the token was rejected" })],
    });
    const view = renderSection();

    await waitFor(() =>
      expect(view.container.textContent).toContain("Last error: the token was rejected"),
    );
  });

  it("keeps the newest read when an earlier section read resolves late", async () => {
    const first = deferred<ChannelsResponse>();
    const second = deferred<ChannelsResponse>();
    const read = vi
      .spyOn(api, "channels")
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    const [shown, setShown] = createSignal(true);
    const view = render(() => <ChannelsSection shown={shown()} bots={bots} />);

    await waitFor(() => expect(read).toHaveBeenCalledTimes(1));
    flush(() => setShown(false));
    flush(() => setShown(true));
    await waitFor(() => expect(read).toHaveBeenCalledTimes(2));

    second.resolve({ enabled: true, channels: [connected()] });
    await waitFor(() => expect(view.container.textContent).toContain("Connected"));

    first.resolve({ enabled: true, channels: [] });
    await new Promise((done) => setTimeout(done, 0));
    flush();
    expect(view.container.textContent).toContain("Connected");
  });

  it("closes the dialog when a confirmation was already in flight at expiry", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
      vi.spyOn(api, "startChannelAuth").mockResolvedValue({
        auth_id: "a1",
        qrcode_content: "weixin://qr/a1",
        expires_in: 300,
      });
      const answer = deferred<ChannelAuthPoll>();
      vi.spyOn(api, "pollChannelAuth").mockReturnValue(answer.promise);
      const view = renderSection();

      await vi.advanceTimersByTimeAsync(0);
      fireEvent.click(view.getByRole("button", { name: "Connect WeChat" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(document.body.textContent).toContain("Waiting for scan…");

      // The 298s tick starts a request; the 300s tick expires the local code
      // while that request is still on the wire.
      await vi.advanceTimersByTimeAsync(298_000);
      await vi.advanceTimersByTimeAsync(2_000);
      expect(document.body.textContent).toContain("The QR code expired. Refresh it to try again.");
      expect(document.body.textContent).toContain("Refresh QR code");

      answer.resolve({ status: "confirmed", connection: connected() });
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(document.body.textContent).not.toContain("The QR code expired.");
      expect(view.container.textContent).toContain("Connected");
    } finally {
      vi.useRealTimers();
    }
  });

  it("blocks a disconnect while a new QR code is still being created", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const started = deferred<{ auth_id: string; qrcode_content: string; expires_in: number }>();
    vi.spyOn(api, "startChannelAuth").mockReturnValue(started.promise);
    const disconnect = vi.spyOn(api, "disconnectChannel").mockResolvedValue(undefined);
    const view = renderSection();

    await waitFor(() => expect(view.getByRole("button", { name: "Scan again" })).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Scan again" }));
    const button = view.getByRole("button", { name: "Disconnect" });
    await waitFor(() => expect(button.hasAttribute("disabled")).toBe(true));
    fireEvent.click(button);
    expect(disconnect).not.toHaveBeenCalled();

    started.resolve({ auth_id: "a2", qrcode_content: "weixin://qr/a2", expires_in: 300 });
    await waitFor(() => expect(document.body.textContent).toContain("Waiting for scan…"));
  });

  it("ignores a late failure and unlocks connect after the QR scan page closes mid-refresh", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
      const refreshed = deferred<{ auth_id: string; qrcode_content: string; expires_in: number }>();
      const start = vi
        .spyOn(api, "startChannelAuth")
        .mockResolvedValueOnce({
          auth_id: "a1",
          qrcode_content: "weixin://qr/a1",
          expires_in: 2,
        })
        .mockReturnValueOnce(refreshed.promise)
        .mockResolvedValueOnce({
          auth_id: "a3",
          qrcode_content: "weixin://qr/a3",
          expires_in: 300,
        });
      const view = renderSection();

      await vi.advanceTimersByTimeAsync(0);
      const connect = view.getByRole("button", { name: "Connect WeChat" });
      fireEvent.click(connect);
      await vi.advanceTimersByTimeAsync(0);
      expect(document.body.textContent).toContain("Waiting for scan…");

      // Expire the first QR code and start an in-flight refresh.
      await vi.advanceTimersByTimeAsync(2_000);
      fireEvent.click(within(document.body).getByRole("button", { name: "Refresh QR code" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(document.body.textContent).toContain("Creating QR code…");

      // Close the scan page before the refresh settles.
      const close = document.querySelector<HTMLButtonElement>(
        ".channels-scan__head .subpage-head__back",
      );
      if (!close) throw new Error("no Back control on the QR scan page");
      fireEvent.click(close);
      await vi.advanceTimersByTimeAsync(0);

      // Closing immediately re-enables Connect WeChat, and a late rejection
      // from the abandoned refresh leaves no stray alert behind.
      const reconnected = view.getByRole("button", { name: "Connect WeChat" });
      expect(reconnected.hasAttribute("disabled")).toBe(false);
      refreshed.reject(new Error("abandoned"));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(view.queryByRole("alert")).toBeNull();

      // Starting again opens a fresh QR flow.
      fireEvent.click(reconnected);
      await vi.advanceTimersByTimeAsync(0);
      expect(document.body.textContent).toContain("Waiting for scan…");
      expect(start).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("confirms before disconnecting and returns to the connect action", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const disconnect = vi.spyOn(api, "disconnectChannel").mockResolvedValue(undefined);
    const view = renderSection();

    await waitFor(() => expect(view.getByRole("button", { name: "Disconnect" })).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Disconnect" }));

    await waitFor(() => expect(view.getByText(/Disconnect WeChat\?/)).toBeTruthy());
    expect(disconnect).not.toHaveBeenCalled();

    fireEvent.click(view.getByRole("button", { name: "Disconnect" }));
    await waitFor(() => expect(disconnect).toHaveBeenCalledWith("weixin"));
    await waitFor(() => expect(view.getByRole("button", { name: "Connect WeChat" })).toBeTruthy());
  });
});
