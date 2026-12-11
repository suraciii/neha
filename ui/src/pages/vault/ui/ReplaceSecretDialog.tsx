// Replacing an entry's write-only fields. The inputs open empty on purpose: a
// saved secret is never read back into a form, so a User either types a new
// value or explicitly clears an optional one. The Space merges what this sends
// over the sealed fields it already holds.

import { createSignal, For, Show } from "solid-js";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isSecretField } from "@/shared/lib/vault";
import DialogShell from "@/shared/ui/DialogShell";
import { Input } from "@/shared/ui/Field";
import VaultFieldForm from "@/shared/ui/VaultFieldForm";
import { entrySchemaSide } from "../model/templates";

export interface VaultReplaceChange {
  value?: string;
  secrets?: Record<string, string>;
}

export default function ReplaceSecretDialog(props: {
  entry: VaultEntry;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onSubmit: (change: VaultReplaceChange) => Promise<boolean>;
}) {
  const [value, setValue] = createSignal("");
  const [secrets, setSecrets] = createSignal<Record<string, string>>({});
  // The optional secret fields the User asked to clear. A checked field is
  // sent as an empty string, which removes the stored value; a required secret
  // has no clear choice because the entry must keep it.
  const [clear, setClear] = createSignal<Record<string, boolean>>({});
  const [error, setError] = createSignal<string | null>(null);
  const secretSchema = () => entrySchemaSide(props.entry, true);
  // An entry whose sealed value cannot be opened is repaired rather than
  // patched: the Space holds no secret to merge over, so the form names every
  // required secret and offers no partial clear.
  const unreadable = () => props.entry.readable === false;
  const optionalSecrets = () => {
    const schema = secretSchema();
    if (!schema || unreadable()) return [];
    return schema.fields.filter((field) => !schema.required.includes(field.key));
  };

  function ready(): boolean {
    if (props.busy) return false;
    const schema = secretSchema();
    if (schema === null) return value() !== "";
    if (unreadable()) {
      // A repair needs a secret to seal and every field the schema requires.
      const drafts = secrets();
      if (!Object.values(drafts).some((draft) => draft !== "")) return false;
      return schema.required.every((key) => (drafts[key] ?? "") !== "");
    }
    return (
      Object.values(secrets()).some((draft) => draft !== "") || Object.values(clear()).some(Boolean)
    );
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!ready()) return;
    setError(null);
    let change: VaultReplaceChange;
    const schema = secretSchema();
    if (schema === null) {
      change = { value: value() };
    } else {
      const next: Record<string, string> = {};
      for (const field of schema.fields) {
        if (!isSecretField(field)) continue;
        const draft = secrets()[field.key];
        if (draft !== undefined && draft !== "") next[field.key] = draft;
      }
      // An explicit clear wins over text typed into the same field.
      if (!unreadable()) {
        for (const [key, cleared] of Object.entries(clear())) {
          if (cleared) next[key] = "";
        }
      }
      change = { secrets: next };
    }
    if (await props.onSubmit(change)) props.onClose();
  }

  return (
    <DialogShell
      title={t("vault.replace.title")}
      closeLabel={t("common.close")}
      class="vault-drawer"
      busy={props.busy}
      onClose={props.onClose}
      onSubmit={(event) => void submit(event)}
      footer={{
        cancel: { label: t("common.cancel"), onClick: props.onClose, disabled: props.busy },
        confirm: { label: t("vault.replace.submit"), disabled: !ready() },
      }}
    >
      <div class="vault-form" data-vault-replace>
        <div class="vault-form__identity">
          <span class="mono">{props.entry.name}</span>
          <span class="chip">{props.entry.label}</span>
        </div>
        <p class="panel__note">{t("vault.replace.note")}</p>
        <Show when={unreadable()}>
          <p class="field__hint" role="status">
            {t("vault.replace.unreadable")}
          </p>
        </Show>

        <Show
          when={secretSchema()}
          fallback={
            <div class="field">
              <span class="field__label">{t("vault.replace.legacy")}</span>
              <Input
                name="vault_replace_value"
                ariaLabel={t("vault.replace.legacy")}
                type="password"
                autocomplete="off"
                value={value()}
                disabled={props.busy}
                onInput={(event) => {
                  setValue(event.currentTarget.value);
                  setError(null);
                }}
              />
              <span class="field__hint">{t("vault.replace.legacy.hint")}</span>
            </div>
          }
        >
          {(schema) => (
            <>
              <span class="field__label">{t("vault.replace.fields")}</span>
              <VaultFieldForm
                schema={schema()}
                values={{}}
                secrets={secrets()}
                disabled={props.busy}
                idPrefix="vault-replace-field"
                onChange={(_, nextSecrets) => {
                  setSecrets(nextSecrets);
                  setError(null);
                }}
              />
              <Show when={optionalSecrets().length > 0}>
                <div class="field">
                  <span class="field__label">{t("vault.replace.optional")}</span>
                  <For each={optionalSecrets()}>
                    {(field) => (
                      <label class="check">
                        <input
                          type="checkbox"
                          name={`vault_replace_clear_${field.key}`}
                          checked={clear()[field.key] === true}
                          disabled={props.busy}
                          onChange={(event) => {
                            setClear({
                              ...clear(),
                              [field.key]: event.currentTarget.checked,
                            });
                            setError(null);
                          }}
                        />
                        <span>{t("vault.replace.clear", { field: field.title })}</span>
                      </label>
                    )}
                  </For>
                  <span class="field__hint">{t("vault.replace.clear.hint")}</span>
                </div>
              </Show>
            </>
          )}
        </Show>

        <Show when={error() ?? props.error}>
          {(text) => (
            <p class="form__error" role="alert">
              {text()}
            </p>
          )}
        </Show>
      </div>
    </DialogShell>
  );
}
