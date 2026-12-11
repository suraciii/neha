import { createMemo, createSignal, For, Show, untrack } from "solid-js";
import type { VaultEntry, VaultRequest } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { CredentialSubmission } from "@/shared/lib/vault";
import {
  vaultDefaults,
  vaultPublicValues,
  vaultReuseCandidates,
  vaultSecretValues,
  vaultTemplateLabel,
  vaultValidationErrors,
} from "@/shared/lib/vault";
import BotAvatar, { type BotColour, type BotShape } from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import VaultFieldForm from "@/shared/ui/VaultFieldForm";

interface CredentialCardProps {
  request: VaultRequest;
  botName: string;
  botPicture?: { shape: BotShape; colour: BotColour; value?: number | null };
  // The User's saved entries: the Card offers the ones that may answer a
  // request instead of asking for a new value.
  entries?: VaultEntry[];
  // The answer for this request is on its way to the Space.
  pending: boolean;
  // Saves a filled entry. A secret leaves with the command and is never kept
  // on this page.
  onSave: (request: VaultRequest, submission: CredentialSubmission) => void;
  // Answers the request with a saved entry, for this Run or from now on.
  onGrant: (request: VaultRequest, entry: string, persistent: boolean) => void;
  // Answers that the User does not want to provide the entry now.
  onDecline: (request: VaultRequest) => void;
  // A retained Chat whose Bot is no longer available shows details only.
  readOnly?: boolean;
}

type CredentialMode = "new" | "existing";

// One Vault entry a Bot waits for the User to save or choose. The card names
// the Bot asking, why it asks, and where the value goes; the field hides a new
// value, and the saved entries are one choice away.
export default function CredentialCard(props: CredentialCardProps) {
  const schema = () => props.request.schema ?? null;
  const structured = () => schema() !== null;
  const [mode, setMode] = createSignal<CredentialMode>("new");
  const [values, setValues] = createSignal<Record<string, unknown>>(
    untrack(() => vaultDefaults(props.request.schema, props.request.defaults)),
  );
  const [secrets, setSecrets] = createSignal<Record<string, string>>({});
  const [errors, setErrors] = createSignal<Record<string, string>>({});
  const [value, setValue] = createSignal("");
  const [saveToVault, setSaveToVault] = createSignal(true);
  const [chosen, setChosen] = createSignal<string | null>(null);
  const [persistent, setPersistent] = createSignal(false);
  const candidates = createMemo(() => vaultReuseCandidates(props.entries ?? [], props.request));
  // The chosen entry, or the best match until the User picks another one. The
  // Card does not copy the choice into state when entries arrive later.
  const selected = () => chosen() ?? candidates()[0]?.entry ?? null;
  const templateLabel = () => vaultTemplateLabel(props.request.template);
  // A replacing request updates one entry the User already holds: the entry's
  // current Bots keep their access and the requesting Bot joins them. The
  // entry cannot be one-off, so the save-scope switch does not apply.
  const replacing = () => props.request.replace != null;
  const replacedEntry = () =>
    (props.entries ?? []).find((entry) => entry.entry === props.request.replace) ?? null;
  const replacedLabel = () => replacedEntry()?.label ?? props.request.label;
  const replacedName = () => replacedEntry()?.name ?? props.request.name;
  const saved = () => props.request.saved === true;
  const declined = () => props.request.declined === true;
  const expired = () => props.request.expired === true;
  const granted = () => props.request.granted_entry != null;
  const waiting = () => !saved() && !declined() && !expired() && !granted();
  // A value of spaces may be a real secret, so the page does not trim it; it
  // only refuses to send nothing.
  const blank = () => value() === "";
  const canGrant = () => selected() !== null && !props.pending && waiting();
  // A Card with no saved entry has only the filling path. A replacing Card
  // keeps both: the User may still answer by granting a saved entry, or fill
  // a new value to replace the one the Bot named.
  const activeMode = () => (candidates().length > 0 ? mode() : "new");

  function submitNew(event: SubmitEvent): void {
    event.preventDefault();
    if (props.pending || !waiting()) return;
    if (structured()) {
      const current = schema();
      if (!current) return;
      const found = vaultValidationErrors(current, values(), secrets());
      if (Object.keys(found).length > 0) {
        setErrors(found);
        return;
      }
      setErrors({});
      // A field the User emptied is absent rather than sent as an empty
      // value: the Space refuses a public value of "" and would reject the
      // whole answer over an optional choice the User cleared.
      const submitted = vaultSecretValues(current, secrets());
      const publicValues = vaultPublicValues(current, values());
      // The field clears as soon as the value leaves, so nothing on this page
      // holds it again: the Space seals the only copy it gets.
      setSecrets({});
      props.onSave(props.request, {
        secrets: submitted,
        values: publicValues,
        ephemeral: replacing() ? false : !saveToVault(),
      });
      return;
    }
    const typed = value();
    if (typed === "") return;
    setValue("");
    props.onSave(props.request, {
      value: typed,
      ephemeral: replacing() ? false : !saveToVault(),
    });
  }

  function submitExisting(event: SubmitEvent): void {
    event.preventDefault();
    const entry = selected();
    if (entry === null || !canGrant()) return;
    props.onGrant(props.request, entry, persistent());
  }

  function updateValues(next: Record<string, unknown>, nextSecrets: Record<string, string>): void {
    setValues(next);
    setSecrets(nextSecrets);
    if (Object.keys(errors()).length > 0) setErrors({});
  }

  return (
    <article
      class="approval credential"
      aria-live="polite"
      data-request={props.request.request}
      tabindex={-1}
    >
      {/* The card shares the Approval Card's shell and head: the Bot that
          asks, the entry's name as the title, and the line that says what is
          wanted. In a Group every request can come from another Bot, so the
          head names the one this Card belongs to. */}
      <header class="approval__head">
        <BotAvatar
          name={props.botName}
          shape={props.botPicture?.shape}
          colour={props.botPicture?.colour}
          value={props.botPicture?.value ?? undefined}
          size="sm"
        />
        <div class="approval__head-text">
          <h2>{props.request.label}</h2>
          <p class="approval__source">
            {props.botName} {t("chat.credential.heading")}
          </p>
        </div>
      </header>
      <p class="credential__purpose">{props.request.purpose}</p>
      <p class="credential__entry">
        <span>{t("chat.credential.entry")}</span>
        <code class="mono">{props.request.name}</code>
      </p>
      <Show when={templateLabel()}>
        {(label) => (
          <p class="credential__template">{t("chat.credential.template", { name: label() })}</p>
        )}
      </Show>
      <Show when={waiting() && replacing() && activeMode() === "new"}>
        <p class="credential__replace">
          {t("chat.credential.replace", {
            label: replacedLabel(),
            name: replacedName(),
            bot: props.botName,
          })}
        </p>
      </Show>
      <Show
        when={waiting()}
        fallback={
          <p
            class={`approval__outcome ${declined() && !expired() ? "approval__outcome--denied" : ""} ${expired() ? "approval__outcome--expired" : ""}`}
            role="status"
          >
            <Icon name={expired() ? "clock" : declined() ? "x" : "check"} size="sm" />
            {expired()
              ? t("chat.credential.expired")
              : granted()
                ? t("chat.credential.granted")
                : saved()
                  ? t("chat.credential.saved")
                  : t("chat.credential.declined")}
          </p>
        }
      >
        <Show
          when={!props.readOnly}
          fallback={
            <p class="approval__reason" role="status">
              {t("roster.noLongerAvailable")}
            </p>
          }
        >
          <Show when={candidates().length > 0}>
            <fieldset class="credential__modes" aria-label={t("chat.credential.choose")}>
              <button
                class={`tab-pill${activeMode() === "new" ? " is-active" : ""}`}
                type="button"
                aria-pressed={activeMode() === "new" ? "true" : "false"}
                onClick={() => setMode("new")}
              >
                {t("chat.credential.tab.new")}
              </button>
              <button
                class={`tab-pill${activeMode() === "existing" ? " is-active" : ""}`}
                type="button"
                aria-pressed={activeMode() === "existing" ? "true" : "false"}
                onClick={() => setMode("existing")}
              >
                {t("chat.credential.tab.existing")}
              </button>
            </fieldset>
          </Show>
          <Show when={activeMode() === "new"}>
            <p class="credential__warning">
              {replacing() || saveToVault()
                ? t("chat.credential.warning", { name: props.botName })
                : t("chat.credential.ephemeral")}
            </p>
            <form class="credential__form" onSubmit={submitNew}>
              <Show
                when={schema()}
                fallback={
                  <label class="field">
                    <span class="field__label">{t("chat.credential.value")}</span>
                    <input
                      class="input"
                      name="vault_value"
                      type="password"
                      autocomplete="off"
                      spellcheck={false}
                      disabled={props.pending}
                      value={value()}
                      onInput={(event) => setValue(event.currentTarget.value)}
                    />
                  </label>
                }
              >
                {(current) => (
                  <VaultFieldForm
                    schema={current()}
                    values={values()}
                    secrets={secrets()}
                    errors={errors()}
                    disabled={props.pending}
                    idPrefix={`credential-${props.request.request}`}
                    onChange={updateValues}
                  />
                )}
              </Show>
              <Show when={!replacing()}>
                <label class="check">
                  <input
                    type="checkbox"
                    name="vault_save"
                    checked={saveToVault()}
                    disabled={props.pending}
                    onChange={(event) => setSaveToVault(event.currentTarget.checked)}
                  />
                  <span>{t("chat.credential.save")}</span>
                </label>
              </Show>
              <div class="approval__actions">
                <button
                  class="btn btn--primary"
                  type="submit"
                  disabled={props.pending || (!structured() && blank())}
                >
                  {replacing()
                    ? t("chat.credential.replace.action")
                    : t("chat.credential.saveAndContinue")}
                </button>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.pending || !waiting()}
                  onClick={() => props.onDecline(props.request)}
                >
                  {t("chat.credential.notNow")}
                </button>
              </div>
            </form>
          </Show>
          <Show when={activeMode() === "existing" && candidates().length > 0}>
            <form class="credential__form" onSubmit={submitExisting}>
              <fieldset class="credential__entries">
                <legend class="field__label">{t("chat.credential.choose")}</legend>
                <For each={candidates()}>
                  {(entry) => (
                    <label class="check credential__entry-option">
                      <input
                        type="radio"
                        name="vault_entry"
                        value={entry.entry}
                        checked={selected() === entry.entry}
                        disabled={props.pending}
                        onChange={() => setChosen(entry.entry)}
                      />
                      <span class="credential__entry-text">
                        <span class="credential__entry-label">{entry.label}</span>
                        <span class="credential__entry-meta">
                          {vaultTemplateLabel(entry.template) ?? t("vault.kind.secret")} ·{" "}
                          <code class="mono">{entry.name}</code>
                        </span>
                      </span>
                    </label>
                  )}
                </For>
              </fieldset>
              <fieldset class="credential__entries">
                <legend class="field__label">{t("chat.credential.grant.duration")}</legend>
                <label class="check">
                  <input
                    type="radio"
                    name="vault_grant"
                    checked={!persistent()}
                    disabled={props.pending}
                    onChange={() => setPersistent(false)}
                  />
                  <span>{t("chat.credential.grant.once")}</span>
                </label>
                <label class="check">
                  <input
                    type="radio"
                    name="vault_grant"
                    checked={persistent()}
                    disabled={props.pending}
                    onChange={() => setPersistent(true)}
                  />
                  <span>{t("chat.credential.grant.persistent", { name: props.botName })}</span>
                </label>
              </fieldset>
              <p class="credential__warning">{t("chat.credential.reuse")}</p>
              <div class="approval__actions">
                <button class="btn btn--primary" type="submit" disabled={!canGrant()}>
                  {t("chat.credential.grantAndContinue")}
                </button>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.pending || !waiting()}
                  onClick={() => props.onDecline(props.request)}
                >
                  {t("chat.credential.notNow")}
                </button>
              </div>
            </form>
          </Show>
        </Show>
      </Show>
    </article>
  );
}
