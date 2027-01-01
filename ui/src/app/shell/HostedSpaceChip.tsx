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
import { openShortcutLayer } from "@/shared/lib/interaction";
import { browserLocation } from "@/shared/lib/navigation";
import Button from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./HostedSpaceChip.css";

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
}

export default function HostedSpaceChip(props: HostedSpaceChipProps) {
  const [open, setOpen] = createSignal(false);
  const [joining, setJoining] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  let menuPanel: HTMLDivElement | undefined;
  const [chip, setChip] = createSignal<HTMLButtonElement>();
  let field: HTMLInputElement | undefined;

  // The directory's name, or the host until its answer lands. The host is the
  // one fact this origin always knows.
  const name = () => props.name ?? browserLocation.hostname();
  const tip = useTooltip({
    content: name,
    anchor: chip,
    disabled: open,
    describe: () => false,
    keyboardFocusOnly: true,
  });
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
    queueMicrotask(() => menuPanel?.querySelector<HTMLElement>("[data-spacejoin-toggle]")?.focus());
  }

  // While the inline invitation field is open, Escape leaves it first and keeps
  // the menu open underneath; a second Escape hits MenuPanel's own layer.
  createTrackedEffect(() => {
    if (!open() || !joining()) return;
    return openShortcutLayer({
      id: "space-join",
      close: closeJoin,
    });
  });

  function closeMenu() {
    setOpen(false);
    setJoining(false);
    setError(null);
  }

  // The menu is anchored to the chip, so a scroll elsewhere or a history step
  // must not leave it floating over another view. Scrolling the menu's own
  // list keeps it open.
  createEffect(
    () => open(),
    (shown) => {
      if (!shown) return;
      const onScroll = (event: Event) => {
        const target = event.target;
        if (target instanceof Node && menuPanel?.contains(target)) return;
        closeMenu();
      };
      const onRoute = () => closeMenu();
      window.addEventListener("scroll", onScroll, { capture: true, passive: true });
      window.addEventListener("popstate", onRoute);
      window.addEventListener("hashchange", onRoute);
      return () => {
        window.removeEventListener("scroll", onScroll, { capture: true });
        window.removeEventListener("popstate", onRoute);
        window.removeEventListener("hashchange", onRoute);
      };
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
    closeMenu();
    browserLocation.assign(link.url);
  }

  return (
    <div class="spacechip-wrap">
      <button
        class="spacechip"
        type="button"
        ref={setChip}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-label={t("spaces.chip.hostedAria", { label: name() })}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={openMenu}
      >
        <span class="spacemark spacemark--current" aria-hidden="true">
          {spaceInitial(name())}
        </span>
        <span class="spacechip__label">{name()}</span>
        <Icon name="chevron-down" size="sm" class="spacechip__caret" />
      </button>
      <TooltipPopover
        anchor={chip()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={name()}
        onClose={tip.hide}
      />
      <MenuPanel
        anchor={chip()}
        open={open()}
        onClose={(reason) => {
          if (reason === "select") return;
          closeMenu();
        }}
        retainFocusOnSelect
        minWidth={240}
        maxWidth={288}
        label={t("spaces.hosted.menu")}
        class="spacechip__menu"
        panelRef={(element) => {
          menuPanel = element;
        }}
        header={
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
        }
      >
        <MenuItem
          icon="repeat"
          label={t("spaces.hosted.yourSpaces")}
          href={props.yourSpacesUrl}
          onSelect={closeMenu}
        />
        <MenuItem
          icon="plus"
          label={t("spaces.hosted.join")}
          ariaExpanded={joining()}
          data-spacejoin-toggle=""
          onSelect={startJoin}
        />
        <Show when={joining()}>
          <form
            class="spacejoin"
            onSubmit={submitJoin}
            onKeyDown={(event) => {
              if (event.key !== "Escape") event.stopPropagation();
            }}
          >
            <Input
              class="spacejoin__input"
              type="text"
              inputmode="url"
              autocomplete="off"
              spellcheck={false}
              ref={(element) => {
                field = element;
              }}
              ariaLabel={t("spaces.join.placeholder")}
              ariaInvalid={error() !== null}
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
              <Button onClick={closeJoin}>{t("common.cancel")}</Button>
              <Button variant="primary" type="submit">
                {t("spaces.join.action")}
              </Button>
            </div>
          </form>
        </Show>
        <MenuItem
          icon="gear"
          label={t("spaces.hosted.settings")}
          onSelect={() => {
            closeMenu();
            chip()?.focus();
            props.onSettings();
          }}
        />
      </MenuPanel>
    </div>
  );
}
