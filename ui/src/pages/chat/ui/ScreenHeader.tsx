import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import StatePill from "@/shared/ui/StatePill";
import type { ScreenState } from "../model/screen";

// The screen's top bar: whose screen it is, who holds it, the takeover action,
// the workbench entry, and the landscape chrome toggle. Focus refs stay with the
// panel so it can restore or migrate focus on close, expand, and collapse.
export default function ScreenHeader(props: {
  immersive: boolean;
  title: string;
  state: ScreenState;
  readOnly: boolean;
  controlled: boolean;
  claiming: boolean;
  releasing: boolean;
  hasWorkbench: boolean;
  workbenchOpen: boolean;
  workbenchId: string;
  landscape: boolean;
  runningProcesses: number;
  onDismiss: () => void;
  onClaim: () => void;
  onGiveBack: () => void;
  onToggleWorkbench: () => void;
  onCollapseChrome: () => void;
  setBackButton: (element: HTMLButtonElement) => void;
  setCloseButton: (element: HTMLButtonElement) => void;
  setWorkbenchTrigger: (element: HTMLButtonElement) => void;
}) {
  const workbenchLabel = () =>
    props.workbenchOpen
      ? t("screen.workbench.close")
      : props.runningProcesses > 0
        ? t("screen.workbench.openCount", { count: props.runningProcesses })
        : t("screen.workbench.open");

  return (
    <header class="screen__head">
      <Show when={props.immersive}>
        <button
          class="icon-btn page__back screen__back"
          type="button"
          ref={(element) => props.setBackButton(element)}
          onClick={props.onDismiss}
          aria-label={t("screen.back")}
          title={t("screen.back")}
        >
          <Icon name="chevron-left" size="sm" />
        </button>
      </Show>
      <h2 class="screen__title" title={props.title}>
        {props.title}
      </h2>
      <StatePill
        class="screen__state"
        state={props.state === "live" ? "connected" : props.state === "failed" ? "failed" : "idle"}
        label={t(`screen.state.${props.state}`)}
      />
      <span class="screen__spacer" />
      <Show when={props.state === "live"}>
        <span
          class={
            props.readOnly
              ? "screen__control screen__control--readonly"
              : props.controlled
                ? "screen__control screen__control--you"
                : "screen__control"
          }
          role="status"
          title={!props.readOnly && props.controlled ? t("screen.control.youHint") : undefined}
        >
          {props.readOnly
            ? t("screen.control.readOnly")
            : props.controlled
              ? t("screen.control.you")
              : t("screen.control.watch")}
        </span>
        <Show
          when={props.readOnly}
          fallback={
            <Show
              when={props.controlled}
              fallback={
                <button
                  class="btn btn--primary screen__action"
                  type="button"
                  disabled={props.claiming}
                  onClick={props.onClaim}
                >
                  {props.claiming ? t("screen.claiming") : t("screen.takeControl")}
                </button>
              }
            >
              <button
                class="btn btn--quiet screen__action"
                type="button"
                disabled={props.releasing}
                onClick={props.onGiveBack}
              >
                {props.releasing ? t("screen.releasing") : t("screen.done")}
              </button>
            </Show>
          }
        >
          <button class="btn btn--quiet screen__action" type="button" onClick={props.onDismiss}>
            {t("screen.done")}
          </button>
        </Show>
      </Show>
      <Show when={props.hasWorkbench}>
        <button
          class={
            props.workbenchOpen
              ? "icon-btn screen__workbench-toggle screen__workbench-toggle--on"
              : "icon-btn screen__workbench-toggle"
          }
          type="button"
          ref={(element) => props.setWorkbenchTrigger(element)}
          aria-label={workbenchLabel()}
          title={workbenchLabel()}
          aria-expanded={props.workbenchOpen ? "true" : "false"}
          aria-controls={props.workbenchId}
          onClick={props.onToggleWorkbench}
        >
          <Icon name="columns" size="sm" />
          <span class="screen__workbench-label">
            {props.workbenchOpen ? t("screen.workbench.screen") : t("screen.workbench.panels")}
          </span>
          <Show when={!props.workbenchOpen && props.runningProcesses > 0}>
            <span class="screen__workbench-count" aria-hidden="true">
              {props.runningProcesses}
            </span>
          </Show>
        </button>
      </Show>
      <Show when={props.landscape}>
        <button
          class="icon-btn screen__chrome-toggle"
          type="button"
          aria-label={t("screen.chrome.hide")}
          title={t("screen.chrome.hide")}
          aria-expanded="true"
          onClick={props.onCollapseChrome}
        >
          <Icon name="chevron-up" size="sm" />
        </button>
      </Show>
      <Show when={!props.immersive}>
        <button
          class="icon-btn screen__close"
          type="button"
          ref={(element) => props.setCloseButton(element)}
          onClick={props.onDismiss}
          aria-label={t("screen.close")}
          title={t("screen.close")}
        >
          <Icon name="x" size="sm" />
        </button>
      </Show>
    </header>
  );
}
