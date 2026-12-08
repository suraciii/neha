import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { space, TOTP_CODE } from "@/test/fakeSpace";
import {
  button,
  element,
  maybeButton,
  openSettingsSection,
  panelText,
  renderApp,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

describe("Authenticator settings", () => {
  useView();

  const secret = "JBSWY3DPEHPK3PXP";

  async function openSettings(section = "Account") {
    const view = renderApp();
    await openSettingsSection(view, section);
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    return view;
  }

  afterEach(() => {
    Reflect.deleteProperty(navigator, "clipboard");
  });

  it("adds an Authenticator with its one-time key and confirms the code", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = await openSettings();
    await waitFor(() => expect(button(view, "Add an Authenticator")).toBeTruthy());
    const add = button(view, "Add an Authenticator");
    expect(add.classList.contains("btn--quiet")).toBe(true);
    expect(add.classList.contains("btn--primary")).toBe(false);
    expect(add.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-plus");
    flush(() => fireEvent.click(add));
    await waitFor(() =>
      expect(element(view, 'svg[aria-label="Authenticator QR code"]')).toBeTruthy(),
    );
    expect(panelText(view, "Account")).toContain("JBSWY3DPEHPK3PXP");
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(view, 'input[name="authenticator_confirm_code"]'),
      ),
    );
    flush(() => fireEvent.click(button(view, "Copy key")));
    await waitFor(() => expect(button(view, "Key copied")).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith(secret);
    flush(() =>
      fireEvent.input(element(view, 'input[name="authenticator_confirm_code"]'), {
        target: { value: TOTP_CODE },
      }),
    );
    flush(() => fireEvent.click(button(view, "Confirm")));
    await waitFor(() => expect(panelText(view, "Account")).toContain("Authenticator is on"));
    const enabledRow = button(view, "Remove").closest(".detail-row");
    expect(enabledRow?.querySelector(".detail-row__label")?.textContent).toBe("Authenticator");
    expect(enabledRow?.textContent).not.toContain("Authenticator —");
    expect(panelText(view, "Account")).not.toContain("JBSWY3DPEHPK3PXP");
    expect(maybeButton(view, "Key copied")).toBeNull();
    expect(view.container.querySelector('input[name="authenticator_confirm_code"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Remove")));
    expect(space.frames.filter((frame) => frame.name === "authenticator_start")).toEqual([
      { name: "authenticator_start", args: undefined },
    ]);
    expect(space.frames.filter((frame) => frame.name === "authenticator_confirm")).toEqual([
      { name: "authenticator_confirm", args: { code: "123456" } },
    ]);
    expect(space.frames.filter((frame) => frame.name === "user_list").length).toBeGreaterThan(1);
  });

  it("keeps the key selectable when copying is refused and clears it on Cancel", async () => {
    const writeText = vi.fn().mockRejectedValue(new Error("clipboard denied"));
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = await openSettings();
    await waitFor(() => expect(button(view, "Add an Authenticator")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Add an Authenticator")));
    await waitFor(() => expect(panelText(view, "Account")).toContain(secret));

    flush(() => fireEvent.click(button(view, "Copy key")));
    await waitFor(() =>
      expect(panelText(view, "Account")).toContain(
        "The key could not be copied. Select it and copy it yourself.",
      ),
    );
    expect(writeText).toHaveBeenCalledWith(secret);
    expect(panelText(view, "Account")).toContain(secret);

    flush(() => fireEvent.click(button(view, "Cancel")));
    expect(panelText(view, "Account")).not.toContain(secret);
    expect(panelText(view, "Account")).not.toContain("The key could not be copied");
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Add an Authenticator")));
  });

  it("keeps a refused confirmation focused in its form and clears it on Escape", async () => {
    const view = await openSettings();
    await waitFor(() => expect(button(view, "Add an Authenticator")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Add an Authenticator")));
    const input = await waitFor(() => element(view, 'input[name="authenticator_confirm_code"]'));
    flush(() => fireEvent.input(input, { target: { value: "000000" } }));
    flush(() => fireEvent.click(button(view, "Confirm")));

    await waitFor(() =>
      expect(element(view, ".dialog__error").textContent).toContain("The code is not correct."),
    );
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(panelText(view, "Account")).toContain(secret);

    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Add an Authenticator")));
    expect(panelText(view, "Account")).not.toContain(secret);
    expect(element(view, ".settings")).toBeTruthy();
  });

  it("removes an Authenticator only after a code", async () => {
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, authenticator: true } : user,
    );
    const view = await openSettings();
    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove")));
    flush(() =>
      fireEvent.input(element(view, 'input[name="authenticator_remove_code"]'), {
        target: { value: TOTP_CODE },
      }),
    );
    flush(() => fireEvent.click(button(view, "Confirm")));
    await waitFor(() => expect(panelText(view, "Account")).toContain("Authenticator is off"));
    const disabledRow = button(view, "Add an Authenticator").closest(".detail-row");
    expect(disabledRow?.querySelector(".detail-row__label")?.textContent).toBe("Authenticator");
    expect(disabledRow?.textContent).not.toContain("Authenticator —");
    expect(view.container.querySelector('input[name="authenticator_remove_code"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Add an Authenticator")));
    expect(space.frames.filter((frame) => frame.name === "authenticator_remove")).toEqual([
      { name: "authenticator_remove", args: { code: "123456" } },
    ]);
    expect(space.frames.filter((frame) => frame.name === "user_list").length).toBeGreaterThan(1);
  });

  it("lets an Admin reset a User's Authenticator after confirmation", async () => {
    space.users = space.users.map((user) =>
      user.id === "u2" ? { ...user, authenticator: true } : user,
    );
    const view = await openSettings("Members");
    await waitFor(() => expect(panelText(view, "Members")).toContain("Authenticator · On"));
    const row = Array.from(view.container.querySelectorAll<HTMLElement>(".row")).find((known) =>
      known.querySelector(".row__name")?.textContent?.includes("Grace"),
    );
    if (!row) throw new Error("no Grace row");
    const reset = Array.from(row.querySelectorAll("button")).find(
      (known) => known.textContent?.trim() === "Reset Authenticator",
    );
    if (!reset) throw new Error("no Reset Authenticator button");
    flush(() => fireEvent.click(reset));
    expect(panelText(view, "Members")).toContain("Confirm reset");
    expect(panelText(view, "Members")).toContain(
      "This removes Grace's Authenticator. They can add one again from Account.",
    );
    expect(space.frames.filter((frame) => frame.name === "authenticator_reset")).toEqual([]);
    flush(() => fireEvent.click(button(view, "Confirm reset")));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Authenticator reset"),
    );
    expect(panelText(view, "Members")).not.toContain("Authenticator · On");
    expect(space.frames.filter((frame) => frame.name === "authenticator_reset")).toEqual([
      { name: "authenticator_reset", args: { user: "u2" } },
    ]);
    expect(space.users.find((user) => user.id === "u2")?.authenticator).toBe(false);
    expect(space.frames.filter((frame) => frame.name === "user_list").length).toBeGreaterThan(1);
  });

  it("shows a Member the indicator without an Admin's reset action", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === "u2"
        ? { ...user, authenticator: true }
        : user.id === space.account.id
          ? { ...user, role: "member" }
          : user,
    );
    const view = await openSettings("Members");
    await waitFor(() => expect(panelText(view, "Members")).toContain("Authenticator · On"));
    expect(maybeButton(view, "Reset Authenticator")).toBeNull();
  });
});
