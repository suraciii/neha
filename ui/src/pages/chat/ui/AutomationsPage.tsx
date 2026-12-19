// The top-level Automations view: every Automation the signed-in User may
// manage, across the Bots they can use. A row runs or pauses its Automation in
// place; its deeper controls stay on the Bot's Automations tab.

import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Bot, Commands, StandingWorkView } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { compareSeq } from "@/shared/lib/primitives";
import Banner from "@/shared/ui/Banner";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import PageHeader from "@/shared/ui/PageHeader";
import { LoadingState } from "@/shared/ui/Spinner";
import Switch from "@/shared/ui/Switch";
import { standingNext, standingWhen, standingWorkdayHint } from "../model/standing";
import "./AutomationsPage.css";

interface AutomationsPageProps {
  open: boolean;
  commands: Commands;
  bots: Bot[];
  onOpenBot: (bot: Bot) => void;
  onBack: () => void;
}

function stateOf(work: StandingWorkView, spacePaused: boolean): { label: string; kind: string } {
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
  if (spacePaused) {
    return { label: t("automations.state.waitingSpace"), kind: "active" };
  }
  return { label: t("automations.state.enabled"), kind: "active" };
}

// The switch names the change it applies, with the Automation it belongs to.
function pauseLabel(work: StandingWorkView): string {
  const action = work.paused ? t("automations.resume") : t("automations.pause");
  return `${action} ${work.name}`;
}

export default function AutomationsPage(props: AutomationsPageProps) {
  const [rows, setRows] = createSignal<StandingWorkView[]>([]);
  const [spacePaused, setSpacePaused] = createSignal(false);
  const [loading, setLoading] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  // A refused read and a refused action are different failures: only the read
  // can be answered by reading again, so only the read owns a retry.
  const [readError, setReadError] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [pendingPause, setPendingPause] = createSignal<{ work: string; paused: boolean } | null>(
    null,
  );
  let reads = 0;

  async function load(): Promise<void> {
    const read = ++reads;
    setLoading(true);
    setReadError(null);
    try {
      const [works, space] = await Promise.all([
        props.commands.command("standing_work_list", {}),
        props.commands.command("space_settings"),
      ]);
      if (read !== reads) return;
      setRows(Array.isArray(works) ? works : []);
      setSpacePaused(space.standing_work_paused === true);
      setLoaded(true);
    } catch {
      if (read !== reads) return;
      setReadError(t("automations.loadFailed"));
      if (!loaded()) setRows([]);
    } finally {
      if (read === reads) setLoading(false);
    }
  }

  createEffect(
    () => props.open,
    (open) => {
      if (!open) return;
      // Opening the page starts from a clean slate; a refusal the reader
      // already dismissed with Back does not follow them in.
      setActionError(null);
      void load();
    },
  );

  const groups = createMemo(() => {
    const byBot = new Map<string, StandingWorkView[]>();
    for (const row of rows()) {
      const known = byBot.get(row.bot);
      if (known) known.push(row);
      else byBot.set(row.bot, [row]);
    }
    return [...byBot.entries()].map(([bot, works]) => ({
      bot: props.bots.find((known) => known.id === bot),
      works: works.sort((left, right) => compareSeq(left.seq, right.seq)),
    }));
  });

  async function setPaused(work: StandingWorkView, paused: boolean): Promise<void> {
    if (busy() !== null) return;
    setBusy(work.work);
    setPendingPause({ work: work.work, paused });
    setActionError(null);
    try {
      await props.commands.command("standing_work_update", { work: work.work, paused });
      await load();
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setPendingPause(null);
      setBusy(null);
    }
  }

  async function runNow(work: string): Promise<void> {
    if (busy() !== null) return;
    setBusy(work);
    setActionError(null);
    try {
      await props.commands.command("standing_work_run", { work });
      await load();
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setBusy(null);
    }
  }

  return (
    <Show when={props.open}>
      <section class="automations-page" aria-label={t("automations.title")}>
        <PageHeader
          class="automations-page__head"
          measure="full"
          backClass="automations-page__back"
          backLabel={t("chat.back")}
          onBack={props.onBack}
          title={t("automations.title")}
        />
        <div class="automations-page__body">
          <div class="automations-page__column">
            <Show when={spacePaused()}>
              <Banner tone="info">{t("automations.spacePaused")}</Banner>
            </Show>
            <Show when={readError()}>
              {(said) => (
                <Banner
                  tone="error"
                  retryLabel={t("automations.retry")}
                  onRetry={() => void load()}
                >
                  {said()}
                </Banner>
              )}
            </Show>
            {/* An action the Space refused is its own message: reading the
                list again cannot retry the change the User asked for. */}
            <Show when={actionError()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>
            <Show when={!readError() && loading() && !loaded()}>
              <LoadingState class="automations-page__empty" label={t("common.loading")} />
            </Show>
            <Show when={!readError() && loaded() && rows().length === 0}>
              <EmptyState
                class="automations-page__empty"
                align="start"
                title={t("automations.empty")}
                description={t("automations.empty.hint")}
              />
            </Show>
            <For each={groups()}>
              {(group) => (
                <section class="automations-page__group">
                  <Show when={group.bot}>
                    {(bot) => (
                      <h2 class="automations-page__bot">
                        <BotAvatar name={bot().name} picture={bot().picture} size="sm" />
                        <span>{bot().name}</span>
                      </h2>
                    )}
                  </Show>
                  <ul class="automations-page__list">
                    <For each={group.works}>
                      {(work) => {
                        const state = () => stateOf(work, spacePaused());
                        return (
                          <li class="automations-page__row" data-work={work.work}>
                            <div class="automations-page__text">
                              <span class="automations-page__name">{work.name}</span>
                              <span class="automations-page__meta">
                                {standingWhen(work.trigger, work.time_zone, locale())}
                              </span>
                              <span class="automations-page__meta">
                                {standingNext(work.next_due, work.time_zone, locale())}
                              </span>
                              <Show
                                when={standingWorkdayHint(
                                  work.trigger,
                                  work.next_due,
                                  work.time_zone,
                                  locale(),
                                  work.workday_calendar_known,
                                )}
                              >
                                {(hint) => <span class="automations-page__hint">{hint()}</span>}
                              </Show>
                            </div>
                            <span
                              class={`automations-page__state automations-page__state--${state().kind}`}
                            >
                              {state().label}
                            </span>
                            <div class="automations-page__actions">
                              <Show when={!work.done && work.can_manage === true}>
                                <Switch
                                  class="automations-page__switch"
                                  checked={(() => {
                                    const pending = pendingPause();
                                    return !(pending?.work === work.work
                                      ? pending.paused
                                      : work.paused);
                                  })()}
                                  disabled={busy() !== null}
                                  ariaLabel={pauseLabel(work)}
                                  onChange={(on) => void setPaused(work, !on)}
                                />
                                <Show when={!work.paused && !spacePaused()}>
                                  <Button
                                    variant="quiet"
                                    disabled={busy() !== null}
                                    onClick={() => void runNow(work.work)}
                                  >
                                    {t("automations.runNow")}
                                  </Button>
                                </Show>
                              </Show>
                              <Show when={group.bot}>
                                {(bot) => (
                                  <Button variant="quiet" onClick={() => props.onOpenBot(bot())}>
                                    {t("automations.openBot")}
                                  </Button>
                                )}
                              </Show>
                            </div>
                          </li>
                        );
                      }}
                    </For>
                  </ul>
                </section>
              )}
            </For>
          </div>
        </div>
      </section>
    </Show>
  );
}
