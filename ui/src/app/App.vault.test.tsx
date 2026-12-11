// What the Settings surface says about the Vault: the entries the signed-in
// User holds, and the one way to take one away. A value is never shown.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { VaultEntry } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import { space } from "@/test/fakeSpace";
import {
  button,
  element,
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

// One delivery the listing can name: a fixed past moment, so the test's date
// never depends on when it runs.
const usedAt = "2026-11-01T09:33:00.000Z";

// Opens the Settings surface on the Vault section.
async function openVault(): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, "Vault");
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
  await waitFor(() => expect(panelText(view, "Vault")).toBeTruthy());
  return view;
}

describe("App Vault settings", () => {
  it("lists the User's entries and who may use each", async () => {
    space.vaultEntries = [
      siteKey,
      {
        ...siteKey,
        entry: "e2",
        name: "deploy-key",
        label: "Deploy key",
        bots: { chosen: ["b1"] },
      },
    ];
    const view = await openVault();

    const rows = view.container.querySelectorAll(".rows .row");
    expect(rows).toHaveLength(2);
    // The row names the entry in the User's words, then how it is used.
    expect(rows[0]?.querySelector(".row__name")?.textContent).toBe("Site API key");
    expect(rows[0]?.textContent).toContain("Secret");
    expect(rows[0]?.textContent).toContain("Sign in to the site.");
    expect(rows[0]?.textContent).toContain("Bots: all");
    // A chosen Bot is named alongside the entry's own name, which is the one a
    // Bot's environment variable derives from.
    expect(rows[1]?.textContent).toContain("Bots: Scout");
    expect(rows[0]?.textContent).toContain("site-api-key");
    expect(rows[1]?.textContent).toContain("deploy-key");
    // The section reads no value: it has no field to type or show one in.
    expect(element(view, ".settings__pane").querySelector("input")).toBeNull();
    expect(element(view, ".panel__note").textContent).toBe("A Vault entry's value is never shown.");
  });

  it("says where a first entry comes from", async () => {
    const view = await openVault();

    expect(panelText(view, "Vault")).toContain("No Vault entries");
    expect(panelText(view, "Vault")).toContain(
      "A Bot asks you for a credential in a Chat, and the entry appears here.",
    );
  });

  it("warns when an entry's value cannot be read", async () => {
    space.vaultEntries = [{ ...siteKey, readable: false }];
    const view = await openVault();

    // The entry keeps its metadata and its actions; the warning says what the
    // flag means and which action repairs it.
    const row = view.container.querySelector(".rows .row");
    expect(row?.textContent).toContain("Site API key");
    expect(row?.textContent).toContain("Bots: all");
    expect(row?.textContent).toContain("Needs attention");
    expect(row?.textContent).toContain(
      "The value cannot be read, so no Bot receives this entry. Replace the value to repair it.",
    );
    expect(button(view, "Replace value").disabled).toBe(false);
    expect(button(view, "Remove").disabled).toBe(false);
  });

  it("names the variables a structured entry delivers", async () => {
    space.vaultEntries = [
      {
        ...siteKey,
        template: "ssh",
        name: "prod-bastion",
        variables: [
          { field: "private_key", variable: "PROD_BASTION_PRIVATE_KEY_FILE", file: true },
          { field: "passphrase", variable: "PROD_BASTION_PASSPHRASE", file: false },
        ],
      },
    ];
    const view = await openVault();

    const row = view.container.querySelector(".rows .row");
    // A structured entry names its template, its own name, and the variables a
    // Bot's shell receives.
    expect(row?.textContent).toContain("SSH key");
    expect(row?.textContent).toContain("prod-bastion");
    expect(row?.textContent).toContain("Used as");
    expect(row?.textContent).toContain("PROD_BASTION_PRIVATE_KEY_FILE");
    expect(row?.textContent).toContain("PROD_BASTION_PASSPHRASE");
    const file = Array.from(row?.querySelectorAll("code") ?? []).find(
      (code) => code.textContent === "PROD_BASTION_PRIVATE_KEY_FILE",
    );
    expect(file?.getAttribute("title")).toBe("Key file PROD_BASTION_PRIVATE_KEY_FILE");
  });

  it("names only the Bots that still exist and says when none can use it", async () => {
    // A deleted Bot stays in the record as a bare identifier. The row must not
    // present that identifier as a name.
    space.vaultEntries = [{ ...siteKey, bots: { chosen: ["b1", "b9"] } }];
    const view = await openVault();

    const row = view.container.querySelector(".rows .row");
    expect(row?.textContent).toContain("Bots: Scout");
    expect(row?.textContent).not.toContain("b9");

    // An entry may keep no Bot at all while the User reconsiders.
    space.vaultEntries = [{ ...siteKey, bots: { chosen: [] } }];
    record("neha.vault.updated", {
      entry: "e1",
      owner: "u1",
      label: "Site API key",
      hint: "Sign in to the site.",
      bots: { chosen: [] },
      value_replaced: false,
    });
    await waitFor(() =>
      expect(view.container.querySelector(".rows .row")?.textContent).toContain(
        "No Bot can use it",
      ),
    );
    expect(view.container.querySelector(".rows .row")?.textContent).not.toContain("b9");
  });

  it("shows no warning for an entry the Space can read", async () => {
    space.vaultEntries = [siteKey];
    const view = await openVault();

    expect(view.container.querySelector(".rows .row")?.textContent).not.toContain(
      "Needs attention",
    );
  });

  it("says when a Bot last used the entry", async () => {
    space.vaultEntries = [{ ...siteKey, last_used: { at: usedAt, bot: "b1", bot_name: "Scout" } }];
    const view = await openVault();

    expect(panelText(view, "Vault")).toContain(
      `Last used ${dayLabel(usedAt, "en-US")} · ${timeOfDay(usedAt)} by Scout`,
    );
  });

  it("says an entry was never used", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();

    expect(panelText(view, "Vault")).toContain("Never used");
  });

  it("shows the time without a name when the Bot that used it is gone", async () => {
    space.vaultEntries = [{ ...siteKey, last_used: { at: usedAt, bot: "b9", bot_name: null } }];
    const view = await openVault();

    expect(panelText(view, "Vault")).toContain(
      `Last used ${dayLabel(usedAt, "en-US")} · ${timeOfDay(usedAt)}`,
    );
    expect(panelText(view, "Vault")).not.toContain(" by ");
  });

  it("says the last use in the reader's language", async () => {
    space.vaultEntries = [{ ...siteKey, last_used: { at: usedAt, bot: "b1", bot_name: "Scout" } }];
    const view = await openVault();
    flush(() => setLocale("zh-CN"));

    await waitFor(() => expect(panelText(view, "凭证库")).toContain("上次使用"));
    expect(panelText(view, "凭证库")).toContain(
      `上次使用：${dayLabel(usedAt, "zh-CN")} · ${timeOfDay(usedAt)}，由 Scout`,
    );
    expect(panelText(view, "凭证库")).not.toContain("Last used");
    expect(panelText(view, "凭证库")).not.toContain("Never used");
  });

  it("moves the last use after a Bot's action delivers the entry", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVault();
    expect(panelText(view, "Vault")).toContain("Never used");

    // The fake Space records the delivery the way the real one does; the open
    // dialog reads the listing again and the row moves with it.
    space.useVault("e1", "b1", usedAt);
    await waitFor(() => expect(panelText(view, "Vault")).toContain("by Scout"));
    expect(panelText(view, "Vault")).toContain(timeOfDay(usedAt));
    expect(panelText(view, "Vault")).not.toContain("Never used");
  });

  it("shows the last use beside a needs-attention warning", async () => {
    space.vaultEntries = [
      {
        ...siteKey,
        readable: false,
        last_used: { at: usedAt, bot: "b1", bot_name: "Scout" },
      },
    ];
    const view = await openVault();

    expect(panelText(view, "Vault")).toContain("Needs attention");
    expect(panelText(view, "Vault")).toContain("by Scout");
  });

  it("shows no last-use line when a Space written before the field omits it", async () => {
    // A Space written before the last use existed answers no field; the row says
    // nothing rather than claiming the entry was never used.
    const legacy = { ...siteKey } as Partial<VaultEntry>;
    delete legacy.last_used;
    space.vaultEntries = [legacy as VaultEntry];
    const view = await openVault();

    expect(panelText(view, "Vault")).not.toContain("Never used");
    expect(panelText(view, "Vault")).not.toContain("Last used");
  });

  it("shows no warning when a Space written before the flag omits it", async () => {
    // A Space written before the flag answers `vault_list` without `readable`;
    // the missing field is not an attention state.
    const legacy = { ...siteKey } as Partial<VaultEntry>;
    delete legacy.readable;
    space.vaultEntries = [legacy as VaultEntry];
    const view = await openVault();

    expect(panelText(view, "Vault")).toContain("Site API key");
    expect(panelText(view, "Vault")).not.toContain("Needs attention");
  });

  it("says needs attention in the reader's language", async () => {
    space.vaultEntries = [{ ...siteKey, readable: false }];
    const view = await openVault();
    flush(() => setLocale("zh-CN"));

    await waitFor(() => expect(panelText(view, "凭证库")).toContain("需要处理"));
    expect(panelText(view, "凭证库")).toContain(
      "无法读取值，没有 Bot 会收到这个条目。更换值就能修复。",
    );
    expect(panelText(view, "凭证库")).not.toContain("Needs attention");
    expect(panelText(view, "凭证库")).not.toContain("The value cannot be read");
  });

  it("removes an unreadable entry after a second press", async () => {
    // A needs-attention entry is still the User's to remove.
    space.vaultEntries = [{ ...siteKey, readable: false }];
    const view = await openVault();

    // The first press only arms the removal. The page reads the Vault as the
    // surface opens, and its controls wait for that read.
    await waitFor(() => expect(button(view, "Remove").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Remove")));
    expect(space.vaultRemoves).toEqual([]);
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    expect(element(view, ".inline-confirm__hint").textContent).toBe(
      "This removes the entry and its saved value. Bots can no longer use it.",
    );

    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(space.vaultRemoves).toEqual(["e1"]));
    await waitFor(() => expect(view.container.querySelectorAll(".rows .row")).toHaveLength(0));
    expect(panelText(view, "Vault")).toContain("No Vault entries");
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Entry removed"));
  });

  it("shows every User their own Vault", async () => {
    // A Member reads the Vault too: it holds the caller's entries, so no Admin
    // stands between a User and an entry a Bot asked them for.
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = [{ id: "u1", display_name: "Ada", role: "member", authenticator: false }];
    space.vaultEntries = [siteKey];

    const view = await openVault();
    expect(view.container.querySelectorAll(".rows .row")).toHaveLength(1);
    expect(panelText(view, "Vault")).toContain("Site API key");
  });
});
