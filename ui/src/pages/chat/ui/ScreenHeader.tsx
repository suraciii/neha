import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import StatePill from "@/shared/ui/StatePill";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import type { ScreenState } from "../model/screen";

// The screen's top bar: whose screen it is, who holds it, the takeover action,
// the workbench entry, and the landscape chrome toggle. Focus refs stay with the
// panel so it can restore or migrate focus on close, expand, and collapse.
export default function ScreenHeader(props: {
  immersive: boolean;
  title: string;
  state: ScreenState;
  // A Hosted Computer still waiting for an active slot while the screen opens.
  queued?: boolean;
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

  const [controlAnchor, setControlAnchor] = createSignal<HTMLSpanElement>();
  const controlHint = () =>
    !props.readOnly && props.controlled ? t("screen.control.youHint") : undefined;
  const controlTip = useTooltip({
    content: controlHint,
    anchor: controlAnchor,
    disabled: () => props.state !== "live" || props.readOnly || !props.controlled,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <header class="screen__head">
      <Show when={props.immersive}>
        <IconButton
          icon="chevron-left"
          label={t("screen.back")}
          size="lg"
          shape="circle"
          variant="outline"
          class="page__back screen__back"
          ref={(element) => props.setBackButton(element)}
          onClick={props.onDismiss}
        />
      </Show>
      <h2 class="screen__title" title={props.title}>
        {props.title}
      </h2>
      <StatePill
        class="screen__state"
        state={props.state === "live" ? "connected" : props.state === "failed" ? "failed" : "idle"}
        label={
          props.state === "starting" && props.queued === true
            ? t("computer.state.queued")
            : t(`screen.state.${props.state}`)
        }
      />
      <span class="screen__spacer" />
      <Show when={props.state === "live"}>
        <span
          ref={setControlAnchor}
          class={
            props.readOnly
              ? "screen__control screen__control--readonly"
              : props.controlled
                ? "screen__control screen__control--you"
                : "screen__control"
          }
          role="status"
          onMouseEnter={controlTip.onMouseEnter}
          onMouseLeave={controlTip.onMouseLeave}
          onPointerDown={controlTip.onPointerDown}
        >
          {props.readOnly
            ? t("screen.control.readOnly")
            : props.controlled
              ? t("screen.control.you")
              : t("screen.control.watch")}
        </span>
        <TooltipPopover
          anchor={controlAnchor()}
          open={controlTip.open()}
          tooltipId={controlTip.tooltipId}
          content={controlHint()}
          onClose={controlTip.hide}
        />
        <Show
          when={props.readOnly}
          fallback={
            <Show
              when={props.controlled}
              fallback={
                <Button
                  variant="primary"
                  size="sm"
                  class="screen__action"
                  disabled={props.claiming}
                  onClick={props.onClaim}
                >
                  {props.claiming ? t("screen.claiming") : t("screen.takeControl")}
                </Button>
              }
            >
              <Button
                variant="quiet"
                size="sm"
                class="screen__action"
                disabled={props.releasing}
                onClick={props.onGiveBack}
              >
                {props.releasing ? t("screen.releasing") : t("screen.done")}
              </Button>
            </Show>
          }
        >
          <Button variant="quiet" size="sm" class="screen__action" onClick={props.onDismiss}>
            {t("screen.done")}
          </Button>
        </Show>
      </Show>
      <Show when={props.hasWorkbench}>
        <IconButton
          icon="columns"
          label={workbenchLabel()}
          class={
            props.workbenchOpen
              ? "screen__workbench-toggle screen__workbench-toggle--on"
              : "screen__workbench-toggle"
          }
          ariaExpanded={props.workbenchOpen}
          ariaControls={props.workbenchId}
          ref={(element) => props.setWorkbenchTrigger(element)}
          badge={
            !props.workbenchOpen && props.runningProcesses > 0 ? (
              <span class="screen__workbench-count" aria-hidden="true">
                {props.runningProcesses}
              </span>
            ) : undefined
          }
          onClick={props.onToggleWorkbench}
        />
      </Show>
      <Show when={props.landscape}>
        <IconButton
          icon="chevron-up"
          label={t("screen.chrome.hide")}
          class="screen__chrome-toggle"
          ariaExpanded={true}
          onClick={props.onCollapseChrome}
        />
      </Show>
      <Show when={!props.immersive}>
        <IconButton
          icon="x"
          label={t("screen.close")}
          class="screen__close"
          ref={(element) => props.setCloseButton(element)}
          onClick={props.onDismiss}
        />
      </Show>
    </header>
  );
}
