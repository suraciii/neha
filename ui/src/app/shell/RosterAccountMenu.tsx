import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Avatar from "@/shared/ui/Avatar";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import type { ConsoleLinks } from "./consoleLinks";

export default function RosterAccountMenu(props: {
  accountName: string;
  role: string;
  // A one-person Local Space has no role distinction to name beside the User.
  soloLocal?: boolean;
  // Signing out this client while it has no password or passkey would leave
  // the Desktop app with no way to sign back in, so the item is withheld.
  lockedOutIfSignedOut?: boolean;
  // The Console pages this Hosted Space links to; null on a Local Space, which
  // keeps Settings and Sign out alone.
  consoleLinks?: ConsoleLinks | null;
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
            <Show when={!props.soloLocal}>
              <span class="action-menu__role">{props.role}</span>
            </Show>
          </div>
        }
      >
        <Show when={props.consoleLinks} keyed>
          {(links) => (
            <>
              <MenuItem icon="shield" label={t("roster.accountSecurity")} href={links.account} />
              <MenuItem icon="repeat" label={t("roster.yourSpaces")} href={links.spaces} />
              <Show when={links.invitations} keyed>
                {(url) => (
                  <MenuItem
                    icon="inbox"
                    label={t("roster.invitations")}
                    ariaLabel={
                      (props.consoleLinks?.invitationsPending ?? 0) > 0
                        ? t("console.invitations.pending.aria", {
                            count: props.consoleLinks?.invitationsPending ?? 0,
                          })
                        : undefined
                    }
                    count={props.consoleLinks?.invitationsPending ?? 0}
                    href={url}
                  />
                )}
              </Show>
              <Show when={links.admin} keyed>
                {(url) => <MenuItem icon="shield" label={t("roster.administration")} href={url} />}
              </Show>
            </>
          )}
        </Show>
        <MenuItem
          icon="gear"
          label={t(props.consoleLinks ? "spaces.hosted.settings" : "roster.settings")}
          onSelect={props.onSettings}
        />
        <Show when={!props.lockedOutIfSignedOut}>
          <MenuItem icon="arrow-right" label={t("roster.signOut")} onSelect={props.onSignOut} />
        </Show>
      </MenuPanel>
    </div>
  );
}
