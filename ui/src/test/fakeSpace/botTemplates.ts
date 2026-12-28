//! The Bot template slice of the fake Space: one public link per Bot, the
//! minimal template files the preview and export answers read, and the commands
//! the UI sends for publishing, reading, and revoking a link.

import type {
  Bot,
  BotTemplateStatusResult,
  BotTemplateSummary,
  CommandResultMap,
  TemplateSecretHit,
} from "@/shared/api";
import type { FakeContext } from "./context";
import { botRegistry } from "./harness";
import type { FakeSpace } from "./state";

export interface FakeTemplateLink {
  // The canonical snapshot digest the link serves.
  file: string;
  // The public address the owner reads back.
  url: string;
  published_at: string;
  updated_at: string;
  revoked_at: string | null;
}

export interface FakeTempChatLink {
  url: string;
  created_at: string;
  expires_at: string;
  used_messages: number;
  max_messages: number;
}

export function botTemplatesState() {
  return {
    // The public template link the Space holds, by Bot. A row with a
    // `revoked_at` is the tombstone a revoked link leaves behind.
    templateLinks: {} as Record<string, FakeTemplateLink>,
    // Active 24-hour temporary Bot chat links, by Bot.
    tempChatLinks: {} as Record<string, FakeTempChatLink>,
    tempChatSeq: 0,
    // The `.neha-bot` JSON text a test registered under its digest, so preview
    // and export answers show the template the test wrote.
    templateFiles: {} as Record<string, string>,
    // The status reads, publishes, revokes, previews, exports, and imports the
    // client sent, in order.
    templateLinkReads: [] as string[],
    templateLinkPublishes: [] as { bot: string; file: string }[],
    templateLinkRevokes: [] as string[],
    templatePreviews: [] as string[],
    templateExports: [] as { bot: string; file?: string }[],
    templateImports: [] as {
      file?: string;
      url?: string;
      name?: string;
      computer?: string;
      plugins?: string[];
    }[],
    // URL-addressed public template links the fake Space answers: the digest
    // whose stored file a preview returns, with optional scan findings.
    templateUrlPreviews: {} as Record<
      string,
      { file: string; hard_blocked?: boolean; warnings?: TemplateSecretHit[] }
    >,
    // The refusal a URL preview or import gives, by URL, before any entry
    // above is read.
    templateUrlErrors: {} as Record<string, { code: string; message: string }>,
    // The next minted public token's number; a republish after a revoke mints
    // a new address, while an update keeps the active one.
    templateLinkSeq: 0,
  };
}

export function resetBotTemplates(space: FakeSpace): void {
  space.templateLinks = {};
  space.tempChatLinks = {};
  space.tempChatSeq = 0;
  space.templateFiles = {};
  space.templateLinkReads = [];
  space.templateLinkPublishes = [];
  space.templateLinkRevokes = [];
  space.templatePreviews = [];
  space.templateExports = [];
  space.templateImports = [];
  space.templateUrlPreviews = {};
  space.templateUrlErrors = {};
  space.templateLinkSeq = 0;
}

function spaceBot(space: FakeSpace, id: string): Bot | undefined {
  if (id === space.bot.id) return space.bot;
  if (id === space.otherBot.id) return space.otherBot;
  if (id === space.thirdBot.id) return space.thirdBot;
  if (id === space.sharedBot.id) return space.sharedBot;
  return space.extraBots.find((known) => known.id === id) ?? botRegistry[id];
}

function now(): string {
  return new Date().toISOString();
}

function summaryOf(text: string | undefined): BotTemplateSummary {
  let value: Record<string, unknown> = {};
  if (text !== undefined) {
    try {
      const parsed = JSON.parse(text) as unknown;
      if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
        value = parsed as Record<string, unknown>;
      }
    } catch {
      // A test that registered malformed text still gets an empty summary.
    }
  }
  const list = (key: string) => (Array.isArray(value[key]) ? (value[key] as unknown[]).length : 0);
  const skills = Array.isArray(value.skills) ? (value.skills as { scripts?: unknown[] }[]) : [];
  return {
    name: typeof value.name === "string" && value.name.trim() !== "" ? value.name : "Template",
    description: typeof value.description === "string" ? value.description : "",
    guidelines: list("guidelines"),
    starter_prompts: list("starter_prompts"),
    skills: list("skills"),
    skill_scripts: skills.reduce(
      (total, skill) => total + (Array.isArray(skill?.scripts) ? skill.scripts.length : 0),
      0,
    ),
    plugins: list("recommended_plugins"),
    setup_notes: list("setup_notes"),
    soft_warnings: 0,
  };
}

function statusOf(space: FakeSpace, bot: string): BotTemplateStatusResult {
  const link = space.templateLinks[bot];
  if (link === undefined) return { bot };
  if (link.revoked_at !== null) {
    return {
      bot,
      published_at: link.published_at,
      updated_at: link.updated_at,
      revoked_at: link.revoked_at,
    };
  }
  return {
    bot,
    url: link.url,
    published_at: link.published_at,
    updated_at: link.updated_at,
    snapshot: link.file,
  };
}

function ownedBot(ctx: FakeContext, bot: string, message = "no such Bot"): Bot {
  const known = spaceBot(ctx.space, bot);
  if (known === undefined || known.owner !== ctx.account.id) {
    throw ctx.refuseCommand("not_found", message);
  }
  return known;
}

function primaryBot(ctx: FakeContext, bot: Bot): boolean {
  return ctx.primaryBotId() === bot.id || bot.primary === true;
}

// Reads the one source a template command names, refusing both, neither, or a
// blank value the way the Space's decoder-facing handlers do.
function templateSourceOf(
  ctx: FakeContext,
  args: { file?: string | null; url?: string | null },
): { file: string } | { url: string } {
  const file = typeof args.file === "string" ? args.file.trim() : "";
  const url = typeof args.url === "string" ? args.url.trim() : "";
  if (file !== "" && url !== "") {
    throw ctx.refuseCommand(
      "invalid_argument",
      "a template request takes either a file or a URL, not both",
    );
  }
  if (file !== "") return { file };
  if (url !== "") return { url };
  throw ctx.refuseCommand("invalid_argument", "a template request needs either a file or a URL");
}

function previewResult(
  space: FakeSpace,
  file: string,
  warnings: TemplateSecretHit[],
  hardBlocked: boolean,
): CommandResultMap["bot_template_preview"] {
  const text = space.templateFiles[file];
  return {
    file,
    size: text?.length ?? 0,
    template: summaryOf(text),
    plugins: [],
    can_install_plugins: false,
    skills_instructions_only: false,
    warnings,
    hard_blocked: hardBlocked,
  };
}

// The refusal a URL-mode command gives before it reads the link's bytes.
function urlErrorOf(ctx: FakeContext, url: string): void {
  const error = ctx.space.templateUrlErrors[url];
  if (error !== undefined) throw ctx.refuseCommand(error.code, error.message);
}

export async function botTemplatesCommand(
  ctx: FakeContext,
  name: string,
  args: unknown,
): Promise<unknown> {
  const { space, emit, refuseCommand } = ctx;
  switch (name) {
    case "bot_template_status": {
      const asked = args as { bot: string };
      space.templateLinkReads.push(asked.bot);
      ownedBot(ctx, asked.bot);
      return statusOf(space, asked.bot);
    }
    case "bot_template_publish": {
      const asked = args as { bot: string; file: string };
      const known = ownedBot(ctx, asked.bot);
      if (primaryBot(ctx, known)) {
        throw refuseCommand("forbidden", "the Primary Bot cannot be shared as a template");
      }
      if (!/^[0-9a-f]{64}$/.test(asked.file)) {
        throw refuseCommand("invalid_argument", "the template file could not be read");
      }
      const existing = space.templateLinks[asked.bot];
      const at = now();
      let link: FakeTemplateLink;
      if (existing !== undefined && existing.revoked_at === null) {
        // An active link keeps its address and published time; only its
        // snapshot and update time move.
        link = { ...existing, file: asked.file, updated_at: at };
      } else {
        space.templateLinkSeq += 1;
        const token = `template-link-${space.templateLinkSeq}`;
        link = {
          file: asked.file,
          url: `https://pages.example/t/${token}`,
          published_at: at,
          updated_at: at,
          revoked_at: null,
        };
      }
      space.templateLinks[asked.bot] = link;
      space.templateLinkPublishes.push({ ...asked });
      emit("neha.bot.template_link_published", {
        bot: asked.bot,
        token_hash: "a".repeat(64),
      });
      return { bot: asked.bot } satisfies CommandResultMap["bot_template_publish"];
    }
    case "bot_template_revoke": {
      const asked = args as { bot: string };
      ownedBot(ctx, asked.bot);
      space.templateLinkRevokes.push(asked.bot);
      const existing = space.templateLinks[asked.bot];
      if (existing === undefined || existing.revoked_at !== null) {
        return { bot: asked.bot, revoked: false } satisfies CommandResultMap["bot_template_revoke"];
      }
      const at = now();
      space.templateLinks[asked.bot] = { ...existing, revoked_at: at, updated_at: at };
      emit("neha.bot.template_link_revoked", { bot: asked.bot });
      return { bot: asked.bot, revoked: true } satisfies CommandResultMap["bot_template_revoke"];
    }
    case "bot_temp_chat_status": {
      const asked = args as { bot: string };
      ownedBot(ctx, asked.bot);
      const active = space.tempChatLinks[asked.bot];
      if (active === undefined) {
        return {
          bot: asked.bot,
          active: false,
          used_messages: 0,
          max_messages: 100,
        } satisfies CommandResultMap["bot_temp_chat_status"];
      }
      return {
        bot: asked.bot,
        active: true,
        url: active.url,
        created_at: active.created_at,
        expires_at: active.expires_at,
        used_messages: active.used_messages,
        max_messages: active.max_messages,
      } satisfies CommandResultMap["bot_temp_chat_status"];
    }
    case "bot_temp_chat_create": {
      const asked = args as { bot: string };
      const known = ownedBot(ctx, asked.bot);
      if (primaryBot(ctx, known)) {
        throw refuseCommand(
          "forbidden",
          "the Primary Bot cannot be shared through a temporary chat link",
        );
      }
      const existing = space.tempChatLinks[asked.bot];
      if (existing !== undefined) {
        return {
          bot: asked.bot,
          active: true,
          url: existing.url,
          created_at: existing.created_at,
          expires_at: existing.expires_at,
          used_messages: existing.used_messages,
          max_messages: existing.max_messages,
        } satisfies CommandResultMap["bot_temp_chat_create"];
      }
      space.tempChatSeq += 1;
      const createdAt = now();
      const expiresAt = new Date(Date.now() + 24 * 60 * 60 * 1000).toISOString();
      const link: FakeTempChatLink = {
        url: `https://pages.example/c/temp-chat-${space.tempChatSeq}`,
        created_at: createdAt,
        expires_at: expiresAt,
        used_messages: 0,
        max_messages: 100,
      };
      space.tempChatLinks[asked.bot] = link;
      return {
        bot: asked.bot,
        active: true,
        url: link.url,
        created_at: link.created_at,
        expires_at: link.expires_at,
        used_messages: link.used_messages,
        max_messages: link.max_messages,
      } satisfies CommandResultMap["bot_temp_chat_create"];
    }
    case "bot_temp_chat_revoke": {
      const asked = args as { bot: string };
      ownedBot(ctx, asked.bot);
      const had = space.tempChatLinks[asked.bot] !== undefined;
      delete space.tempChatLinks[asked.bot];
      return {
        bot: asked.bot,
        revoked: had,
      } satisfies CommandResultMap["bot_temp_chat_revoke"];
    }
    case "bot_template_preview": {
      const source = templateSourceOf(ctx, args as { file?: string | null; url?: string | null });
      if ("file" in source) {
        space.templatePreviews.push(source.file);
        return previewResult(space, source.file, [], false);
      }
      space.templatePreviews.push(source.url);
      urlErrorOf(ctx, source.url);
      const entry = space.templateUrlPreviews[source.url];
      if (entry === undefined) {
        throw refuseCommand("not_found", "This template link is no longer available.");
      }
      return previewResult(space, entry.file, entry.warnings ?? [], entry.hard_blocked === true);
    }
    case "bot_template_export": {
      const asked = args as { bot: string; raw?: boolean; file?: string };
      const known = ownedBot(ctx, asked.bot);
      if (primaryBot(ctx, known)) {
        throw refuseCommand("forbidden", "the Primary Bot cannot be shared as a template");
      }
      if (asked.raw === true) {
        const digest = `f${asked.bot
          .replace(/[^0-9a-f]/gi, "")
          .padEnd(63, "0")
          .slice(0, 63)}`;
        const rawTemplate = {
          format: "neha-bot-template",
          version: 1,
          name: known.name,
          description: known.description ?? "",
          instructions: known.instructions ?? "",
        };
        const text = JSON.stringify(rawTemplate);
        space.templateFiles[digest] = text;
        space.templateExports.push({ bot: asked.bot, file: digest });
        const base =
          known.name.replace(/[^A-Za-z0-9_-]+/g, "-").replace(/^-+|-+$/g, "") || "bot-template";
        return {
          file: digest,
          file_name: `${base}.neha-bot`,
          name: known.name,
          size: text.length,
          warnings: [],
        } satisfies CommandResultMap["bot_template_export"];
      }
      if (asked.file === undefined) {
        throw refuseCommand(
          "not_found",
          "there is no template draft for this Bot; share it as a template first",
        );
      }
      space.templateExports.push({ bot: asked.bot, file: asked.file });
      const text = space.templateFiles[asked.file];
      const summary = summaryOf(text);
      const base =
        summary.name.replace(/[^A-Za-z0-9_-]+/g, "-").replace(/^-+|-+$/g, "") || "bot-template";
      return {
        file: asked.file,
        file_name: `${base}.neha-bot`,
        name: summary.name,
        size: text?.length ?? 0,
        warnings: [],
      } satisfies CommandResultMap["bot_template_export"];
    }
    case "bot_template_import": {
      const asked = args as {
        file?: string | null;
        url?: string | null;
        name?: string;
        computer?: string;
        plugins?: string[];
      };
      const source = templateSourceOf(ctx, asked);
      space.templateImports.push({
        ...(("file" in source ? { file: source.file } : { url: source.url }) as
          | { file: string }
          | { url: string }),
        ...(asked.name === undefined ? {} : { name: asked.name }),
        ...(asked.computer === undefined ? {} : { computer: asked.computer }),
        ...(asked.plugins === undefined ? {} : { plugins: asked.plugins }),
      });
      let digest: string;
      if ("file" in source) {
        digest = source.file;
      } else {
        urlErrorOf(ctx, source.url);
        const entry = space.templateUrlPreviews[source.url];
        if (entry === undefined) {
          throw refuseCommand("not_found", "This template link is no longer available.");
        }
        if (entry.hard_blocked === true) {
          const paths = [
            ...new Set(
              (entry.warnings ?? [])
                .filter((hit) => hit.severity !== "soft_warning")
                .map((hit) => hit.path),
            ),
          ];
          throw refuseCommand(
            "invalid_argument",
            `the template carries credentials at ${paths.length > 0 ? paths.join(", ") : "a field"}`,
          );
        }
        digest = entry.file;
      }
      const summary = summaryOf(space.templateFiles[digest]);
      const created = (await ctx.command("bot_create", {
        name: asked.name?.trim() || summary.name,
        ...(asked.computer === undefined ? {} : { computer: asked.computer }),
        ...(summary.description === "" ? {} : { description: summary.description }),
      })) as CommandResultMap["bot_create"];
      return {
        bot: created.bot.id,
        chat: created.chat.id,
        computer: created.computer.id,
        name: created.bot.name,
        warnings: [],
        enabled_plugins: [],
        skipped_plugins: [],
      } satisfies CommandResultMap["bot_template_import"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
