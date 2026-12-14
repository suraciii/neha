import { createEffect, createSignal, onCleanup } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";

export default function RosterAppsMenu(props: {
  boardsOpen: boolean;
  allTasksOpen: boolean;
  automationsOpen: boolean;
  libraryOpen: boolean;
  onBoards?: () => void;
  onAllTasks?: () => void;
  onAutomations?: () => void;
  onPlugins: () => void;
  onOpenChange?: (open: boolean) => void;
}) {
  const [open, setOpen] = createSignal(false);
  let reported = false;
  let trigger: HTMLButtonElement | undefined;
  let menu: HTMLDivElement | undefined;
  const workspaceOpen = () =>
    props.libraryOpen || props.boardsOpen || props.allTasksOpen || props.automationsOpen;

  function close(returnFocus: boolean) {
    setOpen(false);
    if (returnFocus) queueMicrotask(() => trigger?.focus());
  }

  function choose(action: () => void) {
    // Hand the keyboard back before the surface unmounts, so a close that later
    // moves focus has a stable place to return to.
    trigger?.focus({ preventScroll: true });
    setOpen(false);
    action();
  }

  function onLauncherKeydown(event: KeyboardEvent & { currentTarget: HTMLDivElement }) {
    const items = [
      ...event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])'),
    ];
    if (items.length === 0) return;
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (at < 0) return;
    const step = (delta: number) => items[(at + delta + items.length) % items.length]?.focus();
    if (event.key === "ArrowRight") {
      event.preventDefault();
      step(1);
    } else if (event.key === "ArrowLeft") {
      event.preventDefault();
      step(-1);
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      step(2);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      step(-2);
    } else if (event.key === "Home") {
      event.preventDefault();
      items[0]?.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      items[items.length - 1]?.focus();
    } else if (event.key === "Tab") {
      // Tab leaves the launcher instead of trapping the keyboard in a menu that
      // is not modal. Closing a tick later lets the browser move focus first.
      queueMicrotask(() => setOpen(false));
    }
  }

  createEffect(
    () => open(),
    (shown) => {
      if (shown !== reported) {
        reported = shown;
        props.onOpenChange?.(shown);
      }
      if (!shown) return;
      queueMicrotask(() =>
        menu?.querySelector<HTMLElement>('[role="menuitem"]:not([disabled])')?.focus(),
      );
    },
  );
  onCleanup(() => {
    if (reported) props.onOpenChange?.(false);
  });

  // Closing a Workspace surface returns the keyboard to the launcher's trigger
  // when the close left focus on the body, as removing the surface's own Back
  // control does. A close that landed on another control keeps that control.
  createEffect(
    () => workspaceOpen(),
    (shown, previous) => {
      if (previous !== true || shown) return;
      queueMicrotask(() => {
        const active = document.activeElement;
        if (active === null || active === document.body) {
          trigger?.focus({ preventScroll: true });
        }
      });
    },
  );

  return (
    <div class="roster__apps-wrap">
      <button
        class={`roster__apps${workspaceOpen() ? " is-active" : ""}`}
        type="button"
        ref={trigger}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-current={workspaceOpen() ? "page" : undefined}
        aria-label={t("roster.workspaceNav")}
        title={t("roster.workspaceNav")}
        onClick={() => setOpen(!open())}
      >
        <Icon name="grid" />
      </button>
      <Popover
        anchor={trigger}
        open={open()}
        onClose={(reason) => close(reason === "escape")}
        align="end"
        minWidth={196}
        maxWidth={232}
        role="menu"
        label={t("roster.workspaceNav")}
        class="action-menu roster__launcher"
        panelRef={(element) => {
          menu = element;
        }}
        onKeyDown={onLauncherKeydown}
      >
        <button
          class={`roster__work${props.boardsOpen ? " is-active" : ""}`}
          type="button"
          role="menuitem"
          data-workspace-item="boards"
          aria-current={props.boardsOpen ? "page" : undefined}
          disabled={!props.onBoards}
          onClick={() => {
            const action = props.onBoards;
            if (action) choose(action);
          }}
        >
          <Icon name="columns" size="lg" />
          {t("boards.title")}
        </button>
        <button
          class={`roster__work${props.allTasksOpen ? " is-active" : ""}`}
          type="button"
          role="menuitem"
          data-workspace-item="all-tasks"
          aria-current={props.allTasksOpen ? "page" : undefined}
          disabled={!props.onAllTasks}
          onClick={() => {
            const action = props.onAllTasks;
            if (action) choose(action);
          }}
        >
          <Icon name="check" size="lg" />
          {t("all.title")}
        </button>
        <button
          class={`roster__work${props.automationsOpen ? " is-active" : ""}`}
          type="button"
          role="menuitem"
          data-workspace-item="automations"
          aria-current={props.automationsOpen ? "page" : undefined}
          disabled={!props.onAutomations}
          onClick={() => {
            const action = props.onAutomations;
            if (action) choose(action);
          }}
        >
          <Icon name="repeat" size="lg" />
          {t("automations.title")}
        </button>
        <button
          class={`roster__plugins${props.libraryOpen ? " is-active" : ""}`}
          type="button"
          role="menuitem"
          data-workspace-item="plugins"
          aria-current={props.libraryOpen ? "page" : undefined}
          onClick={() => choose(props.onPlugins)}
        >
          <Icon name="grid" size="lg" />
          {t("roster.plugins")}
        </button>
      </Popover>
    </div>
  );
}
