import { createSignal, onSettled, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Bot, BotActiveRunsResult, Commands, RunListItem } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createNarrowViewport } from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import DialogShell from "@/shared/ui/DialogShell";
import { LoadingState } from "@/shared/ui/Spinner";
import type { ActiveWorkController, ActiveWorkFocus } from "../../model/activeWork";
import ActiveCounts from "./ActiveCounts";
import ActiveWorkList from "./ActiveWorkList";
import "./ActiveWork.css";

interface ActiveWorkDrawerProps {
  bot: Bot | null;
  data: BotActiveRunsResult | null;
  loading: boolean;
  offline: boolean;
  current?: ActiveWorkFocus | null;
  isAdmin: boolean;
  commands: Commands;
  activeWork: Pick<ActiveWorkController, "removeRun" | "refresh">;
  onClose: () => void;
  onOpenConversation: (run: RunListItem, trigger: HTMLElement) => void;
  onOpenTrace: (run: RunListItem, trigger: HTMLElement) => void;
  onOpenLimit?: () => void;
  restoreFocus?: HTMLElement | null | (() => HTMLElement | undefined);
}

// The Chat-side host of the shared worklist: a 352px right drawer on desktop
// and a 54% bottom sheet on a phone. The sheet expands to full height by its
// handle or an upward drag, and a downward drag collapses or closes it.
export default function ActiveWorkDrawer(props: ActiveWorkDrawerProps) {
  const narrow = createNarrowViewport();
  const [expanded, setExpanded] = createSignal(false);
  const [dragging, setDragging] = createSignal(false);
  let panel: HTMLDivElement | undefined;
  let suppressClick = false;
  let drag: {
    pointerId: number;
    startY: number;
    startHeight: number;
    moved: boolean;
    target: HTMLElement;
  } | null = null;

  const dialog = createHistoryDialog({
    isMobile: narrow,
    key: "ActiveWork",
    onClose: () => props.onClose(),
  });
  onSettled(() => dialog.show());

  function leave(action: () => void) {
    dialog.leave();
    action();
  }

  function startDrag(event: PointerEvent) {
    if (!narrow() || !panel) return;
    if (event.pointerType === "mouse" && event.button !== 0) return;
    // The handle is a button first: its click toggles the sheet. Capturing
    // the pointer on the header would retarget that click away from it.
    if ((event.target as Element | null)?.closest?.("button")) return;
    const target = event.currentTarget as HTMLElement;
    drag = {
      pointerId: event.pointerId,
      startY: event.clientY,
      startHeight: panel.getBoundingClientRect().height,
      moved: false,
      target,
    };
    try {
      target.setPointerCapture?.(event.pointerId);
    } catch {
      // A synthetic pointer has no active capture; dragging still tracks it.
    }
  }

  function moveDrag(event: PointerEvent) {
    if (!narrow()) return;
    if (!drag || !panel || event.pointerId !== drag.pointerId) return;
    const dy = event.clientY - drag.startY;
    if (!drag.moved && Math.abs(dy) <= 6) return;
    drag.moved = true;
    setDragging(true);
    const viewport = window.innerHeight;
    const max = viewport - 12;
    const min = Math.round(viewport * 0.3);
    const height = Math.min(max, Math.max(min, drag.startHeight - dy));
    panel.style.height = `${height}px`;
  }

  function endDrag(event: PointerEvent) {
    if (!narrow()) return;
    if (!drag || !panel || event.pointerId !== drag.pointerId) return;
    const dy = event.clientY - drag.startY;
    const moved = drag.moved;
    const target = drag.target;
    drag = null;
    try {
      target.releasePointerCapture?.(event.pointerId);
    } catch {
      // Releasing an uncaptured synthetic pointer is harmless.
    }
    panel.style.height = "";
    setDragging(false);
    if (!moved) return;
    suppressClick = true;
    setTimeout(() => {
      suppressClick = false;
    }, 0);
    if (dy < -40) setExpanded(true);
    else if (dy > 60) {
      if (expanded()) setExpanded(false);
      else dialog.close();
    }
  }

  function cancelDrag(event: PointerEvent) {
    if (!narrow()) return;
    if (!drag || !panel || event.pointerId !== drag.pointerId) return;
    try {
      drag.target.releasePointerCapture?.(event.pointerId);
    } catch {
      // Releasing an uncaptured synthetic pointer is harmless.
    }
    drag = null;
    panel.style.height = "";
    setDragging(false);
  }

  function toggleExpanded() {
    if (suppressClick) return;
    setExpanded((value) => !value);
  }

  const botName = () => props.bot?.name ?? "";
  const label = () => t("active.dialog.aria", { name: botName() });

  const header = () => (
    <div
      class="active-drawer__head"
      onPointerDown={startDrag}
      onPointerMove={moveDrag}
      onPointerUp={endDrag}
      onPointerCancel={cancelDrag}
    >
      <Show
        when={narrow()}
        fallback={
          <div class="active-drawer__identity">
            <BotAvatar name={botName()} picture={props.bot?.picture} size="sm" />
            <span class="active-drawer__name">{botName()}</span>
          </div>
        }
      >
        <button
          type="button"
          class="active-drawer__handle"
          aria-label={expanded() ? t("active.collapse") : t("active.expand")}
          aria-expanded={expanded() ? "true" : "false"}
          onClick={toggleExpanded}
        >
          <BotAvatar name={botName()} picture={props.bot?.picture} size="sm" />
          <span class="active-drawer__name">{botName()}</span>
        </button>
      </Show>
      <ActiveCounts
        data={props.data}
        header
        offline={props.offline}
        focusable={!narrow()}
        class="active-drawer__counts"
      />
    </div>
  );

  return (
    <DialogShell
      ariaLabel={label()}
      closeLabel={t("common.close")}
      hideClose={narrow()}
      class={`active-drawer${narrow() ? " active-drawer--sheet" : " active-drawer--drawer"}${expanded() ? " active-drawer--full" : ""}${dragging() ? " active-drawer--dragging" : ""}`}
      layerClass={`active-drawer-layer${narrow() ? " active-drawer-layer--sheet" : ""}`}
      bodyClass="active-drawer__body"
      headerContent={header}
      panelRef={(element) => {
        panel = element;
      }}
      initialFocus={() =>
        panel?.querySelector<HTMLElement>(".active-drawer__handle, .dialog__close") ?? undefined
      }
      restoreFocus={props.restoreFocus}
      onClose={() => dialog.close()}
    >
      <Show
        when={props.data}
        fallback={
          <div class="active-drawer__state">
            <Show
              when={props.loading}
              fallback={<p class="active-work-list__notice">{t("active.empty")}</p>}
            >
              <LoadingState label={t("common.loading")} />
            </Show>
          </div>
        }
      >
        {(data) => (
          <ActiveWorkList
            data={data()}
            commands={props.commands}
            activeWork={props.activeWork}
            offline={props.offline}
            current={props.current}
            isAdmin={props.isAdmin}
            onOpenConversation={(run, trigger) =>
              leave(() => props.onOpenConversation(run, trigger))
            }
            onOpenTrace={(run, trigger) => leave(() => props.onOpenTrace(run, trigger))}
            onOpenLimit={
              props.onOpenLimit === undefined ? undefined : () => leave(() => props.onOpenLimit?.())
            }
            fallbackFocus={() =>
              panel?.querySelector<HTMLElement>(".active-drawer__body") ?? undefined
            }
          />
        )}
      </Show>
    </DialogShell>
  );
}
