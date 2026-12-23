import { createEffect, createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";

export default function RosterNewMenu(props: {
  canCreateBot: boolean;
  // Whether the workspace's Models have been read. Until they are, the menu
  // hides New Bot instead of guessing why it cannot be created.
  modelsLoaded?: boolean;
  // Why a loaded workspace cannot create a Bot yet; shown on the disabled item.
  createBotBlockedReason?: string;
  onCreateGroup?: () => void;
  onCreateBoard?: () => void;
  naming: boolean;
  onNewBot: () => void;
  onTrigger?: (button: HTMLButtonElement) => void;
  onOpenChange?: (open: boolean) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>();
  const showsBotItem = () => props.canCreateBot || props.modelsLoaded === true;
  const hasActions = () => showsBotItem();
  const tip = useTooltip({
    content: () => t("roster.new"),
    anchor: trigger,
    disabled: () => open() || !hasActions() || props.naming,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  createEffect(
    () => ({ open: open(), onOpenChange: props.onOpenChange }),
    ({ open: shown, onOpenChange }) => {
      if (!shown || !onOpenChange) return;
      onOpenChange(true);
      return () => onOpenChange(false);
    },
  );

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

  return (
    <Show when={hasActions() && !props.naming}>
      <div class="roster__new-wrap">
        <button
          class="roster__new"
          type="button"
          ref={(element) => {
            setTrigger(element);
            props.onTrigger?.(element);
          }}
          aria-haspopup="menu"
          aria-expanded={open() ? "true" : "false"}
          aria-label={t("roster.new")}
          onMouseEnter={tip.onMouseEnter}
          onMouseLeave={tip.onMouseLeave}
          onPointerDown={tip.onPointerDown}
          onFocus={tip.onFocusIn}
          onBlur={tip.onFocusOut}
          onClick={() => setOpen(!open())}
        >
          <Icon name="plus" />
        </button>
        <TooltipPopover
          anchor={trigger()}
          open={tip.open()}
          tooltipId={tip.tooltipId}
          content={t("roster.new")}
          onClose={tip.hide}
        />
        <MenuPanel
          anchor={trigger()}
          open={open()}
          label={t("roster.new")}
          onClose={() => setOpen(false)}
          align="end"
          minWidth={184}
          maxWidth={264}
        >
          <Show when={showsBotItem()}>
            <MenuItem
              icon="plus"
              label={t("bots.new")}
              ariaKeyshortcuts={props.canCreateBot ? "Meta+Alt+N Control+Alt+N" : undefined}
              ariaDisabled={!props.canCreateBot}
              hint={props.canCreateBot ? undefined : props.createBotBlockedReason}
              onSelect={props.canCreateBot ? props.onNewBot : undefined}
            />
            <Show when={props.onCreateGroup}>
              {(action) => (
                <MenuItem
                  icon="users"
                  label={t("group.new")}
                  ariaDisabled={!props.canCreateBot}
                  hint={
                    props.canCreateBot ? t("roster.new.groupHint") : props.createBotBlockedReason
                  }
                  onSelect={props.canCreateBot ? action() : undefined}
                />
              )}
            </Show>
            <Show when={props.onCreateBoard}>
              {(action) => (
                <MenuItem
                  icon="columns"
                  label={t("boards.new")}
                  ariaDisabled={!props.canCreateBot}
                  hint={
                    props.canCreateBot ? t("roster.new.boardHint") : props.createBotBlockedReason
                  }
                  onSelect={props.canCreateBot ? action() : undefined}
                />
              )}
            </Show>
          </Show>
        </MenuPanel>
      </div>
    </Show>
  );
}
