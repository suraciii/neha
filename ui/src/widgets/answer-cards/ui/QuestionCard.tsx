import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import type { QuestionDecision, QuestionView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import Spinner from "@/shared/ui/Spinner";
import {
  booleanNoLabel,
  booleanYesLabel,
  initialQuestionState,
  normalizeIndices,
  normalizeQuestionDraft,
  type QuestionDecisionView,
  type QuestionDraft,
  type QuestionFieldDraft,
  type QuestionFieldView,
  type QuestionMode,
  questionMode,
  readQuestionInput,
  summarizeFormAnswer,
  summarizeMultiAnswer,
} from "../model/questionCard";
import {
  isQuestionForeground,
  type QuestionShortcutContext,
  questionShortcutHandoffActive,
  questionShortcutHandoffGeneration,
  registerQuestionShortcut,
} from "./questionShortcuts";
import "./ApprovalCard.css";

interface QuestionCardProps {
  question: QuestionView;
  text: string;
  viewer: string;
  // Group Post/Manage readers may answer another member's Question. Chats keep
  // the acting User as the only answerer.
  canAnswer?: boolean;
  // Whether this viewer is the direct (L1) responder. Absent on an older
  // Space, where the acting User is the direct responder.
  waitDirect?: boolean;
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
  // A one-to-one Chat decides a plain single choice from the row the User
  // presses: no Send stands between a two-row answer and the Bot. The Card
  // falls back to its two-step form as soon as a row is chosen, the field is
  // open, or the field holds words. Only a one-to-one Chat passes it; a Group
  // stream, a Board, and a dock keep their two-step answer.
  direct?: boolean;
  // Lets the dock show its draft marker and accessible label without lifting
  // the Card's draft state out of this component.
  onDraftChange?: (draft: QuestionDraft) => void;
  initialDraft?: Partial<QuestionDraft>;
  // A Card the host keeps mounted while hidden (for example a suspended triage
  // deck) yields the global answer keys without dropping its draft state.
  inactive?: boolean;
  // The connection is offline: controls stay visible but cannot commit.
  offline?: boolean;
  // An explicit choice, note edit, or answer is the reader taking over this
  // card; a host with an automatic return-restore cancels that intent.
  onTakeOver?: () => void;
  // Whether this card may answer document-level shortcuts right now. A host
  // with covering dialogs or another top keyboard layer passes a reactive
  // check so keys never reach a card behind an overlay.
  shortcutsEnabled?: () => boolean;
}

const optionLetter = (index: number) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ"[index] ?? String(index + 1);

// How long a pressed one-tap answer waits for the page to report it before the
// rows answer again. The page reports it at once in the ordinary path; only a
// refused send (a role change or an answer/expiry race) waits this long.
const COMMIT_FALLBACK_MS = 2_000;

export default function QuestionCard(props: QuestionCardProps) {
  const input = createMemo(() => readQuestionInput(props.question.input));
  const mode = createMemo<QuestionMode>(() => questionMode(input()));
  const options = () => input().options;
  const fields = () => input().fields;
  const hasOptions = () => options().length > 0;
  const isForm = () => mode() === "form";
  const fieldName = createUniqueId();

  const start = untrack(() => normalizeQuestionDraft(props.initialDraft));
  const initial = untrack(() => initialQuestionState(input(), start));
  const [option, setOption] = createSignal<number | null>(initial.option);
  const [picked, setPicked] = createSignal<number[]>(initial.options);
  const [answers, setAnswers] = createSignal<Record<string, QuestionFieldDraft>>(initial.answers);
  const [text, setText] = createSignal(start.text);
  const [draftOpen, setDraftOpen] = createSignal(start.text.trim() !== "");
  // One tap owns the Card's decision until the page takes it over or clearly
  // drops it. SolidJS 2.0 defers signal commits across a single task, so
  // `committingSync` blocks same-task clicks/keys synchronously while the
  // signals disable controls and highlight the tapped row while in flight.
  let committingSync = false;
  const [committing, setCommitting] = createSignal(false);
  const [pendingOption, setPendingOption] = createSignal<number | null>(null);
  // A draft restored by the host is not a submission the reader confirmed in
  // this card instance. Any explicit choice or edit takes the card over first.
  const [owned, setOwned] = createSignal(false, { ownedWrite: true });
  const [engaged, setEngaged] = createSignal(false, { ownedWrite: true });
  const [mounted, setMounted] = createSignal(false, { ownedWrite: true });
  // The explicit engagement belongs to this instance, this Question, and this
  // handoff generation. A route focus on the card root never sets it, and a
  // new Question, a new handoff, or unmounting invalidates it.
  let engagedQuestion: string | null = null;
  let engagedHandoff = -1;
  let commitFallback: ReturnType<typeof setTimeout> | undefined;
  let textField: HTMLTextAreaElement | undefined;
  let cardEl: HTMLElement | undefined;
  const token = Symbol("question-card");
  const ownershipRequired = () => props.onTakeOver !== undefined;
  const markEngaged = () => {
    engagedQuestion = props.question.question;
    engagedHandoff = questionShortcutHandoffGeneration();
    setEngaged(true);
  };
  const isEngaged = () =>
    engaged() &&
    engagedQuestion === props.question.question &&
    engagedHandoff === questionShortcutHandoffGeneration();
  const clearEngagement = () => {
    engagedQuestion = null;
    engagedHandoff = -1;
    setEngaged(false);
  };
  const takeOver = () => {
    markEngaged();
    setOwned(true);
    props.onTakeOver?.();
  };

  // A handoff (a suspended triage deck) revokes any earlier engagement: the
  // reader must click, focus, or type in this card again before an outer key
  // may answer it. A different Question reusing this instance invalidates the
  // old engagement too.
  createEffect(
    () => questionShortcutHandoffActive(),
    () => {
      clearEngagement();
    },
  );
  let renderedQuestion = untrack(() => props.question.question);
  createEffect(
    () => props.question.question,
    (next) => {
      if (next === renderedQuestion) return;
      renderedQuestion = next;
      clearEngagement();
      setOwned(false);
    },
  );

  const releaseCommit = (clearOption = true) => {
    committingSync = false;
    setCommitting(false);
    if (clearOption) setPendingOption(null);
    clearTimeout(commitFallback);
    commitFallback = undefined;
  };
  // The page reports a decision it took through `pending` and then through the
  // record. When neither arrives, the send was refused (a role or an expiry race),
  // so the rows answer again instead of staying dead.
  const holdCommit = (index: number) => {
    committingSync = true;
    setCommitting(true);
    setPendingOption(index);
    clearTimeout(commitFallback);
    commitFallback = setTimeout(() => releaseCommit(true), COMMIT_FALLBACK_MS);
  };
  // Always read both reactive sources before checking `committingSync` so
  // SolidJS never drops `committing` from dependency tracking on short-circuit.
  const busy = () => {
    const pending = props.pending;
    const local = committing();
    return pending || local || committingSync || props.offline === true;
  };
  const submittingOption = () => (busy() ? pendingOption() : null);

  const mine = () => !props.readOnly && (props.canAnswer ?? props.question.acting === props.viewer);
  const waitDirect = () =>
    props.waitDirect ?? props.question.direct ?? props.question.acting === props.viewer;
  const answered = () =>
    props.question.expired !== true && props.question.decision?.kind === "answered";
  const skipped = () =>
    props.question.expired !== true && props.question.decision?.kind === "skipped";
  const waiting = () => !answered() && !skipped() && !props.question.expired && !props.closed;
  // Registration, key reception, and the final submission all re-check this
  // same predicate: the card is mounted, visible in the top interactive layer,
  // answerable now, and its host allows shortcuts.
  const dispatchable = () =>
    mounted() &&
    cardEl !== undefined &&
    props.inactive !== true &&
    waiting() &&
    mine() &&
    !busy() &&
    (props.shortcutsEnabled === undefined || props.shortcutsEnabled()) &&
    isQuestionForeground(cardEl) &&
    (!questionShortcutHandoffActive() || isEngaged());
  // The Card's head names the Question. A Message that carries no words of its
  // own falls back to the Question's recorded input; with neither, the head
  // renders no empty heading.
  const heading = () => props.text.trim() || input().text.trim();
  // Choices and short forms start with their note folded; a Question with no
  // choices has no other way to answer, so its field stays in view, and a dock
  // keeps the note below its fields. A field with words never folds away: Send
  // must not carry text the Card stops showing.
  const showText = () =>
    props.embedded === true || draftOpen() || text().trim() !== "" || (!isForm() && !hasOptions());
  // The control can fold the empty field the User just opened. A short form
  // always has a note field to open; a choice Question does; an open Question
  // with no choices keeps its field in view.
  const showToggle = () => !props.embedded && text().trim() === "" && (isForm() || hasOptions());
  const hasChoice = () => (mode() === "multi" ? picked().length > 0 : option() !== null);
  // A Chat Question with plain choices, nothing chosen yet, no words typed, and
  // the answer field closed asks nothing the pressed row does not already say.
  // In that shape the row press is the whole answer: Send steps out, and a
  // chosen row, the open field, or typed words bring the two-step answer back so
  // a keyboard choice keeps a visible Send and words are never sent unseen.
  const directMode = () =>
    props.direct === true &&
    !props.embedded &&
    mode() === "single" &&
    hasOptions() &&
    option() === null &&
    text().trim() === "" &&
    !draftOpen();
  const toggleLabel = () => {
    if (draftOpen()) return t("chat.question.collapse");
    if (isForm() || directMode()) return t("chat.question.addNote");
    return hasChoice() ? t("chat.question.addNote") : t("chat.question.writeAnswer");
  };
  const toggleDraft = () => {
    if (busy()) return;
    takeOver();
    const open = !draftOpen();
    setDraftOpen(open);
    if (open) queueMicrotask(() => textField?.focus());
  };
  // The one-tap answer is open only while this User may still give it: a Group,
  // Board, read-only, pending, or settled Card keeps its two-step form.
  const directArm = () => directMode() && mine() && waiting() && !busy();
  // Send steps aside for the whole one-tap state, in-flight included, so it
  // never blinks between the press and the outcome. A keyboard reader still
  // sends with Cmd/Ctrl+Enter, exactly as the two-step Card does.
  const hidesSend = () => directMode() && mine() && waiting();
  // An answer picked from the recorded choices keeps the letter the Card's
  // rows use; a typed answer, or an index the record no longer holds, keeps
  // the check mark.
  const answerLetter = () => {
    const decision = props.question.decision;
    if (decision?.kind !== "answered" || typeof decision.option !== "number") return null;
    if (decision.option < 0 || decision.option >= options().length) return null;
    return optionLetter(decision.option);
  };
  const answer = (decision: QuestionDecisionView) => {
    if (!mine() || !waiting() || busy() || !dispatchable()) return;
    takeOver();
    setPendingOption(null);
    props.onDecide(props.question, decision);
  };

  // A row press answers with exactly the decision the two-step path sends for a
  // chosen row and no note: same fields, same values, one wire shape. The row
  // is not marked as a toggle (`aria-pressed` stays absent in one-tap mode);
  // `pendingOption` marks the tapped row while the decision is in flight.
  const submitChoice = (index: number) => {
    if (!mine() || !waiting() || busy() || !dispatchable()) return;
    const label = options()[index];
    if (label === undefined) return;
    takeOver();
    holdCommit(index);
    props.onDecide(props.question, { kind: "answered", text: label, option: index });
  };

  // The chosen row pressed again clears it, as it does on every Card: undoing a
  // choice never sends it.
  const chooseRow = (index: number) => {
    if (busy()) return;
    takeOver();
    if (directArm() && option() !== index) submitChoice(index);
    else setOption(option() === index ? null : index);
  };

  const updateAnswer = (id: string, next: QuestionFieldDraft | null) => {
    setAnswers((current) => {
      const copy = { ...current };
      if (next === null) delete copy[id];
      else copy[id] = next;
      return copy;
    });
  };

  const togglePicked = (index: number, checked?: boolean) => {
    const count = options().length;
    if (!Number.isInteger(index) || index < 0 || index >= count) return;
    takeOver();
    setPicked((current) => {
      const selected = current.includes(index);
      const next =
        (checked ?? !selected)
          ? [...current.filter((value) => value !== index), index]
          : current.filter((value) => value !== index);
      return normalizeIndices(next, count);
    });
  };

  const setChoice = (field: Extract<QuestionFieldView, { kind: "choice" }>, index: number) => {
    if (!Number.isInteger(index) || index < 0 || index >= field.options.length) return;
    takeOver();
    updateAnswer(field.id, { option: index });
  };

  const toggleFieldChoice = (
    field: Extract<QuestionFieldView, { kind: "multi_choice" }>,
    index: number,
    checked: boolean,
  ) => {
    if (!Number.isInteger(index) || index < 0 || index >= field.options.length) return;
    takeOver();
    setAnswers((current) => {
      const selected = normalizeIndices(current[field.id]?.options, field.options.length);
      const next = normalizeIndices(
        checked ? [...selected, index] : selected.filter((value) => value !== index),
        field.options.length,
      );
      const copy = { ...current };
      if (next.length === 0) delete copy[field.id];
      else copy[field.id] = { options: next };
      return copy;
    });
  };

  const setFieldText = (fieldId: string, value: string) => {
    takeOver();
    updateAnswer(fieldId, value === "" ? null : { text: value });
  };

  const setBoolean = (fieldId: string, value: boolean) => {
    takeOver();
    updateAnswer(fieldId, { boolean: value });
  };

  const formSummary = () => summarizeFormAnswer(fields(), answers(), text());
  const hasAnswer = () => {
    if (isForm()) return formSummary().text !== "";
    if (mode() === "multi") return picked().length > 0 || text().trim() !== "";
    return option() !== null || text().trim() !== "";
  };
  const canSubmit = () =>
    mine() &&
    waiting() &&
    !busy() &&
    dispatchable() &&
    hasAnswer() &&
    (!ownershipRequired() || owned());

  const submitAnswer = () => {
    if (!canSubmit()) return;
    if (isForm()) {
      const summary = formSummary();
      if (summary.text === "") return;
      answer({
        kind: "answered",
        text: summary.text,
        ...(summary.answers.length > 0 ? { answers: summary.answers } : {}),
      });
      return;
    }
    const typed = text().trim();
    if (mode() === "multi") {
      const chosen = normalizeIndices(picked(), options().length);
      const summary = summarizeMultiAnswer(options(), chosen, typed);
      if (summary === "") return;
      answer({
        kind: "answered",
        text: summary,
        ...(chosen.length > 0 ? { options: chosen } : {}),
      });
      return;
    }
    const chosenOption = option();
    if (typed === "" && chosenOption === null) return;
    const chosen = chosenOption === null ? null : options()[chosenOption];
    answer({
      kind: "answered",
      text: [chosen, typed].filter((part) => part !== null && part !== "").join("\n"),
      ...(chosenOption === null ? {} : { option: chosenOption }),
    });
  };

  const send = (event: SubmitEvent) => {
    event.preventDefault();
    submitAnswer();
  };

  function onShortcut(event: KeyboardEvent, context: QuestionShortcutContext) {
    if (!dispatchable()) return;
    if (context.token !== token) return;
    if (context.question !== props.question.question) return;
    if (questionShortcutHandoffActive() && !isEngaged()) return;
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.repeat)
      return;
    const target = event.target;
    const typing =
      target instanceof Element &&
      (target instanceof HTMLElement && target.isContentEditable
        ? true
        : target.closest(
            "input, textarea, select, [contenteditable]:not([contenteditable='false'])",
          ) !== null);
    const mod = (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey;
    if (mod && event.key === "Enter") {
      if (typing && !context.inside) return;
      if (!hasAnswer()) return;
      if (!dispatchable()) return;
      event.preventDefault();
      submitAnswer();
      return;
    }
    if (typing || event.ctrlKey || event.metaKey || event.altKey) return;
    if (isForm() || !hasOptions()) return;
    const key = event.key.toLowerCase();
    if (key.length !== 1 || key < "a" || key > "f") return;
    const index = key.charCodeAt(0) - 97;
    if (index >= options().length) return;
    if (!dispatchable()) return;
    event.preventDefault();
    if (mode() === "multi") togglePicked(index);
    else {
      takeOver();
      setOption(index);
    }
  }

  const renderField = (field: QuestionFieldView) => {
    switch (field.kind) {
      case "choice":
        return (
          <fieldset class="question__field">
            <legend class="question__field-label">{field.label}</legend>
            <div class="question__choices">
              <For each={field.options}>
                {(choice, index) => (
                  <Radio
                    name={`question-${fieldName}-${field.id}`}
                    value={String(index())}
                    checked={answers()[field.id]?.option === index()}
                    disabled={busy()}
                    class="question__choice"
                    onChange={() => setChoice(field, index())}
                  >
                    <span class="question__label">{choice}</span>
                  </Radio>
                )}
              </For>
            </div>
          </fieldset>
        );
      case "multi_choice":
        return (
          <fieldset class="question__field">
            <legend class="question__field-label">{field.label}</legend>
            <p class="question__field-hint">{t("chat.question.multiHint")}</p>
            <div class="question__choices">
              <For each={field.options}>
                {(choice, index) => (
                  <Checkbox
                    checked={(answers()[field.id]?.options ?? []).includes(index())}
                    disabled={busy()}
                    class="question__choice"
                    onChange={(checked) => toggleFieldChoice(field, index(), checked)}
                  >
                    <span class="question__label">{choice}</span>
                  </Checkbox>
                )}
              </For>
            </div>
          </fieldset>
        );
      case "text":
        return (
          <Field label={field.label}>
            <Input
              name={`question-${fieldName}-${field.id}`}
              value={answers()[field.id]?.text ?? ""}
              placeholder={field.placeholder ?? undefined}
              maxlength={4000}
              disabled={busy()}
              onFocus={() => takeOver()}
              onInput={(event) => setFieldText(field.id, event.currentTarget.value)}
            />
          </Field>
        );
      case "boolean": {
        const value = () => {
          const answer = answers()[field.id]?.boolean;
          return answer === true ? "yes" : answer === false ? "no" : "";
        };
        return (
          <Field label={field.label}>
            <SegmentedControl<"yes" | "no" | "">
              items={[
                { value: "yes", label: booleanYesLabel(field) },
                { value: "no", label: booleanNoLabel(field) },
              ]}
              value={value()}
              label={field.label}
              disabled={busy()}
              onClear={() => {
                takeOver();
                updateAnswer(field.id, null);
              }}
              onChange={(next) => {
                if (next === "yes" || next === "no") setBoolean(field.id, next === "yes");
              }}
            />
          </Field>
        );
      }
    }
  };

  const remaining = () => {
    const deadline = props.question.expires_at;
    if (!deadline || !waiting()) return null;
    const minutes = Math.ceil((new Date(deadline).getTime() - Date.now()) / 60_000);
    return Math.max(0, minutes);
  };
  const needsTakeover = () => ownershipRequired() && !owned() && hasAnswer() && waiting() && mine();
  // The restored draft needs an explicit action in this card instance; name
  // the action the current Question shape actually accepts instead of saying
  // "tap this card" (the card body does not take over by itself).
  const restoreHintKey = () => {
    if (isForm()) {
      const kinds = fields().map((field) => field.kind);
      const hasText = kinds.includes("text");
      const hasChoice = kinds.some(
        (kind) => kind === "choice" || kind === "multi_choice" || kind === "boolean",
      );
      if (hasText && hasChoice) return "chat.question.restoreHint.form.mixed";
      if (hasText) return "chat.question.restoreHint.form.text";
      return "chat.question.restoreHint.form.choice";
    }
    const folded = !showText();
    if (mode() === "multi") {
      return folded ? "chat.question.restoreHint.multi.folded" : "chat.question.restoreHint.multi";
    }
    if (hasOptions()) {
      return folded
        ? "chat.question.restoreHint.choice.folded"
        : "chat.question.restoreHint.choice";
    }
    return "chat.question.restoreHint.text";
  };

  createEffect(
    () => ({
      option: option(),
      options: picked(),
      answers: answers(),
      text: text(),
    }),
    (draft) => {
      props.onDraftChange?.(draft);
    },
  );

  // Once the page takes ownership through `pending`, release the local latch
  // while keeping `pendingOption` alive for the in-flight highlight (`submittingOption`
  // derives from `busy()`), so dropping `pending` on refusal unlocks the Card
  // synchronously in the same flush. Settling clears everything.
  createEffect(
    () => ({
      pending: props.pending,
      settled:
        props.question.decision !== null ||
        props.question.expired === true ||
        props.closed === true,
    }),
    ({ pending, settled }) => {
      if (settled) releaseCommit(true);
      else if (pending) releaseCommit(false);
      else if (!committingSync) setPendingOption(null);
    },
  );

  const unregisterShortcut = registerQuestionShortcut({
    token,
    question: () => props.question.question,
    element: () => cardEl,
    active: dispatchable,
    engaged: () => isEngaged(),
    handle: onShortcut,
  });
  onCleanup(() => {
    setMounted(false);
    clearEngagement();
    unregisterShortcut();
    clearTimeout(commitFallback);
  });

  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the card root only records a completed pointer click for handoff takeover; keyboard entry is handled by focusin on real controls and the document shortcut dispatcher.
    <article
      ref={(element) => {
        cardEl = element;
        setMounted(true);
      }}
      class={`approval question${props.embedded ? " question--embedded" : ""}`}
      aria-live="polite"
      data-question={props.question.question}
      data-wait-card={props.question.question}
      tabindex={-1}
      onClick={(event) => {
        if (event.button === 0) markEngaged();
      }}
      onFocusIn={(event) => {
        const target = event.target;
        if (!(target instanceof HTMLElement) || target === cardEl) return;
        if (
          target.closest(
            "input, textarea, select, button, a, [role='button'], [contenteditable]:not([contenteditable='false'])",
          ) !== null
        ) {
          markEngaged();
        }
      }}
    >
      <Show when={!props.embedded}>
        <header class="approval__head">
          <div class="approval__head-text">
            <Show when={heading()}>
              <h2>{heading()}</h2>
            </Show>
            {/* The supporting text explains how to answer; once the Question is
              answered, skipped, or closed it is no longer an instruction. */}
            <Show when={waiting() && input().detail}>
              {(detail) => <p class="question__detail">{detail()}</p>}
            </Show>
          </div>
        </header>
      </Show>
      {/* An embedded dock keeps the Card's detail, which the dock heading does
          not repeat, while its own header would duplicate the heading. */}
      <Show when={props.embedded && waiting() && input().detail}>
        {(detail) => <p class="question__detail">{detail()}</p>}
      </Show>
      <Show when={waiting() && props.readOnly}>
        <p class="question__waiting" role="status">
          {t("roster.noLongerAvailable")}
        </p>
      </Show>
      <Show when={waiting() && !props.readOnly && !mine()}>
        <p class="request__notice" role="status">
          {t("chat.question.waiting", { name: props.actingName })}
        </p>
      </Show>
      <Show when={waiting() && !props.readOnly && mine() && !waitDirect()}>
        <p class="request__notice request__notice--cover" role="status">
          {t("group.question.canCover", { name: props.actingName })}
        </p>
      </Show>
      <Show when={answered()}>
        <p
          class={`approval__outcome${isForm() || mode() === "multi" ? " question__outcome--summary" : ""}`}
          role="status"
        >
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
        <Show when={needsTakeover()}>
          <p class="question__restore-hint" role="status">
            {t(restoreHintKey())}
          </p>
        </Show>
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: a completed pointer click anywhere in the form records handoff takeover; keyboard entry is handled by focusin and the document shortcut dispatcher. */}
        <form class="question__form" onClick={() => markEngaged()} onSubmit={send}>
          <Show when={isForm()}>
            <p class="question__hint">{t("chat.question.partialHint")}</p>
            <div class="question__fields">
              <For each={fields()}>{(field) => renderField(field)}</For>
            </div>
          </Show>
          <Show when={!isForm() && hasOptions()}>
            <Show when={mode() === "multi"}>
              <p class="question__hint">{t("chat.question.multiHint")}</p>
            </Show>
            <Show
              when={mode() === "multi"}
              fallback={
                <fieldset class="question__options" disabled={busy()}>
                  <legend class="sr-only">{t("chat.question.options")}</legend>
                  <For each={options()}>
                    {(choice, index) => (
                      <button
                        class={
                          submittingOption() === index()
                            ? "question__option question__option--submitting"
                            : "question__option"
                        }
                        type="button"
                        aria-pressed={
                          directMode() ? undefined : option() === index() ? "true" : "false"
                        }
                        onClick={() => chooseRow(index())}
                      >
                        <span class="question__key" aria-hidden="true">
                          {optionLetter(index())}
                        </span>
                        <span class="question__label">{choice}</span>
                        <Show
                          when={submittingOption() === index()}
                          fallback={
                            <Show
                              when={directMode()}
                              fallback={
                                <Show when={option() === index()}>
                                  <Icon name="check" size="sm" />
                                </Show>
                              }
                            >
                              <Icon name="arrow-right" size="sm" class="question__option-arrow" />
                            </Show>
                          }
                        >
                          <Spinner size="sm" />
                        </Show>
                      </button>
                    )}
                  </For>
                </fieldset>
              }
            >
              <fieldset class="question__options" disabled={busy()}>
                <legend class="sr-only">{t("chat.question.options")}</legend>
                <For each={options()}>
                  {(choice, index) => (
                    <Checkbox
                      checked={picked().includes(index())}
                      disabled={busy()}
                      class="question__choice"
                      onChange={(checked) => togglePicked(index(), checked)}
                    >
                      <span class="question__label">{choice}</span>
                    </Checkbox>
                  )}
                </For>
              </fieldset>
            </Show>
          </Show>
          <Show when={isForm() && showText()}>
            <Field label={t("chat.question.note")}>
              <Textarea
                ref={(element) => {
                  textField = element;
                }}
                class="question__text"
                name="question_answer"
                rows={2}
                disabled={busy()}
                value={text()}
                onFocus={() => takeOver()}
                onInput={(event) => {
                  takeOver();
                  setText(event.currentTarget.value);
                }}
              />
            </Field>
          </Show>
          <Show when={!isForm() && showText()}>
            <label class="field">
              <span class="field__label">{t("chat.question.answer")}</span>
              <textarea
                ref={textField}
                class="input question__text"
                name="question_answer"
                rows={2}
                disabled={busy()}
                value={text()}
                onFocus={() => takeOver()}
                onInput={(event) => {
                  takeOver();
                  setText(event.currentTarget.value);
                }}
              />
            </label>
          </Show>
          <Show when={remaining() !== null}>
            <p class="question__time" role="status">
              {t("chat.question.remaining", { minutes: remaining() ?? 0 })}
            </p>
          </Show>
          <div class="approval__actions">
            {/* The row press is the answer here, so no Send stands beside it —
                not even while the answer travels, so the control never blinks
                back. It returns the moment a row is chosen, the field opens, or
                the field holds words, which keeps a chosen row, a typed answer,
                and a keyboard choice visible and sendable. */}
            <Show when={!hidesSend()}>
              <Button
                variant="primary"
                type="submit"
                disabled={busy() || !hasAnswer() || (ownershipRequired() && !owned())}
              >
                {props.embedded ? t("group.question.submit") : t("chat.question.send")}
              </Button>
            </Show>
            <Button variant="ghost" disabled={busy()} onClick={() => answer({ kind: "skipped" })}>
              {t("chat.question.skip")}
            </Button>
            <Show when={showToggle()}>
              <Button
                variant="ghost"
                class="question__toggle"
                disabled={busy()}
                ariaExpanded={draftOpen()}
                onClick={toggleDraft}
              >
                <Icon name={draftOpen() ? "chevron-up" : "edit"} size="sm" />
                {toggleLabel()}
              </Button>
            </Show>
          </div>
        </form>
      </Show>
    </article>
  );
}
