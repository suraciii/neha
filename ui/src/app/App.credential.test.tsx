// What a Bot asks the User for in a Chat: a compact secure-form Card in the
// conversation stream that opens a focused dialog where secrets are entered,
// sealed to the Space, and cleared immediately.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { VaultRequest } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { VAULT_SSH_SCHEMA } from "@/test/fakeSpace/vault";
import {
  button,
  drain,
  element,
  openChat,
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

// The credential request the fake Space holds for the Chat on screen.
function waitingFor(request = "v1", label = "Site API key", overrides: Partial<VaultRequest> = {}) {
  space.messages.push({
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "read the site",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: "r1",
    file: null,
  });
  space.statuses.h1 = "waiting";
  space.activeRuns.h1 = "r1";
  space.runs.r1 = { status: "waiting" };
  space.vaultRequests.push({
    request,
    run: "r1",
    chat: "h1",
    bot: "b1",
    kind: "secret",
    name: "site-api-key",
    label,
    purpose: "Sign in to the site.",
    replace: null,
    saved: false,
    declined: false,
    ...overrides,
  });
}

// What the credential card says.
function card(view: View): string {
  return element(view, ".credential").textContent ?? "";
}

// Opens the secure form modal from the compact card.
function openForm(view: View): HTMLElement {
  flush(() => fireEvent.click(button(view, "Open")));
  return element<HTMLElement>(view, ".credential-dialog");
}

// The field the modal hides the legacy value in.
function field(view: View): HTMLInputElement {
  return element<HTMLInputElement>(view, '.credential-dialog input[name="vault_value"]');
}

describe("App with credential requests", () => {
  it("waits for the expired event when a Vault submit response races expiry", async () => {
    waitingFor();
    space.expiredCommands.push("vault_submit");
    const view = await openChat();
    openForm(view);
    fireEvent.input(field(view), { target: { value: "secret" } });
    flush();
    fireEvent.click(button(view, "Save and provide"));
    await waitFor(() => expect(space.vaultSubmits).toHaveLength(1));
    await drain();
    expect(card(view)).not.toContain("Provided");
    expect(view.container.querySelector(".chat__stop")).not.toBeNull();
    record("neha.credential.expired", { request: "v1", run: "r1" });
    await waitFor(() => expect(card(view)).toContain("Expired"));
  });

  it("keeps an expiry that arrives before a delayed pending credential list", async () => {
    waitingFor();
    space.holdVaultList();
    const view = renderApp();
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await waitFor(() => expect(space.asked).toContain("vault_list"));
    record("neha.credential.expired", { request: "v1", run: "r1" });
    space.releaseVaultList();
    await waitFor(() => expect(card(view)).toContain("Expired"));
    expect(view.container.querySelector(".credential button")).toBeNull();
  });

  it("keeps a finished Run settled when the answer arrives late", async () => {
    waitingFor();
    const view = await openChat();
    space.holdVault();
    openForm(view);
    fireEvent.input(field(view), { target: { value: "late-secret" } });
    flush();
    fireEvent.click(button(view, "Save and provide"));
    await waitFor(() => expect(space.vaultSubmits).toHaveLength(1));

    space.statuses.h1 = "idle";
    space.activeRuns.h1 = null;
    space.runs.r1 = { status: "succeeded" };
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() => expect(view.container.querySelector(".chat__state")).toBeNull());
    expect(view.container.querySelector(".activity")).toBeNull();
    expect(view.container.querySelector(".roster__state")?.textContent ?? "").not.toContain(
      "Working",
    );

    space.releaseVault();
    await waitFor(() => expect(card(view)).toContain("Provided"));
    await drain();
    expect(view.container.querySelector(".chat__state")).toBeNull();
    expect(view.container.querySelector(".activity")).toBeNull();
    expect(view.container.querySelector(".roster__state")?.textContent ?? "").not.toContain(
      "Working",
    );
  });

  it("shows the compact request card when the Chat opens and details inside the modal", async () => {
    waitingFor();
    const view = await openChat();

    expect(card(view)).toContain("Site API key");
    expect(card(view)).toContain("Vault · Opens a secure form");
    expect(view.baseElement.querySelector(".credential-dialog")).toBeNull();

    const dialog = openForm(view);
    expect(dialog.textContent).toContain("Site API key");
    expect(dialog.textContent).toContain("Sign in to the site.");
    expect(dialog.textContent).toContain("site-api-key");
    expect(dialog.textContent).toContain("Vault");
    // The field hides the value and asks the browser to remember nothing.
    const input = field(view);
    expect(input.type).toBe("password");
    expect(input.autocomplete).toBe("off");
    expect(input.value).toBe("");

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Credential needed" })).toBeTruthy(),
    );
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message queues another request for Scout.",
    );
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("sends the typed value once, closes the modal, and shows the verdict", async () => {
    waitingFor();
    const view = await openChat();
    openForm(view);

    fireEvent.input(field(view), { target: { value: "s3cret-value" } });
    flush();
    expect(space.vaultSubmits).toHaveLength(0);
    space.holdVault();
    fireEvent.click(button(view, "Save and provide"));
    await waitFor(() => expect(space.vaultSubmits).toHaveLength(1));
    expect(space.vaultSubmits[0]).toEqual({
      request: "v1",
      value: "s3cret-value",
    });
    expect(field(view).value).toBe("s3cret-value");
    await waitFor(() => expect(button(view, "Decline").disabled).toBe(true));
    space.releaseVault();
    await waitFor(() => expect(card(view)).toContain("Provided"));
    expect(view.baseElement.querySelector(".credential-dialog")).toBeNull();
    expect(view.baseElement.innerHTML).not.toContain("s3cret-value");
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent).not.toContain(
        "Waiting on you:",
      ),
    );
    expect(view.queryByRole("button", { name: "Credential needed" })).toBeNull();
  });

  it("declines with Decline and the Run keeps going", async () => {
    waitingFor();
    const view = await openChat();
    space.statuses.h1 = "working";
    space.runs.r1 = { status: "running" };

    openForm(view);
    fireEvent.click(button(view, "Decline"));
    await waitFor(() => expect(space.vaultDeclines).toEqual(["v1"]));
    await waitFor(() => expect(card(view)).toContain("Declined"));
    expect(view.baseElement.querySelector(".credential-dialog")).toBeNull();
    expect(space.vaultSubmits).toHaveLength(0);
    expect(view.container.querySelector(".chat__state--failed")).toBeNull();
    await waitFor(() => expect(view.container.querySelector(".roster__state--waiting")).toBeNull());
    expect(view.queryByRole("button", { name: "Credential needed" })).toBeNull();
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    record("neha.run.step", { run: "r1", step: 1, tool_calls: [] });
    await waitFor(() =>
      expect(view.container.querySelector(".activity__title")?.textContent).toBe("Thinking…"),
    );
  });

  it("takes a request the record reports live", async () => {
    const view = await openChat();
    expect(view.container.querySelector(".credential")).toBeNull();

    record("neha.vault.requested", {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "c1",
      kind: "secret",
      name: "site-api-key",
      label: "Site API key",
      purpose: "Sign in to the site.",
      replace: null,
    });

    await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(1));
    expect(card(view)).toContain("Site API key");
    await waitFor(() =>
      expect(element(view, ".composer__pending").textContent).toBe(
        "Sending a Message queues another request for Scout.",
      ),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent).toBe(
        "Waiting for a credential",
      ),
    );
  });

  it("keeps a saved Card when the User leaves the Chat and opens it again", async () => {
    waitingFor();
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    openForm(view);
    fireEvent.input(field(view), { target: { value: "s3cret-value" } });
    flush();
    fireEvent.click(button(view, "Save and provide"));
    await waitFor(() => expect(card(view)).toContain("Provided"));
    expect(space.vaultRequests[0]?.saved).toBe(true);

    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    expect(view.container.querySelector(".credential")).toBeNull();
    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(1) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));

    await waitFor(() => expect(view.container.querySelector('[data-request="v1"]')).toBeTruthy());
    expect(card(view)).toContain("Provided");
    expect(view.container.querySelector(".credential button")).toBeNull();
    expect(view.baseElement.innerHTML).not.toContain("s3cret-value");
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent ?? "").not.toContain(
        "Site API key",
      ),
    );
  });

  it("keeps a declined Card when the User leaves the Chat and opens it again", async () => {
    waitingFor();
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    openForm(view);
    fireEvent.click(button(view, "Decline"));
    await waitFor(() => expect(card(view)).toContain("Declined"));
    expect(space.vaultRequests[0]?.declined).toBe(true);

    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(1) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));

    await waitFor(() => expect(view.container.querySelector('[data-request="v1"]')).toBeTruthy());
    expect(card(view)).toContain("Declined");
    expect(view.container.querySelector(".credential button")).toBeNull();
  });

  it("opens a credential notification at the Card it names", async () => {
    waitingFor();
    space.vaultRequests.push({
      request: "v2",
      run: "r2",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "other-api-key",
      label: "Other API key",
      purpose: "Use the other site.",
      replace: null,
      saved: true,
      declined: false,
    });
    history.replaceState(null, "", "/?chat=h1&credential=v2");
    const scrolled: string[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this.getAttribute("data-request") ?? this.getAttribute("data-approval") ?? "");
    };
    try {
      const view = await openChat();
      await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(2));
      const waiting = element<HTMLElement>(view, '[data-request="v1"]');
      const named = element<HTMLElement>(view, '[data-request="v2"]');
      await waitFor(() => expect(scrolled).toContain("v2"));
      expect(scrolled).not.toContain("v1");
      await waitFor(() => expect(document.activeElement).toBe(named));
      expect(document.activeElement).not.toBe(waiting);
      expect(named.getAttribute("tabindex")).toBe("-1");
      expect(location.search).toBe("");
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
      history.replaceState(null, "", "/");
    }
  });

  it("opens a Chat whose credential notification names an unknown Card", async () => {
    waitingFor();
    history.replaceState(null, "", "/?chat=h1&credential=answered-long-ago");
    try {
      const view = await openChat();
      expect(element(view, ".chat__name-text").textContent).toBe("Scout");
      await waitFor(() => expect(view.container.querySelector('[data-request="v1"]')).toBeTruthy());
      expect(document.activeElement).not.toBe(view.container.querySelector('[data-request="v1"]'));
      expect(location.search).toBe("");
    } finally {
      history.replaceState(null, "", "/");
    }
  });

  it("keeps a notification's Card focused when the Chat reads its Cards again", async () => {
    waitingFor();
    space.vaultRequests.push({
      request: "v2",
      run: "r2",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "other-api-key",
      label: "Other API key",
      purpose: "Use the other site.",
      replace: null,
      saved: true,
      declined: false,
    });
    history.replaceState(null, "", "/?chat=h1&credential=v1");
    space.holdVaultList();
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {};
    const vaultReads = () => space.asked.filter((asked) => asked === "vault_list").length;
    try {
      const view = renderApp();
      await waitFor(() => expect(view.container.querySelector(".chat")).toBeTruthy());
      expect(view.container.querySelector("[data-request]")).toBeNull();

      space.releaseVaultList();
      await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(2));
      const named = element<HTMLElement>(view, '[data-request="v1"]');
      await waitFor(() => expect(document.activeElement).toBe(named));
      expect(document.activeElement).not.toBe(view.container.querySelector('[data-request="v2"]'));

      const reads = vaultReads();
      record("neha.chat.compacted", { chat: "h1" });
      await waitFor(() => expect(vaultReads()).toBeGreaterThan(reads));
      await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(2));
      expect(document.activeElement).toBe(named);
    } finally {
      space.releaseVaultList();
      Element.prototype.scrollIntoView = hadScroll;
      history.replaceState(null, "", "/");
    }
  });

  it("closes an open modal and shows the verdict when another client answers", async () => {
    waitingFor();
    const view = await openChat();
    const dialog = openForm(view);
    expect(dialog.textContent).toContain("Sign in to the site.");

    space.vaultRequests = [];
    record("neha.vault.saved", {
      entry: "e1",
      owner: "u1",
      kind: "secret",
      name: "site-api-key",
      label: "Site API key",
      hint: "Sign in to the site.",
      bots: { chosen: ["b1"] },
      request: "v1",
      replaced: null,
    });

    await waitFor(() => expect(card(view)).toContain("Provided"));
    expect(view.baseElement.querySelector(".credential-dialog")).toBeNull();
    expect(space.vaultSubmits).toHaveLength(0);
    flush();
  });

  it("saves a structured request's readable values and secrets apart", async () => {
    waitingFor("v1", "Bastion SSH key", {
      name: "prod-bastion",
      purpose: "Reach the production bastion.",
      template: "ssh",
      schema: VAULT_SSH_SCHEMA,
      defaults: { host: "10.0.1.5", port: 22, username: "ubuntu" },
    });
    const view = await openChat();
    const dialog = openForm(view);
    expect(dialog.textContent).toContain("SSH key");
    const host = element<HTMLInputElement>(view, '[name="credential-v1-host"]');
    expect(host.value).toBe("10.0.1.5");

    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, '[name="credential-v1-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save and provide")));

    await waitFor(() => expect(space.vaultScopedSubmits).toHaveLength(1));
    expect(space.vaultSubmits).toHaveLength(0);
    expect(space.vaultScopedSubmits[0]).toEqual({
      request: "v1",
      secrets: { private_key: "-----BEGIN KEY-----" },
      values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
      ephemeral: false,
    });
    await waitFor(() => expect(card(view)).toContain("Provided"));
  });

  it("answers a structured request by granting a saved entry", async () => {
    waitingFor("v1", "Bastion SSH key", {
      name: "prod-bastion",
      purpose: "Reach the production bastion.",
      template: "ssh",
      schema: VAULT_SSH_SCHEMA,
      replace: "e1",
    });
    space.vaultEntries = [
      {
        entry: "e1",
        kind: "secret",
        name: "prod-bastion",
        label: "Bastion key",
        hint: "Reach the production bastion.",
        bots: { chosen: ["b2"] },
        values: {},
        readable: true,
        last_used: null,
        owner: "u1",
        template: "ssh",
        schema: VAULT_SSH_SCHEMA,
        variables: [
          { field: "private_key", variable: "PROD_BASTION_PRIVATE_KEY_FILE", file: true },
        ],
      },
    ];
    const view = await openChat();
    const dialog = openForm(view);
    await waitFor(() => expect(dialog.textContent).toContain("Bastion key"));
    expect(dialog.querySelector('input[name="vault_save"]')).toBeNull();
    await waitFor(() => expect(button(view, "Use an existing entry")).toBeTruthy());
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent ?? "").toContain(
        "Waiting for a credential",
      ),
    );
    flush(() => fireEvent.click(button(view, "Use an existing entry")));
    expect(element<HTMLInputElement>(view, 'input[name="vault_entry"]').checked).toBe(true);

    flush(() => fireEvent.click(button(view, "Allow for this Run")));
    await waitFor(() => expect(space.vaultScopedSubmits).toHaveLength(1));
    expect(space.vaultSubmits).toHaveLength(0);
    expect(space.vaultScopedSubmits[0]).toEqual({
      request: "v1",
      grant: { entry: "e1", persistent: false },
      ephemeral: false,
    });
    await waitFor(() => expect(card(view)).toContain("Updated"));
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent ?? "").not.toContain(
        "Waiting on you:",
      ),
    );
    expect(view.queryByRole("button", { name: "Credential needed" })).toBeNull();
  });

  it("uses the scoped command for a one-off single value and marks it Provided", async () => {
    waitingFor();
    const view = await openChat();
    openForm(view);
    flush(() => fireEvent.input(field(view), { target: { value: "one-run-secret" } }));
    flush(() => fireEvent.click(element(view, 'input[name="vault_save"]')));
    flush(() => fireEvent.click(button(view, "Provide once")));

    await waitFor(() => expect(space.vaultScopedSubmits).toHaveLength(1));
    expect(space.vaultSubmits).toHaveLength(0);
    expect(space.vaultScopedSubmits[0]).toEqual({
      request: "v1",
      value: "one-run-secret",
      ephemeral: true,
    });
    await waitFor(() => expect(card(view)).toContain("Provided"));
  });

  it("keeps the modal and draft open with an inline error banner when a submit fails", async () => {
    waitingFor("v1", "Bastion SSH key", {
      name: "prod-bastion",
      purpose: "Reach the production bastion.",
      template: "ssh",
      schema: VAULT_SSH_SCHEMA,
      defaults: { host: "10.0.1.5", username: "ubuntu" },
    });
    space.vaultScopedSupported = false;
    const view = await openChat();
    openForm(view);
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, '[name="credential-v1-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save and provide")));

    await waitFor(() => expect(element(view, ".banner--error")).toBeTruthy());
    const dialog = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[class~="credential-dialog"]');
      if (!found) throw new Error("no credential dialog");
      return found;
    });
    await waitFor(() =>
      expect(dialog.querySelector('[class~="credential__submit-error"]')).toBeTruthy(),
    );
    expect(
      dialog.querySelector<HTMLTextAreaElement>('[name="credential-v1-private_key"]')?.value,
    ).toBe("-----BEGIN KEY-----");
    expect(dialog.querySelector('[class~="credential__submit-error"]')?.textContent).toBe(
      "The Space cannot complete this request.",
    );
    expect(space.vaultScopedSubmits).toHaveLength(0);
    expect(space.vaultSubmits).toHaveLength(0);
    // The request is still the User's to answer.
    expect(card(view)).not.toContain("Provided");
    // Closing the dialog leaves the waiting Card and the outer error fallback.
    const close = dialog.querySelector<HTMLButtonElement>(".dialog__close");
    if (!close) throw new Error("no close button");
    flush(() => fireEvent.click(close));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[class~="credential-dialog"]')).toBeNull(),
    );
    expect(button(view, "Open")).toBeTruthy();
    expect(element(view, ".banner--error")).toBeTruthy();
  });
});
