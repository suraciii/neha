import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChannelAuthPoll, ChannelSummary, ChannelsResponse } from "@/shared/api";
import { api } from "@/shared/http";

import { setLocale } from "@/shared/i18n";
import ChannelsSection from "./ChannelsSection";

function connected(overrides: Partial<ChannelSummary> = {}): ChannelSummary {
  return {
    kind: "weixin",
    connected: true,
    status: "active",
    sync_mode: "smart",
    target_bot_id: "b1",
    target_bot_name: "Scout",
    target_follows_primary: true,
    proactive_window_active: true,
    last_inbound_at: null,
    last_error: null,
    ...overrides,
  };
}

function renderSection() {
  return render(() => <ChannelsSection shown />);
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
    flush(() => setLocale("zh-CN"));
    expect(heads.at(-1)?.title).toBe("连接微信");
    expect(heads.at(-1)?.backLabel).toBe("关闭");
    flush(() => setLocale("en-US"));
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
    expect(start).toHaveBeenCalledWith();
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

  it("hands the Android WebView a PNG data URL the native shell can save", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
      "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36 Version/4.0 Chrome/140 Mobile Safari/537.36",
    );
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
    vi.spyOn(api, "startChannelAuth").mockResolvedValue({
      auth_id: "a1",
      qrcode_content: "weixin://qr/a1",
      expires_in: 300,
    });
    vi.spyOn(api, "pollChannelAuth").mockResolvedValue({ status: "wait", connection: null });
    const context = { fillStyle: "", fillRect: vi.fn() };
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(
      context as unknown as CanvasRenderingContext2D,
    );
    const dataUrl = "data:image/png;base64,iVBORw0KGgo=";
    const toDataURL = vi.spyOn(HTMLCanvasElement.prototype, "toDataURL").mockReturnValue(dataUrl);
    const toBlob = vi.spyOn(HTMLCanvasElement.prototype, "toBlob");
    const createObjectURL = vi.fn(() => "blob:wechat-qr");
    Object.defineProperty(URL, "createObjectURL", {
      value: createObjectURL,
      configurable: true,
      writable: true,
    });
    let saved: HTMLAnchorElement | undefined;
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      saved = this;
    });
    try {
      const view = renderSection();
      fireEvent.click(await waitFor(() => view.getByRole("button", { name: "Connect WeChat" })));

      const save = await waitFor(() =>
        within(document.body).getByRole("button", { name: "Save QR code image" }),
      );
      fireEvent.click(save);

      expect(toDataURL).toHaveBeenCalledWith("image/png");
      expect(toBlob).not.toHaveBeenCalled();
      expect(createObjectURL).not.toHaveBeenCalled();
      expect(saved?.href).toBe(dataUrl);
      expect(saved?.download).toBe("wechat-clawbot-qr.png");
    } finally {
      delete (URL as unknown as { createObjectURL?: unknown }).createObjectURL;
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
      expect(start).toHaveBeenLastCalledWith();

      // The new code takes the old one's place in the same dialog.
      refreshed.resolve({ auth_id: "a2", qrcode_content: "weixin://qr/a2", expires_in: 300 });
      await vi.advanceTimersByTimeAsync(0);
      await vi.advanceTimersByTimeAsync(0);
      expect(
        within(document.body).getByRole("button", { name: "Save QR code image" }),
      ).toBeTruthy();
      expect(document.body.textContent).not.toContain(
        "The QR code expired. Refresh it to try again.",
      );
      expect(document.body.textContent).toContain("Waiting for scan…");
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a connected channel with its Primary Bot target and sync mode", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const patch = vi
      .spyOn(api, "patchChannel")
      .mockImplementation(async (_kind, values) => connected(values));
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Connected"));
    expect(view.container.textContent).toContain("Talking to: Primary Bot · Scout");
    expect(view.container.querySelector('select[name="channel_target_bot"]')).toBeNull();
    expect(view.queryByRole("button", { name: "Follow the Primary Bot again" })).toBeNull();

    const only = view.getByRole<HTMLInputElement>("radio", { name: /WeChat only/ });
    fireEvent.click(only);
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { sync_mode: "wechat_only" }));
    await waitFor(() =>
      expect(view.getByRole<HTMLInputElement>("radio", { name: /WeChat only/ }).checked).toBe(true),
    );
  });

  it("offers to follow the Primary Bot again after an explicit target", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({
          target_follows_primary: false,
          target_bot_id: "b2",
          target_bot_name: "Quill",
        }),
      ],
    });
    const saved = deferred<ChannelSummary>();
    const patch = vi.spyOn(api, "patchChannel").mockReturnValue(saved.promise);
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Talking to: Quill"));
    expect(view.container.querySelector('select[name="channel_target_bot"]')).toBeNull();
    const follow = view.getByRole<HTMLButtonElement>("button", {
      name: "Follow the Primary Bot again",
    });
    fireEvent.click(follow);
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { follow_primary: true }));
    // A second press while the first save is in flight must not send another.
    expect(follow.disabled).toBe(true);
    fireEvent.click(follow);
    expect(patch).toHaveBeenCalledTimes(1);

    saved.resolve(connected());
    await waitFor(() =>
      expect(view.container.textContent).toContain("Talking to: Primary Bot · Scout"),
    );
    expect(view.queryByRole("button", { name: "Follow the Primary Bot again" })).toBeNull();
  });

  it("keeps the explicit target and reports a failed return to the Primary Bot", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({
          target_follows_primary: false,
          target_bot_id: "b2",
          target_bot_name: "Quill",
        }),
      ],
    });
    const patch = vi.spyOn(api, "patchChannel").mockRejectedValue(new Error("offline"));
    const view = renderSection();

    const follow = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Follow the Primary Bot again" }),
    );
    fireEvent.click(follow);
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "The channel setting was not saved. Try again.",
      ),
    );
    expect(patch).toHaveBeenCalledWith("weixin", { follow_primary: true });
    expect(view.container.textContent).toContain("Talking to: Quill");
    expect(follow.disabled).toBe(false);
  });

  it("falls back to the built-in Primary Bot while a legacy Space has none yet", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({ target_follows_primary: true, target_bot_id: null, target_bot_name: null }),
      ],
    });
    const view = renderSection();

    // Every Member keeps a Primary Bot, so this is never a step the User
    // takes: the row names the Primary Bot and asks for nothing.
    await waitFor(() =>
      expect(view.container.textContent).toContain("Talking to: your Primary Bot"),
    );
    expect(view.container.textContent).toContain(
      "WeChat follows your built-in Primary Bot as soon as it is ready.",
    );
    expect(view.container.textContent).not.toContain("create a Bot");
    expect(view.queryByRole("button", { name: "Follow the Primary Bot again" })).toBeNull();
    expect(view.container.querySelector('select[name="channel_target_bot"]')).toBeNull();
  });

  it("offers the way back to following the Primary Bot when an explicit target is gone", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({ target_follows_primary: false, target_bot_id: null, target_bot_name: null }),
      ],
    });
    const patch = vi
      .spyOn(api, "patchChannel")
      .mockImplementation(async (_kind, values) => connected(values));
    const view = renderSection();

    await waitFor(() =>
      expect(view.container.textContent).toContain("Talking to: a Bot that is gone"),
    );
    expect(view.container.textContent).toContain(
      "Follow the Primary Bot again so WeChat has a Bot to answer.",
    );
    expect(view.container.querySelector('select[name="channel_target_bot"]')).toBeNull();
    const follow = view.getByRole<HTMLButtonElement>("button", {
      name: "Follow the Primary Bot again",
    });
    fireEvent.click(follow);
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { follow_primary: true }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Talking to: Primary Bot · Scout"),
    );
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

    const close = document.querySelector<HTMLButtonElement>(".channels-scan__head .page__back");
    if (!close) throw new Error("no Back control on the QR scan page");
    const clear = vi.spyOn(globalThis, "clearInterval");
    fireEvent.click(close);

    await waitFor(() => expect(document.body.textContent).not.toContain("Waiting for scan…"));
    expect(clear).toHaveBeenCalled();
  });

  it("disarms a pending disconnect when the section leaves the screen", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [connected()] });
    const [shown, setShown] = createSignal(true);
    const view = render(() => <ChannelsSection shown={shown()} />);

    await waitFor(() => expect(view.getByRole("button", { name: "Disconnect" })).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Disconnect" }));
    await waitFor(() => expect(view.getByText(/Disconnect WeChat\?/)).toBeTruthy());

    flush(() => setShown(false));
    flush(() => setShown(true));
    await waitFor(() => expect(view.getByRole("button", { name: "Disconnect" })).toBeTruthy());
    expect(view.queryByText(/Disconnect WeChat\?/)).toBeNull();
  });

  it("names the followed Primary Bot and the restore action in Chinese", async () => {
    setLocale("zh-CN");
    vi.spyOn(api, "channels")
      .mockResolvedValueOnce({ enabled: true, channels: [connected()] })
      .mockResolvedValueOnce({
        enabled: true,
        channels: [
          connected({
            target_follows_primary: false,
            target_bot_id: "b2",
            target_bot_name: "Quill",
          }),
        ],
      });
    const following = renderSection();
    await waitFor(() =>
      expect(following.container.textContent).toContain("当前对话对象：主 Bot · Scout"),
    );
    expect(following.queryByRole("button", { name: "恢复跟随主 Bot" })).toBeNull();
    cleanup();

    const explicit = renderSection();
    await waitFor(() => expect(explicit.container.textContent).toContain("当前对话对象：Quill"));
    expect(explicit.getByRole("button", { name: "恢复跟随主 Bot" })).toBeTruthy();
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
    expect(view.container.textContent).toContain("Temporarily interrupted");
    expect(view.container.textContent).not.toContain("Send “Hello” in WeChat ClawBot");
  });

  it("localizes known channel error codes and hides first-step guidance while interrupted", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [
        connected({
          status: "paused",
          last_inbound_at: null,
          proactive_window_active: false,
          last_error: "credentials_unavailable",
        }),
        connected({
          kind: "telegram",
          status: "active",
          last_error: "upstream_unreachable",
        }),
      ],
    });
    const view = renderSection();

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Channel credentials could not be opened right now. Check server key configuration or try again later.",
      ),
    );
    expect(view.container.textContent).toContain(
      "Could not reach Telegram right now. Retrying automatically.",
    );
    expect(view.container.textContent).not.toContain("Send “Hello” in WeChat ClawBot");
    expect(view.getAllByText("Temporarily interrupted")).toHaveLength(2);
  });

  it("ignores whitespace-only last_error strings", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      channels: [connected({ status: "active", last_error: "   " })],
    });
    const view = renderSection();

    await waitFor(() => expect(view.container.textContent).toContain("Connected"));
    expect(view.container.textContent).not.toContain("Temporarily interrupted");
    expect(view.container.textContent).not.toContain("Last error:");
  });

  it("keeps the newest read when an earlier section read resolves late", async () => {
    const first = deferred<ChannelsResponse>();
    const second = deferred<ChannelsResponse>();
    const read = vi
      .spyOn(api, "channels")
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    const [shown, setShown] = createSignal(true);
    const view = render(() => <ChannelsSection shown={shown()} />);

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
    const start = vi.spyOn(api, "startChannelAuth").mockReturnValue(started.promise);
    const disconnect = vi.spyOn(api, "disconnectChannel").mockResolvedValue(undefined);
    const view = renderSection();

    await waitFor(() => expect(view.getByRole("button", { name: "Scan again" })).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Scan again" }));
    // Re-scanning never carries the old target Bot; the connection keeps its
    // own follow state on the Space.
    await waitFor(() => expect(start).toHaveBeenCalledWith());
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
      const close = document.querySelector<HTMLButtonElement>(".channels-scan__head .page__back");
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

  it("pairs Telegram with a BotFather token, confirms on poll, and supports cancellation", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(api, "channels").mockResolvedValue({
        enabled: true,
        enabled_kinds: ["weixin", "telegram"],
        channels: [],
      });
      const start = vi.spyOn(api, "startTelegramAuth").mockResolvedValue({
        auth_id: "tg-auth-1",
        bot_username: "neha_helper_bot",
        deep_link: "https://t.me/neha_helper_bot?start=neha_abc123",
        pairing_code: "neha_abc123",
        expires_in: 300,
      });
      const poll = vi
        .spyOn(api, "pollTelegramAuth")
        .mockResolvedValueOnce({ status: "wait", connection: null })
        .mockResolvedValueOnce({
          status: "confirmed",
          connection: connected({
            kind: "telegram",
            external_bot_username: "neha_helper_bot",
          }),
        });
      const view = renderSection();
      await vi.advanceTimersByTimeAsync(0);

      const input = view.getByLabelText("Bot token") as HTMLInputElement;
      const submit = view.getByRole("button", { name: "Connect Telegram" });
      expect(submit.hasAttribute("disabled")).toBe(true);

      fireEvent.input(input, { target: { value: "123456:TEST-TOKEN" } });
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(submit.hasAttribute("disabled")).toBe(false);

      fireEvent.click(submit);
      await vi.advanceTimersByTimeAsync(0);
      expect(start).toHaveBeenCalledWith({ bot_token: "123456:TEST-TOKEN" });
      expect(document.body.textContent).toContain("@neha_helper_bot");
      expect(document.body.textContent).toContain("https://t.me/neha_helper_bot?start=neha_abc123");

      // First poll: still waiting
      await vi.advanceTimersByTimeAsync(2_000);
      expect(poll).toHaveBeenCalledWith("tg-auth-1");
      expect(document.body.textContent).toContain("Waiting for private chat confirmation…");

      // Second poll: confirmed
      await vi.advanceTimersByTimeAsync(2_000);
      expect(view.getByText("Telegram (@neha_helper_bot)")).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("lets WeChat and Telegram coexist with independent target Bot Select pickers", async () => {
    const wx = connected({ kind: "weixin", target_bot_id: "b1", target_bot_name: "Scout" });
    const tg = connected({
      kind: "telegram",
      target_bot_id: "b2",
      target_bot_name: "Writer",
      target_follows_primary: false,
      external_bot_username: "neha_writer_bot",
    });
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      enabled_kinds: ["weixin", "telegram"],
      channels: [wx, tg],
    });
    const patch = vi.spyOn(api, "patchChannel").mockImplementation(async (kind, body) => {
      if (kind === "weixin") {
        return {
          ...wx,
          target_bot_id: body.target_bot_id ?? "b1",
          target_bot_name: body.target_bot_id === "b2" ? "Writer" : "Scout",
          target_follows_primary: body.follow_primary === true,
        };
      }
      return {
        ...tg,
        target_bot_id: body.follow_primary ? "b1" : (body.target_bot_id ?? "b2"),
        target_bot_name: body.follow_primary ? "Scout" : "Writer",
        target_follows_primary: body.follow_primary === true,
        sync_mode: body.sync_mode ?? tg.sync_mode,
      };
    });
    const bots = [
      { id: "b1", name: "Scout", primary: true },
      { id: "b2", name: "Writer", primary: false },
    ] as unknown as import("@/shared/api").Bot[];

    const view = render(() => <ChannelsSection shown bots={bots} />);
    await waitFor(() => expect(view.getByText("WeChat (ClawBot)")).toBeTruthy());
    expect(view.getByText("Telegram (@neha_writer_bot)")).toBeTruthy();

    const wxSelect = view.getByLabelText("Target Bot for WeChat (ClawBot)") as HTMLSelectElement;
    expect(wxSelect.value).toBe("__follow__");
    fireEvent.change(wxSelect, { target: { value: "b2" } });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("weixin", { target_bot_id: "b2" }));

    await waitFor(() =>
      expect((view.getByLabelText("Target Bot for Telegram") as HTMLSelectElement).disabled).toBe(
        false,
      ),
    );
    const tgSelect = view.getByLabelText("Target Bot for Telegram") as HTMLSelectElement;
    expect(tgSelect.value).toBe("b2");
    fireEvent.change(tgSelect, { target: { value: "__follow__" } });
    await waitFor(() => expect(patch).toHaveBeenCalledWith("telegram", { follow_primary: true }));

    // Switching Telegram sync mode sends channel_only
    await waitFor(() =>
      expect((view.getByLabelText(/Telegram only/) as HTMLInputElement).disabled).toBe(false),
    );
    fireEvent.click(view.getByLabelText(/Telegram only/));
    await waitFor(() =>
      expect(patch).toHaveBeenCalledWith("telegram", { sync_mode: "channel_only" }),
    );
  });
});

describe("the both-Smart quiet notice", () => {
  const notice =
    "Smart sync is on for both WeChat and Telegram; proactive notices are sent to both while you are away.";

  it("appears when both connected channels follow Smart sync", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      enabled_kinds: ["weixin", "telegram"],
      channels: [
        connected({ kind: "weixin" }),
        connected({ kind: "telegram", external_bot_username: "neha_helper_bot" }),
      ],
    });
    const view = renderSection();
    await waitFor(() => expect(view.getByText(notice)).toBeTruthy());
  });

  it("stays hidden when only one channel is connected", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      enabled_kinds: ["weixin", "telegram"],
      channels: [connected({ kind: "weixin" })],
    });
    const view = renderSection();
    await waitFor(() => expect(view.getByText("WeChat (ClawBot)")).toBeTruthy());
    expect(view.queryByText(notice)).toBeNull();
  });

  it("stays hidden when either connected channel is channel-only", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      enabled_kinds: ["weixin", "telegram"],
      channels: [
        connected({ kind: "weixin" }),
        connected({
          kind: "telegram",
          sync_mode: "channel_only",
          external_bot_username: "neha_helper_bot",
        }),
      ],
    });
    const view = renderSection();
    await waitFor(() => expect(view.getByText("Telegram (@neha_helper_bot)")).toBeTruthy());
    expect(view.queryByText(notice)).toBeNull();
  });

  it("stays hidden when either active Smart channel has a non-empty last_error", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      enabled_kinds: ["weixin", "telegram"],
      channels: [
        connected({ kind: "weixin" }),
        connected({
          kind: "telegram",
          status: "active",
          last_error: "upstream_unreachable",
          external_bot_username: "neha_helper_bot",
        }),
      ],
    });
    const view = renderSection();
    await waitFor(() => expect(view.getByText("Telegram (@neha_helper_bot)")).toBeTruthy());
    expect(view.queryByText(notice)).toBeNull();
  });

  it("still appears when an active Smart channel only has a whitespace last_error", async () => {
    vi.spyOn(api, "channels").mockResolvedValue({
      enabled: true,
      enabled_kinds: ["weixin", "telegram"],
      channels: [
        connected({ kind: "weixin", last_error: "   " }),
        connected({ kind: "telegram", external_bot_username: "neha_helper_bot" }),
      ],
    });
    const view = renderSection();
    await waitFor(() => expect(view.getByText(notice)).toBeTruthy());
  });
});
