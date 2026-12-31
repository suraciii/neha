import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, Model, Provider, Rule } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { createFakeSpace } from "@/test/fakeSpace";
import { stubApi } from "@/test/view";
import { emptyAutomations } from "../../model/automation";
import { createBotPage } from "../../model/botPage";
import { createBotPageDeps } from "../../model/botPageWiring";
import { emptyChatState } from "../../model/store";
import BotPanel from "../BotPanel";

function askRule(overrides: Partial<Rule> = {}): Rule {
  return {
    rule: "rule1",
    bot: "b1",
    user: "u1",
    seq: "1",
    effect: "ask",
    tool: "shell",
    command_prefix: "git",
    path_prefix: null,
    screen: false,
    ...overrides,
  };
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
});

describe("BotPanel Rules slice", () => {
  it("keeps two servers' rules for the same tool apart", async () => {
    const { space, createCommands } = createFakeSpace();
    space.rules = [
      askRule({ rule: "rule1", tool: "search", command_prefix: null, server: "s1" }),
      askRule({ rule: "rule2", tool: "search", command_prefix: null, server: "s2" }),
    ];
    stubApi({ space });
    const typedCommands = createCommands() as unknown as Commands;

    const [chatState, setChatState] = createStore(emptyChatState());
    const [managing, setManaging] = createSignal(false);
    const [manageError, setManageError] = createSignal<unknown>(null);
    const [models, setModels] = createSignal<Model[]>(space.models);
    const [providers] = createSignal<Provider[]>(space.providers);

    const page = createBotPage(
      createBotPageDeps({
        commands: typedCommands,
        accountId: () => space.account.id,
        pageBot: () => chatState.pageBot,
        updateChat: (patch) => setChatState((draft) => Object.assign(draft, patch)),
        updateSettings: (patch) => {
          if ("managing" in patch && patch.managing !== undefined) setManaging(patch.managing);
          if ("manageError" in patch) setManageError(patch.manageError);
        },
        updateShell: (patch) => {
          if (patch.models !== undefined) setModels(patch.models);
        },
        refreshBots: async () => true,
      }),
    );

    const view = render(() => (
      <BotPanel
        bot={{
          bot: () => chatState.pageBot,
          computer: () => chatState.pageComputer,
          computers: () => chatState.computers,
          rules: () => chatState.rules,
          memories: () => chatState.memories,
          users: () => chatState.pageUsers,
          skills: () => chatState.pageSkills,
          mcps: () => chatState.pageMcps,
          packages: () => chatState.pagePackages,
          computeSupported: () => chatState.pageComputeSupported,
          standing: () => emptyAutomations(),
          status: () => "idle",
          activity: () => null,
          busy: managing,
          error: () => (manageError() ? messageFor(manageError()) : null),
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
          commands: typedCommands,
          models,
          providers,
          deploymentCredit: () => undefined,
          billingUrl: () => undefined,
          allowPersonalProviders: () => undefined,
          vendors: () => undefined,
          publicPagesEnabled: () => undefined,
          tempChatEnabled: () => undefined,
          templateLink: () => null,
          channelsEnabled: () => undefined,
          settingsOpen: () => false,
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
          removeRules: (rules) => page.removeRules(rules),
          saveMemory: async () => true,
          removeMemory: () => {},
          loadAutomations: () => {},
        }}
        nav={{
          initialTab: () => "rules",
          intent: () => null,
          onClose: () => {},
          managePlugins: () => {},
          requestDelete: () => {},
        }}
        notifications={{
          muted: () => false,
          busy: () => false,
          change: async () => true,
        }}
      />
    ));

    await page.selectPageBot(space.bot);
    const section = await waitFor(() => view.getByRole("region", { name: "Approval rules" }));

    expect(within(section).getByText("Ask first · Search · search")).toBeTruthy();
    expect(within(section).getByText("Ask first · Reports · search")).toBeTruthy();
    const removeSearch = within(section).getByRole("button", {
      name: "Remove permission for Scout: Ask first · Search · search",
    });
    const removeReports = within(section).getByRole("button", {
      name: "Remove permission for Scout: Ask first · Reports · search",
    });
    expect(removeSearch).toBeTruthy();
    expect(removeReports).toBeTruthy();

    flush(() => fireEvent.click(removeReports));
    expect(space.ruleRemoves).toEqual([]);
    flush(() => fireEvent.click(within(section).getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule2"]));
  });
});
