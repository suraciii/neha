import { For, onCleanup, onSettled } from "solid-js";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import { type VaultFillField, vaultFillFields } from "@/shared/lib/vault";

// The blind fill picker for a controlled screen: the reader's saved login
// entries, named by their label, each offering the single-line fields the
// Space can inject. A saved secret never reaches this client: picking a field
// sends only the entry's name and the field's key to the Space.
//
// The picker is a lightweight overlay anchored above the screen's footer. It
// holds focus while open, closes on Escape or a press outside, and leaves the
// typing focus to the panel that owns it.
export default function ScreenVaultPicker(props: {
  entries: readonly VaultEntry[];
  // Fills the chosen field on the parent's screen.
  onPick: (entry: VaultEntry, field: VaultFillField) => void;
  // The reader dismissed the picker without choosing.
  onClose: () => void;
  // A press on a control that toggles the picker belongs to that control's
  // own click handler, so one press closes the picker instead of reopening it.
  isTrigger?: (target: Element) => boolean;
}) {
  let panel: HTMLDivElement | undefined;
  // A click that completes the press which dismissed the picker is swallowed
  // once; the listener is removed when it fires, times out, or the picker
  // unmounts.
  let swallowClick: ((event: Event) => void) | null = null;
  let swallowTimer: ReturnType<typeof setTimeout> | null = null;

  const buttons = () => [...(panel?.querySelectorAll<HTMLButtonElement>("button") ?? [])];

  function stopSwallow() {
    if (swallowClick !== null) {
      window.removeEventListener("click", swallowClick, true);
      swallowClick = null;
    }
    if (swallowTimer !== null) {
      clearTimeout(swallowTimer);
      swallowTimer = null;
    }
  }

  // A press anywhere else closes the picker before that control acts. The
  // listener is on the capture phase so a control that stops propagation
  // still dismisses it.
  function onPointerDown(event: PointerEvent) {
    const target = event.target;
    if (!(target instanceof Element)) return;
    if (panel?.contains(target)) return;
    if (props.isTrigger?.(target) === true) return;
    // Dismissing the picker must not also click the screen or another panel
    // control underneath it.
    event.preventDefault();
    event.stopPropagation();
    // A press still completes with a click after its pointerdown; swallow
    // that one click so it cannot reopen the picker or press the control
    // behind.
    stopSwallow();
    const swallow = (click: Event) => {
      click.preventDefault();
      click.stopPropagation();
      if (swallowClick === swallow) {
        swallowClick = null;
        window.removeEventListener("click", swallow, true);
      }
    };
    swallowClick = swallow;
    window.addEventListener("click", swallow, true);
    if (typeof setTimeout === "function") {
      swallowTimer = setTimeout(() => {
        swallowTimer = null;
        if (swallowClick === swallow) {
          swallowClick = null;
          window.removeEventListener("click", swallow, true);
        }
      }, 0);
    }
    props.onClose();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      props.onClose();
      return;
    }
    if (event.key !== "Tab") return;
    // The picker is a dialog: Tab cycles through its fields rather than
    // wandering onto the controls behind it.
    const list = buttons();
    const first = list[0];
    const last = list[list.length - 1];
    if (!first || !last) return;
    const active = document.activeElement;
    const inside = panel?.contains(active) === true;
    if (event.shiftKey && (active === first || !inside)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (active === last || !inside)) {
      event.preventDefault();
      first.focus();
    }
  }

  onSettled(() => {
    buttons()[0]?.focus({ preventScroll: true });
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
  });

  onCleanup(() => {
    window.removeEventListener("pointerdown", onPointerDown, true);
    window.removeEventListener("keydown", onKeyDown, true);
    stopSwallow();
  });

  return (
    <div
      ref={panel}
      class="screen__pop screen__vault"
      role="dialog"
      aria-label={t("screen.vault.title")}
    >
      <p class="screen__pop-title">{t("screen.vault.title")}</p>
      <ul class="screen__vault-list">
        <For each={props.entries}>
          {(entry) => (
            <li class="screen__vault-entry">
              <span class="screen__vault-label">{entry.label}</span>
              <div class="screen__vault-fields">
                <For each={vaultFillFields(entry)}>
                  {(field) => (
                    <button
                      class="screen__vault-field"
                      type="button"
                      aria-label={t("screen.vault.field", {
                        field: field.title,
                        entry: entry.label,
                      })}
                      onClick={() => props.onPick(entry, field)}
                    >
                      {field.title}
                    </button>
                  )}
                </For>
              </div>
            </li>
          )}
        </For>
      </ul>
    </div>
  );
}
