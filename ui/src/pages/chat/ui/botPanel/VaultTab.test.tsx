import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import type { Bot, Commands, VaultEntry } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { FakeCommands, space } from "@/test/fakeSpace";
import VaultTab from "./VaultTab";

// One Vault entry as vault_list answers it, with what a test usually reads.
function entry(overrides: Partial<VaultEntry> = {}): VaultEntry {
  return {
    entry: "e1",
    kind: "secret",
    name: "prod-bastion",
    label: "Bastion SSH key",
    hint: "Reach the production bastion.",
    bots: { chosen: ["b1"] },
    readable: true,
    last_used: null,
    owner: "u1",
    template: "ssh",
    schema: null,
    values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
    variables: [
      { field: "passphrase", variable: "PROD_BASTION_PASSPHRASE", file: false },
      { field: "private_key", variable: "PROD_BASTION_PRIVATE_KEY_FILE", file: true },
    ],
    ...overrides,
  };
}

function renderTab(bot: Bot = space.bot) {
  const commands = new FakeCommands() as unknown as Commands;
  const [events, setEvents] = createSignal(0);
  const view = render(() => (
    <VaultTab commands={commands} bot={() => bot} vaultEvents={() => events()} />
  ));
  return { ...view, setEvents };
}

function row(view: ReturnType<typeof renderTab>, entryId: string): HTMLElement {
  const found = view.container.querySelector<HTMLElement>(`[data-vault-entry="${entryId}"]`);
  if (!found) throw new Error(`the ${entryId} entry is not listed`);
  return found;
}

function buttonIn(parent: HTMLElement, text: string): HTMLButtonElement {
  const found = [...parent.querySelectorAll<HTMLButtonElement>("button")].find(
    (candidate) => candidate.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button`);
  return found;
}

beforeAll(() => {
  setLocale("en-US");
});

beforeEach(() => {
  setLocale("en-US");
  space.reset();
  space.holds = {};
  space.refuse = {};
});

afterEach(cleanup);

describe("the Vault tab", () => {
  it("lists the entries this Bot may use, and says what each one holds", async () => {
    space.vaultEntries = [
      entry(),
      entry({
        entry: "e2",
        label: "Someone else's key",
        bots: { chosen: ["b2"] },
      }),
      entry({
        entry: "e3",
        label: "Shared API key",
        name: "shared-api",
        bots: "all",
        template: "secret",
        values: {},
        variables: [{ field: "value", variable: "SHARED_API", file: false }],
      }),
      entry({
        entry: "e4",
        label: "Team deploy key",
        bots: { chosen: ["b1", "b2"] },
        last_used: { at: "2026-01-02T09:30:00.000Z", bot: "b1", bot_name: "Scout" },
        readable: false,
      }),
    ];
    space.extraBots = [space.otherBot];
    const view = renderTab();

    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-vault-entry]")).toHaveLength(3),
    );
    expect(
      [...view.container.querySelectorAll<HTMLElement>("[data-vault-entry]")].map((node) =>
        node.getAttribute("data-vault-entry"),
      ),
    ).toEqual(["e1", "e3", "e4"]);
    // An entry this Bot cannot use is not a granted row. It is only offered by
    // the grant picker below.
    expect(view.container.querySelector('[data-vault-entry="e2"]')).toBeNull();

    const listed = row(view, "e1");
    expect(listed.textContent).toContain("Bastion SSH key");
    expect(listed.textContent).toContain("prod-bastion · SSH key");
    expect(listed.querySelector(".row__meta .mono")?.textContent).toBe("prod-bastion");
    expect(listed.textContent).toContain("Reach the production bastion.");
    expect(listed.textContent).toContain("Host: 10.0.1.5");
    expect(listed.textContent).toContain("Shell variable PROD_BASTION_PASSPHRASE");
    expect(listed.textContent).toContain("Key file PROD_BASTION_PRIVATE_KEY_FILE");
    expect(listed.textContent).toContain("Never used");
    // A chosen entry names the Bots the Space still lists, this one included.
    expect(listed.textContent).toContain("Bots: Scout");

    // An entry every Bot may use marks that apart and carries no revoke.
    const shared = row(view, "e3");
    expect(shared.textContent).toContain("All Bots");
    expect(shared.querySelectorAll("button")).toHaveLength(0);

    // A chosen entry names every listed Bot; an unreadable value says so.
    const team = row(view, "e4");
    expect(team.textContent).toContain("Bots: Scout, Quill");
    expect(team.textContent).toContain("Needs attention");
    expect(team.textContent).toContain("no Bot receives this entry");
  });

  it("never shows a sealed value", async () => {
    space.vaultEntries = [entry()];
    // The fake keeps what a real Space seals; the tab must render none of it.
    space.vaultSecrets = { e1: { value: "sk-live-hunter2" } };
    space.vaultValues = { e1: "sk-live-hunter2" };
    const view = renderTab();

    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    expect(view.container.textContent).not.toContain("sk-live-hunter2");
    expect(view.container.querySelector('input[type="password"]')).toBeNull();
  });

  it("grants an existing entry by adding this Bot to its chosen list", async () => {
    space.vaultEntries = [entry({ bots: { chosen: ["b2"] } })];
    const view = renderTab();

    const select = await waitFor(() => {
      const found = view.container.querySelector<HTMLSelectElement>('select[name="vault_grant"]');
      expect(found).not.toBeNull();
      return found as HTMLSelectElement;
    });
    expect([...select.options].map((option) => option.value)).toEqual(["", "e1"]);

    flush(() => fireEvent.change(select, { target: { value: "e1" } }));
    fireEvent.submit(select.closest("form") as HTMLFormElement);

    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({
      entry: "e1",
      bots: { chosen: ["b2", "b1"] },
      expected_bots: { chosen: ["b2"] },
    });
    expect(space.vaultEntries[0]?.bots).toEqual({ chosen: ["b2", "b1"] });
    // The list follows the write: the entry is now one this Bot may use.
    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    expect(view.container.textContent).toContain("Access granted");
  });

  it("shows a refused grant beside the picker", async () => {
    space.vaultEntries = [entry({ bots: { chosen: ["b2"] } })];
    space.refuse = { vault_update: new Error("the Space refused it") };
    const view = renderTab();

    const select = await waitFor(() => {
      const found = view.container.querySelector<HTMLSelectElement>('select[name="vault_grant"]');
      expect(found).not.toBeNull();
      return found as HTMLSelectElement;
    });
    flush(() => fireEvent.change(select, { target: { value: "e1" } }));
    fireEvent.submit(select.closest("form") as HTMLFormElement);

    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
        "The Space cannot complete this request.",
      ),
    );
    // The refused write changes nothing the record holds.
    expect(space.vaultEntries[0]?.bots).toEqual({ chosen: ["b2"] });
    expect(view.container.querySelector('[data-vault-entry="e1"]')).toBeNull();
  });

  it("reads the list again when the record reports a change", async () => {
    space.vaultEntries = [entry()];
    const view = renderTab();
    await waitFor(() => expect(row(view, "e1").textContent).toContain("Bastion SSH key"));

    // Another surface (the Vault workspace) changed the entry; the panel hears
    // the record change and reads the list again without being reopened.
    space.vaultEntries = [{ ...entry(), label: "Renamed key" }];
    view.setEvents(1);
    await waitFor(() => expect(row(view, "e1").textContent).toContain("Renamed key"));
  });

  it("keeps the opening read when a change races it and the event read fails", async () => {
    // The opening read and the read that follows the change are answered only
    // when the test releases them, so both are in flight at known moments.
    let releaseOpening: () => void = () => {};
    let releaseChange: () => void = () => {};
    space.holds = {
      vault_list: [
        new Promise<void>((resolve) => {
          releaseOpening = resolve;
        }),
        new Promise<void>((resolve) => {
          releaseChange = resolve;
        }),
      ],
    };
    space.vaultEntries = [entry()];
    const view = renderTab();

    // A Vault change arrives before the opening read has answered.
    view.setEvents(1);
    expect(view.container.textContent).toContain("Loading credentials…");
    releaseOpening();

    // The opening answer renders the list; the change is followed afterwards.
    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    expect(view.container.textContent).not.toContain("Loading credentials…");

    // That follow-up read fails. The rows the opening answer carried stay, and
    // the tab is not left in its loading state.
    space.refuse = { vault_list: new Error("the follow-up read failed") };
    releaseChange();
    await waitFor(() =>
      expect(view.container.textContent).toContain("The Vault could not be refreshed."),
    );
    expect(row(view, "e1")).toBeTruthy();
    expect(view.container.textContent).not.toContain("Loading credentials…");
    expect(view.container.textContent).not.toContain("The Vault could not be read");
  });

  it("keeps a picked grant and an armed removal across an unrelated refresh", async () => {
    space.vaultEntries = [
      entry({ bots: { chosen: ["b1", "b2"] } }),
      entry({ entry: "e2", label: "Solo key", bots: { chosen: ["b2"] } }),
    ];
    const view = renderTab();

    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    const select = view.container.querySelector<HTMLSelectElement>('select[name="vault_grant"]');
    if (!select) throw new Error("no grant picker");
    flush(() => fireEvent.change(select, { target: { value: "e2" } }));
    fireEvent.click(buttonIn(row(view, "e1"), "Revoke"));
    await waitFor(() => expect(buttonIn(row(view, "e1"), "Cancel")).toBeTruthy());

    // Another Bot used e1: the change reads the list again, but it must not
    // cancel the answers the reader was already giving.
    space.useVault("e1", "b2");
    view.setEvents(1);
    await waitFor(() => expect(row(view, "e1").textContent).toContain("Last used"));
    expect(select.value).toBe("e2");
    expect(buttonIn(row(view, "e1"), "Cancel")).toBeTruthy();

    // The picked grant still names e2, and the same refresh keeps it too.
    fireEvent.submit(select.closest("form") as HTMLFormElement);
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({
      entry: "e2",
      bots: { chosen: ["b2", "b1"] },
      expected_bots: { chosen: ["b2"] },
    });

    // The armed removal survived both refreshes and still writes from the list
    // the Space holds. (The refresh the grant started has to settle first, or
    // the write is still on its way.)
    await waitFor(() => expect(row(view, "e2")).toBeTruthy());
    await new Promise((resolve) => setTimeout(resolve, 0));
    fireEvent.click(buttonIn(row(view, "e1"), "Revoke access"));
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(2));
    expect(space.vaultUpdates[1]).toEqual({
      entry: "e1",
      bots: { chosen: ["b2"] },
      expected_bots: { chosen: ["b1", "b2"] },
    });
  });

  it("shows a refused write and reads the list the Space holds", async () => {
    space.vaultEntries = [entry({ bots: { chosen: ["b2"] } })];
    const view = renderTab();

    const select = await waitFor(() => {
      const found = view.container.querySelector<HTMLSelectElement>('select[name="vault_grant"]');
      expect(found).not.toBeNull();
      return found as HTMLSelectElement;
    });
    flush(() => fireEvent.change(select, { target: { value: "e1" } }));
    // Another client changed the entry's Bots (and its label) after this tab
    // read them. The write carries the snapshot it was based on, so the Space
    // refuses it instead of overwriting the other client's change.
    space.vaultEntries = [
      { ...entry({ bots: { chosen: ["b3"] } }), label: "Renamed by another client" },
    ];
    fireEvent.submit(select.closest("form") as HTMLFormElement);

    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
        "the Vault entry's Bots changed",
      ),
    );
    // The refusal stays while the tab reads the Space's answer again.
    await waitFor(() => expect(view.container.textContent).toContain("Renamed by another client"));
    expect(space.asked.filter((name) => name === "vault_list").length).toBeGreaterThanOrEqual(2);
    expect(view.container.querySelector('[role="alert"]')?.textContent).toContain(
      "the Vault entry's Bots changed",
    );
    // The write was based on the Bots this tab had read.
    expect(space.vaultUpdates[0]).toEqual({
      entry: "e1",
      bots: { chosen: ["b2", "b1"] },
      expected_bots: { chosen: ["b2"] },
    });
  });

  it("revokes this Bot from a chosen entry and keeps the entry", async () => {
    space.vaultEntries = [
      entry({ bots: { chosen: ["b1", "b2"] } }),
      entry({ entry: "e2", label: "Solo key", bots: { chosen: ["b1"] } }),
    ];
    const view = renderTab();

    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    // An entry this Bot alone may use pauses with an empty chosen list rather
    // than losing the entry.
    fireEvent.click(buttonIn(row(view, "e2"), "Revoke"));
    await waitFor(() => expect(buttonIn(row(view, "e2"), "Cancel")).toBeTruthy());
    fireEvent.click(buttonIn(row(view, "e2"), "Revoke access"));
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({
      entry: "e2",
      bots: { chosen: [] },
      expected_bots: { chosen: ["b1"] },
    });
    expect(space.vaultEntries).toHaveLength(2);
    expect(space.vaultEntries[1]?.bots).toEqual({ chosen: [] });
    await waitFor(() => expect(view.container.querySelector('[data-vault-entry="e2"]')).toBeNull());

    fireEvent.click(buttonIn(row(view, "e1"), "Revoke"));
    await waitFor(() => expect(buttonIn(row(view, "e1"), "Cancel")).toBeTruthy());
    fireEvent.click(buttonIn(row(view, "e1"), "Revoke access"));

    await waitFor(() => expect(space.vaultUpdates).toHaveLength(2));
    expect(space.vaultUpdates[1]).toEqual({
      entry: "e1",
      bots: { chosen: ["b2"] },
      expected_bots: { chosen: ["b1", "b2"] },
    });
    // Both entries stay in the Vault; only this Bot loses them.
    expect(space.vaultEntries).toHaveLength(2);
    expect(space.vaultEntries[0]?.bots).toEqual({ chosen: ["b2"] });
    await waitFor(() => expect(view.container.querySelector('[data-vault-entry="e1"]')).toBeNull());
    expect(view.container.textContent).toContain("Access revoked");
  });

  it("shows loading, a failed read with retry, and the empty Vault", async () => {
    let release: () => void = () => {};
    space.holds = {
      vault_list: [
        new Promise<void>((resolve) => {
          release = resolve;
        }),
      ],
    };
    space.vaultEntries = [entry()];
    const view = renderTab();
    expect(view.container.textContent).toContain("Loading credentials…");
    release();
    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    cleanup();

    space.holds = {};
    space.refuse = { vault_list: new Error("unreadable") };
    const failed = renderTab();
    await waitFor(() =>
      expect(failed.container.textContent).toContain("The Vault could not be read"),
    );
    // Retry reads again, and the list appears.
    space.refuse = {};
    fireEvent.click(buttonIn(failed.container, "Try again"));
    await waitFor(() => expect(row(failed, "e1")).toBeTruthy());
    cleanup();

    space.vaultEntries = [];
    const empty = renderTab();
    await waitFor(() => expect(empty.container.textContent).toContain("No credentials yet"));
  });

  it("tolerates an older Space that lists no variables", async () => {
    // A Space written before the field answers no `variables` at all, so the
    // row must not read a list that is not there.
    space.vaultEntries = [entry({ variables: undefined })];
    const view = renderTab();

    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    expect(row(view, "e1").textContent).toContain("Bastion SSH key");
    expect(row(view, "e1").textContent).toContain("Host: 10.0.1.5");
    expect(row(view, "e1").textContent).not.toContain("PROD_BASTION_PASSPHRASE");
  });

  it("clears an armed removal when another client revokes this Bot", async () => {
    space.vaultEntries = [entry({ bots: { chosen: ["b1", "b2"] } })];
    const view = renderTab();

    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    fireEvent.click(buttonIn(row(view, "e1"), "Revoke"));
    await waitFor(() => expect(buttonIn(row(view, "e1"), "Cancel")).toBeTruthy());

    // Another surface revokes this Bot: the row leaves, and the confirmation
    // the reader armed leaves with it.
    space.vaultEntries = [entry({ bots: { chosen: ["b2"] } })];
    view.setEvents(1);
    await waitFor(() => expect(view.container.querySelector('[data-vault-entry="e1"]')).toBeNull());
    expect(view.container.textContent).toContain("No Vault entries are granted to Scout yet.");

    // Access comes back from elsewhere. The row returns unarmed: nothing asks
    // the reader to confirm a removal they did not start in this state.
    space.vaultEntries = [entry({ bots: { chosen: ["b1", "b2"] } })];
    view.setEvents(2);
    await waitFor(() => expect(row(view, "e1")).toBeTruthy());
    expect(row(view, "e1").querySelector(".inline-confirm")).toBeNull();
    expect(buttonIn(row(view, "e1"), "Revoke")).toBeTruthy();
  });
});
