import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { VaultEntry, VaultRequest, VaultSchema } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  structuredRequest,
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
    // The field is cleared as the value leaves the page.
    expect(field.value).toBe("");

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
      "Scout wants to sign in to cloud.example.com",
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
      entry({ entry: "e2", name: "web-server", label: "Web server" }),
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

  it("shows the required errors instead of sending an incomplete entry", () => {
    const request = structuredRequest({ defaults: {} });
    const screen = card(request);
    const dialog = openDialog(screen);
    flush(() => fireEvent.click(button(dialog, "Save and provide")));

    expect(screen.onSave).not.toHaveBeenCalled();
    expect(dialog.textContent).toContain("This field is required.");
    expect(dialog.textContent).toContain("Fill in at least one secret field.");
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
      entry({ entry: "e1", label: "Bastion key", name: "prod-bastion" }),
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
      entry({ entry: "e1", label: "Bastion key", name: "prod-bastion" }),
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
    expect(dialog.textContent).toContain("Scout wants to sign in to 10.0.1.5");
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
});
