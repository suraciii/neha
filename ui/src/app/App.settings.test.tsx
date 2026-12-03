// The Settings dialog's own behavior: it is modal, it holds the keyboard while
// it is open, Escape closes it, and the account menu gets the focus back.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import {
  button,
  element,
  mobile,
  openSettingsSurface,
  panelText,
  renderApp,
  settingsSection,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

// Every control the dialog holds that can take focus, in the order Tab walks
// them: the same set the dialog's own trap keeps the keyboard inside.
function focusables(view: View): HTMLElement[] {
  return Array.from(
    element(view, ".settings").querySelectorAll<HTMLElement>(
      'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
    ),
  );
}

describe("the Settings dialog", () => {
  useView();

  it("is a modal dialog that opens on its Close control", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const dialog = element<HTMLElement>(view, ".settings");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.getAttribute("aria-labelledby")).toBe("settings-title");
    // The keyboard lands on Close, so a keyboard reader can leave at once.
    expect(document.activeElement).toBe(element(view, ".dialog__close"));
  });

  it("keeps Tab inside the dialog and closes on Escape", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);

    // The dialog's data settles first: the section offers its one action, and
    // the trap walks the controls that can take focus now.
    await waitFor(() => expect(button(view, "Add Provider")).toBeTruthy());
    const stops = () => focusables(view);
    const first = () => stops()[0];
    const last = () => stops()[stops().length - 1];

    // Tab on the last control wraps to the first, and Shift+Tab on the first
    // wraps to the last: the dialog is modal, so the client behind it holds no
    // stop on the way.
    last()?.focus();
    flush(() => fireEvent.keyDown(last() as HTMLElement, { key: "Tab" }));
    expect(document.activeElement).toBe(first());
    first()?.focus();
    flush(() => fireEvent.keyDown(first() as HTMLElement, { key: "Tab", shiftKey: true }));
    expect(document.activeElement).toBe(last());

    // Escape closes the dialog and gives the account menu the focus back.
    flush(() => fireEvent.keyDown(last() as HTMLElement, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));
  });

  it("keeps the keyboard when a press lands on the dialog's words", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    // A press on the title takes a browser's focus to the page body; the
    // dialog's keys must still be the dialog's.
    (document.activeElement as HTMLElement).blur();
    expect(document.activeElement).toBe(document.body);
    flush(() => fireEvent.keyDown(document, { key: "Tab" }));
    expect(document.activeElement).toBe(element(view, ".dialog__close"));
    (document.activeElement as HTMLElement).blur();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));
  });

  it("pulls a focus that lands outside the dialog back inside it", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    element<HTMLElement>(view, ".roster__new").focus();
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".dialog__close")));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
  });

  it("closes from its Close control and remembers the section", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    expect(panelText(view, "Members")).toContain("Grace");
    expect(panelText(view, "Members")).toContain("Linus");

    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));

    // The dialog reopens on the section this User chose last.
    await openSettingsSurface(view);
    await waitFor(() => expect(panelText(view, "Members")).toBeTruthy());
    expect(settingsSection(view, "Members").getAttribute("aria-current")).toBe("page");
    // The pane shows one section, and it is the remembered one.
    expect(view.container.querySelectorAll(".settings__pane .settings-section")).toHaveLength(1);
  });

  it("keeps the keyboard when the phone's list leaves the screen", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    // The pane's Back holds the keyboard once it opens.
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".settings__back")));
    (document.activeElement as HTMLElement).blur();
    flush(() => fireEvent.keyDown(document, { key: "Tab" }));
    expect(element(view, ".settings").contains(document.activeElement)).toBe(true);
    (document.activeElement as HTMLElement).blur();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
  });

  it("gives the account menu its focus back when the sheet closes on a phone", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    // The sheet's Close is the dialog's own step back on a phone.
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));
  });

  it("keeps a phone pane's Back in the fixed head and returns focus to its row", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    // The list's head names the surface itself, and no Back leads out of it.
    expect(element(view, ".dialog__title").textContent).toBe("Settings");
    expect(view.container.querySelector(".dialog__head .settings__back")).toBeNull();

    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    // The head stays above the scrolling body and names the section, so the
    // pane keeps no Back of its own and repeats no title.
    const head = element<HTMLElement>(view, ".settings .dialog__head");
    expect(head.contains(element(view, ".settings__back"))).toBe(true);
    expect(element(view, ".settings__body").contains(element(view, ".settings__back"))).toBe(false);
    expect(element(view, ".dialog__title").textContent).toBe("Members");
    // Back holds the keyboard as the pane opens.
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".settings__back")));

    flush(() => fireEvent.click(element(view, ".settings__back")));
    await waitFor(() => expect(view.container.querySelector(".settings__back")).toBeNull());
    expect(element(view, ".dialog__title").textContent).toBe("Settings");
    // The list takes the keyboard back on the row that opened the pane, so a
    // keyboard reader is not left on a control that left the screen.
    await waitFor(() => expect(document.activeElement).toBe(settingsSection(view, "Members")));
  });

  it("opens the sheet on its list after a section was chosen", async () => {
    // On a phone the list is the dialog's first screen every time: a pane's
    // Back returns to the list, so the list is what stands behind it.
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());

    await openSettingsSurface(view);
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    expect(view.container.querySelector(".settings__pane")).toBeNull();
  });

  it("opens every section it lists, with no dead panel", async () => {
    // The dialog's list is the whole navigation: each item it shows opens a
    // section with its own heading and content.
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const names = [
      "Models",
      "Computers",
      "Vault",
      "Members",
      "Invitations",
      "Devices",
      "Sending",
      "Notifications",
      "Catalog",
      "Account",
      "Appearance",
    ];
    for (const name of names) {
      flush(() => fireEvent.click(settingsSection(view, name)));
      await waitFor(() => expect(panelText(view, name)).toBeTruthy());
      expect(settingsSection(view, name).getAttribute("aria-current")).toBe("page");
    }
    // Every section stays on the list, including the last one chosen.
    expect(view.container.querySelectorAll(".settings__item")).toHaveLength(names.length);
  });

  it("groups the section list by the context each section serves", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const listed = Array.from(view.container.querySelectorAll<HTMLElement>(".settings__group")).map(
      (group) => ({
        title: group.querySelector(".settings__group-title")?.textContent,
        sections: Array.from(group.querySelectorAll(".settings__item")).map((item) =>
          item.textContent?.trim(),
        ),
      }),
    );
    expect(listed).toEqual([
      { title: "Space", sections: ["Models", "Computers", "Catalog"] },
      { title: "Team", sections: ["Members", "Invitations"] },
      {
        title: "Personal",
        sections: ["Vault", "Devices", "Sending", "Notifications", "Account", "Appearance"],
      },
    ]);
    // The first group is the one the wide pane opens on.
    expect(element(view, ".settings__item").textContent?.trim()).toBe("Models");
  });

  it("leaves Invitations out of a Member's Team group", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const groups = Array.from(view.container.querySelectorAll<HTMLElement>(".settings__group"));
    expect(groups).toHaveLength(3);
    const team = groups.find(
      (group) => group.querySelector(".settings__group-title")?.textContent === "Team",
    );
    expect(
      Array.from(team?.querySelectorAll(".settings__item") ?? []).map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["Members"]);
    expect(
      Array.from(view.container.querySelectorAll(".settings__item")).some(
        (item) => item.textContent?.trim() === "Invitations",
      ),
    ).toBe(false);
  });
});
