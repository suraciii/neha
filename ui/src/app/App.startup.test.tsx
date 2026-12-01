// What the page asks the Space when it opens, and that every read it sends
// travels in a frame the Space's own decoder accepts. The fake Space refuses a
// frame whose args shape the real decoder would refuse, so a call site that
// names the wrong shape cannot reach its first Chat.
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import App from "@/app/App";
import { ApiError, api } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { button, element, mobile, openChat, renderApp, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

describe("App startup", () => {
  it("opens Devices with the terminal code from a one-step link", async () => {
    history.replaceState({}, "", "/device?code=ABCD-EFGH");
    const view = renderApp();
    try {
      await waitFor(() => expect(view.container.querySelector(".settings")).toBeTruthy());
      expect(element(view, ".settings-section__title").textContent).toBe("Devices");
      expect(element<HTMLInputElement>(view, 'input[name="device_code"]').value).toBe("ABCD-EFGH");
      expect(location.pathname).toBe("/");
      expect(location.search).toBe("");
      expect(space.deviceApprovals).toEqual([]);
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("keeps a signed-out browser's code until sign-in, including on a phone", async () => {
    history.replaceState({}, "", "/device?code=ABCD-EFGH");
    mobile();
    vi.spyOn(api, "me").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    vi.spyOn(api, "login").mockResolvedValue(space.account);
    const view = render(() => <App />);
    try {
      await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
      expect(view.container.querySelector(".settings")).toBeNull();
      expect(location.pathname).toBe("/");
      expect(location.search).toBe("");

      flush(() => {
        fireEvent.input(element(view, 'input[name="display_name"]'), {
          target: { value: "Ada" },
        });
        fireEvent.input(element(view, 'input[name="password"]'), {
          target: { value: "password1" },
        });
      });
      flush(() => fireEvent.click(button(view, "Sign in")));

      await waitFor(() => expect(view.container.querySelector(".settings")).toBeTruthy());
      expect(element(view, ".settings-section__title").textContent).toBe("Devices");
      expect(element<HTMLInputElement>(view, 'input[name="device_code"]').value).toBe("ABCD-EFGH");
      expect(space.deviceApprovals).toEqual([]);
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("shows an invitation even when the browser is already signed in", async () => {
    history.replaceState({}, "", "/invite#secret1");
    const view = renderApp();
    try {
      // The Space answers `/api/me` with an account, and the invitation page
      // still opens: it joins a new User, not the signed-in one.
      await waitFor(() => expect(view.container.querySelector(".auth")).toBeTruthy());
      expect(view.container.textContent).toContain("Join this Space");
      expect(view.container.querySelector(".roster")).toBeNull();
    } finally {
      history.replaceState({}, "", "/");
    }
  });

  it("loads the workspace through frames the Space's decoder accepts", async () => {
    const view = await openChat();

    // The fake Space refuses a unit command that carries args and an argument
    // command that carries none, so these four reads arriving is the call sites
    // naming the shape the real decoder needs.
    expect(space.asked.slice(0, 4)).toEqual([
      "provider_list",
      "model_list",
      "bot_list",
      "chat_list",
    ]);
    // The lists loaded: the Chat they named is open and nothing failed.
    expect(view.container.querySelector("form.composer")).toBeTruthy();
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
  });
});
