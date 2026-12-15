// Adding a credential from the browser: the add menu opened this page for one
// template, so the page fills the same field form a Bot's request uses; the
// custom template also builds its schema here. The form sends write-only fields
// apart from the readable ones and never reads a saved secret back.

import { createMemo, createSignal, For, Show } from "solid-js";
import type { Bot, VaultEntry, VaultSchema, VaultSet, VaultTemplate } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  isSecretField,
  vaultPublicValues,
  vaultSecretValues,
  vaultTemplateSchema,
  vaultValidationErrors,
} from "@/shared/lib/vault";
import { Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import VaultFieldForm from "@/shared/ui/VaultFieldForm";
import {
  CUSTOM_FIELD_TYPES,
  type CustomFieldRow,
  checkCustomFields,
  customSchemaDraft,
  MAX_CUSTOM_FIELDS,
  newCustomField,
} from "../model/custom";
import { vaultCreateTitle } from "../model/display";
import { validVaultName, vaultNameFromLabel } from "../model/templates";
import BotAccessFields from "./BotAccessFields";
import VaultPageHead from "./VaultPageHead";

// The public values a built-in template's form starts with. The Space's
// schemas carry these defaults; the form needs them before the first write, so
// they are named here without reading copy or a locale.
function templateValues(template: VaultTemplate): Record<string, unknown> {
  if (template === "ssh") return { port: 22 };
  return {};
}

function typeLabel(type: CustomFieldRow["type"]): string {
  switch (type) {
    case "string":
      return t("vault.custom.type.string");
    case "integer":
      return t("vault.custom.type.integer");
    case "number":
      return t("vault.custom.type.number");
    case "boolean":
      return t("vault.custom.type.boolean");
  }
}

export default function CreateCredentialPage(props: {
  // The add menu chose the template; the page never offers another one.
  template: VaultTemplate;
  bots: Bot[];
  botNames: ReadonlyMap<string, string>;
  // The names the User already holds, so a taken name is said before a write.
  entries: VaultEntry[];
  busy: boolean;
  error: string | null;
  onBack: () => void;
  onSubmit: (input: VaultSet) => Promise<boolean>;
}) {
  const template = () => props.template;
  const [label, setLabel] = createSignal("");
  const [name, setName] = createSignal("");
  // The name follows the label until the User types one of their own. After
  // the save it never changes again, so the field says so.
  const [nameEdited, setNameEdited] = createSignal(false);
  const [hint, setHint] = createSignal("");
  // A new entry reaches no Bot until the User says which one may use it: a
  // credential saved for later must not read as shared with every Bot.
  const [everyBot, setEveryBot] = createSignal(false);
  const [chosen, setChosen] = createSignal<string[]>([]);
  const [values, setValues] = createSignal(templateValues(props.template));
  const [secrets, setSecrets] = createSignal<Record<string, string>>({});
  const [fieldErrors, setFieldErrors] = createSignal<Record<string, string>>({});
  const [formErrors, setFormErrors] = createSignal<{
    label?: string;
    name?: string;
    hint?: string;
    form?: string;
  }>({});
  // The custom builder's rows, their per-row messages, and the drafts keyed by
  // row id so a value survives a key rename.
  const [rows, setRows] = createSignal<CustomFieldRow[]>([newCustomField(1)]);
  const [rowErrors, setRowErrors] = createSignal<Record<number, string>>({});
  const [customProblem, setCustomProblem] = createSignal<string | null>(null);
  const [customValues, setCustomValues] = createSignal<Record<number, unknown>>({});
  const [customSecrets, setCustomSecrets] = createSignal<Record<number, string>>({});
  let rowSeq = 1;

  const builtInSchema = createMemo(() => vaultTemplateSchema(template()));
  const customDraft = createMemo(() => customSchemaDraft(rows()));
  // The values form renders whatever rows already carry a usable key.
  const formSchema = () => (template() === "custom" ? customDraft() : builtInSchema());

  const customFormValues = createMemo(() => {
    const schema = customDraft();
    if (!schema) return {};
    const byKey = new Map(rows().map((row) => [row.key.trim(), row.id]));
    const out: Record<string, unknown> = {};
    for (const field of schema.fields) {
      const id = byKey.get(field.key);
      if (id === undefined) continue;
      const typed = customValues()[id];
      // A field's declared default answers its value until the User types.
      out[field.key] = typed === undefined ? field.default : typed;
    }
    return out;
  });

  const customFormSecrets = createMemo(() => {
    const schema = customDraft();
    if (!schema) return {};
    const byKey = new Map(rows().map((row) => [row.key.trim(), row.id]));
    const out: Record<string, string> = {};
    for (const field of schema.fields) {
      if (!isSecretField(field)) continue;
      const id = byKey.get(field.key);
      if (id !== undefined) out[field.key] = customSecrets()[id] ?? "";
    }
    return out;
  });

  function toggleChosen(id: string, next: boolean) {
    setChosen((current) =>
      next ? [...new Set([...current, id])] : current.filter((known) => known !== id),
    );
  }

  function updateRow(id: number, patch: Partial<CustomFieldRow>) {
    setRows((current) =>
      current.map((row) => {
        if (row.id !== id) return row;
        const next = { ...row, ...patch };
        // A non-text field carries no secret, multi-line, or enum shape; a
        // secret field carries no enum, and multi-line needs a secret text
        // field. Choices belong to a public text field, so they survive a
        // plain edit.
        if (next.type !== "string") {
          next.secret = false;
          next.multiline = false;
          next.choices = "";
        }
        if (next.secret) {
          next.choices = "";
        } else {
          next.multiline = false;
        }
        return next;
      }),
    );
    setRowErrors((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
  }

  function addRow() {
    rowSeq += 1;
    setRows((current) => [...current, newCustomField(rowSeq)]);
  }

  function removeRow(id: number) {
    setRows((current) => current.filter((row) => row.id !== id));
    setCustomValues((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
    setCustomSecrets((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
    setRowErrors((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
  }

  function onCustomChange(
    nextValues: Record<string, unknown>,
    nextSecrets: Record<string, string>,
  ) {
    const byKey = new Map(rows().map((row) => [row.key.trim(), row.id]));
    const storedValues: Record<number, unknown> = { ...customValues() };
    for (const [key, value] of Object.entries(nextValues)) {
      const id = byKey.get(key);
      if (id !== undefined) storedValues[id] = value;
    }
    setCustomValues(storedValues);
    const storedSecrets: Record<number, string> = { ...customSecrets() };
    for (const [key, value] of Object.entries(nextSecrets)) {
      const id = byKey.get(key);
      if (id !== undefined) storedSecrets[id] = value;
    }
    setCustomSecrets(storedSecrets);
    setFieldErrors({});
    setFormErrors((current) => ({ ...current, form: undefined }));
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy) return;
    const labelText = label().trim();
    const nameText = name().trim();
    const hintText = hint().trim();
    const errors: {
      label?: string;
      name?: string;
      hint?: string;
      form?: string;
    } = {};
    if (labelText === "") errors.label = t("vault.error.label");
    if (!validVaultName(nameText)) errors.name = t("vault.error.name");
    else if (props.entries.some((entry) => entry.name === nameText)) {
      errors.name = t("vault.error.nameTaken");
    }
    if (hintText === "") errors.hint = t("vault.error.hint");
    setFormErrors(errors);
    setFieldErrors({});

    const form = event.currentTarget;
    function focusInvalid() {
      if (form instanceof HTMLFormElement) {
        queueMicrotask(() => form.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus());
      }
    }

    let schema: VaultSchema;
    let publicValues: Record<string, unknown>;
    let secretValues: Record<string, string>;
    if (template() === "custom") {
      const check = checkCustomFields(rows());
      setRowErrors(check.errors);
      setCustomProblem(check.problem);
      if (check.schema === null) return focusInvalid();
      schema = check.schema;
      const byKey = new Map(rows().map((row) => [row.key.trim(), row.id]));
      publicValues = {};
      for (const field of schema.fields) {
        if (isSecretField(field)) continue;
        const id = byKey.get(field.key);
        if (id === undefined) continue;
        const typed = customValues()[id];
        const value = typed === undefined ? field.default : typed;
        if (value !== undefined && value !== null && value !== "") publicValues[field.key] = value;
      }
      secretValues = {};
      for (const field of schema.fields) {
        if (!isSecretField(field)) continue;
        const id = byKey.get(field.key);
        if (id === undefined) continue;
        const value = customSecrets()[id] ?? "";
        if (value !== "") secretValues[field.key] = value;
      }
    } else {
      const builtIn = builtInSchema();
      if (!builtIn) return;
      schema = builtIn;
      publicValues = vaultPublicValues(builtIn, values());
      secretValues = vaultSecretValues(builtIn, secrets());
    }
    const validation = vaultValidationErrors(schema, publicValues, secretValues);
    if (Object.keys(errors).length > 0 || Object.keys(validation).length > 0) {
      setFieldErrors(validation);
      return focusInvalid();
    }
    const input: VaultSet = {
      kind: "secret",
      name: nameText,
      label: labelText,
      hint: hintText,
      // A built-in template names itself and lets the Space resolve the
      // schema; a custom one carries the declared fields.
      template: template() === "custom" ? "custom" : template(),
      schema: template() === "custom" ? schema : null,
      values: Object.keys(publicValues).length > 0 ? publicValues : null,
      secrets: Object.keys(secretValues).length > 0 ? secretValues : null,
      bots: everyBot() ? "all" : { chosen: [...chosen()] },
    };
    await props.onSubmit(input);
  }

  const message = () => formErrors().form ?? props.error;

  return (
    <>
      <VaultPageHead title={vaultCreateTitle(template())} onBack={props.onBack} />
      <form class="vault-page__form" novalidate onSubmit={(event) => void submit(event)}>
        <div class="vault-page__body vault-form" data-vault-create>
          <div class="vault-form__details">
            <div class="field-row">
              <div class="field">
                <label class="field__label" for="vault-create-label">
                  {t("vault.field.label")} <span aria-hidden="true">*</span>
                </label>
                <Input
                  id="vault-create-label"
                  name="vault_create_label"
                  ariaRequired
                  ariaDescribedBy={formErrors().label ? "vault-create-label-error" : undefined}
                  value={label()}
                  maxlength={80}
                  disabled={props.busy}
                  ariaInvalid={formErrors().label !== undefined}
                  onInput={(event) => {
                    const next = event.currentTarget.value;
                    setLabel(next);
                    if (!nameEdited()) setName(vaultNameFromLabel(next));
                    setFormErrors((current) => ({
                      ...current,
                      label: undefined,
                      name: nameEdited() ? current.name : undefined,
                    }));
                  }}
                />
                <Show when={formErrors().label}>
                  {(text) => (
                    <p class="field__error" id="vault-create-label-error" role="alert">
                      {text()}
                    </p>
                  )}
                </Show>
              </div>
              <div class="field">
                <label class="field__label" for="vault-create-name">
                  {t("vault.field.name")} <span aria-hidden="true">*</span>
                </label>
                <Input
                  id="vault-create-name"
                  name="vault_create_name"
                  class="mono"
                  ariaRequired
                  autocomplete="off"
                  value={name()}
                  maxlength={64}
                  disabled={props.busy}
                  ariaInvalid={formErrors().name !== undefined}
                  ariaDescribedBy={
                    formErrors().name ? "vault-create-name-error" : "vault-create-name-hint"
                  }
                  onInput={(event) => {
                    setNameEdited(true);
                    setName(event.currentTarget.value);
                    setFormErrors((current) => ({ ...current, name: undefined }));
                  }}
                />
                <Show
                  when={formErrors().name}
                  fallback={
                    <span class="field__hint" id="vault-create-name-hint">
                      {t("vault.field.name.hint")}
                    </span>
                  }
                >
                  {(text) => (
                    <p class="field__error" id="vault-create-name-error" role="alert">
                      {text()}
                    </p>
                  )}
                </Show>
              </div>
            </div>

            <div class="field">
              <label class="field__label" for="vault-create-hint">
                {t("vault.field.hint")} <span aria-hidden="true">*</span>
              </label>
              <Input
                id="vault-create-hint"
                name="vault_create_hint"
                ariaRequired
                ariaDescribedBy={
                  formErrors().hint ? "vault-create-hint-error" : "vault-create-hint-help"
                }
                value={hint()}
                maxlength={200}
                disabled={props.busy}
                ariaInvalid={formErrors().hint !== undefined}
                onInput={(event) => {
                  setHint(event.currentTarget.value);
                  setFormErrors((current) => ({ ...current, hint: undefined }));
                }}
              />
              <Show
                when={formErrors().hint}
                fallback={
                  <span class="field__hint" id="vault-create-hint-help">
                    {t("vault.field.hint.hint")}
                  </span>
                }
              >
                {(text) => (
                  <p class="field__error" id="vault-create-hint-error" role="alert">
                    {text()}
                  </p>
                )}
              </Show>
            </div>
          </div>

          <div class="vault-form__section">
            <BotAccessFields
              bots={props.bots}
              botNames={props.botNames}
              allBots={everyBot()}
              chosen={chosen()}
              disabled={props.busy}
              prefix="vault_create"
              onAll={setEveryBot}
              onChosen={toggleChosen}
            />
          </div>

          <Show when={template() === "custom"}>
            <section class="vault-builder" aria-labelledby="vault-create-builder-label">
              <div class="vault-builder__intro">
                <span class="field__label" id="vault-create-builder-label">
                  {t("vault.custom.title")}
                </span>
                <p class="field__hint">{t("vault.custom.hint")}</p>
              </div>
              <For each={rows()} keyed={false}>
                {(row, index) => {
                  const errorText = () => rowErrors()[row().id];
                  const fieldId = (suffix: string) => `vault-custom-${suffix}-${row().id}`;
                  const describedBy = () => (errorText() ? fieldId("error") : undefined);
                  return (
                    <fieldset
                      class="vault-builder__row"
                      data-vault-field={row().id}
                      aria-describedby={describedBy()}
                    >
                      <legend class="vault-builder__legend">
                        {t("vault.custom.row", { number: index + 1 })}
                      </legend>
                      <div class="field-row">
                        <div class="field">
                          <label class="field__label" for={fieldId("key")}>
                            {t("vault.custom.key")}
                          </label>
                          <Input
                            id={fieldId("key")}
                            name={`vault_custom_key_${row().id}`}
                            value={row().key}
                            maxlength={32}
                            disabled={props.busy}
                            ariaInvalid={errorText() !== undefined}
                            ariaDescribedBy={describedBy()}
                            onInput={(event) =>
                              updateRow(row().id, { key: event.currentTarget.value })
                            }
                          />
                        </div>
                        <div class="field">
                          <label class="field__label" for={fieldId("title")}>
                            {t("vault.custom.fieldTitle")}
                          </label>
                          <Input
                            id={fieldId("title")}
                            name={`vault_custom_title_${row().id}`}
                            value={row().title}
                            maxlength={80}
                            disabled={props.busy}
                            ariaDescribedBy={describedBy()}
                            onInput={(event) =>
                              updateRow(row().id, { title: event.currentTarget.value })
                            }
                          />
                        </div>
                      </div>
                      <div class="field-row vault-builder__fields">
                        <div class="field">
                          <label class="field__label" for={fieldId("type")}>
                            {t("vault.custom.type")}
                          </label>
                          <Select
                            id={fieldId("type")}
                            name={`vault_custom_type_${row().id}`}
                            value={row().type}
                            disabled={props.busy}
                            ariaDescribedBy={describedBy()}
                            onChange={(event) =>
                              updateRow(row().id, {
                                type: event.currentTarget.value as CustomFieldRow["type"],
                              })
                            }
                          >
                            <For each={CUSTOM_FIELD_TYPES}>
                              {(type) => <option value={type}>{typeLabel(type)}</option>}
                            </For>
                          </Select>
                        </div>
                        <Show when={!row().secret}>
                          <div class="field">
                            <label class="field__label" for={fieldId("default")}>
                              {t("vault.custom.default")}
                            </label>
                            <Show
                              when={row().type === "boolean"}
                              fallback={
                                <Input
                                  id={fieldId("default")}
                                  name={`vault_custom_default_${row().id}`}
                                  value={row().defaultValue}
                                  disabled={props.busy}
                                  ariaDescribedBy={describedBy()}
                                  onInput={(event) =>
                                    updateRow(row().id, { defaultValue: event.currentTarget.value })
                                  }
                                />
                              }
                            >
                              <Select
                                id={fieldId("default")}
                                name={`vault_custom_default_${row().id}`}
                                value={row().defaultValue}
                                disabled={props.busy}
                                ariaDescribedBy={describedBy()}
                                onChange={(event) =>
                                  updateRow(row().id, { defaultValue: event.currentTarget.value })
                                }
                              >
                                <option value="">{t("vault.custom.default.none")}</option>
                                <option value="true">{t("vault.value.true")}</option>
                                <option value="false">{t("vault.value.false")}</option>
                              </Select>
                            </Show>
                          </div>
                        </Show>
                      </div>
                      <Show when={!row().secret && row().type === "string"}>
                        <div class="field">
                          <label class="field__label" for={fieldId("choices")}>
                            {t("vault.custom.choices")}
                          </label>
                          <Input
                            id={fieldId("choices")}
                            name={`vault_custom_choices_${row().id}`}
                            value={row().choices}
                            disabled={props.busy}
                            ariaDescribedBy={
                              errorText()
                                ? `${fieldId("choices-hint")} ${fieldId("error")}`
                                : fieldId("choices-hint")
                            }
                            onInput={(event) =>
                              updateRow(row().id, { choices: event.currentTarget.value })
                            }
                          />
                          <span class="field__hint" id={fieldId("choices-hint")}>
                            {t("vault.custom.choices.hint")}
                          </span>
                        </div>
                      </Show>
                      <div class="vault-builder__flags">
                        <label class="check">
                          <input
                            type="checkbox"
                            name={`vault_custom_required_${row().id}`}
                            checked={row().required}
                            disabled={props.busy}
                            onChange={(event) =>
                              updateRow(row().id, { required: event.currentTarget.checked })
                            }
                          />
                          <span>{t("vault.custom.required")}</span>
                        </label>
                        <label class="check">
                          <input
                            type="checkbox"
                            name={`vault_custom_secret_${row().id}`}
                            checked={row().secret}
                            disabled={props.busy}
                            onChange={(event) =>
                              updateRow(row().id, { secret: event.currentTarget.checked })
                            }
                          />
                          <span>{t("vault.custom.secret")}</span>
                        </label>
                        <Show when={row().secret && row().type === "string"}>
                          <label class="check">
                            <input
                              type="checkbox"
                              name={`vault_custom_multiline_${row().id}`}
                              checked={row().multiline}
                              disabled={props.busy}
                              onChange={(event) =>
                                updateRow(row().id, { multiline: event.currentTarget.checked })
                              }
                            />
                            <span>{t("vault.custom.multiline")}</span>
                          </label>
                        </Show>
                        <button
                          class="btn btn--quiet vault-builder__remove"
                          type="button"
                          disabled={props.busy || rows().length <= 1}
                          onClick={() => removeRow(row().id)}
                        >
                          <Icon name="trash" size="sm" />
                          {t("vault.custom.remove")}
                        </button>
                      </div>
                      <Show when={errorText()}>
                        {(text) => (
                          <p class="field__error" id={fieldId("error")} role="alert">
                            {text()}
                          </p>
                        )}
                      </Show>
                    </fieldset>
                  );
                }}
              </For>
              <div class="vault-builder__foot">
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.busy || rows().length >= MAX_CUSTOM_FIELDS}
                  onClick={addRow}
                >
                  <Icon name="plus" size="sm" />
                  {t("vault.custom.add")}
                </button>
                <span class="field__hint">
                  {t("vault.custom.limit", { max: MAX_CUSTOM_FIELDS })}
                </span>
              </div>
              <Show when={customProblem()}>
                {(text) => (
                  <p class="form__error" role="alert">
                    {text()}
                  </p>
                )}
              </Show>
            </section>
          </Show>

          <section class="vault-form__fields" aria-labelledby="vault-create-values-label">
            <span class="field__label" id="vault-create-values-label">
              {t("vault.field.values")}
            </span>
            <Show
              when={formSchema()}
              fallback={<p class="field__hint">{t("vault.custom.values.pending")}</p>}
            >
              {(schema) => (
                <VaultFieldForm
                  schema={schema()}
                  canReveal
                  values={template() === "custom" ? customFormValues() : values()}
                  secrets={template() === "custom" ? customFormSecrets() : secrets()}
                  errors={fieldErrors()}
                  disabled={props.busy}
                  idPrefix="vault-create-field"
                  onChange={(nextValues, nextSecrets) => {
                    if (template() === "custom") {
                      onCustomChange(nextValues, nextSecrets);
                      return;
                    }
                    setValues(nextValues);
                    setSecrets(nextSecrets);
                    setFieldErrors({});
                  }}
                />
              )}
            </Show>
            <p class="field__hint">{t("vault.field.values.hint")}</p>
          </section>

          <Show when={message()}>
            {(text) => (
              <p class="form__error" role="alert">
                {text()}
              </p>
            )}
          </Show>
        </div>
        <div class="vault-page__foot">
          <button class="btn btn--quiet" type="button" disabled={props.busy} onClick={props.onBack}>
            {t("common.cancel")}
          </button>
          <button class="btn btn--primary" type="submit" disabled={props.busy}>
            {t("vault.create.submit")}
          </button>
        </div>
      </form>
    </>
  );
}
