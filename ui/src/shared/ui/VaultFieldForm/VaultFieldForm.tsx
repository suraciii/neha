import { createMemo, createSignal, For, Show } from "solid-js";
import type { VaultFieldSpec, VaultSchema } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isMultilineField, isOneTimeCodeField, isSecretField } from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import { Input, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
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
  const [shown, setShown] = createSignal(false);
  return (
    <div class="vault-secret">
      <Input
        {...props}
        type={shown() ? "text" : "password"}
        autocomplete="off"
        autocapitalize="off"
        spellcheck={false}
      />
      <IconButton
        icon={shown() ? "eye-off" : "eye"}
        label={t("vault.field.showInput", { title: props.title })}
        ariaPressed={shown()}
        disabled={props.disabled}
        onClick={() => setShown((value) => !value)}
      />
    </div>
  );
}

// The control a field spec names. A secret never renders its saved value: the
// form only ever holds what the User typed in this visit.
function VaultField(props: VaultFieldProps) {
  const secret = () => isSecretField(props.spec);
  const multiline = () => isMultilineField(props.spec);
  const oneTimeCode = () => isOneTimeCodeField(props.spec);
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
            <span class="vault-field__seal" title={t("vault.field.secretTitle")}>
              <Icon name="lock" size="sm" />
              <span class="vault-field__sr">{t("vault.field.secretTitle")}</span>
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
                    when={secret() && !oneTimeCode() && props.canReveal}
                    fallback={
                      <Input
                        id={props.id}
                        name={props.id}
                        type={
                          oneTimeCode() ? "text" : secret() ? "password" : inputType(props.spec)
                        }
                        value={secret() ? props.secretValue : typedValue()}
                        disabled={props.disabled}
                        ariaLabel={ariaLabel()}
                        step={props.spec.type === "number" ? "any" : undefined}
                        ariaRequired={props.required}
                        autocomplete={
                          oneTimeCode() ? "one-time-code" : secret() ? "off" : undefined
                        }
                        autocapitalize={oneTimeCode() || secret() ? "off" : undefined}
                        spellcheck={oneTimeCode() || secret() ? false : undefined}
                        ariaInvalid={props.error !== null}
                        ariaDescribedBy={describedBy()}
                        onInput={(event) => (secret() ? onSecretInput(event) : onTextInput(event))}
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
        <label class="check">
          <input
            id={props.id}
            name={props.id}
            type="checkbox"
            checked={props.value === true}
            disabled={props.disabled}
            aria-label={props.spec.title}
            aria-required={props.required ? "true" : undefined}
            aria-invalid={props.error !== null ? "true" : undefined}
            aria-describedby={describedBy()}
            onChange={(event) => props.onChange(event.currentTarget.checked)}
          />
          <span class="vault-field__title">
            {props.spec.title}
            <Show when={props.required}>
              <span class="vault-field__required" aria-hidden="true">
                *
              </span>
            </Show>
          </span>
        </label>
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
    <div class="vault-field-form">
      <For each={fields()}>
        {(spec) => {
          const key = spec.key;
          return (
            <VaultField
              spec={spec}
              required={props.schema.required.includes(key)}
              value={isSecretField(spec) ? props.secrets[key] : props.values[key]}
              secretValue={props.secrets[key] ?? ""}
              error={errorFor(key)}
              disabled={props.disabled === true}
              canReveal={props.canReveal === true}
              id={`${prefix()}-${key}`}
              onChange={(value) => changeValue(key, value)}
              onSecret={(value) => changeSecret(key, value)}
            />
          );
        }}
      </For>
    </div>
  );
}
