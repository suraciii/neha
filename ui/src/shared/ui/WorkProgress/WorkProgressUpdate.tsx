import { createSignal, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import {
  type WorkProgressUpdate as WorkProgressUpdateModel,
  workPlanUpdateSummary,
} from "@/shared/lib/chat";
import { timeOfDay } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import { WorkProgressStepRow } from "./WorkProgressList";
import "./WorkProgress.css";

export interface WorkProgressUpdateProps {
  update: WorkProgressUpdateModel;
  onOpenProgress?: (trigger?: HTMLElement) => void;
  onOpenRun?: () => void;
}

export default function WorkProgressUpdate(props: WorkProgressUpdateProps) {
  const [expanded, setExpanded] = createSignal(false);
  const summary = () => workPlanUpdateSummary(props.update);
  const beforeTotal = () => props.update.previousTotal ?? summary().total;
  const showDelta = () =>
    summary().beforeDone !== null &&
    (summary().beforeDone !== summary().afterDone || beforeTotal() !== summary().total);
  const when = () => timeOfDay(props.update.at);
  const stepState = () => (props.update.run ? ("run" as const) : ("idle" as const));
  return (
    <section
      class="work-progress-update"
      data-work-progress-update="true"
      aria-label={t("workProgress.progressUpdate")}
    >
      <div class="work-progress-update__summary">
        <button
          type="button"
          class="work-progress-update__toggle"
          data-work-progress-update-toggle="true"
          aria-expanded={expanded() ? "true" : "false"}
          onClick={() => setExpanded((value) => !value)}
        >
          <Icon name="tasks" size="sm" class="work-progress-update__icon" />
          <b class="work-progress-update__title">{t("workProgress.progressUpdate")}</b>
          <span class="work-progress-update__count">
            · {summary().afterDone}/{summary().total}
          </span>
          <span class="work-progress-update__descriptor">· {summary().summary}</span>
          <Icon
            name={expanded() ? "chevron-up" : "chevron-down"}
            size="sm"
            class="work-progress-update__chevron"
          />
        </button>
        <Show when={props.onOpenProgress}>
          <button
            type="button"
            class="work-progress-update__jump"
            data-work-progress-update-jump="true"
            aria-label={t("workProgress.openCurrent")}
            onClick={(event) => props.onOpenProgress?.(event.currentTarget)}
          >
            <Icon name="arrow-up-right" size="sm" />
          </button>
        </Show>
      </div>
      <Show when={expanded()}>
        <div class="work-progress-update__changes" data-work-progress-changes="true">
          <div class="work-progress-update__head">
            <Show when={when() !== ""}>
              <time datetime={props.update.at}>{when()}</time>
            </Show>
            <span class="work-progress-update__sep" aria-hidden="true">
              ·
            </span>
            <Show
              when={showDelta()}
              fallback={
                <b class="work-progress-update__delta" data-work-progress-delta="true">
                  {summary().afterDone}/{summary().total}
                </b>
              }
            >
              <b class="work-progress-update__delta" data-work-progress-delta="true">
                {summary().beforeDone}/{beforeTotal()} → {summary().afterDone}/{summary().total}
              </b>
            </Show>
            <span class="work-progress-update__sep" aria-hidden="true">
              ·
            </span>
            <span class="work-progress-update__detail" data-work-progress-detail="true">
              {summary().detail}
            </span>
          </div>
          <Show when={props.update.changed.length > 0}>
            <ul class="work-progress-update__steps" data-work-progress-changed="true">
              <For each={props.update.changed}>
                {(entry, index) => (
                  <WorkProgressStepRow
                    entry={entry}
                    index={index()}
                    state={stepState()}
                    variant="delta"
                  />
                )}
              </For>
            </ul>
          </Show>
          <Show when={props.onOpenProgress}>
            <button
              type="button"
              class="work-progress-update__all"
              data-work-progress-all="true"
              onClick={(event) => props.onOpenProgress?.(event.currentTarget)}
            >
              <span>{t("workProgress.viewAllSteps", { total: summary().total })}</span>
              <Icon name="arrow-up-right" size="sm" />
            </button>
          </Show>
        </div>
      </Show>
    </section>
  );
}
