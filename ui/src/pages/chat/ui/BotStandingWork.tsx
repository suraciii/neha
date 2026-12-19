// The Bot details panel's Standing work tab: schedules and Watchers, their
// recent Firings, and the direct controls the Space authorizes.

import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Account, Bot, StandingWorkFireView, StandingWorkView, User } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { LoadingState } from "@/shared/ui/Spinner";
import Switch from "@/shared/ui/Switch";
import {
  type StandingWorkState,
  standingAbsolute,
  standingNext,
  standingWhen,
  standingWorkdayHint,
} from "../model/standing";
import "./BotStandingWork.css";

interface BotStandingWorkProps {
  bot: Bot;
  account: Account;
  // A one-person Local Deployment speaks in the personal voice when its
  // Automations are paused; a shared Space names the admin.
  soloLocal?: boolean;
  users: User[];
  standing: StandingWorkState;
  onLoad: () => void;
  onHistory: (work: string) => void;
  onPause: (work: string, paused: boolean) => void;
  onRun: (work: string) => void;
  onRemove: (work: string) => Promise<void>;
  onEdit: (work: StandingWorkView, field: "schedule" | "prompt") => void;
}

interface StandingWorkRowProps {
  work: StandingWorkView;
  account: Account;
  users: User[];
  canManage: boolean;
  standing: StandingWorkState;
  expanded: () => boolean;
  armed: () => boolean;
  onToggleHistory: (work: string) => void;
  onHistory: (work: string) => void;
  onArmDelete: (work: string) => void;
  onCancelDelete: () => void;
  onPause: (work: string, paused: boolean) => void;
  onRun: (work: string) => void;
  onRemove: (work: string) => Promise<void>;
  onEdit: (work: StandingWorkView, field: "schedule" | "prompt") => void;
}

function statusOf(work: StandingWorkView): { label: string; kind: string } {
  if (work.done) return { label: t("bot.standing.status.done"), kind: "done" };
  if (work.paused) return { label: t("bot.standing.status.paused"), kind: "paused" };
  if (work.failures > 0) {
    return {
      label:
        work.failures === 1
          ? t("bot.standing.status.failureOne")
          : t("bot.standing.status.failures", { count: work.failures }),
      kind: "failed",
    };
  }
  return { label: t("bot.standing.status.active"), kind: "active" };
}

function outcomeOf(firing: StandingWorkFireView): { label: string; kind: string } {
  const outcome = firing.outcome;
  if (outcome.kind === "started") {
    return {
      label: t(
        outcome.check ? "bot.standing.outcome.startedChanged" : "bot.standing.outcome.started",
      ),
      kind: "started",
    };
  }
  if (outcome.kind === "checked") {
    return { label: t("bot.standing.outcome.checked"), kind: "checked" };
  }
  return {
    label: t(`bot.standing.skip.${outcome.reason}`),
    kind: "skipped",
  };
}

function runResult(firing: StandingWorkFireView): string | null {
  switch (firing.run_status) {
    case "failed":
      return t("bot.standing.run.failed");
    case "cancelled":
      return t("bot.standing.run.cancelled");
    case "succeeded":
      return t("bot.standing.run.succeeded");
    case "running":
      return t("bot.standing.run.running");
    case "waiting":
      return t("bot.standing.run.waiting");
    case "queued":
      return t("bot.standing.run.queued");
    default:
      return null;
  }
}

function StandingFiring(props: { firing: StandingWorkFireView; timeZone: string }) {
  const outcome = () => outcomeOf(props.firing);
  const skipDetail = () =>
    props.firing.outcome.kind === "skipped" ? props.firing.outcome.detail || null : null;
  const result = () => runResult(props.firing);
  const hasResult = () => props.firing.run_status !== undefined && props.firing.run_status !== null;
  return (
    <li class="standing-work__firing">
      <div class="standing-work__firing-head">
        <Badge class={`standing-work__outcome standing-work__outcome--${outcome().kind}`}>
          {outcome().label}
        </Badge>
        <time datetime={props.firing.fired_at}>
          {standingAbsolute(props.firing.fired_at, props.timeZone, locale())}
        </time>
      </div>
      <Show when={skipDetail()}>
        {(detail) => (
          <p class="standing-work__error" role="alert">
            {detail()}
          </p>
        )}
      </Show>
      <Show when={hasResult()}>
        <Show when={result()}>{(label) => <p class="standing-work__run-result">{label()}</p>}</Show>
        <Show when={props.firing.run_error}>
          {(error) => (
            <p class="standing-work__error" role="alert">
              {error()}
            </p>
          )}
        </Show>
      </Show>
    </li>
  );
}

function StandingWorkRow(props: StandingWorkRowProps) {
  let menuTrigger: HTMLButtonElement | undefined;
  function creatorName(): string {
    if (props.work.creator === props.account.id) return t("bot.info.owner.you");
    return (
      props.users.find((user) => user.id === props.work.creator)?.display_name ??
      t("bot.info.owner.unknown")
    );
  }

  function recent(): string {
    const history = props.standing.history[props.work.work];
    if (history === undefined) {
      return props.standing.historyLoading[props.work.work]
        ? t("bot.standing.recent.loading")
        : props.standing.historyErrors[props.work.work]
          ? t("bot.standing.recent.unavailable")
          : t("bot.standing.recent.none");
    }
    const latest = history[0];
    if (!latest) return t("bot.standing.recent.none");
    return `${outcomeOf(latest).label} · ${standingAbsolute(
      latest.fired_at,
      props.work.time_zone,
      locale(),
    )}`;
  }

  function history() {
    const rows = props.standing.history[props.work.work];
    return (
      <div class="standing-work__history" data-standing-history={props.work.work}>
        <div class="standing-work__history-head">
          <h4>{t("bot.standing.history.title")}</h4>
          <Show when={rows}>
            <span class="standing-work__count">
              {t("bot.standing.history.count", { count: rows?.length ?? 0 })}
            </span>
          </Show>
        </div>
        <Show
          when={rows}
          fallback={
            <Show
              when={props.standing.historyErrors[props.work.work]}
              fallback={
                <LoadingState
                  class="standing-work__muted"
                  label={t("bot.standing.history.loading")}
                />
              }
            >
              {(error) => (
                <div class="standing-work__history-error" role="alert">
                  <p>{error()}</p>
                  <Button variant="quiet" onClick={() => props.onHistory(props.work.work)}>
                    {t("bot.standing.retry")}
                  </Button>
                </div>
              )}
            </Show>
          }
        >
          {(firings) => (
            <Show
              when={firings().length > 0}
              fallback={
                <p class="standing-work__muted" role="status">
                  {t("bot.standing.history.empty")}
                </p>
              }
            >
              <ol class="standing-work__firings">
                <For each={firings()}>
                  {(firing) => <StandingFiring firing={firing} timeZone={props.work.time_zone} />}
                </For>
              </ol>
            </Show>
          )}
        </Show>
      </div>
    );
  }

  return (
    <article class="standing-work__row" data-standing-work={props.work.work}>
      <div class="standing-work__head">
        <h3>{props.work.name}</h3>
        <Badge class={`standing-work__status standing-work__status--${statusOf(props.work).kind}`}>
          {statusOf(props.work).label}
        </Badge>
        <Show when={!props.work.done}>
          <Switch
            class="standing-work__switch"
            checked={!props.work.paused}
            disabled={!props.canManage || props.standing.busy !== null}
            ariaLabel={`${props.work.paused ? t("bot.standing.action.resume") : t("bot.standing.action.pause")} ${props.work.name}`}
            onChange={(on) => props.onPause(props.work.work, !on)}
          />
        </Show>
      </div>
      <p class="standing-work__creator">{t("bot.standing.creator", { name: creatorName() })}</p>

      <dl class="standing-work__facts">
        <div>
          <dt>{t("bot.standing.when")}</dt>
          <dd>{standingWhen(props.work.trigger, props.work.time_zone, locale())}</dd>
        </div>
        <div>
          <dt>{t("bot.standing.next")}</dt>
          <dd>{standingNext(props.work.next_due, props.work.time_zone, locale())}</dd>
        </div>
        <div>
          <dt>{t("bot.standing.recent")}</dt>
          <dd>{recent()}</dd>
        </div>
      </dl>
      <Show
        when={standingWorkdayHint(
          props.work.trigger,
          props.work.next_due,
          props.work.time_zone,
          locale(),
          props.work.workday_calendar_known,
        )}
      >
        {(hint) => <p class="standing-work__hint">{hint()}</p>}
      </Show>

      <Show when={props.work.failures > 0 && props.work.paused}>
        <p class="standing-work__failure">
          {t("bot.standing.status.failures", { count: props.work.failures })}
        </p>
      </Show>

      <div class="standing-work__actions">
        <Button
          variant="quiet"
          icon="play"
          disabled={!props.canManage || props.standing.busy !== null || props.standing.spacePaused}
          title={props.standing.spacePaused ? t("bot.standing.runPaused") : undefined}
          onClick={() => props.onRun(props.work.work)}
        >
          {t("bot.standing.action.run")}
        </Button>
        <ActionMenu
          label={t("notify.rowMenu", { name: props.work.name })}
          disabled={props.standing.busy !== null}
          onTrigger={(element) => {
            menuTrigger = element;
          }}
          items={[
            {
              label: t("bot.standing.action.editTime"),
              icon: "edit",
              disabled: !props.canManage || props.standing.busy !== null,
              onSelect: () => props.onEdit(props.work, "schedule"),
            },
            {
              label: t("bot.standing.action.editPrompt"),
              disabled: !props.canManage || props.standing.busy !== null,
              onSelect: () => props.onEdit(props.work, "prompt"),
            },
            {
              label: props.expanded()
                ? t("bot.standing.action.hideHistory")
                : t("bot.standing.action.history"),
              icon: "clock",
              onSelect: () => props.onToggleHistory(props.work.work),
            },
            {
              label: t("bot.standing.action.delete"),
              icon: "trash",
              danger: true,
              disabled: !props.canManage || props.standing.busy !== null,
              onSelect: () => props.onArmDelete(props.work.work),
            },
          ]}
        />
        <InlineConfirm
          armed={props.armed()}
          label={t("bot.standing.action.delete")}
          confirmLabel={t("bot.standing.action.confirmDelete")}
          hint={t("bot.standing.delete.confirm", { name: props.work.name })}
          disabled={!props.canManage || props.standing.busy !== null}
          hiddenTrigger
          fallback={() => menuTrigger}
          onArm={() => props.onArmDelete(props.work.work)}
          onCancel={props.onCancelDelete}
          onConfirm={() => props.onRemove(props.work.work)}
        />
      </div>

      <Show when={props.work.trigger.kind === "watch"}>
        <p class="standing-work__hint">{t("bot.standing.watcherHint")}</p>
      </Show>
      <Show when={props.expanded()}>{history()}</Show>
    </article>
  );
}

export default function BotStandingWork(props: BotStandingWorkProps) {
  const [expanded, setExpanded] = createSignal<Record<string, boolean>>({});
  const [armedDelete, setArmedDelete] = createSignal<string | null>(null);

  const botId = createMemo(() => props.bot.id);
  createEffect(
    () => ({ bot: botId(), load: props.onLoad }),
    ({ load }) => load(),
  );

  function toggleHistory(work: string) {
    const open = !expanded()[work];
    setExpanded((current) => ({ ...current, [work]: open }));
    if (open && props.standing.history[work] === undefined) props.onHistory(work);
  }

  async function remove(work: string) {
    await props.onRemove(work);
    setArmedDelete(null);
  }

  return (
    <section class="bot-section standing-work" aria-label={t("bot.standing.title")}>
      <h2 class="bot-section__title">{t("bot.standing.title")}</h2>

      <Show when={props.standing.spacePaused}>
        <Banner tone="info" class="standing-work__space-paused">
          {props.soloLocal ? t("bot.standing.spacePausedPersonal") : t("bot.standing.spacePaused")}
        </Banner>
        <p class="standing-work__run-paused">{t("bot.standing.runPaused")}</p>
      </Show>

      <Show when={props.standing.error}>
        {(error) => (
          <Banner
            tone="error"
            retryLabel={props.standing.loaded ? undefined : t("bot.standing.retry")}
            onRetry={props.standing.loaded ? undefined : props.onLoad}
          >
            {error()}
          </Banner>
        )}
      </Show>

      <Show
        when={props.standing.loaded || props.standing.error}
        fallback={<LoadingState label={t("bot.standing.loading")} />}
      >
        <Show
          when={props.standing.rows.length > 0}
          fallback={
            <Show when={!props.standing.error}>
              <EmptyState
                class="standing-work__empty"
                title={t("bot.standing.empty.title")}
                description={t("bot.standing.empty.text")}
                live
              />
            </Show>
          }
        >
          <div class="standing-work__rows">
            <For each={props.standing.rows}>
              {(work) => (
                <StandingWorkRow
                  work={work}
                  account={props.account}
                  users={props.users}
                  canManage={
                    work.creator === props.account.id || props.bot.owner === props.account.id
                  }
                  standing={props.standing}
                  expanded={() => expanded()[work.work] === true}
                  armed={() => armedDelete() === work.work}
                  onToggleHistory={toggleHistory}
                  onHistory={props.onHistory}
                  onArmDelete={setArmedDelete}
                  onCancelDelete={() => setArmedDelete(null)}
                  onPause={props.onPause}
                  onRun={props.onRun}
                  onRemove={remove}
                  onEdit={props.onEdit}
                />
              )}
            </For>
          </div>
        </Show>
      </Show>
    </section>
  );
}
