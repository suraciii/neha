// The Settings dialog's own behavior: it is modal, it holds the keyboard while
// it is open, Escape closes it, and the account menu gets the focus back.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { ProtocolError } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  button,
  chooseSettingsScope,
  drain,
  element,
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

function deferred() {
  let resolve = () => {};
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function adminComputer(id: string, name: string) {
  return {
    id,
    owner: "u3",
    owner_name: "Linus",
    name,
    space: false,
    online: true,
    screen: true,
    asleep: false,
    starting: false,
    bots: [],
  };
}

// Every control the dialog holds that can take focus, in the order Tab walks
// them: the same set the dialog's own trap keeps the keyboard inside.
function focusables(view: View): HTMLElement[] {
  return Array.from(
    element(view, ".settings").querySelectorAll<HTMLElement>(
      'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
    ),
  );
}

async function openPermissions() {
  const view = renderApp();
  await openSettingsSection(view, "Approvals", "approvals");
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
  return view;
}

function permissionButton(view: View, name: RegExp) {
  return within(element<HTMLElement>(view, ".settings__pane")).getByRole("button", { name });
}

async function pick(view: View, label: RegExp, choice: string) {
  const trigger = await waitFor(() => {
    const button = permissionButton(view, label);
    expect(button).toHaveProperty("disabled", false);
    return button;
  });
  flush(() => fireEvent.click(trigger));
  const item = await within(view.baseElement).findByRole("menuitemradio", { name: choice });
  flush(() => fireEvent.click(item));
}

async function chooseApprovalMode(view: View, label: string) {
  const radio = await waitFor(() => {
    const input = within(view.baseElement).getByRole("radio", { name: label }) as HTMLInputElement;
    expect(input.disabled).toBe(false);
    return input;
  });
  flush(() => fireEvent.click(radio));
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
  await pick(view, /^Review model:/, "Mini");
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
      expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Approvals"),
    );
    expect(settingsSection(view, "Approvals", "approvals").getAttribute("aria-current")).toBe(
      "page",
    );
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("Approval mode"));
  });

  it("only saves the Space review Model after confirmation", async () => {
    offerReviewModels();
    const view = await openPermissions();
    await saveReviewModel(view);
    await waitFor(() => expect(space.reviewModelSets).toEqual(["m2"]));
    await waitFor(() => expect(permissionButton(view, /^Review model: Mini$/)).toBeTruthy());
    expect(space.reviewModelConfigured).toBe("m2");
  });

  it("restores the saved approval Model when saving the new one is refused", async () => {
    offerReviewModels();
    const view = await openPermissions();
    space.refuse.space_review_model_set = new Error("denied");
    await saveReviewModel(view);
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("The review model was not saved."),
    );
    expect(permissionButton(view, /^Review model: Default model/)).toBeTruthy();
    expect(space.reviewModelSets).toEqual([]);
    expect(space.reviewModelConfigured).toBeNull();
  });

  it("shows the Space approval Model even when the only Provider is personal", async () => {
    const base = space.models[0];
    const provider = space.providers[0];
    if (!base || !provider) throw new Error("no default Model and Provider");
    space.approvalMode = "auto";
    space.providers = [{ ...provider, scope: "personal" }];
    space.models = [{ ...base, scope: "personal" }];
    const view = await openPermissions();
    flush(() => fireEvent.click(permissionButton(view, /^Review model:/)));
    // A personal Model is never offered as the Space's review Model.
    const menu = within(await within(view.baseElement).findByRole("menu"));
    expect(menu.getAllByRole("menuitemradio")).toEqual([
      menu.getByRole("menuitemradio", { name: "Default model", checked: true }),
    ]);
  });

  it("keeps Permissions working for an older Space that omits the review Model fields", async () => {
    space.omitReviewModelFields = true;
    space.approvalMode = "auto";
    const view = await openPermissions();
    const content = panelText(view, "Approvals");
    expect(content).toContain("Approval mode");
    expect(content).toContain("No usable review model");
  });

  it("does not report an older Space's unstated review model as none", async () => {
    space.omitReviewModelFields = true;
    space.reviewModelAvailable = true;
    space.approvalMode = "auto";
    const view = await openPermissions();
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain(
        "This Space does not report its review model.",
      ),
    );
    expect(panelText(view, "Approvals")).not.toContain("No usable review model");
  });

  it("confirms before relaxing the payment rule and can restore it directly", async () => {
    const view = await openPermissions();
    await pick(view, /^Payment confirmation: Ask every time/, "Follow approval mode");
    const follow = await within(view.baseElement).findByRole("button", {
      name: "Follow approval mode",
    });
    expect(space.exceptionToggles).toEqual([]);
    flush(() => fireEvent.click(follow));
    await waitFor(() =>
      expect(space.exceptionToggles).toEqual([{ id: "builtin:payments", enabled: false }]),
    );
    await pick(view, /^Payment confirmation: Follow approval mode/, "Ask every time");
    await waitFor(() =>
      expect(space.exceptionToggles.at(-1)).toEqual({ id: "builtin:payments", enabled: true }),
    );
  });

  it("keeps the exception draft when canceling composition or dismissing the discard prompt", async () => {
    const view = await openPermissions();
    flush(() => fireEvent.click(permissionButton(view, /Add exception.*Ask first/)));
    const input = within(element<HTMLElement>(view, ".settings__pane")).getByRole("textbox");
    const draft = "发送报价前";
    input.focus();
    flush(() => fireEvent.input(input, { target: { value: draft } }));
    flush(() => fireEvent.keyDown(input, { key: "Escape", isComposing: true }));
    expect(within(view.baseElement).queryByRole("alertdialog")).toBeNull();
    expect(input.isConnected).toBe(true);
    flush(() => fireEvent.keyDown(input, { key: "Escape" }));
    const keep = await within(view.baseElement).findByText("Keep editing", { selector: "button" });
    flush(() => fireEvent.click(keep));
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(input).toHaveProperty("value", draft);
    expect(space.exceptionAdds).toEqual([]);
  });

  it("adds and removes a plain-language exception without changing approval mode", async () => {
    const view = await openPermissions();
    const scope = element<HTMLElement>(view, ".settings__pane");
    flush(() => fireEvent.click(permissionButton(view, /Add exception.*Ask first/)));
    const input = within(scope).getByRole("textbox");
    flush(() => fireEvent.input(input, { target: { value: "Ask before sending invoices" } }));
    flush(() => fireEvent.click(permissionButton(view, /^Add$/)));
    await waitFor(() =>
      expect(space.exceptionAdds).toEqual([{ effect: "ask", text: "Ask before sending invoices" }]),
    );
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("Ask before sending invoices"),
    );

    flush(() => fireEvent.click(permissionButton(view, /^Remove exception/)));
    expect(space.exceptionRemoves).toEqual([]);
    flush(() => fireEvent.click(permissionButton(view, /^Remove$/)));
    await waitFor(() => expect(space.exceptionRemoves).toEqual(["exception-1"]));
    await waitFor(() =>
      expect(panelText(view, "Approvals")).not.toContain("Ask before sending invoices"),
    );
  });

  it("pauses saved allow rules outside Auto review and reuses them when it resumes", async () => {
    space.approvalMode = "auto";
    const view = await openPermissions();
    const scope = within(element<HTMLElement>(view, ".settings__pane"));
    const addAllow = /Add exception.*Never ask/;
    flush(() => fireEvent.click(permissionButton(view, addAllow)));
    const input = scope.getByRole("textbox");
    flush(() => fireEvent.input(input, { target: { value: "Allow routine status updates" } }));
    flush(() => fireEvent.click(permissionButton(view, /^Add$/)));
    await waitFor(() =>
      expect(space.exceptionAdds).toEqual([
        { effect: "allow", text: "Allow routine status updates" },
      ]),
    );
    await chooseApprovalMode(view, "Standard");
    await waitFor(() => expect(space.approvalMode).toBe("standard"));
    expect(scope.getByText("Allow routine status updates")).toBeTruthy();
    expect(scope.queryByRole("button", { name: addAllow })).toBeNull();
    await chooseApprovalMode(view, "Auto review");
    await waitFor(() => expect(space.approvalMode).toBe("auto"));
    expect(scope.getByText("Allow routine status updates")).toBeTruthy();
    expect(permissionButton(view, addAllow)).toBeTruthy();
  });

  it("binds a command rule to the Bot and computer shown in Tool permissions", async () => {
    const view = await openPermissions();
    flush(() => fireEvent.click(permissionButton(view, /Manage rules/)));
    await pick(view, /^Action:/, "Run commands");
    const command = within(element<HTMLElement>(view, ".settings__pane")).getByRole("textbox", {
      name: "Command prefix",
    });
    flush(() => fireEvent.input(command, { target: { value: "git status" } }));
    flush(() => fireEvent.click(permissionButton(view, /^Add rule$/)));
    await waitFor(() =>
      expect(space.ruleAdds).toEqual([
        {
          bot: space.bot.id,
          computer: space.bot.computer,
          effect: "ask",
          tool: "shell",
          command_prefix: "git status",
          path_prefix: null,
        },
      ]),
    );
    await waitFor(() =>
      expect(permissionButton(view, /Remove the rule for .*git status/)).toBeTruthy(),
    );
  });

  it("changes a Local Computer's execution policy inline in Permissions", async () => {
    const view = await openPermissions();
    await pick(view, /^Execution for Workstation: Ask once/, "Run directly");
    await waitFor(() =>
      expect(space.computerPolicies).toEqual([{ computer: "p1", policy: "allow" }]),
    );
    await waitFor(() =>
      expect(permissionButton(view, /^Execution for Workstation: Run directly/)).toBeTruthy(),
    );
  });

  it("removes a saved rule from Permissions", async () => {
    space.rules = [
      {
        rule: "rule1",
        bot: space.bot.id,
        user: space.account.id,
        seq: "1",
        effect: "allow",
        tool: "shell",
        command_prefix: "git",
        path_prefix: null,
        screen: false,
      },
    ];
    const view = await openPermissions();
    flush(() => fireEvent.click(permissionButton(view, /Manage rules/)));
    const scope = element<HTMLElement>(view, ".settings");
    const remove = await within(scope).findByRole("button", { name: /Remove the rule for .*git/ });
    flush(() => fireEvent.click(remove));
    // The first press only arms the confirmation; the removal waits for the
    // explicit confirm beside Cancel.
    expect(space.ruleRemoves).toEqual([]);
    flush(() => fireEvent.click(within(scope).getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule1"]));
    await waitFor(() => expect(within(scope).queryByText("git")).toBeNull());
  });

  it("follows another client's rule change while Permissions is open", async () => {
    space.rules = [
      {
        rule: "rule1",
        bot: space.bot.id,
        user: space.account.id,
        seq: "1",
        effect: "allow",
        tool: "shell",
        command_prefix: "git",
        path_prefix: null,
        screen: false,
      },
    ];
    const view = await openPermissions();
    flush(() => fireEvent.click(permissionButton(view, /Manage rules/)));
    await waitFor(() => expect(permissionButton(view, /Remove the rule for .*git/)).toBeTruthy());

    space.rules = [
      ...space.rules,
      {
        rule: "rule2",
        bot: space.bot.id,
        user: space.account.id,
        seq: "2",
        effect: "ask",
        tool: "shell",
        command_prefix: "docker",
        path_prefix: null,
        screen: false,
      },
    ];
    record("neha.rule.added", { rule: "rule2", bot: space.bot.id });
    await waitFor(() =>
      expect(permissionButton(view, /Remove the rule for .*docker/)).toBeTruthy(),
    );
  });

  it("follows another client's review Model change while Permissions is open", async () => {
    offerReviewModels();
    const view = await openPermissions();
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("No usable review model"));

    space.reviewModelConfigured = "m2";
    space.reviewModelEffective = { id: "m2", name: "mini", source: "space" };
    record("neha.space.review_model", { model: "m2" });
    await waitFor(() => expect(permissionButton(view, /^Review model: Mini$/)).toBeTruthy());
  });

  it("reads another client's review Model change only while Permissions is open", async () => {
    offerReviewModels();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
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
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    await drain();
    const elsewhere = reads();
    record("neha.space.review_model", { model: "m2" });
    await drain();
    expect(reads()).toBe(elsewhere);

    flush(() => fireEvent.click(settingsSection(view, "Approvals", "approvals")));
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("Approval mode"));
    await waitFor(() => expect(permissionButton(view, /^Review model: Mini$/)).toBeTruthy());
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
    await waitFor(() => expect(permissionButton(view, /^Review model: Mini$/)).toBeTruthy());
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

  it("follows another client's approval exception change while Permissions is open", async () => {
    const view = await openPermissions();
    expect(permissionButton(view, /^Payment confirmation: Ask every time/)).toBeTruthy();

    space.approvalExceptions = [
      {
        id: "builtin:payments",
        effect: "ask",
        text: "",
        enabled: false,
        created_at: 0,
      },
    ];
    record("neha.approval_exception.toggled", {
      user: space.account.id,
      id: "builtin:payments",
      enabled: false,
    });
    await waitFor(() =>
      expect(permissionButton(view, /^Payment confirmation: Follow approval mode/)).toBeTruthy(),
    );
  });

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
    await waitFor(() => expect(element(view, 'fieldset[aria-label="Theme"] button')).toBeTruthy());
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
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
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
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));
  });

  it("pulls a focus that lands outside the dialog back inside it", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    element<HTMLElement>(view, ".roster__new").focus();
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".dialog__close")));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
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
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));

    // The dialog reopens on the section this User chose last.
    await openSettingsSurface(view);
    await waitFor(() => expect(panelText(view, "Members")).toBeTruthy());
    expect(settingsSection(view, "Members").getAttribute("aria-current")).toBe("page");
    // The pane shows one section, and it is the remembered one.
    expect(view.baseElement.querySelectorAll(".settings__pane .settings-section")).toHaveLength(1);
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
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
  });

  it("gives the account menu its focus back when the sheet closes on a phone", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    // The sheet's Close is the dialog's own step back on a phone.
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));
  });

  it("keeps a phone pane's Back in the fixed head and returns focus to its row", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    // The list's head names the surface itself, and no Back leads out of it.
    expect(element(view, ".dialog__title").textContent).toBe("Settings");
    expect(view.baseElement.querySelector(".dialog__head .settings__back")).toBeNull();

    flush(() => fireEvent.click(settingsSection(view, "Members")));
    await waitFor(() => expect(panelText(view, "Members")).toContain("Ada"));
    // The head stays above the scrolling body and names the section, so the
    // pane keeps no Back of its own and repeats no title.
    const head = element<HTMLElement>(view, ".settings .dialog__head");
    expect(head.contains(element(view, ".settings__back"))).toBe(true);
    expect(element(view, ".settings__body").contains(element(view, ".settings__back"))).toBe(false);
    expect(element(view, ".dialog__title").textContent).toBe("Members & invitations");
    // Back holds the keyboard as the pane opens.
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".settings__back")));

    flush(() => fireEvent.click(element(view, ".settings__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings__back")).toBeNull());
    expect(element(view, ".dialog__title").textContent).toBe("Settings");
    // The list takes the keyboard back on the row that opened the pane, so a
    // keyboard reader is not left on a control that left the screen.
    await waitFor(() => expect(document.activeElement).toBe(settingsSection(view, "Members")));
  });

  it("steps out of a phone tool picker before leaving its rule editor", async () => {
    mobile();
    const view = await openPermissions();
    flush(() => fireEvent.click(permissionButton(view, /Manage rules/)));
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));
    const action = permissionButton(view, /^Action:/);
    flush(() => fireEvent.click(action));
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(2));
    expect(action.getAttribute("aria-expanded")).toBe("true");

    history.back();
    await waitFor(() => expect(action.getAttribute("aria-expanded")).toBe("false"));
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));
    expect(permissionButton(view, /^Action:/)).toBe(action);
    history.back();
    await waitFor(() => expect(permissionButton(view, /Manage rules/)).toBeTruthy());
    expect(space.ruleAdds).toEqual([]);
  });

  it("keeps an unfinished exception when phone Back is canceled", async () => {
    mobile();
    const view = await openPermissions();
    flush(() => fireEvent.click(permissionButton(view, /Add exception.*Ask first/)));
    const input = within(element<HTMLElement>(view, ".settings__pane")).getByRole("textbox");
    flush(() => fireEvent.input(input, { target: { value: "Sending an invoice" } }));

    history.back();
    const keep = await within(view.baseElement).findByText("Keep editing", { selector: "button" });
    flush(() => fireEvent.click(keep));
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(input).toHaveProperty("value", "Sending an invoice");
    expect(space.exceptionAdds).toEqual([]);

    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));
    history.back();
    const discard = await within(view.baseElement).findByRole("button", { name: "Discard" });
    flush(() => fireEvent.click(discard));
    await waitFor(() => expect(document.activeElement).toBe(settingsSection(view, "Approvals")));
    expect(view.baseElement.querySelector(".settings__pane")).toBeNull();
    expect(space.exceptionAdds).toEqual([]);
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
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());

    await openSettingsSurface(view);
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings__pane")).toBeNull();
  });

  it("opens every section it lists, with no dead panel", async () => {
    // The dialog's list is the whole navigation: each item it shows opens a
    // section with its own heading and content.
    space.computersCapability.hosted_computers = true;
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const names: [string, string][] = [
      ["Preferences", "preferences"],
      ["Models", "models"],
      ["Computers", "computers"],
      ["Channels", "channels"],
      ["Approvals", "approvals"],
      ["Vault", "vault"],
      ["Usage", "usage"],
      ["Members", "members"],
    ];
    for (const [name, id] of names) {
      flush(() => fireEvent.click(settingsSection(view, name, id)));
      await waitFor(() => expect(panelText(view, name)).toBeTruthy());
      expect(settingsSection(view, name, id).getAttribute("aria-current")).toBe("page");
    }
    // Every section stays on the list, including the last one chosen.
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(names.length);
  });

  it("groups the section list by the context each section serves", async () => {
    space.computersCapability.hosted_computers = true;
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const listed = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".settings__group"),
    ).map((group) => ({
      sections: Array.from(group.querySelectorAll(".settings__item")).map((item) =>
        item.textContent?.trim(),
      ),
    }));
    expect(listed).toEqual([
      {
        sections: ["Preferences", "Models", "Computers", "Channels", "Approvals", "Vault"],
      },
      {
        sections: ["Usage", "Members & invitations"],
      },
    ]);
    // The two groups are a light separator, not titled headers.
    expect(view.baseElement.querySelector(".settings__group-title")).toBeNull();
    // The first group is the one the wide pane opens on.
    expect(element(view, ".settings__item").textContent?.trim()).toBe("Preferences");
  });

  it("keeps the Personal Usage family filter after choosing Models or Computers", async () => {
    // The read state owns `myUsageKind`; the dialog must receive it, or every
    // press falls back to `all` and the chosen chip never activates.
    space.computersCapability.compute_supported = true;
    space.computersCapability.compute_rate_micro_usd_per_hour = 60_000;
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Usage", "usage")));
    const chip = (label: string) => {
      const group = view.baseElement.querySelector<HTMLElement>('[aria-label="Usage family"]');
      const found = [...(group?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
        (button) => button.textContent?.trim() === label,
      );
      if (!found) throw new Error(`no ${label} usage chip`);
      return found;
    };
    // The first Usage read may still hold the chips disabled; press once it
    // accepts the choice, and let the retry cover a read that lands first.
    await waitFor(() => {
      const computers = chip("Computers");
      expect(computers.disabled).toBe(false);
      flush(() => fireEvent.click(computers));
      expect(chip("Computers").getAttribute("aria-pressed")).toBe("true");
    });
    expect(chip("All").getAttribute("aria-pressed")).toBe("false");
    await waitFor(() => {
      const models = chip("Models");
      expect(models.disabled).toBe(false);
      flush(() => fireEvent.click(models));
      expect(chip("Models").getAttribute("aria-pressed")).toBe("true");
    });
    expect(chip("Computers").getAttribute("aria-pressed")).toBe("false");
  });

  it("leaves Space Computers and Invitations out of a Member's list", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const groups = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".settings__group"));
    expect(groups).toHaveLength(2);
    // A Member gets the everyday rows plus Usage and the Members list, and no
    // Space Computers or Invitations pages.
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(8);
    expect(
      Array.from(groups[1]?.querySelectorAll(".settings__item") ?? []).map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["Usage", "Members"]);
    expect(view.baseElement.querySelector('[data-section="space-usage"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-section="space-computers"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-section="invitations"]')).toBeNull();

    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await waitFor(() => expect(panelText(view, "Computers")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings-workbench__scope")).toBeNull();
    expect(space.asked).not.toContain("computer_admin_inventory");
  });

  it("refreshes the Personal list and the Space inventory together on the unified Computers page", async () => {
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await waitFor(() => expect(panelText(view, "Computers")).toBeTruthy());

    // The unified page reads the Admin inventory even on its Personal scope,
    // so it can tell whether the Space has Hosted Computers to switch to.
    const reads = (command: string) => space.asked.filter((name) => name === command).length;
    await waitFor(() => expect(reads("computer_admin_inventory")).toBeGreaterThan(0));
    const personalReads = reads("computer_list");
    const inventoryReads = reads("computer_admin_inventory");

    const base = space.computers[0];
    if (!base) throw new Error("no Computer to update");
    space.computers = [{ ...base, id: "fresh", name: "Fresh Box" }];
    space.adminComputers = [adminComputer("fresh", "Fresh Box")];
    record("neha.computer.created", {
      computer: "fresh",
      owner: base.owner,
      kind: base.kind,
      name: "Fresh Box",
    });

    await waitFor(() => expect(panelText(view, "Computers")).toContain("Fresh Box"));
    await waitFor(() => expect(reads("computer_list")).toBeGreaterThan(personalReads));
    await waitFor(() => expect(reads("computer_admin_inventory")).toBeGreaterThan(inventoryReads));
    chooseSettingsScope(view, "Hosted Computers");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain(
        "Fresh Box",
      ),
    );
  });

  it("drops a Space inventory response that lands after leaving Computers", async () => {
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const first = deferred();
    const second = deferred();
    const third = deferred();
    space.holds.computer_admin_inventory = [first.promise, second.promise, third.promise];
    space.adminComputers = [];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await drain();
    const inventoryReads = () =>
      space.asked.filter((command) => command === "computer_admin_inventory").length;

    // Leaving Computers retires the read still on its way.
    flush(() => fireEvent.click(settingsSection(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());
    space.adminComputers = [adminComputer("late", "Late Box")];
    first.resolve();
    await drain();
    expect(inventoryReads()).toBe(1);

    // Returning reads fresh inventory, and a stale answer still lands in the
    // request that asked for it rather than in the Space list.
    space.adminComputers = [adminComputer("fresh", "Fresh Box")];
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await drain();
    chooseSettingsScope(view, "Hosted Computers");
    await drain();
    // Both fresh reads are still held, so the Space list cannot show the stale
    // answer that was dropped.
    expect(view.baseElement.querySelector(".admin-computers")?.textContent).not.toContain(
      "Late Box",
    );
    second.resolve();
    await drain();
    third.resolve();
    await waitFor(() => expect(inventoryReads()).toBe(3));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain(
        "Fresh Box",
      ),
    );
    expect(view.baseElement.querySelector(".admin-computers")?.textContent).not.toContain(
      "Late Box",
    );
  });

  it("keeps only the newest overlapping Space inventory response", async () => {
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const first = deferred();
    const second = deferred();
    space.holds.computer_admin_inventory = [first.promise, second.promise];
    space.adminComputers = [];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await drain();
    chooseSettingsScope(view, "Hosted Computers");
    await drain();

    space.adminComputers = [adminComputer("new", "Newest Box")];
    record("neha.computer.created", {
      computer: "new",
      owner: "u3",
      kind: "hosted",
      name: "Newest Box",
    });
    await drain();
    second.resolve();
    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain(
        "Newest Box",
      ),
    );

    space.adminComputers = [adminComputer("old", "Stale Box")];
    first.resolve();
    await waitFor(() =>
      expect(space.asked.filter((command) => command === "computer_admin_inventory")).toHaveLength(
        3,
      ),
    );
    await drain();
    expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain("Newest Box");
    expect(view.baseElement.querySelector(".admin-computers")?.textContent).not.toContain(
      "Stale Box",
    );
  });

  it("keeps the newest shared Computer read when Settings and a record race", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("bot_show"));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__loading")).toBeNull());
    const before = space.asked.filter((command) => command === "computer_list").length;
    const releaseSettings = space.holdCommand("computer_list");
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    await drain();
    // Wait for the held Settings read to take its hold before arranging the
    // record's read: the event's own list read is coalesced behind a 50ms
    // window, while the Settings event effect reads at once.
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
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    // The record's coalesced list read lands after its window closes.
    await waitFor(() =>
      expect(space.asked.filter((command) => command === "computer_list")).toHaveLength(before + 3),
    );

    expect(panelText(view, "Computers")).toContain("Fresh Box");
    expect(panelText(view, "Computers")).not.toContain(base.name);
  });

  it("keeps a Settings retry when the older record read lands last", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("bot_show"));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__loading")).toBeNull());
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
    // The record's list read runs after the coalescing window; let it take its
    // hold before Settings starts the newer read.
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
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("bot_show"));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__loading")).toBeNull());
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
    const section = element<HTMLElement>(
      view,
      '.settings__pane[aria-label="Computers"] .computers',
    );
    expect(section.getAttribute("aria-busy")).toBe("false");
  });

  it("keeps Computers on the personal list and forgets the inventory after a role downgrade", async () => {
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 1,
      space_limit: 10,
      space_used: 1,
      always_on: false,
    };
    space.adminComputers = [adminComputer("c1", "Linus Box")];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(8);
    flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
    chooseSettingsScope(view, "Hosted Computers");
    await waitFor(() => expect(view.baseElement.querySelector(".admin-computers")).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain(
        "Linus Box",
      ),
    );
    // Arm a Space confirmation, which belongs to the Admin's page alone.
    const stop = Array.from(
      view.baseElement.querySelectorAll<HTMLButtonElement>(".admin-computers button"),
    ).find((known) => known.textContent?.trim() === "Stop");
    if (!stop) throw new Error("no Stop button in the Admin inventory");
    flush(() => fireEvent.click(stop));
    await waitFor(() => expect(button(view, "Stop this Hosted Computer?")).toBeTruthy());
    const inventoryReads = () =>
      space.asked.filter((command) => command === "computer_admin_inventory").length;
    expect(inventoryReads()).toBeGreaterThan(0);
    const before = inventoryReads();

    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    record("neha.user.updated", { user: space.account.id, role: "member" });

    // The downgraded reader stays on Computers, now with the personal list
    // alone: the Space scope switch, inventory, and armed confirmation are gone.
    await waitFor(() =>
      expect(view.baseElement.querySelector(".settings-workbench__scope")).toBeNull(),
    );
    expect(panelText(view, "Computers")).toBeTruthy();
    expect(settingsSection(view, "Computers", "computers").getAttribute("aria-current")).toBe(
      "page",
    );
    expect(view.baseElement.querySelector(".computers")).toBeTruthy();
    expect(view.baseElement.querySelector(".admin-computers")).toBeNull();
    expect(view.baseElement.querySelector(".inline-confirm")).toBeNull();
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(8);
    expect(inventoryReads()).toBe(before);
  });

  it("saves changed concurrency limits in Preferences and shows the calm in-flight note", async () => {
    space.limitsUsage = {
      running_main: 3,
      queued_main: 0,
      running_subagents: 0,
      queued_subagents: 0,
      active_automations: 0,
    };
    const view = renderApp();
    await openSettingsSection(view, "Preferences", "preferences");
    const dialog = within(view.baseElement);
    const label = await waitFor(() => dialog.getByText("Concurrency limits"));
    const trigger = label.closest("summary");
    if (!trigger) throw new Error("no concurrency summary");
    expect(trigger.textContent).toContain("3 runs · 4 subagents · 3 automations");

    flush(() => fireEvent.click(trigger));
    const change = await dialog.findByRole("button", { name: "Change" });
    await waitFor(() => expect(change).toHaveProperty("disabled", false));
    flush(() => fireEvent.click(change));
    const runs = await dialog.findByRole<HTMLInputElement>("spinbutton", {
      name: "Max concurrent runs per Bot",
    });
    flush(() => fireEvent.input(runs, { target: { value: "2" } }));
    flush(() => fireEvent.click(dialog.getByRole("button", { name: "Save" })));

    await waitFor(() =>
      expect(space.spaceLimitsUpdates).toEqual([{ max_concurrent_runs_per_bot: 2 }]),
    );
    await waitFor(() =>
      expect(
        dialog.getByText(
          "Saved. Work already in progress will finish; the new limits apply to future requests.",
        ),
      ).toBeTruthy(),
    );
    expect(dialog.queryByRole("spinbutton", { name: "Max concurrent runs per Bot" })).toBeNull();
    await waitFor(() =>
      expect(trigger.textContent).toContain("2 runs · 4 subagents · 3 automations"),
    );
  });

  it("keeps the concurrency editor and draft when the Space refuses the save", async () => {
    const refusal = "max_concurrent_runs_per_bot cannot exceed the platform limit of 5";
    space.refuse.space_limits_update = new ProtocolError("invalid_argument", refusal);
    const view = renderApp();
    await openSettingsSection(view, "Preferences", "preferences");
    const dialog = within(view.baseElement);
    const label = await waitFor(() => dialog.getByText("Concurrency limits"));
    const trigger = label.closest("summary");
    if (!trigger) throw new Error("no concurrency summary");
    flush(() => fireEvent.click(trigger));
    const change = await dialog.findByRole("button", { name: "Change" });
    await waitFor(() => expect(change).toHaveProperty("disabled", false));
    flush(() => fireEvent.click(change));
    const runs = await dialog.findByRole<HTMLInputElement>("spinbutton", {
      name: "Max concurrent runs per Bot",
    });
    flush(() => fireEvent.input(runs, { target: { value: "6" } }));
    flush(() => fireEvent.click(dialog.getByRole("button", { name: "Save" })));

    await waitFor(() => expect(dialog.getByText(refusal)).toBeTruthy());
    expect(
      dialog.getByRole<HTMLInputElement>("spinbutton", { name: "Max concurrent runs per Bot" })
        .value,
    ).toBe("6");
    expect(space.spaceLimitsUpdates).toEqual([]);
  });

  it("exits only the concurrency editor on Escape and leaves the Settings dialog open", async () => {
    const view = renderApp();
    await openSettingsSection(view, "Preferences", "preferences");
    const dialog = within(view.baseElement);
    const label = await waitFor(() => dialog.getByText("Concurrency limits"));
    const trigger = label.closest("summary");
    if (!trigger) throw new Error("no concurrency summary");
    flush(() => fireEvent.click(trigger));
    const change = await dialog.findByRole("button", { name: "Change" });
    await waitFor(() => expect(change).toHaveProperty("disabled", false));
    flush(() => fireEvent.click(change));
    await dialog.findByRole("spinbutton", { name: "Max concurrent runs per Bot" });

    // Escape from outside the form still unwinds the editor, not the dialog.
    (document.activeElement as HTMLElement).blur();
    expect(document.activeElement).toBe(document.body);
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() =>
      expect(dialog.queryByRole("spinbutton", { name: "Max concurrent runs per Bot" })).toBeNull(),
    );
    expect(within(view.baseElement).queryByRole("dialog")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(dialog.getByRole("button", { name: "Change" })),
    );

    // A second Escape closes the Settings dialog once the editor is closed.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(within(view.baseElement).queryByRole("dialog")).toBeNull());
  });
});
