import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DevicePreview } from "@/shared/api";
import { api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import TerminalApprovalPage from "./TerminalApprovalPage";

const account = { display_name: "Ada", role: "owner" };
const approval = {} as Awaited<ReturnType<typeof api.deviceApprove>>;

const invitation = {
  client: "Mac Chrome",
  expires_in: 900,
  client_kind: "desktop",
  invitation: true,
  space: { space_name: "产品设计", inviter: "陈澄", role: "member" },
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((accept) => {
    resolve = accept;
  });
  return { promise, resolve };
}

function renderPage(code: string | null = "ABCD-EFGH", onLeave: () => void = () => undefined) {
  return render(() => (
    <TerminalApprovalPage
      account={account}
      code={code}
      onLeave={onLeave}
      onOpenSessions={() => undefined}
    />
  ));
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
});

describe("TerminalApprovalPage", () => {
  it("names the Space, its inviter, and the desktop app before approval", async () => {
    const preview = vi.spyOn(api, "devicePreview").mockResolvedValue(invitation);
    const view = renderPage();

    await waitFor(() => expect(view.container.textContent).toContain("Join “产品设计”"));

    expect(preview).toHaveBeenCalledWith("ABCD-EFGH");
    const copy = view.container.textContent ?? "";
    // The desktop app reuses the browser client: its user agent is not the
    // name the reader met.
    expect(copy).toContain("陈澄 invited you");
    expect(copy).toContain("Neha Desktop");
    expect(copy).not.toContain("Mac Chrome");
    expect(view.getByRole("button", { name: "Join and sign in to desktop" })).toBeTruthy();

    flush(() => setLocale("zh-CN"));
    expect(view.container.textContent).toContain("加入「产品设计」");
    expect(view.container.textContent).toContain("陈澄 邀请你");
    expect(view.getByRole("button", { name: "加入并登录桌面端" })).toBeTruthy();
  });

  it("sends the reader back to the desktop app after approval", async () => {
    vi.spyOn(api, "devicePreview").mockResolvedValue(invitation);
    const approve = vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = renderPage();

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Join and sign in to desktop" })).toBeTruthy(),
    );
    fireEvent.click(view.getByRole("button", { name: "Join and sign in to desktop" }));

    await waitFor(() =>
      expect(view.getByText("Allowed. You can return to Neha Desktop.")).toBeTruthy(),
    );
    expect(view.container.querySelector(".terminal-approval__title")?.textContent).toBe(
      "Neha Desktop signed in",
    );
    expect(approve).toHaveBeenCalledWith("ABCD-EFGH");
  });

  it("keeps a browser client's own sign-in wording", async () => {
    vi.spyOn(api, "devicePreview").mockResolvedValue({
      client: "iPhone Safari",
      expires_in: 900,
      invitation: true,
      space: { space_name: "产品设计", inviter: "陈澄", role: "member" },
    });
    vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = renderPage();

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Join and allow sign-in" })).toBeTruthy(),
    );
    const copy = view.container.textContent ?? "";
    expect(copy).toContain("iPhone Safari");
    expect(copy).toContain("Join “产品设计”");
    expect(copy).not.toContain("Neha Desktop");

    fireEvent.click(view.getByRole("button", { name: "Join and allow sign-in" }));
    await waitFor(() => expect(view.getByText(/Return to your terminal/)).toBeTruthy());
    expect(view.container.textContent ?? "").not.toContain(
      "Allowed. You can return to Neha Desktop.",
    );
  });

  it("waits for the preview before it allows approval", async () => {
    const preview = deferred<DevicePreview>();
    vi.spyOn(api, "devicePreview").mockReturnValue(preview.promise);
    const view = renderPage();

    const allow = view.getByRole<HTMLButtonElement>("button", { name: "Allow" });
    expect(allow.disabled).toBe(true);
    expect(view.container.textContent).toContain("Checking this request…");

    preview.resolve({ client: "pluto", expires_in: 900, invitation: false });
    await waitFor(() => expect(allow.disabled).toBe(false));
    expect(view.container.textContent).not.toContain("Checking this request…");
  });

  it("retries a preview that could not be read", async () => {
    const preview = vi
      .spyOn(api, "devicePreview")
      .mockRejectedValueOnce(new TypeError("the network failed"))
      .mockResolvedValueOnce({ client: "pluto", expires_in: 900, invitation: false });
    const view = renderPage();

    await waitFor(() =>
      expect(view.container.textContent).toContain("This request could not be checked."),
    );
    const allow = view.getByRole<HTMLButtonElement>("button", { name: "Allow" });
    expect(allow.disabled).toBe(true);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(allow.disabled).toBe(false));
    expect(preview).toHaveBeenCalledTimes(2);
    expect(preview).toHaveBeenLastCalledWith("ABCD-EFGH");
  });

  it("refuses a request whose invitation no longer opens its Space", async () => {
    vi.spyOn(api, "devicePreview").mockResolvedValue({
      client: "Mac Chrome",
      expires_in: 900,
      client_kind: "desktop",
      invitation: true,
    });
    const onLeave = vi.fn();
    const view = renderPage("ABCD-EFGH", onLeave);

    await waitFor(() =>
      expect(view.container.textContent).toContain("This invitation is no longer available."),
    );
    expect(view.queryByRole("button", { name: "Join and sign in to desktop" })).toBeNull();
    expect(view.queryByRole("button", { name: "Allow" })).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Back" })));
    expect(onLeave).toHaveBeenCalled();
  });

  it("keeps the ordinary device approval when no invitation is carried", async () => {
    vi.spyOn(api, "devicePreview").mockResolvedValue({
      client: "pluto",
      expires_in: 900,
      invitation: false,
    });
    const approve = vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = renderPage();

    const allow = view.getByRole<HTMLButtonElement>("button", { name: "Allow" });
    await waitFor(() => expect(allow.disabled).toBe(false));
    expect(view.container.textContent).toContain("Match the code shown on your terminal.");

    flush(() => fireEvent.click(allow));
    await waitFor(() => expect(approve).toHaveBeenCalledWith("ABCD-EFGH"));
    await waitFor(() =>
      expect(view.container.querySelector(".terminal-approval__title")?.textContent).toBe(
        "Terminal signed in",
      ),
    );
  });

  it("describes a desktop approval without terminal wording", async () => {
    vi.spyOn(api, "devicePreview").mockResolvedValue(invitation);
    const approve = vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = renderPage();

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Join and sign in to desktop" })).toBeTruthy(),
    );
    const copy = view.container.textContent ?? "";
    expect(copy).toContain("Match the code shown in Neha Desktop.");
    expect(copy).toContain("Once allowed, this computer acts as you");
    expect(copy).not.toContain("terminal");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Join and sign in to desktop" })));
    await waitFor(() => expect(approve).toHaveBeenCalledWith("ABCD-EFGH"));
  });

  it("names Neha for Android and triggers neha://auth-done on approval", async () => {
    vi.spyOn(api, "devicePreview").mockResolvedValue({
      client: "Android Chrome",
      expires_in: 900,
      client_kind: "android",
      invitation: false,
    });
    const approve = vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => undefined);
    const view = renderPage();

    const allow = view.getByRole<HTMLButtonElement>("button", { name: "Allow" });
    await waitFor(() => expect(allow.disabled).toBe(false));
    expect(view.container.textContent).toContain("Neha for Android");
    expect(view.container.textContent).not.toContain("Android Chrome");

    flush(() => setLocale("zh-CN"));
    expect(view.container.textContent).toContain("Neha Android 客户端");
    flush(() => setLocale("en-US"));

    fireEvent.click(allow);
    await waitFor(() => expect(approve).toHaveBeenCalledWith("ABCD-EFGH"));
    await waitFor(() => expect(assign).toHaveBeenCalledWith("neha://auth-done"));
    const returnLink = view.getByRole<HTMLAnchorElement>("link", { name: "Return to Neha" });
    expect(returnLink.getAttribute("href")).toBe("neha://auth-done");
    expect(view.container.querySelector(".terminal-approval__title")?.textContent).toBe(
      "Neha for Android signed in",
    );

    flush(() => setLocale("zh-CN"));
    expect(view.getByRole("link", { name: "返回 Neha" }).getAttribute("href")).toBe(
      "neha://auth-done",
    );
  });

  it("keeps the Console history state while the device address changes", async () => {
    window.history.replaceState({ surface: "console", step: 2, entry: true }, "", "/device");
    vi.spyOn(api, "devicePreview").mockResolvedValue({
      client: "pluto",
      expires_in: 900,
      invitation: false,
    });
    vi.spyOn(api, "deviceApprove").mockResolvedValue(approval);
    const view = renderPage(null);

    const field = view.getByLabelText("Sign-in code");
    flush(() => fireEvent.input(field, { target: { value: "ABCD-EFGH" } }));
    flush(() => fireEvent.submit(field.closest("form") as HTMLFormElement));
    await waitFor(() => expect(window.location.search).toBe("?code=ABCD-EFGH"));
    expect(window.history.state).toEqual({ surface: "console", step: 2, entry: true });

    const allow = view.getByRole<HTMLButtonElement>("button", { name: "Allow" });
    await waitFor(() => expect(allow.disabled).toBe(false));
    flush(() => fireEvent.click(allow));
    await waitFor(() => expect(view.getByText(/Return to your terminal/)).toBeTruthy());
    expect(window.location.pathname).toBe("/device");
    expect(window.location.search).toBe("");
    expect(window.history.state).toEqual({ surface: "console", step: 2, entry: true });
  });
});
