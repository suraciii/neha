// The adapter the Bot page runtime reads through: the authorized BotShow, its
// owner-only catalogs, and the page's own writes. The page model keeps the
// state; this file only names the commands and accessors it may use.
import {
  type Bot,
  type Commands,
  type Computer,
  computerComputeSupported,
  type InstalledPlugin,
  type McpServer,
  type Model,
  type Rule,
  type Skill,
} from "@/shared/api";
import type { BotPageDeps } from "./botPage";
import type { ChatState } from "./store";

export interface BotPageWiringDeps {
  commands: Commands;
  accountId(): string | null;
  pageBot(): Bot | null;
  updateChat(patch: Partial<ChatState>): void;
  updateSettings(patch: { managing?: boolean; manageError?: unknown }): void;
  updateShell(patch: { models?: Model[] }): void;
  refreshBots(): Promise<boolean>;
}

export function createBotPageDeps(deps: BotPageWiringDeps): BotPageDeps {
  return {
    commands: {
      // The Bot's own answer names its owner, and that decides the reads below.
      async read(id) {
        const shown = await deps.commands.command("bot_show", { bot: id });
        const owner = shown.bot.owner === deps.accountId();
        // A shared reader still needs the server rows behind a Bot identity
        // that its owner configured; the list is visible to every member.
        const showsBotIdentity = (shown.bot.mcp_bot_credentials ?? []).length > 0;
        const [computers, models, rules, memories, users, skills, mcps, packages, capability] =
          await Promise.all([
            owner ? deps.commands.command("computer_list") : Promise.resolve([] as Computer[]),
            owner ? deps.commands.command("model_list") : Promise.resolve([] as Model[]),
            owner ? deps.commands.command("rule_list", { bot: id }) : Promise.resolve([] as Rule[]),
            deps.commands.command("memory_list", { bot: id }),
            deps.commands.command("user_list"),
            owner ? deps.commands.command("skill_list", {}) : Promise.resolve([] as Skill[]),
            owner || showsBotIdentity
              ? deps.commands.command("mcp_list")
              : Promise.resolve([] as McpServer[]),
            owner ? deps.commands.command("plugin_list") : Promise.resolve([] as InstalledPlugin[]),
            owner
              ? deps.commands.command("computer_capabilities").catch(() => null)
              : Promise.resolve(null),
          ]);
        return {
          page: {
            pageBot: shown.bot,
            pageComputer: shown.computer,
            computers,
            models,
            rules,
            pageUsers: users,
            pageSkills: skills,
            pageMcps: mcps,
            pagePackages: packages,
            pageComputeSupported:
              capability !== null ? computerComputeSupported(capability) : false,
          },
          memories,
        };
      },
      readMemories: (id) => deps.commands.command("memory_list", { bot: id }),
      readRules: (id) => deps.commands.command("rule_list", { bot: id }),
      // The page model narrows both halves of its write from the same
      // generated union; the transport's tuple overload cannot prove a generic
      // pair, so the adapter re-enters the checked surface with that pair.
      write: (name, args) => deps.commands.commandWith(name, args),
    },
    pageBot: deps.pageBot,
    viewer: deps.accountId,
    updateChat: deps.updateChat,
    updateSettings: deps.updateSettings,
    updateShell: deps.updateShell,
    refreshBots: () => deps.refreshBots(),
  };
}
