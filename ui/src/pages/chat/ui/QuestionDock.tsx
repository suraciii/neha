import { createSignal, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotPicture, QuestionDecision, QuestionView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { hasQuestionDraft, QuestionCard, type QuestionDraft } from "@/widgets/answer-cards";
import "./QuestionDock.css";

interface QuestionDockProps {
  question: QuestionView;
  // The signed-in reader, so a Question without `direct` still recognizes
  // the acting User as the direct responder.
  viewer: string;
  heading: string;
  authorName: string;
  actingName: string;
  authorPicture?: BotPicture | null;
  // Pending Questions left in this Thread, including the current one.
  count: number;
  pending: boolean;
  error?: string | null;
  onDecide: (question: QuestionView, decision: QuestionDecision) => void;
  initialDraft?: Partial<QuestionDraft>;
  onDraftChange?: (draft: QuestionDraft) => void;
}

// A pending Group Question lives at the foot of its Thread and replaces the
// ordinary reply composer. The Card keeps its own draft while folded, so
// folding is only a reading aid: it neither skips nor sends the answer.
export default function QuestionDock(props: QuestionDockProps) {
  const [folded, setFolded] = createSignal(false);
  const [confirmSkip, setConfirmSkip] = createSignal(false);
  const [hasDraft, setHasDraft] = createSignal(untrack(() => hasQuestionDraft(props.initialDraft)));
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
      <Button
        variant="ghost"
        class="question-dock__head"
        ariaExpanded={!folded()}
        ariaControls={bodyId()}
        ariaLabel={label()}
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
      </Button>
      <div class="question-dock__body" id={bodyId()} hidden={folded()}>
        <QuestionCard
          question={props.question}
          text={props.heading}
          viewer={props.viewer}
          canAnswer
          waitDirect={props.question.direct}
          actingName={props.actingName}
          pending={props.pending || confirmSkip()}
          embedded
          initialDraft={props.initialDraft}
          onDraftChange={(draft) => {
            setHasDraft(hasQuestionDraft(draft));
            props.onDraftChange?.(draft);
          }}
          onDecide={decide}
        />
        <Show when={confirmSkip()}>
          <InlineConfirm
            armed={true}
            class="question-dock__confirm"
            label={t("group.question.confirmSkip")}
            cancelLabel={t("group.question.cancel")}
            confirmLabel={t("group.question.confirmSkip")}
            hint={t("group.question.skipConfirm")}
            tone="neutral"
            disabled={props.pending}
            working={props.pending}
            onArm={() => {}}
            onCancel={() => setConfirmSkip(false)}
            onConfirm={async () => {
              setConfirmSkip(false);
              props.onDecide(props.question, { kind: "skipped" });
            }}
          />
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
