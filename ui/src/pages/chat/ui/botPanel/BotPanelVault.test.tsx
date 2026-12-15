import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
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
      onRename={answer}
      onDescription={answer}
      onInstructions={answer}
      onPicture={answer}
      onPrimaryBot={answer}
      onAccess={() => {}}
      onResponseMode={answer}
      onManagePlugins={() => {}}
      onRequestDelete={() => {}}
      onModel={answer}
      onGrantAdd={() => {}}
      onGrantRemove={() => {}}
      onReadGrantAdd={() => {}}
      onReadGrantRemove={() => {}}
      onWorkingDir={async () => ({ ok: true })}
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
