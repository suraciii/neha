import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { VaultEntry, VaultRequest, VaultSchema } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  structuredRequest,
  VAULT_CARD_SCHEMA,
  VAULT_DATABASE_SCHEMA,
  VAULT_LOGIN_SCHEMA,
  VAULT_SSH_SCHEMA,
} from "@/test/fakeSpace/vault";
import CredentialCard from "./CredentialCard";

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

const legacy: VaultRequest = {
  request: "v1",
  run: "r1",
  chat: "h1",
  bot: "b1",
  kind: "secret",
  name: "site-api-key",
  label: "Site API key",
  purpose: "Sign in to the site.",
  saved: false,
  declined: false,
};

function entry(overrides: Partial<VaultEntry> = {}): VaultEntry {
  return {
    entry: "e1",
    kind: "secret",
    name: "prod-bastion",
    label: "Bastion key",
    hint: "Reach the bastion.",
    bots: { chosen: ["b1"] },
    readable: true,
    last_used: null,
    owner: "u1",
    template: "ssh",
    schema: VAULT_SSH_SCHEMA,
    values: {},
    variables: [],
    ...overrides,
  };
}

function card(
  request: VaultRequest,
  entries: VaultEntry[] = [],
  options: { group?: boolean } = {},
) {
  const onSave = vi.fn();
  const onGrant = vi.fn();
  const onDecline = vi.fn();
  const view = render(() => (
    <CredentialCard
      request={request}
      botName="Scout"
      group={options.group}
      entries={entries}
      pending={false}
      onSave={onSave}
      onGrant={onGrant}
      onDecline={onDecline}
    />
  ));
  return { ...view, onSave, onGrant, onDecline };
}

function control<T extends Element>(root: HTMLElement, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in root`);
  return found;
}

function button(root: HTMLElement, text: string): HTMLButtonElement {
  const found = Array.from(root.querySelectorAll<HTMLButtonElement>("button")).find(
    (candidate) => candidate.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button`);
  return found;
}

function openDialog(screen: { container: HTMLElement; baseElement: HTMLElement }): HTMLElement {
  flush(() => fireEvent.click(button(screen.container, "Open")));
  return control<HTMLElement>(screen.baseElement, ".credential-dialog");
}

describe("CredentialCard", () => {
  it("renders a compact card in the stream and opens a secure form modal for a legacy value", () => {
    const screen = card(legacy);
    // Compact card stays closed until the User clicks Open.
    expect(screen.container.textContent).toContain("Site API key");
    expect(screen.container.textContent).toContain("Vault · Opens a secure form");
    expect(screen.baseElement.querySelector(".credential-dialog")).toBeNull();

    const dialog = openDialog(screen);
    // The dialog is the credential's own scoped shell: a plain heading with
    // the request's real label, never the phone sheet's title pill.
    expect(dialog.classList.contains("credential-dialog")).toBe(true);
    expect(control<HTMLElement>(dialog, "h2.dialog__title").textContent).toBe("Site API key");
    // With no saved entry there is only the filling path.
    expect(dialog.querySelector(".credential__modes")).toBeNull();
    const field = control<HTMLInputElement>(dialog, 'input[name="vault_value"]');
    expect(field.type).toBe("password");
    // Eye toggle reveals and hides the current draft.
    const toggle = control<HTMLButtonElement>(dialog, ".vault-secret .password-input__toggle");
    flush(() => fireEvent.click(toggle));
    expect(field.type).toBe("text");
    flush(() => fireEvent.click(toggle));
    expect(field.type).toBe("password");

    // A new login is saved to the Vault unless the User says otherwise, and
    // the primary action says so.
    const save = control<HTMLInputElement>(dialog, 'input[name="vault_save"]');
    expect(save.checked).toBe(true);
    expect(save.getAttribute("aria-describedby")).toBe(
      control(dialog, ".credential__save-hint").id,
    );
    expect(button(dialog, "Save and provide")).toBeTruthy();

    flush(() => fireEvent.input(field, { target: { value: "s3cret" } }));
    flush(() => fireEvent.click(button(dialog, "Save and provide")));

    expect(screen.onSave).toHaveBeenCalledWith(legacy, {
      value: "s3cret",
      ephemeral: false,
    });
    // A failed or pending command keeps the draft until the request settles.
    expect(field.value).toBe("s3cret");

    // Turning the save switch off makes the entry belong to this Run alone:
    // the note under the switch and the primary action both say so.
    flush(() => fireEvent.input(field, { target: { value: "one-run" } }));
    flush(() => fireEvent.click(save));
    expect(control(dialog, ".credential__save-hint").textContent).toBe(
      "Used for this Run only. Nothing is saved or shown in Chat.",
    );
    expect(button(dialog, "Provide once")).toBeTruthy();
    flush(() => fireEvent.click(button(dialog, "Provide once")));
    expect(screen.onSave).toHaveBeenLastCalledWith(legacy, {
      value: "one-run",
      ephemeral: true,
    });

    // Turning it back on restores the saving action.
    flush(() => fireEvent.click(save));
    expect(button(dialog, "Save and provide")).toBeTruthy();
  });

  it("names the requesting Bot, the site, and the purpose, and unfolds the full address on request", () => {
    const address = "https://cloud.example/account/billing/renewal";
    const request = structuredRequest({
      request: "v-login",
      name: "cloud-login",
      label: "Customer portal",
      purpose: "Review and pay the annual bill.",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: { url: address, username: "" },
    });
    const screen = card(request);
    const dialog = openDialog(screen);

    const who = control<HTMLElement>(dialog, ".credential__request");
    // The Bot's picture stands beside the line that names it and the site.
    expect(who.querySelector(".bav")).toBeTruthy();
    expect(control<HTMLElement>(who, ".credential__requester").textContent).toBe(
      "Scout wants to sign in to cloud.example",
    );
    // The Bot's own words are shown as given.
    expect(control<HTMLElement>(who, ".credential__purpose").textContent).toBe(
      "Review and pay the annual bill.",
    );

    // The full address stays folded until the reader asks for it.
    const fold = control<HTMLDetailsElement>(dialog, "details.credential__address");
    const trigger = control<HTMLElement>(dialog, ".credential__address summary");
    expect(fold.open).toBe(false);
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(dialog.querySelector(".credential__address-note")).toBeNull();
    flush(() => fireEvent.click(trigger));
    expect(fold.open).toBe(true);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(control<HTMLElement>(dialog, ".credential__address-url").textContent).toBe(address);
  });

  it("unfolds the address and notes a host field that names another site", () => {
    const schema: VaultSchema = {
      type: "object",
      fields: [
        { key: "url", title: "Site", type: "string", format: "uri" },
        { key: "host", title: "Host", type: "string", format: null },
        { key: "username", title: "Username", type: "string", format: null },
        { key: "password", title: "Password", type: "string", format: null, "x-secret": true },
      ],
      required: ["username", "password"],
    };
    const address = "https://cloud.example.com/login";
    const request = structuredRequest({
      request: "v-conflict",
      name: "cloud-login",
      label: "Customer portal",
      template: "custom",
      schema,
      defaults: { url: address, host: "cloud.evil.example", username: "" },
    });
    const dialog = openDialog(card(request));

    // The address names the site; the mismatched host field unfolds it right
    // away and says why both names are shown.
    expect(control<HTMLElement>(dialog, ".credential__requester").textContent).toBe(
      "Scout for cloud.example.com",
    );
    const fold = control<HTMLDetailsElement>(dialog, "details.credential__address");
    expect(fold.open).toBe(true);
    expect(control<HTMLElement>(dialog, ".credential__address-url").textContent).toBe(address);
    const note = control<HTMLElement>(dialog, ".credential__address-note");
    expect(note.getAttribute("role")).toBe("note");
    expect(note.textContent).toBe(
      "This request also names cloud.evil.example. Make sure the address is the one you expect.",
    );
  });

  it("shows only the Bot and its purpose when the request names no site", () => {
    const dialog = openDialog(card(legacy));
    const who = control<HTMLElement>(dialog, ".credential__request");
    expect(who.querySelector(".credential__address")).toBeNull();
    expect(control<HTMLElement>(who, ".credential__requester").textContent).toBe("Scout");
    expect(control<HTMLElement>(who, ".credential__purpose").textContent).toBe(
      "Sign in to the site.",
    );
  });

  it("defaults to Reuse on a strong name or host match and filters incompatible entries", () => {
    const request = structuredRequest({
      request: "v2",
      name: "prod-bastion",
      label: "Bastion SSH key",
    });
    const screen = card(request, [
      entry({ entry: "e1", name: "prod-bastion", label: "Bastion key" }),
      entry({
        entry: "e2",
        name: "web-server",
        label: "Web server",
        values: { host: "10.0.1.5" },
      }),
      entry({ entry: "e3", name: "deploy", label: "Deploy login", template: "login" }),
    ]);

    const dialog = openDialog(screen);
    // Exact name match opens directly on the existing entry tab.
    expect(button(dialog, "New credential")).toBeTruthy();
    expect(button(dialog, "Use an existing entry").getAttribute("aria-pressed")).toBe("true");
    // The same name sorts first, is chosen before the User acts, and the
    // incompatible login entry is excluded.
    const first = control<HTMLInputElement>(dialog, 'input[name="vault_entry"][value="e1"]');
    expect(first.checked).toBe(true);
    expect(control<HTMLInputElement>(dialog, 'input[name="vault_entry"][value="e2"]').checked).toBe(
      false,
    );
    expect(dialog.querySelector('input[name="vault_entry"][value="e3"]')).toBeNull();

    flush(() => fireEvent.click(button(dialog, "Allow for this Run")));
    expect(screen.onGrant).toHaveBeenCalledWith(request, "e1", false);
    expect(screen.onSave).not.toHaveBeenCalled();
  });

  it("persistently grants a chosen entry when the User asks, saying how long that lasts", () => {
    const request = structuredRequest();
    const screen = card(request, [entry()]);
    const dialog = openDialog(screen);
    const persistent = Array.from(
      dialog.querySelectorAll<HTMLInputElement>('input[name="vault_grant"]'),
    ).find((input) => input.closest("label")?.textContent?.includes("Also allow Scout"));
    if (!persistent) throw new Error("no persistent grant choice");
    const hint = control<HTMLElement>(dialog, ".credential__grant-hint");
    // This Run only changes nothing about the entry's later use.
    expect(hint.textContent).toContain("does not change who can use this entry later");
    expect(button(dialog, "Allow for this Run")).toBeTruthy();

    flush(() => fireEvent.click(persistent));
    // A lasting grant names its end: the User takes it back in the Vault.
    expect(hint.textContent).toContain("until you revoke it in the Vault");
    expect(button(dialog, "Allow from now on")).toBeTruthy();

    flush(() => fireEvent.click(button(dialog, "Allow from now on")));
    expect(screen.onGrant).toHaveBeenCalledWith(request, "e1", true);
  });

  it("fills a structured entry, sends values and secrets apart, and focuses the first empty field", async () => {
    const request = structuredRequest();
    const screen = card(request);
    const dialog = openDialog(screen);

    // Defaults prefill host, port, and username, so focus lands on the first
    // empty input (private_key).
    await waitFor(() =>
      expect(document.activeElement).toBe(control(dialog, '[name="credential-v1-private_key"]')),
    );
    expect(control<HTMLInputElement>(dialog, '[name="credential-v1-host"]').value).toBe("10.0.1.5");
    expect(control<HTMLInputElement>(dialog, '[name="credential-v1-username"]').value).toBe(
      "ubuntu",
    );
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v1-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(dialog, "Save and provide")));

    expect(screen.onSave).toHaveBeenCalledWith(request, {
      secrets: { private_key: "-----BEGIN KEY-----" },
      values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
      ephemeral: false,
    });
  });

  it("prefills a field's own schema default when the request names none", () => {
    const request = structuredRequest({ defaults: {} });
    const screen = card(request);
    const dialog = openDialog(screen);

    expect(control<HTMLInputElement>(dialog, '[name="credential-v1-port"]').value).toBe("22");
    expect(control<HTMLInputElement>(dialog, '[name="credential-v1-host"]').value).toBe("");
  });

  it("omits an optional enum the User cleared instead of sending an empty value", () => {
    const request = structuredRequest({
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      defaults: {},
    });
    const screen = card(request);
    const dialog = openDialog(screen);
    const engine = control<HTMLSelectElement>(dialog, '[name="credential-v1-engine"]');

    flush(() => fireEvent.change(engine, { target: { value: "postgres" } }));
    flush(() => fireEvent.change(engine, { target: { value: "" } }));
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v1-host"]'), {
        target: { value: "db.example" },
      }),
    );
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v1-password"]'), {
        target: { value: "s3cret" },
      }),
    );
    flush(() => fireEvent.click(button(dialog, "Save and provide")));

    expect(screen.onSave).toHaveBeenCalledWith(request, {
      secrets: { password: "s3cret" },
      values: { host: "db.example" },
      ephemeral: false,
    });
  });

  it("disables the primary action while required fields are empty and enables it once filled", () => {
    const request = structuredRequest({ defaults: {} });
    const screen = card(request);
    const dialog = openDialog(screen);
    const submit = button(dialog, "Save and provide");
    expect(submit.disabled).toBe(true);
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v1-host"]'), {
        target: { value: "db.example" },
      }),
    );
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v1-username"]'), {
        target: { value: "ada" },
      }),
    );
    // Required readable fields alone are not enough: a schema with secret
    // fields needs at least one secret.
    expect(submit.disabled).toBe(true);
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v1-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    expect(submit.disabled).toBe(false);
    flush(() => fireEvent.click(submit));
    expect(screen.onSave).toHaveBeenCalledTimes(1);
  });

  it("declines the request from the dialog and clears drafts on close without declining", () => {
    const screen = card(legacy);
    let dialog = openDialog(screen);
    flush(() =>
      fireEvent.input(control(dialog, 'input[name="vault_value"]'), { target: { value: "draft" } }),
    );
    // Closing with X discards the secret draft without declining the request.
    flush(() => fireEvent.click(control(dialog, ".dialog__close")));
    expect(screen.baseElement.querySelector(".credential-dialog")).toBeNull();
    expect(screen.onDecline).not.toHaveBeenCalled();

    // Reopening starts with an empty secret field; Decline ends the request.
    dialog = openDialog(screen);
    expect(control<HTMLInputElement>(dialog, 'input[name="vault_value"]').value).toBe("");
    flush(() => fireEvent.click(button(dialog, "Decline")));
    expect(screen.onDecline).toHaveBeenCalledWith(legacy);
  });

  it("hides Vault chrome, save switch, reuse tabs, and internal slug on ephemeral_only OTP forms", () => {
    const otpRequest: VaultRequest = {
      request: "v-otp",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "once-abcdef123456",
      label: "Amazon verification code",
      purpose: "Amazon sent a 6-digit code to your phone ending in 22.",
      ephemeral_only: true,
      template: "custom",
      schema: {
        type: "object",
        fields: [
          {
            key: "code",
            title: "Verification code",
            type: "string",
            format: "one_time_code",
            "x-secret": true,
          },
        ],
        required: ["code"],
      },
      saved: false,
      declined: false,
    };
    const screen = card(otpRequest, [entry({ name: "once-abcdef123456" })]);
    // Compact card shows no Vault branding.
    expect(screen.container.textContent).toContain("Opens a secure form");
    expect(screen.container.textContent).not.toContain("Vault");

    const dialog = openDialog(screen);
    expect(dialog.querySelector(".credential__modes")).toBeNull();
    expect(dialog.querySelector('input[name="vault_save"]')).toBeNull();
    expect(dialog.textContent).not.toContain("once-abcdef123456");
    expect(dialog.textContent).not.toContain("Vault");

    const input = control<HTMLInputElement>(dialog, '[name="credential-v-otp-code"]');
    expect(input.type).toBe("text");
    expect(input.getAttribute("autocomplete")).toBe("one-time-code");

    flush(() => fireEvent.input(input, { target: { value: "654321" } }));
    flush(() => fireEvent.click(button(dialog, "Provide once")));
    expect(screen.onSave).toHaveBeenCalledWith(otpRequest, {
      secrets: { code: "654321" },
      values: {},
      ephemeral: true,
    });
  });

  it("hides the internal slug on consumer login dialogs and reveals passwords on demand", () => {
    const loginRequest = structuredRequest({
      request: "v-login",
      name: "amazon-login",
      label: "Sign in to Amazon",
      purpose: "Sign in to check your recent orders.",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: { url: "https://www.amazon.com", username: "ada@example.com" },
    });
    const screen = card(loginRequest);
    const dialog = openDialog(screen);
    expect(dialog.querySelector(".credential__entry")).toBeNull();
    expect(dialog.textContent).not.toContain("amazon-login");
    const password = control<HTMLInputElement>(dialog, '[name="credential-v-login-password"]');
    expect(password.type).toBe("password");
    flush(() => fireEvent.click(control(dialog, ".vault-secret .password-input__toggle")));
    expect(password.type).toBe("text");
  });

  it("updates a named existing entry and keeps its Bots without auto-defaulting to Reuse", () => {
    const request = structuredRequest({
      request: "v2",
      name: "prod-bastion",
      label: "Bastion SSH key",
      replace: "e1",
      defaults: { host: "10.0.1.5", port: 22, username: "ubuntu" },
    });
    const screen = card(request, [
      entry({
        entry: "e1",
        label: "Bastion key",
        name: "prod-bastion",
        bots: { chosen: ["b2"] },
      }),
    ]);

    const dialog = openDialog(screen);
    // Replace opens on New/Update rather than re-granting the stale secret.
    expect(button(dialog, "New credential").getAttribute("aria-pressed")).toBe("true");
    expect(dialog.textContent).toContain("Bastion key");
    expect(dialog.textContent).toContain("prod-bastion");
    expect(dialog.textContent).toContain("Scout is added");
    expect(dialog.querySelector('input[name="vault_save"]')).toBeNull();
    expect(button(dialog, "Use an existing entry")).toBeTruthy();
    expect(button(dialog, "Update and continue")).toBeTruthy();

    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v2-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(dialog, "Update and continue")));
    expect(screen.onSave).toHaveBeenCalledWith(request, {
      secrets: { private_key: "-----BEGIN KEY-----" },
      values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
      ephemeral: false,
    });
  });

  it("still grants the saved entry a replacing request would update", () => {
    const request = structuredRequest({
      request: "v2",
      name: "prod-bastion",
      label: "Bastion SSH key",
      replace: "e1",
    });
    const screen = card(request, [
      entry({
        entry: "e1",
        label: "Bastion key",
        name: "prod-bastion",
        bots: { chosen: ["b2"] },
      }),
    ]);

    const dialog = openDialog(screen);
    flush(() => fireEvent.click(button(dialog, "Use an existing entry")));
    expect(dialog.querySelector(".credential__replace")).toBeNull();
    expect(dialog.querySelector('input[name="vault_save"]')).toBeNull();
    flush(() => fireEvent.click(button(dialog, "Allow for this Run")));
    expect(screen.onGrant).toHaveBeenCalledWith(request, "e1", false);
    expect(screen.onSave).not.toHaveBeenCalled();
  });

  it("offers no reuse for an entry whose value cannot be read", () => {
    const screen = card(legacy, [entry({ name: "site-api-key", readable: false })]);
    const dialog = openDialog(screen);
    expect(dialog.querySelector(".credential__modes")).toBeNull();
    expect(dialog.textContent).toContain("Sign in to the site.");
  });

  it("renders Chinese copy cleanly on the card and dialog", async () => {
    const screen = card(structuredRequest(), [], { group: true });
    expect(screen.container.textContent).toContain("Scout · Vault · Opens a secure form");
    const dialog = openDialog(screen);
    expect(dialog.textContent).toContain("SSH key");
    expect(dialog.textContent).toContain("prod-bastion");

    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(dialog.textContent).toContain("SSH 密钥"));
    expect(screen.container.textContent).toContain("Scout · 凭证库 · 打开安全表单");
    expect(dialog.textContent).toContain("保存并提供");
    expect(dialog.textContent).toContain("拒绝提供");
  });

  it("tells the truth about mixed and public-only forms when saving, using once, or replacing", () => {
    const mixedSchema: VaultSchema = {
      type: "object",
      fields: [
        { key: "name", title: "Name", type: "string", format: null },
        { key: "id_number", title: "ID number", type: "string", format: null, "x-secret": true },
      ],
      required: ["name", "id_number"],
    };
    const publicSchema: VaultSchema = {
      type: "object",
      fields: [
        { key: "contact", title: "Contact", type: "string", format: null },
        { key: "phone", title: "Phone", type: "string", format: null },
      ],
      required: ["contact"],
    };
    const mixed = structuredRequest({
      request: "v-mixed",
      name: "patient",
      label: "Patient details",
      template: "custom",
      schema: mixedSchema,
      defaults: {},
    });
    const mixedScreen = card(mixed);
    const mixedDialog = openDialog(mixedScreen);
    const mixedSave = control<HTMLInputElement>(mixedDialog, 'input[name="vault_save"]');
    expect(mixedSave.closest("label")?.textContent).toBe("Save to your Vault");
    expect(control(mixedDialog, ".credential__save-hint").textContent).toBe(
      "Locked fields stay encrypted and hidden from Scout. Other fields can be read and reused by Scout until you edit or revoke access in the Vault.",
    );
    flush(() => fireEvent.click(mixedSave));
    expect(control(mixedDialog, ".credential__save-hint").textContent).toBe(
      "Used for this Run only and not saved. Locked fields stay hidden from Chat; other fields are readable by Scout for this Run only.",
    );
    mixedScreen.unmount();

    const publicRequest = structuredRequest({
      request: "v-contact",
      name: "ada",
      label: "Contact details",
      template: "contact",
      schema: publicSchema,
      defaults: {},
    });
    const publicScreen = card(publicRequest);
    const publicDialog = openDialog(publicScreen);
    expect(control(publicDialog, ".credential__save-hint").textContent).toBe(
      "Saved as readable details without encryption. Only Scout can read them, and you can edit or remove them in the Vault.",
    );
    expect(
      control<HTMLInputElement>(publicDialog, 'input[name="vault_save"]').closest("label")
        ?.textContent,
    ).toBe("Save to your Vault");
    flush(() =>
      fireEvent.click(control<HTMLInputElement>(publicDialog, 'input[name="vault_save"]')),
    );
    expect(control(publicDialog, ".credential__save-hint").textContent).toBe(
      "Used for this Run only and not saved. Readable by Scout for this Run only.",
    );
    publicScreen.unmount();

    const ephemeralMixed = card({ ...mixed, request: "v-ephemeral", ephemeral_only: true });
    const ephemeralMixedDialog = openDialog(ephemeralMixed);
    expect(ephemeralMixedDialog.querySelector('input[name="vault_save"]')).toBeNull();
    expect(control(ephemeralMixedDialog, ".credential__warning").textContent).toBe(
      "Used for this Run only and not saved. Locked fields stay hidden from Chat; other fields are readable by Scout for this Run only.",
    );
    ephemeralMixed.unmount();

    const ephemeralLegacy = card({ ...legacy, request: "v-legacy-once", ephemeral_only: true });
    const ephemeralLegacyDialog = openDialog(ephemeralLegacy);
    expect(control(ephemeralLegacyDialog, ".credential__warning").textContent).toBe(
      "Used for this Run only. Nothing is saved or shown in Chat.",
    );
    ephemeralLegacy.unmount();

    const replacingPublic = structuredRequest({
      request: "v-replace",
      name: "ada",
      label: "Contact details",
      template: "contact",
      schema: publicSchema,
      defaults: {},
      replace: "e1",
    });
    const replacingScreen = card(replacingPublic, [entry({ entry: "e1", name: "ada" })]);
    const replacingDialog = openDialog(replacingScreen);
    expect(replacingDialog.querySelector('input[name="vault_save"]')).toBeNull();
    expect(control(replacingDialog, ".credential__warning").textContent).toBe(
      "Saved as readable details without encryption. Only Scout can read them, and you can edit or remove them in the Vault.",
    );
    replacingScreen.unmount();
  });

  it("renders, localizes, prefills, and submits a built-in template request when schema is null", async () => {
    const liveSsh: VaultRequest = {
      request: "v-ssh-live",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "prod-bastion",
      label: "Bastion SSH key",
      purpose: "Connect to the bastion host.",
      template: "ssh",
      schema: null,
      defaults: { host: "10.0.1.5", username: "ubuntu" },
      saved: false,
      declined: false,
    };
    const screen = card(liveSsh);
    const dialog = openDialog(screen);

    expect(control<HTMLInputElement>(dialog, '[name="credential-v-ssh-live-host"]').value).toBe(
      "10.0.1.5",
    );
    expect(control<HTMLInputElement>(dialog, '[name="credential-v-ssh-live-port"]').value).toBe(
      "22",
    );
    expect(control<HTMLInputElement>(dialog, '[name="credential-v-ssh-live-username"]').value).toBe(
      "ubuntu",
    );
    expect(dialog.textContent).toContain("Scout for 10.0.1.5");
    expect(dialog.textContent).toContain("Host");
    expect(dialog.textContent).toContain("Private key");

    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(dialog.textContent).toContain("主机"));
    expect(dialog.textContent).toContain("用户名");
    expect(dialog.textContent).toContain("私钥");

    flush(() => setLocale("en-US"));
    await waitFor(() => expect(dialog.textContent).toContain("Private key"));

    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v-ssh-live-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(dialog, "Save and provide")));

    expect(screen.onSave).toHaveBeenCalledWith(liveSsh, {
      secrets: { private_key: "-----BEGIN KEY-----" },
      values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
      ephemeral: false,
    });
  });

  it("orders a login as username, password, then website, and disables an empty submit", async () => {
    const request = structuredRequest({
      request: "v-login-order",
      name: "cloudflare-login",
      label: "Sign in to Cloudflare",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: { url: "https://dash.cloudflare.com/login", username: "" },
    });
    const screen = card(request);
    const dialog = openDialog(screen);
    const inputs = [
      ...dialog.querySelectorAll<HTMLInputElement>('input[name^="credential-v-login-order-"]'),
    ].map((input) => input.name);
    expect(inputs).toEqual([
      "credential-v-login-order-username",
      "credential-v-login-order-password",
      "credential-v-login-order-url",
    ]);
    expect(dialog.textContent).toContain("Username");
    expect(dialog.textContent).toContain("Password");
    expect(dialog.textContent).toContain("Site");
    const username = control<HTMLInputElement>(
      dialog,
      '[name="credential-v-login-order-username"]',
    );
    const password = control<HTMLInputElement>(
      dialog,
      '[name="credential-v-login-order-password"]',
    );
    const website = control<HTMLInputElement>(dialog, '[name="credential-v-login-order-url"]');
    expect(website.value).toBe("https://dash.cloudflare.com/login");
    await waitFor(() => expect(document.activeElement).toBe(username));
    const submit = button(dialog, "Save and provide");
    expect(submit.disabled).toBe(true);
    flush(() => fireEvent.input(username, { target: { value: "ada@example.com" } }));
    expect(submit.disabled).toBe(true);
    flush(() => fireEvent.input(password, { target: { value: "secret" } }));
    expect(submit.disabled).toBe(false);
    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(dialog.textContent).toContain("站点"));
  });

  it("prefills a replacing login from the replaced entry, focuses password, and hides its slug", async () => {
    const request = structuredRequest({
      request: "v-relogin",
      name: "cloudflare-login",
      label: "Sign in to Cloudflare again",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: {},
      replace: "e1",
    });
    const replaced = entry({
      entry: "e1",
      name: "cloudflare-login",
      label: "Sign in to Cloudflare",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      values: {
        url: "https://dash.cloudflare.com/login",
        username: "suraciii@outlook.com",
      },
    });
    const screen = card(request, [replaced]);
    const dialog = openDialog(screen);
    const username = control<HTMLInputElement>(dialog, '[name="credential-v-relogin-username"]');
    const password = control<HTMLInputElement>(dialog, '[name="credential-v-relogin-password"]');
    const website = control<HTMLInputElement>(dialog, '[name="credential-v-relogin-url"]');
    expect(username.value).toBe("suraciii@outlook.com");
    expect(website.value).toBe("https://dash.cloudflare.com/login");
    expect(password.value).toBe("");
    expect(dialog.textContent).toContain("Scout wants to sign in to dash.cloudflare.com");
    await waitFor(() => expect(document.activeElement).toBe(password));
    const hint = control<HTMLElement>(dialog, '[class~="credential__replace"]').textContent;
    expect(hint).toBe(
      "This updates the existing credential “Sign in to Cloudflare”. Its current Bots keep access, and Scout is added.",
    );
    expect(hint).not.toContain("cloudflare-login");
    expect(dialog.querySelector('input[name="vault_save"]')).toBeNull();
    const submit = button(dialog, "Update and continue");
    expect(submit.disabled).toBe(true);
    flush(() => fireEvent.input(password, { target: { value: "fresh-password" } }));
    expect(submit.disabled).toBe(false);
  });

  it("sends null for an optional public field the User clears while replacing", () => {
    const request = structuredRequest({
      request: "v-replace-db",
      name: "prod-db",
      label: "Production database",
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      defaults: {},
      replace: "e1",
    });
    const replaced = entry({
      entry: "e1",
      name: "prod-db",
      label: "Production database",
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      bots: { chosen: ["b2"] },
      values: { host: "db.old", username: "old-user", database: "old-db" },
    });
    const screen = card(request, [replaced]);
    const dialog = openDialog(screen);
    const database = control<HTMLInputElement>(dialog, '[name="credential-v-replace-db-database"]');
    expect(database.value).toBe("old-db");
    flush(() => fireEvent.input(database, { target: { value: "" } }));
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v-replace-db-password"]'), {
        target: { value: "new-pass" },
      }),
    );
    flush(() => fireEvent.click(button(dialog, "Update and continue")));
    expect(screen.onSave).toHaveBeenCalledWith(request, {
      secrets: { password: "new-pass" },
      values: { host: "db.old", username: "old-user", database: null },
      ephemeral: false,
    });
  });

  it("omits derived brand and last4 when replacing a payment card and clears optional fields", () => {
    const request = structuredRequest({
      request: "v-replace-card",
      name: "travel-card",
      label: "Travel card",
      template: "card",
      schema: VAULT_CARD_SCHEMA,
      defaults: { billing_postal: "SW1A 1AA" },
      replace: "e-card",
    });
    const replaced = entry({
      entry: "e-card",
      name: "travel-card",
      label: "Travel card",
      template: "card",
      schema: VAULT_CARD_SCHEMA,
      bots: { chosen: ["b2"] },
      values: {
        brand: "Visa",
        last4: "4242",
        exp_month: 8,
        exp_year: 2028,
        cardholder_name: "Ada Lovelace",
        billing_city: "London",
      },
    });
    const screen = card(request, [replaced]);
    const dialog = openDialog(screen);

    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v-replace-card-card_number"]'), {
        target: { value: "5555 5555 5555 4444" },
      }),
    );
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v-replace-card-expiry"]'), {
        target: { value: "11 / 30" },
      }),
    );
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v-replace-card-cvv"]'), {
        target: { value: "456" },
      }),
    );
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v-replace-card-cardholder_name"]'), {
        target: { value: "" },
      }),
    );
    flush(() =>
      fireEvent.input(control(dialog, '[name="credential-v-replace-card-billing_postal"]'), {
        target: { value: "" },
      }),
    );
    flush(() => fireEvent.click(button(dialog, "Update and continue")));

    expect(screen.onSave).toHaveBeenCalledWith(request, {
      secrets: { card_number: "5555555555554444", cvv: "456" },
      values: {
        exp_month: 11,
        exp_year: 2030,
        cardholder_name: null,
        billing_city: "London",
        billing_postal: null,
      },
      ephemeral: false,
    });
  });

  it("emits null when clearing an optional public field populated from request defaults on new and replace submits", () => {
    const newRequest = structuredRequest({
      request: "v-new-default-clear",
      name: "prod-db",
      label: "Production database",
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      defaults: { host: "db.example", database: "default_db" },
    });
    const newScreen = card(newRequest);
    const newDialog = openDialog(newScreen);
    const newDatabase = control<HTMLInputElement>(
      newDialog,
      '[name="credential-v-new-default-clear-database"]',
    );
    expect(newDatabase.value).toBe("default_db");
    flush(() => fireEvent.input(newDatabase, { target: { value: "" } }));
    flush(() =>
      fireEvent.input(control(newDialog, '[name="credential-v-new-default-clear-password"]'), {
        target: { value: "s3cret" },
      }),
    );
    flush(() => fireEvent.click(button(newDialog, "Save and provide")));
    expect(newScreen.onSave).toHaveBeenCalledWith(newRequest, {
      secrets: { password: "s3cret" },
      values: { host: "db.example", database: null },
      ephemeral: false,
    });
    newScreen.unmount();

    // On replace, a blank request default must not mask a stored value on the
    // replaced entry, and clearing a non-blank request default also sends null.
    const replaceRequest = structuredRequest({
      request: "v-replace-default-clear",
      name: "prod-db",
      label: "Production database",
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      defaults: { database: "", username: "default-user" },
      replace: "e-db",
    });
    const replaced = entry({
      entry: "e-db",
      name: "prod-db",
      label: "Production database",
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      bots: { chosen: ["b2"] },
      values: { host: "db.old", database: "old_db" },
    });
    const replaceScreen = card(replaceRequest, [replaced]);
    const replaceDialog = openDialog(replaceScreen);
    expect(
      control<HTMLInputElement>(
        replaceDialog,
        '[name="credential-v-replace-default-clear-database"]',
      ).value,
    ).toBe("");
    const replaceUsername = control<HTMLInputElement>(
      replaceDialog,
      '[name="credential-v-replace-default-clear-username"]',
    );
    expect(replaceUsername.value).toBe("default-user");
    flush(() => fireEvent.input(replaceUsername, { target: { value: "" } }));
    flush(() =>
      fireEvent.input(
        control(replaceDialog, '[name="credential-v-replace-default-clear-password"]'),
        { target: { value: "new-pass" } },
      ),
    );
    flush(() => fireEvent.click(button(replaceDialog, "Update and continue")));
    expect(replaceScreen.onSave).toHaveBeenCalledWith(replaceRequest, {
      secrets: { password: "new-pass" },
      values: { host: "db.old", username: null, database: null },
      ephemeral: false,
    });
  });

  it("validates a filled card on submit, marks the field, and focuses the first invalid control", () => {
    const request = structuredRequest({
      request: "v-card",
      name: "travel-card",
      label: "Travel card",
      template: "card",
      schema: VAULT_CARD_SCHEMA,
      defaults: {},
    });
    const screen = card(request);
    const dialog = openDialog(screen);
    const cardNumber = control<HTMLInputElement>(dialog, '[name="credential-v-card-card_number"]');
    const expiry = control<HTMLInputElement>(dialog, '[name="credential-v-card-expiry"]');
    flush(() => fireEvent.input(cardNumber, { target: { value: "4242 4242 4242 4243" } }));
    flush(() => fireEvent.input(expiry, { target: { value: "12 / 30" } }));
    const submit = button(dialog, "Save and provide");
    expect(submit.disabled).toBe(false);
    flush(() => fireEvent.click(submit));
    expect(screen.onSave).not.toHaveBeenCalled();
    expect(dialog.textContent).toContain("Check the card number and try again.");
    expect(document.activeElement).toBe(cardNumber);
  });

  it("keeps the dialog and draft on submit failure, clears the error on input, and closes on settlement", async () => {
    const request = structuredRequest({
      request: "v-fail",
      name: "cloudflare-login",
      label: "Sign in to Cloudflare",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: { url: "https://dash.cloudflare.com/login", username: "" },
    });
    const [current, setCurrent] = createSignal<VaultRequest>(request);
    const onSave = vi
      .fn()
      .mockResolvedValueOnce("The client cannot reach this Space. Is it still running?")
      .mockResolvedValueOnce(null);
    const screen = render(() => (
      <CredentialCard
        request={current()}
        botName="Scout"
        pending={false}
        onSave={onSave}
        onGrant={vi.fn()}
        onDecline={vi.fn()}
      />
    ));
    const dialog = openDialog(screen);
    const username = control<HTMLInputElement>(dialog, '[name="credential-v-fail-username"]');
    const password = control<HTMLInputElement>(dialog, '[name="credential-v-fail-password"]');
    flush(() => fireEvent.input(username, { target: { value: "ada@example.com" } }));
    flush(() => fireEvent.input(password, { target: { value: "draft-password" } }));
    flush(() => fireEvent.click(button(dialog, "Save and provide")));
    await waitFor(() =>
      expect(dialog.querySelector('[class~="credential__submit-error"]')).toBeTruthy(),
    );
    expect(dialog.isConnected).toBe(true);
    expect(password.value).toBe("draft-password");
    expect(username.value).toBe("ada@example.com");
    expect(control<HTMLElement>(dialog, '[class~="credential__submit-error"]').textContent).toBe(
      "The client cannot reach this Space. Is it still running?",
    );
    expect(
      control<HTMLElement>(dialog, '[class~="credential__submit-error"]').getAttribute("role"),
    ).toBe("alert");
    flush(() => fireEvent.input(password, { target: { value: "draft-password-2" } }));
    await waitFor(() =>
      expect(dialog.querySelector('[class~="credential__submit-error"]')).toBeNull(),
    );
    flush(() => fireEvent.click(button(dialog, "Save and provide")));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(2));
    expect(password.value).toBe("draft-password-2");
    flush(() => setCurrent({ ...request, saved: true }));
    await waitFor(() =>
      expect(screen.baseElement.querySelector('[class~="credential-dialog"]')).toBeNull(),
    );
    expect(screen.container.textContent).toContain("Provided");
  });

  it("keeps the dialog on a failed decline and closes after a successful one", async () => {
    const onDecline = vi
      .fn()
      .mockResolvedValueOnce("The request could not be declined.")
      .mockResolvedValueOnce(null);
    const screen = render(() => (
      <CredentialCard
        request={legacy}
        botName="Scout"
        pending={false}
        onSave={vi.fn()}
        onGrant={vi.fn()}
        onDecline={onDecline}
      />
    ));
    const dialog = openDialog(screen);
    flush(() => fireEvent.click(button(dialog, "Decline")));
    await waitFor(() =>
      expect(dialog.querySelector('[class~="credential__submit-error"]')).toBeTruthy(),
    );
    expect(dialog.isConnected).toBe(true);
    expect(control<HTMLElement>(dialog, '[class~="credential__submit-error"]').textContent).toBe(
      "The request could not be declined.",
    );
    flush(() => fireEvent.click(button(dialog, "Decline")));
    await waitFor(() =>
      expect(screen.baseElement.querySelector('[class~="credential-dialog"]')).toBeNull(),
    );
    expect(onDecline).toHaveBeenCalledTimes(2);
  });

  it("drops an inline decline error when the request switches mid-flight", async () => {
    let release!: (value: string | null) => void;
    const onDecline = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          release = resolve;
        }),
    );
    const [request, setRequest] = createSignal<VaultRequest>(legacy);
    const view = render(() => (
      <CredentialCard
        request={request()}
        botName="Scout"
        pending={false}
        showInlineDecline
        onSave={vi.fn()}
        onGrant={vi.fn()}
        onDecline={onDecline}
      />
    ));
    flush(() => fireEvent.click(button(view.container, "Decline")));
    await waitFor(() => expect(onDecline).toHaveBeenCalledTimes(1));
    flush(() => setRequest({ ...legacy, request: "v2", label: "Other key" }));
    await waitFor(() => expect(view.container.textContent).toContain("Other key"));
    release("The request could not be declined.");
    await new Promise((resolve) => setTimeout(resolve, 0));
    flush();
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    expect(view.container.textContent).not.toContain("The request could not be declined.");
  });

  it("shows the six honest completion states from the request alone", () => {
    const base = structuredRequest({ request: "v-state", defaults: {} });
    const statusOf = (request: VaultRequest, entries: VaultEntry[] = []) => {
      const screen = card(request, entries);
      const status = control<HTMLElement>(screen.container, '[role="status"]').textContent;
      screen.unmount();
      return status;
    };
    expect(statusOf({ ...base, expired: true })).toBe("Expired");
    expect(statusOf({ ...base, declined: true })).toBe("Declined");
    expect(statusOf({ ...base, granted_entry: "e1", replace: "e1" })).toBe("Updated");
    expect(statusOf({ ...base, granted_entry: "e1" })).toBe("Granted");
    expect(statusOf({ ...base, granted_entry: "e2", replace: "e1" })).toBe("Granted");
    expect(statusOf({ ...base, saved: true, ephemeral_only: true })).toBe("Submitted");
    expect(statusOf({ ...base, saved: true })).toBe("Provided");
    // The saved state never guesses whether the User saved or used it once,
    // even when a matching entry happens to exist in the Vault.
    expect(
      statusOf({ ...base, saved: true }, [
        entry({ entry: "e1", name: base.name, template: "ssh" }),
      ]),
    ).toBe("Provided");
  });

  it("uses for on non-login templates and omits only a strictly duplicate purpose", () => {
    const login = structuredRequest({
      request: "v-purpose-login",
      name: "cloud-login",
      label: "Sign in to Cloudflare",
      purpose: "  Sign in to Cloudflare  ",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: { url: "https://dash.cloudflare.com/login" },
    });
    const loginScreen = card(login);
    const loginDialog = openDialog(loginScreen);
    expect(control<HTMLElement>(loginDialog, '[class~="credential__requester"]').textContent).toBe(
      "Scout wants to sign in to dash.cloudflare.com",
    );
    expect(loginDialog.querySelector('[class~="credential__purpose"]')).toBeNull();
    loginScreen.unmount();

    const database = structuredRequest({
      request: "v-purpose-db",
      name: "prod-db",
      label: "Production database",
      purpose: "Production database.",
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      defaults: { host: "db.example" },
    });
    const dbScreen = card(database);
    const dbDialog = openDialog(dbScreen);
    expect(control<HTMLElement>(dbDialog, '[class~="credential__requester"]').textContent).toBe(
      "Scout for db.example",
    );
    expect(control<HTMLElement>(dbDialog, '[class~="credential__purpose"]').textContent).toBe(
      "Production database.",
    );
  });

  it("hides reuse modes for an unrelated site and opens on reuse for a same-domain match", () => {
    const request = structuredRequest({
      request: "v-login-reuse",
      name: "cloudflare-login",
      label: "Sign in to Cloudflare",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: { url: "https://dash.cloudflare.com/login" },
    });
    const taobao = entry({
      entry: "e-taobao",
      name: "taobao-login",
      label: "Taobao",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      values: { url: "https://www.taobao.com", username: "ada" },
    });
    const first = card(request, [taobao]);
    const firstDialog = openDialog(first);
    expect(
      [...firstDialog.querySelectorAll("button")].some(
        (candidate) => candidate.textContent?.trim() === "Use an existing entry",
      ),
    ).toBe(false);
    first.unmount();

    const sameDomain = entry({
      entry: "e-domain",
      name: "cloudflare-other",
      label: "Cloudflare",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      values: { url: "https://accounts.cloudflare.com/login", username: "ada@example.com" },
    });
    const second = card(request, [taobao, sameDomain]);
    const secondDialog = openDialog(second);
    expect(button(secondDialog, "Use an existing entry").getAttribute("aria-pressed")).toBe("true");
    expect(
      control<HTMLInputElement>(secondDialog, 'input[name="vault_entry"][value="e-domain"]')
        .checked,
    ).toBe(true);
  });

  it("AE5 scrubs the detached field subtree when switching fill mode before close or loss", () => {
    const legacySaved = entry({
      entry: "e1",
      name: "other-site-key",
      label: "Other site key",
      template: null,
      schema: null,
      kind: "secret",
      values: {},
    });
    const legacyScreen = card(legacy, [legacySaved]);
    const legacyDialog = openDialog(legacyScreen);
    const legacyField = control<HTMLInputElement>(legacyDialog, 'input[name="vault_value"]');
    flush(() => fireEvent.input(legacyField, { target: { value: "123456789" } }));
    expect(legacyField.value).toBe("123456789");
    flush(() => fireEvent.click(button(legacyDialog, t("chat.credential.tab.existing"))));
    expect(legacyField.isConnected).toBe(false);
    expect(legacyField.value).toBe("");
    expect(legacyField.getAttribute("value")).toBeNull();
    expect(legacyDialog.textContent).not.toContain("123456789");
    flush(() => fireEvent.click(button(legacyDialog, t("chat.credential.decline"))));
    expect(legacyField.value).toBe("");
    cleanup();

    const loginRequest = structuredRequest({
      request: "v1",
      name: "login-request",
      label: "Site login",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      defaults: {},
    });
    const loginSaved = entry({
      entry: "e2",
      name: "saved-login",
      label: "Saved login",
      template: "login",
      schema: VAULT_LOGIN_SCHEMA,
      kind: "secret",
      values: { username: "ada" },
    });
    const loginScreen = card(loginRequest, [loginSaved]);
    const loginDialog = openDialog(loginScreen);
    const password = control<HTMLInputElement>(loginDialog, 'input[type="password"]');
    const url = control<HTMLInputElement>(loginDialog, 'input[name="credential-v1-url"]');
    flush(() => fireEvent.input(password, { target: { value: "S3cret-pass" } }));
    flush(() => fireEvent.input(url, { target: { value: "https://secret.example" } }));
    expect(password.value).toBe("S3cret-pass");
    expect(url.value).toBe("https://secret.example");
    flush(() => fireEvent.click(button(loginDialog, t("chat.credential.tab.existing"))));
    expect(password.isConnected).toBe(false);
    expect(url.isConnected).toBe(false);
    expect(password.value).toBe("");
    expect(url.value).toBe("");
    expect(loginDialog.textContent).not.toContain("S3cret-pass");
    expect(loginDialog.textContent).not.toContain("secret.example");
    flush(() => fireEvent.click(button(loginDialog, t("chat.credential.grant.once.action"))));
    expect(loginScreen.onGrant).toHaveBeenCalledWith(loginRequest, "e2", false);
    expect(password.value).toBe("");
    expect(url.value).toBe("");
  });
});
