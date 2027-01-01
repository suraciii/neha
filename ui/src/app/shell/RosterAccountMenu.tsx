import { createEffect, createMemo, createSignal, Loading, Show } from "solid-js";
import type { DeploymentConfig } from "@/shared/api";
import {
  type AppGuide,
  appDownloadStateFrom,
  GetAppsDialog,
  getAppsEntry,
  resolveAppGuide,
} from "@/shared/client-apps";
import { t } from "@/shared/i18n";
import { currentClientEnvironment } from "@/shared/lib/browser";
import Avatar from "@/shared/ui/Avatar";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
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
  // keeps Get the app and Sign out alone.
  consoleLinks?: ConsoleLinks | null;
  // The Deployment this page resolved, which names the installers to offer.
  // Absent or null keeps the menu without the Get the app item.
  deployment?: DeploymentConfig | null;
  onSettings: () => void;
  // A Solo Local desktop that cannot sign out opens Settings → Account
  // directly instead of drawing an empty account menu.
  onOpenAccountSettings?: () => void;
  // Opens Settings on this device's notification settings from the dialog.
  onOpenNotifications?: () => void;
  // Opens Settings on the Connect phone view, where the installed Android app pairs.
  onOpenConnect?: () => void;
  // Opens the desktop shell's Remote Access view for a Local Space on this computer.
  onOpenRemoteAccess?: () => void;
  // When provided by the Roster shell, opening Get the app reuses the single
  // Roster-owned dialog instead of mounting a duplicate dialog instance here.
  onOpenGetApps?: () => void;
  onSignOut: () => void;
  onOpenChange?: (open: boolean) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>();
  // The Get the app dialog the item opens when rendered standalone, resolved
  // from the Deployment's download plan before it is drawn.
  const [appsOpen, setAppsOpen] = createSignal(false);
  const clientEnv = currentClientEnvironment();
  const pageLocation = () => ({
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
    href: window.location.href,
  });
  const appDownloads = createMemo(() => appDownloadStateFrom(props.deployment));
  const appGuide = createMemo<AppGuide | null>(() => {
    const deployment = props.deployment;
    return deployment === null || deployment === undefined
      ? null
      : resolveAppGuide({
          env: clientEnv,
          deployment,
          downloads: appDownloads(),
          location: pageLocation(),
        });
  });
  const appEntry = createMemo(() => {
    const guide = appGuide();
    return guide === null ? null : getAppsEntry(clientEnv, guide);
  });
  // A quick jump leaves the dialog first, so the Settings pane it opens is
  // never stacked under a still-open Get the app modal.
  const jump = (action?: () => void) =>
    action === undefined
      ? undefined
      : () => {
          setAppsOpen(false);
          action();
        };
  const label = () => t("roster.accountFor", { name: props.accountName });
  const directAccount = () => props.soloLocal === true && props.lockedOutIfSignedOut === true;
  const tip = useTooltip({
    content: label,
    anchor: trigger,
    disabled: open,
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

  return (
    <div class="roster__account-wrap">
      <button
        class="roster__account"
        type="button"
        ref={setTrigger}
        aria-haspopup={directAccount() ? undefined : "menu"}
        aria-expanded={directAccount() ? undefined : open() ? "true" : "false"}
        aria-label={label()}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={() => {
          if (directAccount()) {
            if (props.onOpenAccountSettings) props.onOpenAccountSettings();
            else props.onSettings();
            return;
          }
          setOpen(!open());
        }}
      >
        <Avatar name={props.accountName} small />
        <span class="roster__account-name">{props.accountName}</span>
        <Show when={!directAccount()}>
          <Icon name="chevron-up" size="sm" />
        </Show>
      </button>
      <TooltipPopover
        anchor={trigger()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={label()}
        onClose={tip.hide}
      />
      <Show when={!directAccount()}>
        <MenuPanel
          anchor={trigger()}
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
                <Show when={links.billing} keyed>
                  {(url) => <MenuItem icon="chart" label={t("roster.billing")} href={url} />}
                </Show>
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
                  {(url) => (
                    <MenuItem icon="shield" label={t("roster.administration")} href={url} />
                  )}
                </Show>
              </>
            )}
          </Show>
          <Show when={appEntry()}>
            {(entry) => (
              <MenuItem
                icon={entry().icon}
                label={t(entry().label)}
                onSelect={() => {
                  if (props.onOpenGetApps) props.onOpenGetApps();
                  else setAppsOpen(true);
                }}
              />
            )}
          </Show>
          <Show when={!props.lockedOutIfSignedOut}>
            <MenuItem icon="arrow-right" label={t("roster.signOut")} onSelect={props.onSignOut} />
          </Show>
        </MenuPanel>
      </Show>
      <Show when={!props.onOpenGetApps && appsOpen() ? props.deployment : null}>
        {(deployment) => (
          <Loading fallback={null}>
            <GetAppsDialog
              deployment={deployment()}
              downloads={appDownloads()}
              location={pageLocation()}
              env={clientEnv}
              onOpenNotifications={jump(props.onOpenNotifications)}
              onOpenConnect={jump(props.onOpenConnect)}
              onOpenRemoteAccess={jump(props.onOpenRemoteAccess)}
              onClose={() => setAppsOpen(false)}
            />
          </Loading>
        )}
      </Show>
    </div>
  );
}
