// Replacing an entry's write-only fields. The inputs open empty on purpose: a
// saved secret is never read back into a form, so a User either types a new
// value or explicitly clears an optional one. The Space merges what this sends
// over the sealed fields it already holds. This is the entry's own page: the
// details page owns the action that opens it.

import { createSignal, For, Show } from "solid-js";
import VaultFieldForm, { VaultSecretInput } from "@/entities/vault";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isCardNumberField, isSecretField, isValidCardLuhn } from "@/shared/lib/vault";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import { Field } from "@/shared/ui/Field";
import PageHeader from "@/shared/ui/PageHeader";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import { effectiveTemplate, entrySchemaSide, isConsumerTemplate } from "../model/templates";

export interface VaultReplaceChange {
  value?: string;
  secrets?: Record<string, string>;
}

export default function ReplaceSecretPage(props: {
  entry: VaultEntry;
  busy: boolean;
  error: string | null;
  showHead: boolean;
  onBack: () => void;
  onSubmit: (change: VaultReplaceChange) => Promise<boolean>;
}) {
  const [value, setValue] = createSignal("");
  const [secrets, setSecrets] = createSignal<Record<string, string>>({});
  // The optional secret fields the User asked to clear. A checked field is
  // sent as an empty string, which removes the stored value; a required secret
  // has no clear choice because the entry must keep it.
  const [clear, setClear] = createSignal<Record<string, boolean>>({});
  const [error, setError] = createSignal<string | null>(null);
  const [fieldErrors, setFieldErrors] = createSignal<Record<string, string>>({});
  const isCard = () => effectiveTemplate(props.entry) === "card";
  const consumer = () => isConsumerTemplate(effectiveTemplate(props.entry));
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
      const validation: Record<string, string> = {};
      for (const field of schema.fields) {
        if (!isSecretField(field)) continue;
        if (!unreadable() && clear()[field.key] === true) continue;
        const draft = secrets()[field.key];
        if (draft !== undefined && draft !== "") {
          if (isCardNumberField(field) && !isValidCardLuhn(draft)) {
            validation[field.key] = t("vault.card.error.number");
          }
          if (isCard() && field.key === "cvv" && !/^\d{3,4}$/.test(draft.trim())) {
            validation.cvv = t("vault.card.error.cvv");
          }
          next[field.key] = draft;
        }
      }
      if (Object.keys(validation).length > 0) {
        setFieldErrors(validation);
        return;
      }
      setFieldErrors({});
      // An explicit clear wins over text typed into the same field.
      if (!unreadable()) {
        for (const [key, cleared] of Object.entries(clear())) {
          if (cleared) next[key] = "";
        }
      }
      change = { secrets: next };
    }
    await props.onSubmit(change);
  }

  return (
    <>
      <Show when={props.showHead}>
        <PageHeader
          variant="subpage"
          backLabel={t("settings.back")}
          backDisabled={props.busy}
          title={t("vault.replace.title")}
          onBack={props.onBack}
        />
      </Show>
      <form class="vault-page__form" novalidate onSubmit={(event) => void submit(event)}>
        <div class="vault-page__body vault-form" data-vault-replace>
          <div class="vault-form__identity">
            <span>{props.entry.label}</span>
            <Show when={!consumer()}>
              <code class="vault-form__name">{props.entry.name}</code>
            </Show>
          </div>
          <p class="panel__note">
            {isCard() ? t("vault.card.replaceNote") : t("vault.replace.note")}
          </p>
          <Show when={unreadable()}>
            <p class="field__hint" role="status">
              {t("vault.replace.unreadable")}
            </p>
          </Show>

          <Show
            when={secretSchema()}
            fallback={
              <Field
                label={t("vault.replace.legacy")}
                forId="vault-replace-value"
                hint={t("vault.replace.legacy.hint")}
                hintId="vault-replace-value-hint"
              >
                <VaultSecretInput
                  id="vault-replace-value"
                  name="vault_replace_value"
                  title={t("vault.replace.legacy")}
                  value={value()}
                  disabled={props.busy}
                  ariaDescribedBy="vault-replace-value-hint"
                  onInput={(event) => {
                    setValue(event.currentTarget.value);
                    setError(null);
                  }}
                />
              </Field>
            }
          >
            {(schema) => (
              <section class="vault-form__fields" aria-labelledby="vault-replace-fields-label">
                <span class="field__label" id="vault-replace-fields-label">
                  {t("vault.replace.fields")}
                </span>
                <VaultFieldForm
                  schema={unreadable() ? schema() : { ...schema(), required: [] }}
                  canReveal
                  values={{}}
                  secrets={secrets()}
                  errors={fieldErrors()}
                  disabled={props.busy}
                  idPrefix="vault-replace-field"
                  onChange={(_, nextSecrets) => {
                    setSecrets(nextSecrets);
                    setFieldErrors({});
                    setError(null);
                  }}
                />
                <Show when={optionalSecrets().length > 0}>
                  <fieldset class="vault-replace__optional">
                    <legend class="field__label">{t("vault.replace.optional")}</legend>
                    <For each={optionalSecrets()}>
                      {(field) => (
                        <Checkbox
                          name={`vault_replace_clear_${field.key}`}
                          checked={clear()[field.key] === true}
                          disabled={props.busy}
                          ariaDescribedBy="vault-replace-clear-hint"
                          onChange={(checked) => {
                            setClear({
                              ...clear(),
                              [field.key]: checked,
                            });
                            if (checked) {
                              setFieldErrors((current) => {
                                const next = { ...current };
                                delete next[field.key];
                                return next;
                              });
                            }
                            setError(null);
                          }}
                        >
                          <span>{t("vault.replace.clear", { field: field.title })}</span>
                        </Checkbox>
                      )}
                    </For>
                    <span class="field__hint" id="vault-replace-clear-hint">
                      {t("vault.replace.clear.hint")}
                    </span>
                  </fieldset>
                </Show>
              </section>
            )}
          </Show>

          <Show when={error() ?? props.error}>
            {(text) => (
              <Banner tone="error" role="alert">
                {text()}
              </Banner>
            )}
          </Show>
        </div>
        <SubpageFormFoot
          class="vault-page__foot"
          cancelLabel={t("common.cancel")}
          onCancel={props.onBack}
          busy={props.busy}
        >
          <Button variant="primary" type="submit" disabled={!ready()}>
            {t("vault.replace.submit")}
          </Button>
        </SubpageFormFoot>
      </form>
    </>
  );
}
