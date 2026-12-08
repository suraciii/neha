import { createSignal, For, Show } from "solid-js";
import type { QuestionDecision, QuestionView } from "@/shared/api";
import { t } from "@/shared/i18n";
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
}

export default function QuestionCard(props: QuestionCardProps) {
  const [option, setOption] = createSignal<number | null>(null);
  const [text, setText] = createSignal("");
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
  const answer = (decision: QuestionDecision) => {
    if (!mine() || !waiting() || props.pending) return;
    props.onDecide(props.question, decision);
  };
  const send = (event: SubmitEvent) => {
    event.preventDefault();
    const typed = text().trim();
    const picked = option();
    if (typed === "" && picked === null) return;
    const chosen = picked === null ? null : props.question.input.options?.[picked];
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

  return (
    <article
      class="approval question"
      aria-live="polite"
      data-question={props.question.question}
      tabindex={-1}
    >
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
          <Icon name="check" size="sm" />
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
          <Show when={(props.question.input.options?.length ?? 0) > 0}>
            <fieldset class="question__options">
              <legend class="sr-only">{t("chat.question.options")}</legend>
              <For each={props.question.input.options ?? []}>
                {(choice, index) => (
                  <button
                    class={`btn question__option${option() === index() ? " btn--primary" : " btn--quiet"}`}
                    type="button"
                    aria-pressed={option() === index() ? "true" : "false"}
                    onClick={() => setOption(option() === index() ? null : index())}
                  >
                    {choice}
                  </button>
                )}
              </For>
            </fieldset>
          </Show>
          <label class="field">
            <span class="field__label">{t("chat.question.answer")}</span>
            <textarea
              class="input question__text"
              name="question_answer"
              rows={2}
              value={text()}
              onInput={(event) => setText(event.currentTarget.value)}
            />
          </label>
          <Show when={remaining() !== null}>
            <p class="question__time" role="status">
              {t("chat.question.remaining", { minutes: remaining() ?? 0 })}
            </p>
          </Show>
          <div class="approval__actions">
            <button
              class="btn btn--primary"
              type="submit"
              disabled={props.pending || (text().trim() === "" && option() === null)}
            >
              {t("chat.question.send")}
            </button>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.pending}
              onClick={() => answer({ kind: "skipped" })}
            >
              {t("chat.question.skip")}
            </button>
          </div>
        </form>
      </Show>
    </article>
  );
}
