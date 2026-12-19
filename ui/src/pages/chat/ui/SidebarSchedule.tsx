// The Bot overview's scheduled tasks: the Automations the Space holds for this
// Bot, their next run, and a switch that pauses or resumes each one in place.
//
// A schedule is created in the Chat, never here: the plus writes a draft the
// reader can finish. An empty list offers that entry and the memory settings;
// it never invents a task. The rows are the same record the Automations
// settings read, so both surfaces always agree.

import { For, Show } from "solid-js";
import type { StandingWorkView } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { LoadingState } from "@/shared/ui/Spinner";
import Switch from "@/shared/ui/Switch";
import {
  type StandingWorkState,
  standingNext,
  standingWhen,
  standingWorkdayHint,
} from "../model/standing";

// The settings entries the overview can open. Memory is a section of the Bot's
// settings, so the row opens it directly rather than the rules tab.
export type SidebarSettingsEntry = "standing" | "memory";

export interface SidebarScheduleProps {
  standing: StandingWorkState;
  // A one-person Local Deployment speaks in the personal voice when its
  // Automations are paused; a shared Space names the admin.
  soloLocal?: boolean;
  onPause: (work: string, paused: boolean) => void;
  // Re-reads the list after a failed read; it is not a refresh control.
  onLoad: () => void;
  onCreate: () => void;
  onBot: (entry: SidebarSettingsEntry) => void;
}

// The Space speaks for the managed authority only when it knows it: a
// read-only member's row simply omits `can_manage`. An explicit `false` always
// wins; otherwise the creator or the Bot's owner may change the Automation.
function canManage(work: StandingWorkView, accountId: string, ownerId: string | null): boolean {
  if (work.can_manage === false) return false;
  return work.creator === accountId || (ownerId !== null && ownerId === accountId);
}

function pauseLabel(work: StandingWorkView): string {
  const action = work.paused ? t("bot.standing.action.resume") : t("bot.standing.action.pause");
  return `${action} ${work.name}`;
}

function scheduleState(work: StandingWorkView): "active" | "paused" | "done" {
  if (work.done) return "done";
  return work.paused ? "paused" : "active";
}

function nextLine(work: StandingWorkView): string {
  const state = scheduleState(work);
  if (state === "done") return t("bot.standing.status.done");
  if (state === "paused") return t("bot.standing.status.paused");
  return standingNext(work.next_due, work.time_zone, locale());
}

function ScheduleRow(props: {
  work: StandingWorkView;
  schedule: SidebarScheduleProps;
  accountId: string;
  ownerId: string | null;
}) {
  const state = () => scheduleState(props.work);
  return (
    <li class="computer__schedule-row" data-standing-work={props.work.work}>
      <Button
        variant="ghost"
        class="computer__schedule-main"
        onClick={() => props.schedule.onBot("standing")}
      >
        <span class="computer__schedule-head">
          <span class="computer__schedule-name">{props.work.name}</span>
          <Icon name="chevron-right" size="sm" class="computer__schedule-chev" />
        </span>
        <span class="computer__schedule-when">
          {standingWhen(props.work.trigger, props.work.time_zone, locale())}
        </span>
        <span class={`computer__schedule-next computer__schedule-next--${state()}`}>
          {nextLine(props.work)}
        </span>
        <Show
          when={standingWorkdayHint(
            props.work.trigger,
            props.work.next_due,
            props.work.time_zone,
            locale(),
            props.work.workday_calendar_known,
          )}
        >
          {(hint) => <span class="computer__schedule-hint">{hint()}</span>}
        </Show>
      </Button>
      <Show when={!props.work.done}>
        <Switch
          class="computer__schedule-switch"
          checked={!props.work.paused}
          disabled={
            !canManage(props.work, props.accountId, props.ownerId) ||
            props.schedule.standing.busy !== null
          }
          ariaLabel={pauseLabel(props.work)}
          onChange={(on) => props.schedule.onPause(props.work.work, !on)}
        />
      </Show>
    </li>
  );
}

export default function SidebarSchedule(props: {
  schedule: SidebarScheduleProps;
  accountId: string;
  ownerId: string | null;
}) {
  const standing = () => props.schedule.standing;
  // With no schedule yet this group is the overview's suggestions: creating a
  // task and managing memory are things to try, not scheduled work. A loading
  // or failed read keeps the section's real name.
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
              two quiet rows below are, so the same control is not drawn twice. */}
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
              ? t("bot.standing.spacePausedPersonal")
              : t("bot.standing.spacePaused")}
          </Banner>
        </Show>

        {/* A failed read or an unanswered pause gets one plain sentence and a
            retry; the record's own failure text stays out of the overview. */}
        <Show when={standing().error}>
          <Banner
            tone="error"
            retryLabel={t("bot.standing.retry")}
            onRetry={() => props.schedule.onLoad()}
          >
            {t("bot.sidebar.schedule.error")}
          </Banner>
        </Show>

        <Show when={!standing().loaded && !standing().error}>
          <LoadingState label={t("bot.standing.loading")} />
        </Show>

        {/* A space with no schedule yet: two quiet entries, no empty headline. */}
        <Show when={standing().loaded && standing().rows.length === 0 && !standing().error}>
          <div class="computer__schedule-empty">
            <Button
              variant="ghost"
              class="computer__schedule-action"
              icon="plus"
              onClick={() => props.schedule.onCreate()}
            >
              {t("bot.sidebar.schedule.create")}
            </Button>
            <Button
              variant="ghost"
              class="computer__schedule-action"
              icon="book"
              onClick={() => props.schedule.onBot("memory")}
            >
              {t("bot.sidebar.memory.add")}
            </Button>
          </div>
        </Show>

        <Show when={standing().rows.length > 0}>
          <ul class="computer__schedule-list">
            <For each={standing().rows}>
              {(work) => (
                <ScheduleRow
                  work={work}
                  schedule={props.schedule}
                  accountId={props.accountId}
                  ownerId={props.ownerId}
                />
              )}
            </For>
          </ul>
        </Show>
      </section>
    </Show>
  );
}
