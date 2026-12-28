import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BrowserConnectPolled, DeploymentConfig, HostAccount } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import ConnectView from "./ConnectView";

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
  account: null,
};

const signedIn: HostAccount = {
  id: "a1",
  email: null,
  username: "ada",
  email_verified: false,
  display_name: "Ada",
  is_operator: false,
  space_quota: 0,
  status: "active",
  created_at: 0,
};

const started = {
  device: "device-1",
  code: "abcd1234",
  expires_in: 900,
  interval: 5,
};

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  sessionStorage.clear();
  localStorage.removeItem("neha.deploymentMode");
});

function renderView(overrides: Partial<DeploymentConfig> = {}) {
  return render(() => (
    <ConnectView config={{ ...config, ...overrides }} pair="nonce-1" onAuthed={() => {}} />
  ));
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

describe("ConnectView", () => {
  it("asks for a code, shows it, and polls on the interval the server names", async () => {
    vi.useFakeTimers();
    const start = vi.spyOn(api, "connectStart").mockResolvedValue(started);
    const poll = vi.spyOn(api, "connectPoll").mockResolvedValue({ status: "pending" });
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(0);
    flush();

    expect(start).toHaveBeenCalledWith("nonce-1");
    expect(view.getByText("ABCD-1234")).toBeTruthy();
    expect(view.getByRole("button", { name: "Copy code" })).toBeTruthy();
    expect(view.getByText("Expires in 15:00")).toBeTruthy();
    expect(poll).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(4_999);
    flush();
    expect(poll).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(1);
    flush();
    expect(poll).toHaveBeenCalledWith("device-1");

    // A pending answer keeps the next poll on the server's cadence.
    await vi.advanceTimersByTimeAsync(5_000);
    flush();
    expect(poll).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(5_000);
    flush();
    expect(poll).toHaveBeenCalledTimes(3);
  });

  it("resumes polling when a retry starts while an older poll is still in flight", async () => {
    vi.useFakeTimers();
    const start = vi
      .spyOn(api, "connectStart")
      .mockResolvedValueOnce({ ...started, device: "device-1", expires_in: 2, interval: 1 })
      .mockResolvedValueOnce({ ...started, device: "device-2", expires_in: 900, interval: 1 });
    const hung = deferred<BrowserConnectPolled>();
    const poll = vi
      .spyOn(api, "connectPoll")
      .mockReturnValueOnce(hung.promise)
      .mockResolvedValue({ status: "pending" });
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(poll).toHaveBeenCalledWith("device-1");

    // The code's lifetime ends while the first poll is still on the wire.
    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(view.getByText("This code expired")).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Request a new code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(start).toHaveBeenCalledTimes(2);

    // The retry's timer fires while the old generation still holds the wire.
    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(poll).toHaveBeenCalledTimes(1);

    hung.resolve({ status: "pending" });
    await vi.advanceTimersByTimeAsync(0);
    flush();
    await vi.advanceTimersByTimeAsync(1_000);
    flush();

    expect(poll).toHaveBeenCalledTimes(2);
    expect(poll).toHaveBeenLastCalledWith("device-2");
  });

  it("names the Space, its domain, or Neha when the configuration is unknown", () => {
    const named = renderView({ space_name: "Work Studio" });
    expect(named.getByText("Connecting to Work Studio")).toBeTruthy();
    cleanup();

    const domain = renderView();
    expect(domain.getByText("Connecting to space.test")).toBeTruthy();
    cleanup();

    const unknown = render(() => <ConnectView config={null} pair={null} onAuthed={() => {}} />);
    expect(unknown.getByText("Connecting to Neha")).toBeTruthy();
  });

  it("lands the workspace when the computer approves, then stops polling", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectStart").mockResolvedValue({ ...started, interval: 1 });
    const poll = vi.spyOn(api, "connectPoll").mockResolvedValue({ status: "approved" });
    const onAuthed = vi.fn();
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const view = render(() => <ConnectView config={config} pair="nonce-1" onAuthed={onAuthed} />);

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(1_000);
    flush();

    expect(onAuthed).toHaveBeenCalledOnce();
    expect(replace).toHaveBeenCalledWith("/");
    expect(sessionStorage.getItem("neha.connect.homeScreenHint")).toBe("1");

    await vi.advanceTimersByTimeAsync(10_000);
    expect(poll).toHaveBeenCalledOnce();
  });

  it("keeps a declined request on the page with a new-code action", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectStart").mockResolvedValue({ ...started, interval: 1 });
    const poll = vi.spyOn(api, "connectPoll").mockResolvedValue({ status: "denied" });
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(1_000);
    flush();

    expect(view.getByText("Request declined")).toBeTruthy();
    expect(view.getByRole("button", { name: "Request a new code" })).toBeTruthy();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(poll).toHaveBeenCalledOnce();
  });

  it("turns a gone request into the expired state", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectStart").mockResolvedValue({ ...started, interval: 1 });
    vi.spyOn(api, "connectPoll").mockRejectedValue(
      new ApiError(404, "not_found", "no such connect request"),
    );
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(1_000);
    flush();

    expect(view.getByText("This code expired")).toBeTruthy();
    expect(view.getByRole("button", { name: "Request a new code" })).toBeTruthy();
  });

  it("expires once the code's own lifetime runs out", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectStart").mockResolvedValue({
      ...started,
      expires_in: 1,
      interval: 60,
    });
    const poll = vi.spyOn(api, "connectPoll").mockResolvedValue({ status: "pending" });
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(1_000);
    flush();

    expect(view.getByText("This code expired")).toBeTruthy();
    expect(poll).not.toHaveBeenCalled();
  });

  it("keeps a rate-limited start retryable", async () => {
    vi.spyOn(api, "connectStart").mockRejectedValue(new ApiError(429, "rate_limited", "slow down"));
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await Promise.resolve();
    flush();

    expect(view.getByText("Too many attempts. Try again shortly.")).toBeTruthy();
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  it("shows the Local offline state when the phone cannot reach the computer", async () => {
    vi.spyOn(api, "connectStart").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await Promise.resolve();
    flush();

    expect(view.getByText("This computer cannot be reached.")).toBeTruthy();
    expect(view.getByText(/may be offline or asleep/)).toBeTruthy();
    expect(
      view.getByRole("link", { name: "Sign in with a password instead" }).getAttribute("href"),
    ).toBe("/login");
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
    expect(view.queryByText("Could not connect")).toBeNull();
  });

  it("treats a proxy's 503 as the Local offline state", async () => {
    vi.spyOn(api, "connectStart").mockRejectedValue(
      new ApiError(503, "unavailable", "upstream is down"),
    );
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await Promise.resolve();
    flush();

    expect(view.getByText("This computer cannot be reached.")).toBeTruthy();
    expect(view.getByText(/may be offline or asleep/)).toBeTruthy();
  });

  it("keeps the generic failure when a supplied Hosted config leaves the mode out", async () => {
    localStorage.setItem("neha.deploymentMode", "local");
    vi.spyOn(api, "connectStart").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = renderView({ deployment_mode: undefined });

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await Promise.resolve();
    flush();

    // A supplied configuration is authoritative: no mode there means Hosted,
    // even when an older visit cached "local" on this origin.
    expect(view.getByText("Could not connect")).toBeTruthy();
    expect(view.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("falls back to the remembered Local mode only when no config was supplied", async () => {
    localStorage.setItem("neha.deploymentMode", "local");
    vi.spyOn(api, "connectStart").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = render(() => <ConnectView config={null} pair="nonce-1" onAuthed={() => {}} />);

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await Promise.resolve();
    flush();

    expect(view.getByText("This computer cannot be reached.")).toBeTruthy();
    expect(view.getByText(/may be offline or asleep/)).toBeTruthy();
  });

  it("turns a Local poll's 502 into the offline state", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectStart").mockResolvedValue({ ...started, interval: 1 });
    vi.spyOn(api, "connectPoll").mockRejectedValue(
      new ApiError(502, "bad_gateway", "the proxy lost the Space"),
    );
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(1_000);
    flush();

    expect(view.getByText("This computer cannot be reached.")).toBeTruthy();
  });

  it("resumes the started request after a poll network failure", async () => {
    vi.useFakeTimers();
    const start = vi
      .spyOn(api, "connectStart")
      .mockResolvedValue({ ...started, device: "device-1", interval: 1 });
    const poll = vi
      .spyOn(api, "connectPoll")
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValue({ status: "pending" });
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(0);
    flush();
    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(view.getByText("This computer cannot be reached.")).toBeTruthy();
    expect(start).toHaveBeenCalledOnce();

    // Retry resumes the request already on the computer's screen: the code
    // stays, the binding is untouched, and only the poll continues.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    expect(view.getByText("ABCD-1234")).toBeTruthy();
    expect(start).toHaveBeenCalledOnce();

    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(poll).toHaveBeenCalledTimes(2);
    expect(poll).toHaveBeenLastCalledWith("device-1");
    expect(start).toHaveBeenCalledOnce();
  });

  it("resumes a started request even when the configuration could not be read", async () => {
    vi.useFakeTimers();
    const retryConfig = vi.fn();
    const start = vi
      .spyOn(api, "connectStart")
      .mockResolvedValue({ ...started, device: "device-1", interval: 1 });
    const poll = vi
      .spyOn(api, "connectPoll")
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValue({ status: "pending" });
    const view = render(() => (
      <ConnectView config={null} pair="nonce-1" onAuthed={() => {}} onRetryConfig={retryConfig} />
    ));

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(0);
    flush();
    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    // No local mode is known, so the failure is generic, but the code on the
    // computer is still the one this page started.
    expect(view.getByText("Could not connect")).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    // Retry must not remount the view through a configuration read: that would
    // discard the device the computer is still showing.
    expect(retryConfig).not.toHaveBeenCalled();
    expect(view.getByText("ABCD-1234")).toBeTruthy();
    expect(start).toHaveBeenCalledOnce();

    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(poll).toHaveBeenCalledTimes(2);
    expect(poll).toHaveBeenLastCalledWith("device-1");
  });

  it("starts a new ceremony when no request was started", async () => {
    vi.useFakeTimers();
    const start = vi
      .spyOn(api, "connectStart")
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockResolvedValue({ ...started, device: "device-2", interval: 60 });
    vi.spyOn(api, "connectPoll").mockResolvedValue({ status: "pending" });
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(view.getByText("This computer cannot be reached.")).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(start).toHaveBeenCalledTimes(2);
    expect(view.getByText("ABCD-1234")).toBeTruthy();
  });

  it("starts a new ceremony after the request is gone", async () => {
    vi.useFakeTimers();
    const start = vi
      .spyOn(api, "connectStart")
      .mockResolvedValueOnce({ ...started, device: "device-1", interval: 1 })
      .mockResolvedValueOnce({ ...started, device: "device-2", interval: 1 });
    const poll = vi
      .spyOn(api, "connectPoll")
      .mockRejectedValue(new ApiError(404, "not_found", "the request is gone"));
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(0);
    flush();
    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(view.getByText("This code expired")).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Request a new code" })));
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(start).toHaveBeenCalledTimes(2);

    await vi.advanceTimersByTimeAsync(1_000);
    flush();
    expect(poll).toHaveBeenLastCalledWith("device-2");
  });

  it("keeps the generic failure on a Hosted Space", async () => {
    vi.spyOn(api, "connectStart").mockRejectedValue(new TypeError("Failed to fetch"));
    const view = renderView({ deployment_mode: "standalone" });

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await Promise.resolve();
    flush();

    expect(view.getByText("Could not connect")).toBeTruthy();
    expect(view.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("starts offline when the configuration could not be read, and retries the read", async () => {
    const retry = vi.fn();
    const start = vi.spyOn(api, "connectStart");
    const view = render(() => (
      <ConnectView
        config={null}
        pair="nonce-1"
        onAuthed={() => {}}
        initiallyOffline
        onRetryConfig={retry}
      />
    ));

    expect(view.getByText("This computer cannot be reached.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));

    expect(retry).toHaveBeenCalledOnce();
    expect(start).not.toHaveBeenCalled();
  });

  it("stops polling when the page goes away", async () => {
    vi.useFakeTimers();
    vi.spyOn(api, "connectStart").mockResolvedValue({ ...started, interval: 1 });
    const poll = vi.spyOn(api, "connectPoll").mockResolvedValue({ status: "pending" });
    const view = renderView();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Request a connection to this device" })),
    );
    await vi.advanceTimersByTimeAsync(1_000);
    expect(poll).toHaveBeenCalledOnce();

    view.unmount();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(poll).toHaveBeenCalledOnce();
  });

  it("shows a signed-in browser the connected state", () => {
    const view = renderView({ account: signedIn });

    expect(view.getByText("Connected")).toBeTruthy();
    expect(view.getByRole("link", { name: "Open Neha" }).getAttribute("href")).toBe("/");
    expect(view.queryByRole("button", { name: "Request a connection to this device" })).toBeNull();
  });
});
