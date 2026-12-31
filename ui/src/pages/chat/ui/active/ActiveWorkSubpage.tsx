import { Show } from "solid-js";
import type { BotActiveRunsResult, Commands, RunListItem } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { LoadingState } from "@/shared/ui/Spinner";
import type { ActiveWorkController, ActiveWorkFocus } from "../../model/activeWork";
import ActiveCounts from "./ActiveCounts";
import ActiveWorkList from "./ActiveWorkList";
import "./ActiveWork.css";

interface ActiveWorkSubpageProps {
  data: BotActiveRunsResult | null;
  loading: boolean;
  offline: boolean;
  current?: ActiveWorkFocus | null;
  isAdmin: boolean;
  commands: Commands;
  activeWork: Pick<ActiveWorkController, "removeRun" | "refresh">;
  onBack: () => void;
  backRef?: (element: HTMLButtonElement) => void;
  onOpenConversation: (run: RunListItem, trigger: HTMLElement) => void;
  onOpenTrace: (run: RunListItem, trigger: HTMLElement) => void;
  onOpenLimit?: () => void;
}

// The Activity page's native drill-down: the same worklist inside the Bot
// panel, with the Activity back label, the Active title, and the shared count
// meter in its fixed top bar.
export default function ActiveWorkSubpage(props: ActiveWorkSubpageProps) {
  let body: HTMLDivElement | undefined;
  return (
    <div class="active-subpage">
      <header class="active-subpage__bar">
        <button
          ref={props.backRef}
          type="button"
          class="active-subpage__back"
          onClick={props.onBack}
        >
          <Icon name="chevron-left" size="sm" />
          <span>{t("bot.tab.activity")}</span>
        </button>
        <h2 class="active-subpage__title">{t("active.title")}</h2>
        <ActiveCounts
          data={props.data}
          header
          offline={props.offline}
          focusable
          class="active-subpage__counts"
        />
      </header>
      <div ref={body} class="active-subpage__body">
        <Show
          when={props.data}
          fallback={
            <Show
              when={props.loading}
              fallback={<p class="active-work-list__notice">{t("active.empty")}</p>}
            >
              <LoadingState label={t("common.loading")} />
            </Show>
          }
        >
          {(data) => (
            <ActiveWorkList
              data={data()}
              commands={props.commands}
              activeWork={props.activeWork}
              offline={props.offline}
              current={props.current}
              isAdmin={props.isAdmin}
              onOpenConversation={props.onOpenConversation}
              onOpenTrace={props.onOpenTrace}
              onOpenLimit={props.onOpenLimit}
              fallbackFocus={() => body}
            />
          )}
        </Show>
      </div>
    </div>
  );
}
