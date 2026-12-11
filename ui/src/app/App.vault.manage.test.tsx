// What the Settings surface lets the User change about a Vault entry: its
// label, hint, and Bots, and its value, which is written once and never shown.
// The fake Space keeps the changes a real Space records and the value it seals.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { VaultEntry } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { VAULT_LOGIN_SCHEMA, VAULT_SSH_SCHEMA } from "@/test/fakeSpace/vault";
import {
  button,
  element,
  mobile,
  openSettingsSection,
  panelText,
  record,
  renderApp,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const siteKey: VaultEntry = {
  entry: "e1",
  kind: "secret",
  name: "site-api-key",
  label: "Site API key",
  hint: "Sign in to the site.",
  bots: "all",
  values: {},
  variables: [],
  readable: true,
  last_used: null,
  owner: "u1",
};

// Every Bot the fake Space lists: Scout, Quill, and Sage.
function threeBots() {
  space.chats = [space.chat, space.otherChat, space.thirdChat];
}

// Opens the Settings dialog on the Vault section.
async function openVault(): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, "Vault");
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
  await waitFor(() => expect(panelText(view, "Vault")).toBeTruthy());
  // The section lives in the dialog the roster's account menu opens.
  expect(element(view, ".settings").getAttribute("role")).toBe("dialog");
  return view;
}

function field(view: View, name: string): HTMLInputElement {
  return element<HTMLInputElement>(view, `input[name="${name}"]`);
}

function typed(view: View, name: string, value: string) {
  fireEvent.input(field(view, name), { target: { value } });
  flush();
}

// Lets the answer to a read that already started land and reach the page.
async function settle() {
  for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

// Opens one row's editor and waits for the draft the entry fills in, so a test
// types into a form that has started from the record's values. The press is
// retried while a read the surface started still holds the controls: a press on
// a disabled control does nothing, and the first press that lands opens the
// form, which the same check then sees.
async function openEditor(view: View, form: "edit" | "replace") {
  const action = form === "edit" ? "Edit" : "Replace value";
  const name = form === "edit" ? "vault_label" : "vault_value";
  await waitFor(() => {
    flush(() => fireEvent.click(button(view, action)));
    expect(field(view, name)).toBeTruthy();
  });
  if (form === "edit") {
    await waitFor(() => expect(field(view, "vault_label").value.trim()).toBe("Site API key"));
  }
}

describe("App Vault entry management", () => {
  it("keeps a failed Vault read distinct from empty and retries it", async () => {
    space.vaultEntries = [];
    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    const view = await openVault();

    await waitFor(() => expect(button(view, "Try again")).toBeTruthy());
    expect(panelText(view, "Vault")).toContain("This could not be read.");
    expect(panelText(view, "Vault")).not.toContain("No Vault entries");

    space.refuse.vault_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(panelText(view, "Vault")).toContain("No Vault entries"));
    expect(panelText(view, "Vault")).not.toContain("This could not be read.");
  });

  it("keeps the last Vault rows while a failed refresh offers Retry", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    record("neha.vault.updated", {
      entry: "e1",
      owner: "u1",
      label: "Site API key",
      hint: "Sign in to the site.",
      bots: "all",
      value_replaced: false,
    });
    await waitFor(() => expect(panelText(view, "Vault")).toContain("This could not be read."));
    expect(panelText(view, "Vault")).toContain("Site API key");
    expect(panelText(view, "Vault")).not.toContain("No Vault entries");

    space.refuse.vault_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(panelText(view, "Vault")).not.toContain("This could not be read."));
    expect(panelText(view, "Vault")).toContain("Site API key");
  });

  it("reports a saved removal even when its follow-up read fails", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    flush(() => fireEvent.click(button(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove entry?")));

    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe(
        "Your change was saved, but the list could not be refreshed.",
      ),
    );
    expect(space.vaultRemoves).toEqual(["e1"]);
    expect(button(view, "Try again")).toBeTruthy();
    expect(element(view, ".dialog__note").textContent).not.toBe("Entry removed");
  });

  it("reports a saved metadata update even when its follow-up read fails", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    await openEditor(view, "edit");
    typed(view, "vault_label", "Deploy key");

    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    flush(() => fireEvent.click(button(view, "Save")));

    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe(
        "Your change was saved, but the list could not be refreshed.",
      ),
    );
    expect(space.vaultUpdates).toEqual([{ entry: "e1", label: "Deploy key" }]);
    expect(panelText(view, "Vault")).toContain("Site API key");
    expect(view.container.querySelector(".row__editor")).toBeNull();
    expect(element(view, ".dialog__note").textContent).not.toBe("Entry updated");
  });

  it("clears a saved replacement's draft even when its follow-up read fails", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    await openEditor(view, "replace");
    typed(view, "vault_value", "saved-secret");

    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    flush(() => fireEvent.click(button(view, "Replace")));

    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe(
        "Your change was saved, but the list could not be refreshed.",
      ),
    );
    expect(space.vaultReplacements).toEqual([{ entry: "e1", value: "saved-secret" }]);
    expect(view.container.querySelector(".row__editor")).toBeNull();
    expect(view.container.textContent).not.toContain("saved-secret");
    expect(element(view, ".dialog__note").textContent).not.toBe("Value replaced");
  });

  it("edits a label and sends only the field that changed", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    await openEditor(view, "edit");
    // The form starts from the entry as the record has it.
    expect(field(view, "vault_hint").value).toBe("Sign in to the site.");

    typed(view, "vault_label", "Deploy key");
    flush(() => fireEvent.click(button(view, "Save")));

    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    // Only the label travels; the untouched hint and Bots keep their values.
    expect(space.vaultUpdates[0]).toEqual({ entry: "e1", label: "Deploy key" });
    // The row shows what the record now holds, and the editor closes.
    await waitFor(() => expect(element(view, ".row__name").textContent).toBe("Deploy key"));
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Entry updated"));
    expect(view.container.querySelector(".row__editor")).toBeNull();
  });

  it("keeps an open editor while another Vault read answers", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    await openEditor(view, "edit");
    const row = element(view, ".rows .row");
    typed(view, "vault_label", "Draft name");

    // The record says another client changed the Vault, so the section reads it
    // again. The entry did not change, so the row keeps its form and its draft.
    const reads = space.asked.filter((asked) => asked === "vault_list").length;
    record("neha.vault.updated", {
      entry: "e1",
      owner: "u1",
      label: "Site API key",
      hint: "Sign in to the site.",
      bots: "all",
      value_replaced: false,
    });
    await waitFor(() =>
      expect(space.asked.filter((asked) => asked === "vault_list").length).toBeGreaterThan(reads),
    );
    // The answer lands, and the row it answers about keeps its element, its
    // editor, and the draft in it.
    await settle();
    expect(element(view, ".rows .row")).toBe(row);
    expect(view.container.querySelector(".row__editor")).toBeTruthy();
    expect(field(view, "vault_label").value).toBe("Draft name");
  });

  it("edits the hint and the Bots that may use the entry", async () => {
    threeBots();
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    await openEditor(view, "edit");
    typed(view, "vault_hint", "Use the deploy site.");
    // Choosing Bots by hand starts from every Bot; the entry keeps only Scout.
    flush(() => fireEvent.click(field(view, "vault_bots_all")));
    await waitFor(() => expect(field(view, "vault_bot_b2")).toBeTruthy());
    flush(() => fireEvent.click(field(view, "vault_bot_b2")));
    flush(() => fireEvent.click(field(view, "vault_bot_b3")));
    flush(() => fireEvent.click(button(view, "Save")));

    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({
      entry: "e1",
      hint: "Use the deploy site.",
      bots: { chosen: ["b1"] },
    });
    // The editor closes with the answer, and the row shows what the record now
    // holds: the new hint, and Scout alone.
    await waitFor(() => expect(view.container.querySelector(".row__editor")).toBeNull());
    await waitFor(() => expect(panelText(view, "Vault")).toContain("Use the deploy site."));
    expect(panelText(view, "Vault")).toContain("Bots: Scout");
    expect(panelText(view, "Vault")).not.toContain("Quill");
  });

  it("replaces the value once and never shows it", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    // One editor at a time: opening the value form closes the metadata form.
    await openEditor(view, "edit");
    flush(() => fireEvent.click(button(view, "Replace value")));
    await waitFor(() => expect(field(view, "vault_value")).toBeTruthy());
    expect(view.container.querySelectorAll(".row__editor")).toHaveLength(1);
    expect(view.container.querySelector('[name="vault_label"]')).toBeNull();
    // The value is typed into a field that hides it.
    expect(field(view, "vault_value").type).toBe("password");

    typed(view, "vault_value", "s3cret-replacement");
    flush(() => fireEvent.click(button(view, "Replace")));

    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({
      entry: "e1",
      value: "s3cret-replacement",
    });
    // The Space sealed the value, and the page asked for the entry list only.
    expect(space.vaultValues.e1).toBe("s3cret-replacement");
    expect(space.asked.filter((asked) => asked === "vault_replace")).toHaveLength(1);
    await waitFor(() => expect(view.container.querySelector(".row__editor")).toBeNull());
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Value replaced"));
    // The value is gone from the dialog with the form that held it, and the
    // row kept no draft: reopening the form starts empty.
    expect(view.container.textContent).not.toContain("s3cret-replacement");
    expect(element(view, ".settings").querySelectorAll("input")).toHaveLength(0);
    await openEditor(view, "replace");
    expect(field(view, "vault_value").value).toBe("");
  });

  it("clears the replace draft when the form closes", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    // Cancel takes the typed value away with the form it belonged to.
    await openEditor(view, "replace");
    typed(view, "vault_value", "half-typed");
    flush(() => fireEvent.click(button(view, "Cancel")));
    await waitFor(() => expect(view.container.querySelector('[name="vault_value"]')).toBeNull());
    // Reopening starts from an empty field, not from the cancelled draft.
    await openEditor(view, "replace");
    expect(field(view, "vault_value").value).toBe("");
  });

  it("repairs an unreadable entry and clears its warning", async () => {
    space.vaultEntries = [{ ...siteKey, readable: false }];
    const view = await openVault();
    expect(panelText(view, "Vault")).toContain("Needs attention");

    // The Replace action the warning names is the repair.
    await openEditor(view, "replace");
    typed(view, "vault_value", "repair-value");
    flush(() => fireEvent.click(button(view, "Replace")));

    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    // The fake Space repairs the entry, and the read that follows clears the
    // warning while keeping the row and its metadata.
    await waitFor(() => expect(panelText(view, "Vault")).not.toContain("Needs attention"));
    expect(panelText(view, "Vault")).toContain("Site API key");
    expect(view.container.querySelectorAll(".rows .row")).toHaveLength(1);
    // The repair value is write-only: it is nowhere on the page.
    expect(view.container.textContent).not.toContain("repair-value");
  });

  it("keeps an open editor's draft when a streamed use updates the row", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    await openEditor(view, "edit");
    typed(view, "vault_label", "Unsaved label");
    typed(view, "vault_hint", "Unsaved hint");

    // A Bot's action uses the entry elsewhere, so the listing reaches the open
    // dialog with a new last use. The row persists and the editor it holds keeps
    // the draft the User typed.
    space.useVault("e1", "b1", "2026-11-01T09:33:00.000Z");
    await waitFor(() => expect(panelText(view, "Vault")).toContain("by Scout"));
    expect(view.container.querySelector(".row__editor")).toBeTruthy();
    expect(field(view, "vault_label").value).toBe("Unsaved label");
    expect(field(view, "vault_hint").value).toBe("Unsaved hint");
  });

  it("keeps a never-used answer distinct from a Space without the field", async () => {
    // A Space written before the last use answers no field: the row says nothing.
    const legacy = { ...siteKey } as Partial<VaultEntry>;
    delete legacy.last_used;
    space.vaultEntries = [legacy as VaultEntry];
    const view = await openVault();
    expect(panelText(view, "Vault")).toContain("Site API key");
    expect(panelText(view, "Vault")).not.toContain("Never used");

    // The next read answers an explicit null: the entry has never been used, and
    // the row must take the new answer rather than keep the older object.
    space.vaultEntries = [{ ...siteKey }];
    record("neha.vault.updated", {
      entry: "e1",
      owner: "u1",
      label: "Site API key",
      hint: "Sign in to the site.",
      bots: "all",
      value_replaced: false,
    });
    await waitFor(() => expect(panelText(view, "Vault")).toContain("Never used"));
  });

  it("keeps a needs-attention entry's flag while its metadata changes", async () => {
    space.vaultEntries = [{ ...siteKey, readable: false }];
    const view = await openVault();
    expect(panelText(view, "Vault")).toContain("Needs attention");

    // Editing the label leaves the unreadable value as it is: the read the
    // dialog performs after the change still says the entry needs repair.
    await openEditor(view, "edit");
    typed(view, "vault_label", "Still damaged");
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({ entry: "e1", label: "Still damaged" });
    await waitFor(() => expect(panelText(view, "Vault")).toContain("Still damaged"));
    expect(panelText(view, "Vault")).toContain("Needs attention");
  });

  it("keeps a refused replacement's draft for another try", async () => {
    space.vaultEntries = [{ ...siteKey }];
    space.refuse.vault_replace = new ProtocolError(
      "invalid_argument",
      "the value is already in use",
    );
    const view = await openVault();

    await openEditor(view, "replace");
    typed(view, "vault_value", "first-try");
    flush(() => fireEvent.click(button(view, "Replace")));
    // A refused write is not an answer, so the draft stays in the open form.
    await waitFor(() =>
      expect(element(view, ".row__editor .form__error").textContent).toBe(
        "There is a problem with that value.",
      ),
    );
    expect(space.vaultReplacements).toEqual([]);
    expect(field(view, "vault_value").value).toBe("first-try");

    // The second try carries the draft the first one kept.
    space.refuse.vault_replace = undefined;
    flush(() => fireEvent.click(button(view, "Replace")));
    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({ entry: "e1", value: "first-try" });
    await waitFor(() => expect(view.container.querySelector(".row__editor")).toBeNull());
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Value replaced"));
  });

  it("keeps a refused replacement's value and error when removal is cancelled", async () => {
    space.vaultEntries = [{ ...siteKey }];
    space.refuse.vault_replace = new ProtocolError(
      "invalid_argument",
      "the value is already in use",
    );
    const view = await openVault();

    await openEditor(view, "replace");
    typed(view, "vault_value", "first-try");
    flush(() => fireEvent.click(button(view, "Replace")));
    await waitFor(() =>
      expect(element(view, ".row__editor .form__error").textContent).toBe(
        "There is a problem with that value.",
      ),
    );

    flush(() => fireEvent.click(button(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    expect(element(view, ".row__editor .form__error").textContent).toBe(
      "There is a problem with that value.",
    );
    expect(field(view, "vault_value").value).toBe("first-try");

    flush(() => fireEvent.click(element(view, ".inline-confirm .btn--quiet")));
    await waitFor(() => expect(button(view, "Remove")).toBeTruthy());
    expect(element(view, ".row__editor .form__error").textContent).toBe(
      "There is a problem with that value.",
    );
    expect(field(view, "vault_value").value).toBe("first-try");
    expect(space.vaultRemoves).toEqual([]);
  });

  it("sends only the fields the User changed when the record keeps spaces", async () => {
    threeBots();
    // The record's own values may keep surrounding spaces; they are not a
    // change the User made, and an untouched field keeps them.
    space.vaultEntries = [{ ...siteKey, label: " Site API key ", hint: " Sign in to the site. " }];
    const view = await openVault();

    // A Bots-only edit sends the Bots and nothing else.
    await openEditor(view, "edit");
    flush(() => fireEvent.click(field(view, "vault_bots_all")));
    await waitFor(() => expect(field(view, "vault_bot_b2")).toBeTruthy());
    flush(() => fireEvent.click(field(view, "vault_bot_b2")));
    flush(() => fireEvent.click(field(view, "vault_bot_b3")));
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({ entry: "e1", bots: { chosen: ["b1"] } });
    await waitFor(() => expect(view.container.querySelector(".row__editor")).toBeNull());

    // A label-only edit sends the label and nothing else.
    await openEditor(view, "edit");
    typed(view, "vault_label", "Deploy key");
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(2));
    expect(space.vaultUpdates[1]).toEqual({ entry: "e1", label: "Deploy key" });
  });

  it("keeps the form open with the message when the Space refuses a change", async () => {
    space.vaultEntries = [{ ...siteKey }];
    space.refuse.vault_update = new ProtocolError("invalid_argument", "the label is already taken");
    const view = await openVault();

    await openEditor(view, "edit");
    typed(view, "vault_label", "Deploy key");
    flush(() => fireEvent.click(button(view, "Save")));

    // The refusal shows in the form, which keeps the draft for another try.
    await waitFor(() =>
      expect(element(view, ".row__editor .form__error").textContent).toBe(
        "There is a problem with that value.",
      ),
    );
    expect(space.vaultUpdates).toEqual([]);
    expect(field(view, "vault_label").value).toBe("Deploy key");

    space.refuse.vault_update = undefined;
    flush(() => fireEvent.click(button(view, "Save")));
    await waitFor(() => expect(space.vaultUpdates).toEqual([{ entry: "e1", label: "Deploy key" }]));
    await waitFor(() => expect(view.container.querySelector(".row__editor")).toBeNull());
  });

  it("keeps Remove asking twice beside the editors", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    await openEditor(view, "edit");
    // The first press only arms the removal; the editor does not remove it.
    flush(() => fireEvent.click(button(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    expect(space.vaultRemoves).toEqual([]);
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(space.vaultRemoves).toEqual(["e1"]));
    await waitFor(() => expect(view.container.querySelectorAll(".rows .row")).toHaveLength(0));
  });

  it("keeps a refused removal armed for another confirmation", async () => {
    space.vaultEntries = [{ ...siteKey }];
    space.refuse.vault_remove = new ProtocolError("internal", "the Space refused the removal");
    const view = await openVault();
    flush(() => fireEvent.click(button(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(element(view, ".dialog__error")).toBeTruthy());
    expect(button(view, "Remove entry?")).toBeTruthy();
    await waitFor(() => expect(button(view, "Remove entry?").disabled).toBe(false));

    space.refuse.vault_remove = undefined;
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(space.vaultRemoves).toEqual(["e1"]));
  });

  it("says the actions and fields in the reader's language", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    flush(() => setLocale("zh-CN"));

    await waitFor(() => expect(button(view, "修改")).toBeTruthy());
    expect(button(view, "更换值")).toBeTruthy();
    flush(() => fireEvent.click(button(view, "修改")));
    await waitFor(() => expect(field(view, "vault_label").value).toBe("Site API key"));
    const metadata = element(view, ".row__editor").textContent ?? "";
    expect(metadata).toContain("名称");
    expect(metadata).toContain("提示");
    expect(metadata).toContain("全部 Bot");
    expect(metadata).not.toContain("Label");
    expect(button(view, "保存")).toBeTruthy();
    expect(button(view, "取消")).toBeTruthy();

    flush(() => fireEvent.click(button(view, "更换值")));
    await waitFor(() => expect(field(view, "vault_value")).toBeTruthy());
    const valueForm = element(view, ".row__editor").textContent ?? "";
    expect(valueForm).toContain("新的值");
    expect(valueForm).toContain("值不会再次显示。");
    expect(valueForm).not.toContain("New value");
    expect(button(view, "更换")).toBeTruthy();
  });

  it("keeps a needs-attention row's controls reachable on a phone", async () => {
    threeBots();
    space.vaultEntries = [
      {
        ...siteKey,
        readable: false,
        last_used: { at: "2026-11-01T09:33:00.000Z", bot: "b1", bot_name: "Scout" },
      },
    ];
    mobile();
    history.replaceState(null, "");
    const view = await openVault();

    // The row's actions stand on their own line at this width, and each one is
    // present and enabled when the section opens.
    await waitFor(() => expect(button(view, "Edit").disabled).toBe(false));
    await waitFor(() => expect(button(view, "Replace value").disabled).toBe(false));
    await waitFor(() => expect(button(view, "Remove").disabled).toBe(false));
    // The warning is on screen at this width, and the repair action beside it
    // stays reachable.
    expect(panelText(view, "Vault")).toContain("Needs attention");
    // The last use sits with the metadata at this width too.
    expect(panelText(view, "Vault")).toContain("Last used");
    expect(panelText(view, "Vault")).toContain("Replace value");
    await openEditor(view, "edit");
    // A read the surface started when it opened may still be in flight; its
    // answer releases the controls.
    await waitFor(() => expect(button(view, "Cancel").disabled).toBe(false));
    // A change enables the form's one primary action.
    typed(view, "vault_label", "Phone key");
    await waitFor(() => expect(button(view, "Save").disabled).toBe(false));
  });

  it("allows an entry no Bot may use", async () => {
    threeBots();
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    await openEditor(view, "edit");

    flush(() => fireEvent.click(field(view, "vault_bots_all")));
    await waitFor(() => expect(field(view, "vault_bot_b1")).toBeTruthy());
    for (const id of ["b1", "b2", "b3"]) {
      flush(() => fireEvent.click(field(view, `vault_bot_${id}`)));
    }

    // The Space allows an entry that no Bot may use, so the editor does too; it
    // says so beside the choice instead of refusing the save.
    expect(panelText(view, "Vault")).toContain("No Bot can use it");
    expect(button(view, "Save").hasAttribute("disabled")).toBe(false);
    const form = field(view, "vault_label").closest("form");
    if (!form) throw new Error("no Vault editor");
    fireEvent.submit(form);
    await waitFor(() =>
      expect(space.vaultUpdates).toEqual([{ entry: "e1", bots: { chosen: [] } }]),
    );
    await waitFor(() => expect(panelText(view, "Vault")).toContain("No Bot can use it"));
  });

  it("leaves an inline editor on Escape without closing Settings", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    await openEditor(view, "edit");

    flush(() => fireEvent.keyDown(field(view, "vault_label"), { key: "Escape" }));

    await waitFor(() => expect(view.container.querySelector(".row__editor")).toBeNull());
    expect(view.container.querySelector(".settings")).not.toBeNull();
    await waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe("Edit"));
  });

  // A structured entry, as the Space lists the one a Bot asked for.
  const structured: VaultEntry = {
    ...siteKey,
    entry: "e2",
    name: "prod-bastion",
    label: "Bastion key",
    hint: "Reach the production bastion.",
    template: "ssh",
    schema: VAULT_SSH_SCHEMA,
    values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
    variables: [
      { field: "private_key", variable: "PROD_BASTION_PRIVATE_KEY_FILE", file: true },
      { field: "passphrase", variable: "PROD_BASTION_PASSPHRASE", file: false },
    ],
  };

  it("edits a structured entry's readable fields and clears an optional one with null", async () => {
    space.vaultEntries = [{ ...structured }];
    const view = await openVault();
    await waitFor(() => {
      flush(() => fireEvent.click(button(view, "Edit")));
      expect(field(view, "vault_label")).toBeTruthy();
    });

    // The write-only fields stay out of the metadata editor; the readable ones
    // take the schema form.
    expect(field(view, "vault_label").value).toBe("Bastion key");
    expect(view.container.querySelector('[name="vault-edit-e2-private_key"]')).toBeNull();
    const host = element<HTMLInputElement>(view, '[name="vault-edit-e2-host"]');
    expect(host.value).toBe("10.0.1.5");
    typed(view, "vault-edit-e2-host", "10.0.2.9");
    // Clearing an optional number field sends an explicit null.
    typed(view, "vault-edit-e2-port", "");
    flush(() => fireEvent.click(button(view, "Save")));

    await waitFor(() =>
      expect(space.vaultUpdates).toEqual([
        { entry: "e2", values: { host: "10.0.2.9", port: null } },
      ]),
    );
    await waitFor(() => expect(view.container.querySelector(".row__editor")).toBeNull());
  });

  it("replaces a structured entry's secrets without a legacy value", async () => {
    space.vaultEntries = [{ ...structured }];
    const view = await openVault();

    flush(() => fireEvent.click(button(view, "Replace value")));
    await waitFor(() =>
      expect(view.container.querySelector('[name="vault-replace-e2-private_key"]')).toBeTruthy(),
    );
    // The old single-value form is gone for this entry.
    expect(view.container.querySelector('[name="vault_value"]')).toBeNull();
    fireEvent.input(
      element<HTMLTextAreaElement>(view, 'textarea[name="vault-replace-e2-private_key"]'),
      { target: { value: "-----BEGIN KEY-----" } },
    );
    flush();
    flush(() => fireEvent.click(button(view, "Replace")));

    await waitFor(() =>
      expect(space.vaultReplacements).toEqual([
        { entry: "e2", secrets: { private_key: "-----BEGIN KEY-----" } },
      ]),
    );
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Value replaced"));
    // The secret is write-only: the closed editor leaves no copy on the page.
    expect(view.container.textContent).not.toContain("-----BEGIN KEY-----");
  });

  it("clears an optional secret through an explicit choice", async () => {
    space.vaultEntries = [{ ...structured }];
    const view = await openVault();
    flush(() => fireEvent.click(button(view, "Replace value")));
    await waitFor(() =>
      expect(view.container.querySelector('input[name="vault_clear_private_key"]')).toBeTruthy(),
    );
    // The explicit clear enables the write without text; text typed into the
    // same field is ignored, so the field is removed rather than replaced.
    fireEvent.input(
      element<HTMLTextAreaElement>(view, 'textarea[name="vault-replace-e2-private_key"]'),
      { target: { value: "typed then cleared" } },
    );
    flush(() => fireEvent.click(element(view, 'input[name="vault_clear_private_key"]')));
    flush(() => fireEvent.click(button(view, "Replace")));

    await waitFor(() =>
      expect(space.vaultReplacements).toEqual([{ entry: "e2", secrets: { private_key: "" } }]),
    );
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Value replaced"));
  });

  it("offers no clear for a required secret", async () => {
    space.vaultEntries = [
      {
        ...structured,
        entry: "e3",
        name: "site-login",
        label: "Site login",
        hint: "Sign in to the site.",
        template: "login",
        schema: VAULT_LOGIN_SCHEMA,
        values: { url: "https://example.com", username: "ada" },
        variables: [],
      },
    ];
    const view = await openVault();
    flush(() => fireEvent.click(button(view, "Replace value")));
    await waitFor(() =>
      expect(view.container.querySelector('[name="vault-replace-e3-password"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('input[name="vault_clear_password"]')).toBeNull();
  });
});
