// The Bot details panel's Automation preview: the Bot's Automation count and
// how each one stands, with one direct entry to the Automations page where
// pause, history, delete, and edits live. A preview never repeats a partial
// management surface.

import { createEffect, createMemo, For, Show } from "solid-js";
import type { Bot, StandingWorkView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { LoadingState } from "@/shared/ui/Spinner";
import { type StandingWorkState, standingSummary } from "../model/standing";
import "./BotStandingWork.css";

interface BotStandingWorkProps {
  bot: Bot;
  // A one-person Local Deployment speaks in the personal voice when its
  // Automations are paused; a shared Space names the admin.
  soloLocal?: boolean;
  standing: StandingWorkState;
  onLoad: () => void;
  // Opens the Automations page, where every Automation is managed.
  onManage?: () => void;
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

export default function BotStandingWork(props: BotStandingWorkProps) {
  const botId = createMemo(() => props.bot.id);
  createEffect(
    () => ({ bot: botId(), load: props.onLoad }),
    ({ load }) => load(),
  );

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
          <p class="standing-work__summary">{standingSummary(props.standing.rows)}</p>
          <ul class="standing-work__preview">
            <For each={props.standing.rows}>
              {(work) => {
                const state = () => statusOf(work);
                return (
                  <li class="standing-work__preview-row" data-standing-work={work.work}>
                    <span class="standing-work__preview-name">{work.name}</span>
                    <Badge class={`standing-work__status standing-work__status--${state().kind}`}>
                      {state().label}
                    </Badge>
                  </li>
                );
              }}
            </For>
          </ul>
        </Show>
      </Show>

      <Show when={props.onManage}>
        {(onManage) => (
          <div class="standing-work__actions">
            <Button variant="quiet" iconEnd="chevron-right" onClick={onManage()}>
              {t("bot.standing.manage")}
            </Button>
          </div>
        )}
      </Show>
    </section>
  );
}
