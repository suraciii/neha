import { Portal } from "@solidjs/web";
import {
  createMemo,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  onSettled,
  Show,
} from "solid-js";
import { t } from "@/shared/i18n";
import {
  type PlanEntry,
  type WorkPlanSummary,
  type WorkProgressState,
  workProgressBriefs,
} from "@/shared/lib/chat";
import {
  createNarrowViewport,
  firstFocusable,
  holdFocusIn,
  openShortcutLayer,
} from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { WorkProgressStateLine } from "./WorkProgressBar";
import WorkProgressList from "./WorkProgressList";
import "./WorkProgress.css";

export interface WorkProgressPanelProps {
  summary: WorkPlanSummary;
  entries?: readonly PlanEntry[] | null;
  state: WorkProgressState;
  surface: "chat" | "thread";
  scopeTitle?: string;
  why?: string;
  waitingOn?: number;
  waitingTitle?: string | null;
  now?: number;
  boundTask?: boolean;
  onOpenRun?: (trigger?: HTMLElement) => void;
  onClear?: () => Promise<string | null>;
  onClose: () => void;
  onNeedPlan?: () => void;
  opener?: () => HTMLElement | undefined;
}

export default function WorkProgressPanel(props: WorkProgressPanelProps) {
  const titleId = createUniqueId();
  const narrow = createNarrowViewport();
  const [confirming, setConfirming] = createSignal(false);
  const [clearing, setClearing] = createSignal(false);
  const [clearError, setClearError] = createSignal<string | null>(null);
  const [mounted, setMounted] = createSignal(false);
  let layerEl: HTMLDivElement | undefined;
  let panelEl: HTMLElement | undefined;
  let closeEl: HTMLButtonElement | undefined;
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  let inerted: HTMLElement[] = [];
  let needPlanKey: string | null = null;

  const why = createMemo(() => {
    const given = props.why?.trim() ?? "";
    if (given !== "") return given;
    if (props.state === "waiting") {
      return workProgressBriefs({
        summary: props.summary,
        state: props.state,
        waitingOn: props.waitingOn,
        waitingTitle: props.waitingTitle,
        now: props.now,
      }).long;
    }
    return "";
  });

  const clearable = () =>
    props.onClear !== undefined &&
    props.boundTask !== true &&
    props.state !== "run" &&
    props.state !== "done" &&
    props.state !== "cancel";

  const restoreFocus = () => {
    const target = props.opener?.() ?? opener;
    if (target?.isConnected) target.focus({ preventScroll: true });
  };

  function releaseInert() {
    for (const element of inerted) element.inert = false;
    inerted = [];
  }

  function applyInert(enabled: boolean) {
    if (enabled === inerted.length > 0) return;
    releaseInert();
    if (!enabled || !layerEl) return;
    const host = layerEl.parentElement;
    if (!host) return;
    for (const child of Array.from(host.children)) {
      if (child === layerEl) break;
      if (!(child instanceof HTMLElement) || child.inert) continue;
      child.inert = true;
      inerted.push(child);
    }
  }

  createTrackedEffect(() => {
    const isConfirming = confirming();
    const isClearing = clearing();
    const layer = {
      id: "work-progress",
      close: () => {
        if (isClearing) return;
        if (isConfirming) {
          setConfirming(false);
          setClearError(null);
          return;
        }
        props.onClose();
      },
    };
    return openShortcutLayer(layer);
  });

  createTrackedEffect(() => {
    if (!clearable() && confirming()) {
      setConfirming(false);
      setClearError(null);
    }
  });

  function requestPlan() {
    if (props.entries !== null && props.entries !== undefined) {
      needPlanKey = null;
      return;
    }
    const key = `${props.summary.updated_at}\u0000${props.summary.done}/${props.summary.total}`;
    if (needPlanKey === key) return;
    needPlanKey = key;
    props.onNeedPlan?.();
  }

  createTrackedEffect(() => {
    if (!mounted()) return;
    requestPlan();
  });

  createTrackedEffect(() => {
    if (!narrow()) {
      applyInert(false);
      return;
    }
    const releaseTrap = holdFocusIn({
      panel: () => panelEl,
      fallback: () => closeEl ?? firstFocusable(panelEl),
    });
    applyInert(true);
    return () => {
      releaseTrap();
      applyInert(false);
    };
  });

  onSettled(() => {
    setMounted(true);
    requestPlan();
    applyInert(narrow());
    panelEl?.focus({ preventScroll: true });
    queueMicrotask(() => {
      if (mounted() && panelEl?.isConnected && !panelEl.contains(document.activeElement)) {
        panelEl.focus({ preventScroll: true });
      }
    });
    return () => {
      setMounted(false);
      releaseInert();
      const active = document.activeElement;
      const focusWasInside =
        active === null ||
        active === document.body ||
        (panelEl !== undefined && (active === panelEl || panelEl.contains(active)));
      if (focusWasInside) restoreFocus();
    };
  });

  async function clearProgress() {
    if (clearing() || props.onClear === undefined) return;
    setClearing(true);
    setClearError(null);
    try {
      const error = await props.onClear();
      if (error !== null) {
        setClearError(error);
        setClearing(false);
        return;
      }
      props.onClose();
    } catch {
      setClearError(t("workProgress.clearFailed"));
      setClearing(false);
    }
  }

  return (
    <Portal>
      <div
        ref={(element) => {
          layerEl = element;
        }}
        class={`work-progress-panel-layer${narrow() ? " work-progress-panel-layer--modal" : ""}`}
        data-work-progress-layer="true"
        data-modal={narrow() ? "true" : "false"}
        onPointerDown={(event) => {
          if (event.target !== event.currentTarget || clearing()) return;
          if (confirming()) {
            setConfirming(false);
            setClearError(null);
            return;
          }
          props.onClose();
        }}
      >
        <section
          ref={(element) => {
            panelEl = element;
          }}
          class="work-progress-panel"
          data-work-progress-panel="true"
          role="dialog"
          aria-modal={narrow() ? "true" : undefined}
          aria-labelledby={titleId}
          tabindex="-1"
        >
          <span
            class="work-progress-panel__grabber"
            data-work-progress-grabber="true"
            aria-hidden="true"
          />
          <header class="work-progress-panel__head">
            <h2 id={titleId} class="work-progress-panel__title">
              {t("workProgress.title")}
            </h2>
            <WorkProgressStateLine state={props.state} />
            <IconButton
              ref={(element) => {
                closeEl = element;
              }}
              icon="x"
              label={t("workProgress.close")}
              tooltip={false}
              size="lg"
              class="work-progress-panel__close"
              onClick={() => {
                if (clearing()) return;
                if (confirming()) {
                  setConfirming(false);
                  setClearError(null);
                  return;
                }
                props.onClose();
              }}
            />
          </header>
          <div class="work-progress-panel__scroll">
            <WorkProgressList
              summary={props.summary}
              entries={props.entries}
              state={props.state}
              embedded={false}
              showHeading={false}
              scopeTitle={props.scopeTitle}
              why={why()}
              now={props.now}
            />
          </div>
          <Show when={confirming() && clearable()}>
            <footer
              class="work-progress-panel__foot work-progress-panel__foot--confirm"
              data-work-progress-confirm="true"
            >
              <p class="work-progress-panel__confirm">{t("workProgress.clearConfirm")}</p>
              <div class="work-progress-panel__actions">
                <Button
                  variant="quiet"
                  size="lg"
                  disabled={clearing()}
                  onClick={() => {
                    setConfirming(false);
                    setClearError(null);
                  }}
                >
                  {t("workProgress.cancel")}
                </Button>
                <Button
                  variant="danger"
                  size="lg"
                  loading={clearing()}
                  disabled={clearing()}
                  onClick={() => void clearProgress()}
                >
                  {t("workProgress.confirmClear")}
                </Button>
              </div>
            </footer>
          </Show>
          <Show when={!confirming() && (clearable() || (props.state === "run" && props.onOpenRun))}>
            <footer class="work-progress-panel__foot">
              <Show when={clearable()}>
                <Button
                  variant="quiet"
                  size="lg"
                  class="work-progress-panel__clear"
                  onClick={() => {
                    setConfirming(true);
                    setClearError(null);
                  }}
                >
                  {t("workProgress.clear")}
                </Button>
              </Show>
              <Show when={props.state === "run" && props.onOpenRun}>
                <Button
                  variant="quiet"
                  size="lg"
                  class="work-progress-panel__run"
                  onClick={(event) => props.onOpenRun?.(event.currentTarget)}
                >
                  <span>{t("workProgress.viewRunDetails")}</span>
                  <Icon name="arrow-right" size="sm" />
                </Button>
              </Show>
            </footer>
          </Show>
          <Show when={clearError()}>
            {(error) => (
              <p class="work-progress-panel__error" role="alert">
                {error()}
              </p>
            )}
          </Show>
        </section>
      </div>
    </Portal>
  );
}
