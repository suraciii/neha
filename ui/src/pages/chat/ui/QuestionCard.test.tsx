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

function view(overrides: Partial<QuestionView> = {}, viewer = "u1", text = "Which environment?") {
  const decide = vi.fn<(question: QuestionView, decision: QuestionDecision) => void>();
  const screen = render(() => (
    <QuestionCard
      question={{ ...question, ...overrides }}
      text={text}
      viewer={viewer}
      actingName="Ada"
      pending={false}
      onDecide={decide}
    />
  ));
  return { ...screen, decide };
}

afterEach(cleanup);

describe("QuestionCard", () => {
  it("shows the recorded question and lets only the acting User answer", () => {
    const mine = view();
    expect(mine.container.querySelector("h2")?.textContent).toBe("Which environment?");
    expect(mine.container.querySelector("h3")).toBeNull();
    expect(mine.container.textContent).toContain("Choose one.");
    flush(() => fireEvent.click(mine.getByRole("button", { name: "Staging" })));
    expect(mine.getByRole("button", { name: "Staging" }).getAttribute("aria-pressed")).toBe("true");
    // A choice is the ink button; every other option keeps a visible quiet edge.
    expect(mine.getByRole("button", { name: "Staging" }).classList.contains("btn--primary")).toBe(
      true,
    );
    expect(mine.getByRole("button", { name: "Production" }).classList.contains("btn--quiet")).toBe(
      true,
    );
    flush(() => fireEvent.input(mine.getByRole("textbox"), { target: { value: "Use EU hosts" } }));
    fireEvent.click(mine.getByRole("button", { name: "Send" }));
    expect(mine.decide).toHaveBeenCalledWith(expect.objectContaining({ question: "q1" }), {
      kind: "answered",
      text: "Staging\nUse EU hosts",
      option: 0,
    });

    const other = view({}, "u2");
    expect(other.queryByRole("button", { name: "Send" })).toBeNull();
    expect(other.queryByRole("textbox")).toBeNull();
    expect(other.container.textContent).toContain("Waiting for Ada to answer");
  });

  it("names the Question from its recorded words when the Message carries none", () => {
    // A record can carry a Card without repeating the Question in the Message
    // text: the Card names itself from the input it recorded.
    const fallback = view({}, "u1", "   ");
    expect(fallback.container.querySelector(".approval__head h2")?.textContent).toBe(
      "Which environment?",
    );

    // With no words anywhere, the head renders no empty heading.
    const bare = view({ input: { text: "", options: ["Staging"] } }, "u1", "");
    expect(bare.container.querySelector(".approval__head h2")).toBeNull();
    expect(bare.container.querySelector(".approval__head h3")).toBeNull();
    expect(bare.getByRole("button", { name: "Staging" })).toBeTruthy();
  });

  it("sends Skip and shows terminal states without controls", () => {
    const waiting = view();
    fireEvent.click(waiting.getByRole("button", { name: "Skip" }));
    expect(waiting.decide).toHaveBeenCalledWith(expect.anything(), { kind: "skipped" });

    const answered = view({ decision: { kind: "answered", text: "Production", option: 1 } });
    expect(answered.container.textContent).toContain("Production");
    expect(answered.queryByRole("button")).toBeNull();

    const skipped = view({ decision: { kind: "skipped" } });
    expect(skipped.container.textContent).toContain("Skipped");
    expect(skipped.queryByRole("button")).toBeNull();

    const expired = view({ expired: true });
    expect(expired.container.textContent).toContain("Question expired");
    expect(expired.queryByRole("button")).toBeNull();

    const closed = render(() => (
      <QuestionCard
        question={question}
        text="Which environment?"
        viewer="u1"
        actingName="Ada"
        pending={false}
        closed
        onDecide={() => undefined}
      />
    ));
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
