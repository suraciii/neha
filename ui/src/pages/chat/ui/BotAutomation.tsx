// The Bot details panel's Automation tab: schedules and Watchers, their
// recent Firings, and the direct controls the Space authorizes.

import { createEffect, createSignal, For, Show } from "solid-js";
import type { Account, AutomationFireView, AutomationView, Bot, User } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import ActionMenu from "@/shared/ui/ActionMenu";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import {
  type AutomationState,
  automationAbsolute,
  automationNext,
  automationWhen,
} from "../model/automation";
import "./BotAutomation.css";

interface BotAutomationProps {
  bot: Bot;
  account: Account;
  users: User[];
  automation: AutomationState;
  onLoad: () => void;
  onHistory: (work: string) => void;
  onPause: (work: string, paused: boolean) => void;
  onRun: (work: string) => void;
  onRemove: (work: string) => Promise<void>;
  onEdit: (work: AutomationView, field: "schedule" | "prompt") => void;
}

interface AutomationRowProps {
  work: AutomationView;
  account: Account;
  users: User[];
  canManage: boolean;
  automation: AutomationState;
  expanded: () => boolean;
  armed: () => boolean;
  onToggleHistory: (work: string) => void;
  onHistory: (work: string) => void;
  onArmDelete: (work: string) => void;
  onCancelDelete: () => void;
  onPause: (work: string, paused: boolean) => void;
  onRun: (work: string) => void;
  onRemove: (work: string) => Promise<void>;
  onEdit: (work: AutomationView, field: "schedule" | "prompt") => void;
}

function statusOf(work: AutomationView): { label: string; kind: string } {
  if (work.done) return { label: t("bot.automation.status.done"), kind: "done" };
  if (work.paused) return { label: t("bot.automation.status.paused"), kind: "paused" };
  if (work.failures > 0) {
    return {
      label:
        work.failures === 1
          ? t("bot.automation.status.failureOne")
          : t("bot.automation.status.failures", { count: work.failures }),
      kind: "failed",
    };
  }
  return { label: t("bot.automation.status.active"), kind: "active" };
}

function outcomeOf(firing: AutomationFireView): { label: string; kind: string } {
  const outcome = firing.outcome;
  if (outcome.kind === "started") {
    return {
      label: t(
        outcome.check ? "bot.automation.outcome.startedChanged" : "bot.automation.outcome.started",
      ),
      kind: "started",
    };
  }
  if (outcome.kind === "checked") {
    return { label: t("bot.automation.outcome.checked"), kind: "checked" };
  }
  return {
    label: t(`bot.automation.skip.${outcome.reason}`),
    kind: "skipped",
  };
}

function runResult(firing: AutomationFireView): string | null {
  switch (firing.run_status) {
    case "failed":
      return t("bot.automation.run.failed");
    case "cancelled":
      return t("bot.automation.run.cancelled");
    case "succeeded":
      return t("bot.automation.run.succeeded");
    case "running":
      return t("bot.automation.run.running");
    case "waiting":
      return t("bot.automation.run.waiting");
    case "queued":
      return t("bot.automation.run.queued");
    default:
      return null;
  }
}

function AutomationFiring(props: { firing: AutomationFireView; timeZone: string }) {
  const outcome = () => outcomeOf(props.firing);
  const result = () => runResult(props.firing);
  const hasResult = () => props.firing.run_status !== undefined && props.firing.run_status !== null;
  return (
    <li class="automation__firing">
      <div class="automation__firing-head">
        <span class={`automation__outcome automation__outcome--${outcome().kind}`}>
          {outcome().label}
        </span>
        <time datetime={props.firing.fired_at}>
          {automationAbsolute(props.firing.fired_at, props.timeZone, locale())}
        </time>
      </div>
      <Show when={hasResult()}>
        <Show when={result()}>{(label) => <p class="automation__run-result">{label()}</p>}</Show>
        <Show when={props.firing.run_error}>
          {(error) => (
            <p class="automation__error" role="alert">
              {error()}
            </p>
          )}
        </Show>
      </Show>
    </li>
  );
}

function AutomationRow(props: AutomationRowProps) {
  let menuTrigger: HTMLButtonElement | undefined;
  function creatorName(): string {
    if (props.work.creator === props.account.id) return t("bot.info.owner.you");
    return (
      props.users.find((user) => user.id === props.work.creator)?.display_name ??
      t("bot.info.owner.unknown")
    );
  }

  function recent(): string {
    const history = props.automation.history[props.work.work];
    if (history === undefined) {
      return props.automation.historyLoading[props.work.work]
        ? t("bot.automation.recent.loading")
        : props.automation.historyErrors[props.work.work]
          ? t("bot.automation.recent.unavailable")
          : t("bot.automation.recent.none");
    }
    const latest = history[0];
    if (!latest) return t("bot.automation.recent.none");
    return `${outcomeOf(latest).label} · ${automationAbsolute(
      latest.fired_at,
      props.work.time_zone,
      locale(),
    )}`;
  }

  function history() {
    const rows = props.automation.history[props.work.work];
    return (
      <div class="automation__history" data-automation-history={props.work.work}>
        <div class="automation__history-head">
          <h4>{t("bot.automation.history.title")}</h4>
          <Show when={rows}>
            <span class="automation__count">
              {t("bot.automation.history.count", { count: rows?.length ?? 0 })}
            </span>
          </Show>
        </div>
        <Show
          when={rows}
          fallback={
            <Show
              when={props.automation.historyErrors[props.work.work]}
              fallback={
                <p class="automation__muted" role="status">
                  {t("bot.automation.history.loading")}
                </p>
              }
            >
              {(error) => (
                <div class="automation__history-error" role="alert">
                  <p>{error()}</p>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    onClick={() => props.onHistory(props.work.work)}
                  >
                    {t("bot.automation.retry")}
                  </button>
                </div>
              )}
            </Show>
          }
        >
          {(firings) => (
            <Show
              when={firings().length > 0}
              fallback={
                <p class="automation__muted" role="status">
                  {t("bot.automation.history.empty")}
                </p>
              }
            >
              <ol class="automation__firings">
                <For each={firings()}>
                  {(firing) => <AutomationFiring firing={firing} timeZone={props.work.time_zone} />}
                </For>
              </ol>
            </Show>
          )}
        </Show>
      </div>
    );
  }

  return (
    <article class="automation__row" data-automation={props.work.work}>
      <div class="automation__head">
        <h3>{props.work.name}</h3>
        <span class={`automation__status automation__status--${statusOf(props.work).kind}`}>
          {statusOf(props.work).label}
        </span>
      </div>
      <p class="automation__creator">{t("bot.automation.creator", { name: creatorName() })}</p>

      <dl class="automation__facts">
        <div>
          <dt>{t("bot.automation.when")}</dt>
          <dd>{automationWhen(props.work.trigger, props.work.time_zone, locale())}</dd>
        </div>
        <div>
          <dt>{t("bot.automation.next")}</dt>
          <dd>{automationNext(props.work.next_due, props.work.time_zone, locale())}</dd>
        </div>
        <div>
          <dt>{t("bot.automation.recent")}</dt>
          <dd>{recent()}</dd>
        </div>
      </dl>

      <Show when={props.work.failures > 0 && props.work.paused}>
        <p class="automation__failure">
          {t("bot.automation.status.failures", { count: props.work.failures })}
        </p>
      </Show>

      <div class="automation__actions">
        <button
          class="btn btn--quiet"
          type="button"
          disabled={!props.canManage || props.automation.busy !== null}
          onClick={() => props.onPause(props.work.work, !props.work.paused)}
        >
          <Icon name={props.work.paused ? "play" : "pause"} size="sm" />
          {props.work.paused ? t("bot.automation.action.resume") : t("bot.automation.action.pause")}
        </button>
        <button
          class="btn btn--quiet"
          type="button"
          disabled={!props.canManage || props.automation.busy !== null}
          onClick={() => props.onRun(props.work.work)}
        >
          <Icon name="play" size="sm" />
          {t("bot.automation.action.run")}
        </button>
        <ActionMenu
          label={t("notify.rowMenu", { name: props.work.name })}
          disabled={props.automation.busy !== null}
          onTrigger={(element) => {
            menuTrigger = element;
          }}
          items={[
            {
              label: t("bot.automation.action.editTime"),
              icon: "edit",
              disabled: !props.canManage || props.automation.busy !== null,
              onSelect: () => props.onEdit(props.work, "schedule"),
            },
            {
              label: t("bot.automation.action.editPrompt"),
              disabled: !props.canManage || props.automation.busy !== null,
              onSelect: () => props.onEdit(props.work, "prompt"),
            },
            {
              label: props.expanded()
                ? t("bot.automation.action.hideHistory")
                : t("bot.automation.action.history"),
              icon: "clock",
              onSelect: () => props.onToggleHistory(props.work.work),
            },
            {
              label: t("bot.automation.action.delete"),
              icon: "trash",
              danger: true,
              disabled: !props.canManage || props.automation.busy !== null,
              onSelect: () => props.onArmDelete(props.work.work),
            },
          ]}
        />
        <InlineConfirm
          armed={props.armed()}
          label={t("bot.automation.action.delete")}
          confirmLabel={t("bot.automation.action.confirmDelete")}
          hint={t("bot.automation.delete.confirm", { name: props.work.name })}
          disabled={!props.canManage || props.automation.busy !== null}
          hiddenTrigger
          fallback={() => menuTrigger}
          onArm={() => props.onArmDelete(props.work.work)}
          onCancel={props.onCancelDelete}
          onConfirm={() => props.onRemove(props.work.work)}
        />
      </div>

      <Show when={props.work.trigger.kind === "watch"}>
        <p class="automation__hint">{t("bot.automation.watcherHint")}</p>
      </Show>
      <Show when={props.expanded()}>{history()}</Show>
    </article>
  );
}

export default function BotAutomation(props: BotAutomationProps) {
  const [expanded, setExpanded] = createSignal<Record<string, boolean>>({});
  const [armedDelete, setArmedDelete] = createSignal<string | null>(null);

  createEffect(
    () => props.bot.id,
    () => props.onLoad(),
  );

  function toggleHistory(work: string) {
    const open = !expanded()[work];
    setExpanded((current) => ({ ...current, [work]: open }));
    if (open && props.automation.history[work] === undefined) props.onHistory(work);
  }

  async function remove(work: string) {
    await props.onRemove(work);
    setArmedDelete(null);
  }

  return (
    <section class="bot-section automation" aria-label={t("bot.automation.title")}>
      <h2 class="bot-section__title">{t("bot.automation.title")}</h2>

      <Show when={props.automation.spacePaused}>
        <div class="banner automation__space-paused" role="status">
          <Icon name="pause" size="sm" />
          <span>{t("bot.automation.spacePaused")}</span>
        </div>
      </Show>

      <Show when={props.automation.error}>
        {(error) => (
          <div class="banner banner--error automation__error" role="alert">
            <Icon name="alert" size="sm" />
            <span>{error()}</span>
            <Show when={!props.automation.loaded}>
              <button class="link-btn" type="button" onClick={props.onLoad}>
                {t("bot.automation.retry")}
              </button>
            </Show>
          </div>
        )}
      </Show>

      <Show
        when={props.automation.loaded || props.automation.error}
        fallback={
          <p class="automation__muted" role="status">
            {t("bot.automation.loading")}
          </p>
        }
      >
        <Show
          when={props.automation.rows.length > 0}
          fallback={
            <Show when={!props.automation.error}>
              <div class="side-empty automation__empty" role="status">
                <p class="side-empty__title">{t("bot.automation.empty.title")}</p>
                <p class="side-empty__text">{t("bot.automation.empty.text")}</p>
              </div>
            </Show>
          }
        >
          <div class="automation__rows">
            <For each={props.automation.rows}>
              {(work) => (
                <AutomationRow
                  work={work}
                  account={props.account}
                  users={props.users}
                  canManage={
                    work.creator === props.account.id || props.bot.owner === props.account.id
                  }
                  automation={props.automation}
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
