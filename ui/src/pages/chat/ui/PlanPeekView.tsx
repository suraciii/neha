// The plan quick look over the Chat: the current Run's plan in one quiet card.
// It reads the Run's live projection through PlanPeekSource, so it asks the
// Space for no trace of its own; "View full process" enters the one Run
// details reader over this card.

import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Spinner from "@/shared/ui/Spinner";
import { type PlanPeekSource, planStateOf } from "../model/planPeek";
import { planProgress } from "../model/runs";
import "./PlanPeekView.css";

export interface PlanPeekViewProps {
  // The Run whose plan this is; the source is live for this same Run.
  run: string;
  source: PlanPeekSource;
  // Opens the Run's own details card over this plan view.
  onViewRun: (trigger: HTMLElement) => void;
  // Dismisses the whole card. Escape, the scrim, and Close all take this path.
  onClose: () => void;
  // The plan body's scroll when returning from the Run details card.
  initialScrollTop?: number | null;
}

// A completed prefix longer than this collapses behind one toggle, so the
// current and upcoming steps stay in view instead of sitting after a long
// finished list. A short plan still reads in order from the start.
const HIDE_DONE_AFTER = 3;

export default function PlanPeekView(props: PlanPeekViewProps) {
  const stepsId = createUniqueId();
  const [completedOpen, setCompletedOpen] = createSignal(false);
  let body: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let restoredScroll = false;

  const plan = createMemo(() => props.source.plan());
  const progress = createMemo(() => planProgress(plan()));
  const done = () => progress().done;
  const remaining = () => plan().filter((entry) => entry.state !== "done");
  const hideDone = () => remaining().length > 0 && done() > HIDE_DONE_AFTER;
  const visible = () => (hideDone() && !completedOpen() ? remaining() : plan());

  // A Run can clear its plan even while the full trace is on screen. Don't
  // leave an empty card behind on return.
  createEffect(
    () => plan().length,
    (count) => {
      if (count === 0)
        queueMicrotask(() => {
          if (body?.isConnected && plan().length === 0) props.onClose();
        });
    },
  );

  // Returning from the Run details card puts the plan body back where the
  // reader left it, once the card has rendered its entries.
  createEffect(
    () => ({ ready: plan().length > 0, target: props.initialScrollTop ?? null }),
    ({ ready, target }) => {
      if (restoredScroll || !ready || target === null) return;
      restoredScroll = true;
      queueMicrotask(() => {
        if (!body?.isConnected) return;
        body.scrollTop = Math.max(0, target);
      });
    },
  );

  return (
    <DialogShell
      class="plan-peek"
      layerClass="plan-peek-layer"
      rawBody
      inertSiblings
      size="md"
      title={t("chat.activity.plan.title")}
      closeLabel={t("common.close")}
      data-plan-peek={props.run}
      closeRef={(element) => (closeButton = element)}
      initialFocus={() => closeButton}
      headerActions={
        <Show when={props.source.canStop()}>
          <IconButton
            class="plan-peek__stop"
            variant="soft"
            shape="circle"
            icon="stop"
            label={props.source.stopping() ? t("chat.stopping") : t("chat.stop")}
            loading={props.source.stopping()}
            disabled={props.source.stopping()}
            onClick={() => props.source.stop()}
          />
        </Show>
      }
      onClose={props.onClose}
    >
      <div class="plan-peek__body" ref={(element) => (body = element)}>
        <p class="plan-peek__progress" role="status">
          {t("chat.activity.progress", { done: done(), total: progress().total })}
        </p>
        <Show when={hideDone()}>
          <Button
            variant="ghost"
            class="plan-peek__completed-toggle"
            ariaExpanded={completedOpen()}
            ariaControls={stepsId}
            onClick={() => setCompletedOpen((open) => !open)}
          >
            {completedOpen()
              ? t("approval.showLess")
              : t("chat.activity.earlier", { count: done() })}
          </Button>
        </Show>
        <ol class="plan-peek__steps" id={stepsId} aria-label={t("chat.activity.plan")}>
          <For each={visible()}>
            {(entry) => (
              <li
                class={`plan-peek__step plan-peek__step--${entry.state}`}
                aria-current={entry.state === "doing" && props.source.active() ? "step" : undefined}
              >
                <span class="plan-peek__mark" aria-hidden="true">
                  <Show
                    when={entry.state === "doing" && props.source.active()}
                    fallback={
                      <Show when={entry.state === "done"} fallback={<i class="plan-peek__dot" />}>
                        <Icon name="check" size="sm" />
                      </Show>
                    }
                  >
                    <Spinner size="sm" />
                  </Show>
                </span>
                <span class="plan-peek__title">{entry.title}</span>
                <span
                  class={`plan-peek__state${entry.state === "doing" && !props.source.active() ? "" : " sr-only"}`}
                >
                  {planStateOf(entry.state, !props.source.active())}
                </span>
              </li>
            )}
          </For>
        </ol>
      </div>
      <div class="plan-peek__foot">
        <Button
          variant="ghost"
          class="plan-peek__view"
          icon="tasks"
          iconEnd="chevron-right"
          data-plan-peek-view
          onClick={(event) => props.onViewRun(event.currentTarget)}
        >
          {t("chat.activity.plan.viewRun")}
        </Button>
      </div>
    </DialogShell>
  );
}
