import { createEffect, createMemo, createSignal, For, Show, untrack } from "solid-js";
import type { VaultEntry, VaultRequest } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { CredentialSubmission } from "@/shared/lib/vault";
import {
  hasStrongReuseMatch,
  vaultDefaults,
  vaultEntryPreview,
  vaultPublicValues,
  vaultReuseCandidates,
  vaultSecretValues,
  vaultTemplateLabel,
  vaultValidationErrors,
} from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import TabBar from "@/shared/ui/TabBar";
import VaultFieldForm, { VaultSecretInput } from "@/shared/ui/VaultFieldForm";

interface CredentialCardProps {
  request: VaultRequest;
  botName: string;
  // In a Group or multi-Bot surface, each request can come from another Bot,
  // so the compact Card names the requesting Bot in its subtitle.
  group?: boolean;
  // The User's saved entries: the dialog offers the compatible ones that may
  // answer a request instead of asking for a new value.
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
  // When provided (e.g. by MessageTimeline), the parent owns the open
  // CredentialDialog outside split `<For>` lists so moving a waiting card
  // chronologically never unmounts an open modal mid-typing.
  onOpen?: (trigger: HTMLButtonElement | undefined) => void;
  // Tracks whether the User answered this request one-off when the dialog is
  // hosted by the parent.
  submittedEphemeral?: boolean;
}

export interface CredentialDialogProps {
  request: VaultRequest;
  botName: string;
  entries?: VaultEntry[];
  pending: boolean;
  readOnly?: boolean;
  restoreFocus?: () => HTMLElement | undefined;
  onClose: () => void;
  onSave: (request: VaultRequest, submission: CredentialSubmission) => void;
  onGrant: (request: VaultRequest, entry: string, persistent: boolean) => void;
  onDecline: (request: VaultRequest) => void;
  // Called when an in-flight submit finishes without settling the request so a
  // parent-held one-off badge resets cleanly.
  onSubmitReset?: (requestId: string) => void;
}

type CredentialMode = "new" | "existing";

function isRequestWaiting(request: VaultRequest): boolean {
  return (
    request.saved !== true &&
    request.declined !== true &&
    request.expired !== true &&
    request.granted_entry == null
  );
}

// Focused secure-form dialog for answering one Credential request. Mounted
// either inside a standalone CredentialCard or once at the timeline level so
// stream updates never unmount an open form mid-typing.
export function CredentialDialog(props: CredentialDialogProps) {
  const schema = () => props.request.schema ?? null;
  const structured = () => schema() !== null;
  const ephemeralOnly = () => props.request.ephemeral_only === true;
  const waiting = () => isRequestWaiting(props.request);
  const candidates = createMemo(() => vaultReuseCandidates(props.entries ?? [], props.request));
  const strongMatch = createMemo(() => hasStrongReuseMatch(props.entries ?? [], props.request));

  const [mode, setMode] = createSignal<CredentialMode>(
    untrack(() => (strongMatch() ? "existing" : "new")),
  );
  const [values, setValues] = createSignal<Record<string, unknown>>(
    untrack(() => vaultDefaults(props.request.schema, props.request.defaults)),
  );
  const [secrets, setSecrets] = createSignal<Record<string, string>>({});
  const [errors, setErrors] = createSignal<Record<string, string>>({});
  const [value, setValue] = createSignal("");
  const [saveToVault, setSaveToVault] = createSignal(untrack(() => !ephemeralOnly()));
  const [chosen, setChosen] = createSignal<string | null>(null);
  const [persistent, setPersistent] = createSignal(false);

  let dialogPanel: HTMLDivElement | undefined;

  // The chosen entry, or the best compatible match until the User picks
  // another one. The dialog does not copy the choice into state when entries
  // arrive later.
  const selected = () => chosen() ?? candidates()[0]?.entry ?? null;
  const templateLabel = () => vaultTemplateLabel(props.request.template);
  // A replacing request updates one entry the User already holds: the entry's
  // current Bots keep their access and the requesting Bot joins them.
  const replacing = () => !ephemeralOnly() && props.request.replace != null;
  const replacedEntry = () =>
    (props.entries ?? []).find((entry) => entry.entry === props.request.replace) ?? null;
  const replacedLabel = () => replacedEntry()?.label ?? props.request.label;
  const replacedName = () => replacedEntry()?.name ?? props.request.name;
  // A value of spaces may be a real secret, so the form does not trim it; it
  // only refuses to send nothing.
  const blank = () => value() === "";
  const canGrant = () => selected() !== null && !props.pending && waiting();
  // One-off requests and requests with no compatible saved entries have only
  // the filling path.
  const activeMode = () => (!ephemeralOnly() && candidates().length > 0 ? mode() : "new");
  // Consumer templates (login, contact) and one-off forms hide internal Vault
  // slugs; technical credentials (SSH, database, API keys, custom) keep one
  // quiet reference line in the dialog.
  const showTechnicalMeta = () =>
    !ephemeralOnly() && props.request.template !== "login" && props.request.template !== "contact";

  function clearDraftSecrets(): void {
    setSecrets({});
    setValue("");
    setErrors({});
  }

  function closeModal(): void {
    clearDraftSecrets();
    props.onClose();
  }

  // Close and scrub whenever the request leaves the waiting state, becomes
  // read-only, or finishes an in-flight command without settling (so the
  // Chat's error banner is immediately visible behind the dialog).
  let wasPending = untrack(() => props.pending);
  createEffect(
    () => [waiting(), props.pending, props.readOnly === true] as const,
    ([isWaiting, pending, readOnly]) => {
      if (!isWaiting || readOnly) {
        clearDraftSecrets();
        wasPending = false;
        props.onClose();
        return;
      }
      if (wasPending && !pending) {
        clearDraftSecrets();
        props.onSubmitReset?.(props.request.request);
        props.onClose();
      }
      wasPending = pending;
    },
  );

  function findInitialFocus(): HTMLElement | undefined {
    const body = dialogPanel?.querySelector(".dialog__body");
    if (!body) return undefined;
    if (activeMode() === "existing") {
      return (
        body.querySelector<HTMLElement>('input[name="vault_entry"]:checked:not(:disabled)') ??
        body.querySelector<HTMLElement>('input[name="vault_entry"]:not(:disabled)') ??
        undefined
      );
    }
    const controls = Array.from(
      body.querySelectorAll<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(
        'input:not([type="checkbox"]):not([type="radio"]):not([type="file"]):not([type="hidden"]):not(:disabled), textarea:not(:disabled), select:not(:disabled)',
      ),
    );
    return controls.find((control) => control.value === "") ?? controls[0];
  }

  function submitNew(event: SubmitEvent): void {
    event.preventDefault();
    if (props.pending || !waiting()) return;
    const isEphemeral = ephemeralOnly() || (!replacing() && !saveToVault());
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
      // Clear secrets immediately as they leave the dialog so nothing on this
      // page holds a copy.
      setSecrets({});
      props.onSave(props.request, {
        secrets: submitted,
        values: publicValues,
        ephemeral: isEphemeral,
      });
      return;
    }
    const typed = value();
    if (typed === "") return;
    setValue("");
    props.onSave(props.request, {
      value: typed,
      ephemeral: isEphemeral,
    });
  }

  function submitExisting(event: SubmitEvent): void {
    event.preventDefault();
    const entry = selected();
    if (ephemeralOnly() || entry === null || !canGrant()) return;
    props.onGrant(props.request, entry, persistent());
  }

  function submitForm(event: SubmitEvent): void {
    if (activeMode() === "existing") {
      submitExisting(event);
    } else {
      submitNew(event);
    }
  }

  function declineFromModal(): void {
    if (props.pending || !waiting()) return;
    clearDraftSecrets();
    props.onDecline(props.request);
  }

  function updateValues(next: Record<string, unknown>, nextSecrets: Record<string, string>): void {
    setValues(next);
    setSecrets(nextSecrets);
    if (Object.keys(errors()).length > 0) setErrors({});
  }

  const confirmLabel = () => {
    if (activeMode() === "existing") return t("chat.credential.grantAndContinue");
    if (replacing()) return t("chat.credential.replace.action");
    if (ephemeralOnly() || !saveToVault()) return t("chat.credential.submit");
    return t("chat.credential.saveAndContinue");
  };

  const confirmDisabled = () => {
    if (activeMode() === "existing") return !canGrant();
    return props.pending || !waiting() || (!structured() && blank());
  };

  const legacyInputId = () => `credential-${props.request.request}-value`;

  return (
    <DialogShell
      title={props.request.label}
      closeLabel={t("common.close")}
      size="sm"
      class="credential-dialog"
      bodyClass="credential-dialog__body"
      inertSiblings={true}
      busy={props.pending}
      panelRef={(element) => {
        dialogPanel = element;
      }}
      initialFocus={findInitialFocus}
      restoreFocus={props.restoreFocus}
      onClose={closeModal}
      onSubmit={submitForm}
      footer={{
        cancel: {
          label: t("chat.credential.notNow"),
          onClick: declineFromModal,
          disabled: props.pending || !waiting(),
        },
        confirm: {
          label: confirmLabel(),
          disabled: confirmDisabled(),
        },
      }}
    >
      <Show when={props.request.purpose}>
        <p class="credential__purpose">{props.request.purpose}</p>
      </Show>
      <Show when={showTechnicalMeta()}>
        <p class="credential__entry">
          <span>{templateLabel() ?? t("chat.credential.entry")}</span>
          <span aria-hidden="true">·</span>
          <code class="mono">{props.request.name}</code>
        </p>
      </Show>
      <Show when={!ephemeralOnly() && candidates().length > 0}>
        <TabBar class="credential__modes" label={t("chat.credential.choose")}>
          <button
            class="tab-pill"
            type="button"
            role="tab"
            aria-selected={activeMode() === "new" ? "true" : "false"}
            onClick={() => setMode("new")}
          >
            {t("chat.credential.tab.new")}
          </button>
          <button
            class="tab-pill"
            type="button"
            role="tab"
            aria-selected={activeMode() === "existing" ? "true" : "false"}
            onClick={() => setMode("existing")}
          >
            {t("chat.credential.tab.existing")}
          </button>
        </TabBar>
      </Show>
      <Show when={activeMode() === "new"}>
        <Show when={replacing()}>
          <p class="credential__replace">
            {t("chat.credential.replace", {
              label: replacedLabel(),
              name: replacedName(),
              bot: props.botName,
            })}
          </p>
        </Show>
        <Show
          when={schema()}
          fallback={
            <div class="field vault-field">
              <label class="field__label" for={legacyInputId()}>
                <span class="vault-field__title">{t("chat.credential.value")}</span>
                <span class="vault-field__seal" title={t("vault.field.secretTitle")}>
                  <Icon name="lock" size="sm" />
                  <span class="vault-field__sr">{t("vault.field.secretTitle")}</span>
                </span>
              </label>
              <VaultSecretInput
                id={legacyInputId()}
                name="vault_value"
                title={t("chat.credential.value")}
                value={value()}
                disabled={props.pending}
                onInput={(event) => setValue(event.currentTarget.value)}
              />
            </div>
          }
        >
          {(current) => (
            <VaultFieldForm
              schema={current()}
              values={values()}
              secrets={secrets()}
              errors={errors()}
              disabled={props.pending}
              canReveal={true}
              idPrefix={`credential-${props.request.request}`}
              onChange={updateValues}
            />
          )}
        </Show>
        <Show when={!replacing() && !ephemeralOnly()}>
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
        <p class="credential__warning">
          {!ephemeralOnly() && (replacing() || saveToVault())
            ? t("chat.credential.warning", { name: props.botName })
            : t("chat.credential.ephemeral")}
        </p>
      </Show>
      <Show when={activeMode() === "existing" && !ephemeralOnly() && candidates().length > 0}>
        <fieldset class="credential__entries">
          <legend class="field__label">{t("chat.credential.choose")}</legend>
          <For each={candidates()}>
            {(entry) => {
              const preview = () => vaultEntryPreview(entry);
              return (
                <label class="radio credential__entry-option">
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
                      <Show
                        when={preview()}
                        fallback={
                          <>
                            {vaultTemplateLabel(entry.template) ?? t("vault.kind.secret")} ·{" "}
                            <code class="mono">{entry.name}</code>
                          </>
                        }
                      >
                        {(text) => text()}
                      </Show>
                    </span>
                  </span>
                </label>
              );
            }}
          </For>
        </fieldset>
        <fieldset class="credential__entries">
          <legend class="field__label">{t("chat.credential.grant.duration")}</legend>
          <label class="radio">
            <input
              type="radio"
              name="vault_grant"
              checked={!persistent()}
              disabled={props.pending}
              onChange={() => setPersistent(false)}
            />
            <span>{t("chat.credential.grant.once")}</span>
          </label>
          <label class="radio">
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
      </Show>
    </DialogShell>
  );
}

// One secure form request a Bot waits for in the conversation stream. The
// stream renders a compact single-row Card so multi-step sign-in and one-time
// code flows stay readable in chronological order; clicking Open opens the
// focused secure form dialog where secrets are entered, revealed if needed,
// and cleared immediately on submit or close.
export default function CredentialCard(props: CredentialCardProps) {
  const ephemeralOnly = () => props.request.ephemeral_only === true;
  const [open, setOpen] = createSignal(false);
  const [localSubmittedEphemeral, setLocalSubmittedEphemeral] = createSignal(false);

  let cardEl: HTMLElement | undefined;
  let openTrigger: HTMLButtonElement | undefined;

  const saved = () => props.request.saved === true;
  const declined = () => props.request.declined === true;
  const expired = () => props.request.expired === true;
  const granted = () => props.request.granted_entry != null;
  const waiting = () => isRequestWaiting(props.request);
  const submittedEphemeral = () => props.submittedEphemeral === true || localSubmittedEphemeral();

  function openModal(): void {
    if (!waiting() || props.readOnly) return;
    if (props.onOpen) {
      props.onOpen(openTrigger);
      return;
    }
    setOpen(true);
  }

  function handleSave(request: VaultRequest, submission: CredentialSubmission): void {
    setLocalSubmittedEphemeral(submission.ephemeral);
    props.onSave(request, submission);
  }

  const cardSubtitle = () => {
    const base = ephemeralOnly()
      ? waiting()
        ? t("chat.credential.card.formOpen")
        : t("chat.credential.card.formDone")
      : waiting()
        ? t("chat.credential.card.vaultOpen")
        : t("chat.credential.card.vaultDone");
    return props.group ? `${props.botName} · ${base}` : base;
  };

  const outcomeLabel = () => {
    if (expired()) return t("chat.credential.expired");
    if (granted()) return t("chat.credential.granted");
    if (saved()) {
      return ephemeralOnly() || submittedEphemeral()
        ? t("chat.credential.submitted")
        : t("chat.credential.saved");
    }
    return t("chat.credential.declined");
  };

  const outcomeClass = () => {
    if (expired()) return "credential__status credential__status--expired";
    if (declined()) return "credential__status credential__status--denied";
    return "credential__status credential__status--done";
  };

  return (
    <>
      <article
        ref={cardEl}
        class="approval credential"
        aria-live="polite"
        data-request={props.request.request}
        tabindex={-1}
      >
        <div class="credential__row">
          <div class="credential__icon" aria-hidden="true">
            <Icon name={ephemeralOnly() ? "lock" : "key"} size="md" />
          </div>
          <div class="credential__summary">
            <h2 class="credential__title">{props.request.label}</h2>
            <p class="credential__meta">{cardSubtitle()}</p>
          </div>
          <div class="credential__trailing">
            <Show
              when={waiting()}
              fallback={
                <span class={outcomeClass()} role="status">
                  <Icon name={expired() ? "clock" : declined() ? "x" : "check"} size="sm" />
                  <span>{outcomeLabel()}</span>
                </span>
              }
            >
              <Show
                when={!props.readOnly}
                fallback={
                  <span class="credential__status credential__status--expired" role="status">
                    {t("roster.noLongerAvailable")}
                  </span>
                }
              >
                <Button
                  ref={(element) => {
                    openTrigger = element;
                  }}
                  variant="primary"
                  size="sm"
                  ariaLabel={t("chat.credential.openFor", { label: props.request.label })}
                  disabled={props.pending}
                  onClick={openModal}
                >
                  {t("chat.credential.open")}
                </Button>
              </Show>
            </Show>
          </div>
        </div>
        {/* A revoked Chat cannot open the modal, so keep the Bot's purpose visible
            on the card itself. */}
        <Show when={waiting() && props.readOnly && props.request.purpose}>
          <p class="credential__purpose credential__purpose--card">{props.request.purpose}</p>
        </Show>
      </article>

      <Show when={!props.onOpen && open()}>
        <CredentialDialog
          request={props.request}
          botName={props.botName}
          entries={props.entries}
          pending={props.pending}
          readOnly={props.readOnly}
          restoreFocus={() => (openTrigger?.isConnected ? openTrigger : cardEl)}
          onClose={() => setOpen(false)}
          onSave={handleSave}
          onGrant={props.onGrant}
          onDecline={props.onDecline}
          onSubmitReset={() => setLocalSubmittedEphemeral(false)}
        />
      </Show>
    </>
  );
}
