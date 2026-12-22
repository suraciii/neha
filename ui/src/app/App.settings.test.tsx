// The Settings dialog's own behavior: it is modal, it holds the keyboard while
// it is open, Escape closes it, and the account menu gets the focus back.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import {
  button,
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

describe("the Settings dialog", () => {
  useView();

  it("opens the Approvals section from its address", async () => {
    history.replaceState(null, "", "/settings/approvals");
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Approvals"),
    );
    expect(settingsSection(view, "Approvals", "approvals").getAttribute("aria-current")).toBe(
      "page",
    );
    expect(panelText(view, "Approvals")).toContain("Approval mode");
  });

  it("saves the Space review Model inline from Approvals", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    space.approvalMode = "auto";
    space.models = [
      base,
      { ...base, id: "m2", name: "mini", display_name: "Mini", is_default: false },
    ];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const select = within(element<HTMLElement>(view, ".settings")).getByRole("combobox", {
      name: "Review model",
    }) as HTMLSelectElement;
    await waitFor(() => expect(select.options).toHaveLength(3));

    flush(() => fireEvent.change(select, { target: { value: "m2" } }));
    await waitFor(() => expect(space.reviewModelSets).toEqual(["m2"]));
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("Current: Mini · Space model"),
    );
    expect(space.reviewModelConfigured).toBe("m2");
  });

  it("restores the saved approval Model when saving the new one is refused", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    space.approvalMode = "auto";
    space.models = [
      base,
      { ...base, id: "m2", name: "mini", display_name: "Mini", is_default: false },
    ];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const select = within(element<HTMLElement>(view, ".settings")).getByRole("combobox", {
      name: "Review model",
    }) as HTMLSelectElement;
    await waitFor(() => expect(select.options).toHaveLength(3));

    space.refuse.space_review_model_set = new Error("denied");
    flush(() => fireEvent.change(select, { target: { value: "m2" } }));
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("The review model was not saved."),
    );
    await waitFor(() => expect(select.value).toBe(""));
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
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const select = within(element<HTMLElement>(view, ".settings")).getByRole("combobox", {
      name: "Review model",
    }) as HTMLSelectElement;
    expect(select).toBeTruthy();
    // A personal Model is never offered as the Space's review Model.
    expect([...select.options].map((option) => option.value)).toEqual([""]);
  });

  it("keeps Approvals working for an older Space that omits the review Model fields", async () => {
    space.omitReviewModelFields = true;
    space.approvalMode = "auto";
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const content = panelText(view, "Approvals");
    expect(content).toContain("Approval mode");
    expect(content).toContain("No usable review model");
  });

  it("does not report an older Space's unstated review model as none", async () => {
    space.omitReviewModelFields = true;
    space.reviewModelAvailable = true;
    space.approvalMode = "auto";
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain(
        "This Space does not report its review model.",
      ),
    );
    expect(panelText(view, "Approvals")).not.toContain("No usable review model");
  });

  it("toggles the payment confirmation and adds and removes a plain-language exception", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const scope = element<HTMLElement>(view, ".settings");
    const payments = within(scope).getByRole("switch", {
      name: "Ask before paying, ordering, or transferring money",
    }) as HTMLInputElement;
    await waitFor(() => expect(payments.checked).toBe(true));
    flush(() => fireEvent.click(payments));
    await waitFor(() =>
      expect(space.exceptionToggles).toEqual([{ id: "builtin:payments", enabled: false }]),
    );
    await waitFor(() => expect(payments.checked).toBe(false));

    const ask = within(scope)
      .getByRole("heading", { name: "Ask first" })
      .closest<HTMLElement>(".approvals-exceptions__group");
    if (!ask) throw new Error("no Ask first group");
    flush(() => fireEvent.click(within(ask).getByRole("button", { name: "+ Add rule" })));
    const input = scope.querySelector<HTMLInputElement>('input[name="approval_exception_ask"]');
    if (!input) throw new Error("no Ask first input");
    fireEvent.input(input, { target: { value: "Ask before sending invoices" } });
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    await waitFor(() =>
      expect(space.exceptionAdds).toEqual([{ effect: "ask", text: "Ask before sending invoices" }]),
    );
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("Ask before sending invoices"),
    );

    const row = within(scope).getByText("Ask before sending invoices").closest<HTMLElement>(".row");
    if (!row) throw new Error("no exception row");
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(space.exceptionRemoves).toEqual(["exception-1"]));
    await waitFor(() =>
      expect(panelText(view, "Approvals")).not.toContain("Ask before sending invoices"),
    );
  });

  it("offers a one-click switch to Auto review after adding a Never ask rule elsewhere", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const scope = element<HTMLElement>(view, ".settings");
    const never = within(scope)
      .getByRole("heading", { name: "Never ask" })
      .closest<HTMLElement>(".approvals-exceptions__group");
    if (!never) throw new Error("no Never ask group");
    flush(() => fireEvent.click(within(never).getByRole("button", { name: "+ Add rule" })));
    const input = scope.querySelector<HTMLInputElement>('input[name="approval_exception_allow"]');
    if (!input) throw new Error("no Never ask input");
    fireEvent.input(input, { target: { value: "Allow routine status updates" } });
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    await waitFor(() =>
      expect(space.exceptionAdds).toEqual([
        { effect: "allow", text: "Allow routine status updates" },
      ]),
    );
    await waitFor(() =>
      expect(within(never).getByText("Allow routine status updates")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(within(never).getByRole("button", { name: "Switch to Auto review" })),
    );
    await waitFor(() => expect(space.approvalMode).toBe("auto"));
    await waitFor(() =>
      expect(within(scope).getByRole("radio", { name: /Auto review/ })).toHaveProperty(
        "checked",
        true,
      ),
    );
  });

  it("adds a deterministic rule from the Advanced form in Approvals", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const scope = element<HTMLElement>(view, ".settings");
    const fold = Array.from(scope.querySelectorAll<HTMLElement>("summary")).find((el) =>
      /Advanced/.test(el.textContent ?? ""),
    );
    if (!fold) throw new Error("no Advanced fold");
    flush(() => fireEvent.click(fold));
    const form = scope.querySelector<HTMLFormElement>("form.approvals-rule-form");
    if (!form) throw new Error("no Advanced rule form");
    await waitFor(() =>
      expect(form.querySelector<HTMLSelectElement>('select[name="rule_bot"]')?.value).toBe(
        space.bot.id,
      ),
    );
    flush(() =>
      fireEvent.change(form.querySelector('select[name="rule_tool"]') as HTMLSelectElement, {
        target: { value: "shell" },
      }),
    );
    const command = form.querySelector<HTMLInputElement>('input[name="rule_command"]');
    if (!command) throw new Error("no command prefix input");
    fireEvent.input(command, { target: { value: "git status" } });
    flush();
    fireEvent.submit(form);
    await waitFor(() =>
      expect(space.ruleAdds).toEqual([
        {
          bot: space.bot.id,
          effect: "ask",
          tool: "shell",
          command_prefix: "git status",
          path_prefix: null,
        },
      ]),
    );
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("Shell command · git status"),
    );
  });

  it("opens the installed plugins and Bot tools surface from Approvals", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const scope = element<HTMLElement>(view, ".settings");
    flush(() => fireEvent.click(within(scope).getByRole("button", { name: "Open plugins" })));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
  });

  it("changes a Local Computer's execution policy inline from Approvals", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const scope = element<HTMLElement>(view, ".settings");
    const select = within(scope).getByRole("combobox", {
      name: "Execution policy for Workstation",
    }) as HTMLSelectElement;
    expect(select.value).toBe("ask_first");
    flush(() => fireEvent.change(select, { target: { value: "allow" } }));
    await waitFor(() =>
      expect(space.computerPolicies).toEqual([{ computer: "p1", policy: "allow" }]),
    );
    await waitFor(() => expect(select.value).toBe("allow"));
  });

  it("removes a saved rule from Approvals", async () => {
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
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const scope = element<HTMLElement>(view, ".settings");
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("git"));
    flush(() => fireEvent.click(within(scope).getByRole("button", { name: /Remove the rule/ })));
    // The first press only arms the confirmation; the removal waits for the
    // explicit confirm beside Cancel.
    expect(space.ruleRemoves).toEqual([]);
    flush(() => fireEvent.click(within(scope).getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule1"]));
    await waitFor(() => expect(panelText(view, "Approvals")).not.toContain("git"));
  });

  it("follows another client's rule change while Approvals is open", async () => {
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
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("git"));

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
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("docker"));
  });

  it("follows another client's review Model change while Approvals is open", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    space.approvalMode = "auto";
    space.models = [
      base,
      { ...base, id: "m2", name: "mini", display_name: "Mini", is_default: false },
    ];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    await waitFor(() => expect(panelText(view, "Approvals")).toContain("No usable review model"));

    space.reviewModelConfigured = "m2";
    space.reviewModelEffective = { id: "m2", name: "mini", source: "space" };
    record("neha.space.review_model", { model: "m2" });
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("Current: Mini · Space model"),
    );
  });

  it("reads another client's review Model change only while Approvals is open", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    // The Approvals pane reports the review Model only under Auto review.
    space.approvalMode = "auto";
    space.models = [
      base,
      { ...base, id: "m2", name: "mini", display_name: "Mini", is_default: false },
    ];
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
    await waitFor(() =>
      expect(panelText(view, "Approvals")).toContain("Current: Mini · Space model"),
    );
  });

  it("does not let a review Model event race the save in flight", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    space.approvalMode = "auto";
    space.models = [
      base,
      { ...base, id: "m2", name: "mini", display_name: "Mini", is_default: false },
    ];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const select = within(element<HTMLElement>(view, ".settings")).getByRole("combobox", {
      name: "Review model",
    }) as HTMLSelectElement;
    await waitFor(() => expect(select.options).toHaveLength(3));

    let releaseSave!: () => void;
    const save = new Promise<void>((resolve) => {
      releaseSave = resolve;
    });
    space.holds.space_review_model_set = [save];
    const before = space.asked.filter((name) => name === "preference_list").length;
    flush(() => fireEvent.change(select, { target: { value: "m2" } }));
    await drain();

    // The record event for this save arrives while the write is still held.
    record("neha.space.review_model", { model: "m2" });
    await drain();
    expect(space.asked.filter((name) => name === "preference_list")).toHaveLength(before);

    releaseSave();
    await waitFor(() => expect(space.reviewModelSets).toEqual(["m2"]));
    await waitFor(() => expect((select as HTMLSelectElement).value).toBe("m2"));
  });

  it("follows another client's switch to Auto review while Approvals is open", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    record("neha.user.approval_mode", {
      user: space.account.id,
      approval_mode: "auto",
    });
    await waitFor(() =>
      expect(
        within(element<HTMLElement>(view, ".settings")).getByRole("radio", {
          name: /Auto review/,
        }),
      ).toHaveProperty("checked", true),
    );
  });

  it("follows another client's approval exception change while Approvals is open", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSection(view, "Approvals", "approvals");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const scope = element<HTMLElement>(view, ".settings");
    const payments = within(scope).getByRole("switch", {
      name: "Ask before paying, ordering, or transferring money",
    }) as HTMLInputElement;
    await waitFor(() => expect(payments.checked).toBe(true));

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
    await waitFor(() => expect(payments.checked).toBe(false));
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
    space.computersCapability.desktops = true;
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const names: [string, string][] = [
      ["Preferences", "preferences"],
      ["Approvals", "approvals"],
      ["Usage", "usage"],
      ["Notifications", "notifications"],
      ["Channels", "channels"],
      ["Vault", "vault"],
      ["Personal Computers", "computers"],
      ["Models", "models"],
      ["Usage & Limits", "space-usage"],
      ["Space Computers", "space-computers"],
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
    space.computersCapability.desktops = true;
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    const listed = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".settings__group"),
    ).map((group) => ({
      title: group.querySelector(".settings__group-title")?.textContent,
      sections: Array.from(group.querySelectorAll(".settings__item")).map((item) =>
        item.textContent?.trim(),
      ),
    }));
    expect(listed).toEqual([
      {
        title: "Personal",
        sections: [
          "Preferences",
          "Notifications",
          "Channels",
          "Personal Computers",
          "Vault",
          "Approvals",
          "Usage",
        ],
      },
      {
        title: "Space",
        sections: ["Members & invitations", "Models", "Space Computers", "Usage & Limits"],
      },
    ]);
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
    const spaceGroup = groups.find(
      (group) => group.querySelector(".settings__group-title")?.textContent === "Space",
    );
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(9);
    expect(
      Array.from(spaceGroup?.querySelectorAll(".settings__item") ?? []).map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["Members", "Models"]);
    expect(view.baseElement.querySelector('[data-section="space-usage"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-section="space-computers"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-section="invitations"]')).toBeNull();

    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
    await waitFor(() => expect(panelText(view, "Personal Computers")).toBeTruthy());
    expect(space.asked).not.toContain("computer_admin_inventory");
  });

  it("does not read the Space inventory after an Admin's Personal Computer write", async () => {
    space.computersCapability = {
      desktops: true,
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
    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
    await waitFor(() => expect(panelText(view, "Personal Computers")).toBeTruthy());

    const settings = within(element<HTMLElement>(view, ".settings"));
    flush(() => fireEvent.click(settings.getByRole("button", { name: "Add a computer" })));
    flush(() =>
      fireEvent.click(settings.getByRole("button", { name: "Create a Hosted Computer" })),
    );
    fireEvent.input(element<HTMLInputElement>(view, '[name="computer_name"]'), {
      target: { value: "Personal Desktop" },
    });
    flush();
    await waitFor(() => expect(button(view, "Create Hosted Computer").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Create Hosted Computer")));
    await waitFor(() =>
      expect(space.computerCreates).toEqual([{ name: "Personal Desktop", sharing: "exclusive" }]),
    );
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer created"),
    );
    expect(space.asked).not.toContain("computer_admin_inventory");
  });

  it("does not fill the Space inventory from a response that lands after leaving it", async () => {
    space.computersCapability = {
      desktops: true,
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
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
    await drain();

    flush(() => fireEvent.click(settingsSection(view, "Models")));
    await waitFor(() => expect(panelText(view, "Models")).toBeTruthy());
    space.adminComputers = [adminComputer("late", "Late Box")];
    first.resolve();
    await waitFor(() =>
      expect(space.asked.filter((command) => command === "computer_admin_inventory")).toHaveLength(
        1,
      ),
    );

    // The fresh read is held too, so a stale answer cannot be hidden by it.
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
    await drain();
    expect(view.baseElement.querySelector(".admin-computers")?.textContent).not.toContain(
      "Late Box",
    );
    second.resolve();
    await waitFor(() =>
      expect(space.asked.filter((command) => command === "computer_admin_inventory")).toHaveLength(
        2,
      ),
    );
  });

  it("keeps only the newest overlapping Space inventory response", async () => {
    space.computersCapability = {
      desktops: true,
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
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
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
        2,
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
    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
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
    await waitFor(() => expect(panelText(view, "Personal Computers")).toContain("Fresh Box"));
    releaseSettings();
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    // The record's coalesced list read lands after its window closes.
    await waitFor(() =>
      expect(space.asked.filter((command) => command === "computer_list")).toHaveLength(before + 3),
    );

    expect(panelText(view, "Personal Computers")).toContain("Fresh Box");
    expect(panelText(view, "Personal Computers")).not.toContain(base.name);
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
    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
    await drain();
    await waitFor(() => expect(space.holds.computer_list).toHaveLength(0));
    space.computers = [{ ...base, id: "retry", name: "Retry Box" }];
    releaseSettings();
    await waitFor(() => expect(panelText(view, "Personal Computers")).toContain("Retry Box"));

    space.computers = [{ ...base, id: "record", name: "Stale Record Box" }];
    releaseRecord();
    await waitFor(() =>
      expect(
        space.asked.filter((command) => command === "computer_list").length,
      ).toBeGreaterThanOrEqual(before + 2),
    );
    await drain();
    expect(panelText(view, "Personal Computers")).toContain("Retry Box");
    expect(panelText(view, "Personal Computers")).not.toContain("Stale Record Box");
  });

  it("clears a Computer read error when a background record read succeeds", async () => {
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("bot_show"));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__loading")).toBeNull());
    space.refuse.computer_list = new Error("offline");
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
    await waitFor(() =>
      expect(panelText(view, "Personal Computers")).toContain("This could not be read."),
    );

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

    await waitFor(() => expect(panelText(view, "Personal Computers")).toContain("Background Box"));
    expect(panelText(view, "Personal Computers")).not.toContain("This could not be read.");
    const section = element<HTMLElement>(
      view,
      '.settings__pane[aria-label="Personal Computers"] .settings-section',
    );
    expect(section.getAttribute("aria-busy")).toBe("false");
  });

  it("falls back to Preferences and forgets the inventory after a role downgrade", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 1,
      space_limit: 10,
      space_used: 1,
      always_on: false,
    };
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    await openSettingsSurface(view);
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(11);
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
    await waitFor(() => expect(view.baseElement.querySelector(".admin-computers")).toBeTruthy());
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

    await waitFor(() => expect(panelText(view, "Preferences")).toBeTruthy());
    expect(settingsSection(view, "Preferences").getAttribute("aria-current")).toBe("page");
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(9);
    expect(view.baseElement.querySelector('[data-section="space-computers"]')).toBeNull();
    expect(view.baseElement.querySelector(".admin-computers")).toBeNull();
    expect(inventoryReads()).toBe(before);
  });
});
