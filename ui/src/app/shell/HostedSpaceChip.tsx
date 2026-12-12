// The Hosted Space chip: the Space on screen and the way to its deployment.
//
// A browser, an installed window, and the Android WebView reach one Hosted
// Space origin and never read the deployment's Space list. The chip therefore
// names this Space alone and sends the reader to Your Spaces for the rest. It
// also takes an invitation link for a second Space, checked against the
// deployment root before the browser leaves this origin.
import { createEffect, createSignal, createTrackedEffect, Show } from "solid-js";
import { spaceInitial } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { readInvitationLink } from "@/shared/lib/domain";
import { browserLocation } from "@/shared/lib/navigation";
import { openShortcutLayer, type ShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";

export interface HostedSpaceChipProps {
  // The name the deployment directory gives the Space, or null until the read
  // answers and when it failed.
  name: string | null;
  // The deployment root this Space belongs to.
  yourSpacesUrl: string;
  // The signed-in User's role, in their words.
  role: string;
  // Opens this Space's Settings on its Space group.
  onSettings: () => void;
  // Admin Console URL for Deployment Operators (absent for non-Operators).
  adminUrl?: string | null;
}

export default function HostedSpaceChip(props: HostedSpaceChipProps) {
  const [open, setOpen] = createSignal(false);
  const [joining, setJoining] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  let menuPanel: HTMLDivElement | undefined;
  let chip: HTMLButtonElement | undefined;
  let joinButton: HTMLButtonElement | undefined;
  let field: HTMLInputElement | undefined;

  // The directory's name, or the host until its answer lands. The host is the
  // one fact this origin always knows.
  const name = () => props.name ?? browserLocation.hostname();
  // The address line keeps the port a development deployment uses; production
  // serves each Space on its own hostname, where the two are equal.
  const host = () => browserLocation.host();
  // The deployment the invitation must belong to, in the reader's words.
  const domain = () => {
    try {
      return new URL(props.yourSpacesUrl).host;
    } catch {
      return host();
    }
  };

  function openMenu() {
    setOpen(!open());
  }

  function closeJoin() {
    setJoining(false);
    setError(null);
    queueMicrotask(() => joinButton?.focus());
  }

  // The menu is one keyboard layer: Escape leaves its inline invitation field
  // first, then closes the menu and gives the chip its focus back.
  createTrackedEffect(() => {
    if (!open()) return;
    let remove = () => {};
    const layer = (): ShortcutLayer => ({
      id: "space-menu",
      close: () => {
        if (joining()) {
          closeJoin();
          remove = openShortcutLayer(layer());
          return;
        }
        setOpen(false);
        queueMicrotask(() => chip?.focus());
      },
    });
    remove = openShortcutLayer(layer());
    return () => remove();
  });

  function closeMenu() {
    setOpen(false);
    setJoining(false);
    setError(null);
  }

  // The menu takes the keyboard when it opens, on its first action.
  createEffect(
    () => open(),
    (shown) => {
      if (!shown) return;
      queueMicrotask(() => menuPanel?.querySelector<HTMLElement>('[role="menuitem"]')?.focus());
    },
  );

  // The invitation field takes the keyboard when the inline form folds out.
  createEffect(
    () => joining(),
    (shown) => {
      if (shown) queueMicrotask(() => field?.focus());
    },
  );

  function startJoin() {
    setError(null);
    setDraft("");
    setJoining(true);
  }

  // A refused link stays in the field with what the reader can do about it;
  // an accepted one is the invitation page on the deployment root.
  function submitJoin(event: SubmitEvent) {
    event.preventDefault();
    const link = readInvitationLink(draft(), props.yourSpacesUrl);
    if (link === null) {
      setError(t("spaces.join.error", { domain: domain() }));
      queueMicrotask(() => field?.focus());
      return;
    }
    setError(null);
    setOpen(false);
    browserLocation.assign(link.url);
  }

  // Arrow keys move between the menu's actions, never out of its text field.
  function onMenuKeydown(event: KeyboardEvent) {
    const target = event.target;
    if (target instanceof HTMLElement && target.closest("input") !== null) return;
    const items = [
      ...(event.currentTarget as HTMLElement).querySelectorAll<HTMLElement>(
        '[role="menuitem"]:not([disabled])',
      ),
    ];
    if (items.length === 0) return;
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const next =
        event.key === "ArrowDown"
          ? (at + 1) % items.length
          : (at - 1 + items.length) % items.length;
      items[next]?.focus();
    } else if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      items[event.key === "Home" ? 0 : items.length - 1]?.focus();
    }
  }

  return (
    <div class="spacechip-wrap">
      <button
        class="spacechip"
        type="button"
        ref={chip}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-label={t("spaces.chip.hostedAria", { label: name() })}
        title={name()}
        onClick={openMenu}
      >
        <span class="spacemark spacemark--current" aria-hidden="true">
          {spaceInitial(name())}
        </span>
        <span class="spacechip__label">{name()}</span>
        <Icon name="chevron-down" size="sm" class="spacechip__caret" />
      </button>
      <Popover
        anchor={chip}
        open={open()}
        onClose={closeMenu}
        escapeLayer={false}
        minWidth={240}
        maxWidth={288}
        role="menu"
        label={t("spaces.hosted.menu")}
        class="action-menu spacechip__menu"
        panelRef={(element) => {
          menuPanel = element;
        }}
        onKeyDown={onMenuKeydown}
        onFocusOut={(event) => {
          const next = event.relatedTarget;
          if (!(next instanceof Node)) return;
          if (menuPanel?.contains(next) || chip?.contains(next)) return;
          closeMenu();
        }}
      >
        <div class="action-menu__head spacechip__head">
          <span class="spacechip__heading">
            <span class="spacemark spacemark--current" aria-hidden="true">
              {spaceInitial(name())}
            </span>
            <span class="action-menu__name spacechip__name">{name()}</span>
          </span>
          <span class="action-menu__role">
            {t("spaces.hosted.subtitle", { host: host(), role: props.role })}
          </span>
        </div>
        <a
          class="action-menu__item"
          role="menuitem"
          href={props.yourSpacesUrl}
          onClick={() => setOpen(false)}
        >
          <Icon name="repeat" size="sm" />
          {t("spaces.hosted.yourSpaces")}
        </a>
        <button
          class="action-menu__item"
          type="button"
          role="menuitem"
          ref={joinButton}
          aria-expanded={joining() ? "true" : "false"}
          onClick={startJoin}
        >
          <Icon name="plus" size="sm" />
          {t("spaces.hosted.join")}
        </button>
        <Show when={joining()}>
          <form class="spacejoin" onSubmit={submitJoin}>
            <input
              class="input spacejoin__input"
              type="text"
              inputmode="url"
              autocomplete="off"
              spellcheck={false}
              ref={field}
              aria-label={t("spaces.join.placeholder")}
              aria-invalid={error() === null ? undefined : "true"}
              placeholder={t("spaces.join.placeholder")}
              value={draft()}
              onInput={(event) => {
                setDraft(event.currentTarget.value);
                setError(null);
              }}
            />
            <Show when={error()}>
              <p class="spacejoin__error" role="alert">
                {error()}
              </p>
            </Show>
            <div class="spacejoin__actions">
              <button class="btn btn--quiet" type="button" onClick={closeJoin}>
                {t("common.cancel")}
              </button>
              <button class="btn btn--primary" type="submit">
                {t("spaces.join.action")}
              </button>
            </div>
          </form>
        </Show>
        <button
          class="action-menu__item"
          type="button"
          role="menuitem"
          onClick={() => {
            setOpen(false);
            props.onSettings();
          }}
        >
          <Icon name="settings" size="sm" />
          {t("spaces.hosted.settings")}
        </button>
        <Show when={props.adminUrl}>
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
      </Popover>
    </div>
  );
}
