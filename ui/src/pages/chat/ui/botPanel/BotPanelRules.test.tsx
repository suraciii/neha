import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Computer, MemoryList, Rule } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyAutomations } from "../../model/automation";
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
      bot={{
        bot,
        computer,
        computers,
        rules: () => options.rules ?? [],
        memories: () => options.memories ?? memories(),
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
        renameBot: async () => true,
        saveBotDescription: async () => true,
        saveBotInstructions: async () => true,
        saveBotPicture: async () => true,
        updateBotAccess: async () => ({ ok: true }),
        setResponseMode: async () => true,
        saveBotModel: async () => true,
        grantFolder: () => {},
        dropGrant: () => {},
        grantReadFolder: () => {},
        dropReadGrant: () => {},
        setFullAccess: () => {},
        moveBotTo: () => {},
        resetWorkspace: () => {},
        removeRules: onRulesRemove,
        saveMemory: async () => true,
        removeMemory: () => {},
        loadAutomations: () => {},
      }}
      nav={{
        initialTab: () => options.initialTab ?? "rules",
        intent: () => null,
        onClose: () => {},
        managePlugins: () => {},
        requestDelete: () => {},
        openApprovals: onOpenApprovals,
      }}
      notifications={{
        muted: () => false,
        busy: () => false,
        change: async () => true,
      }}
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
  it("shows the Bot's saved rules read-only and links to Permissions to edit them", async () => {
    const view = renderPanel({ rules: [savedRule] });
    await waitFor(() => expect(view.container.textContent).toContain("Allow · Run commands"));
    expect(view.container.textContent).toContain("git");
    // Settings → Permissions owns rule creation.
    expect(view.container.querySelector('form[class="bot-form"]')).toBeNull();
    expect(view.container.querySelector('select[name="rule_computer"]')).toBeNull();
    expect(view.container.querySelector('select[name="rule_tool"]')).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage in Approvals" })));
    expect(view.onOpenApprovals).toHaveBeenCalledOnce();
  });

  it("removes a rule from the Bot's list", async () => {
    const view = renderPanel({ rules: [savedRule] });
    await waitFor(() => expect(view.container.textContent).toContain("Allow · Run commands"));
    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: "Remove permission for Scout: Allow · Run commands git · Workstation",
        }),
      ),
    );
    expect(view.onRulesRemove).not.toHaveBeenCalled();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(view.onRulesRemove).toHaveBeenCalledWith(["r1"]));
  });

  it("keeps the memory page's own add form and hides the rules section", () => {
    const view = renderPanel({ initialTab: "memory", memories: memories() });
    expect(view.queryByRole("button", { name: "Manage in Approvals" })).toBeNull();
    expect(view.container.querySelector("form.bot-form")).toBeTruthy();
  });
});
