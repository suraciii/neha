import { createEffect, createSignal, For, Show, untrack } from "solid-js";
import type { QuestionDecision, QuestionView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import "./ApprovalCard.css";

interface QuestionCardProps {
  question: QuestionView;
  text: string;
  viewer: string;
  // Group Post/Manage readers may answer another member's Question. Chats keep
  // the acting User as the only answerer.
  canAnswer?: boolean;
  actingName: string;
  pending: boolean;
  closed?: boolean;
  // A retained Chat whose Bot is no longer available shows details only.
  readOnly?: boolean;
  onDecide: (question: QuestionView, decision: QuestionDecision) => void;
  // A Group Thread renders the pending Question at its foot. The dock owns the
  // heading and collapse control, while the shared Card keeps the same choice,
  // answer and Skip semantics in a flatter body.
  embedded?: boolean;
  // Lets the dock show its draft marker and accessible label without lifting
  // the Card's draft state out of this component.
  onDraftChange?: (draft: { option: number | null; text: string }) => void;
  initialOption?: number | null;
  initialText?: string;
}

const optionLetter = (index: number) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ"[index] ?? String(index + 1);

export default function QuestionCard(props: QuestionCardProps) {
  const [option, setOption] = createSignal<number | null>(
    untrack(() =>
      props.initialOption != null &&
      props.initialOption >= 0 &&
      props.initialOption < (props.question.input.options ?? []).length
        ? props.initialOption
        : null,
    ),
  );
  const [draftOpen, setDraftOpen] = createSignal(false);
  const [text, setText] = createSignal(untrack(() => props.initialText ?? ""));
  let textField: HTMLTextAreaElement | undefined;
  const options = () => props.question.input.options ?? [];
  const hasOptions = () => options().length > 0;
  const mine = () => !props.readOnly && (props.canAnswer ?? props.question.acting === props.viewer);
  const answered = () =>
    props.question.expired !== true && props.question.decision?.kind === "answered";
  const skipped = () =>
    props.question.expired !== true && props.question.decision?.kind === "skipped";
  const waiting = () => !answered() && !skipped() && !props.question.expired && !props.closed;
  // The Card's head names the Question. A Message that carries no words of its
  // own falls back to the Question's recorded input; with neither, the head
  // renders no empty heading.
  const heading = () => props.text.trim() || props.question.input.text.trim();
  // Choices are the fast path; a Question with no choices has no other way to
  // answer, so its field stays in view.
  const showText = () => !hasOptions() || draftOpen() || props.embedded === true;
  // A field with words never folds away: Send must not carry text the Card
  // stops showing. The control can fold the empty field the User just opened.
  const showToggle = () => !props.embedded && hasOptions() && text().trim() === "";
  const toggleLabel = () => {
    if (draftOpen()) return t("chat.question.collapse");
    return option() === null ? t("chat.question.writeAnswer") : t("chat.question.addNote");
  };
  const toggleDraft = () => {
    const open = !draftOpen();
    setDraftOpen(open);
    if (open) queueMicrotask(() => textField?.focus());
  };
  // An answer picked from the recorded choices keeps the letter the Card's
  // rows use; a typed answer, or an index the record no longer holds, keeps
  // the check mark.
  const answerLetter = () => {
    const decision = props.question.decision;
    if (decision?.kind !== "answered" || typeof decision.option !== "number") return null;
    if (decision.option < 0 || decision.option >= options().length) return null;
    return optionLetter(decision.option);
  };
  const answer = (decision: QuestionDecision) => {
    if (!mine() || !waiting() || props.pending) return;
    props.onDecide(props.question, decision);
  };
  const send = (event: SubmitEvent) => {
    event.preventDefault();
    const typed = text().trim();
    const picked = option();
    if (typed === "" && picked === null) return;
    const chosen = picked === null ? null : options()[picked];
    answer({
      kind: "answered",
      text: [chosen, typed].filter((part) => part !== null && part !== "").join("\n"),
      ...(picked === null ? {} : { option: picked }),
    });
  };
  const remaining = () => {
    const deadline = props.question.expires_at;
    if (!deadline || !waiting()) return null;
    const minutes = Math.ceil((new Date(deadline).getTime() - Date.now()) / 60_000);
    return Math.max(0, minutes);
  };

  createEffect(
    () => ({ option: option(), text: text() }),
    (draft) => {
      props.onDraftChange?.(draft);
    },
  );

  return (
    <article
      class={`approval question${props.embedded ? " question--embedded" : ""}`}
      aria-live="polite"
      data-question={props.question.question}
      tabindex={-1}
    >
      <Show when={!props.embedded}>
        <header class="approval__head">
          <div class="approval__head-text">
            <Show when={heading()}>
              <h2>{heading()}</h2>
            </Show>
            {/* The supporting text explains how to answer; once the Question is
              answered, skipped, or closed it is no longer an instruction. */}
            <Show when={waiting() && props.question.input.detail}>
              {(detail) => <p class="question__detail">{detail()}</p>}
            </Show>
          </div>
        </header>
      </Show>
      {/* An embedded dock keeps the Card's detail, which the dock heading does
          not repeat, while its own header would duplicate the heading. */}
      <Show when={props.embedded && waiting() && props.question.input.detail}>
        {(detail) => <p class="question__detail">{detail()}</p>}
      </Show>
      <Show when={waiting() && props.readOnly}>
        <p class="question__waiting" role="status">
          {t("roster.noLongerAvailable")}
        </p>
      </Show>
      <Show when={waiting() && !props.readOnly && !mine()}>
        <p class="question__waiting" role="status">
          {t("chat.question.waiting", { name: props.actingName })}
        </p>
      </Show>
      <Show when={answered()}>
        <p class="approval__outcome" role="status">
          <Show when={answerLetter()} fallback={<Icon name="check" size="sm" />}>
            {(letter) => (
              <span class="question__key" aria-hidden="true">
                {letter()}
              </span>
            )}
          </Show>
          <span class="question__answer">
            {props.question.decision?.kind === "answered" ? props.question.decision.text : ""}
          </span>
        </p>
      </Show>
      <Show when={skipped()}>
        <p class="approval__outcome" role="status">
          <Icon name="x" size="sm" />
          {t("chat.question.skipped")}
        </p>
      </Show>
      <Show when={props.question.expired}>
        <p class="approval__outcome approval__outcome--expired" role="status">
          <Icon name="clock" size="sm" />
          {t("chat.question.expired")}
        </p>
      </Show>
      <Show when={props.closed && !answered() && !skipped() && !props.question.expired}>
        <p class="approval__outcome approval__outcome--expired" role="status">
          {t("chat.question.closed")}
        </p>
      </Show>
      <Show when={waiting() && mine()}>
        <form class="question__form" onSubmit={send}>
          <Show when={hasOptions()}>
            <fieldset class="question__options" disabled={props.pending}>
              <legend class="sr-only">{t("chat.question.options")}</legend>
              <For each={options()}>
                {(choice, index) => (
                  <button
                    class="question__option"
                    type="button"
                    aria-pressed={option() === index() ? "true" : "false"}
                    onClick={() => setOption(option() === index() ? null : index())}
                  >
                    <span class="question__key" aria-hidden="true">
                      {optionLetter(index())}
                    </span>
                    <span class="question__label">{choice}</span>
                    <Show when={option() === index()}>
                      <Icon name="check" size="sm" />
                    </Show>
                  </button>
                )}
              </For>
            </fieldset>
          </Show>
          <Show when={showText()}>
            <label class="field">
              <span class="field__label">{t("chat.question.answer")}</span>
              <textarea
                ref={textField}
                class="input question__text"
                name="question_answer"
                rows={2}
                disabled={props.pending}
                value={text()}
                onInput={(event) => setText(event.currentTarget.value)}
              />
            </label>
          </Show>
          <Show when={remaining() !== null}>
            <p class="question__time" role="status">
              {t("chat.question.remaining", { minutes: remaining() ?? 0 })}
            </p>
          </Show>
          <div class="approval__actions">
            <Show when={showToggle()}>
              <Button
                variant="ghost"
                class="question__toggle"
                disabled={props.pending}
                ariaExpanded={draftOpen()}
                onClick={toggleDraft}
              >
                <Icon name={draftOpen() ? "chevron-up" : "edit"} size="sm" />
                {toggleLabel()}
              </Button>
            </Show>
            <Button
              variant="ghost"
              disabled={props.pending}
              onClick={() => answer({ kind: "skipped" })}
            >
              {t("chat.question.skip")}
            </Button>
            <Button
              variant="primary"
              type="submit"
              disabled={props.pending || (text().trim() === "" && option() === null)}
            >
              {props.embedded ? t("group.question.submit") : t("chat.question.send")}
            </Button>
          </div>
        </form>
      </Show>
    </article>
  );
}
