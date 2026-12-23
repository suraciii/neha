import { cleanup, fireEvent, render, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { QuestionDecision, QuestionView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { QuestionDraft } from "@/widgets/answer-cards";
import QuestionCard from "./QuestionCard";

const question: QuestionView = {
  question: "q1",
  answer: null,
  message: "m1",
  run: "r1",
  chat: "h1",
  bot: "b1",
  acting: "u1",
  step: 1,
  index: 0,
  call: "c1",
  input: { text: "Which environment?", options: ["Staging", "Production"], detail: "Choose one." },
  decision: null,
  expired: false,
  expires_at: null,
  closed: false,
  seq: "s1",
};

type RawFieldInput =
  | { id: string; label: string; kind: "choice" | "multi_choice"; options: string[] }
  | { id: string; label: string; kind: "text"; placeholder?: string }
  | { id: string; label: string; kind: "boolean"; yes_label?: string; no_label?: string };

type RawQuestionInput = {
  text: string;
  options?: string[];
  multi?: boolean;
  fields?: RawFieldInput[];
  detail?: string;
};

type QuestionOverrides = Omit<Partial<QuestionView>, "input"> & { input?: RawQuestionInput };

interface ViewOptions {
  viewer?: string;
  text?: string;
  pending?: boolean;
  closed?: boolean;
  readOnly?: boolean;
  canAnswer?: boolean;
  embedded?: boolean;
  initialDraft?: Partial<QuestionDraft>;
}

const multiInput: RawQuestionInput = {
  text: "Which regions?",
  options: ["EU", "US", "Asia"],
  multi: true,
};

const formInput: RawQuestionInput = {
  text: "Plan the release",
  fields: [
    { id: "env", label: "Environment", kind: "choice", options: ["Staging", "Production"] },
    { id: "checks", label: "Checks", kind: "multi_choice", options: ["Lint", "Tests", "Docs"] },
    { id: "name", label: "Release name", kind: "text", placeholder: "e.g. Spring" },
    {
      id: "notify",
      label: "Notify the team",
      kind: "boolean",
      yes_label: "Tell everyone",
      no_label: "Keep quiet",
    },
  ],
};

function view(overrides: QuestionOverrides = {}, options: ViewOptions = {}) {
  const decide = vi.fn<(question: QuestionView, decision: QuestionDecision) => void>();
  const onDraftChange = vi.fn<(draft: QuestionDraft) => void>();
  const screen = render(() => (
    <QuestionCard
      question={{ ...question, ...overrides } as unknown as QuestionView}
      text={options.text ?? "Which environment?"}
      viewer={options.viewer ?? "u1"}
      actingName="Ada"
      pending={options.pending ?? false}
      closed={options.closed}
      readOnly={options.readOnly}
      canAnswer={options.canAnswer}
      embedded={options.embedded}
      initialDraft={options.initialDraft}
      onDraftChange={onDraftChange}
      onDecide={decide}
    />
  ));
  return { ...screen, decide, onDraftChange };
}

function button(screen: ReturnType<typeof view>, name: string) {
  return screen.getByRole<HTMLButtonElement>("button", { name });
}

function decisionOf(screen: ReturnType<typeof view>, call = 0): Record<string, unknown> {
  const decision = screen.decide.mock.calls[call]?.[1];
  if (decision === undefined) throw new Error("no decision recorded");
  return decision as unknown as Record<string, unknown>;
}

function lastDraft(screen: ReturnType<typeof view>): QuestionDraft | undefined {
  const calls = screen.onDraftChange.mock.calls;
  return calls[calls.length - 1]?.[0];
}

function pressKey(key: string, init: KeyboardEventInit = {}, target: Element = document.body) {
  flush(() => fireEvent.keyDown(target, { key, ...init }));
}

function type(screen: ReturnType<typeof view>, value: string) {
  flush(() =>
    fireEvent.input(screen.getByRole("textbox", { name: "Your answer" }), {
      target: { value },
    }),
  );
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("QuestionCard", () => {
  it("shows the recorded question and lets only the acting User answer", () => {
    const mine = view();
    expect(mine.container.querySelector("h2")?.textContent).toBe("Which environment?");
    expect(mine.container.querySelector("h3")).toBeNull();
    expect(mine.container.textContent).toContain("Choose one.");
    // Choices are the fast path: the field stays folded until asked for.
    expect(mine.queryByRole("textbox")).toBeNull();

    const other = view({}, { viewer: "u2" });
    expect(other.queryByRole("button", { name: "Send" })).toBeNull();
    expect(other.queryByRole("textbox")).toBeNull();
    expect(other.container.textContent).toContain("Waiting for Ada to answer");

    // A record can carry a Card without repeating the Question in the Message
    // text: the Card names itself from the input it recorded. With no words
    // anywhere, the head renders no empty heading.
    const fallback = view({}, { text: "   " });
    expect(fallback.container.querySelector(".approval__head h2")?.textContent).toBe(
      "Which environment?",
    );
    const bare = view({ input: { text: "", options: ["Staging"] } }, { text: "" });
    expect(bare.container.querySelector(".approval__head h2")).toBeNull();
    expect(bare.container.querySelector(".approval__head h3")).toBeNull();
    expect(bare.queryByRole("button", { name: "Staging" })).not.toBeNull();
  });

  it("answers with a chosen row and a note, or in the User's own words", async () => {
    const chosen = view();
    // The same row again cancels the choice.
    flush(() => fireEvent.click(button(chosen, "Staging")));
    flush(() => fireEvent.click(button(chosen, "Staging")));
    expect(button(chosen, "Staging").getAttribute("aria-pressed")).toBe("false");
    expect(button(chosen, "Send").disabled).toBe(true);

    flush(() => fireEvent.click(button(chosen, "Staging")));
    expect(button(chosen, "Staging").getAttribute("aria-pressed")).toBe("true");
    expect(button(chosen, "Production").getAttribute("aria-pressed")).toBe("false");
    flush(() => fireEvent.click(button(chosen, "Add a note")));
    const field = chosen.getByRole<HTMLTextAreaElement>("textbox", { name: "Your answer" });
    await Promise.resolve();
    expect(document.activeElement).toBe(field);
    type(chosen, "Use EU hosts");
    fireEvent.click(button(chosen, "Send"));
    expect(chosen.decide).toHaveBeenCalledWith(expect.objectContaining({ question: "q1" }), {
      kind: "answered",
      text: "Staging\nUse EU hosts",
      option: 0,
    });

    const own = view();
    flush(() => fireEvent.click(button(own, "Write answer")));
    type(own, "Use EU hosts");
    fireEvent.click(button(own, "Send"));
    expect(own.decide).toHaveBeenCalledWith(expect.anything(), {
      kind: "answered",
      text: "Use EU hosts",
    });
  });

  it("folds only an empty field and never folds written words away", () => {
    const screen = view();
    flush(() => fireEvent.click(button(screen, "Write answer")));
    const field = screen.getByRole("textbox", { name: "Your answer" });
    type(screen, "Use EU hosts");

    // Words keep the field in view: the Card never folds text out of sight and
    // then sends it anyway.
    expect(screen.queryByRole("button", { name: "Collapse" })).toBeNull();
    expect(screen.getByRole("textbox", { name: "Your answer" })).toBe(field);

    // Emptying the field brings the control back, so an empty field can fold.
    type(screen, "");
    flush(() => fireEvent.click(button(screen, "Collapse")));
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(button(screen, "Write answer").getAttribute("aria-expanded")).toBe("false");
  });

  it("types directly when the Question offers no choices", () => {
    const screen = view({ input: { text: "Which environment?" } });
    expect(screen.queryByRole("button", { name: "Write answer" })).toBeNull();
    type(screen, "Use EU hosts");
    fireEvent.click(button(screen, "Send"));
    expect(screen.decide).toHaveBeenCalledWith(expect.anything(), {
      kind: "answered",
      text: "Use EU hosts",
    });
  });

  it("shows a picked row's letter in the outcome and keeps the whole answer", () => {
    const picked = view({
      decision: { kind: "answered", text: "Production\nUse EU hosts", option: 1 },
    });
    expect(picked.container.querySelector(".approval__outcome .question__key")?.textContent).toBe(
      "B",
    );
    expect(picked.container.querySelector(".question__answer")?.textContent).toBe(
      "Production\nUse EU hosts",
    );

    // A typed answer, or an index the record no longer holds, names no row.
    for (const decision of [
      { kind: "answered", text: "Use EU hosts" },
      { kind: "answered", text: "Use EU hosts", option: 7 },
    ] satisfies QuestionDecision[]) {
      const answered = view({ decision });
      expect(answered.container.querySelector(".approval__outcome .question__key")).toBeNull();
    }
  });

  it("sends Skip and shows terminal states without controls", () => {
    const waiting = view();
    fireEvent.click(button(waiting, "Skip"));
    expect(waiting.decide).toHaveBeenCalledWith(expect.anything(), { kind: "skipped" });

    // A decision already on its way keeps every control disabled.
    const pending = view({}, { pending: true });
    expect(button(pending, "Staging").matches(":disabled")).toBe(true);
    expect(button(pending, "Write answer").disabled).toBe(true);
    expect(button(pending, "Send").disabled).toBe(true);
    expect(button(pending, "Skip").disabled).toBe(true);
    fireEvent.click(button(pending, "Send"));
    fireEvent.click(button(pending, "Skip"));
    expect(pending.decide).not.toHaveBeenCalled();

    const answered = view({ decision: { kind: "answered", text: "Production", option: 1 } });
    expect(answered.container.textContent).toContain("Production");
    expect(answered.queryByRole("button")).toBeNull();

    const skipped = view({ decision: { kind: "skipped" } });
    expect(skipped.container.textContent).toContain("Skipped");
    expect(skipped.queryByRole("button")).toBeNull();

    const expired = view({ expired: true });
    expect(expired.container.textContent).toContain("Question expired");
    expect(expired.queryByRole("button")).toBeNull();

    const closed = view({}, { closed: true });
    expect(closed.container.textContent).toContain("Question closed");
    expect(closed.queryByRole("button")).toBeNull();

    // The supporting text only explains how to answer; every terminal Card
    // keeps the question and the answer or end it recorded.
    for (const card of [answered, skipped, expired, closed]) {
      expect(card.container.textContent).not.toContain("Choose one.");
    }
  });

  it("shows the record's deadline without waiting for a local timer", () => {
    const screen = view({ expires_at: new Date(Date.now() + 120_000).toISOString() });
    expect(screen.container.textContent).toContain("Expires in 2 min");
  });

  it("freezes a form answer as its multi-line summary without controls", () => {
    const screen = view(
      {
        input: formInput,
        decision: {
          kind: "answered",
          text: "Environment: Production\nRelease name: Spring",
        },
      },
      { text: "Plan the release" },
    );
    expect(screen.container.querySelector(".question__answer")?.textContent).toBe(
      "Environment: Production\nRelease name: Spring",
    );
    expect(screen.container.querySelector("form")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("radio")).toBeNull();
    expect(screen.queryByRole("checkbox")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.container.textContent).not.toContain("You can answer just some of these.");
  });

  it("keeps a multi-select answer frozen even when its only text is a note", () => {
    const screen = view(
      { input: multiInput, decision: { kind: "answered", text: "Prefer EU" } },
      { text: "Which regions?" },
    );
    expect(screen.container.querySelector(".question__answer")?.textContent).toBe("Prefer EU");
    expect(screen.container.querySelector("form")).toBeNull();
    expect(screen.queryByRole("checkbox")).toBeNull();
  });
});

describe("QuestionCard multi-select", () => {
  it("checks options, toggles off, and requires a choice or a note before sending", () => {
    const screen = view({ input: multiInput }, { text: "Which regions?" });
    const send = button(screen, "Send");
    expect(send.disabled).toBe(true);
    expect(screen.queryByRole("button", { name: "EU" })).toBeNull();
    expect(screen.container.textContent).toContain("Choose any that apply.");
    const eu = screen.getByRole<HTMLInputElement>("checkbox", { name: "EU" });
    const us = screen.getByRole<HTMLInputElement>("checkbox", { name: "US" });
    const asia = screen.getByRole<HTMLInputElement>("checkbox", { name: "Asia" });
    expect(eu.checked).toBe(false);
    expect(us.checked).toBe(false);
    expect(asia.checked).toBe(false);

    flush(() => fireEvent.click(eu));
    flush(() => fireEvent.click(asia));
    expect(eu.checked).toBe(true);
    expect(us.checked).toBe(false);
    expect(asia.checked).toBe(true);
    expect(send.disabled).toBe(false);
    expect(lastDraft(screen)).toMatchObject({ option: null, options: [0, 2], text: "" });

    // Unchecking every box disables Send again.
    flush(() => fireEvent.click(eu));
    flush(() => fireEvent.click(asia));
    expect(eu.checked).toBe(false);
    expect(asia.checked).toBe(false);
    expect(send.disabled).toBe(true);

    // Choose two and add a note; the decision names both options and the note.
    flush(() => fireEvent.click(eu));
    flush(() => fireEvent.click(asia));
    flush(() => fireEvent.click(button(screen, "Add a note")));
    type(screen, "Use EU hosts");
    flush(() => fireEvent.click(send));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "EU, Asia\nUse EU hosts",
      options: [0, 2],
    });
    expect(decisionOf(screen)).not.toHaveProperty("option");
  });

  it("sends a note alone without an options field", () => {
    const screen = view({ input: multiInput }, { text: "Which regions?" });
    flush(() => fireEvent.click(button(screen, "Write answer")));
    type(screen, "Prefer EU");
    expect(button(screen, "Send").disabled).toBe(false);
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen)).toEqual({ kind: "answered", text: "Prefer EU" });
    expect(decisionOf(screen)).not.toHaveProperty("options");
  });

  it("restores an initial multi draft and shows its note in place", () => {
    const screen = view(
      { input: multiInput },
      { text: "Which regions?", initialDraft: { options: [2, 0, 9], text: "Keep EU" } },
    );
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "EU" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Asia" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "US" }).checked).toBe(false);
    expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Your answer" }).value).toBe(
      "Keep EU",
    );
    expect(screen.queryByRole("button", { name: "Write answer" })).toBeNull();
    expect(button(screen, "Send").disabled).toBe(false);
  });
});

describe("QuestionCard short form", () => {
  it("renders all four field kinds unselected and keeps an empty form unsent", () => {
    const screen = view({ input: formInput }, { text: "Plan the release" });
    expect(screen.container.textContent).toContain("You can answer just some of these.");
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Staging" }).checked).toBe(false);
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Production" }).checked).toBe(false);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Lint" }).checked).toBe(false);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Tests" }).checked).toBe(false);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Docs" }).checked).toBe(false);
    const text = screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" });
    expect(text.value).toBe("");
    expect(text.getAttribute("placeholder")).toBe("e.g. Spring");
    expect(screen.getByRole("button", { name: "Tell everyone" }).getAttribute("aria-pressed")).toBe(
      "false",
    );
    expect(screen.getByRole("button", { name: "Keep quiet" }).getAttribute("aria-pressed")).toBe(
      "false",
    );
    for (const control of screen.container.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>(
      "input, textarea",
    )) {
      expect(control.required).toBe(false);
    }
    const send = button(screen, "Send");
    expect(send.disabled).toBe(true);
    expect(screen.container.textContent).not.toContain("*");

    // Letters belong to the single-question choices, not to a form.
    pressKey("b");
    pressKey("a");
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Staging" }).checked).toBe(false);
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Production" }).checked).toBe(false);

    // Whitespace alone is not an answer.
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" }), {
        target: { value: "   " },
      }),
    );
    flush(() => fireEvent.click(button(screen, "Add a note")));
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" }), {
        target: { value: "  " },
      }),
    );
    expect(send.disabled).toBe(true);
    const form = screen.container.querySelector("form");
    if (!form) throw new Error("no question form");
    flush(() => fireEvent.submit(form));
    expect(screen.decide).not.toHaveBeenCalled();
    flush(() => fireEvent.click(button(screen, "Skip")));
    expect(decisionOf(screen)).toEqual({ kind: "skipped" });
  });

  it("keeps a form's note folded until asked for and never folds written words away", async () => {
    const screen = view({ input: formInput }, { text: "Plan the release" });
    expect(screen.queryByRole("textbox", { name: "Note" })).toBeNull();
    const open = button(screen, "Add a note");
    expect(open.getAttribute("aria-expanded")).toBe("false");

    // Opening mounts and focuses the field; an empty field folds back.
    flush(() => fireEvent.click(open));
    const note = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" });
    await Promise.resolve();
    expect(document.activeElement).toBe(note);
    expect(button(screen, "Collapse").getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(button(screen, "Collapse")));
    expect(screen.queryByRole("textbox", { name: "Note" })).toBeNull();

    // Once it holds words, the field stays in view and the fold control goes.
    flush(() => fireEvent.click(button(screen, "Add a note")));
    const reopened = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" });
    flush(() => fireEvent.input(reopened, { target: { value: "Use EU hosts" } }));
    expect(screen.queryByRole("button", { name: "Collapse" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Add a note" })).toBeNull();
    expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" })).toBe(reopened);

    // The note still joins the short form's answer summary.
    flush(() =>
      fireEvent.click(screen.getByRole<HTMLInputElement>("radio", { name: "Production" })),
    );
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "Environment: Production\nNote: Use EU hosts",
      answers: [{ id: "env", option: 1 }],
    });
  });

  it("submits only the answered fields when the form is partly filled", () => {
    const screen = view({ input: formInput }, { text: "Plan the release" });
    flush(() =>
      fireEvent.click(screen.getByRole<HTMLInputElement>("radio", { name: "Production" })),
    );
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" }), {
        target: { value: "Spring" },
      }),
    );
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Production" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Lint" }).checked).toBe(false);
    expect(screen.getByRole("button", { name: "Tell everyone" }).getAttribute("aria-pressed")).toBe(
      "false",
    );
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "Environment: Production\nRelease name: Spring",
      answers: [
        { id: "env", option: 1 },
        { id: "name", text: "Spring" },
      ],
    });
  });

  it("submits every field kind with custom boolean labels and a closing note", () => {
    const screen = view({ input: formInput }, { text: "Plan the release" });
    flush(() =>
      fireEvent.click(screen.getByRole<HTMLInputElement>("radio", { name: "Production" })),
    );
    flush(() => fireEvent.click(screen.getByRole<HTMLInputElement>("checkbox", { name: "Lint" })));
    flush(() => fireEvent.click(screen.getByRole<HTMLInputElement>("checkbox", { name: "Docs" })));
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" }), {
        target: { value: "Spring" },
      }),
    );
    flush(() => fireEvent.click(button(screen, "Tell everyone")));
    expect(screen.getByRole("button", { name: "Tell everyone" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect(screen.getByRole("button", { name: "Keep quiet" }).getAttribute("aria-pressed")).toBe(
      "false",
    );
    flush(() => fireEvent.click(button(screen, "Add a note")));
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" }), {
        target: { value: "Use EU hosts" },
      }),
    );
    expect(lastDraft(screen)).toMatchObject({
      text: "Use EU hosts",
      answers: {
        env: { option: 1 },
        checks: { options: [0, 2] },
        name: { text: "Spring" },
        notify: { boolean: true },
      },
    });
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: [
        "Environment: Production",
        "Checks: Lint, Docs",
        "Release name: Spring",
        "Notify the team: Tell everyone",
        "Note: Use EU hosts",
      ].join("\n"),
      answers: [
        { id: "env", option: 1 },
        { id: "checks", options: [0, 2] },
        { id: "name", text: "Spring" },
        { id: "notify", boolean: true },
      ],
    });
  });

  it("uses localized yes and no labels when a boolean names no custom labels", () => {
    const screen = view(
      {
        input: {
          text: "Confirm the release",
          fields: [
            { id: "proceed", label: "Proceed", kind: "boolean" },
            { id: "where", label: "Where", kind: "choice", options: ["Staging", "Production"] },
          ],
        },
      },
      { text: "Confirm the release" },
    );
    expect(button(screen, "Yes").getAttribute("aria-pressed")).toBe("false");
    expect(button(screen, "No").getAttribute("aria-pressed")).toBe("false");
    flush(() => fireEvent.click(button(screen, "No")));
    expect(button(screen, "No").getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "Proceed: No",
      answers: [{ id: "proceed", boolean: false }],
    });
  });

  it("clears a boolean when its chosen side is clicked again and lets it be answered again", () => {
    const screen = view({ input: formInput }, { text: "Plan the release" });
    const yes = () => button(screen, "Tell everyone");
    const no = () => button(screen, "Keep quiet");

    flush(() => fireEvent.click(yes()));
    expect(yes().getAttribute("aria-pressed")).toBe("true");
    // Clicking the chosen side clears the field back to unanswered.
    flush(() => fireEvent.click(yes()));
    expect(yes().getAttribute("aria-pressed")).toBe("false");
    expect(no().getAttribute("aria-pressed")).toBe("false");
    expect(button(screen, "Send").disabled).toBe(true);
    expect(lastDraft(screen)?.answers).toEqual({});

    // A cleared boolean stays out of a partly answered form's answers.
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" }), {
        target: { value: "Spring" },
      }),
    );
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "Release name: Spring",
      answers: [{ id: "name", text: "Spring" }],
    });

    // The cleared field can be chosen again.
    flush(() => fireEvent.click(no()));
    expect(no().getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(no()));
    expect(no().getAttribute("aria-pressed")).toBe("false");
    flush(() => fireEvent.click(yes()));
    expect(yes().getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen, 1)).toEqual({
      kind: "answered",
      text: "Release name: Spring\nNotify the team: Tell everyone",
      answers: [
        { id: "name", text: "Spring" },
        { id: "notify", boolean: true },
      ],
    });
  });

  it("sends a note on its own without structured answers", () => {
    const screen = view({ input: formInput }, { text: "Plan the release" });
    flush(() => fireEvent.click(button(screen, "Add a note")));
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" }), {
        target: { value: "Call first" },
      }),
    );
    expect(button(screen, "Send").disabled).toBe(false);
    flush(() => fireEvent.click(button(screen, "Send")));
    const decision = decisionOf(screen);
    expect(decision).toEqual({ kind: "answered", text: "Note: Call first" });
    expect(decision).not.toHaveProperty("answers");
    expect(decision).not.toHaveProperty("option");
    expect(decision).not.toHaveProperty("options");
  });

  it("restores an initial form draft and keeps confirmed labels editable", () => {
    const screen = view(
      { input: formInput },
      {
        text: "Plan the release",
        initialDraft: {
          answers: {
            env: { option: 1 },
            checks: { options: [1, 5, 1] },
            name: { text: "Spring" },
            notify: { boolean: true },
          },
          text: "Keep the window",
        },
      },
    );
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Production" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Lint" }).checked).toBe(false);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Tests" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Docs" }).checked).toBe(false);
    expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" }).value).toBe(
      "Spring",
    );
    expect(screen.getByRole("button", { name: "Tell everyone" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" }).value).toBe(
      "Keep the window",
    );
    expect(screen.queryByRole("button", { name: "Add a note" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Collapse" })).toBeNull();
    flush(() => fireEvent.click(button(screen, "Send")));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: [
        "Environment: Production",
        "Checks: Tests",
        "Release name: Spring",
        "Notify the team: Tell everyone",
        "Note: Keep the window",
      ].join("\n"),
      answers: [
        { id: "env", option: 1 },
        { id: "checks", options: [1] },
        { id: "name", text: "Spring" },
        { id: "notify", boolean: true },
      ],
    });
  });

  it("summarizes Chinese labels with the Chinese list separator", () => {
    flush(() => setLocale("zh-CN"));
    const screen = view(
      {
        input: {
          text: "确认发布",
          fields: [
            { id: "env", label: "环境", kind: "choice", options: ["预发布", "生产"] },
            { id: "checks", label: "检查", kind: "multi_choice", options: ["格式", "测试"] },
            { id: "ok", label: "是否发布", kind: "boolean" },
          ],
        },
      },
      { text: "确认发布" },
    );
    expect(screen.container.textContent).toContain("可以只回答一部分。");
    expect(screen.getByRole("button", { name: "是" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "否" })).toBeTruthy();
    flush(() => fireEvent.click(screen.getByRole("radio", { name: "生产" })));
    flush(() => fireEvent.click(screen.getByRole("checkbox", { name: "格式" })));
    flush(() => fireEvent.click(screen.getByRole("checkbox", { name: "测试" })));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "是" })));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "添加说明" })));
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "补充说明" }), {
        target: { value: "先通知我" },
      }),
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: "发送回答" })));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "环境: 生产\n检查: 格式、测试\n是否发布: 是\n补充说明: 先通知我",
      answers: [
        { id: "env", option: 1 },
        { id: "checks", options: [0, 1] },
        { id: "ok", boolean: true },
      ],
    });
  });
});

describe("QuestionCard keyboard", () => {
  it("chooses single options with A–F and submits with Cmd/Ctrl+Enter", () => {
    const screen = view();
    pressKey("b");
    expect(button(screen, "Production").getAttribute("aria-pressed")).toBe("true");
    pressKey("a");
    expect(button(screen, "Staging").getAttribute("aria-pressed")).toBe("true");
    expect(button(screen, "Production").getAttribute("aria-pressed")).toBe("false");

    // Modifier combos, out-of-range letters, and IME composition do not pick.
    pressKey("b", { ctrlKey: true });
    pressKey("f");
    pressKey("b", { isComposing: true });
    pressKey("b", { keyCode: 229 });
    expect(button(screen, "Production").getAttribute("aria-pressed")).toBe("false");

    pressKey("Enter", { ctrlKey: true });
    expect(decisionOf(screen)).toEqual({ kind: "answered", text: "Staging", option: 0 });
  });

  it("toggles multi-select checkboxes with A–F and skips typing targets", () => {
    const screen = view({ input: multiInput }, { text: "Which regions?" });
    pressKey("a");
    pressKey("c");
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "EU" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "Asia" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "US" }).checked).toBe(false);
    pressKey("a");
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "EU" }).checked).toBe(false);
    expect(button(screen, "Send").disabled).toBe(false);

    flush(() => fireEvent.click(button(screen, "Add a note")));
    const note = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Your answer" });
    flush(() => fireEvent.keyDown(note, { key: "b" }));
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "US" }).checked).toBe(false);
  });

  it("leaves A–F to typing targets and drops the listener when unmounted", () => {
    const screen = view();
    flush(() => fireEvent.click(button(screen, "Write answer")));
    const note = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Your answer" });
    flush(() => fireEvent.keyDown(note, { key: "b" }));
    expect(button(screen, "Staging").getAttribute("aria-pressed")).toBe("false");
    expect(button(screen, "Production").getAttribute("aria-pressed")).toBe("false");

    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    document.body.append(editable);
    flush(() => fireEvent.keyDown(editable, { key: "b" }));
    editable.remove();
    expect(button(screen, "Production").getAttribute("aria-pressed")).toBe("false");

    pressKey("b");
    expect(button(screen, "Production").getAttribute("aria-pressed")).toBe("true");
    screen.unmount();
    flush(() => fireEvent.keyDown(document.body, { key: "Enter", metaKey: true }));
    expect(screen.decide).not.toHaveBeenCalled();
  });

  it("submits a form with Ctrl/Cmd+Enter from its fields without stealing other inputs", () => {
    const screen = view({ input: formInput }, { text: "Plan the release" });
    // Nothing answered yet: the shortcut leaves the form alone.
    pressKey("Enter", { metaKey: true });
    expect(screen.decide).not.toHaveBeenCalled();

    flush(() =>
      fireEvent.click(screen.getByRole<HTMLInputElement>("radio", { name: "Production" })),
    );
    const name = screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" });
    flush(() => fireEvent.input(name, { target: { value: "Spring" } }));

    // IME composition does not submit the form.
    flush(() => fireEvent.keyDown(name, { key: "Enter", metaKey: true, isComposing: true }));
    flush(() => fireEvent.keyDown(name, { key: "Enter", metaKey: true, keyCode: 229 }));
    expect(screen.decide).not.toHaveBeenCalled();

    // Another field outside the Card keeps its own Cmd+Enter.
    const outside = document.createElement("input");
    document.body.append(outside);
    flush(() => fireEvent.keyDown(outside, { key: "Enter", metaKey: true }));
    expect(screen.decide).not.toHaveBeenCalled();
    outside.remove();

    flush(() => fireEvent.keyDown(name, { key: "Enter", ctrlKey: true }));
    expect(screen.decide).toHaveBeenCalledTimes(1);
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "Environment: Production\nRelease name: Spring",
      answers: [
        { id: "env", option: 1 },
        { id: "name", text: "Spring" },
      ],
    });
  });

  it("gates A–F and Ctrl/Cmd+Enter to the focused card when two Cards wait", () => {
    const firstDecide = vi.fn<(question: QuestionView, decision: QuestionDecision) => void>();
    const secondDecide = vi.fn<(question: QuestionView, decision: QuestionDecision) => void>();
    const firstQuestion = { ...question, question: "q1", message: "m1" };
    const secondQuestion = { ...question, question: "q2", message: "m2" };
    const screen = render(() => (
      <>
        <QuestionCard
          question={firstQuestion}
          text="Which environment?"
          viewer="u1"
          actingName="Ada"
          pending={false}
          onDecide={firstDecide}
        />
        <QuestionCard
          question={secondQuestion}
          text="Which environment?"
          viewer="u1"
          actingName="Ada"
          pending={false}
          onDecide={secondDecide}
        />
      </>
    ));
    const articles = screen.container.querySelectorAll<HTMLElement>("article.question");
    const first = articles[0];
    const second = articles[1];
    if (!first || !second) throw new Error("expected two Question Cards");
    const firstView = within(first);
    const secondView = within(second);
    const firstStaging = firstView.getByRole<HTMLButtonElement>("button", { name: "Staging" });
    const secondStaging = secondView.getByRole<HTMLButtonElement>("button", { name: "Staging" });
    const pressed = (target: HTMLButtonElement) => target.getAttribute("aria-pressed");

    // Focus outside both Cards: the letter and the shortcut leave both alone.
    pressKey("a");
    pressKey("Enter", { ctrlKey: true });
    expect(pressed(firstStaging)).toBe("false");
    expect(pressed(secondStaging)).toBe("false");
    expect(firstDecide).not.toHaveBeenCalled();
    expect(secondDecide).not.toHaveBeenCalled();

    // A focused Card with nothing to send yet leaves the shortcut alone.
    firstStaging.focus();
    pressKey("Enter", { ctrlKey: true }, firstStaging);
    expect(firstDecide).not.toHaveBeenCalled();
    expect(secondDecide).not.toHaveBeenCalled();

    // Focus inside the first Card: A chooses only that Card's first row.
    pressKey("a", {}, firstStaging);
    expect(pressed(firstStaging)).toBe("true");
    expect(firstView.getByRole("button", { name: "Production" }).getAttribute("aria-pressed")).toBe(
      "false",
    );
    expect(pressed(secondStaging)).toBe("false");
    expect(
      secondView.getByRole("button", { name: "Production" }).getAttribute("aria-pressed"),
    ).toBe("false");

    // The shortcut answers only the focused Card, and only when it can submit.
    secondStaging.focus();
    pressKey("Enter", { metaKey: true }, secondStaging);
    expect(firstDecide).not.toHaveBeenCalled();
    expect(secondDecide).not.toHaveBeenCalled();

    // Give the second Card an answer too, from inside that Card. Both Cards can
    // submit now, so every shortcut guard below would fail if it leaked to the
    // other Card or to the page.
    pressKey("b", {}, secondStaging);
    expect(pressed(secondStaging)).toBe("false");
    expect(
      secondView.getByRole("button", { name: "Production" }).getAttribute("aria-pressed"),
    ).toBe("true");
    expect(pressed(firstStaging)).toBe("true");

    // With nothing focused inside either Card, neither the letter nor the
    // shortcut reaches a Card that can submit.
    pressKey("a");
    pressKey("Enter", { ctrlKey: true });
    expect(pressed(firstStaging)).toBe("true");
    expect(
      secondView.getByRole("button", { name: "Production" }).getAttribute("aria-pressed"),
    ).toBe("true");
    expect(firstDecide).not.toHaveBeenCalled();
    expect(secondDecide).not.toHaveBeenCalled();

    secondStaging.focus();
    pressKey("Enter", { metaKey: true }, secondStaging);
    expect(secondDecide).toHaveBeenCalledTimes(1);
    expect(secondDecide).toHaveBeenCalledWith(expect.objectContaining({ question: "q2" }), {
      kind: "answered",
      text: "Production",
      option: 1,
    });
    expect(firstDecide).not.toHaveBeenCalled();

    firstStaging.focus();
    pressKey("Enter", { metaKey: true }, firstStaging);
    expect(firstDecide).toHaveBeenCalledTimes(1);
    expect(firstDecide).toHaveBeenCalledWith(expect.objectContaining({ question: "q1" }), {
      kind: "answered",
      text: "Staging",
      option: 0,
    });
    expect(secondDecide).toHaveBeenCalledTimes(1);
  });
});

describe("QuestionCard embedded", () => {
  it("keeps the form detail, note, and Answer label in a dock", () => {
    const screen = view(
      { input: { ...formInput, detail: "The Group needs these." } },
      { text: "", embedded: true },
    );
    expect(screen.container.querySelector(".approval__head")).toBeNull();
    expect(screen.container.querySelector("h2")).toBeNull();
    expect(screen.container.textContent).toContain("The Group needs these.");
    expect(screen.getByRole("textbox", { name: "Note" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add a note" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Collapse" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Write answer" })).toBeNull();
    flush(() => fireEvent.click(screen.getByRole<HTMLInputElement>("radio", { name: "Staging" })));
    const submit = button(screen, "Answer");
    expect(submit.disabled).toBe(false);
    flush(() => fireEvent.click(submit));
    expect(decisionOf(screen)).toEqual({
      kind: "answered",
      text: "Environment: Staging",
      answers: [{ id: "env", option: 0 }],
    });
  });

  it("keeps the multi note in view without a fold toggle in a dock", () => {
    const screen = view({ input: multiInput }, { text: "", embedded: true });
    expect(screen.getByRole("textbox", { name: "Your answer" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Write answer" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Collapse" })).toBeNull();
  });
});
