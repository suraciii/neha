import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Computer, MemoryList, Rule } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyStandingWork } from "../../model/standing";
import BotPanel from "../BotPanel";

const memories = (): MemoryList => ({ entries: [], used: {}, limits: {} });

const localBot = { ...space.bot, computer: space.computer.id } as Bot;

interface PanelOptions {
  bot?: Bot;
  computers?: Computer[];
  memories?: MemoryList;
  rules?: Rule[];
  initialTab?: "rules" | "memory";
  onRulesRemove?: (rules: string[]) => unknown;
  onOpenApprovals?: () => void;
}

function renderPanel(options: PanelOptions = {}) {
  const commands = new FakeCommands() as unknown as Commands;
  const [bot] = createSignal(options.bot ?? localBot);
  const [computers] = createSignal(options.computers ?? [space.computer]);
  const computer = () => computers().find((known) => known.id === bot().computer) ?? null;
  const onRulesRemove = vi.fn(options.onRulesRemove ?? (async () => {}));
  const onOpenApprovals = vi.fn(options.onOpenApprovals ?? (() => {}));
  const view = render(() => (
    <BotPanel
      initialTab={options.initialTab ?? "rules"}
      account={space.account}
      boards={[]}
      commands={commands}
      bot={bot()}
      computer={computer()}
      computers={computers()}
      models={[]}
      providers={[]}
      rules={options.rules ?? []}
      memories={options.memories ?? memories()}
      users={[]}
      skills={[]}
      mcps={[]}
      status="idle"
      activity={null}
      busy={false}
      error={null}
      onClose={() => {}}
      onRename={async () => true}
      onDescription={async () => true}
      onInstructions={async () => true}
      onPicture={async () => true}
      onAccess={() => {}}
      onResponseMode={async () => true}
      onManagePlugins={() => {}}
      onRequestDelete={() => {}}
      onModel={async () => true}
      onGrantAdd={() => {}}
      onGrantRemove={() => {}}
      onReadGrantAdd={() => {}}
      onReadGrantRemove={() => {}}
      onFullAccess={() => {}}
      onMove={() => {}}
      onReset={() => {}}
      onRuleAdd={async () => {}}
      onRulesRemove={onRulesRemove}
      onMemoryRemove={() => {}}
      onMemorySave={async () => true}
      onOpenApprovals={onOpenApprovals}
      standing={emptyStandingWork()}
      onStandingLoad={() => {}}
      onStandingHistory={() => {}}
      onStandingPause={() => {}}
      onStandingRun={() => {}}
      onStandingRemove={async () => {}}
      onStandingEdit={() => {}}
      notificationBusy={() => false}
      notificationMuted={() => false}
      onNotificationMute={async () => true}
      groupIds={[]}
    />
  ));
  return Object.assign(view, { onRulesRemove, onOpenApprovals });
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => {
  setLocale("en-US");
  space.reset();
});
afterEach(cleanup);

const savedRule: Rule = {
  rule: "r1",
  bot: "b1",
  user: "u1",
  effect: "allow",
  tool: "shell",
  command_prefix: "git",
  path_prefix: null,
  screen: false,
  seq: "1",
};

describe("the Bot's rules page", () => {
  it("shows the Bot's saved rules read-only and links to Approvals to edit them", async () => {
    const view = renderPanel({ rules: [savedRule] });
    await waitFor(() =>
      expect(view.container.querySelector(".row__name")?.textContent).toBe("Shell command · git"),
    );
    expect(view.container.querySelector(".badge")?.textContent).toBe("Allow");
    expect(view.container.querySelector(".chip--allow")).toBeNull();
    // Rule creation moved to Settings → Approvals.
    expect(view.container.querySelector('form[class="bot-form"]')).toBeNull();
    expect(view.container.querySelector('select[name="rule_computer"]')).toBeNull();
    expect(view.container.querySelector('select[name="rule_tool"]')).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage in Approvals" })));
    expect(view.onOpenApprovals).toHaveBeenCalledOnce();
  });

  it("removes a rule from the Bot's list", async () => {
    const view = renderPanel({ rules: [savedRule] });
    await waitFor(() => expect(view.getByText("Shell command · git")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        view.getByRole("button", { name: "Remove the rule for Shell command · git" }),
      ),
    );
    await waitFor(() => expect(view.onRulesRemove).toHaveBeenCalledWith(["r1"]));
  });

  it("keeps the memory page's own add form and hides the rules section", () => {
    const view = renderPanel({ initialTab: "memory", memories: memories() });
    expect(view.queryByRole("button", { name: "Manage in Approvals" })).toBeNull();
    expect(view.container.querySelector("form.bot-form")).toBeTruthy();
  });
});
