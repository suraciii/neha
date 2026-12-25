// Editing a saved credential's metadata and its readable fields. The form
// starts from the entry as the record holds it and sends only what the User
// changed, so an untouched field keeps its value. A write-only field is never
// part of this form; it has its own Replace secret page.

import { createEffect, createSignal, Show, untrack } from "solid-js";
import VaultFieldForm from "@/entities/vault";
import type { Bot, VaultBots, VaultEntry, VaultUpdate } from "@/shared/api";
import { t } from "@/shared/i18n";
import { sameVaultBots, vaultTemplateLabel, vaultValidationErrors } from "@/shared/lib/vault";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import PageHeader from "@/shared/ui/PageHeader";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import { chosenBotIds } from "../model/display";
import {
  effectiveTemplate,
  entrySchemaSide,
  isConsumerTemplate,
  structuredEntry,
} from "../model/templates";
import BotAccessFields from "./BotAccessFields";

// The readable fields the User changed, by schema key. Clearing an optional
// field sends an explicit null; an untouched field is left out so the Space
// keeps it.
function changedValues(
  entry: VaultEntry,
  draft: Record<string, unknown>,
): Record<string, unknown> | null {
  const schema = entrySchemaSide(entry, false);
  if (!schema) return null;
  const held = entry.values ?? {};
  const changed: Record<string, unknown> = {};
  for (const field of schema.fields) {
    const key = field.key;
    const now = draft[key];
    const was = held[key];
    const blank = now === undefined || now === null || now === "";
    if (blank) {
      if (was !== undefined && was !== null) changed[key] = null;
      continue;
    }
    if (now !== was) changed[key] = now;
  }
  return Object.keys(changed).length > 0 ? changed : null;
}

export default function EditCredentialPage(props: {
  entry: VaultEntry;
  bots: Bot[];
  botNames: ReadonlyMap<string, string>;
  busy: boolean;
  error: string | null;
  // Whether the last refusal was the Space's Bots compare-and-set conflict.
  conflict?: boolean;
  // The refreshed entry the User asked to adopt after that conflict.
  latest?: VaultEntry | null;
  onLoadLatest?: () => void;
  showHead: boolean;
  onBack: () => void;
  onSave: (input: VaultUpdate) => Promise<boolean>;
}) {
  // Writable derived seeds: the form starts from the entry and a write may
  // move the entry under it, so the draft follows the record until the User
  // edits a field.
  const [label, setLabel] = createSignal(() => props.entry.label ?? "");
  const [hint, setHint] = createSignal(() => props.entry.hint ?? "");
  const [everyBot, setEveryBot] = createSignal(() => props.entry.bots === "all");
  const [chosen, setChosen] = createSignal<string[]>(() =>
    props.entry.bots === "all" ? props.bots.map((bot) => bot.id) : chosenBotIds(props.entry.bots),
  );
  const [publicValues, setPublicValues] = createSignal<Record<string, unknown>>(() => ({
    ...(props.entry.values ?? {}),
  }));
  const [fieldErrors, setFieldErrors] = createSignal<Record<string, string>>({});
  const [formErrors, setFormErrors] = createSignal<{ label?: string; hint?: string }>({});
  // The Bots list the next write is based on. It starts at the entry the form
  // opened with and moves only when the User loads the latest access after a
  // conflict; the draft fields above never reset.
  const [held, setHeld] = createSignal<VaultBots>(() => props.entry.bots);
  const [recovered, setRecovered] = createSignal(false);
  const publicSchema = () => entrySchemaSide(props.entry, false);
  const structured = () => structuredEntry(props.entry);
  const consumer = () => isConsumerTemplate(effectiveTemplate(props.entry));

  // A requested recovery adopts the refreshed Bots list as the displayed
  // selection and the next write's precondition. Everything the User typed
  // stays, so saving again keeps the other client's change and the draft.
  createEffect(
    () => {
      const latest = props.latest ?? null;
      if (latest === null) return null;
      const bots: VaultBots =
        latest.bots === "all" ? "all" : { chosen: [...chosenBotIds(latest.bots)] };
      return { bots };
    },
    (recovery) => {
      if (recovery === null) return;
      const { bots } = recovery;
      setHeld(bots);
      setEveryBot(bots === "all");
      setChosen(bots === "all" ? untrack(() => props.bots.map((bot) => bot.id)) : bots.chosen);
      setFieldErrors({});
      setRecovered(true);
    },
  );

  function nextBots() {
    return everyBot() ? ("all" as const) : { chosen: [...chosen()] };
  }

  function changed(): VaultUpdate {
    // Every write names the Bots list the form was built from. The Space
    // refuses a write based on another client's edit, and the page refreshes
    // before showing that refusal.
    const input: VaultUpdate = { entry: props.entry.entry, expected_bots: held() };
    if (label().trim() !== (props.entry.label ?? "").trim()) input.label = label().trim();
    if (hint().trim() !== (props.entry.hint ?? "").trim()) input.hint = hint().trim();
    if (!sameVaultBots(nextBots(), held())) input.bots = nextBots();
    const values = changedValues(props.entry, publicValues());
    if (values) input.values = values;
    return input;
  }

  function canSave(): boolean {
    if (props.busy || label().trim() === "") return false;
    const input = changed();
    return (
      input.label !== undefined ||
      input.hint !== undefined ||
      input.bots !== undefined ||
      input.values !== undefined
    );
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!canSave()) return;
    const errors: { label?: string; hint?: string } = {};
    if (label().trim() === "") errors.label = t("vault.error.label");
    const hintText = hint().trim();
    if (new TextEncoder().encode(hintText).length > 200 || /[\p{Cc}]/u.test(hintText)) {
      errors.hint = t("vault.error.hint");
    }
    const schema = publicSchema();
    const expiryChanged =
      publicValues().exp_month !== props.entry.values?.exp_month ||
      publicValues().exp_year !== props.entry.values?.exp_year;
    const validation = schema
      ? vaultValidationErrors(schema, publicValues(), {}, { allowExpired: !expiryChanged })
      : {};
    if (Object.keys(errors).length > 0 || Object.keys(validation).length > 0) {
      setFormErrors(errors);
      setFieldErrors(validation);
      return;
    }
    setFormErrors({});
    setFieldErrors({});
    setRecovered(false);
    const input = changed();
    await props.onSave(input);
  }

  return (
    <>
      <Show when={props.showHead}>
        <PageHeader
          variant="subpage"
          backLabel={t("settings.back")}
          backDisabled={props.busy}
          title={t("vault.edit.title")}
          onBack={props.onBack}
        />
      </Show>
      <form class="vault-page__form" novalidate onSubmit={(event) => void submit(event)}>
        <div class="vault-page__body vault-form" data-vault-edit>
          <Show when={!consumer()}>
            <div class="vault-form__identity">
              <span>{vaultTemplateLabel(props.entry.template) ?? t("vault.kind.secret")}</span>
              <span class="vault-form__name mono">{props.entry.name}</span>
            </div>
          </Show>

          <Show when={consumer() && structured() && publicSchema()}>
            {(schema) => (
              <section class="vault-form__fields vault-form__fields--lead">
                <VaultFieldForm
                  schema={schema()}
                  values={publicValues()}
                  secrets={{}}
                  errors={fieldErrors()}
                  disabled={props.busy}
                  idPrefix="vault-edit-field"
                  onChange={(next) => {
                    setPublicValues(next);
                    setFieldErrors({});
                  }}
                />
              </section>
            )}
          </Show>

          <div class="field-row">
            <Field
              label={
                effectiveTemplate(props.entry) === "card"
                  ? t("vault.card.nickname")
                  : t("vault.field.label")
              }
              forId="vault-edit-label"
              error={formErrors().label}
              errorId="vault-edit-label-error"
            >
              <Input
                id="vault-edit-label"
                name="vault_edit_label"
                value={label()}
                maxlength={80}
                disabled={props.busy}
                onInput={(event) => {
                  setLabel(event.currentTarget.value);
                  setFormErrors((current) => ({ ...current, label: undefined }));
                }}
              />
            </Field>
            <Field
              forId="vault-edit-hint"
              error={formErrors().hint}
              errorId="vault-edit-hint-error"
            >
              <label class="field__label" for="vault-edit-hint">
                <span>{t("vault.field.hint")}</span>{" "}
                <span class="vault-field__optional">{t("vault.field.optional")}</span>
              </label>
              <Input
                id="vault-edit-hint"
                name="vault_edit_hint"
                value={hint()}
                maxlength={200}
                disabled={props.busy}
                onInput={(event) => {
                  setHint(event.currentTarget.value);
                  setFormErrors((current) => ({ ...current, hint: undefined }));
                }}
              />
            </Field>
          </div>

          <div class="vault-form__section">
            <BotAccessFields
              bots={props.bots}
              botNames={props.botNames}
              original={chosenBotIds(held())}
              allBots={everyBot()}
              chosen={chosen()}
              disabled={props.busy}
              prefix="vault_edit"
              onAll={setEveryBot}
              onChosen={(id, next) =>
                setChosen((current) =>
                  next ? [...new Set([...current, id])] : current.filter((known) => known !== id),
                )
              }
            />
          </div>

          <Show when={!consumer() && structured()}>
            <section class="vault-form__fields" aria-labelledby="vault-edit-values-label">
              <span class="field__label" id="vault-edit-values-label">
                {t("vault.field.values")}
              </span>
              <Show
                when={publicSchema()}
                fallback={<p class="field__hint">{t("vault.form.noPublic")}</p>}
              >
                {(schema) => (
                  <VaultFieldForm
                    schema={schema()}
                    values={publicValues()}
                    secrets={{}}
                    errors={fieldErrors()}
                    disabled={props.busy}
                    idPrefix="vault-edit-field"
                    onChange={(next) => {
                      setPublicValues(next);
                      setFieldErrors({});
                    }}
                  />
                )}
              </Show>
            </section>
          </Show>

          <Show when={props.error}>
            {(text) => (
              <Banner tone="error" role="alert">
                {text()}
              </Banner>
            )}
          </Show>

          <Show when={props.conflict === true}>
            <Banner
              tone="warning"
              class="vault-conflict"
              action={
                <Button
                  variant="quiet"
                  size="sm"
                  disabled={props.busy}
                  onClick={props.onLoadLatest}
                >
                  {t("vault.conflict.recover")}
                </Button>
              }
            >
              {t("vault.conflict.text")}
            </Banner>
          </Show>

          <Show when={recovered()}>
            <p class="field__hint" role="status">
              {t("vault.conflict.loaded")}
            </p>
          </Show>
        </div>
        <SubpageFormFoot
          class="vault-page__foot"
          cancelLabel={t("common.cancel")}
          onCancel={props.onBack}
          busy={props.busy}
        >
          <Button variant="primary" type="submit" disabled={props.busy || !canSave()}>
            {t("vault.edit.submit")}
          </Button>
        </SubpageFormFoot>
      </form>
    </>
  );
}
