import { describe, expect, it, vi } from "vitest";
import type { Card, Commands } from "@/shared/api";
import {
  BOT_TEMPLATE_CARD_KIND,
  type BotTemplate,
  botTemplateCardReference,
  botTemplateImport,
  buildEditedBotTemplate,
  canShareTemplateNow,
  latestDraftTemplateMessageId,
  parseBotTemplateBytes,
  parseBotTemplateValue,
  serializeBotTemplate,
} from "./botTemplate";

const DIGEST = "a".repeat(64);

function cardOf(input: unknown, extra: Partial<Card> = {}): Card {
  return { kind: BOT_TEMPLATE_CARD_KIND, input, ...extra } as unknown as Card;
}

function reference(overrides: Record<string, unknown> = {}) {
  return {
    mode: "draft",
    summary: {
      name: "Cart",
      description: "Shopping helper.",
      guidelines: 2,
      starter_prompts: 3,
      skills: 1,
      skill_scripts: 2,
      plugins: 1,
      setup_notes: 1,
      soft_warnings: 0,
    },
    file: DIGEST,
    size: 2048,
    excluded_notes: 4,
    excluded_plugins: 2,
    ...overrides,
  };
}

const template: BotTemplate = {
  format: "neha-bot-template",
  version: 1,
  name: "Cart",
  description: "Shopping helper.",
  instructions: "Answer in Chinese.",
  guidelines: ["Prefer Taobao.", "Keep answers short."],
  starter_prompts: ["Compare two headphones."],
  skills: [
    {
      name: "price-check",
      description: "Compare prices.",
      body: "# Price Check",
      references: [{ name: "platforms.md", content: "Taobao" }],
      scripts: [{ name: "parse.py", content: "print('hi')" }],
    },
  ],
  recommended_plugins: [
    { plugin_id: "office", name: "Office", reason: "For sheets." },
    { plugin_id: "github", name: "GitHub", reason: "For repos." },
  ],
  setup_notes: ["Connect email."],
};

describe("botTemplateCardReference", () => {
  it("reads a draft or import reference and defaults omitted exclusion counts", () => {
    expect(botTemplateCardReference(cardOf(reference()))).toEqual({
      mode: "draft",
      summary: {
        name: "Cart",
        description: "Shopping helper.",
        guidelines: 2,
        starter_prompts: 3,
        skills: 1,
        skill_scripts: 2,
        plugins: 1,
        setup_notes: 1,
        soft_warnings: 0,
      },
      file: DIGEST,
      size: 2048,
      excluded_notes: 4,
      excluded_plugins: 2,
    });
    const imported = botTemplateCardReference(
      cardOf(reference({ mode: "import", excluded_notes: undefined, excluded_plugins: undefined })),
    );
    expect(imported?.mode).toBe("import");
    expect(imported?.excluded_notes).toBe(0);
    expect(imported?.excluded_plugins).toBe(0);
  });

  it("rejects malformed references and Cards with other payloads", () => {
    expect(botTemplateCardReference(cardOf(reference({ mode: "published" })))).toBeNull();
    expect(botTemplateCardReference(cardOf(reference({ file: "short" })))).toBeNull();
    expect(botTemplateCardReference(cardOf(reference({ file: "A".repeat(64) })))).toBeNull();
    expect(botTemplateCardReference(cardOf(reference({ size: -1 })))).toBeNull();
    expect(botTemplateCardReference(cardOf(reference({ extra: true })))).toBeNull();
    expect(
      botTemplateCardReference(
        cardOf(reference({ summary: { ...reference().summary, guidelines: 51 } })),
      ),
    ).toBeNull();
    expect(
      botTemplateCardReference(
        cardOf(reference({ summary: { ...reference().summary, name: " " } })),
      ),
    ).toBeNull();
    expect(botTemplateCardReference(cardOf(reference(), { file: "f".repeat(64) }))).toBeNull();
    expect(botTemplateCardReference(cardOf(reference(), { result: { ok: true } }))).toBeNull();
    expect(
      botTemplateCardReference({ kind: "page", input: reference() } as unknown as Card),
    ).toBeNull();
  });

  it("allows an auto-sent curation prompt only on an idle, empty, draft-free Chat", () => {
    expect(canShareTemplateNow({ draft: "", busy: false, hasDraftCard: false })).toBe(true);
    expect(canShareTemplateNow({ draft: "hello", busy: false, hasDraftCard: false })).toBe(false);
    expect(canShareTemplateNow({ draft: "", busy: true, hasDraftCard: false })).toBe(false);
    expect(canShareTemplateNow({ draft: "", busy: false, hasDraftCard: true })).toBe(false);
  });

  it("derives the active draft as the newest draft Card in the stream", () => {
    const draft = cardOf(reference());
    const importCard = cardOf(reference({ mode: "import" }));
    const invalid = cardOf(reference({ file: "nope" }));
    expect(latestDraftTemplateMessageId([])).toBeNull();
    expect(
      latestDraftTemplateMessageId([
        { id: "m1", card: draft },
        { id: "m2", card: importCard },
      ]),
    ).toBe("m1");
    expect(
      latestDraftTemplateMessageId([
        { id: "m1", card: draft },
        { id: "m2", card: invalid },
        { id: "m3", card: draft },
        { id: "m4", card: importCard },
      ]),
    ).toBe("m3");
    expect(latestDraftTemplateMessageId([{ id: "m1", card: importCard }])).toBeNull();
  });
});

describe("template commands", () => {
  it("always sends the plugin selection explicitly, including an empty list", async () => {
    const calls: { name: string; args: Record<string, unknown> }[] = [];
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      calls.push({ name, args });
      return {
        bot: "b1",
        chat: "h1",
        computer: "p1",
        name: "Cart",
        warnings: [],
        enabled_plugins: [],
        skipped_plugins: [],
      };
    });
    const commands = { command } as unknown as Commands;

    await botTemplateImport(commands, { file: DIGEST, plugins: [] });
    await botTemplateImport(commands, { file: DIGEST });
    await botTemplateImport(commands, {
      file: DIGEST,
      name: "Cart Copy",
      computer: "p1",
      plugins: ["office"],
    });

    expect(calls[0]).toEqual({
      name: "bot_template_import",
      args: { file: DIGEST, plugins: [] },
    });
    expect(calls[1]).toEqual({
      name: "bot_template_import",
      args: { file: DIGEST, plugins: [] },
    });
    expect(calls[2]).toEqual({
      name: "bot_template_import",
      args: {
        file: DIGEST,
        name: "Cart Copy",
        computer: "p1",
        plugins: ["office"],
      },
    });
  });
});

describe("template files", () => {
  it("round-trips a template through its serialized bytes", () => {
    const bytes = serializeBotTemplate(template);
    expect(parseBotTemplateBytes(bytes)).toEqual(template);
  });

  it("reads a value with absent optional fields and rejects invalid input", () => {
    expect(
      parseBotTemplateValue({
        format: "neha-bot-template",
        version: 1,
        name: "Minimal",
        description: "",
      }),
    ).toEqual({ format: "neha-bot-template", version: 1, name: "Minimal", description: "" });

    expect(parseBotTemplateValue({ ...template, version: 2 })).toBeNull();
    expect(parseBotTemplateValue({ ...template, format: "other" })).toBeNull();
    expect(parseBotTemplateValue({ ...template, extra: true })).toBeNull();
    expect(parseBotTemplateValue({ ...template, name: " " })).toBeNull();
    expect(parseBotTemplateValue({ ...template, description: null })).toBeNull();
    expect(parseBotTemplateValue({ ...template, instructions: "x".repeat(4097) })).toBeNull();
    expect(parseBotTemplateValue({ ...template, guidelines: ["a", 1] })).toBeNull();
    expect(
      parseBotTemplateValue({
        ...template,
        starter_prompts: ["a", "b", "c", "d"],
      }),
    ).toBeNull();
    expect(
      parseBotTemplateValue({
        ...template,
        skills: [{ name: "s", description: "d", body: "b", scripts: [{ name: "x" }] }],
      }),
    ).toBeNull();
    expect(parseBotTemplateBytes(new Uint8Array([0xff, 0xfe]))).toBeNull();
    expect(parseBotTemplateBytes(new TextEncoder().encode("{not json"))).toBeNull();
  });

  it("builds the edited template with excluded items removed", () => {
    const edited = buildEditedBotTemplate(template, {
      name: "  Cart Copy  ",
      description: "  Clean cart.  ",
      excludedGuidelines: new Set([0]),
      excludedSkills: new Set([0]),
      excludedPlugins: new Set(["office"]),
    });
    expect(edited).toEqual({
      format: "neha-bot-template",
      version: 1,
      name: "Cart Copy",
      description: "Clean cart.",
      instructions: "Answer in Chinese.",
      guidelines: ["Keep answers short."],
      starter_prompts: ["Compare two headphones."],
      recommended_plugins: [{ plugin_id: "github", name: "GitHub", reason: "For repos." }],
      setup_notes: ["Connect email."],
    });
    expect(edited.skills).toBeUndefined();
  });
});
