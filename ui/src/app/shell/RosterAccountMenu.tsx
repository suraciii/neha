import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Avatar from "@/shared/ui/Avatar";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import { onMenuKeydown } from "./rosterMenu";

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
  let menu: HTMLDivElement | undefined;

  createEffect(
    () => open(),
    (shown) => {
      if (shown !== reported) {
        reported = shown;
        props.onOpenChange?.(shown);
      }
      if (shown)
        queueMicrotask(() => menu?.querySelector<HTMLElement>('[role="menuitem"]')?.focus());
    },
  );
  onCleanup(() => {
    if (reported) props.onOpenChange?.(false);
  });

  function close() {
    setOpen(false);
    trigger?.focus();
  }

  function choose(action: () => void) {
    setOpen(false);
    action();
  }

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
      <Popover
        anchor={trigger}
        open={open()}
        onClose={(reason) => (reason === "escape" ? close() : setOpen(false))}
        align="start"
        minWidth={212}
        maxWidth={260}
        role="menu"
        label={t("roster.account")}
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
        <div class="action-menu__head">
          <span class="action-menu__name">{props.accountName}</span>
          <span class="action-menu__role">{props.role}</span>
        </div>
        <button
          class="action-menu__item"
          type="button"
          role="menuitem"
          onClick={() => choose(props.onSettings)}
        >
          <Icon name="settings" size="sm" />
          {t("roster.settings")}
        </button>
        <Show when={!props.hasHostedSpace && props.adminUrl}>
          {(url) => (
            <a
              class="action-menu__item"
              role="menuitem"
              href={url()}
              target="_blank"
              rel="noopener noreferrer"
              onClick={() => setOpen(false)}
            >
              <Icon name="shield" size="sm" />
              {t("settings.adminConsole")}
              <Icon name="arrow-up-right" size="sm" />
            </a>
          )}
        </Show>
        <button
          class="action-menu__item"
          type="button"
          role="menuitem"
          onClick={() => choose(props.onSignOut)}
        >
          <Icon name="arrow-right" size="sm" />
          {t("roster.signOut")}
        </button>
      </Popover>
    </div>
  );
}
