import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { VaultEntry, VaultRequest } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { structuredRequest, VAULT_DATABASE_SCHEMA, VAULT_SSH_SCHEMA } from "@/test/fakeSpace/vault";
import CredentialCard from "./CredentialCard";

afterEach(() => {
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

function card(request: VaultRequest, entries: VaultEntry[] = []) {
  const onSave = vi.fn();
  const onGrant = vi.fn();
  const onDecline = vi.fn();
  const view = render(() => (
    <CredentialCard
      request={request}
      botName="Scout"
      entries={entries}
      pending={false}
      onSave={onSave}
      onGrant={onGrant}
      onDecline={onDecline}
    />
  ));
  return { ...view, onSave, onGrant, onDecline };
}

function control<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the card`);
  return found;
}

function button(container: HTMLElement, text: string): HTMLButtonElement {
  const found = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(
    (candidate) => candidate.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button`);
  return found;
}

describe("CredentialCard", () => {
  it("saves a legacy value and lets the User keep it out of the Vault", () => {
    const screen = card(legacy);
    // With no saved entry there is only the filling path.
    expect(screen.container.querySelector(".credential__modes")).toBeNull();
    const field = control<HTMLInputElement>(screen.container, 'input[name="vault_value"]');
    flush(() => fireEvent.input(field, { target: { value: "s3cret" } }));
    flush(() => fireEvent.click(button(screen.container, "Save and continue")));

    expect(screen.onSave).toHaveBeenCalledWith(legacy, {
      value: "s3cret",
      ephemeral: false,
    });
    // The field is cleared as the value leaves the page.
    expect(field.value).toBe("");

    // Turning the save switch off makes the entry belong to this Run alone.
    flush(() => fireEvent.input(field, { target: { value: "one-run" } }));
    flush(() => fireEvent.click(control(screen.container, 'input[name="vault_save"]')));
    flush(() => fireEvent.click(button(screen.container, "Save and continue")));
    expect(screen.onSave).toHaveBeenLastCalledWith(legacy, {
      value: "one-run",
      ephemeral: true,
    });
  });

  it("grants a saved entry without asking for its value", () => {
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

    // The Card offers both ways in.
    expect(button(screen.container, "New credential")).toBeTruthy();
    flush(() => fireEvent.click(button(screen.container, "Use an existing entry")));
    // The same name sorts first, and is chosen before the User acts.
    const first = control<HTMLInputElement>(
      screen.container,
      'input[name="vault_entry"][value="e1"]',
    );
    expect(first.checked).toBe(true);
    expect(
      control<HTMLInputElement>(screen.container, 'input[name="vault_entry"][value="e2"]').checked,
    ).toBe(false);

    flush(() => fireEvent.click(button(screen.container, "Grant and continue")));
    expect(screen.onGrant).toHaveBeenCalledWith(request, "e1", false);
    expect(screen.onSave).not.toHaveBeenCalled();
  });

  it("persistently grants a chosen entry when the User asks", () => {
    const request = structuredRequest();
    const screen = card(request, [entry()]);
    flush(() => fireEvent.click(button(screen.container, "Use an existing entry")));
    const persistent = Array.from(
      screen.container.querySelectorAll<HTMLInputElement>('input[name="vault_grant"]'),
    ).find((input) => input.closest("label")?.textContent?.includes("Also allow Scout"));
    if (!persistent) throw new Error("no persistent grant choice");
    flush(() => fireEvent.click(persistent));

    flush(() => fireEvent.click(button(screen.container, "Grant and continue")));
    expect(screen.onGrant).toHaveBeenCalledWith(request, "e1", true);
  });

  it("fills a structured entry and sends its values and secrets apart", () => {
    const request = structuredRequest();
    const screen = card(request);

    // The defaults prefill only the readable fields.
    expect(control<HTMLInputElement>(screen.container, '[name="credential-v1-host"]').value).toBe(
      "10.0.1.5",
    );
    expect(
      control<HTMLInputElement>(screen.container, '[name="credential-v1-username"]').value,
    ).toBe("ubuntu");
    flush(() =>
      fireEvent.input(control(screen.container, '[name="credential-v1-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(screen.container, "Save and continue")));

    expect(screen.onSave).toHaveBeenCalledWith(request, {
      secrets: { private_key: "-----BEGIN KEY-----" },
      values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
      ephemeral: false,
    });
  });

  it("prefills a field's own schema default when the request names none", () => {
    // A request may name no defaults at all while its schema still declares
    // one, as SSH's port does.
    const request = structuredRequest({ defaults: {} });
    const screen = card(request);

    expect(control<HTMLInputElement>(screen.container, '[name="credential-v1-port"]').value).toBe(
      "22",
    );
    expect(control<HTMLInputElement>(screen.container, '[name="credential-v1-host"]').value).toBe(
      "",
    );
  });

  it("omits an optional enum the User cleared instead of sending an empty value", () => {
    const request = structuredRequest({
      template: "database",
      schema: VAULT_DATABASE_SCHEMA,
      defaults: {},
    });
    const screen = card(request);
    const engine = control<HTMLSelectElement>(screen.container, '[name="credential-v1-engine"]');

    // The User picks a choice and then clears it again, which leaves the
    // select's placeholder value behind.
    flush(() => fireEvent.change(engine, { target: { value: "postgres" } }));
    flush(() => fireEvent.change(engine, { target: { value: "" } }));
    flush(() =>
      fireEvent.input(control(screen.container, '[name="credential-v1-host"]'), {
        target: { value: "db.example" },
      }),
    );
    flush(() =>
      fireEvent.input(control(screen.container, '[name="credential-v1-password"]'), {
        target: { value: "s3cret" },
      }),
    );
    flush(() => fireEvent.click(button(screen.container, "Save and continue")));

    // The cleared field is absent, so the Space never sees a value of "".
    expect(screen.onSave).toHaveBeenCalledWith(request, {
      secrets: { password: "s3cret" },
      values: { host: "db.example" },
      ephemeral: false,
    });
  });

  it("shows the required errors instead of sending an incomplete entry", () => {
    const request = structuredRequest({ defaults: {} });
    const screen = card(request);
    flush(() => fireEvent.click(button(screen.container, "Save and continue")));

    expect(screen.onSave).not.toHaveBeenCalled();
    expect(screen.container.textContent).toContain("This field is required.");
    expect(screen.container.textContent).toContain("Fill in at least one secret field.");
  });

  it("declines the request with the quiet action", () => {
    const screen = card(legacy);
    flush(() => fireEvent.click(button(screen.container, "Not now")));
    expect(screen.onDecline).toHaveBeenCalledWith(legacy);
  });

  it("updates a named existing entry and keeps its Bots", () => {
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

    // The Card names the entry it updates and the audience it keeps.
    expect(screen.container.textContent).toContain("Bastion key");
    expect(screen.container.textContent).toContain("prod-bastion");
    expect(screen.container.textContent).toContain("Scout is added");
    // A replacement cannot be a one-off, so the filling path hides the
    // save-scope switch; the reuse path stays open beside it.
    expect(screen.container.querySelector('input[name="vault_save"]')).toBeNull();
    expect(button(screen.container, "New credential")).toBeTruthy();
    expect(button(screen.container, "Use an existing entry")).toBeTruthy();
    expect(button(screen.container, "Update and continue")).toBeTruthy();

    flush(() =>
      fireEvent.input(control(screen.container, '[name="credential-v2-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(screen.container, "Update and continue")));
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

    // The same-name entry the request would replace is a reuse candidate too:
    // a User may answer it with one grant instead of filling a new value.
    flush(() => fireEvent.click(button(screen.container, "Use an existing entry")));
    expect(screen.container.querySelector(".credential__replace")).toBeNull();
    expect(screen.container.querySelector('input[name="vault_save"]')).toBeNull();
    flush(() => fireEvent.click(button(screen.container, "Grant and continue")));
    expect(screen.onGrant).toHaveBeenCalledWith(request, "e1", false);
    expect(screen.onSave).not.toHaveBeenCalled();
  });

  it("offers no reuse for an entry whose value cannot be read", () => {
    const screen = card(legacy, [entry({ readable: false })]);
    expect(screen.container.querySelector(".credential__modes")).toBeNull();
    expect(screen.container.textContent).toContain("Sign in to the site.");
  });

  it("names the template and the Bot that asks", async () => {
    const screen = card(structuredRequest());
    expect(screen.container.textContent).toContain("Template: SSH key");
    expect(screen.container.textContent).toContain("Scout needs a credential");
    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(screen.container.textContent).toContain("模板：SSH 密钥"));
    expect(screen.container.textContent).toContain("保存并继续");
    expect(screen.container.textContent).toContain("暂不提供");
  });
});
