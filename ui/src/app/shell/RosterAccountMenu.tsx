import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Avatar from "@/shared/ui/Avatar";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";

export default function RosterAccountMenu(props: {
  accountName: string;
  role: string;
  hasHostedSpace: boolean;
  adminUrl?: string | null;
  onSettings: () => void;
  onSignOut: () => void;
  onOpenChange?: (open: boolean) => void;
}) {
  const [open, setOpen] = createSignal(false);
  let reported = false;
  let trigger: HTMLButtonElement | undefined;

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

  return (
    <div class="roster__account-wrap">
      <button
        class="roster__account"
        type="button"
        ref={trigger}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-label={t("roster.accountFor", { name: props.accountName })}
        title={t("roster.accountFor", { name: props.accountName })}
        onClick={() => setOpen(!open())}
      >
        <Avatar name={props.accountName} small />
        <span class="roster__account-name">{props.accountName}</span>
        <Icon name="chevron-up" size="sm" />
      </button>
      <MenuPanel
        anchor={trigger}
        open={open()}
        label={t("roster.account")}
        onClose={() => setOpen(false)}
        align="start"
        minWidth={212}
        maxWidth={260}
        header={
          <div class="action-menu__head">
            <span class="action-menu__name">{props.accountName}</span>
            <span class="action-menu__role">{props.role}</span>
          </div>
        }
      >
        <MenuItem icon="settings" label={t("roster.settings")} onSelect={props.onSettings} />
        <Show when={!props.hasHostedSpace && props.adminUrl} keyed>
          {(url) => (
            <MenuItem
              icon="shield"
              iconEnd="arrow-up-right"
              label={t("settings.adminConsole")}
              href={url}
              target="_blank"
              rel="noopener noreferrer"
            />
          )}
        </Show>
        <MenuItem icon="arrow-right" label={t("roster.signOut")} onSelect={props.onSignOut} />
      </MenuPanel>
    </div>
  );
}
