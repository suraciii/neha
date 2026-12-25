// The Screen panel's workbench: the picture, the shown Computer's processes,
// and the Chat's Files as tabs over a watched screen, plus the Bot's current
// screen intent while watching. Owns the tab state and process rows; the panel
// keeps the connection, focus targets, and layout.
import { createMemo, createSignal, createUniqueId, untrack } from "solid-js";
import type { Commands, Computer, FileSummary, RunActivity } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { BackgroundProcessItem } from "@/shared/lib/computers";
import { listedProcesses } from "@/shared/lib/computers";
import type { ScreenState } from "../model/screen";
import { latestScreenIntent } from "../model/screenIntent";
import { computerFileRows } from "./ComputerFiles";
import type { WorkbenchTab, WorkbenchView } from "./screenSupport";

export interface ScreenWorkbenchInputs {
  props: {
    files?: Record<string, FileSummary>;
    activity?: RunActivity | null;
    activities?: RunActivity[];
    computer?: Computer | null;
    bot: string;
    immersive?: boolean;
    commands?: Commands;
  };
  state: () => ScreenState;
  controlled: () => boolean;
  expanded: () => boolean;
  closeVaultPicker: () => void;
  closeDesktopKeys: () => void;
  hideKeyboard: () => void;
  blurBridge: () => void;
  stopInertia: () => void;
  stopEdgePan: () => void;
  root: () => HTMLElement | undefined;
  host: () => HTMLDivElement | undefined;
  workbenchTrigger: () => HTMLButtonElement | undefined;
}

export function createScreenWorkbench(inputs: ScreenWorkbenchInputs) {
  const {
    props,
    state,
    controlled,
    expanded,
    closeVaultPicker,
    closeDesktopKeys,
    hideKeyboard,
    blurBridge,
    stopInertia,
    stopEdgePan,
    root,
    host,
    workbenchTrigger,
  } = inputs;
  // The Screen workbench: the picture on every mount, with the shown
  // Computer's processes and the Chat's files as overlays over it. The process
  // rows are mirrored here so the header knows whether a Processes tab has
  // anything to offer.
  const [workbenchView, setWorkbenchView] = createSignal<WorkbenchView>("screen");
  const [processItems, setProcessItems] = createSignal<BackgroundProcessItem[]>([]);
  const workbenchId = createUniqueId();
  let processRefresh: (() => void) | null = null;

  // The workbench and the Bot's intent are read-only views of a watched
  // screen: they disappear the moment the User takes control, and the
  // workbench resets to the picture whenever the picture stops or its tab
  // loses its content.
  const workbenchAllowed = () => state() === "live" && !controlled();
  const fileRows = createMemo(() => computerFileRows(props.files));
  const filesAvailable = () => fileRows().length > 0;
  const processesAvailable = () => listedProcesses(processItems()).length > 0;
  const hasWorkbench = () => workbenchAllowed() && (filesAvailable() || processesAvailable());
  const workbenchOpen = () =>
    workbenchAllowed() &&
    workbenchView() !== "screen" &&
    (workbenchView() === "processes" ? processesAvailable() : filesAvailable());
  const runningProcesses = createMemo(
    () => processItems().filter((item) => item.status === "running").length,
  );
  const workbenchItems = createMemo((): WorkbenchTab[] => {
    const items: WorkbenchTab[] = [
      { value: "screen", label: t("screen.workbench.screen"), icon: "monitor" },
    ];
    if (processesAvailable()) {
      items.push({
        value: "processes",
        label: t("screen.workbench.processes"),
        icon: "terminal",
      });
    }
    if (filesAvailable()) {
      items.push({ value: "files", label: t("screen.workbench.files"), icon: "folder" });
    }
    return items;
  });
  // The shown Computer's process list, read while the picture is live. It
  // stays mounted through a takeover so releasing control returns the
  // Processes tab with its rows already in place.
  const processFilter = createMemo(() => {
    const computer = props.computer?.id;
    if (!computer || !props.commands || state() !== "live") return null;
    return computer;
  });
  const watchingIntent = createMemo(() => {
    if (state() !== "live" || controlled()) return null;
    const runs = props.activities?.length
      ? props.activities
      : props.activity
        ? [props.activity]
        : [];
    return latestScreenIntent(runs, props.computer?.id ?? null, props.bot);
  });
  const visibleIntent = () => {
    const current = watchingIntent();
    if (!current || workbenchView() !== "screen") return null;
    return current;
  };
  function registerProcessRefresh(refresh: (() => void) | null) {
    processRefresh = refresh;
  }

  function resetProcessRefresh() {
    processRefresh = null;
  }

  function refreshProcesses() {
    processRefresh?.();
  }

  // Opening the workbench leaves the picture's controls and typing target
  // behind: the tabs in the overlay are the controls now, and the hidden text
  // bridge gives up focus so a soft keyboard cannot cover the list.
  function openWorkbench() {
    if (!untrack(workbenchAllowed)) return;
    const next: WorkbenchView = untrack(processesAvailable)
      ? "processes"
      : untrack(filesAvailable)
        ? "files"
        : "screen";
    if (next === "screen") return;
    closeVaultPicker();
    closeDesktopKeys();
    hideKeyboard();
    blurBridge();
    stopInertia();
    stopEdgePan();
    setWorkbenchView(next);
    if (typeof queueMicrotask === "function") {
      queueMicrotask(() =>
        root()
          ?.querySelector<HTMLElement>(
            ".screen__workbench-tabs .segmented__item[aria-pressed='true']",
          )
          ?.focus({ preventScroll: true }),
      );
    }
  }

  function closeWorkbench(focus = false) {
    if (untrack(workbenchView) === "screen") return;
    setWorkbenchView("screen");
    if (!focus || typeof queueMicrotask !== "function") return;
    queueMicrotask(() => {
      const trigger = workbenchTrigger();
      if (trigger?.isConnected) trigger.focus({ preventScroll: true });
    });
  }

  // When the workbench returns to the picture on its own (its selected tab
  // lost its content), focus goes to the workbench trigger while it remains,
  // or the canvas, instead of dropping onto document.body.
  function restoreWorkbenchFocus() {
    if (typeof queueMicrotask !== "function") return;
    queueMicrotask(() => {
      // An inline desktop card shares the page with the Chat composer. Only
      // take focus back when the reader is still in the card (or the focused
      // row vanished with the workbench); a reader who moved to the composer
      // keeps it. A room or an expanded card owns the surface and always
      // restores its focus.
      if (!props.immersive && !expanded()) {
        const active = document.activeElement;
        const inCard =
          active === null || active === document.body || root()?.contains(active) === true;
        if (!inCard) return;
      }
      const trigger = workbenchTrigger();
      if (trigger?.isConnected) {
        trigger.focus({ preventScroll: true });
        return;
      }
      host()?.querySelector<HTMLCanvasElement>("canvas")?.focus({ preventScroll: true });
    });
  }

  function toggleWorkbench() {
    if (untrack(workbenchOpen)) {
      closeWorkbench(true);
      return;
    }
    openWorkbench();
  }

  function selectWorkbenchView(view: WorkbenchView) {
    if (view === "screen") {
      closeWorkbench(true);
      return;
    }
    if (view === "processes" && !untrack(processesAvailable)) return;
    if (view === "files" && !untrack(filesAvailable)) return;
    setWorkbenchView(view);
  }

  return {
    workbenchView,
    setWorkbenchView,
    processItems,
    setProcessItems,
    workbenchId,
    workbenchAllowed,
    fileRows,
    filesAvailable,
    processesAvailable,
    hasWorkbench,
    workbenchOpen,
    runningProcesses,
    workbenchItems,
    processFilter,
    watchingIntent,
    visibleIntent,
    registerProcessRefresh,
    resetProcessRefresh,
    refreshProcesses,
    openWorkbench,
    closeWorkbench,
    restoreWorkbenchFocus,
    toggleWorkbench,
    selectWorkbenchView,
  };
}
