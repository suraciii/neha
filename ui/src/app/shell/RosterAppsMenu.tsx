import { createEffect, createSignal, onCleanup } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";

// The roster footer's Workspace entry: a trigger beside the account, and the
// single-column menu it opens for the views beside the Chat. The trigger wears
// the stacked-layers mark, which no destination shares, so the entry and the
// Plugins row never read as one thing. The menu is the shared one, so the arrow
// keys walk its rows one by one. Escape, or a chosen row, closes it and hands
// the keyboard back to the trigger; Tab closes it and walks on from the
// trigger; a press elsewhere closes it and leaves the keyboard where the
// reader pressed.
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
  const workspaceOpen = () =>
    props.libraryOpen || props.boardsOpen || props.allTasksOpen || props.automationsOpen;

  // The roster counts its resident menus, so an open one is reported as it
  // changes and cleared when the row goes away.
  createEffect(
    () => open(),
    (shown) => {
      if (shown === reported) return;
      reported = shown;
      props.onOpenChange?.(shown);
    },
  );
  onCleanup(() => {
    if (reported) props.onOpenChange?.(false);
  });

  // Closing a Workspace surface returns the keyboard to the entry's trigger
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

  // The trigger names itself in words beside its mark; the folded roster paints
  // only the mark, so the aria-label names the control in either shape. The
  // caret turns with the menu: down while it is closed, up once it is open.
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
        <Icon name="layers" class="roster__apps-mark" />
        <span class="roster__apps-label">{t("roster.workspace")}</span>
        <Icon name={open() ? "chevron-up" : "chevron-down"} size="sm" class="roster__apps-caret" />
      </button>
      <MenuPanel
        anchor={trigger}
        open={open()}
        label={t("roster.workspaceNav")}
        onClose={() => setOpen(false)}
        align="end"
        minWidth={160}
        maxWidth={240}
        class="roster__launcher"
      >
        <MenuItem
          icon="kanban"
          label={t("boards.title")}
          class={props.boardsOpen ? "is-active" : ""}
          data-workspace-item="boards"
          ariaCurrent={props.boardsOpen ? "page" : undefined}
          disabled={!props.onBoards}
          onSelect={props.onBoards}
        />
        <MenuItem
          icon="tasks"
          label={t("all.title")}
          class={props.allTasksOpen ? "is-active" : ""}
          data-workspace-item="all-tasks"
          ariaCurrent={props.allTasksOpen ? "page" : undefined}
          disabled={!props.onAllTasks}
          onSelect={props.onAllTasks}
        />
        <MenuItem
          icon="routine"
          label={t("automations.title")}
          class={props.automationsOpen ? "is-active" : ""}
          data-workspace-item="automations"
          ariaCurrent={props.automationsOpen ? "page" : undefined}
          disabled={!props.onAutomations}
          onSelect={props.onAutomations}
        />
        <MenuItem
          icon="extension"
          label={t("roster.plugins")}
          class={props.libraryOpen ? "is-active" : ""}
          data-workspace-item="plugins"
          ariaCurrent={props.libraryOpen ? "page" : undefined}
          onSelect={props.onPlugins}
        />
      </MenuPanel>
    </div>
  );
}
