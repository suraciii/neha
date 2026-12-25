// Adding a credential from the browser: the add menu opened this page for one
// template, so the page fills the same field form a Bot's request uses; the
// custom template also builds its schema here. Consumer templates lead with the
// credential's fields, hide technical slugs, and default to the owner's Primary
// Bot inside a compact disclosure.

import { createMemo, createSignal, For, Show, untrack } from "solid-js";
import VaultFieldForm from "@/entities/vault";
import type { Bot, VaultEntry, VaultSchema, VaultSet, VaultTemplate } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  isSecretField,
  vaultBotsLabel,
  vaultPublicValues,
  vaultSecretValues,
  vaultTemplateSchema,
  vaultValidationErrors,
} from "@/shared/lib/vault";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import PageHeader from "@/shared/ui/PageHeader";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import {
  CUSTOM_FIELD_TYPES,
  type CustomFieldRow,
  checkCustomFields,
  customSchemaDraft,
  MAX_CUSTOM_FIELDS,
  newCustomField,
} from "../model/custom";
import { vaultCreateTitle } from "../model/display";
import {
  defaultConsumerLabel,
  envVariablePreview,
  generateVaultSlug,
  isConsumerTemplate,
  validVaultName,
  vaultNameFromLabel,
} from "../model/templates";
import BotAccessFields from "./BotAccessFields";

// The public values a built-in template's form starts with. The Space's
// schemas carry these defaults; the form needs them before the first write, so
// they are named here without reading copy or a locale.
function templateValues(template: VaultTemplate): Record<string, unknown> {
  if (template === "ssh") return { port: 22 };
  return {};
}

function defaultChosenBots(template: VaultTemplate, bots: Bot[]): string[] {
  if (!isConsumerTemplate(template)) return [];
  const primary = bots.find((bot) => bot.primary) ?? (bots.length === 1 ? bots[0] : undefined);
  return primary ? [primary.id] : [];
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
  showHead: boolean;
  onBack: () => void;
  onSubmit: (input: VaultSet) => Promise<boolean>;
}) {
  const template = () => props.template;
  const consumer = () => isConsumerTemplate(template());
  const isCard = () => template() === "card";
  const [label, setLabel] = createSignal("");
  const [name, setName] = createSignal("");
  // The name follows the label until the User types one of their own. After
  // the save it never changes again, so the field says so.
  const [nameEdited, setNameEdited] = createSignal(false);
  const [hint, setHint] = createSignal("");
  // Everyday consumer entries default to the owner's Primary Bot so they work
  // out of the box; technical entries that inject into shells start paused
  // until the User explicitly picks a Bot.
  const [everyBot, setEveryBot] = createSignal(false);
  const [chosen, setChosen] = createSignal<string[]>(
    untrack(() => defaultChosenBots(props.template, props.bots)),
  );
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

  const accessSummary = createMemo(() => {
    const scope = everyBot() ? ("all" as const) : { chosen: chosen() };
    return vaultBotsLabel(scope, props.botNames, "detail");
  });

  const envPreview = createMemo(() => {
    if (template() !== "secret") return null;
    const raw = name().trim();
    if (!validVaultName(raw)) return null;
    return t("vault.field.envPreview", { name: envVariablePreview(raw) });
  });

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
    const hintText = hint().trim();
    const errors: {
      label?: string;
      name?: string;
      hint?: string;
      form?: string;
    } = {};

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

    let labelText = label().trim();
    if (labelText === "" && consumer()) {
      labelText = defaultConsumerLabel(template(), publicValues, secretValues);
    }
    if (labelText === "" && !consumer()) {
      errors.label = t("vault.error.label");
    }

    let nameText = name().trim();
    if (consumer()) {
      const existingNames = new Set(props.entries.map((entry) => entry.name));
      nameText = generateVaultSlug(
        template(),
        labelText,
        publicValues,
        secretValues,
        existingNames,
      );
    } else {
      if (!validVaultName(nameText)) errors.name = t("vault.error.name");
      else if (props.entries.some((entry) => entry.name === nameText)) {
        errors.name = t("vault.error.nameTaken");
      }
    }

    if (new TextEncoder().encode(hintText).length > 200 || /[\p{Cc}]/u.test(hintText)) {
      errors.hint = t("vault.error.hint");
    }

    const validation = vaultValidationErrors(schema, publicValues, secretValues);
    setFormErrors(errors);
    setFieldErrors(validation);
    if (Object.keys(errors).length > 0 || Object.keys(validation).length > 0) {
      return focusInvalid();
    }
    if (labelText === "") {
      labelText = nameText;
    }

    const input: VaultSet = {
      kind: "secret",
      name: nameText,
      label: labelText,
      hint: hintText,
      template: template() === "custom" ? "custom" : template(),
      schema: template() === "custom" ? schema : null,
      values: Object.keys(publicValues).length > 0 ? publicValues : null,
      secrets: Object.keys(secretValues).length > 0 ? secretValues : null,
      bots: everyBot() ? "all" : { chosen: [...chosen()] },
    };
    await props.onSubmit(input);
  }

  const message = () => formErrors().form ?? props.error;
  const submitLabel = () => (isCard() ? t("vault.card.submit") : t("vault.create.submit"));

  const cardNicknameField = () => (
    <Field forId="vault-create-label" error={formErrors().label} errorId="vault-create-label-error">
      <label class="field__label" for="vault-create-label">
        <span>{t("vault.card.nickname")}</span>{" "}
        <span class="vault-field__optional">{t("vault.field.optional")}</span>
      </label>
      <Input
        id="vault-create-label"
        name="vault_create_label"
        placeholder={t("vault.card.nicknamePlaceholder")}
        value={label()}
        maxlength={80}
        disabled={props.busy}
        onInput={(event) => {
          setLabel(event.currentTarget.value);
          setFormErrors((current) => ({ ...current, label: undefined }));
        }}
      />
    </Field>
  );

  const hintField = () => (
    <Field
      forId="vault-create-hint"
      hint={formErrors().hint ? undefined : t("vault.field.hint.hint")}
      hintId="vault-create-hint-help"
      error={formErrors().hint}
      errorId="vault-create-hint-error"
    >
      <label class="field__label" for="vault-create-hint">
        <span>{t("vault.field.hint")}</span>{" "}
        <span class="vault-field__optional">{t("vault.field.optional")}</span>
      </label>
      <Input
        id="vault-create-hint"
        name="vault_create_hint"
        value={hint()}
        maxlength={200}
        disabled={props.busy}
        onInput={(event) => {
          setHint(event.currentTarget.value);
          setFormErrors((current) => ({ ...current, hint: undefined }));
        }}
      />
    </Field>
  );

  return (
    <>
      <Show when={props.showHead}>
        <PageHeader
          variant="subpage"
          backLabel={t("settings.back")}
          backDisabled={props.busy}
          title={vaultCreateTitle(template())}
          onBack={props.onBack}
        />
      </Show>
      <form class="vault-page__form" novalidate onSubmit={(event) => void submit(event)}>
        <div class="vault-page__body vault-form" data-vault-create>
          <Show
            when={consumer()}
            fallback={
              <>
                <div class="vault-form__details">
                  <div class="field-row">
                    <Field
                      forId="vault-create-label"
                      error={formErrors().label}
                      errorId="vault-create-label-error"
                    >
                      <label class="field__label" for="vault-create-label">
                        {t("vault.field.label")} <span aria-hidden="true">*</span>
                      </label>
                      <Input
                        id="vault-create-label"
                        name="vault_create_label"
                        ariaRequired
                        value={label()}
                        maxlength={80}
                        disabled={props.busy}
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
                    </Field>
                    <Field
                      forId="vault-create-name"
                      hint={
                        formErrors().name ? undefined : (envPreview() ?? t("vault.field.name.hint"))
                      }
                      hintId="vault-create-name-hint"
                      error={formErrors().name}
                      errorId="vault-create-name-error"
                    >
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
                        onInput={(event) => {
                          setNameEdited(true);
                          setName(event.currentTarget.value);
                          setFormErrors((current) => ({ ...current, name: undefined }));
                        }}
                      />
                    </Field>
                  </div>
                  {hintField()}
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
                              <Field label={t("vault.custom.key")} forId={fieldId("key")}>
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
                              </Field>
                              <Field label={t("vault.custom.fieldTitle")} forId={fieldId("title")}>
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
                              </Field>
                            </div>
                            <div class="field-row vault-builder__fields">
                              <Field label={t("vault.custom.type")} forId={fieldId("type")}>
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
                              </Field>
                              <Show when={!row().secret}>
                                <Field label={t("vault.custom.default")} forId={fieldId("default")}>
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
                                          updateRow(row().id, {
                                            defaultValue: event.currentTarget.value,
                                          })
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
                                        updateRow(row().id, {
                                          defaultValue: event.currentTarget.value,
                                        })
                                      }
                                    >
                                      <option value="">{t("vault.custom.default.none")}</option>
                                      <option value="true">{t("vault.value.true")}</option>
                                      <option value="false">{t("vault.value.false")}</option>
                                    </Select>
                                  </Show>
                                </Field>
                              </Show>
                            </div>
                            <Show when={!row().secret && row().type === "string"}>
                              <Field
                                label={t("vault.custom.choices")}
                                forId={fieldId("choices")}
                                hint={t("vault.custom.choices.hint")}
                                hintId={fieldId("choices-hint")}
                              >
                                <Input
                                  id={fieldId("choices")}
                                  name={`vault_custom_choices_${row().id}`}
                                  value={row().choices}
                                  disabled={props.busy}
                                  ariaDescribedBy={describedBy()}
                                  onInput={(event) =>
                                    updateRow(row().id, { choices: event.currentTarget.value })
                                  }
                                />
                              </Field>
                            </Show>
                            <div class="vault-builder__flags">
                              <Checkbox
                                name={`vault_custom_required_${row().id}`}
                                checked={row().required}
                                disabled={props.busy}
                                onChange={(checked) => updateRow(row().id, { required: checked })}
                              >
                                <span>{t("vault.custom.required")}</span>
                              </Checkbox>
                              <Checkbox
                                name={`vault_custom_secret_${row().id}`}
                                checked={row().secret}
                                disabled={props.busy}
                                onChange={(checked) => updateRow(row().id, { secret: checked })}
                              >
                                <span>{t("vault.custom.secret")}</span>
                              </Checkbox>
                              <Show when={row().secret && row().type === "string"}>
                                <Checkbox
                                  name={`vault_custom_multiline_${row().id}`}
                                  checked={row().multiline}
                                  disabled={props.busy}
                                  onChange={(checked) =>
                                    updateRow(row().id, { multiline: checked })
                                  }
                                >
                                  <span>{t("vault.custom.multiline")}</span>
                                </Checkbox>
                              </Show>
                              <IconButton
                                icon="trash"
                                tone="danger-hover"
                                class="vault-builder__remove"
                                label={t("vault.custom.remove")}
                                disabled={props.busy || rows().length <= 1}
                                onClick={() => removeRow(row().id)}
                              />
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
                      <Button
                        variant="quiet"
                        icon="plus"
                        disabled={props.busy || rows().length >= MAX_CUSTOM_FIELDS}
                        onClick={addRow}
                      >
                        {t("vault.custom.add")}
                      </Button>
                      <span class="field__hint">
                        {t("vault.custom.limit", { max: MAX_CUSTOM_FIELDS })}
                      </span>
                    </div>
                    <Show when={customProblem()}>
                      {(text) => (
                        <Banner tone="error" role="alert">
                          {text()}
                        </Banner>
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
              </>
            }
          >
            {/* Everyday entries lead with the actual credential fields so a
                first-time User can type straight away. */}
            <section class="vault-form__fields vault-form__fields--lead">
              <Show when={formSchema()}>
                {(schema) => (
                  <VaultFieldForm
                    schema={schema()}
                    canReveal
                    values={values()}
                    secrets={secrets()}
                    errors={fieldErrors()}
                    disabled={props.busy}
                    idPrefix="vault-create-field"
                    cardNicknameSlot={isCard() ? cardNicknameField() : undefined}
                    onChange={(nextValues, nextSecrets) => {
                      setValues(nextValues);
                      setSecrets(nextSecrets);
                      setFieldErrors({});
                    }}
                  />
                )}
              </Show>
            </section>

            <div class="vault-form__details">
              <Show when={!isCard()}>
                <Field
                  forId="vault-create-label"
                  error={formErrors().label}
                  errorId="vault-create-label-error"
                >
                  <label class="field__label" for="vault-create-label">
                    <span>{t("vault.field.label")}</span>{" "}
                    <span class="vault-field__optional">{t("vault.field.optional")}</span>
                  </label>
                  <Input
                    id="vault-create-label"
                    name="vault_create_label"
                    value={label()}
                    maxlength={80}
                    disabled={props.busy}
                    onInput={(event) => {
                      setLabel(event.currentTarget.value);
                      setFormErrors((current) => ({ ...current, label: undefined }));
                    }}
                  />
                </Field>
              </Show>
              {hintField()}
            </div>

            <div class="vault-form__section">
              <Disclosure
                class="vault-bots-disclosure"
                summaryClass="vault-bots-disclosure__summary"
                summary={
                  <>
                    <span class="vault-bots-disclosure__text">
                      {t("vault.bots.summary", { scope: accessSummary() })}
                    </span>
                    <span class="vault-bots-disclosure__action">{t("vault.bots.change")}</span>
                  </>
                }
              >
                <div class="vault-bots-disclosure__body">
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
              </Disclosure>
            </div>

            <Show when={isCard()}>
              <p class="vault-card-note" role="note">
                <Icon name="info" size="sm" />
                <span>{t("vault.card.securityNote")}</span>
              </p>
            </Show>
          </Show>

          <Show when={message()}>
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
          confirmLabel={submitLabel()}
          type="submit"
          busy={props.busy}
          onCancel={props.onBack}
        />
      </form>
    </>
  );
}
