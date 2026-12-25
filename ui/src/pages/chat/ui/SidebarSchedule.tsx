// The Bot overview's Automation preview: how many Automations this Bot has and
// how they stand, with one direct entry to the Automations management page.
// Pause, history, delete, and edits live only there, so the sidebar never
// repeats a partial copy of that surface.
//
// A schedule is created in the Chat, never here: the plus writes a draft the
// reader can finish. An empty list offers that entry and the management page;
// it never invents a task.

import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import { LoadingState } from "@/shared/ui/Spinner";
import { type AutomationState, automationSummary } from "../model/automation";

// The settings entries the overview can open. Memory is a section of the Bot's
// settings, so the row opens it directly rather than the rules tab.
export type SidebarSettingsEntry = "automations" | "memory";

export interface SidebarScheduleProps {
  standing: AutomationState;
  // A one-person Local Deployment speaks in the personal voice when its
  // Automations are paused; a shared Space names the admin.
  soloLocal?: boolean;
  // Re-reads the list after a failed read; it is not a refresh control.
  onLoad: () => void;
  onCreate: () => void;
  // Opens the Automations page, where every Automation is managed.
  onManage: () => void;
  onBot: (entry: SidebarSettingsEntry) => void;
}

export default function SidebarSchedule(props: { schedule: SidebarScheduleProps }) {
  const standing = () => props.schedule.standing;
  // With no schedule yet this group is the overview's suggestions: creating a
  // task and opening the management page are things to try, not scheduled work.
  // A loading or failed read keeps the section's real name.
  const title = () =>
    standing().loaded && standing().rows.length === 0 && !standing().error
      ? t("bot.sidebar.suggestions")
      : t("bot.sidebar.schedule");
  return (
    <Show when={standing().supported}>
      <section class="computer__schedule" aria-labelledby="computer-schedule-title">
        <div class="computer__section-head">
          <h2 class="computer__section" id="computer-schedule-title">
            {title()}
          </h2>
          {/* With rows, the title's plus is the one create entry. With none, the
              quiet row below is, so the same control is not drawn twice. */}
          <Show when={standing().rows.length > 0}>
            <IconButton
              icon="plus"
              label={t("bot.sidebar.schedule.create")}
              class="computer__schedule-add"
              onClick={() => props.schedule.onCreate()}
            />
          </Show>
        </div>

        <Show when={standing().spacePaused}>
          <Banner tone="info">
            {props.schedule.soloLocal
              ? t("bot.automation.spacePausedPersonal")
              : t("bot.automation.spacePaused")}
          </Banner>
        </Show>

        {/* A failed read gets one plain sentence and a retry; the record's own
            failure text stays out of the overview. */}
        <Show when={standing().error}>
          <Banner
            tone="error"
            retryLabel={t("bot.automation.retry")}
            onRetry={() => props.schedule.onLoad()}
          >
            {t("bot.sidebar.schedule.error")}
          </Banner>
        </Show>

        <Show when={!standing().loaded && !standing().error}>
          <LoadingState label={t("bot.automation.loading")} />
        </Show>

        <Show when={standing().rows.length > 0}>
          <p class="computer__schedule-summary">{automationSummary(standing().rows)}</p>
        </Show>

        <div class="computer__schedule-links">
          <Show when={standing().loaded && standing().rows.length === 0 && !standing().error}>
            <Button
              variant="ghost"
              class="computer__schedule-action"
              icon="plus"
              onClick={() => props.schedule.onCreate()}
            >
              {t("bot.sidebar.schedule.create")}
            </Button>
          </Show>
          <Button
            variant="ghost"
            class="computer__schedule-action"
            iconEnd="chevron-right"
            onClick={() => props.schedule.onManage()}
          >
            {t("bot.automation.manage")}
          </Button>
        </div>
      </section>
    </Show>
  );
}
