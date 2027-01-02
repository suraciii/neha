//! The Bot slice of the fake Space: its state, reset, and command answers.

import type { Bot, BotAccess, Chat, CommandResultMap } from "@/shared/api";
import type { FakeContext } from "./context";
import { botUsageOf, searchServer, spaceSkill } from "./fixtures";
import type { FakeSpace } from "./state";

export function botsState() {
  return {
    botDeletes: [] as string[],
    // Bots the Space lists that the page's Chat list does not carry, so a test
    // can open a Bot whose Chat this page has not read yet.
    extraBots: [] as Bot[],
    // The caller's Primary Bot, like the User projection in `bot_list`.
    primaryBot: null as string | null,
    // Whether the Space offered its one initial Bot to this account.
    primaryBotInitialized: false,
    // The Bot updates, in order, with everything the client sent.
    updates: [] as Record<string, unknown>[],
    // The access changes the client sent, in order.
    sharings: [] as { bot: string; access: BotAccess }[],
    // The Bots whose Chat the client opened with `chat_open`, in order.
    chatOpens: [] as string[],
    // The moves and the resets the Space was asked for.
    moves: [] as { bot: string; computer: string }[],
    // The Bots a test created, with what each was asked for.
    creates: [] as {
      name: string;
      computer?: string;
      instructions?: string;
      description?: string;
    }[],
    resets: [] as string[],
    revoked: [] as string[],
  };
}

export function resetBots(space: FakeSpace): void {
  space.bot.name = "Scout";
  space.bot.instructions = null;
  space.bot.description = null;
  delete space.bot.working_dir;
  space.bot.computer = "p1";
  space.bot.full_access = false;
  space.bot.manage_bots = false;
  space.bot.grants = [];
  space.bot.read_grants = [];
  space.bot.thinking = null;
  space.bot.model = null;
  delete space.bot.owner_memory_count;
  delete space.bot.uses_personal_model;
  delete space.bot.mcp_bot_credentials;
  space.bot.response_mode = "mentions";
  space.bot.usage = botUsageOf();
  space.bot.access = { kind: "owner_only" };
  space.otherBot.response_mode = "mentions";
  space.otherBot.instructions = null;
  space.otherBot.description = null;
  delete space.otherBot.working_dir;
  space.otherBot.usage = botUsageOf();
  space.otherBot.access = { kind: "owner_only" };
  space.otherBot.manage_bots = false;
  space.otherBot.computer = "p1";
  delete space.otherBot.owner_memory_count;
  delete space.otherBot.uses_personal_model;
  delete space.otherBot.mcp_bot_credentials;
  space.thirdBot.response_mode = "mentions";
  space.thirdBot.instructions = null;
  space.thirdBot.description = null;
  delete space.thirdBot.working_dir;
  space.thirdBot.usage = botUsageOf();
  space.thirdBot.access = { kind: "owner_only" };
  space.thirdBot.manage_bots = false;
  delete space.thirdBot.owner_memory_count;
  delete space.thirdBot.uses_personal_model;
  delete space.thirdBot.mcp_bot_credentials;
  space.sharedBot.response_mode = "mentions";
  space.sharedBot.usage = botUsageOf();
  space.sharedBot.access = { kind: "named", users: ["u1"] };
  space.sharedBot.name = "Aria";
  space.sharedBot.instructions = null;
  space.sharedBot.description = null;
  delete space.sharedBot.working_dir;
  space.sharedBot.manage_bots = false;
  delete space.sharedBot.owner_memory_count;
  delete space.sharedBot.uses_personal_model;
  delete space.sharedBot.mcp_bot_credentials;
  space.botDeletes = [];
  space.extraBots = [];
  space.bot.mcps = [searchServer.server];
  space.bot.skills = [spaceSkill.id];
  space.otherBot.mcps = [];
  space.otherBot.skills = [];
  space.thirdBot.mcps = [];
  space.thirdBot.skills = [];
  space.updates = [];
  space.sharings = [];
  space.chatOpens = [];
  space.moves = [];
  space.creates = [];
  space.resets = [];
  space.revoked = [];
  space.primaryBot = null;
  space.primaryBotInitialized = false;
}

export function botsCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const {
    space,
    account,
    emit,
    refuseCommand,
    botFor,
    computerFor,
    canUseBot,
    botView,
    derivedWorkspaceDir,
    viewerBot,
    project,
  } = ctx;
  switch (name) {
    case "bot_sharing": {
      // Only the owner changes a Bot's access. The answer is the Bot as its
      // owner sees it, and the record says who may use it from now on.
      const asked = args as { bot: string; access: BotAccess };
      const known = botFor(asked.bot);
      if (known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Bot");
      }
      let access = asked.access;
      if (access.kind === "named") {
        // The owner always may use the Bot, so it is never named; the Space
        // records the Users sorted and without duplicates.
        const users = [...new Set(access.users.filter((id) => id !== known.owner))].sort();
        if (users.length === 0) {
          throw refuseCommand("invalid_argument", "a named access names a User");
        }
        access = { kind: "named", users };
      }
      space.sharings.push({ bot: known.id, access });
      known.access = access;
      emit("neha.bot.access.changed", { bot: known.id, access });
      return { ...viewerBot(known), user: account.id } satisfies CommandResultMap["bot_sharing"];
    }
    case "chat_open": {
      // The caller's own Chat with the Bot: answered as it already is, or
      // created on first open. A Bot the caller may not use does not exist.
      const asked = args as { bot: string };
      const known = botFor(asked.bot);
      if (!canUseBot(known)) {
        throw refuseCommand("not_found", "no such Bot");
      }
      space.chatOpens.push(known.id);
      const held = space.chats.find(
        (entry) => entry.bot === known.id && entry.owner === space.account.id,
      );
      if (held) {
        return {
          chat: project(held),
          user: space.account.id,
          created: false,
        } satisfies CommandResultMap["chat_open"];
      }
      const opened: Chat = {
        id: known.owner === space.account.id ? known.chat : `h-${known.id}-${space.account.id}`,
        owner: space.account.id,
        bot: known.id,
        status: "idle",
        active_run: null,
        plan: null,
      } as unknown as Chat;
      space.chats = [...space.chats, opened];
      emit("neha.chat.created", {
        chat: opened.id,
        owner: space.account.id,
        bot: known.id,
      });
      return {
        chat: project(opened),
        user: space.account.id,
        created: true,
      } satisfies CommandResultMap["chat_open"];
    }
    case "bot_update": {
      // A Space answers with the Bot it now holds, and writes the change to
      // the record, so the page hears about its own write.
      const asked = args as Record<string, unknown> & { bot: string };
      space.updates.push(asked);
      const known = botFor(asked.bot);
      const changed: Record<string, unknown> = {};
      if (typeof asked.name === "string") {
        known.name = asked.name;
        // A rename is its own event, and it names the Bot and its new name.
        // What else changed travels as the Bot's own update.
        emit("neha.bot.renamed", { bot: known.id, name: asked.name });
      }
      if (typeof asked.instructions === "string") {
        known.instructions = asked.instructions;
        changed.instructions = known.instructions;
      }
      if (asked.clear_instructions === true) {
        known.instructions = null;
        changed.instructions = null;
      }
      if (typeof asked.description === "string") {
        known.description = asked.description;
        changed.description = known.description;
      }
      if (asked.clear_description === true) {
        known.description = null;
        changed.clear_description = true;
      }
      if (asked.picture !== undefined) {
        known.picture = asked.picture as Bot["picture"];
        changed.picture = known.picture;
      }
      if (Array.isArray(asked.grants)) {
        known.grants = [...(asked.grants as string[])];
        changed.grants = known.grants;
      }
      if (typeof asked.grant_add === "string" && !known.grants.includes(asked.grant_add)) {
        known.grants = [...known.grants, asked.grant_add].sort();
        changed.grants = known.grants;
      }
      if (typeof asked.grant_remove === "string") {
        known.grants = known.grants.filter((known2) => known2 !== asked.grant_remove);
        changed.grants = known.grants;
      }
      if (
        typeof asked.read_grant_add === "string" &&
        !(known.read_grants ?? []).includes(asked.read_grant_add)
      ) {
        known.read_grants = [...(known.read_grants ?? []), asked.read_grant_add].sort();
        changed.read_grants = known.read_grants;
      }
      if (typeof asked.read_grant_remove === "string") {
        known.read_grants = (known.read_grants ?? []).filter(
          (known2) => known2 !== asked.read_grant_remove,
        );
        changed.read_grants = known.read_grants;
      }
      if (typeof asked.full_access === "boolean") {
        known.full_access = asked.full_access;
        changed.full_access = asked.full_access;
      }
      if ("model" in asked) {
        known.model = (asked.model as string | null) ?? null;
        changed.model = known.model;
      }
      // Back to the Space's default is a field of its own, so an absent
      // Model or level never means it.
      if (asked.reset_model === true) {
        known.model = null;
        changed.model = null;
      }
      if ("thinking" in asked) {
        known.thinking = (asked.thinking as Bot["thinking"]) ?? null;
        changed.thinking = known.thinking;
      }
      if (asked.reset_thinking === true) {
        known.thinking = null;
        changed.thinking = null;
      }
      if (asked.response_mode === "mentions" || asked.response_mode === "all") {
        known.response_mode = asked.response_mode;
        changed.response_mode = asked.response_mode;
      }
      if (Object.keys(changed).length > 0) {
        emit("neha.bot.updated", { bot: known.id, ...changed });
      }
      return { ...botView(known), user: "u1" } satisfies CommandResultMap["bot_update"];
    }
    case "bot_delete": {
      const asked = args as { bot: string };
      const known = botFor(asked.bot);
      space.botDeletes.push(asked.bot);
      space.chats = space.chats.filter((chat) => chat.bot !== asked.bot);
      space.extraBots = space.extraBots.filter((bot) => bot.id !== asked.bot);
      if (space.primaryBot === asked.bot) space.primaryBot = null;
      space.pages = space.pages.filter((page) => page.bot !== asked.bot);
      // A deleted Bot takes its public template link with it; no tombstone is
      // kept for a Bot that no longer exists.
      delete space.templateLinks[asked.bot];
      const groups = space.groups.filter((group) =>
        group.members.some(
          (member) => member.member.kind === "bot" && member.member.id === asked.bot,
        ),
      );
      for (const group of groups) {
        group.members = group.members.filter(
          (member) => member.member.kind !== "bot" || member.member.id !== asked.bot,
        );
        group.deleted_bots = [...(group.deleted_bots ?? []), { bot: asked.bot, name: known.name }];
        emit("neha.group.member_removed", {
          group: group.id,
          member: { kind: "bot", id: asked.bot },
          removed_by: account.id,
        });
      }
      emit("neha.bot.deleted", {
        bot: asked.bot,
        deleted_by: account.id,
        groups: groups.map((group) => group.id),
      });
      return {
        bot: asked.bot,
        deleted: true,
        user: account.id,
      } satisfies CommandResultMap["bot_delete"];
    }
    case "bot_move": {
      const asked = args as { bot: string; computer: string };
      space.moves.push(asked);
      const known = botFor(asked.bot);
      const target = space.computers.find((entry) => entry.id === asked.computer);
      if (!target) throw new Error("the fake Space has no such Computer");
      const from = known.computer;
      known.computer = target.id;
      emit("neha.bot.moved", { bot: known.id, from, to: target.id });
      return {
        bot: botView(known),
        from: { ...computerFor(from) },
        to: { ...target },
      } satisfies CommandResultMap["bot_move"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
