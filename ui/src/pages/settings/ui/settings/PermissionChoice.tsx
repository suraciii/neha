import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";

import { t } from "@/shared/i18n";
import { createNarrowViewport } from "@/shared/lib/interaction";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import { MenuPanel, useMenu } from "@/shared/ui/Menu";
import "./PermissionChoice.css";

export interface PermissionChoiceOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export interface PermissionChoiceProps {
  /** Names the setting; also the heading of the phone sheet. */
  label: string;
  value: string;
  options: readonly PermissionChoiceOption[];
  onChange: (value: string) => void;
  /** The whole control is unavailable, such as while its previous write settles. */
  disabled?: boolean;
  /** The field's form name; also the trigger's DOM id suffix. */
  name?: string;
  /** A quiet explanation shown under the options on a phone, never on desktop. */
  note?: string;
  /**
   * Reports the layer opening and closing, so a page can register its one
   * temporary layer with the shell that owns the phone's Back.
   */
  onOpenChange?: (open: boolean) => void;
}

const OPTION = ".permission-choice__option";

// One choice row: its label takes the free space and ellipsizes, so the check
// sits at the surface's trailing edge whether the row is in the desktop menu
// or the phone sheet. MenuItem draws its label as a bare text node beside the
// trailing mark, which cannot shrink; the row is local, its keyboard and close
// come from the shared MenuPanel through `useMenu`.
function ChoiceRow(props: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  ariaDisabled?: boolean;
  onSelect?: () => void;
}) {
  return (
    <button
      type="button"
      class="permission-choice__option"
      role="menuitemradio"
      aria-checked={props.checked ? "true" : "false"}
      aria-disabled={props.ariaDisabled ? "true" : undefined}
      disabled={props.disabled}
      onClick={() => {
        if (props.disabled || props.ariaDisabled) return;
        props.onSelect?.();
      }}
    >
      <span class="permission-choice__option-label">{props.label}</span>
      <Show when={props.checked}>
        <Icon name="check" size="sm" class="permission-choice__check" />
      </Show>
    </button>
  );
}

// A menu row closes the menu before it reports its choice, so the control that
// opened the menu reads the trigger as the opener exactly as a MenuItem does.
function PanelChoiceRow(props: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  ariaDisabled?: boolean;
  onSelect: () => void;
}) {
  const menu = useMenu();
  return (
    <ChoiceRow
      label={props.label}
      checked={props.checked}
      disabled={props.disabled}
      ariaDisabled={props.ariaDisabled}
      onSelect={() => menu.choose(props.onSelect)}
    />
  );
}

// A compact value picker: the current choice beside its setting, opening a
// one-line menu on a wide window and the shared DialogShell sheet on a phone.
// The menu and the sheet both walk choices as radio menu items; the sheet only
// adds the dialog's title and close because a phone has no room for a floating
// menu. Selecting closes first and then reports the new value, so the page's
// optimistic update never stacks a second write behind an open surface.
export default function PermissionChoice(props: PermissionChoiceProps) {
  const narrow = createNarrowViewport();
  const [open, setOpen] = createSignal(false);
  // A pointer-opened surface keeps its programmatic first-item focus quiet:
  // the blue ring belongs to a keyboard walk, not a click. Any key press
  // re-arms it before the ring is drawn.
  const [pointer, setPointer] = createSignal(false);
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>();
  const menuId = createUniqueId();
  const noteId = createUniqueId();
  let list: HTMLDivElement | undefined;

  const selected = createMemo(() => props.options.find((option) => option.value === props.value));
  const chosenLabel = () => selected()?.label ?? props.value;
  const triggerLabel = () =>
    chosenLabel() === "" ? props.label : `${props.label}: ${chosenLabel()}`;
  const blocked = (option: PermissionChoiceOption) => option.disabled === true;

  // One report per layer, never a duplicate true: the shell that counts the
  // phone's subpage steps would otherwise open two Back entries for one menu.
  let reported = false;
  function report(next: boolean): void {
    if (reported === next) return;
    reported = next;
    props.onOpenChange?.(next);
  }

  function show(): void {
    if (props.disabled) return;
    setOpen(true);
    report(true);
  }

  function close(): void {
    if (!open()) return;
    setPointer(false);
    setOpen(false);
    report(false);
  }

  function toggle(): void {
    if (open()) close();
    else show();
  }

  function choose(value: string): void {
    if (props.disabled) return;
    const option = props.options.find((known) => known.value === value);
    if (option === undefined || blocked(option)) return;
    // Choosing the value already set still closes the surface, but reports no
    // change: the controlled caller owns what is saved.
    const changed = option.value !== props.value;
    close();
    if (changed) props.onChange(option.value);
  }

  // Every enabled row in the phone sheet, in reading order. The menu panel
  // already owns this walk; the sheet borrows the same one because DialogShell
  // owns only the modal, not a list's roving focus.
  function enabledOptions(): HTMLButtonElement[] {
    return Array.from(
      list?.querySelectorAll<HTMLButtonElement>(
        `${OPTION}:not(:disabled):not([aria-disabled="true"])`,
      ) ?? [],
    );
  }

  function initialOption(): HTMLButtonElement | undefined {
    const options = enabledOptions();
    return options.find((option) => option.getAttribute("aria-checked") === "true") ?? options[0];
  }

  function onListKeyDown(event: KeyboardEvent): void {
    if (
      event.key !== "ArrowDown" &&
      event.key !== "ArrowUp" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }
    const options = enabledOptions();
    if (options.length === 0) return;
    const at = options.indexOf(document.activeElement as HTMLButtonElement);
    let next = 0;
    if (event.key === "ArrowDown") next = at < 0 ? 0 : (at + 1) % options.length;
    else if (event.key === "ArrowUp") {
      next = at < 0 ? options.length - 1 : (at - 1 + options.length) % options.length;
    } else if (event.key === "End") next = options.length - 1;
    event.preventDefault();
    options[next]?.focus();
  }

  // A breakpoint change swaps the desktop menu for the phone sheet. Close
  // first, so the keyboard never stays on a surface that just left the tree.
  createEffect(
    () => narrow(),
    (isNarrow, before) => {
      if (before === undefined || isNarrow === before) return;
      close();
    },
  );

  // The menu panel owns its own keyboard; this listener tracks only which
  // input opened the surface, so a mouse press does not paint the keyboard
  // ring on the item the panel focuses for us.
  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      const onKey = (event: KeyboardEvent) => {
        if (event.metaKey || event.ctrlKey || event.altKey) return;
        setPointer(false);
      };
      window.addEventListener("keydown", onKey, true);
      return () => window.removeEventListener("keydown", onKey, true);
    },
  );

  onCleanup(() => {
    if (!reported) return;
    reported = false;
    // The page is leaving the tree; the shell still has to hear that its one
    // temporary layer is gone. The report waits for a free turn because a
    // cleanup may not write reactive state in its owner's disposal.
    queueMicrotask(() => props.onOpenChange?.(false));
  });

  return (
    <div class="permission-choice">
      <Show when={props.name}>
        {(name) => <input type="hidden" name={name()} value={props.value} />}
      </Show>
      <button
        ref={setTrigger}
        id={props.name === undefined ? undefined : `permission-choice-${props.name}`}
        class="input input--sm permission-choice__trigger"
        type="button"
        disabled={props.disabled}
        aria-label={triggerLabel()}
        aria-haspopup={narrow() ? "dialog" : "menu"}
        aria-expanded={open() ? "true" : "false"}
        aria-controls={open() ? menuId : undefined}
        onPointerDown={() => setPointer(true)}
        onKeyDown={() => setPointer(false)}
        onClick={toggle}
      >
        <span class="permission-choice__value">{chosenLabel()}</span>
        <Icon name="chevron-down" size="sm" class="permission-choice__caret" />
      </button>

      <Show
        when={narrow()}
        fallback={
          <MenuPanel
            anchor={trigger()}
            open={open()}
            label={props.label}
            onClose={close}
            align="end"
            minWidth={200}
            maxWidth={200}
            class={`permission-choice__menu${pointer() ? " permission-choice__menu--pointer" : ""}`}
            panelRef={(element) => {
              element.id = menuId;
            }}
          >
            <For each={props.options}>
              {(option) => {
                const checked = () => option.value === props.value;
                return (
                  <PanelChoiceRow
                    label={option.label}
                    checked={checked()}
                    disabled={option.disabled}
                    ariaDisabled={props.disabled}
                    onSelect={() => choose(option.value)}
                  />
                );
              }}
            </For>
          </MenuPanel>
        }
      >
        <Show when={open()}>
          <DialogShell
            title={props.label}
            closeLabel={t("common.close")}
            size="sm"
            class="permission-choice__sheet"
            busy={props.disabled}
            panelRef={(element) => {
              element.id = menuId;
            }}
            describedBy={props.note === undefined ? undefined : noteId}
            initialFocus={initialOption}
            restoreFocus={() => trigger()}
            onClose={close}
          >
            <div
              ref={(element) => {
                list = element;
              }}
              class="permission-choice__list"
              data-pointer={pointer() ? "true" : undefined}
              role="menu"
              tabindex={-1}
              aria-label={props.label}
              onKeyDown={onListKeyDown}
            >
              <For each={props.options}>
                {(option) => {
                  const checked = () => option.value === props.value;
                  return (
                    <ChoiceRow
                      label={option.label}
                      checked={checked()}
                      disabled={option.disabled}
                      ariaDisabled={props.disabled}
                      onSelect={() => choose(option.value)}
                    />
                  );
                }}
              </For>
            </div>
            <Show when={props.note}>
              {(note) => (
                <p class="permission-choice__note" id={noteId}>
                  {note()}
                </p>
              )}
            </Show>
          </DialogShell>
        </Show>
      </Show>
    </div>
  );
}
