import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { QuestionDecision, QuestionView } from "@/shared/api";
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

function view(
  overrides: Partial<QuestionView> = {},
  options: { viewer?: string; text?: string; pending?: boolean; closed?: boolean } = {},
) {
  const decide = vi.fn<(question: QuestionView, decision: QuestionDecision) => void>();
  const screen = render(() => (
    <QuestionCard
      question={{ ...question, ...overrides }}
      text={options.text ?? "Which environment?"}
      viewer={options.viewer ?? "u1"}
      actingName="Ada"
      pending={options.pending ?? false}
      closed={options.closed}
      onDecide={decide}
    />
  ));
  return { ...screen, decide };
}

function button(screen: ReturnType<typeof view>, name: string) {
  return screen.getByRole<HTMLButtonElement>("button", { name });
}

function type(screen: ReturnType<typeof view>, value: string) {
  flush(() =>
    fireEvent.input(screen.getByRole("textbox", { name: "Your answer" }), {
      target: { value },
    }),
  );
}

afterEach(cleanup);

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
});
