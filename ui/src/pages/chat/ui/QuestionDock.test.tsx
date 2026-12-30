import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { QuestionDecision, QuestionView } from "@/shared/api";
import type { QuestionDraft } from "@/widgets/answer-cards";
import QuestionDock from "./QuestionDock";

const question: QuestionView = {
  question: "q-form",
  answer: null,
  message: "m1",
  run: "r1",
  chat: "g1",
  bot: "b1",
  acting: "u1",
  step: 1,
  index: 0,
  call: "c1",
  input: {
    text: "Plan the release",
    fields: [
      { id: "env", label: "Environment", kind: "choice", options: ["Staging", "Production"] },
      { id: "name", label: "Release name", kind: "text", placeholder: "e.g. Spring" },
    ],
  } as unknown as QuestionView["input"],
  decision: null,
  expired: false,
  expires_at: null,
  closed: false,
  seq: "1",
};

function renderDock(initialDraft?: Partial<QuestionDraft>) {
  const decide = vi.fn<(question: QuestionView, decision: QuestionDecision) => void>();
  const onDraftChange = vi.fn<(draft: QuestionDraft) => void>();
  const screen = render(() => (
    <QuestionDock
      question={question}
      viewer="u1"
      heading="Plan the release"
      authorName="Scout"
      actingName="Ada"
      count={2}
      pending={false}
      initialDraft={initialDraft}
      onDecide={decide}
      onDraftChange={onDraftChange}
    />
  ));
  return { ...screen, decide, onDraftChange };
}

afterEach(cleanup);

describe("QuestionDock", () => {
  it("keeps a form draft when folded and submits the answered fields", () => {
    const screen = renderDock();
    const dock = screen.container.querySelector<HTMLElement>(".question-dock");
    if (!dock) throw new Error("no question dock");
    const head = dock.querySelector<HTMLButtonElement>(".question-dock__head");
    if (!head) throw new Error("no question dock head");
    const body = dock.querySelector<HTMLElement>(".question-dock__body");
    expect(head.getAttribute("aria-expanded")).toBe("true");

    flush(() =>
      fireEvent.click(screen.getByRole<HTMLInputElement>("radio", { name: "Production" })),
    );
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" }), {
        target: { value: "Spring" },
      }),
    );
    flush(() => fireEvent.click(head));
    expect(head.getAttribute("aria-expanded")).toBe("false");
    expect(head.getAttribute("aria-label")).toContain("Has a draft");
    expect(body?.hidden).toBe(true);

    flush(() => fireEvent.click(head));
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Production" }).checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Release name" }).value).toBe(
      "Spring",
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Answer" })));
    expect(screen.decide).toHaveBeenCalledWith(question, {
      kind: "answered",
      text: "Environment: Production\nRelease name: Spring",
      answers: [
        { id: "env", option: 1 },
        { id: "name", text: "Spring" },
      ],
    });
    const calls = screen.onDraftChange.mock.calls;
    expect(calls[calls.length - 1]?.[0]).toMatchObject({
      option: null,
      options: [],
      text: "",
      answers: { env: { option: 1 }, name: { text: "Spring" } },
    });
  });

  it("requires confirmation before skipping and keeps the form draft", () => {
    const screen = renderDock();
    flush(() =>
      fireEvent.input(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" }), {
        target: { value: "Keep this" },
      }),
    );
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Skip" })));
    expect(screen.decide).not.toHaveBeenCalled();
    const confirm = screen.container.querySelector<HTMLElement>(".question-dock__confirm");
    expect(confirm?.textContent).toContain("Skip without sending an answer?");
    const cancel = confirm?.querySelector<HTMLButtonElement>("button");
    if (!cancel) throw new Error("no Cancel control for Skip");
    flush(() => fireEvent.click(cancel));
    expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" }).value).toBe(
      "Keep this",
    );

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Skip" })));
    const submit = [
      ...screen.container.querySelectorAll<HTMLButtonElement>(".question-dock__confirm button"),
    ].find((candidate) => candidate.textContent === "Skip question");
    if (!submit) throw new Error("no confirmation for skipping");
    flush(() => fireEvent.click(submit));
    expect(screen.decide).toHaveBeenCalledWith(question, { kind: "skipped" });
  });

  it("marks a restored draft on a folded dock", () => {
    const screen = renderDock({ answers: { env: { option: 0 } }, text: "" });
    const head = screen.container.querySelector<HTMLButtonElement>(".question-dock__head");
    if (!head) throw new Error("no question dock head");
    flush(() => fireEvent.click(head));
    expect(head.getAttribute("aria-label")).toContain("Has a draft");
    flush(() => fireEvent.click(head));
    expect(screen.getByRole<HTMLInputElement>("radio", { name: "Staging" }).checked).toBe(true);
  });
});
