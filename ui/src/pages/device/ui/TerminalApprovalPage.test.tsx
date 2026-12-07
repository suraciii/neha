import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import TerminalApprovalPage from "./TerminalApprovalPage";

const account = { display_name: "Ada", role: "owner" };

function answer(body: unknown, status = 200): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function renderPage(code: string | null = "ABCD-2345") {
  const onLeave = vi.fn();
  const onOpenSessions = vi.fn();
  const view = render(() => (
    <TerminalApprovalPage
      account={account}
      code={code}
      onLeave={onLeave}
      onOpenSessions={onOpenSessions}
    />
  ));
  return { view, onLeave, onOpenSessions };
}

beforeEach(() => {
  setLocale("en-US");
  history.replaceState({}, "", "/device?code=ABCD-2345");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState({}, "", "/");
});

describe("terminal approval", () => {
  it("reads the preview from the Host endpoint and never focuses Allow first", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ client: "pluto · pts-2", expires_in: 900 }));
    const { view } = renderPage();

    await waitFor(() =>
      expect(view.container.querySelector(".terminal-approval__title")?.textContent).toBe(
        'Terminal "pluto · pts-2" wants to sign in as Ada (Owner)',
      ),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/devices/preview",
      expect.objectContaining({
        method: "POST",
        credentials: "include",
        body: JSON.stringify({ code: "ABCD-2345" }),
      }),
    );
    expect(document.activeElement).not.toBe(view.getByRole("button", { name: "Allow" }));
    expect(document.activeElement).toBe(view.container.querySelector(".terminal-approval__title"));
  });

  it("approves once and clears the code from the address bar", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ client: "pluto", expires_in: 900 }))
      .mockResolvedValueOnce(answer({ account: { id: "a1" }, already_bound: false }));
    const { view, onOpenSessions } = renderPage();
    await waitFor(() => expect(view.getByRole("button", { name: "Allow" })).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Allow" })));

    await waitFor(() =>
      expect(view.container.querySelector(".terminal-approval__title")?.textContent).toBe(
        "Terminal signed in",
      ),
    );
    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      "/api/host/devices/approve",
      expect.objectContaining({
        method: "POST",
        credentials: "include",
        body: JSON.stringify({ code: "ABCD-2345" }),
      }),
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage in Sessions" })));
    expect(onOpenSessions).toHaveBeenCalledOnce();
  });

  it("declines once and Escape never declines", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ client: "pluto", expires_in: 900 }))
      .mockResolvedValueOnce(answer(null, 204));
    const { view } = renderPage();
    await waitFor(() => expect(view.getByRole("button", { name: "Decline" })).toBeTruthy());

    flush(() => fireEvent.keyDown(view.getByRole("button", { name: "Allow" }), { key: "Escape" }));
    expect(fetchSpy).toHaveBeenCalledOnce();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Decline" })));

    await waitFor(() =>
      expect(view.container.querySelector(".terminal-approval__title")?.textContent).toBe(
        "Cancelled. The terminal will not sign in",
      ),
    );
    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      "/api/host/devices/deny",
      expect.objectContaining({
        method: "POST",
        credentials: "include",
        body: JSON.stringify({ code: "ABCD-2345" }),
      }),
    );
  });

  it("shows the invalid state for a refused code", async () => {
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ code: "not_found", message: "no such device login" }, 404))
      .mockResolvedValueOnce(answer({ code: "not_found", message: "no such device login" }, 404));
    const { view } = renderPage();
    await waitFor(() => expect(view.getByRole("button", { name: "Allow" })).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Allow" })));

    await waitFor(() =>
      expect(view.container.querySelector(".terminal-approval__title")?.textContent).toBe(
        "That code isn't valid or has expired",
      ),
    );
    expect(location.search).toBe("");
  });
});
