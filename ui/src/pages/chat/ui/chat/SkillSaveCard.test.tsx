import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Card, Commands } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import {
  SKILL_SAVE_CARD_KIND,
  type SkillSaveCardReference,
  type SkillSaveCardView,
} from "../../model/skillSave";
import SkillSaveCard from "./SkillSaveCard";

const DRAFT = "a".repeat(64);
const SNAPSHOT = "d".repeat(64);

function reference(overrides: Partial<SkillSaveCardReference> = {}): SkillSaveCardReference {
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

function savedReference(overrides: Partial<SkillSaveCardReference> = {}): SkillSaveCardReference {
  return reference({
    state: "saved",
    reasons: [],
    skill: "skill-1",
    snapshot: SNAPSHOT,
    ...overrides,
  });
}

function viewOf(ref: SkillSaveCardReference): SkillSaveCardView {
  return { reference: ref, state: ref.state, hidden: false };
}

function cardOf(input: unknown = reference()): Card {
  return { kind: SKILL_SAVE_CARD_KIND, input } as unknown as Card;
}

function commandsOf(handlers: Record<string, (args: unknown) => unknown>) {
  const command = vi.fn(async (name: string, args: unknown) => {
    const handler = handlers[name];
    if (handler === undefined) throw new Error(`unexpected command ${name}`);
    return handler(args);
  });
  return { command, commands: { command } as unknown as Commands };
}

function silentCommands() {
  const command = vi.fn(async () => undefined);
  return { command, commands: { command } as unknown as Commands };
}

function buttons(container: HTMLElement): string[] {
  return [...container.querySelectorAll("button")].map((button) => button.textContent ?? "");
}

function text(container: HTMLElement): string {
  return container.textContent ?? "";
}

const DETAIL = {
  skill: "skill-1",
  library: "bot",
  bot: "b1",
  name: "weekly-report",
  description: "Write the weekly status report from the named docs.",
  body: "1. Collect the docs.\n2. Draft one page.\n3. Send it.",
  scripts: [{ name: "collect.sh", sha256: "e".repeat(64), content: "echo collect" }],
  references: [],
  assets: [],
  by: "u1",
  plugin: null,
  truncated: false,
};

const DRAFT_VIEW = {
  draft: DRAFT,
  name: "weekly-report",
  title: "Weekly report",
  description: "Write the weekly status report from the named docs.",
  body: "1. Collect the docs.\n2. Draft one page.\n3. Send it.",
  summary_steps: ["Collect the docs.", "Draft one page.", "Send it."],
  scope: "bot",
  scripts: [{ name: "collect.sh", content: "echo collect" }],
  updated: false,
  reasons: ["scripts", "external_content"],
};

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  setLocale("en-US");
});

describe("SkillSaveCard", () => {
  it("shows a saved Card as one quiet line with View and Undo", () => {
    const { command, commands } = silentCommands();
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(savedReference())} commands={commands} />
    ));
    const article = view.container.querySelector<HTMLElement>("[data-skill-save-card]");
    expect(article?.getAttribute("data-skill-save-card")).toBe("saved");
    expect(article?.getAttribute("aria-label")).toBe("Skill: Weekly report");
    expect(article?.textContent).toContain("Saved Skill: Weekly report");
    expect(article?.textContent).not.toContain("Remember this Skill");
    expect(buttons(view.container)).toEqual(["View", "Undo"]);
    expect(command).not.toHaveBeenCalled();
  });

  it("shows an updated save and hides Undo until the record carries a snapshot", () => {
    const view = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={viewOf(savedReference({ updated: true, snapshot: null }))}
        commands={{ command: vi.fn() } as unknown as Commands}
      />
    ));
    expect(text(view.container)).toContain("Updated Skill: Weekly report");
    expect(buttons(view.container)).toEqual(["View"]);
  });

  it("loads the saved content with skill_detail and shows the body and scripts", async () => {
    const { command, commands } = commandsOf({
      skill_detail: (args) => {
        expect(args).toEqual({ skill: "skill-1" });
        return DETAIL;
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(savedReference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "View" }));
    expect(command).toHaveBeenCalledWith("skill_detail", { skill: "skill-1" });
    await waitFor(() => {
      expect(text(view.container)).toContain("Collect the docs.");
      expect(text(view.container)).toContain("echo collect");
    });
    expect(view.container.querySelector(".skill-save-card__description")?.textContent).toBe(
      "Write the weekly status report from the named docs.",
    );
    // The instruction body is ordinary prose rendered through Markdown, not a
    // monospace code block; the script source below keeps its PRE.
    const body = view.container.querySelector(".skill-save-card__body");
    expect(body?.tagName).toBe("DIV");
    expect(body?.querySelector(".md-list")).toBeTruthy();
    expect(body?.querySelector("pre")).toBeNull();
    expect(view.container.querySelector(".skill-save-card__script-name")?.textContent).toBe(
      "collect.sh",
    );
    expect(view.container.querySelector(".skill-save-card__script-source")?.tagName).toBe("PRE");
    // The description shows once in the expanded content, and the row keeps
    // its state while the body is open.
    expect(view.container.querySelectorAll(".skill-save-card__description")).toHaveLength(1);
  });

  it("reads a script whose content a bounded detail left out", async () => {
    const { command, commands } = commandsOf({
      skill_detail: (args) => {
        const input = args as { skill: string; script?: string };
        if (input.script === "collect.sh") {
          return {
            ...DETAIL,
            scripts: [{ name: "collect.sh", sha256: "e".repeat(64), content: "echo collect" }],
          };
        }
        return { ...DETAIL, scripts: [{ name: "collect.sh", sha256: "e".repeat(64) }] };
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(savedReference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "View" }));
    await waitFor(() => expect(text(view.container)).toContain("echo collect"));
    expect(command).toHaveBeenCalledWith("skill_detail", { skill: "skill-1" });
    expect(command).toHaveBeenCalledWith("skill_detail", {
      skill: "skill-1",
      script: "collect.sh",
    });
  });

  it("keeps a failed content read as an inline banner and retries it", async () => {
    let attempts = 0;
    const { commands } = commandsOf({
      skill_detail: () => {
        attempts += 1;
        if (attempts === 1) throw new ApiError(500, "internal", "unavailable");
        return DETAIL;
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(savedReference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "View" }));
    await waitFor(() =>
      expect(text(view.container)).toContain("The content could not be read. Try again."),
    );
    expect(view.container.querySelector("[data-skill-save-error]")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(text(view.container)).toContain("Collect the docs."));
    expect(attempts).toBe(2);
  });

  it("undoes a saved Card from its snapshot and freezes to Undone", async () => {
    const { command, commands } = commandsOf({
      skill_save_undo: (args) => {
        expect(args).toEqual({ snapshot: SNAPSHOT });
        return { skill: "skill-1", name: "weekly-report", removed: false };
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(savedReference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "Undo" }));
    expect(command).toHaveBeenCalledWith("skill_save_undo", { snapshot: SNAPSHOT });
    await waitFor(() => {
      expect(
        view.container
          .querySelector("[data-skill-save-card]")
          ?.getAttribute("data-skill-save-card"),
      ).toBe("undone");
    });
    expect(text(view.container)).toContain("Undone: Weekly report");
    expect(buttons(view.container)).toEqual([]);
  });

  it("keeps the saved row and shows the inline error when Undo fails", async () => {
    const { commands } = commandsOf({
      skill_save_undo: () => {
        throw new Error("offline");
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(savedReference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(text(view.container)).toContain("Not undone. Try again."));
    expect(
      view.container.querySelector("[data-skill-save-card]")?.getAttribute("data-skill-save-card"),
    ).toBe("saved");
    expect(buttons(view.container)).toEqual(["View", "Undo"]);
  });

  it("turns an Undo conflict into a stale banner and re-reads the conversation", async () => {
    const { commands } = commandsOf({
      skill_save_undo: () => {
        throw new ApiError(409, "conflict", "the Skill save is no longer current");
      },
    });
    const onRefreshConversation = vi.fn(async () => {});
    const view = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={viewOf(savedReference())}
        commands={commands}
        onRefreshConversation={onRefreshConversation}
      />
    ));
    fireEvent.click(view.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(onRefreshConversation).toHaveBeenCalledTimes(1));
    expect(text(view.container)).toContain("This card is out of date. Showing the latest state.");
    expect(
      view.container.querySelector("[data-skill-save-card]")?.getAttribute("data-skill-save-card"),
    ).toBe("saved");
  });

  it("draws terminal Cards quiet with the flow title and falls back to the short line", () => {
    for (const [state, title, copy] of [
      ["undone", "Weekly report", "Undone: Weekly report"],
      ["dismissed", "Weekly report", "Cancelled: Weekly report"],
      ["replaced", "Weekly report", "Replaced: Weekly report"],
      ["undone", "", "Undone"],
      ["dismissed", "", "Cancelled"],
      ["replaced", "", "Replaced by a newer draft"],
    ] as const) {
      const { command, commands } = silentCommands();
      const ref = reference({ state, reasons: [], title });
      const view = render(() => (
        <SkillSaveCard card={cardOf()} view={viewOf(ref)} commands={commands} />
      ));
      const article = view.container.querySelector<HTMLElement>("[data-skill-save-card]");
      expect(article?.getAttribute("data-skill-save-card"), state).toBe(state);
      expect(article?.textContent, `${state}:${title}`).toContain(copy);
      expect(buttons(view.container), state).toEqual([]);
      expect(command, state).not.toHaveBeenCalled();
      view.unmount();
    }
  });

  it("shows the placeholder when the Card is not a valid Skill save reference", () => {
    const view = render(() => (
      <SkillSaveCard
        card={cardOf({ state: "pending", title: 7 })}
        commands={{ command: vi.fn() } as unknown as Commands}
      />
    ));
    expect(view.container.querySelector(".card-placeholder")?.textContent).toContain(
      "This card cannot be shown.",
    );
    expect(view.container.querySelector("[data-skill-save-card]")).toBeNull();
  });

  it("shows a pending confirmation with editable fields, steps, scripts, and outside content", () => {
    const ref = reference({
      scope: "space",
      script_names: ["collect.sh"],
      reasons: ["scripts", "space", "external_content"],
    });
    const view = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={viewOf(ref)}
        commands={{ command: vi.fn() } as unknown as Commands}
      />
    ));
    const article = view.container.querySelector<HTMLElement>("[data-skill-save-card]");
    expect(article?.getAttribute("data-skill-save-card")).toBe("pending");
    expect(text(view.container)).toContain("Remember this Skill");
    expect(text(view.container)).toContain("Will be saved to this Space");
    expect(text(view.container)).toContain("Name");
    expect(text(view.container)).toContain("When to use it");
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="skill_save_title"]')?.value,
    ).toBe("Weekly report");
    expect(
      view.container.querySelector<HTMLTextAreaElement>('textarea[name="skill_save_description"]')
        ?.value,
    ).toBe("Write the weekly status report from the named docs.");
    expect(
      [...view.container.querySelectorAll(".skill-save-card__step")].map(
        (step) => step.textContent,
      ),
    ).toEqual(["Collect the docs.", "Draft one page.", "Send it."]);
    expect(text(view.container)).toContain(
      "Includes 1 script (collect.sh). The first run on your computer will still ask you.",
    );
    expect(text(view.container)).toContain(
      "This task read content from outside. Check the steps before saving.",
    );
    expect(buttons(view.container)).toEqual(["Save", "Cancel"]);
    expect(view.container.querySelector("[data-skill-save-full] summary")?.textContent).toContain(
      "View full content",
    );
  });

  it("shows the update heading, Space scope, and Update action for an existing Skill", () => {
    const ref = reference({ updated: true, scope: "space", reasons: ["space"] });
    const view = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={viewOf(ref)}
        commands={{ command: vi.fn() } as unknown as Commands}
      />
    ));
    expect(text(view.container)).toContain("Update this Skill");
    expect(text(view.container)).toContain("Will be saved to this Space");
    expect(text(view.container)).not.toContain("Remember this Skill");
    expect(buttons(view.container)).toEqual(["Update", "Cancel"]);
    expect(view.container.querySelector("[data-skill-save-scripts]")).toBeNull();
    expect(view.container.querySelector("[data-skill-save-external]")).toBeNull();
  });

  it("saves the edited name and description, disables repeated submits, and freezes to a saved row", async () => {
    let resolveConfirm: ((value: unknown) => void) | undefined;
    const confirm = new Promise<unknown>((resolve) => {
      resolveConfirm = resolve;
    });
    const { command, commands } = commandsOf({
      skill_draft_confirm: () => confirm,
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(reference())} commands={commands} />
    ));
    const title = view.container.querySelector<HTMLInputElement>('input[name="skill_save_title"]');
    const description = view.container.querySelector<HTMLTextAreaElement>(
      'textarea[name="skill_save_description"]',
    );
    flush(() =>
      fireEvent.input(title as HTMLInputElement, { target: { value: "  Edited title  " } }),
    );
    flush(() =>
      fireEvent.input(description as HTMLTextAreaElement, {
        target: { value: "  Edited description  " },
      }),
    );
    const save = view.getByRole("button", { name: "Save" }) as HTMLButtonElement;
    fireEvent.click(save);
    expect(command).toHaveBeenCalledWith("skill_draft_confirm", {
      draft: DRAFT,
      title: "Edited title",
      description: "Edited description",
    });
    await waitFor(() => expect(save.disabled).toBe(true));
    expect((view.getByRole("button", { name: "Cancel" }) as HTMLButtonElement).disabled).toBe(true);
    // A second press while the first answer is still on its way sends nothing.
    fireEvent.click(save);
    expect(command).toHaveBeenCalledTimes(1);

    resolveConfirm?.({
      skill: "skill-1",
      name: "weekly-report",
      title: "Edited title",
      updated: false,
      library: "bot",
    });
    await waitFor(() => {
      expect(
        view.container
          .querySelector("[data-skill-save-card]")
          ?.getAttribute("data-skill-save-card"),
      ).toBe("saved");
    });
    expect(text(view.container)).toContain("Saved Skill: Edited title");
    expect(buttons(view.container)).toEqual(["View"]);
    expect(view.container.querySelector('input[name="skill_save_title"]')).toBeNull();
  });

  it("cancels a pending draft, freezes to Cancelled, and leaves no action behind", async () => {
    const { command, commands } = commandsOf({
      skill_draft_dismiss: (args) => {
        expect(args).toEqual({ draft: DRAFT });
        return { draft: DRAFT, dismissed: true };
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(reference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "Cancel" }));
    await waitFor(() => {
      expect(
        view.container
          .querySelector("[data-skill-save-card]")
          ?.getAttribute("data-skill-save-card"),
      ).toBe("dismissed");
    });
    expect(command).toHaveBeenCalledWith("skill_draft_dismiss", { draft: DRAFT });
    expect(text(view.container)).toContain("Cancelled: Weekly report");
    expect(buttons(view.container)).toEqual([]);
  });

  it("keeps a failed save as an inline banner on the pending card", async () => {
    const { commands } = commandsOf({
      skill_draft_confirm: () => {
        throw new Error("offline");
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(reference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(text(view.container)).toContain("Not saved. Try again."));
    expect(
      view.container.querySelector("[data-skill-save-card]")?.getAttribute("data-skill-save-card"),
    ).toBe("pending");
    expect((view.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(false);
    expect(buttons(view.container)).toEqual(["Save", "Cancel"]);
  });

  it("turns a confirm conflict into a stale banner and re-reads the conversation", async () => {
    const { commands } = commandsOf({
      skill_draft_confirm: () => {
        throw new ApiError(409, "conflict", "the Skill draft is no longer pending");
      },
    });
    const onRefreshConversation = vi.fn(async () => {});
    const view = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={viewOf(reference())}
        commands={commands}
        onRefreshConversation={onRefreshConversation}
      />
    ));
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onRefreshConversation).toHaveBeenCalledTimes(1));
    expect(text(view.container)).toContain("This card is out of date. Showing the latest state.");
    expect(
      view.container.querySelector("[data-skill-save-card]")?.getAttribute("data-skill-save-card"),
    ).toBe("pending");
  });

  it("explains a refused save as a validation or permission sentence", async () => {
    for (const [code, copy] of [
      [
        "invalid_argument",
        "Not saved. Check the name and description, and remove any passwords or keys.",
      ],
      ["forbidden", "Not saved. You do not have permission to change this Skill."],
    ] as const) {
      const { commands } = commandsOf({
        skill_draft_confirm: () => {
          throw new ApiError(400, code, "refused");
        },
      });
      const view = render(() => (
        <SkillSaveCard card={cardOf()} view={viewOf(reference())} commands={commands} />
      ));
      fireEvent.click(view.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(text(view.container)).toContain(copy));
      expect(buttons(view.container), code).toEqual(["Save", "Cancel"]);
      view.unmount();
    }
  });

  it("keeps a failed cancel as an inline banner on the pending card", async () => {
    const { commands } = commandsOf({
      skill_draft_dismiss: () => {
        throw new Error("offline");
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(reference())} commands={commands} />
    ));
    fireEvent.click(view.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(text(view.container)).toContain("Not cancelled. Try again."));
    expect(buttons(view.container)).toEqual(["Save", "Cancel"]);
  });

  it("asks for a name and a use before sending a save", async () => {
    const { command, commands } = commandsOf({});
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(reference())} commands={commands} />
    ));
    flush(() =>
      fireEvent.input(
        view.container.querySelector('input[name="skill_save_title"]') as HTMLInputElement,
        {
          target: { value: "   " },
        },
      ),
    );
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    expect(command).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(text(view.container)).toContain("Add a name and when to use it first."),
    );
  });

  it("loads the full draft with skill_draft_show under View full content", async () => {
    const { command, commands } = commandsOf({
      skill_draft_show: (args) => {
        expect(args).toEqual({ draft: DRAFT });
        return DRAFT_VIEW;
      },
    });
    const ref = reference({
      script_names: ["collect.sh"],
      reasons: ["scripts", "external_content"],
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(ref)} commands={commands} />
    ));
    expect(command).not.toHaveBeenCalled();
    fireEvent.click(view.container.querySelector("summary") as HTMLElement);
    expect(command).toHaveBeenCalledWith("skill_draft_show", { draft: DRAFT });
    await waitFor(() => {
      expect(text(view.container)).toContain("Collect the docs.");
      expect(text(view.container)).toContain("echo collect");
    });
    expect(view.container.querySelector("details")?.open).toBe(true);
    // The description is edited in the card above the fold, so the full
    // content does not repeat it.
    expect(view.container.querySelector(".skill-save-card__description")).toBeNull();
    expect(view.container.querySelector(".skill-save-card__body")?.tagName).toBe("DIV");
    expect(view.container.querySelector(".skill-save-card__script-source")?.tagName).toBe("PRE");
  });

  it("shows the inline error when the full draft cannot be read", async () => {
    const { commands } = commandsOf({
      skill_draft_show: () => {
        throw new Error("missing draft");
      },
    });
    const view = render(() => (
      <SkillSaveCard card={cardOf()} view={viewOf(reference())} commands={commands} />
    ));
    fireEvent.click(view.container.querySelector("summary") as HTMLElement);
    await waitFor(() =>
      expect(text(view.container)).toContain("The content could not be read. Try again."),
    );
    expect(view.container.querySelector("[data-skill-save-error]")).toBeTruthy();
  });

  it("freezes a pending card to the state a later Card derived", async () => {
    const [view, setView] = createSignal<SkillSaveCardView>(viewOf(reference()));
    const rendered = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={view()}
        commands={{ command: vi.fn() } as unknown as Commands}
      />
    ));
    expect(
      rendered.container
        .querySelector("[data-skill-save-card]")
        ?.getAttribute("data-skill-save-card"),
    ).toBe("pending");
    setView(viewOf(reference({ state: "replaced", reasons: [] })));
    await waitFor(() => {
      expect(
        rendered.container
          .querySelector("[data-skill-save-card]")
          ?.getAttribute("data-skill-save-card"),
      ).toBe("replaced");
    });
    expect(text(rendered.container)).toContain("Replaced: Weekly report");
    expect(buttons(rendered.container)).toEqual([]);
    expect(rendered.container.querySelector("form, input, textarea, summary")).toBeNull();
  });

  it("renders the Chinese copy and never shows internal format terms", () => {
    setLocale("zh-CN");
    const view = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={viewOf(savedReference())}
        commands={{ command: vi.fn() } as unknown as Commands}
      />
    ));
    expect(text(view.container)).toContain("已记住技能：Weekly report");
    expect(buttons(view.container)).toEqual(["查看", "撤销"]);
    const pending = render(() => (
      <SkillSaveCard
        card={cardOf()}
        view={viewOf(reference({ updated: true, scope: "space", reasons: ["space"] }))}
        commands={{ command: vi.fn() } as unknown as Commands}
      />
    ));
    expect(text(pending.container)).toContain("更新已有技能");
    expect(text(pending.container)).toContain("将保存到当前 Space");
    expect(buttons(pending.container)).toEqual(["更新", "取消"]);
    const shown = `${text(view.container)} ${text(pending.container)}`;
    expect(shown).not.toMatch(/SKILL\.md|YAML|frontmatter|slug|正则|!|！/i);
  });
});
