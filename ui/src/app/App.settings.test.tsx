// Cross-surface shell coordination for the Settings dialog: URL deep-linking,
// focus return to the roster account menu, section memory across desktop vs
// mobile reopens, live record-event gating for approval preferences, and shared
// Computer read arbitration between background record events and Settings.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import {
  drain,
  mobile,
  openSettingsSection,
  openSettingsSurface,
  panelText,
  record,
  renderApp,
  settingsSection,
  useView,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

function getDialog(view: View): HTMLElement {
  return within(view.baseElement).getByRole("dialog");
}

function queryDialog(view: View): HTMLElement | null {
  return within(view.baseElement).queryByRole("dialog");
}

function accountButton(view: View): HTMLButtonElement {
  return within(view.container).getByRole("button", { name: /Ada/ }) as HTMLButtonElement;
}

function approvalButton(view: View, name: RegExp): HTMLButtonElement {
  return within(within(getDialog(view)).getByRole("region", { name: "Approvals" })).getByRole(
    "button",
    { name },
  ) as HTMLButtonElement;
}

async function openPermissions(): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, "Approvals", "approvals");
  await waitFor(() => expect(getDialog(view).getAttribute("aria-busy")).toBe("false"));
  return view;
}

function offerReviewModels() {
  const base = space.models[0];
  if (!base) throw new Error("no default Model");
  space.approvalMode = "auto";
  space.models = [
    base,
    { ...base, id: "m2", name: "mini", display_name: "Mini", is_default: false },
  ];
}

async function saveReviewModel(view: View) {
  const trigger = await waitFor(() => {
    const btn = approvalButton(view, /^Review model:/);
    expect(btn.disabled).toBe(false);
    return btn;
  });
  flush(() => fireEvent.click(trigger));
  const item = await within(view.baseElement).findByRole("menuitemradio", { name: "Mini" });
  flush(() => fireEvent.click(item));
  const confirm = await within(view.baseElement).findByRole("button", { name: "Change" });
  expect(space.reviewModelSets).toEqual([]);
  flush(() => fireEvent.click(confirm));
}

describe("the Settings dialog", () => {
  useView();

  it("opens the Permissions section from its address", async () => {
    history.replaceState(null, "", "/settings/approvals");
    const view = renderApp();
    await waitFor(() =>
      expect(within(getDialog(view)).getByRole("region", { name: "Approvals" })).toBeTruthy(),
    );
    expect(settingsSection(view, "Approvals", "approvals").getAttribute("aria-current")).toBe(
      "page",
    );
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("Approval mode"));
  });

  it("reads another client's review Model change only while Permissions is open", async () => {
    offerReviewModels();
    const view = renderApp();
    await waitFor(() => expect(accountButton(view)).toBeTruthy());
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "preference_list").length).toBeGreaterThan(0),
    );
    await drain();
    const reads = () => space.asked.filter((name) => name === "preference_list").length;

    space.reviewModelConfigured = "m2";
    space.reviewModelEffective = { id: "m2", name: "mini", source: "space" };
    const closed = reads();
    record("neha.space.review_model", { model: "m2" });
    await drain();
    expect(reads()).toBe(closed);

    await openSettingsSection(view, "Models", "models");
    await waitFor(() => expect(getDialog(view).getAttribute("aria-busy")).toBe("false"));
    await drain();
    const elsewhere = reads();
    record("neha.space.review_model", { model: "m2" });
    await drain();
    expect(reads()).toBe(elsewhere);

    flush(() => fireEvent.click(settingsSection(view, "Approvals", "approvals")));
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("Approval mode"));
    await waitFor(() => expect(approvalButton(view, /^Review model: Mini$/)).toBeTruthy());

    // While Permissions stays open, a further review Model event updates it live.
    space.reviewModelConfigured = null;
    space.reviewModelEffective = null;
    record("neha.space.review_model", { model: null });
    await waitFor(() => expect(approvalButton(view, /^Review model: Default model/)).toBeTruthy());
  });

  it("does not let a review Model event race the save in flight", async () => {
    offerReviewModels();
    const view = await openPermissions();
    const release = space.holdCommand("space_review_model_set");
    const before = space.asked.filter((name) => name === "preference_list").length;
    try {
      await saveReviewModel(view);
      await waitFor(() => expect(space.holds.space_review_model_set).toHaveLength(0));
      // The record event for this save arrives while the write is still held.
      record("neha.space.review_model", { model: "m2" });
      await drain();
      expect(space.asked.filter((name) => name === "preference_list")).toHaveLength(before);
    } finally {
      release();
    }
    await waitFor(() => expect(space.reviewModelSets).toEqual(["m2"]));
    await waitFor(() => expect(approvalButton(view, /^Review model: Mini$/)).toBeTruthy());
  });

  it("follows another client's switch to Auto review while Permissions is open", async () => {
    const view = await openPermissions();
    record("neha.user.approval_mode", {
      user: space.account.id,
      approval_mode: "auto",
    });
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("radio", { name: "Auto review" })).toBeTruthy(),
    );
  });

  it("closes from its Close control and remembers the section", async () => {
    const view = renderApp();
    await waitFor(() => expect(accountButton(view)).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    expect(panelText(view, "Members")).toContain("Grace");
    expect(panelText(view, "Members")).toContain("Linus");

    flush(() =>
      fireEvent.click(within(getDialog(view)).getByRole("button", { name: "Close Settings" })),
    );
    await waitFor(() => expect(queryDialog(view)).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(accountButton(view)));

    // The dialog reopens on the section this User chose last.
    await openSettingsSurface(view);
    await waitFor(() => expect(panelText(view, "Members")).toBeTruthy());
    expect(settingsSection(view, "Members").getAttribute("aria-current")).toBe("page");
    expect(within(getDialog(view)).getAllByRole("region", { name: /^Members/ })).toHaveLength(1);
  });

  it("gives the account menu its focus back when the sheet closes on a phone", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(accountButton(view)).toBeTruthy());
    await openSettingsSurface(view);
    flush(() =>
      fireEvent.click(within(getDialog(view)).getByRole("button", { name: "Close Settings" })),
    );
    await waitFor(() => expect(queryDialog(view)).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(accountButton(view)));
  });

  it("opens the sheet on its list after a section was chosen", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(accountButton(view)).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    flush(() =>
      fireEvent.click(within(getDialog(view)).getByRole("button", { name: "Close Settings" })),
    );
    await waitFor(() => expect(queryDialog(view)).toBeNull());

    await openSettingsSurface(view);
    await waitFor(() =>
      expect(
        within(getDialog(view)).getByRole("navigation", { name: "Settings sections" }),
      ).toBeTruthy(),
    );
    expect(within(getDialog(view)).queryByRole("region", { name: "Members" })).toBeNull();
  });

  it("keeps the newest shared Computer read when Settings and a record race", async () => {
    const view = renderApp();
    await waitFor(() => expect(accountButton(view)).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("bot_show"));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    const before = space.asked.filter((command) => command === "computer_list").length;
    const releaseSettings = space.holdCommand("computer_list");
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await drain();
    await waitFor(() => expect(space.holds.computer_list).toHaveLength(0));

    const releaseRecord = space.holdCommand("computer_list");
    const base = space.computers[0];
    if (!base) throw new Error("no Computer to update");
    space.computers = [{ ...base, id: "fresh", name: "Fresh Box" }];
    record("neha.computer.created", {
      computer: "fresh",
      owner: base.owner,
      kind: base.kind,
      name: "Fresh Box",
    });
    await drain();
    await waitFor(() => expect(space.holds.computer_list).toHaveLength(0));

    releaseRecord();
    await waitFor(() => expect(panelText(view, "Computers")).toContain("Fresh Box"));
    releaseSettings();
    await waitFor(() => expect(getDialog(view).getAttribute("aria-busy")).toBe("false"));
    await waitFor(() =>
      expect(space.asked.filter((command) => command === "computer_list")).toHaveLength(before + 3),
    );

    expect(panelText(view, "Computers")).toContain("Fresh Box");
    expect(panelText(view, "Computers")).not.toContain(base.name);
  });

  it("keeps a Settings retry when the older record read lands last", async () => {
    const view = renderApp();
    await waitFor(() => expect(accountButton(view)).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("bot_show"));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    const base = space.computers[0];
    if (!base) throw new Error("no Computer to update");
    const before = space.asked.filter((command) => command === "computer_list").length;
    const releaseRecord = space.holdCommand("computer_list");
    record("neha.computer.created", {
      computer: "record",
      owner: base.owner,
      kind: base.kind,
      name: "Record Box",
    });
    await drain();
    await waitFor(() => expect(space.holds.computer_list).toHaveLength(0));

    const releaseSettings = space.holdCommand("computer_list");
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await drain();
    await waitFor(() => expect(space.holds.computer_list).toHaveLength(0));
    space.computers = [{ ...base, id: "retry", name: "Retry Box" }];
    releaseSettings();
    await waitFor(() => expect(panelText(view, "Computers")).toContain("Retry Box"));

    space.computers = [{ ...base, id: "record", name: "Stale Record Box" }];
    releaseRecord();
    await waitFor(() =>
      expect(
        space.asked.filter((command) => command === "computer_list").length,
      ).toBeGreaterThanOrEqual(before + 2),
    );
    await drain();
    expect(panelText(view, "Computers")).toContain("Retry Box");
    expect(panelText(view, "Computers")).not.toContain("Stale Record Box");
  });

  it("clears a Computer read error when a background record read succeeds", async () => {
    const view = renderApp();
    await waitFor(() => expect(accountButton(view)).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("bot_show"));
    await waitFor(() => expect(view.container.querySelector("form")).toBeTruthy());
    space.refuse.computer_list = new Error("offline");
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await waitFor(() => expect(panelText(view, "Computers")).toContain("This could not be read."));

    space.refuse.computer_list = undefined;
    const base = space.computers[0];
    if (!base) throw new Error("no Computer to update");
    space.computers = [{ ...base, id: "background", name: "Background Box" }];
    record("neha.computer.created", {
      computer: "background",
      owner: base.owner,
      kind: base.kind,
      name: "Background Box",
    });

    await waitFor(() => expect(panelText(view, "Computers")).toContain("Background Box"));
    expect(panelText(view, "Computers")).not.toContain("This could not be read.");
    const pane = within(getDialog(view)).getByRole("region", { name: "Computers" });
    expect(pane.querySelector("section[aria-busy]")?.getAttribute("aria-busy")).toBe("false");
  });
});
