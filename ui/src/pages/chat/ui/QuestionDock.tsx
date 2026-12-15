import { createSignal, Show } from "solid-js";
import type { BotPicture, QuestionDecision, QuestionView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { QuestionCard } from "@/shared/ui/AnswerCards";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import "./QuestionDock.css";

interface QuestionDockProps {
  question: QuestionView;
  heading: string;
  authorName: string;
  authorPicture?: BotPicture | null;
  // Pending Questions left in this Thread, including the current one.
  count: number;
  pending: boolean;
  error?: string | null;
  onDecide: (question: QuestionView, decision: QuestionDecision) => void;
  initialDraft?: { option: number | null; text: string };
  onDraftChange?: (draft: { option: number | null; text: string }) => void;
}

// A pending Group Question lives at the foot of its Thread and replaces the
// ordinary reply composer. The Card keeps its own draft while folded, so
// folding is only a reading aid: it neither skips nor sends the answer.
export default function QuestionDock(props: QuestionDockProps) {
  const [folded, setFolded] = createSignal(false);
  const [confirmSkip, setConfirmSkip] = createSignal(false);
  const [hasDraft, setHasDraft] = createSignal(false);
  const bodyId = () => `question-dock-body-${props.question.question}`;

  const toggleFold = () => {
    setConfirmSkip(false);
    setFolded((value) => !value);
  };

  const label = () =>
    t(folded() ? "group.question.expand" : "group.question.collapse", {
      question: props.heading,
    }) + (folded() && hasDraft() ? ` (${t("group.question.draft")})` : "");

  const decide = (question: QuestionView, decision: QuestionDecision) => {
    if (decision.kind === "skipped") {
      setConfirmSkip(true);
      return;
    }
    setConfirmSkip(false);
    props.onDecide(question, decision);
  };

  return (
    <section class="question-dock" aria-label={props.heading}>
      <button
        class="question-dock__head"
        type="button"
        aria-expanded={folded() ? "false" : "true"}
        aria-controls={bodyId()}
        aria-label={label()}
        onClick={toggleFold}
      >
        <BotAvatar name={props.authorName} picture={props.authorPicture} size="sm" />
        <span class="question-dock__heading">{props.heading}</span>
        <Show when={props.count > 1}>
          <span class="question-dock__count">
            {t("group.question.remaining", { count: props.count - 1 })}
          </span>
        </Show>
        <Show when={folded() && hasDraft()}>
          <span class="question-dock__draft">{t("group.question.draftShort")}</span>
        </Show>
        <Icon name={folded() ? "chevron-up" : "chevron-down"} size="sm" />
      </button>
      <div class="question-dock__body" id={bodyId()} hidden={folded()}>
        <QuestionCard
          question={props.question}
          text={props.heading}
          viewer=""
          canAnswer
          actingName={props.authorName}
          pending={props.pending || confirmSkip()}
          embedded
          initialOption={props.initialDraft?.option ?? null}
          initialText={props.initialDraft?.text ?? ""}
          onDraftChange={(draft) => {
            setHasDraft(draft.option !== null || draft.text.trim() !== "");
            props.onDraftChange?.(draft);
          }}
          onDecide={decide}
        />
        <Show when={confirmSkip()}>
          <div class="question-dock__confirm">
            <span>{t("group.question.skipConfirm")}</span>
            <button
              class="btn btn--ghost"
              type="button"
              disabled={props.pending}
              onClick={() => setConfirmSkip(false)}
            >
              {t("group.question.cancel")}
            </button>
            <button
              class="btn btn--primary"
              type="button"
              disabled={props.pending}
              onClick={() => {
                setConfirmSkip(false);
                props.onDecide(props.question, { kind: "skipped" });
              }}
            >
              {t("group.question.confirmSkip")}
            </button>
          </div>
        </Show>
      </div>
      <Show when={props.error}>
        <p class="question-dock__error" role="alert">
          {props.error}
        </p>
      </Show>
    </section>
  );
}
