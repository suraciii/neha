import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, VaultEntry } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyStandingWork } from "../../model/standing";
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
      account={space.account}
      boards={[]}
      commands={commands}
      pageEvents={0}
      fileEvents={0}
      bot={space.bot}
      computer={null}
      computers={[]}
      models={[]}
      providers={[]}
      rules={[]}
      memories={{ entries: [], used: {}, limits: {} }}
      users={[]}
      skills={[]}
      mcps={[]}
      status="idle"
      activity={null}
      busy={false}
      error={null}
      onClose={() => {}}
      onRename={() => {}}
      onInstructions={answer}
      onPicture={answer}
      onPrimaryBot={answer}
      onManageBots={answer}
      onAccess={() => {}}
      onResponseMode={answer}
      onManagePlugins={() => {}}
      onRequestDelete={() => {}}
      onModel={answer}
      onGrantAdd={() => {}}
      onGrantRemove={() => {}}
      onReadGrantAdd={() => {}}
      onReadGrantRemove={() => {}}
      onFullAccess={() => {}}
      onMove={() => {}}
      onReset={() => {}}
      onRuleAdd={() => {}}
      onRuleRemove={() => {}}
      onMemoryRemove={() => {}}
      onMemorySave={answer}
      standing={emptyStandingWork()}
      onStandingLoad={() => {}}
      onStandingHistory={() => {}}
      onStandingPause={() => {}}
      onStandingRun={() => {}}
      onStandingRemove={async () => {}}
      onStandingEdit={() => {}}
      notificationBusy={() => false}
      notificationMuted={() => false}
      onNotificationMute={answer}
      groupIds={[]}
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

describe("the Bot panel's Vault tab", () => {
  it("sits after Computer and reads the entries when it opens", async () => {
    space.vaultEntries = [entry()];
    const view = renderPanel();

    const tabs = () =>
      [...view.container.querySelectorAll<HTMLButtonElement>('.bot-panel [role="tab"]')].map(
        (tab) => tab.textContent?.trim(),
      );
    await waitFor(() => expect(tabs()).toHaveLength(7));
    expect(tabs()).toEqual([
      "Activity",
      "Computer",
      "Vault",
      "Info",
      "Rules & memory",
      "Library",
      "Automations",
    ]);
    // Opening the tab is what reads the Vault: a closed panel asks for nothing.
    expect(space.asked).not.toContain("vault_list");

    fireEvent.click(view.container.querySelector('[data-bot-tab="vault"]') as HTMLButtonElement);
    await waitFor(() =>
      expect(view.container.querySelector('[data-vault-entry="e1"]')?.textContent).toContain(
        "Bastion SSH key",
      ),
    );
    expect(space.asked).toContain("vault_list");
  });
});
