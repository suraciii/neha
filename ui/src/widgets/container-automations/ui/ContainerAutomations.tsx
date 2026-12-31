// Quiet Automation preview for one Group or Board's settings sheet.
// Renders nothing when the container has no Automations, and lists each
// attached Automation's live status with one direct entry to the Automations
// page when present.

import { createEffect, createSignal, For, Show } from "solid-js";
import type { AutomationView, Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import "./ContainerAutomations.css";

interface ContainerAutomationsProps {
  containerId: string;
  commands?: Commands;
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

export default function ContainerAutomations(props: ContainerAutomationsProps) {
  const [rows, setRows] = createSignal<AutomationView[]>([]);

  createEffect(
    () => ({ commands: props.commands, containerId: props.containerId }),
    ({ commands, containerId }) => {
      setRows([]);
      if (!commands || !containerId) {
        return;
      }
      let stale = false;
      void Promise.resolve(commands.command("automation_list", {}))
        .then((list) => {
          if (stale) return;
          setRows(
            Array.isArray(list) ? list.filter((work) => work.conversation === containerId) : [],
          );
        })
        .catch(() => {
          if (!stale) setRows([]);
        });
      return () => {
        stale = true;
      };
    },
  );

  return (
    <Show when={rows().length > 0}>
      <section class="container-automations" aria-label={t("bot.automation.title")}>
        <h3 class="container-automations__title">{t("bot.automation.title")}</h3>
        <ul class="container-automations__list">
          <For each={rows()}>
            {(work) => {
              const status = () => statusOf(work);
              return (
                <li class="container-automations__row" data-automation={work.work}>
                  <span class="container-automations__name">{work.name}</span>
                  <Badge
                    class={`container-automations__status container-automations__status--${status().kind}`}
                  >
                    {status().label}
                  </Badge>
                </li>
              );
            }}
          </For>
        </ul>
        <Show when={props.onManage}>
          {(onManage) => (
            <div class="container-automations__actions">
              <Button variant="quiet" iconEnd="chevron-right" onClick={() => onManage()()}>
                {t("bot.automation.manage")}
              </Button>
            </div>
          )}
        </Show>
      </section>
    </Show>
  );
}
