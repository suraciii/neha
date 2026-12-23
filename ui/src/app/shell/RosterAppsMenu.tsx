import { createEffect, createSignal } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";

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
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>();
  const workspaceOpen = () =>
    props.libraryOpen || props.boardsOpen || props.allTasksOpen || props.automationsOpen;
  const tip = useTooltip({
    content: () => t("roster.workspaceNav"),
    anchor: trigger,
    disabled: () => open(),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  // The roster counts its resident menus, so an open one is reported as it
  // changes and cleared when the row goes away.
  createEffect(
    () => ({ open: open(), onOpenChange: props.onOpenChange }),
    ({ open: shown, onOpenChange }) => {
      if (!shown || !onOpenChange) return;
      onOpenChange(true);
      return () => onOpenChange(false);
    },
  );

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
          trigger()?.focus({ preventScroll: true });
        }
      });
    },
  );

  return (
    <div class="roster__apps-wrap">
      <button
        class={`roster__apps${workspaceOpen() ? " is-active" : ""}`}
        type="button"
        ref={setTrigger}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-current={workspaceOpen() ? "page" : undefined}
        aria-label={t("roster.workspaceNav")}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={() => setOpen(!open())}
      >
        <Icon name="layers" class="roster__apps-mark" />
        <span class="roster__apps-label" aria-hidden="true">
          {t("roster.workspace")}
        </span>
      </button>
      <TooltipPopover
        anchor={trigger()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={t("roster.workspaceNav")}
        onClose={tip.hide}
      />
      <MenuPanel
        anchor={trigger()}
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
