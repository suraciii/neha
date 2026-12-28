import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { Card } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { catalogs, loadAllCatalogs, setLocale } from "@/shared/i18n";
import {
  deriveSkillSaveCards,
  SKILL_SAVE_CARD_KIND,
  type SkillSaveCardReference,
  skillSaveCardHeading,
  skillSaveCardReference,
  skillSaveErrorCode,
  skillSaveExternalHint,
  skillSaveSavedLine,
  skillSaveScriptsLine,
  skillSaveTerminalLine,
} from "./skillSave";

const DRAFT = "a".repeat(64);
const OTHER_DRAFT = "b".repeat(64);
const SNAPSHOT = "c".repeat(64);
const OTHER_SNAPSHOT = "d".repeat(64);

function reference(overrides: Record<string, unknown> = {}) {
  return {
    state: "pending",
    draft: DRAFT,
    name: "weekly-report",
    title: "Weekly report",
    description: "Write the weekly status report from the named docs.",
    summary_steps: ["Collect the docs.", "Draft one page.", "Send it."],
    scope: "bot",
    script_names: [],
    reasons: ["external_content"],
    updated: false,
    ...overrides,
  };
}

function savedReference(overrides: Record<string, unknown> = {}) {
  return reference({
    state: "saved",
    skill: "skill-1",
    snapshot: SNAPSHOT,
    reasons: [],
    ...overrides,
  });
}

function copyReference(overrides: Partial<SkillSaveCardReference> = {}): SkillSaveCardReference {
  return {
    state: "pending",
    draft: DRAFT,
    name: "weekly-report",
    title: "Weekly report",
    description: "Write the weekly status report from the named docs.",
    summary_steps: ["Collect the docs.", "Draft one page.", "Send it."],
    scope: "bot",
    script_names: [],
    reasons: ["external_content"],
    skill: null,
    updated: false,
    snapshot: null,
    ...overrides,
  };
}

function cardOf(input: unknown, extra: Partial<Card> = {}): Card {
  return { kind: SKILL_SAVE_CARD_KIND, input, ...extra } as unknown as Card;
}

function row(id: string, input: unknown) {
  return { id, card: cardOf(input) };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  flush(() => setLocale("en-US"));
});

describe("skillSaveCardReference", () => {
  it("reads a pending reference and normalizes omitted fields", () => {
    const referenceCard = reference({
      summary_steps: undefined,
      script_names: undefined,
      reasons: ["external_content"],
      updated: undefined,
    });
    expect(skillSaveCardReference(cardOf(referenceCard))).toEqual({
      state: "pending",
      draft: DRAFT,
      name: "weekly-report",
      title: "Weekly report",
      description: "Write the weekly status report from the named docs.",
      summary_steps: [],
      scope: "bot",
      script_names: [],
      reasons: ["external_content"],
      skill: null,
      updated: false,
      snapshot: null,
    });
  });

  it("reads a pending Space draft with scripts and its reasons", () => {
    const parsed = skillSaveCardReference(
      cardOf(
        reference({
          scope: "space",
          script_names: ["collect.sh", "parse.py"],
          reasons: ["scripts", "space"],
          updated: true,
        }),
      ),
    );
    expect(parsed).toMatchObject({
      state: "pending",
      scope: "space",
      script_names: ["collect.sh", "parse.py"],
      reasons: ["scripts", "space"],
      updated: true,
    });
  });

  it("reads saved, undone, dismissed, and replaced references", () => {
    const saved = skillSaveCardReference(cardOf(savedReference({ updated: true })));
    expect(saved).toMatchObject({
      state: "saved",
      skill: "skill-1",
      snapshot: SNAPSHOT,
      updated: true,
    });
    const undone = skillSaveCardReference(
      cardOf(savedReference({ state: "undone", snapshot: undefined, reasons: [] })),
    );
    expect(undone).toMatchObject({ state: "undone", skill: "skill-1", snapshot: null });
    const dismissed = skillSaveCardReference(
      cardOf(reference({ state: "dismissed", reasons: [] })),
    );
    expect(dismissed).toMatchObject({ state: "dismissed", skill: null, snapshot: null });
    const replaced = skillSaveCardReference(cardOf(reference({ state: "replaced", reasons: [] })));
    expect(replaced).toMatchObject({ state: "replaced", skill: null, snapshot: null });
  });

  it("rejects Cards with another payload or an unknown input field", () => {
    expect(skillSaveCardReference(null)).toBeNull();
    expect(skillSaveCardReference(undefined)).toBeNull();
    expect(skillSaveCardReference(cardOf(reference(), { file: "file-1" }))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference(), { result: { ok: true } }))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference(), { csp: "default-src 'none'" }))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference(), { server: "mcp-1" }))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference(), { question: "q-1" }))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference(), { permissions: ["clipboard"] }))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference(), { permissions: [] }))).toBeNull();
    expect(skillSaveCardReference(cardOf({ ...reference(), extra: true }))).toBeNull();
    expect(skillSaveCardReference(cardOf(null))).toBeNull();
    expect(skillSaveCardReference({ kind: "bot_template", input: reference() } as Card)).toBeNull();
  });

  it("rejects malformed digests, names, text, lists, and reasons", () => {
    expect(skillSaveCardReference(cardOf(reference({ draft: "short" })))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ draft: "A".repeat(64) })))).toBeNull();
    for (const name of ["Weekly", "-weekly", "weekly-", "week--ly", "x".repeat(65), ""]) {
      expect(skillSaveCardReference(cardOf(reference({ name }))), name).toBeNull();
    }
    expect(skillSaveCardReference(cardOf(reference({ title: " " })))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ title: "x".repeat(81) })))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ title: "line\nbreak" })))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ description: "" })))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ description: "x".repeat(1025) })))).toBeNull();
    expect(
      skillSaveCardReference(cardOf(reference({ summary_steps: ["1", "2", "3", "4", "5", "6"] }))),
    ).toBeNull();
    expect(
      skillSaveCardReference(cardOf(reference({ summary_steps: ["x".repeat(121)] }))),
    ).toBeNull();
    expect(
      skillSaveCardReference(
        cardOf(reference({ script_names: Array.from({ length: 17 }, (_, i) => `s${i}.sh`) })),
      ),
    ).toBeNull();
    for (const script of ["../x", "a/b", ".hidden", "trailing.", ""]) {
      expect(
        skillSaveCardReference(cardOf(reference({ script_names: [script] }))),
        script,
      ).toBeNull();
    }
    expect(
      skillSaveCardReference(cardOf(reference({ script_names: ["run.sh", "run.sh"] }))),
    ).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ reasons: ["unknown"] })))).toBeNull();
    expect(
      skillSaveCardReference(
        cardOf(reference({ reasons: ["scripts", "scripts"], script_names: ["run.sh"] })),
      ),
    ).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ scope: "team" })))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ updated: "yes" })))).toBeNull();
    expect(skillSaveCardReference(cardOf(savedReference({ skill: null })))).toBeNull();
  });

  it("enforces the state rules", () => {
    expect(skillSaveCardReference(cardOf(reference({ reasons: [] })))).toBeNull();
    expect(
      skillSaveCardReference(cardOf(reference({ script_names: ["run.sh"], reasons: ["space"] }))),
    ).toBeNull();
    expect(
      skillSaveCardReference(cardOf(reference({ scope: "space", reasons: ["scripts"] }))),
    ).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ skill: "skill-1" })))).toBeNull();
    expect(skillSaveCardReference(cardOf(reference({ snapshot: SNAPSHOT })))).toBeNull();
    expect(skillSaveCardReference(cardOf(savedReference({ skill: undefined })))).toBeNull();
    expect(skillSaveCardReference(cardOf(savedReference({ snapshot: undefined })))).toBeNull();
    expect(skillSaveCardReference(cardOf(savedReference({ snapshot: "short" })))).toBeNull();
    expect(
      skillSaveCardReference(cardOf(savedReference({ state: "undone", skill: undefined }))),
    ).toBeNull();
    expect(
      skillSaveCardReference(cardOf(savedReference({ state: "undone", snapshot: OTHER_SNAPSHOT }))),
    ).toBeNull();
    for (const state of ["replaced", "dismissed"]) {
      expect(
        skillSaveCardReference(cardOf(reference({ state, reasons: [], updated: true }))),
        state,
      ).toBeNull();
      expect(
        skillSaveCardReference(cardOf(reference({ state, reasons: [], skill: "skill-1" }))),
        state,
      ).toBeNull();
      expect(
        skillSaveCardReference(cardOf(reference({ state, reasons: [], snapshot: OTHER_SNAPSHOT }))),
        state,
      ).toBeNull();
    }
  });
});

describe("deriveSkillSaveCards", () => {
  it("freezes a pending Card to its later saved state and hides the saved Card", () => {
    const pending = reference({ title: "Weekly report" });
    const saved = savedReference({ title: "Weekly report, edited", updated: true });
    const views = deriveSkillSaveCards([row("m1", pending), row("m2", saved)]);
    expect(views.get("m1")).toMatchObject({
      state: "saved",
      hidden: false,
      reference: {
        title: "Weekly report, edited",
        skill: "skill-1",
        snapshot: SNAPSHOT,
        updated: true,
      },
    });
    expect(views.get("m2")).toMatchObject({ state: "saved", hidden: true });
  });

  it("takes the latest state of one draft and freezes the pending Card to it", () => {
    const pending = reference();
    const saved = savedReference({ updated: true });
    const undone = savedReference({ state: "undone", snapshot: undefined, updated: true });
    const views = deriveSkillSaveCards([row("m1", pending), row("m2", saved), row("m3", undone)]);
    expect(views.get("m1")?.state).toBe("undone");
    expect(views.get("m1")?.hidden).toBe(false);
    expect(views.get("m2")?.hidden).toBe(true);
    expect(views.get("m3")?.hidden).toBe(true);
  });

  it("freezes a quiet saved Card to a later undo and hides the undone Card", () => {
    const saved = savedReference();
    const undone = savedReference({ state: "undone", snapshot: undefined });
    const views = deriveSkillSaveCards([row("m1", saved), row("m2", undone)]);
    expect(views.get("m1")).toMatchObject({ state: "undone", hidden: false });
    expect(views.get("m2")?.hidden).toBe(true);
  });

  it("reads an older pending Card as replaced by a newer pending Card of the same name", () => {
    const older = reference({ draft: DRAFT });
    const newer = reference({ draft: OTHER_DRAFT, title: "Second try" });
    const views = deriveSkillSaveCards([row("m1", older), row("m2", newer)]);
    expect(views.get("m1")).toMatchObject({ state: "replaced", hidden: false });
    expect(views.get("m2")).toMatchObject({ state: "pending", hidden: false });
    expect(views.get("m2")?.reference.title).toBe("Second try");
  });

  it("hides the Space's replaced Card and keeps the pending Card's place", () => {
    const older = reference({ draft: DRAFT });
    const replaced = reference({ state: "replaced", draft: DRAFT, reasons: [] });
    const newer = reference({ draft: OTHER_DRAFT });
    const views = deriveSkillSaveCards([row("m1", older), row("m2", replaced), row("m3", newer)]);
    expect(views.get("m1")).toMatchObject({ state: "replaced", hidden: false });
    expect(views.get("m2")?.hidden).toBe(true);
    expect(views.get("m3")).toMatchObject({ state: "pending", hidden: false });
  });

  it("keeps an older saved Card saved when a new draft under the same name starts", () => {
    const saved = savedReference();
    const newer = reference({ draft: OTHER_DRAFT });
    const views = deriveSkillSaveCards([row("m1", saved), row("m2", newer)]);
    expect(views.get("m1")?.state).toBe("saved");
    expect(views.get("m2")?.state).toBe("pending");
  });

  it("keeps Cards of different names and different drafts independent", () => {
    const first = reference({ name: "weekly-report", draft: DRAFT });
    const second = reference({ name: "standup-notes", draft: OTHER_DRAFT });
    const views = deriveSkillSaveCards([row("m1", first), row("m2", second)]);
    expect(views.get("m1")?.state).toBe("pending");
    expect(views.get("m2")?.state).toBe("pending");
  });

  it("keeps a saved Card visible when it has no pending Card before it", () => {
    const views = deriveSkillSaveCards([row("m1", savedReference())]);
    expect(views.get("m1")).toMatchObject({ state: "saved", hidden: false });
  });

  it("leaves malformed Cards out so their placeholder renders", () => {
    const views = deriveSkillSaveCards([
      row("m1", reference({ file: "not-a-drop" })),
      row("m2", savedReference()),
    ]);
    expect(views.has("m1")).toBe(false);
    expect(views.get("m2")?.state).toBe("saved");
  });
});

describe("Skill save copy helpers", () => {
  it("names a new and an updated save in both languages", () => {
    flush(() => setLocale("en-US"));
    expect(skillSaveCardHeading(copyReference())).toBe("Remember this Skill");
    expect(skillSaveCardHeading(copyReference({ updated: true }))).toBe("Update this Skill");
    expect(skillSaveSavedLine(copyReference())).toBe("Saved Skill: Weekly report");
    expect(skillSaveSavedLine(copyReference({ updated: true }))).toBe(
      "Updated Skill: Weekly report",
    );
    expect(skillSaveTerminalLine("pending")).toBeNull();
    expect(skillSaveTerminalLine("saved")).toBeNull();
    expect(skillSaveTerminalLine("undone")).toBe("Undone");
    expect(skillSaveTerminalLine("dismissed")).toBe("Cancelled");
    expect(skillSaveTerminalLine("replaced")).toBe("Replaced by a newer draft");
    expect(skillSaveTerminalLine("undone", "Weekly report")).toBe("Undone: Weekly report");
    expect(skillSaveTerminalLine("dismissed", "Weekly report")).toBe("Cancelled: Weekly report");
    expect(skillSaveTerminalLine("replaced", "Weekly report")).toBe("Replaced: Weekly report");
    expect(skillSaveTerminalLine("undone", "  Weekly report  ")).toBe("Undone: Weekly report");
    expect(skillSaveTerminalLine("undone", "   ")).toBe("Undone");

    flush(() => setLocale("zh-CN"));
    expect(skillSaveCardHeading(copyReference())).toBe("记住这项技能");
    expect(skillSaveCardHeading(copyReference({ updated: true }))).toBe("更新已有技能");
    expect(skillSaveSavedLine(copyReference())).toBe("已记住技能：Weekly report");
    expect(skillSaveSavedLine(copyReference({ updated: true }))).toBe("已更新技能：Weekly report");
    expect(skillSaveTerminalLine("undone")).toBe("已撤销");
    expect(skillSaveTerminalLine("dismissed")).toBe("已取消");
    expect(skillSaveTerminalLine("replaced")).toBe("被新草稿替换");
    expect(skillSaveTerminalLine("undone", "Weekly report")).toBe("已撤销：Weekly report");
    expect(skillSaveTerminalLine("dismissed", "Weekly report")).toBe("已取消：Weekly report");
    expect(skillSaveTerminalLine("replaced", "Weekly report")).toBe("已替换：Weekly report");
    expect(skillSaveTerminalLine("replaced", "  ")).toBe("被新草稿替换");
  });

  it("states the script reminder and outside-content hint only when they apply", () => {
    flush(() => setLocale("en-US"));
    expect(skillSaveScriptsLine(copyReference({ reasons: [] }))).toBeNull();
    expect(skillSaveScriptsLine(copyReference({ reasons: ["scripts"] }))).toBeNull();
    expect(
      skillSaveScriptsLine(copyReference({ script_names: ["collect.sh"], reasons: ["scripts"] })),
    ).toBe("Includes 1 script (collect.sh). The first run on your computer will still ask you.");
    expect(
      skillSaveScriptsLine(
        copyReference({ script_names: ["collect.sh", "parse.py"], reasons: ["scripts"] }),
      ),
    ).toBe(
      "Includes 2 scripts (collect.sh, parse.py). The first run on your computer will still ask you.",
    );
    expect(skillSaveExternalHint(copyReference({ reasons: ["external_content"] }))).toBe(
      "This task read content from outside. Check the steps before saving.",
    );
    expect(skillSaveExternalHint(copyReference({ reasons: ["scripts"] }))).toBeNull();

    flush(() => setLocale("zh-CN"));
    expect(
      skillSaveScriptsLine(
        copyReference({ script_names: ["collect.sh", "parse.py"], reasons: ["scripts"] }),
      ),
    ).toBe("包含 2 个脚本（collect.sh、parse.py），首次在你的电脑运行时仍会向你确认");
    expect(
      skillSaveScriptsLine(copyReference({ script_names: ["collect.sh"], reasons: ["scripts"] })),
    ).toBe("包含 1 个脚本（collect.sh），首次在你的电脑运行时仍会向你确认");
    expect(skillSaveExternalHint(copyReference({ reasons: ["external_content"] }))).toBe(
      "本次任务读取了外部内容，请确认步骤无误后再保存",
    );
  });

  it("reads a refusal code from any transport error shape", () => {
    expect(
      skillSaveErrorCode(new ApiError(409, "conflict", "the draft is no longer pending")),
    ).toBe("conflict");
    expect(skillSaveErrorCode({ code: "not_found" })).toBe("not_found");
    expect(skillSaveErrorCode(new Error("offline"))).toBeNull();
    expect(skillSaveErrorCode(null)).toBeNull();
  });

  it("keeps internal format terms out of the Skill save copy", async () => {
    await Promise.all([loadAllCatalogs("en-US"), loadAllCatalogs("zh-CN")]);
    for (const catalog of Object.values(catalogs)) {
      for (const [key, value] of Object.entries(catalog)) {
        if (!key.startsWith("chat.skillSave.")) continue;
        expect(value, key).not.toMatch(/SKILL\.md|yaml|frontmatter|slug|regex|正则|!|！/i);
      }
    }
  });
});
