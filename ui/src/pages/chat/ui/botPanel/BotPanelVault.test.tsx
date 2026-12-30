import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, VaultEntry } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyAutomations } from "../../model/automation";
import BotPanel from "../BotPanel";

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
    values: {},
    variables: [],
    ...overrides,
  };
}

function renderPanel() {
  const commands = new FakeCommands() as unknown as Commands;
  const answer = vi.fn(async () => true);
  return render(() => (
    <BotPanel
      bot={{
        bot: () => space.bot,
        computer: () => null,
        computers: () => [],
        rules: () => [],
        memories: () => ({ entries: [], used: {}, limits: {} }),
        users: () => [],
        skills: () => [],
        mcps: () => [],
        packages: () => undefined,
        computeSupported: () => undefined,
        standing: () => emptyAutomations(),
        status: () => "idle",
        activity: () => null,
        busy: () => false,
        error: () => null,
        voiceConfig: () => undefined,
        groupIds: () => [],
        inGroup: () => undefined,
        vaultEvents: () => undefined,
      }}
      workspace={{
        account: () => space.account,
        soloLocal: () => undefined,
        mobile: () => undefined,
        boards: () => [],
        commands,
        models: () => [],
        providers: () => [],
        deploymentCredit: () => undefined,
        billingUrl: () => undefined,
        allowPersonalProviders: () => undefined,
        vendors: () => undefined,
        publicPagesEnabled: () => undefined,
        tempChatEnabled: () => undefined,
        templateLink: () => null,
        channelsEnabled: () => undefined,
        settingsOpen: () => undefined,
      }}
      actions={{
        renameBot: answer,
        saveBotDescription: answer,
        saveBotInstructions: answer,
        saveBotPicture: answer,
        updateBotAccess: async () => ({ ok: true }),
        setResponseMode: answer,
        saveBotModel: answer,
        grantFolder: () => {},
        dropGrant: () => {},
        grantReadFolder: () => {},
        dropReadGrant: () => {},
        setFullAccess: () => {},
        moveBotTo: () => {},
        resetWorkspace: () => {},
        removeRules: () => {},
        saveMemory: answer,
        removeMemory: () => {},
        loadAutomations: () => {},
      }}
      nav={{
        initialTab: () => undefined,
        intent: () => null,
        onClose: () => {},
        managePlugins: () => {},
        requestDelete: () => {},
      }}
      notifications={{
        muted: () => false,
        busy: () => false,
        change: answer,
      }}
    />
  ));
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

describe("the Bot settings' Tools page", () => {
  it("opens from Advanced settings and reads the Vault entries", async () => {
    space.vaultEntries = [entry()];
    const view = renderPanel();

    // Opening the page is what reads the Vault: the home asks for nothing.
    expect(space.asked).not.toContain("vault_list");

    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-vault-entry="e1"]')?.textContent).toContain(
        "Bastion SSH key",
      ),
    );
    expect(space.asked).toContain("vault_list");
  });
});
