import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, For, Show, untrack } from "solid-js";
import type { VaultFieldSpec, VaultSchema } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  CARD_BILLING_KEYS,
  detectCardBrand,
  formatCardExpiry,
  formatCardExpiryInput,
  formatCardNumberInput,
  isCardNumberField,
  isCardSchema,
  isMultilineField,
  isOneTimeCodeField,
  isPlainSecretField,
  isSecretField,
  normalizeCardDigits,
  parseCardExpiryInput,
} from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Disclosure from "@/shared/ui/Disclosure";
import { Input, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import PasswordInput from "@/shared/ui/PasswordInput";
import "./VaultFieldForm.css";

// The one renderer for a Vault schema: a Bot's request and every Vault editor
// in this build draw the same ordered fields, so a new template needs no new
// form. The form is controlled: it reports the readable values and the
// write-only secrets as two records, and it never keeps a secret after its
// parent clears it.
export interface VaultFieldFormProps {
  schema: VaultSchema;
  values: Record<string, unknown>;
  secrets: Record<string, string>;
  // The per-field messages a caller shows after a refused write, by field key.
  errors?: Record<string, string>;
  disabled?: boolean;
  // Offer a visibility toggle for the current secret draft.
  canReveal?: boolean;
  // Namespaces the control ids when several forms share a page.
  idPrefix?: string;
  // Optional companion field placed beside Cardholder name on payment cards
  // (e.g., Nickname on CreateCredentialPage).
  cardNicknameSlot?: JSX.Element;
  onChange?: (values: Record<string, unknown>, secrets: Record<string, string>) => void;
}

interface VaultFieldProps {
  spec: VaultFieldSpec;
  required: boolean;
  value: unknown;
  secretValue: string;
  error: string | null;
  disabled: boolean;
  canReveal: boolean;
  id: string;
  onChange: (value: unknown) => void;
  onSecret: (value: string) => void;
}

// Visibility belongs to one mounted field and never outlives its draft.
export function VaultSecretInput(props: {
  id: string;
  name: string;
  title: string;
  value: string;
  disabled: boolean;
  ariaLabel?: string;
  ariaRequired?: boolean;
  ariaInvalid?: boolean;
  ariaDescribedBy?: string;
  onInput: (event: InputEvent & { currentTarget: HTMLInputElement }) => void;
}) {
  return (
    <PasswordInput
      class="vault-secret"
      id={props.id}
      name={props.name}
      value={props.value}
      disabled={props.disabled}
      autocomplete="off"
      autocapitalize="off"
      spellcheck={false}
      ariaLabel={props.ariaLabel}
      ariaRequired={props.ariaRequired}
      ariaInvalid={props.ariaInvalid}
      ariaDescribedBy={props.ariaDescribedBy}
      onInput={props.onInput}
      showLabel={t("vault.field.showInput", { title: props.title })}
      hideLabel={t("common.hideSecret")}
    />
  );
}

// The control a field spec names. A secret never renders its saved value: the
// form only ever holds what the User typed in this visit.
function VaultField(props: VaultFieldProps) {
  const secret = () => isSecretField(props.spec);
  const multiline = () => isMultilineField(props.spec);
  const oneTimeCode = () => isOneTimeCodeField(props.spec);
  const cardNumber = () => isCardNumberField(props.spec);
  const plainSecret = () => isPlainSecretField(props.spec);
  const hintId = () => `${props.id}-hint`;
  const errorId = () => `${props.id}-error`;
  const describedBy = () => {
    const ids = [
      props.spec.description ? hintId() : null,
      props.error !== null ? errorId() : null,
    ].filter((id): id is string => id !== null);
    return ids.length > 0 ? ids.join(" ") : undefined;
  };
  const description = () => props.spec.description ?? null;
  // Distinguish the generated value from its custom field definition.
  const ariaLabel = () => t("vault.field.ariaValue", { title: props.spec.title });

  function typedValue(): string {
    if (props.value === undefined || props.value === null) return "";
    return String(props.value);
  }

  function onTextInput(event: InputEvent & { currentTarget: HTMLInputElement }): void {
    const raw = event.currentTarget.value;
    if (props.spec.type === "string") {
      props.onChange(raw);
      return;
    }
    // A numeric control may pass through "-" or an unfinished decimal while the
    // User types; the record takes a number only when the text reads as one.
    if (raw.trim() === "") {
      props.onChange(undefined);
      return;
    }
    const parsed = props.spec.type === "integer" ? Number.parseInt(raw, 10) : Number(raw);
    if (Number.isFinite(parsed)) props.onChange(parsed);
  }

  function onSecretInput(event: InputEvent & { currentTarget: HTMLInputElement }): void {
    props.onSecret(event.currentTarget.value);
  }

  return (
    <div class="field vault-field">
      {/* A boolean field is a switch row whose own label is the title, so the
          outer label would name it twice. */}
      <Show when={props.spec.type !== "boolean"}>
        <label class="field__label" for={props.id}>
          <span class="vault-field__title">{props.spec.title}</span>
          <Show when={secret()}>
            <span class="vault-field__seal">
              <Icon name="lock" size="sm" />
              <span class="sr-only">{t("vault.field.secretTitle")}</span>
            </span>
          </Show>
          <Show when={props.required}>
            <span class="vault-field__required" aria-hidden="true">
              *
            </span>
          </Show>
        </label>
      </Show>
      <Show
        when={props.spec.type === "boolean"}
        fallback={
          <Show
            when={props.spec.enum && props.spec.enum.length > 0 ? props.spec.enum : null}
            fallback={
              <Show
                when={multiline()}
                fallback={
                  <Show
                    when={
                      secret() &&
                      !oneTimeCode() &&
                      !cardNumber() &&
                      !plainSecret() &&
                      props.canReveal
                    }
                    fallback={
                      <Input
                        id={props.id}
                        name={props.id}
                        type={
                          oneTimeCode() || cardNumber() || plainSecret()
                            ? "text"
                            : secret()
                              ? "password"
                              : inputType(props.spec)
                        }
                        inputmode={cardNumber() ? "numeric" : undefined}
                        value={
                          cardNumber()
                            ? formatCardNumberInput(props.secretValue)
                            : secret()
                              ? props.secretValue
                              : typedValue()
                        }
                        disabled={props.disabled}
                        ariaLabel={ariaLabel()}
                        step={props.spec.type === "number" ? "any" : undefined}
                        ariaRequired={props.required}
                        autocomplete={
                          cardNumber()
                            ? "cc-number"
                            : oneTimeCode()
                              ? "one-time-code"
                              : plainSecret() || secret()
                                ? "off"
                                : undefined
                        }
                        autocapitalize={
                          oneTimeCode() || cardNumber() || plainSecret() || secret()
                            ? "off"
                            : undefined
                        }
                        spellcheck={
                          oneTimeCode() || cardNumber() || plainSecret() || secret()
                            ? false
                            : undefined
                        }
                        ariaInvalid={props.error !== null}
                        ariaDescribedBy={describedBy()}
                        onInput={(event) =>
                          cardNumber()
                            ? props.onSecret(
                                normalizeCardDigits(event.currentTarget.value).slice(0, 19),
                              )
                            : secret()
                              ? onSecretInput(event)
                              : onTextInput(event)
                        }
                      />
                    }
                  >
                    <VaultSecretInput
                      id={props.id}
                      name={props.id}
                      title={props.spec.title}
                      value={props.secretValue}
                      disabled={props.disabled}
                      ariaLabel={ariaLabel()}
                      ariaRequired={props.required}
                      ariaInvalid={props.error !== null}
                      ariaDescribedBy={describedBy()}
                      onInput={onSecretInput}
                    />
                  </Show>
                }
              >
                <Textarea
                  id={props.id}
                  name={props.id}
                  class="mono"
                  rows={6}
                  value={secret() ? props.secretValue : typedValue()}
                  autocomplete="off"
                  spellcheck={false}
                  disabled={props.disabled}
                  ariaLabel={ariaLabel()}
                  ariaRequired={props.required}
                  ariaInvalid={props.error !== null}
                  ariaDescribedBy={describedBy()}
                  onInput={(event) =>
                    secret()
                      ? props.onSecret(event.currentTarget.value)
                      : props.onChange(event.currentTarget.value)
                  }
                />
              </Show>
            }
          >
            {(choices) => (
              <Select
                id={props.id}
                name={props.id}
                value={typedValue()}
                disabled={props.disabled}
                ariaLabel={ariaLabel()}
                ariaRequired={props.required}
                ariaInvalid={props.error !== null}
                ariaDescribedBy={describedBy()}
                onChange={(event) => props.onChange(event.currentTarget.value)}
              >
                <option value="" disabled={props.required}>
                  {t("vault.field.choose")}
                </option>
                <For each={choices()}>{(choice) => <option value={choice}>{choice}</option>}</For>
              </Select>
            )}
          </Show>
        }
      >
        <Checkbox
          id={props.id}
          name={props.id}
          checked={props.value === true}
          disabled={props.disabled}
          ariaLabel={props.spec.title}
          ariaRequired={props.required}
          ariaInvalid={props.error !== null}
          ariaDescribedBy={describedBy()}
          onChange={(checked) => props.onChange(checked)}
        >
          <span class="vault-field__title">
            {props.spec.title}
            <Show when={props.required}>
              <span class="vault-field__required" aria-hidden="true">
                *
              </span>
            </Show>
          </span>
        </Checkbox>
      </Show>
      <Show when={description()}>
        {(hint) => (
          <span class="field__hint" id={hintId()}>
            {hint()}
          </span>
        )}
      </Show>
      <Show when={multiline() && secret()}>
        <MultilineFileLoad
          disabled={props.disabled}
          id={`${props.id}-file`}
          onLoad={props.onSecret}
        />
      </Show>
      <Show when={props.error}>
        {(message) => (
          <p class="field__error" id={errorId()} role="alert">
            {message()}
          </p>
        )}
      </Show>
    </div>
  );
}

function inputType(spec: VaultFieldSpec): "text" | "email" | "url" | "number" {
  if (spec.type === "integer" || spec.type === "number") return "number";
  if (spec.format === "email") return "email";
  if (spec.format === "uri") return "url";
  return "text";
}

// The file button a multiline secret offers. The browser reads the file into
// this page and the form takes the text as the secret; nothing is uploaded
// through another endpoint.
function MultilineFileLoad(props: {
  id: string;
  disabled: boolean;
  onLoad: (text: string) => void;
}) {
  let picker: HTMLInputElement | undefined;
  function load(event: Event & { currentTarget: HTMLInputElement }) {
    const file = event.currentTarget.files?.[0];
    // Clearing the input lets the same file be chosen again after an edit.
    event.currentTarget.value = "";
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") props.onLoad(reader.result);
    };
    reader.readAsText(file);
  }
  return (
    <div class="vault-field__file">
      <input
        ref={picker}
        class="vault-field__file-input"
        id={props.id}
        name={props.id}
        type="file"
        tabindex={-1}
        aria-label={t("vault.field.loadFile")}
        disabled={props.disabled}
        onChange={load}
      />
      <Button
        size="sm"
        variant="quiet"
        type="button"
        disabled={props.disabled}
        onClick={() => picker?.click()}
      >
        <Icon name="file" size="sm" />
        {t("vault.field.loadFile")}
      </Button>
    </div>
  );
}

function CardVaultForm(props: {
  schema: VaultSchema;
  values: Record<string, unknown>;
  secrets: Record<string, string>;
  errors?: Record<string, string>;
  disabled: boolean;
  canReveal: boolean;
  prefix: string;
  nicknameSlot?: JSX.Element;
  onChange?: (values: Record<string, unknown>, secrets: Record<string, string>) => void;
}) {
  const fieldByKey = createMemo(
    () => new Map(props.schema.fields.map((field) => [field.key, field])),
  );
  const hasField = (key: string) => fieldByKey().has(key);
  const isRequired = (key: string) => props.schema.required.includes(key);
  const errorFor = (key: string) => props.errors?.[key] ?? null;
  const textOf = (key: string): string => {
    const raw = props.values[key];
    return typeof raw === "string" ? raw : "";
  };

  const initialExpiry = untrack(() => {
    const formatted = formatCardExpiry(props.values.exp_month, props.values.exp_year);
    return formatted ? formatted.replace("/", " / ") : "";
  });
  const [expiryDraft, setExpiryDraft] = createSignal(initialExpiry);
  const initialBillingOpen = untrack(() =>
    CARD_BILLING_KEYS.some((key) => {
      const val = props.values[key];
      return typeof val === "string" && val.trim() !== "";
    }),
  );
  const [billingOpen, setBillingOpen] = createSignal(initialBillingOpen);

  createEffect(
    () => ({ month: props.values.exp_month, year: props.values.exp_year }),
    ({ month, year }) => {
      const current = parseCardExpiryInput(untrack(expiryDraft));
      if (typeof month === "number" && typeof year === "number") {
        if (!current || current.month !== month || current.year !== year) {
          const formatted = formatCardExpiry(month, year);
          setExpiryDraft(formatted ? formatted.replace("/", " / ") : "");
        }
      } else if (current !== null) {
        setExpiryDraft("");
      }
    },
  );

  const cardNumberDisplay = () => formatCardNumberInput(props.secrets.card_number ?? "");
  const detectedBrand = () => detectCardBrand(props.secrets.card_number ?? "");
  const expiryError = () => errorFor("exp_month") ?? errorFor("exp_year");

  function setValue(key: string, value: unknown) {
    props.onChange?.({ ...props.values, [key]: value }, { ...props.secrets });
  }

  function setSecret(key: string, value: string) {
    props.onChange?.({ ...props.values }, { ...props.secrets, [key]: value });
  }

  function onExpiryInput(raw: string) {
    const formatted = formatCardExpiryInput(raw, expiryDraft());
    setExpiryDraft(formatted);
    const parsed = parseCardExpiryInput(formatted);
    const nextValues = { ...props.values };
    if (parsed) {
      nextValues.exp_month = parsed.month;
      nextValues.exp_year = parsed.year;
    } else {
      nextValues.exp_month = undefined;
      nextValues.exp_year = undefined;
    }
    props.onChange?.(nextValues, { ...props.secrets });
  }

  const hasExpiry = () => hasField("exp_month") && hasField("exp_year");
  const hasCvv = () => hasField("cvv");
  const hasHolder = () => hasField("cardholder_name");
  const hasBilling = () => CARD_BILLING_KEYS.some((key) => hasField(key));

  return (
    <div class="vault-field-form vault-card-form">
      <Show when={hasField("card_number")}>
        <div class="field vault-field">
          <label class="field__label" for={`${props.prefix}-card_number`}>
            <span class="vault-field__title">{t("vault.card.number")}</span>
            <span class="vault-field__seal">
              <Icon name="lock" size="sm" />
              <span class="sr-only">{t("vault.field.secretTitle")}</span>
            </span>
            <Show when={isRequired("card_number")}>
              <span class="vault-field__required" aria-hidden="true">
                *
              </span>
            </Show>
            <Show when={detectedBrand()}>
              {(brand) => <span class="vault-card-number__brand">{brand()}</span>}
            </Show>
          </label>
          <div class="vault-card-number">
            <Input
              id={`${props.prefix}-card_number`}
              name={`${props.prefix}-card_number`}
              class="vault-card-number__input"
              type="text"
              inputmode="numeric"
              autocomplete="cc-number"
              autocapitalize="off"
              spellcheck={false}
              value={cardNumberDisplay()}
              disabled={props.disabled}
              ariaLabel={t("vault.field.ariaValue", { title: t("vault.card.number") })}
              ariaRequired={isRequired("card_number")}
              ariaInvalid={errorFor("card_number") !== null}
              ariaDescribedBy={
                errorFor("card_number") ? `${props.prefix}-card_number-error` : undefined
              }
              onInput={(event) => {
                const digits = normalizeCardDigits(event.currentTarget.value).slice(0, 19);
                setSecret("card_number", digits);
              }}
            />
          </div>
          <Show when={errorFor("card_number")}>
            {(message) => (
              <p class="field__error" id={`${props.prefix}-card_number-error`} role="alert">
                {message()}
              </p>
            )}
          </Show>
        </div>
      </Show>

      <Show when={hasExpiry() || hasCvv()}>
        <div class={hasExpiry() && hasCvv() ? "vault-card-pair" : undefined}>
          <Show when={hasExpiry()}>
            <div class="field vault-field">
              <label class="field__label" for={`${props.prefix}-expiry`}>
                <span class="vault-field__title">{t("vault.card.expiry")}</span>
                <Show when={isRequired("exp_month") || isRequired("exp_year")}>
                  <span class="vault-field__required" aria-hidden="true">
                    *
                  </span>
                </Show>
              </label>
              <Input
                id={`${props.prefix}-expiry`}
                name={`${props.prefix}-expiry`}
                type="text"
                inputmode="numeric"
                autocomplete="cc-exp"
                placeholder={t("vault.card.expiryPlaceholder")}
                value={expiryDraft()}
                disabled={props.disabled}
                ariaLabel={t("vault.field.ariaValue", { title: t("vault.card.expiry") })}
                ariaRequired={isRequired("exp_month") || isRequired("exp_year")}
                ariaInvalid={expiryError() !== null}
                ariaDescribedBy={expiryError() ? `${props.prefix}-expiry-error` : undefined}
                onInput={(event) => onExpiryInput(event.currentTarget.value)}
              />
              <Show when={expiryError()}>
                {(message) => (
                  <p class="field__error" id={`${props.prefix}-expiry-error`} role="alert">
                    {message()}
                  </p>
                )}
              </Show>
            </div>
          </Show>

          <Show when={hasCvv()}>
            <div class="field vault-field">
              <label class="field__label" for={`${props.prefix}-cvv`}>
                <span class="vault-field__title">{t("vault.card.cvv")}</span>
                <span class="vault-field__seal">
                  <Icon name="lock" size="sm" />
                  <span class="sr-only">{t("vault.field.secretTitle")}</span>
                </span>
              </label>
              <Show
                when={props.canReveal}
                fallback={
                  <Input
                    id={`${props.prefix}-cvv`}
                    name={`${props.prefix}-cvv`}
                    type="password"
                    inputmode="numeric"
                    autocomplete="cc-csc"
                    maxlength={4}
                    value={props.secrets.cvv ?? ""}
                    disabled={props.disabled}
                    ariaLabel={t("vault.field.ariaValue", { title: t("vault.card.cvv") })}
                    ariaInvalid={errorFor("cvv") !== null}
                    ariaDescribedBy={errorFor("cvv") ? `${props.prefix}-cvv-error` : undefined}
                    onInput={(event) =>
                      setSecret("cvv", normalizeCardDigits(event.currentTarget.value).slice(0, 4))
                    }
                  />
                }
              >
                <PasswordInput
                  class="vault-secret"
                  id={`${props.prefix}-cvv`}
                  name={`${props.prefix}-cvv`}
                  inputmode="numeric"
                  autocomplete="cc-csc"
                  maxlength={4}
                  value={props.secrets.cvv ?? ""}
                  disabled={props.disabled}
                  ariaLabel={t("vault.field.ariaValue", { title: t("vault.card.cvv") })}
                  ariaInvalid={errorFor("cvv") !== null}
                  ariaDescribedBy={errorFor("cvv") ? `${props.prefix}-cvv-error` : undefined}
                  showLabel={t("vault.field.showInput", { title: t("vault.card.cvv") })}
                  hideLabel={t("common.hideSecret")}
                  onInput={(event) =>
                    setSecret("cvv", normalizeCardDigits(event.currentTarget.value).slice(0, 4))
                  }
                />
              </Show>
              <Show when={errorFor("cvv")}>
                {(message) => (
                  <p class="field__error" id={`${props.prefix}-cvv-error`} role="alert">
                    {message()}
                  </p>
                )}
              </Show>
            </div>
          </Show>
        </div>
      </Show>

      <Show when={hasHolder() || props.nicknameSlot}>
        <div class={hasHolder() && props.nicknameSlot ? "vault-card-pair--stackable" : undefined}>
          <Show when={hasHolder()}>
            <div class="field vault-field">
              <label class="field__label" for={`${props.prefix}-cardholder_name`}>
                <span class="vault-field__title">{t("vault.card.holder")}</span>
                <span class="vault-field__optional">{t("vault.field.optional")}</span>
              </label>
              <Input
                id={`${props.prefix}-cardholder_name`}
                name={`${props.prefix}-cardholder_name`}
                type="text"
                autocomplete="cc-name"
                value={textOf("cardholder_name")}
                disabled={props.disabled}
                ariaLabel={t("vault.field.ariaValue", { title: t("vault.card.holder") })}
                onInput={(event) => setValue("cardholder_name", event.currentTarget.value)}
              />
            </div>
          </Show>
          {props.nicknameSlot}
        </div>
      </Show>

      <Show when={hasBilling()}>
        <div class="vault-card-billing">
          <Disclosure
            class="vault-card-billing__disclosure"
            open={billingOpen()}
            onToggle={setBillingOpen}
            summary={
              <span class="vault-card-billing__summary">
                {billingOpen() ? t("vault.card.billingHide") : t("vault.card.billingAdd")}{" "}
                <span class="vault-field__optional">{t("vault.field.optional")}</span>
              </span>
            }
          >
            <div class="vault-card-billing__fields">
              <Show when={hasField("billing_street")}>
                <div class="field vault-field">
                  <label class="field__label" for={`${props.prefix}-billing_street`}>
                    <span class="vault-field__title">{t("vault.card.billingStreet")}</span>
                  </label>
                  <Input
                    id={`${props.prefix}-billing_street`}
                    name={`${props.prefix}-billing_street`}
                    type="text"
                    autocomplete="billing street-address"
                    value={textOf("billing_street")}
                    disabled={props.disabled}
                    onInput={(event) => setValue("billing_street", event.currentTarget.value)}
                  />
                </div>
              </Show>
              <div class="vault-card-pair--stackable">
                <Show when={hasField("billing_city")}>
                  <div class="field vault-field">
                    <label class="field__label" for={`${props.prefix}-billing_city`}>
                      <span class="vault-field__title">{t("vault.card.billingCity")}</span>
                    </label>
                    <Input
                      id={`${props.prefix}-billing_city`}
                      name={`${props.prefix}-billing_city`}
                      type="text"
                      autocomplete="billing address-level2"
                      value={textOf("billing_city")}
                      disabled={props.disabled}
                      onInput={(event) => setValue("billing_city", event.currentTarget.value)}
                    />
                  </div>
                </Show>
                <Show when={hasField("billing_postal")}>
                  <div class="field vault-field">
                    <label class="field__label" for={`${props.prefix}-billing_postal`}>
                      <span class="vault-field__title">{t("vault.card.billingPostal")}</span>
                    </label>
                    <Input
                      id={`${props.prefix}-billing_postal`}
                      name={`${props.prefix}-billing_postal`}
                      type="text"
                      autocomplete="billing postal-code"
                      value={textOf("billing_postal")}
                      disabled={props.disabled}
                      onInput={(event) => setValue("billing_postal", event.currentTarget.value)}
                    />
                  </div>
                </Show>
              </div>
              <Show when={hasField("billing_country")}>
                <div class="field vault-field">
                  <label class="field__label" for={`${props.prefix}-billing_country`}>
                    <span class="vault-field__title">{t("vault.card.billingCountry")}</span>
                  </label>
                  <Input
                    id={`${props.prefix}-billing_country`}
                    name={`${props.prefix}-billing_country`}
                    type="text"
                    autocomplete="billing country-name"
                    value={textOf("billing_country")}
                    disabled={props.disabled}
                    onInput={(event) => setValue("billing_country", event.currentTarget.value)}
                  />
                </div>
              </Show>
            </div>
          </Disclosure>
        </div>
      </Show>
    </div>
  );
}

export default function VaultFieldForm(props: VaultFieldFormProps) {
  const fields = createMemo(() => props.schema.fields);
  const prefix = () => props.idPrefix ?? "vault-field";
  const errorFor = (key: string): string | null => props.errors?.[key] ?? null;

  function changeValue(key: string, value: unknown): void {
    props.onChange?.({ ...props.values, [key]: value }, { ...props.secrets });
  }

  function changeSecret(key: string, value: string): void {
    props.onChange?.({ ...props.values }, { ...props.secrets, [key]: value });
  }

  return (
    <Show
      when={!isCardSchema(props.schema)}
      fallback={
        <CardVaultForm
          schema={props.schema}
          values={props.values}
          secrets={props.secrets}
          errors={props.errors}
          disabled={props.disabled === true}
          canReveal={props.canReveal === true}
          prefix={prefix()}
          nicknameSlot={props.cardNicknameSlot}
          onChange={props.onChange}
        />
      }
    >
      <div class="vault-field-form">
        <For each={fields()}>
          {(spec) => {
            const key = () => spec.key;
            return (
              <VaultField
                spec={spec}
                required={props.schema.required.includes(key())}
                value={isSecretField(spec) ? props.secrets[key()] : props.values[key()]}
                secretValue={props.secrets[key()] ?? ""}
                error={errorFor(key())}
                disabled={props.disabled === true}
                canReveal={props.canReveal === true}
                id={`${prefix()}-${key()}`}
                onChange={(value) => changeValue(key(), value)}
                onSecret={(value) => changeSecret(key(), value)}
              />
            );
          }}
        </For>
      </div>
    </Show>
  );
}
