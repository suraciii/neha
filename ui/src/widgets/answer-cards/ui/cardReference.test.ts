import { describe, expect, it } from "vitest";
import type { Card } from "@/shared/api";
import { actionCardReference } from "./actionCardReference";
import { invitationCardReference } from "./invitationCardReference";
import { taskRefCardReference } from "./taskRefCardReference";

const invitationId = "0190a5b0-0000-7000-8000-000000000010";
const createdBy = "0190a5b0-0000-7000-8000-000000000011";
const boardId = "0190a5b0-0000-7000-8000-000000000012";

function invitationCard(overrides: Record<string, unknown> = {}, input?: unknown): Card {
  return {
    kind: "invitation",
    input: input ?? {
      invitation_id: invitationId,
      created_by: createdBy,
      max_uses: 1,
      expires_at: 1_800_000_000_000_000,
      landing_kind: "board",
      landing_id: boardId,
      landing_title: "Launch",
      ...overrides,
    },
  };
}

describe("invitationCardReference", () => {
  it("reads the contract metadata", () => {
    expect(invitationCardReference(invitationCard())).toEqual({
      invitation_id: invitationId,
      created_by: createdBy,
      max_uses: 1,
      expires_at: 1_800_000_000_000_000,
      landing_kind: "board",
      landing_id: boardId,
      landing_title: "Launch",
    });
    expect(
      invitationCardReference(
        invitationCard({
          landing_kind: undefined,
          landing_id: undefined,
          landing_title: undefined,
        }),
      ),
    ).toEqual({
      invitation_id: invitationId,
      created_by: createdBy,
      max_uses: 1,
      expires_at: 1_800_000_000_000_000,
    });
  });

  it("refuses tokens, URLs, wrong types, and unpaired landing fields", () => {
    expect(invitationCardReference(invitationCard({ token: "secret" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ url: "https://x" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ invitation_id: "bad" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ created_by: "bad" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ max_uses: 1.5 }))).toBeNull();
    expect(invitationCardReference(invitationCard({ max_uses: -1 }))).toBeNull();
    expect(invitationCardReference(invitationCard({ expires_at: "1" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_kind: undefined }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_id: undefined }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_kind: "page" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_id: "bad" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_title: "x".repeat(121) }))).toBeNull();
    expect(invitationCardReference(invitationCard({ label: "x".repeat(65) }))).toBeNull();
    expect(invitationCardReference(invitationCard({}, "text"))).toBeNull();
    expect(invitationCardReference(invitationCard({}, []))).toBeNull();
    expect(invitationCardReference({ kind: "invitation", input: null })).toBeNull();
  });

  it("matches the record's strict invitation input rules", () => {
    const emojiTitle = "😀".repeat(120);
    const emojiLabel = "😀".repeat(64);
    expect(
      invitationCardReference(invitationCard({ landing_title: emojiTitle, label: emojiLabel })),
    ).toMatchObject({ landing_title: emojiTitle, label: emojiLabel });
    expect(invitationCardReference(invitationCard({ landing_title: "x".repeat(121) }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_title: "😀".repeat(121) }))).toBeNull();
    expect(invitationCardReference(invitationCard({ label: "😀".repeat(65) }))).toBeNull();

    // A landing title names only a paired landing target.
    expect(
      invitationCardReference(
        invitationCard({
          landing_kind: undefined,
          landing_id: undefined,
          landing_title: "Launch",
        }),
      ),
    ).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_id: undefined }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_kind: undefined }))).toBeNull();
    expect(
      invitationCardReference({
        kind: "invitation",
        input: { landing_kind: "chat", landing_id: boardId },
      }),
    ).toBeNull();

    // Blank and control-character text is refused; lengths count code points.
    expect(invitationCardReference(invitationCard({ label: "   " }))).toBeNull();
    expect(invitationCardReference(invitationCard({ label: "For\u0000Li" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_title: "" }))).toBeNull();
    expect(invitationCardReference(invitationCard({ landing_title: "Launch\n" }))).toBeNull();

    // Explicit null never means omitted for any optional field.
    for (const field of ["landing_kind", "landing_id", "landing_title", "label"]) {
      expect(invitationCardReference(invitationCard({ [field]: null }))).toBeNull();
    }

    // Identifiers are canonical lowercase UUID version 7.
    expect(
      invitationCardReference(
        invitationCard({ invitation_id: invitationId.replace("-7000-", "-4000-") }),
      ),
    ).toBeNull();
    expect(
      invitationCardReference(invitationCard({ invitation_id: invitationId.toUpperCase() })),
    ).toBeNull();
    expect(invitationCardReference(invitationCard({ label: "Team" }))).toMatchObject({
      label: "Team",
    });
    expect(invitationCardReference(invitationCard({ max_uses: 0 }))).toMatchObject({
      max_uses: 0,
    });
    expect(invitationCardReference(invitationCard({ max_uses: 0x1_0000_0000 }))).toBeNull();
    expect(
      invitationCardReference(invitationCard({ expires_at: Number.MAX_SAFE_INTEGER + 1 })),
    ).toBeNull();
  });

  it("refuses a Card that carries fields of another kind", () => {
    expect(invitationCardReference({ ...invitationCard(), file: "f1" })).toBeNull();
    expect(invitationCardReference({ ...invitationCard(), result: {} })).toBeNull();
    expect(invitationCardReference({ ...invitationCard(), csp: "default-src 'none'" })).toBeNull();
    expect(invitationCardReference({ ...invitationCard(), server: "s1" })).toBeNull();
    expect(
      invitationCardReference({ ...invitationCard(), permissions: ["clipboard-write"] }),
    ).toBeNull();
    expect(invitationCardReference({ ...invitationCard(), question: "q1" })).toBeNull();
  });
});

describe("actionCardReference", () => {
  const target = { kind: "settings", section: "computers", add: true };

  it("reads and trims the label and description", () => {
    expect(
      actionCardReference({
        kind: "action",
        input: { target, label: "  Open Computers  ", description: "  Add one  " },
      }),
    ).toEqual({
      target: { kind: "settings", section: "computers", add: true },
      label: "Open Computers",
      description: "Add one",
    });
  });

  it("matches record bounds: trimmed code points, raw controls, and no nulls", () => {
    const emoji40 = "😀".repeat(40);
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: `  ${emoji40}  ` },
      }),
    ).toEqual({ target: { kind: "automations" }, label: emoji40 });
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: "😀".repeat(41) },
      }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: "Open\n" },
      }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: {
          target: { kind: "automations" },
          label: "Open",
          description: "Add\u0000one",
        },
      }),
    ).toBeNull();

    const description100 = "😀".repeat(100);
    expect(
      actionCardReference({
        kind: "action",
        input: {
          target: { kind: "automations" },
          label: "Open",
          description: `  ${description100}  `,
        },
      }),
    ).toEqual({ target: { kind: "automations" }, label: "Open", description: description100 });
    expect(
      actionCardReference({
        kind: "action",
        input: {
          target: { kind: "automations" },
          label: "Open",
          description: "😀".repeat(101),
        },
      }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: "Open", description: "   " },
      }),
    ).toEqual({ target: { kind: "automations" }, label: "Open" });

    for (const input of [
      { target: { kind: "automations" }, label: "Open", description: null },
      { target: { kind: "settings", section: "models" }, label: null },
      { target: { kind: "settings", section: "computers", add: null }, label: "Open" },
      { target: { kind: "plugins", tab: null }, label: "Open" },
      { target: { kind: "plugins", plugin: null }, label: "Open" },
      { target: { kind: "board", board_id: boardId, open: null }, label: "Open" },
      { target: { kind: "group", group_id: boardId, open: null }, label: "Open" },
    ]) {
      expect(actionCardReference({ kind: "action", input })).toBeNull();
    }
  });

  it("refuses a bad target, long or control-character copy, and extra fields", () => {
    const valid = {
      kind: "action",
      input: { target: { kind: "automations" }, label: "Automations" },
    };
    expect(actionCardReference(valid)).toEqual({
      target: { kind: "automations" },
      label: "Automations",
    });
    expect(actionCardReference({ kind: "action", input: { label: "Open" } })).toBeNull();
    expect(
      actionCardReference({ kind: "action", input: { target: { kind: "shell" }, label: "Run" } }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: "  " },
      }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: "x".repeat(41) },
      }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: "Open\n" },
      }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: {
          target: { kind: "automations" },
          label: "Open",
          description: "x".repeat(101),
        },
      }),
    ).toBeNull();
    expect(
      actionCardReference({
        kind: "action",
        input: { target: { kind: "automations" }, label: "Open", url: "https://evil" },
      }),
    ).toBeNull();
    expect(
      actionCardReference({ kind: "action", input: { target, label: "Open" }, result: 1 }),
    ).toBeNull();
  });
});

describe("taskRefCardReference", () => {
  const validInput = {
    task: "t1",
    group: "g1",
    thread: "m1",
    title: "Design onboarding",
    state: "draft",
  };

  it("parses valid task_ref Cards", () => {
    expect(taskRefCardReference({ kind: "task_ref", input: validInput })).toEqual(validInput);
    const maxTitle = "😀".repeat(120);
    expect(
      taskRefCardReference({ kind: "task_ref", input: { ...validInput, title: maxTitle } }),
    ).toMatchObject({ title: maxTitle });
  });

  it("rejects unknown fields, non-bare Cards, control chars, over-long, or bare @mention titles", () => {
    expect(
      taskRefCardReference({ kind: "task_ref", input: { ...validInput, token: "secret" } }),
    ).toBeNull();
    expect(taskRefCardReference({ kind: "task_ref", input: validInput, file: "f1" })).toBeNull();
    expect(taskRefCardReference({ kind: "task_ref", input: validInput, result: {} })).toBeNull();
    expect(
      taskRefCardReference({ kind: "task_ref", input: { ...validInput, title: "Line1\nLine2" } }),
    ).toBeNull();
    expect(
      taskRefCardReference({ kind: "task_ref", input: { ...validInput, title: "😀".repeat(121) } }),
    ).toBeNull();
    expect(
      taskRefCardReference({ kind: "task_ref", input: { ...validInput, title: "@neha-dev" } }),
    ).toBeNull();
    expect(
      taskRefCardReference({ kind: "task_ref", input: { ...validInput, state: "unknown" } }),
    ).toBeNull();
  });
});
