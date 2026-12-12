import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import TerminalApprovalPage from "./TerminalApprovalPage";

const account = { display_name: "Ada", role: "owner" };
const approval = {} as Awaited<ReturnType<typeof api.deviceApprove>>;

const invitation = {
  client: "Mac Chrome",
  expires_in: 900,
  client_kind: "desktop",
  space: { space_name: "产品设计", inviter: "陈澄", role: "member" },
};

function renderPage(code: string | null = "ABCD-EFGH") {
  return render(() => (
    <TerminalApprovalPage
      account={account}
      code={code}
      onLeave={() => undefined}
      onOpenSessions={() => undefined}
    />
  ));
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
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
    expect(approve).toHaveBeenCalledWith("ABCD-EFGH");
  });

  it("keeps a browser client's own sign-in wording", async () => {
    vi.spyOn(api, "devicePreview").mockResolvedValue({
      client: "iPhone Safari",
      expires_in: 900,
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
});
