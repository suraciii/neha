import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import { onMenuKeydown } from "./rosterMenu";

export default function RosterNewMenu(props: {
  canCreateBot: boolean;
  onCreateGroup?: () => void;
  onCreateBoard?: () => void;
  naming: boolean;
  onNewBot: () => void;
  onTrigger?: (button: HTMLButtonElement) => void;
  onOpenChange?: (open: boolean) => void;
}) {
  const [open, setOpen] = createSignal(false);
  let reported = false;
  let trigger: HTMLButtonElement | undefined;
  let menu: HTMLDivElement | undefined;
  const hasActions = () =>
    (props.canCreateBot ? 1 : 0) + (props.onCreateGroup ? 1 : 0) + (props.onCreateBoard ? 1 : 0) >
    0;

  createEffect(
    () => open(),
    (shown) => {
      if (shown !== reported) {
        reported = shown;
        props.onOpenChange?.(shown);
      }
      if (!shown) return;
      queueMicrotask(() => menu?.querySelector<HTMLElement>('[role="menuitem"]')?.focus());
    },
  );
  onCleanup(() => {
    if (reported) props.onOpenChange?.(false);
  });

  // The New action row can disappear while its menu is open: the form starts
  // naming, or the available actions change. The trigger unmounts with the
  // wrapper, so close the menu and report it instead of leaving the roster's
  // resident-menu count raised.
  createEffect(
    () => hasActions() && !props.naming,
    (visible) => {
      if (!visible) setOpen(false);
    },
  );

  function close() {
    setOpen(false);
    trigger?.focus();
  }

  function choose(action: () => void) {
    setOpen(false);
    action();
  }

  return (
    <Show when={hasActions() && !props.naming}>
      <div class="roster__new-wrap">
        <button
          class="roster__new"
          type="button"
          ref={(element) => {
            trigger = element;
            props.onTrigger?.(element);
          }}
          aria-haspopup="menu"
          aria-expanded={open() ? "true" : "false"}
          aria-label={t("roster.new")}
          title={t("roster.new")}
          onClick={() => setOpen(!open())}
        >
          <Icon name="plus" />
        </button>
        <Popover
          anchor={trigger}
          open={open()}
          onClose={(reason) => (reason === "escape" ? close() : setOpen(false))}
          align="end"
          minWidth={184}
          maxWidth={240}
          role="menu"
          label={t("roster.new")}
          class="action-menu"
          panelRef={(element) => {
            menu = element;
          }}
          onKeyDown={onMenuKeydown}
          onFocusOut={(event) => {
            const next = event.relatedTarget;
            if (!(next instanceof Node)) return;
            if (!event.currentTarget.contains(next) && !trigger?.contains(next)) {
              setOpen(false);
            }
          }}
        >
          <Show when={props.canCreateBot}>
            <button
              class="action-menu__item"
              type="button"
              role="menuitem"
              aria-keyshortcuts="Meta+Alt+N Control+Alt+N"
              onClick={() => choose(props.onNewBot)}
            >
              <Icon name="plus" size="sm" />
              {t("bots.new")}
            </button>
          </Show>
          <Show when={props.onCreateGroup}>
            {(action) => (
              <button
                class="action-menu__item"
                type="button"
                role="menuitem"
                onClick={() => choose(action())}
              >
                <Icon name="users" size="sm" />
                {t("group.new")}
              </button>
            )}
          </Show>
          <Show when={props.onCreateBoard}>
            {(action) => (
              <button
                class="action-menu__item"
                type="button"
                role="menuitem"
                onClick={() => choose(action())}
              >
                <Icon name="columns" size="sm" />
                {t("boards.new")}
              </button>
            )}
          </Show>
        </Popover>
      </div>
    </Show>
  );
}
