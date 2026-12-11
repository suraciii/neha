import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError, api, type DeploymentConfig, type HostAccount } from "@/shared/api";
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
  origin: "https://space.test",
  email_verification: false,
  password_login: true,
  external_providers: [],
  deployment_mode: "local",
  external_origin: "https://phone.space.test",
  connect_enabled: true,
  account: null,
};

const local: DeploymentConfig = { ...config, external_origin: "https://phone.space.test" };
const paired = {
  nonce: "nonce-1",
  connect_url: "https://phone.space.test/connect?pair=nonce-1",
  expires_in: 300,
};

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

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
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

  it("says remote access is off without an external origin", () => {
    const view = render(() => (
      <PhoneConnectSection
        deployment={{ ...config, external_origin: undefined, connect_enabled: false }}
      />
    ));

    expect(view.getByText(/Remote access is off/)).toBeTruthy();
    expect(view.container.textContent).toContain("neha serve --domain <host>");
    expect(view.queryByRole("button", { name: /Connect phone/ })).toBeNull();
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
    expect(screen.getByRole("img", { name: "Connection QR code" })).toBeTruthy();
    expect(screen.getByText(paired.connect_url)).toBeTruthy();
    expect(state).not.toHaveBeenCalled();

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
    expect(
      screen.getByText("The phone is signed in. It is listed in the Sessions list below."),
    ).toBeTruthy();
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
