import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

import { dataAttrs } from "@/shared/lib/interaction";
import Icon, { type IconName } from "@/shared/ui/Icon";
import "@/shared/ui/Switch/Switch.css";
import { useMenu } from "./MenuPanel";

export interface MenuItemProps {
  label: string;
  /** A quiet second line under the label, such as why an item is unavailable. */
  hint?: string;
  ariaLabel?: string;
  /** The item names the page or view on screen, as a navigation link does. */
  ariaCurrent?: "page";
  /** The keyboard shortcut a reader can press instead, as the platform spells it. */
  ariaKeyshortcuts?: string;
  /** Whether an inline disclosure owned by this menu item is expanded. */
  ariaExpanded?: boolean;
  /** An action that opens another surface (a dialog or a submenu page). */
  ariaHasPopup?: "dialog" | "menu";
  /** Keep the menu open while choosing, for an inline switch or a submenu page. */
  submenu?: boolean;
  /** Keep the menu open for an in-panel page change that is not a submenu. */
  keepOpen?: boolean;
  /** Optional leading element (such as an avatar) in place of `icon`. */
  start?: JSX.Element;
  icon?: IconName;
  /** A trailing mark, such as the one an external link carries. */
  iconEnd?: IconName;
  /** Marks a single-choice menu option and carries the current choice. */
  checked?: boolean;
  /** An instant on/off menu switch; `checked` carries the state it draws. A
   * switch stays in the open menu so its state can change in place. */
  toggle?: boolean;
  /** A trailing count, such as the invitations waiting for the Account. */
  count?: number;
  danger?: boolean;
  disabled?: boolean;
  /** Unavailable while a request settles, without losing the keyboard: the
   * item stays focusable and refuses its choice instead of turning a native
   * disabled button (which would drop focus to the document body). */
  ariaDisabled?: boolean;
  class?: string;
  href?: string;
  target?: string;
  rel?: string;
  onSelect?: () => void;
  [key: `data-${string}`]: string | boolean | undefined;
}

function MenuItemContent(props: MenuItemProps) {
  return (
    <>
      {props.start ?? (props.icon ? <Icon name={props.icon} size="sm" /> : null)}
      {props.hint ? (
        <span class="action-menu__text">
          <span class="action-menu__label">{props.label}</span>
          <span class="action-menu__hint">{props.hint}</span>
        </span>
      ) : (
        props.label
      )}
      {props.count !== undefined && props.count > 0 ? (
        <span class="action-menu__count" aria-hidden="true">
          {props.count}
        </span>
      ) : null}
      {props.iconEnd ? <Icon name={props.iconEnd} size="sm" /> : null}
      {props.toggle ? (
        <span
          class="switch__track action-menu__switch"
          data-state={props.checked ? "on" : "off"}
          aria-hidden="true"
        >
          <span class="switch__thumb" />
        </span>
      ) : null}
    </>
  );
}

// One row of a menu: a button or a link in the shared menu grammar. The row
// closes the menu before it acts, so a control the action opens reads the
// trigger as its opener.
export default function MenuItem(props: MenuItemProps) {
  const menu = useMenu();
  const className = () =>
    ["action-menu__item", props.danger ? "action-menu__item--danger" : "", props.class ?? ""]
      .filter(Boolean)
      .join(" ");
  const role = () =>
    props.toggle ? "menuitemcheckbox" : props.checked === undefined ? "menuitem" : "menuitemradio";
  const ariaChecked = () =>
    props.toggle || props.checked !== undefined ? (props.checked ? "true" : "false") : undefined;
  const ariaExpanded = () =>
    props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false";
  const ariaHasPopup = () => props.ariaHasPopup ?? (props.submenu ? "menu" : undefined);

  return (
    <Show
      when={props.href !== undefined}
      fallback={
        <>
          {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: menuitemradio and menuitemcheckbox carry aria-checked; a plain menuitem does not. */}
          <button
            {...dataAttrs(props)}
            class={className()}
            type="button"
            role={role()}
            aria-checked={ariaChecked()}
            aria-label={props.ariaLabel}
            aria-current={props.ariaCurrent}
            aria-expanded={ariaExpanded()}
            aria-haspopup={ariaHasPopup()}
            aria-keyshortcuts={props.ariaKeyshortcuts}
            aria-disabled={props.ariaDisabled ? "true" : undefined}
            disabled={props.disabled}
            onClick={() => {
              if (props.disabled || props.ariaDisabled) return;
              if (props.toggle || props.submenu || props.keepOpen) {
                props.onSelect?.();
                return;
              }
              menu.choose(() => props.onSelect?.());
            }}
          >
            <MenuItemContent
              start={props.start}
              label={props.label}
              hint={props.hint}
              icon={props.icon}
              count={props.count}
              iconEnd={props.iconEnd}
              toggle={props.toggle}
              checked={props.checked}
            />
          </button>
        </>
      }
    >
      {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: menuitemradio and menuitemcheckbox carry aria-checked; a plain menuitem does not. */}
      <a
        {...dataAttrs(props)}
        class={className()}
        role={role()}
        aria-checked={ariaChecked()}
        href={props.href}
        target={props.target}
        rel={props.rel}
        aria-label={props.ariaLabel}
        aria-current={props.ariaCurrent}
        aria-haspopup={ariaHasPopup()}
        aria-keyshortcuts={props.ariaKeyshortcuts}
        aria-disabled={props.disabled || props.ariaDisabled ? "true" : undefined}
        onClick={(event) => {
          if (props.disabled || props.ariaDisabled) {
            event.preventDefault();
            return;
          }
          menu.choose(() => props.onSelect?.());
        }}
      >
        <MenuItemContent
          start={props.start}
          label={props.label}
          hint={props.hint}
          icon={props.icon}
          count={props.count}
          iconEnd={props.iconEnd}
          toggle={props.toggle}
          checked={props.checked}
        />
      </a>
    </Show>
  );
}
