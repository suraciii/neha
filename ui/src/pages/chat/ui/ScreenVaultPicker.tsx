import { createMemo, createSignal, For, Show } from "solid-js";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import { type VaultFillField, vaultEntryPreview, vaultFillFields } from "@/shared/lib/vault";
import ScreenPopover, { type ScreenPopoverDismiss } from "./ScreenPopover";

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
  onClose: (via: ScreenPopoverDismiss) => void;
  // A press on a control that toggles the picker belongs to that control's
  // own click handler, so one press closes the picker instead of reopening it.
  isTrigger?: (target: Element) => boolean;
}) {
  // A long login list gets a light filter so two entries with the same label
  // stay distinguishable by their preview or by typing a name.
  const [query, setQuery] = createSignal("");
  const filterable = () => props.entries.length > 6;
  const matches = createMemo(() => {
    const needle = query().trim().toLowerCase();
    if (!filterable() || needle === "") return props.entries;
    return props.entries.filter((entry) => {
      const haystack = `${entry.label} ${vaultEntryPreview(entry) ?? ""}`.toLowerCase();
      return haystack.includes(needle);
    });
  });

  return (
    <ScreenPopover
      class="screen__pop screen__vault"
      label={t("screen.vault.title")}
      trigger={(target) => props.isTrigger?.(target) === true}
      onClose={props.onClose}
    >
      <p class="screen__pop-title">{t("screen.vault.title")}</p>
      <Show when={filterable()}>
        <input
          class="screen__vault-filter"
          type="search"
          aria-label={t("screen.vault.filter")}
          placeholder={t("screen.vault.filter")}
          autocomplete="off"
          spellcheck={false}
          value={query()}
          onInput={(event) => setQuery(event.currentTarget.value)}
        />
      </Show>
      <Show
        when={matches().length > 0}
        fallback={
          <p class="screen__vault-empty" role="status">
            {t("screen.vault.noMatch")}
          </p>
        }
      >
        <ul class="screen__vault-list">
          <For each={matches()}>
            {(entry) => (
              <li class="screen__vault-entry">
                <span class="screen__vault-label">{entry.label}</span>
                <Show when={vaultEntryPreview(entry)}>
                  {(preview) => <span class="screen__vault-preview">{preview()}</span>}
                </Show>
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
      </Show>
    </ScreenPopover>
  );
}
