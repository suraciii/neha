// What a Bot asks the User for in a Chat: a Vault entry's value, typed into a
// card that hides it and never shows it again.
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
  // A Chat whose newest request waits for the entry.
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
  space.statuses["h1"] = "waiting";
  space.activeRuns["h1"] = "r1";
  space.runs["r1"] = { status: "waiting" };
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

// The field the card hides the value in.
function field(view: View): HTMLInputElement {
  return element<HTMLInputElement>(view, '.credential input[name="vault_value"]');
}

describe("App with credential requests", () => {
  it("waits for the expired event when a Vault submit response races expiry", async () => {
    waitingFor();
    space.expiredCommands.push("vault_submit");
    const view = await openChat();
    fireEvent.input(field(view), { target: { value: "secret" } });
    flush();
    fireEvent.click(button(view, "Save and continue"));
    await waitFor(() => expect(space.vaultSubmits).toHaveLength(1));
    await drain();
    expect(card(view)).not.toContain("Saved in your Vault");
    expect(view.container.querySelector(".chat__stop")).not.toBeNull();
    record("neha.credential.expired", { request: "v1", run: "r1" });
    await waitFor(() => expect(card(view)).toContain("Request expired"));
  });

  it("keeps an expiry that arrives before a delayed pending credential list", async () => {
    waitingFor();
    space.holdVaultList();
    const view = renderApp();
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await waitFor(() => expect(space.asked).toContain("vault_list"));
    record("neha.credential.expired", { request: "v1", run: "r1" });
    space.releaseVaultList();
    await waitFor(() => expect(card(view)).toContain("Request expired"));
    expect(view.container.querySelector(".credential form")).toBeNull();
  });

  it("keeps a finished Run settled when the answer arrives late", async () => {
    waitingFor();
    const view = await openChat();
    // The Space answers the save only when the test releases it, so the Run's
    // own end can land first.
    space.holdVault();
    fireEvent.input(field(view), { target: { value: "late-secret" } });
    flush();
    fireEvent.click(button(view, "Save and continue"));
    await waitFor(() => expect(space.vaultSubmits).toHaveLength(1));

    // The Run finishes while the answer is still on its way. The Space names no
    // active Run for the Chat any more, and the page settles to idle.
    space.statuses.h1 = "idle";
    space.activeRuns.h1 = null;
    space.runs["r1"] = { status: "succeeded" };
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() => expect(view.container.querySelector(".chat__state")).toBeNull());
    expect(view.container.querySelector(".activity")).toBeNull();
    expect(view.container.querySelector(".roster__state")?.textContent ?? "").not.toContain(
      "Working",
    );

    // The answer finally arrives. It still lands on the Card, but a finished
    // Run is never put back into the Chat's active set or shown as running.
    space.releaseVault();
    await waitFor(() => expect(card(view)).toContain("Saved in your Vault"));
    await drain();
    expect(view.container.querySelector(".chat__state")).toBeNull();
    expect(view.container.querySelector(".activity")).toBeNull();
    expect(view.container.querySelector(".roster__state")?.textContent ?? "").not.toContain(
      "Working",
    );
  });

  it("shows the request a Bot waits on when the Chat opens", async () => {
    waitingFor();
    const view = await openChat();

    // The card names the entry, why the Bot asks, and where the value goes.
    expect(card(view)).toContain("Site API key");
    expect(card(view)).toContain("Sign in to the site.");
    expect(card(view)).toContain("site-api-key");
    expect(card(view)).toContain("Vault");
    expect(card(view)).toContain("shell");
    // The field hides the value and asks the browser to remember nothing.
    const input = field(view);
    expect(input.type).toBe("password");
    expect(input.autocomplete).toBe("off");
    expect(input.value).toBe("");

    // The Chat waits for the answer. The composer stays live: a Message sent
    // now queues behind the active Runs instead of being refused.
    await waitFor(() =>
      expect(element(view, ".chat__attention-long").textContent).toBe("Waiting for your answer"),
    );
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message queues another request for Scout.",
    );
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("sends the typed value once and then shows the verdict", async () => {
    waitingFor();
    const view = await openChat();

    fireEvent.input(field(view), { target: { value: "s3cret-value" } });
    flush();
    // Nothing leaves the page before the User saves.
    expect(space.vaultSubmits).toHaveLength(0);
    // The Space has not answered yet, so the page shows what it sent and waits.
    space.holdVault();
    fireEvent.click(button(view, "Save and continue"));
    await waitFor(() => expect(space.vaultSubmits).toHaveLength(1));
    // The exact request and the value went to the Space, together, and the
    // field is empty at once: the page keeps no copy to show again.
    expect(space.vaultSubmits[0]).toEqual({
      request: "v1",
      value: "s3cret-value",
    });
    expect(field(view).value).toBe("");
    await waitFor(() => expect(button(view, "Not now").disabled).toBe(true));
    space.releaseVault();
    // The answer came back as the record's own event, and the card says so.
    await waitFor(() => expect(card(view)).toContain("Saved in your Vault"));
    // The field is gone, and the value is nowhere on the page.
    expect(view.container.querySelector(".credential input")).toBeNull();
    expect(view.container.innerHTML).not.toContain("s3cret-value");
    // The request no longer waits for the User: the Run answers and works on,
    // so no row names the request and the header loses its waiting pill.
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent).not.toContain(
        "Waiting on you:",
      ),
    );
    expect(view.container.querySelector(".chat__attention")).toBeNull();
  });

  it("declines with Not now and the Run keeps going", async () => {
    waitingFor();
    const view = await openChat();
    // A decline releases the Run: the Space resumes it rather than failing it,
    // so the fixture moves the Chat back to running the way the record does.
    space.statuses.h1 = "working";
    space.runs["r1"] = { status: "running" };

    fireEvent.click(button(view, "Not now"));
    await waitFor(() => expect(space.vaultDeclines).toEqual(["v1"]));
    await waitFor(() => expect(card(view)).toContain("Declined"));
    expect(space.vaultSubmits).toHaveLength(0);
    // The answer does not fail the Run, and the request no longer waits: the
    // header keeps following the Run and the Chat shows no failure.
    expect(view.container.querySelector(".chat__state--failed")).toBeNull();
    await waitFor(() => expect(view.container.querySelector(".roster__state--waiting")).toBeNull());
    expect(view.container.querySelector(".chat__attention")).toBeNull();
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());

    // The record goes on advancing the same Run, and the page still follows it.
    record("neha.run.step", { run: "r1", step: 1, tool_calls: [] });
    await waitFor(() =>
      expect(view.container.querySelector(".activity")?.textContent).toContain("Step 1"),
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
    // The Chat waits on the answer, and the request is one item needing
    // attention until the User gives it. The composer is live throughout.
    await waitFor(() =>
      expect(element(view, ".composer__pending").textContent).toBe(
        "Sending a Message queues another request for Scout.",
      ),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent).toBe(
        "Waiting on you: Site API key",
      ),
    );
  });

  it("keeps a saved Card when the User leaves the Chat and opens it again", async () => {
    waitingFor();
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    fireEvent.input(field(view), { target: { value: "s3cret-value" } });
    flush();
    fireEvent.click(button(view, "Save and continue"));
    await waitFor(() => expect(card(view)).toContain("Saved in your Vault"));
    // The answer stays on the record, so a Chat's read can bring it back.
    expect(space.vaultRequests[0]?.saved).toBe(true);

    // Another Chat takes the screen, and then this one comes back.
    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    expect(view.container.querySelector(".credential")).toBeNull();
    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(1) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));

    // The verdict is still in the stream, and the value is still nowhere.
    await waitFor(() => expect(view.container.querySelector('[data-request="v1"]')).toBeTruthy());
    expect(card(view)).toContain("Saved in your Vault");
    expect(view.container.querySelector(".credential input")).toBeNull();
    expect(view.container.innerHTML).not.toContain("s3cret-value");
    // The answered request is not the reason a row names any more.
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

    fireEvent.click(button(view, "Not now"));
    await waitFor(() => expect(card(view)).toContain("Declined"));
    expect(space.vaultRequests[0]?.declined).toBe(true);

    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    flush(() => fireEvent.click(element(view, ".roster__item:nth-of-type(1) .roster__row")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));

    await waitFor(() => expect(view.container.querySelector('[data-request="v1"]')).toBeTruthy());
    expect(card(view)).toContain("Declined");
    expect(view.container.querySelector(".credential input")).toBeNull();
  });

  it("opens a credential notification at the Card it names", async () => {
    // The Chat holds two Cards: one still waiting, and one the User answered
    // before. The notification names the answered one, so that is the Card the
    // User must land on.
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
      // The Chat brings the named Card into view and gives it focus, so the
      // User lands on the answer the notification is about.
      await waitFor(() => expect(scrolled).toContain("v2"));
      expect(scrolled).not.toContain("v1");
      await waitFor(() => expect(document.activeElement).toBe(named));
      expect(document.activeElement).not.toBe(waiting);
      expect(named.getAttribute("tabindex")).toBe("-1");
      // The parameters a notification added leave the URL.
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
      // The Chat opens on the request it holds, and the stale id focuses
      // nothing instead of breaking the open.
      expect(element(view, ".chat__name-text").textContent).toBe("Scout");
      await waitFor(() => expect(view.container.querySelector('[data-request="v1"]')).toBeTruthy());
      expect(document.activeElement).not.toBe(view.container.querySelector('[data-request="v1"]'));
      expect(location.search).toBe("");
    } finally {
      history.replaceState(null, "", "/");
    }
  });

  it("keeps a notification's Card focused when the Chat reads its Cards again", async () => {
    // The Chat mounts before its Cards are delivered, the way a real load does:
    // the focus the URL asked for is set first, and the Cards follow. A second
    // Card proves the named one is the one that takes focus and the other does
    // not.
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
      // The Chat is on screen; the Cards it was asked to show are not delivered.
      expect(view.container.querySelector("[data-request]")).toBeNull();

      space.releaseVaultList();
      await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(2));
      const named = element<HTMLElement>(view, '[data-request="v1"]');
      // The Card that follows takes the focus the URL asked for; the other Card
      // does not.
      await waitFor(() => expect(document.activeElement).toBe(named));
      expect(document.activeElement).not.toBe(view.container.querySelector('[data-request="v2"]'));

      // The record moves on, as it does after a reload resumes from a cursor,
      // and the Chat reads its Cards again. The Cards did not change, so the
      // User stays on the named one.
      const reads = vaultReads();
      record("neha.message.added", { chat: "h1", message: "m2", text: "next" });
      await waitFor(() => expect(vaultReads()).toBeGreaterThan(reads));
      await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(2));
      expect(document.activeElement).toBe(named);
    } finally {
      space.releaseVaultList();
      Element.prototype.scrollIntoView = hadScroll;
      history.replaceState(null, "", "/");
    }
  });

  it("shows a saved verdict the record reports, even when another client answered", async () => {
    waitingFor();
    const view = await openChat();
    expect(card(view)).toContain("Sign in to the site.");

    // Another client saved the entry, and the record says what became of the
    // request: the page shows the verdict instead of the form.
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

    await waitFor(() => expect(card(view)).toContain("Saved in your Vault"));
    expect(view.container.querySelector(".credential input")).toBeNull();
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
    expect(card(view)).toContain("Template: SSH key");
    // The readable defaults arrive filled in.
    const host = element<HTMLInputElement>(view, '[name="credential-v1-host"]');
    expect(host.value).toBe("10.0.1.5");

    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, '[name="credential-v1-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save and continue")));

    await waitFor(() => expect(space.vaultScopedSubmits).toHaveLength(1));
    expect(space.vaultSubmits).toHaveLength(0);
    expect(space.vaultScopedSubmits[0]).toEqual({
      request: "v1",
      secrets: { private_key: "-----BEGIN KEY-----" },
      values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
      ephemeral: false,
    });
    await waitFor(() => expect(card(view)).toContain("Saved in your Vault"));
  });

  it("answers a structured request by granting a saved entry", async () => {
    // A same-name entry the request would replace is still a reuse candidate.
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
        bots: "all",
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
    // The filling path names the entry it would update, but the reuse path is
    // still one click away. The Vault read lands with the waiting Card.
    await waitFor(() => expect(card(view)).toContain("Bastion key"));
    expect(view.container.querySelector('input[name="vault_save"]')).toBeNull();
    await waitFor(() => expect(button(view, "Use an existing entry")).toBeTruthy());
    // The unanswered request is what the roster row reports until the grant.
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent ?? "").toContain(
        "Waiting on you:",
      ),
    );
    flush(() => fireEvent.click(button(view, "Use an existing entry")));
    expect(element<HTMLInputElement>(view, 'input[name="vault_entry"]').checked).toBe(true);

    flush(() => fireEvent.click(button(view, "Grant and continue")));
    await waitFor(() => expect(space.vaultScopedSubmits).toHaveLength(1));
    expect(space.vaultSubmits).toHaveLength(0);
    expect(space.vaultScopedSubmits[0]).toEqual({
      request: "v1",
      grant: { entry: "e1", persistent: false },
      ephemeral: false,
    });
    await waitFor(() => expect(card(view)).toContain("Existing credential granted"));
    // The grant answers the request, so the Run works on and no row keeps
    // naming the request as a wait on the User.
    await waitFor(() =>
      expect(view.container.querySelector(".roster__state")?.textContent ?? "").not.toContain(
        "Waiting on you:",
      ),
    );
    expect(view.container.querySelector(".chat__attention")).toBeNull();
  });

  it("uses the scoped command for a one-off single value", async () => {
    waitingFor();
    const view = await openChat();
    flush(() => fireEvent.input(field(view), { target: { value: "one-run-secret" } }));
    // Turning the save switch off makes the answer a one-off, which only the
    // scoped shape carries.
    flush(() => fireEvent.click(element(view, 'input[name="vault_save"]')));
    flush(() => fireEvent.click(button(view, "Save and continue")));

    await waitFor(() => expect(space.vaultScopedSubmits).toHaveLength(1));
    expect(space.vaultSubmits).toHaveLength(0);
    expect(space.vaultScopedSubmits[0]).toEqual({
      request: "v1",
      value: "one-run-secret",
      ephemeral: true,
    });
  });

  it("keeps the Card waiting when an older Space refuses the scoped command", async () => {
    waitingFor("v1", "Bastion SSH key", {
      name: "prod-bastion",
      purpose: "Reach the production bastion.",
      template: "ssh",
      schema: VAULT_SSH_SCHEMA,
      defaults: { host: "10.0.1.5", username: "ubuntu" },
    });
    // A Space from before the scoped answer fails the command closed instead of
    // saving it with the wrong scope.
    space.vaultScopedSupported = false;
    const view = await openChat();
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, '[name="credential-v1-private_key"]'), {
        target: { value: "-----BEGIN KEY-----" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Save and continue")));

    await waitFor(() => expect(element(view, ".banner--error")).toBeTruthy());
    expect(space.vaultScopedSubmits).toHaveLength(0);
    expect(space.vaultSubmits).toHaveLength(0);
    // The request is still the User's to answer.
    expect(view.container.querySelector(".credential form")).not.toBeNull();
    expect(card(view)).not.toContain("Saved in your Vault");
  });
});
