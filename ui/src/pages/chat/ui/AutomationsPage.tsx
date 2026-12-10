// The top-level Automations view: every Automation the signed-in User may
// manage, across the Bots they can use. A row runs or pauses its Automation in
// place; its deeper controls stay on the Bot's Automations tab.

import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Bot, Commands, StandingWorkView } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import { standingNext, standingWhen } from "../model/standing";
import "./AutomationsPage.css";

interface AutomationsPageProps {
  open: boolean;
  commands: Commands;
  bots: Bot[];
  onOpenBot: (bot: Bot) => void;
  onBack: () => void;
}

function stateOf(work: StandingWorkView): { label: string; kind: string } {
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

export default function AutomationsPage(props: AutomationsPageProps) {
  const [rows, setRows] = createSignal<StandingWorkView[]>([]);
  const [spacePaused, setSpacePaused] = createSignal(false);
  const [loading, setLoading] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  let reads = 0;

  async function load(): Promise<void> {
    const read = ++reads;
    setLoading(true);
    setError(null);
    try {
      const [works, space] = await Promise.all([
        props.commands.command<StandingWorkView[]>("standing_work_list", {}),
        props.commands.command<{ standing_work_paused: boolean }>("space_settings"),
      ]);
      if (read !== reads) return;
      setRows(Array.isArray(works) ? works : []);
      setSpacePaused(space.standing_work_paused === true);
      setLoaded(true);
    } catch (reason) {
      if (read !== reads) return;
      setError(t("automations.loadFailed"));
      if (!loaded()) setRows([]);
    } finally {
      if (read === reads) setLoading(false);
    }
  }

  createEffect(
    () => props.open,
    (open) => {
      if (open) void load();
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
      works: works.sort((left, right) => left.seq.localeCompare(right.seq)),
    }));
  });

  async function setPaused(work: StandingWorkView, paused: boolean): Promise<void> {
    if (busy() !== null) return;
    setBusy(work.work);
    setError(null);
    try {
      await props.commands.command("standing_work_update", { work: work.work, paused });
      await load();
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setBusy(null);
    }
  }

  async function runNow(work: string): Promise<void> {
    if (busy() !== null) return;
    setBusy(work);
    setError(null);
    try {
      await props.commands.command("standing_work_run", { work });
      await load();
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setBusy(null);
    }
  }

  return (
    <Show when={props.open}>
      <section class="automations-page" aria-label={t("automations.title")}>
        <header class="automations-page__head">
          <button
            class="btn automations-page__back"
            type="button"
            aria-label={t("chat.back")}
            onClick={props.onBack}
          >
            <Icon name="chevron-left" size="sm" />
          </button>
          <h1>{t("automations.title")}</h1>
        </header>
        <div class="automations-page__body">
          <Show when={spacePaused()}>
            <p class="automations-page__note" role="status">
              {t("automations.spacePaused")}
            </p>
          </Show>
          <Show when={error()}>
            {(said) => (
              <div class="automations-page__empty" role="alert">
                <p>{said()}</p>
                <button class="btn btn--quiet" type="button" onClick={() => void load()}>
                  {t("automations.retry")}
                </button>
              </div>
            )}
          </Show>
          <Show when={!error() && loading() && !loaded()}>
            <p class="automations-page__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>
          <Show when={!error() && loaded() && rows().length === 0}>
            <div class="automations-page__empty">
              <p>{t("automations.empty")}</p>
              <p class="automations-page__hint">{t("automations.empty.hint")}</p>
            </div>
          </Show>
          <For each={groups()}>
            {(group) => (
              <section class="automations-page__group">
                <Show when={group.bot}>
                  {(bot) => (
                    <h2 class="automations-page__bot">
                      <BotAvatar
                        name={bot().name}
                        shape={bot().picture?.shape}
                        colour={bot().picture?.colour}
                        value={bot().picture?.value ?? undefined}
                        size="sm"
                      />
                      <span>{bot().name}</span>
                    </h2>
                  )}
                </Show>
                <ul class="automations-page__list">
                  <For each={group.works}>
                    {(work) => {
                      const state = () => stateOf(work);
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
                          </div>
                          <span
                            class={`automations-page__state automations-page__state--${state().kind}`}
                          >
                            {state().label}
                          </span>
                          <div class="automations-page__actions">
                            <Show when={!work.done && work.can_manage === true}>
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={busy() !== null}
                                onClick={() => void setPaused(work, !work.paused)}
                              >
                                {work.paused ? t("automations.resume") : t("automations.pause")}
                              </button>
                              <Show when={!work.paused}>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  disabled={busy() !== null}
                                  onClick={() => void runNow(work.work)}
                                >
                                  {t("automations.runNow")}
                                </button>
                              </Show>
                            </Show>
                            <Show when={group.bot}>
                              {(bot) => (
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  onClick={() => props.onOpenBot(bot())}
                                >
                                  {t("automations.openBot")}
                                </button>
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
      </section>
    </Show>
  );
}
