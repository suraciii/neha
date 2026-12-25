// The Bot details panel's Automation preview: the Bot's Automation count and
// how each one stands, with one direct entry to the Automations page where
// pause, history, delete, and edits live. A preview never repeats a partial
// management surface.

import { createEffect, createMemo, For, Show } from "solid-js";
import type { AutomationView, Bot } from "@/shared/api";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { LoadingState } from "@/shared/ui/Spinner";
import { type AutomationState, automationSummary } from "../model/automation";
import "./BotAutomations.css";

interface BotAutomationsProps {
  bot: Bot;
  // A one-person Local Deployment speaks in the personal voice when its
  // Automations are paused; a shared Space names the admin.
  soloLocal?: boolean;
  standing: AutomationState;
  onLoad: () => void;
  // Opens the Automations page, where every Automation is managed.
  onManage?: () => void;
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

export default function BotAutomations(props: BotAutomationsProps) {
  const botId = createMemo(() => props.bot.id);
  createEffect(
    () => ({ bot: botId(), load: props.onLoad }),
    ({ load }) => load(),
  );

  return (
    <section class="bot-section automation" aria-label={t("bot.automation.title")}>
      <h2 class="bot-section__title">{t("bot.automation.title")}</h2>

      <Show when={props.standing.spacePaused}>
        <Banner tone="info" class="automation__space-paused">
          {props.soloLocal
            ? t("bot.automation.spacePausedPersonal")
            : t("bot.automation.spacePaused")}
        </Banner>
        <p class="automation__run-paused">{t("bot.automation.runPaused")}</p>
      </Show>

      <Show when={props.standing.error}>
        {(error) => (
          <Banner
            tone="error"
            retryLabel={props.standing.loaded ? undefined : t("bot.automation.retry")}
            onRetry={props.standing.loaded ? undefined : props.onLoad}
          >
            {error()}
          </Banner>
        )}
      </Show>

      <Show
        when={props.standing.loaded || props.standing.error}
        fallback={<LoadingState label={t("bot.automation.loading")} />}
      >
        <Show
          when={props.standing.rows.length > 0}
          fallback={
            <Show when={!props.standing.error}>
              <EmptyState
                class="automation__empty"
                title={t("bot.automation.empty.title")}
                description={t("bot.automation.empty.text")}
                live
              />
            </Show>
          }
        >
          <p class="automation__summary">{automationSummary(props.standing.rows)}</p>
          <ul class="automation__preview">
            <For each={props.standing.rows}>
              {(work) => {
                const state = () => statusOf(work);
                return (
                  <li class="automation__preview-row" data-automation={work.work}>
                    <span class="automation__preview-name">{work.name}</span>
                    <Badge class={`automation__status automation__status--${state().kind}`}>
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
          <div class="automation__actions">
            <Button variant="quiet" iconEnd="chevron-right" onClick={onManage()}>
              {t("bot.automation.manage")}
            </Button>
          </div>
        )}
      </Show>
    </section>
  );
}
