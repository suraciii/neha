import { describe, expect, it, vi } from "vitest";
import type { Card, Commands } from "@/shared/api";
import { ApiError } from "@/shared/http";
import {
  BOT_TEMPLATE_CARD_KIND,
  type BotTemplate,
  botTemplateCardReference,
  botTemplateImport,
  botTemplatePublish,
  botTemplateRevoke,
  botTemplateStatus,
  botTemplateUrlError,
  buildEditedBotTemplate,
  canShareTemplateNow,
  deriveBotTemplateCardState,
  latestDraftTemplateIsPublished,
  latestDraftTemplateIsRevoked,
  latestDraftTemplateMessageId,
  parseBotTemplateBytes,
  parseBotTemplateValue,
  previewBotTemplate,
  serializeBotTemplate,
  templateLinkIsActive,
  templateLinkIsRevoked,
  templateLinkKind,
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

  it("sends one explicit preview source and keeps the string form as a file", async () => {
    const calls: { name: string; args: Record<string, unknown> }[] = [];
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      calls.push({ name, args });
      return { file: DIGEST };
    });
    const commands = { command } as unknown as Commands;
    const url = "https://pages.example/t/token-1";

    await previewBotTemplate(commands, DIGEST);
    await previewBotTemplate(commands, { file: DIGEST });
    await previewBotTemplate(commands, { url });

    expect(calls).toEqual([
      { name: "bot_template_preview", args: { file: DIGEST } },
      { name: "bot_template_preview", args: { file: DIGEST } },
      { name: "bot_template_preview", args: { url } },
    ]);
  });

  it("sends an explicit url in an import payload", async () => {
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

    await botTemplateImport(commands, {
      url: "https://pages.example/t/token-1",
      name: "Cart Copy",
      plugins: [],
    });

    expect(calls[0]).toEqual({
      name: "bot_template_import",
      args: {
        url: "https://pages.example/t/token-1",
        name: "Cart Copy",
        plugins: [],
      },
    });
  });
});

describe("URL preview failures", () => {
  it("maps a gone link, sanitized template refusals, and every other failure", () => {
    expect(botTemplateUrlError(new ApiError(404, "not_found", "gone"))).toEqual({
      kind: "unavailable",
    });
    expect(
      botTemplateUrlError(
        new ApiError(400, "invalid_argument", "the template carries credentials at guidelines[0]"),
      ),
    ).toEqual({
      kind: "invalid",
      message: "the template carries credentials at guidelines[0]",
    });
    expect(
      botTemplateUrlError(
        new ApiError(400, "invalid_argument", "the template is not valid: name is required"),
      ),
    ).toEqual({ kind: "invalid", message: "the template is not valid: name is required" });
    expect(
      botTemplateUrlError(
        new ApiError(
          400,
          "invalid_argument",
          "This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.",
        ),
      ),
    ).toEqual({ kind: "unreachable" });
    expect(botTemplateUrlError(new ApiError(403, "forbidden", "no"))).toEqual({
      kind: "unreachable",
    });
    expect(botTemplateUrlError(new Error("offline"))).toEqual({ kind: "unreachable" });
  });
});

describe("public template link state", () => {
  const terminal = {
    mode: "draft" as const,
    summary: reference().summary,
    file: DIGEST,
    size: 2048,
    excluded_notes: 0,
    excluded_plugins: 0,
  };
  const active = {
    bot: "b1",
    url: "https://pages.example/t/token-1",
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-02T03:04:00.000Z",
    snapshot: DIGEST,
  };
  const otherSnapshot = { ...active, snapshot: "b".repeat(64) };
  const revoked = {
    bot: "b1",
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-03T03:04:00.000Z",
    revoked_at: "2026-01-03T03:04:00.000Z",
  };
  const never = { bot: "b1" };

  it("classifies status answers into active, revoked, never-published, and unknown", () => {
    expect(templateLinkKind(active)).toBe("active");
    expect(templateLinkKind(revoked)).toBe("revoked");
    expect(templateLinkKind(never)).toBe("none");
    expect(templateLinkKind(undefined)).toBe("unknown");
    expect(templateLinkKind(null)).toBe("unknown");
    expect(templateLinkIsActive(active)).toBe(true);
    expect(templateLinkIsRevoked(revoked)).toBe(true);
    expect(templateLinkIsActive(revoked)).toBe(false);
    expect(templateLinkIsRevoked(active)).toBe(false);
  });

  it("derives the Card state from the shared status, ownership, and serving flag", () => {
    const base = {
      reference: terminal,
      latest: true,
      publicPagesEnabled: true,
      owned: true,
    };
    expect(deriveBotTemplateCardState({ ...base, link: never })).toEqual({
      status: "draft",
      action: "publish",
    });
    expect(deriveBotTemplateCardState({ ...base, link: active })).toEqual({
      status: "published",
      action: "download",
    });
    expect(deriveBotTemplateCardState({ ...base, link: otherSnapshot })).toEqual({
      status: "draft",
      action: "update",
    });
    expect(deriveBotTemplateCardState({ ...base, link: revoked })).toEqual({
      status: "revoked",
      action: "download",
    });
    // A draft staged before revocation stays revoked, while a fresh draft
    // staged after revoked_at becomes an actionable draft ready to publish.
    expect(
      deriveBotTemplateCardState({
        ...base,
        link: revoked,
        messageAt: "2026-01-03T02:00:00.000Z",
      }),
    ).toEqual({ status: "revoked", action: "download" });
    expect(
      deriveBotTemplateCardState({
        ...base,
        link: revoked,
        messageAt: "2026-01-03T04:00:00.000Z",
      }),
    ).toEqual({ status: "draft", action: "publish" });
    // A Local or non-serving Space, another reader, a missing status, and an
    // older draft keep the PR1 reading whatever the link says.
    for (const fallback of [
      { ...base, publicPagesEnabled: false, link: active },
      { ...base, owned: false, link: active },
      { ...base, link: undefined },
      { ...base, latest: false, link: active },
    ]) {
      expect(deriveBotTemplateCardState(fallback)).toEqual({
        status: fallback.latest === false ? "replaced" : "draft",
        action: "download",
      });
    }
    expect(
      deriveBotTemplateCardState({
        ...base,
        reference: { ...terminal, mode: "import" },
        link: active,
      }),
    ).toEqual({ status: "import", action: "download" });
  });

  it("treats only a published newest draft as free to re-curate", () => {
    const draft = { id: "m1", card: cardOf(reference({ file: DIGEST })) };
    const newer = { id: "m2", card: cardOf(reference({ file: "b".repeat(64) })) };
    const base = { publicPagesEnabled: true, link: active };
    expect(latestDraftTemplateIsPublished({ ...base, messages: [draft] })).toBe(true);
    expect(
      latestDraftTemplateIsPublished({ ...base, publicPagesEnabled: false, messages: [draft] }),
    ).toBe(false);
    expect(
      latestDraftTemplateIsPublished({ ...base, link: otherSnapshot, messages: [draft] }),
    ).toBe(false);
    expect(latestDraftTemplateIsPublished({ ...base, link: revoked, messages: [draft] })).toBe(
      false,
    );
    expect(latestDraftTemplateIsPublished({ ...base, link: undefined, messages: [draft] })).toBe(
      false,
    );
    // The newest draft decides: a newer unpublished draft blocks even while an
    // older draft matches the live snapshot.
    expect(latestDraftTemplateIsPublished({ ...base, messages: [draft, newer] })).toBe(false);
    // An import Card is not a draft and never takes part in the rule.
    expect(
      latestDraftTemplateIsPublished({
        ...base,
        messages: [{ id: "m3", card: cardOf(reference({ mode: "import" })) }],
      }),
    ).toBe(false);

    // A pre-revoke newest draft is settled and allows "Prepare new copy" to
    // trigger a fresh curation, while a post-revoke draft protects itself.
    const preRevoke = {
      id: "m4",
      at: "2026-01-03T02:00:00.000Z",
      card: cardOf(reference({ file: DIGEST })),
    };
    const postRevoke = {
      id: "m5",
      at: "2026-01-03T04:00:00.000Z",
      card: cardOf(reference({ file: "b".repeat(64) })),
    };
    expect(
      latestDraftTemplateIsRevoked({
        publicPagesEnabled: true,
        link: revoked,
        messages: [preRevoke],
      }),
    ).toBe(true);
    expect(
      latestDraftTemplateIsRevoked({
        publicPagesEnabled: true,
        link: revoked,
        messages: [preRevoke, postRevoke],
      }),
    ).toBe(false);
    expect(
      latestDraftTemplateIsRevoked({
        publicPagesEnabled: true,
        link: active,
        messages: [preRevoke],
      }),
    ).toBe(false);
  });
});

describe("public template link commands", () => {
  it("sends explicit publish, status, and revoke payloads", async () => {
    const calls: { name: string; args: Record<string, unknown> }[] = [];
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      calls.push({ name, args });
      if (name === "bot_template_publish") return { bot: "b1" };
      if (name === "bot_template_status") return { bot: "b1" };
      return { bot: "b1", revoked: true };
    });
    const commands = { command } as unknown as Commands;

    await botTemplatePublish(commands, { bot: "b1", file: DIGEST });
    await botTemplateStatus(commands, { bot: "b1" });
    await botTemplateRevoke(commands, { bot: "b1" });

    expect(calls).toEqual([
      { name: "bot_template_publish", args: { bot: "b1", file: DIGEST } },
      { name: "bot_template_status", args: { bot: "b1" } },
      { name: "bot_template_revoke", args: { bot: "b1" } },
    ]);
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
