import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import VaultFieldForm, { VaultSecretInput } from "@/entities/vault";
import type { BotPicture, VaultEntry, VaultRequest } from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import type { CredentialActionOutcome, CredentialSubmission } from "@/shared/lib/vault";
import {
  credentialDialogSchema,
  hasStrongReuseMatch,
  isCardExpired,
  isSecretField,
  vaultDefaults,
  vaultEntryPreview,
  vaultHasMissingRequired,
  vaultPublicValues,
  vaultRequestTarget,
  vaultReuseCandidates,
  vaultSecretValues,
  vaultTemplateLabel,
  vaultValidationErrors,
} from "@/shared/lib/vault";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
// The Card and its dialog draw their credential styles from the Answer Cards'
// shared sheet, so the dialog is complete wherever it is mounted alone.
import "./ApprovalCard.css";

interface CredentialCardProps {
  request: VaultRequest;
  botName: string;
  // The same picture the Chat header and Approval Cards draw, so the dialog
  // shows the Bot that asks exactly as the stream does.
  botPicture?: BotPicture | null;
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
  onSave: (request: VaultRequest, submission: CredentialSubmission) => CredentialActionOutcome;
  // Answers the request with a saved entry, for this Run or from now on.
  onGrant: (request: VaultRequest, entry: string, persistent: boolean) => CredentialActionOutcome;
  // Answers that the User does not want to provide the entry now.
  onDecline: (request: VaultRequest) => CredentialActionOutcome;
  // A retained Chat whose Bot is no longer available shows details only.
  readOnly?: boolean;
  // The connection is offline: controls stay visible but cannot answer.
  offline?: boolean;
  // When provided (e.g. by MessageTimeline), the parent owns the open
  // CredentialDialog outside split `<For>` lists so moving a waiting card
  // chronologically never unmounts an open modal mid-typing.
  onOpen?: (trigger: HTMLButtonElement | undefined) => void;
  // Shows a quiet Decline beside Open for surfaces that answer without opening
  // the dialog. Defaults off, so the chat stream keeps its single Open control.
  showInlineDecline?: boolean;
  onTakeOver?: () => void;
}

export interface CredentialDialogProps {
  request: VaultRequest;
  botName: string;
  // The same picture the Chat header and Approval Cards draw, so the dialog
  // shows the Bot that asks exactly as the stream does.
  botPicture?: BotPicture | null;
  entries?: VaultEntry[];
  pending: boolean;
  readOnly?: boolean;
  offline?: boolean;
  // The host temporarily cannot confirm this request (for example a mute
  // table recovery made its item unknown). Keep the editing context and its
  // focus, but pause submit and decline until the item is confirmed again.
  paused?: boolean;
  restoreFocus?: () => HTMLElement | undefined;
  onTakeOver?: () => void;
  onClose: () => void;
  onSave: (request: VaultRequest, submission: CredentialSubmission) => CredentialActionOutcome;
  onGrant: (request: VaultRequest, entry: string, persistent: boolean) => CredentialActionOutcome;
  onDecline: (request: VaultRequest) => CredentialActionOutcome;
}

type CredentialMode = "new" | "existing";
type CredentialFieldState = "secretOnly" | "mixed" | "publicOnly";

function isRequestWaiting(request: VaultRequest): boolean {
  return (
    request.saved !== true &&
    request.declined !== true &&
    request.expired !== true &&
    request.granted_entry == null
  );
}

// Merges non-blank readable values from request defaults and a replaced entry
// so clearing an optional field populated from either emits `null` without a
// blank request default masking a stored value on the replaced entry.
function clearFromBaseline(
  defaults: Record<string, unknown> | null | undefined,
  existing: Record<string, unknown> | null | undefined,
): Record<string, unknown> | undefined {
  const merged: Record<string, unknown> = {};
  for (const source of [defaults, existing]) {
    if (!source) continue;
    for (const [key, value] of Object.entries(source)) {
      if (value === undefined || value === null) continue;
      if (typeof value === "string" && value.trim() === "") continue;
      merged[key] = value;
    }
  }
  return Object.keys(merged).length > 0 ? merged : undefined;
}

// Focused secure-form dialog for answering one Credential request. Mounted
// either inside a standalone CredentialCard or once at the timeline level so
// stream updates never unmount an open form mid-typing.
export function CredentialDialog(props: CredentialDialogProps) {
  const schema = createMemo(() => credentialDialogSchema(props.request));
  const structured = () => schema() !== null;
  const blocked = () => props.pending || props.offline === true;
  const submitBlocked = () => blocked() || props.paused === true;
  const ephemeralOnly = () => props.request.ephemeral_only === true;
  const waiting = () => isRequestWaiting(props.request);
  // A replacing request updates one entry the User already holds: the entry's
  // current Bots keep their access and the requesting Bot joins them.
  const replacing = () => !ephemeralOnly() && props.request.replace != null;
  const replacedEntry = () =>
    (props.entries ?? []).find((entry) => entry.entry === props.request.replace) ?? null;
  const candidates = createMemo(() => vaultReuseCandidates(props.entries ?? [], props.request));
  const strongMatch = createMemo(() => hasStrongReuseMatch(props.entries ?? [], props.request));
  // The site this credential is for, read only from the readable fields the
  // request names. A request that names none shows the Bot and its purpose.
  const target = createMemo(() => {
    const direct = vaultRequestTarget(props.request);
    if (direct !== null) return direct;
    if (!replacing()) return null;
    const entry = replacedEntry();
    if (!entry) return null;
    return vaultRequestTarget({
      ...props.request,
      defaults: { ...(entry.values ?? {}), ...(props.request.defaults ?? {}) },
    });
  });
  const saveHintId = createUniqueId();
  const grantHintId = createUniqueId();

  const [mode, setMode] = createSignal<CredentialMode>(
    untrack(() => (strongMatch() ? "existing" : "new")),
  );
  const [values, setValues] = createSignal<Record<string, unknown>>(
    untrack(() =>
      vaultDefaults(schema(), props.request.defaults, replacing() ? replacedEntry()?.values : null),
    ),
    { ownedWrite: true },
  );
  const [secrets, setSecrets] = createSignal<Record<string, string>>({}, { ownedWrite: true });
  const [errors, setErrors] = createSignal<Record<string, string>>({}, { ownedWrite: true });
  const [submitError, setSubmitError] = createSignal<string | null>(null, { ownedWrite: true });
  const [value, setValue] = createSignal("", { ownedWrite: true });
  const [saveToVault, setSaveToVault] = createSignal(untrack(() => !ephemeralOnly()));
  const [chosen, setChosen] = createSignal<string | null>(null);
  const [persistent, setPersistent] = createSignal(false);

  let dialogPanel: HTMLDivElement | undefined;
  let disposed = false;
  // Every control the form has shown this session, so a field subtree that is
  // unmounted before a mode/schema switch is still scrubbed through its real
  // element reference rather than only through the last mounted panel.
  const seenControls = new Set<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>();
  let panelObserver: MutationObserver | undefined;
  let observedPanel: HTMLDivElement | undefined;
  let panelTrackListener: ((event: Event) => void) | undefined;

  // The chosen entry, or the best compatible match until the User picks
  // another one. The dialog does not copy the choice into state when entries
  // arrive later.
  const selected = () => chosen() ?? candidates()[0]?.entry ?? null;
  const templateLabel = () => vaultTemplateLabel(props.request.template);
  // The card's bottom copy tells the truth about what saving means for this
  // form: all secret fields, a mix of secret and readable fields, or readable
  // details alone. A legacy single value is always a secret.
  const fieldState = (): CredentialFieldState => {
    const current = schema();
    if (!current) return "secretOnly";
    const hasSecret = current.fields.some(isSecretField);
    const hasPublic = current.fields.some((field) => !isSecretField(field));
    if (!hasSecret) return "publicOnly";
    return hasPublic ? "mixed" : "secretOnly";
  };
  const saveLabel = () =>
    fieldState() === "secretOnly" ? t("chat.credential.save") : t("chat.credential.saveReadable");
  const warningText = () => {
    switch (fieldState()) {
      case "secretOnly":
        return t("chat.credential.warning", { name: props.botName });
      case "mixed":
        return t("chat.credential.warning.mixed", { name: props.botName });
      case "publicOnly":
        return t("chat.credential.warning.public", { name: props.botName });
    }
  };
  const ephemeralText = () => {
    switch (fieldState()) {
      case "secretOnly":
        return t("chat.credential.ephemeral");
      case "mixed":
        return t("chat.credential.ephemeral.mixed", { name: props.botName });
      case "publicOnly":
        return t("chat.credential.ephemeral.public", { name: props.botName });
    }
  };
  const replacedLabel = () => replacedEntry()?.label ?? props.request.label;
  const replacedName = () => replacedEntry()?.name ?? props.request.name;
  // A value of spaces may be a real secret, so the form does not trim it; it
  // only refuses to send nothing.
  const blank = () => value() === "";
  const canGrant = () => selected() !== null && !props.pending && waiting();
  // One-off requests and requests with no compatible saved entries have only
  // the filling path.
  const activeMode = () => (!ephemeralOnly() && candidates().length > 0 ? mode() : "new");
  // Consumer templates (login, card, contact) and one-off forms hide internal
  // Vault slugs; technical credentials (SSH, database, API keys, custom) keep
  // one quiet reference line in the dialog.
  const showTechnicalMeta = () =>
    !ephemeralOnly() &&
    props.request.template !== "login" &&
    props.request.template !== "card" &&
    props.request.template !== "contact";

  function scrubControl(control: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement): void {
    if (
      control instanceof HTMLInputElement &&
      (control.type === "checkbox" || control.type === "radio")
    ) {
      control.checked = false;
    } else {
      control.value = "";
      if (control instanceof HTMLInputElement) control.removeAttribute("value");
    }
  }

  function scrubTree(node: Node): void {
    if (!(node instanceof Element)) return;
    if (
      node instanceof HTMLInputElement ||
      node instanceof HTMLTextAreaElement ||
      node instanceof HTMLSelectElement
    ) {
      scrubControl(node);
    }
    for (const control of node.querySelectorAll<
      HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement
    >("input, textarea, select")) {
      scrubControl(control);
    }
  }

  // Scrub the actual form controls before they detach: clearing only the
  // signals can leave the old value on a detached input node that a reference
  // still holds. Seen controls cover subtrees that unmounted earlier.
  function scrubDomControls(): void {
    if (dialogPanel !== undefined) scrubTree(dialogPanel);
    for (const control of seenControls) scrubControl(control);
  }

  function clearDraftSecrets(): void {
    scrubDomControls();
    setValues({});
    setSecrets({});
    setValue("");
    setErrors({});
    setSubmitError(null);
  }

  function closeModal(): void {
    clearDraftSecrets();
    props.onClose();
  }

  // Close and scrub whenever the request leaves the waiting state or becomes
  // read-only. A failed command while the request still waits keeps the form
  // open with its draft and its inline error.
  createEffect(
    () => [waiting(), props.readOnly === true] as const,
    ([isWaiting, readOnly]) => {
      if (!isWaiting || readOnly) {
        clearDraftSecrets();
        props.onClose();
      }
    },
  );
  onCleanup(() => {
    disposed = true;
    scrubDomControls();
    panelObserver?.disconnect();
    panelObserver = undefined;
    if (observedPanel !== undefined && panelTrackListener !== undefined) {
      observedPanel.removeEventListener("input", panelTrackListener, true);
      observedPanel.removeEventListener("change", panelTrackListener, true);
      observedPanel.removeEventListener("focusin", panelTrackListener, true);
    }
    observedPanel = undefined;
    panelTrackListener = undefined;
    setValues({});
    setSecrets({});
    setValue("");
    setErrors({});
    setSubmitError(null);
  });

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

  function focusFirstError(found: Record<string, string>): void {
    const current = schema();
    if (!current) return;
    const key = current.fields.find((field) => found[field.key] !== undefined)?.key;
    if (key === undefined) return;
    const prefix = `credential-${props.request.request}`;
    const controlKey = key === "exp_month" || key === "exp_year" ? "expiry" : key;
    dialogPanel?.querySelector<HTMLElement>(`[name="${prefix}-${controlKey}"]`)?.focus();
  }

  async function runCredentialAction(action: () => CredentialActionOutcome): Promise<void> {
    setSubmitError(null);
    let outcome: unknown;
    try {
      outcome = await action();
    } catch (reason) {
      if (disposed) return;
      outcome = messageFor(reason);
    }
    if (disposed) return;
    if (typeof outcome === "string" && outcome !== "" && waiting() && !props.readOnly) {
      setSubmitError(outcome);
    }
  }

  async function submitNew(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (submitBlocked() || !waiting()) return;
    const isEphemeral = ephemeralOnly() || (!replacing() && !saveToVault());
    if (structured()) {
      const current = schema();
      if (!current) return;
      const found = vaultValidationErrors(current, values(), secrets());
      if (Object.keys(found).length > 0) {
        setSubmitError(null);
        setErrors(found);
        focusFirstError(found);
        return;
      }
      setErrors({});
      // A field the User emptied is absent rather than sent as an empty
      // value: the Space refuses a public value of "" and would reject the
      // whole answer over an optional choice the User cleared.
      const submitted = vaultSecretValues(current, secrets());
      const clearFrom = clearFromBaseline(
        props.request.defaults,
        replacing() ? replacedEntry()?.values : null,
      );
      const publicValues = vaultPublicValues(
        current,
        values(),
        clearFrom ? { clearFrom } : undefined,
      );
      await runCredentialAction(() =>
        props.onSave(props.request, {
          secrets: submitted,
          values: publicValues,
          ephemeral: isEphemeral,
        }),
      );
      return;
    }
    const typed = value();
    if (typed === "") return;
    await runCredentialAction(() =>
      props.onSave(props.request, {
        value: typed,
        ephemeral: isEphemeral,
      }),
    );
  }

  async function submitExisting(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const entry = selected();
    if (submitBlocked() || ephemeralOnly() || entry === null || !canGrant()) return;
    const lasting = persistent();
    await runCredentialAction(() => props.onGrant(props.request, entry, lasting));
  }

  function submitForm(event: SubmitEvent): void {
    if (activeMode() === "existing") {
      void submitExisting(event);
    } else {
      void submitNew(event);
    }
  }

  async function declineFromModal(): Promise<void> {
    if (submitBlocked() || !waiting()) return;
    setSubmitError(null);
    let outcome: unknown;
    try {
      outcome = await props.onDecline(props.request);
    } catch (reason) {
      if (disposed) return;
      outcome = messageFor(reason);
    }
    if (disposed) return;
    if (typeof outcome === "string" && outcome !== "") {
      if (waiting() && !props.readOnly) setSubmitError(outcome);
      return;
    }
    clearDraftSecrets();
    props.onClose();
  }

  function updateValues(next: Record<string, unknown>, nextSecrets: Record<string, string>): void {
    props.onTakeOver?.();
    setValues(next);
    setSecrets(nextSecrets);
    if (Object.keys(errors()).length > 0) setErrors({});
    if (submitError() !== null) setSubmitError(null);
  }

  // The primary action names what it does: the grant's reach for a saved
  // entry, an update for a replacing request, and for a new value whether it
  // is saved or belongs to this Run alone. Nothing here says only "Submit".
  const confirmLabel = () => {
    if (activeMode() === "existing") {
      return persistent()
        ? t("chat.credential.grant.persistent.action")
        : t("chat.credential.grant.once.action");
    }
    if (replacing()) return t("chat.credential.replace.action");
    if (ephemeralOnly() || !saveToVault()) return t("chat.credential.provideOnce");
    return t("chat.credential.saveAndProvide");
  };

  const confirmDisabled = () => {
    if (activeMode() === "existing") return submitBlocked() || !canGrant();
    const current = schema();
    return (
      submitBlocked() ||
      !waiting() ||
      (!structured() || current === null
        ? blank()
        : vaultHasMissingRequired(current, values(), secrets()))
    );
  };

  const legacyInputId = () => `credential-${props.request.request}-value`;

  // The one line that says who asks and for which site: the Bot's name and
  // the site in ink, the verb between them in the reader's language. A request
  // that names no site says only who asks; its purpose follows underneath.
  function requesterLine() {
    const verb =
      props.request.template === "login"
        ? "chat.credential.requester.signIn"
        : "chat.credential.requester.for";
    return (
      <>
        <b>{props.botName}</b>
        <Show when={target()?.host}>
          {(host) => (
            <>
              {" "}
              {t(verb)} <b class="credential__host">{host()}</b>
            </>
          )}
        </Show>
      </>
    );
  }

  const purposeText = () => (props.request.purpose ?? "").trim();
  const showPurpose = () =>
    purposeText() !== "" && purposeText() !== (props.request.label ?? "").trim();

  return (
    <DialogShell
      title={props.request.label}
      closeLabel={t("common.close")}
      size="sm"
      layerClass="credential-layer"
      class="credential-dialog"
      bodyClass="credential-dialog__body"
      inertSiblings={true}
      busy={props.pending && props.offline !== true}
      panelRef={(element) => {
        dialogPanel = element;
        if (observedPanel !== element) {
          panelObserver?.disconnect();
          if (observedPanel !== undefined && panelTrackListener !== undefined) {
            observedPanel.removeEventListener("input", panelTrackListener, true);
            observedPanel.removeEventListener("change", panelTrackListener, true);
            observedPanel.removeEventListener("focusin", panelTrackListener, true);
          }
          observedPanel = element;
          panelObserver = undefined;
          panelTrackListener = undefined;
          if (element !== undefined && typeof MutationObserver !== "undefined") {
            const track = (event: Event) => {
              const target = event.target;
              if (
                target instanceof HTMLInputElement ||
                target instanceof HTMLTextAreaElement ||
                target instanceof HTMLSelectElement
              ) {
                seenControls.add(target);
              }
            };
            panelTrackListener = track;
            element.addEventListener("input", track, true);
            element.addEventListener("change", track, true);
            element.addEventListener("focusin", track, true);
            panelObserver = new MutationObserver((records) => {
              for (const record of records) {
                for (const removed of Array.from(record.removedNodes)) scrubTree(removed);
              }
            });
            panelObserver.observe(element, { childList: true, subtree: true });
          }
        }
      }}
      initialFocus={findInitialFocus}
      restoreFocus={props.restoreFocus}
      onClose={closeModal}
      onSubmit={submitForm}
      customFooter={
        <>
          <Show when={props.paused === true}>
            <p class="credential__warning credential__paused" role="status">
              {t("chat.credential.paused")}
            </p>
          </Show>
          <Show when={submitError()}>
            {(message) => (
              <Banner tone="error" class="credential__submit-error">
                {message()}
              </Banner>
            )}
          </Show>
        </>
      }
      footer={{
        cancel: {
          label: t("chat.credential.decline"),
          onClick: () => void declineFromModal(),
          disabled: submitBlocked() || !waiting(),
        },
        confirm: {
          label: confirmLabel(),
          disabled: confirmDisabled(),
        },
      }}
    >
      {/* Who asks, where the credential goes, and why. The full address
          unfolds from the line that names the site; it stays folded until the
          reader asks, unless the request's host field names another site. */}
      <div class="credential__request">
        <BotAvatar
          name={props.botName}
          picture={props.botPicture}
          size="md"
          showDot={false}
          class="credential__request-avatar"
        />
        <div class="credential__request-head">
          <Show
            when={target()?.url}
            fallback={<p class="credential__requester">{requesterLine()}</p>}
          >
            {(url) => (
              <Disclosure
                class="credential__address"
                summaryClass="credential__requester"
                summary={requesterLine()}
                defaultOpen={target()?.declaredHost != null}
              >
                <p class="credential__address-url">{url()}</p>
                <Show when={target()?.declaredHost}>
                  {(host) => (
                    <p class="credential__address-note" role="note">
                      {t("chat.credential.hostMismatch", { host: host() })}
                    </p>
                  )}
                </Show>
              </Disclosure>
            )}
          </Show>
        </div>
        <Show when={showPurpose()}>
          <p class="credential__purpose">{props.request.purpose}</p>
        </Show>
      </div>
      <Show when={showTechnicalMeta()}>
        <p class="credential__entry">
          <span>{templateLabel() ?? t("chat.credential.entry")}</span>
          <span aria-hidden="true">·</span>
          <code class="mono">{props.request.name}</code>
        </p>
      </Show>
      <Show when={!ephemeralOnly() && candidates().length > 0}>
        {/* One credential form, two ways to fill it: a peer choice, not a
            pair of panels the Reader navigates between. */}
        <SegmentedControl<CredentialMode>
          class="credential__modes"
          label={t("chat.credential.choose")}
          value={activeMode()}
          items={[
            { value: "new", label: t("chat.credential.tab.new") },
            { value: "existing", label: t("chat.credential.tab.existing") },
          ]}
          onChange={(nextMode) => {
            if (nextMode !== activeMode()) scrubDomControls();
            setMode(nextMode);
            setSubmitError(null);
          }}
        />
      </Show>
      <Show when={activeMode() === "new"}>
        {/* The fields the User fills, and the note that names the entry a
            replacing request updates. */}
        <div class="credential__fields">
          <Show when={replacing()}>
            <p class="credential__replace">
              {showTechnicalMeta()
                ? t("chat.credential.replace", {
                    label: replacedLabel(),
                    name: replacedName(),
                    bot: props.botName,
                  })
                : t("chat.credential.replace.consumer", {
                    label: replacedLabel(),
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
                  <span class="vault-field__seal">
                    <Icon name="lock" size="sm" />
                    <span class="sr-only">{t("vault.field.secretTitle")}</span>
                  </span>
                </label>
                <VaultSecretInput
                  id={legacyInputId()}
                  name="vault_value"
                  title={t("chat.credential.value")}
                  value={value()}
                  disabled={blocked()}
                  onInput={(event) => {
                    props.onTakeOver?.();
                    setValue(event.currentTarget.value);
                    if (submitError() !== null) setSubmitError(null);
                  }}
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
                disabled={blocked()}
                canReveal={true}
                idPrefix={`credential-${props.request.request}`}
                onChange={updateValues}
              />
            )}
          </Show>
        </div>
        {/* Saving to the Vault is a choice with a consequence, so the line
            under it says what the current choice means. A replacing request
            and a one-off form have no choice to make and only the note. */}
        <Show
          when={!replacing() && !ephemeralOnly()}
          fallback={
            <p class="credential__warning">{ephemeralOnly() ? ephemeralText() : warningText()}</p>
          }
        >
          <div class="credential__save">
            <Checkbox
              name="vault_save"
              checked={saveToVault()}
              disabled={blocked()}
              ariaDescribedBy={saveHintId}
              onChange={(checked) => {
                setSaveToVault(checked);
                setSubmitError(null);
              }}
            >
              <span>{saveLabel()}</span>
            </Checkbox>
            <p class="credential__warning credential__save-hint" id={saveHintId}>
              {saveToVault() ? warningText() : ephemeralText()}
            </p>
          </div>
        </Show>
      </Show>
      <Show when={activeMode() === "existing" && !ephemeralOnly() && candidates().length > 0}>
        {/* A saved entry: which one, for how long, and what that reach means
            for the entry later. */}
        <div class="credential__grant">
          <fieldset class="credential__entries">
            <legend class="field__label">{t("chat.credential.choose")}</legend>
            <For each={candidates()}>
              {(entry) => {
                const preview = () => vaultEntryPreview(entry);
                return (
                  <Radio
                    class="credential__entry-option"
                    name="vault_entry"
                    value={entry.entry}
                    checked={selected() === entry.entry}
                    disabled={blocked()}
                    onChange={() => {
                      setChosen(entry.entry);
                      setSubmitError(null);
                    }}
                  >
                    <span class="credential__entry-text">
                      <span class="credential__entry-label">
                        {entry.label}{" "}
                        <Show when={entry.template === "card" && isCardExpired(entry.values)}>
                          <Badge tone="danger">{t("vault.card.expired")}</Badge>
                        </Show>
                      </span>
                      <span class="credential__entry-meta">
                        <Show
                          when={preview()}
                          keyed
                          fallback={
                            <>
                              {vaultTemplateLabel(entry.template) ?? t("vault.kind.secret")} ·{" "}
                              <code class="mono">{entry.name}</code>
                            </>
                          }
                        >
                          {(text) => text}
                        </Show>
                      </span>
                    </span>
                  </Radio>
                );
              }}
            </For>
          </fieldset>
          <fieldset class="credential__entries" aria-describedby={grantHintId}>
            <legend class="field__label">{t("chat.credential.grant.duration")}</legend>
            <Radio
              name="vault_grant"
              value="once"
              checked={!persistent()}
              disabled={blocked()}
              onChange={() => {
                setPersistent(false);
                setSubmitError(null);
              }}
            >
              <span>{t("chat.credential.grant.once")}</span>
            </Radio>
            <Radio
              name="vault_grant"
              value="persistent"
              checked={persistent()}
              disabled={blocked()}
              onChange={() => {
                setPersistent(true);
                setSubmitError(null);
              }}
            >
              <span>{t("chat.credential.grant.persistent", { name: props.botName })}</span>
            </Radio>
          </fieldset>
          <p class="credential__warning credential__grant-hint" id={grantHintId}>
            {persistent()
              ? t("chat.credential.grant.persistent.hint", { name: props.botName })
              : t("chat.credential.grant.once.hint")}
          </p>
        </div>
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
  const [declining, setDeclining] = createSignal(false);
  const [declineError, setDeclineError] = createSignal<string | null>(null);

  let cardEl: HTMLElement | undefined;
  let openTrigger: HTMLButtonElement | undefined;

  const saved = () => props.request.saved === true;
  const declined = () => props.request.declined === true;
  const expired = () => props.request.expired === true;
  const granted = () => props.request.granted_entry != null;
  const waiting = () => isRequestWaiting(props.request);
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });
  createEffect(
    () => waiting(),
    (isWaiting) => {
      if (isWaiting) return;
      setDeclining(false);
      setDeclineError(null);
    },
  );
  createEffect(
    () => ({ id: props.request.request, readOnly: props.readOnly === true }),
    ({ id, readOnly }, previous) => {
      if (readOnly || (previous !== undefined && previous.id !== id)) {
        setDeclining(false);
        setDeclineError(null);
      }
    },
  );

  function openModal(): void {
    if (!waiting() || props.readOnly || props.offline === true || props.pending || declining())
      return;
    setDeclineError(null);
    props.onTakeOver?.();
    if (props.onOpen) {
      props.onOpen(openTrigger);
      return;
    }
    setOpen(true);
  }

  async function declineInline(): Promise<void> {
    if (props.pending || props.offline === true || declining() || !waiting() || props.readOnly)
      return;
    setDeclining(true);
    setDeclineError(null);
    const requestId = props.request.request;
    let outcome: unknown;
    try {
      outcome = await props.onDecline(props.request);
    } catch (reason) {
      outcome = messageFor(reason);
    }
    if (disposed || props.readOnly || props.request.request !== requestId || !waiting()) return;
    setDeclineError(typeof outcome === "string" && outcome !== "" ? outcome : null);
    setDeclining(false);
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
    if (declined()) return t("chat.credential.declined");
    if (granted()) {
      return props.request.replace != null && props.request.granted_entry === props.request.replace
        ? t("chat.credential.updated")
        : t("chat.credential.granted");
    }
    if (saved()) {
      return ephemeralOnly() ? t("chat.credential.submitted") : t("chat.credential.provided");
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
        data-wait-card={props.request.request}
        tabindex={-1}
      >
        <div class="credential__row">
          <div class="credential__icon" aria-hidden="true">
            <Icon
              name={
                ephemeralOnly() ? "lock" : props.request.template === "card" ? "credit-card" : "key"
              }
              size="md"
            />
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
                  disabled={props.pending || declining() || props.offline === true}
                  onClick={openModal}
                >
                  {t("chat.credential.open")}
                </Button>
                <Show when={props.showInlineDecline === true}>
                  <Button
                    variant="quiet"
                    size="sm"
                    disabled={props.pending || declining() || props.offline === true}
                    loading={declining() && props.offline !== true}
                    onClick={() => void declineInline()}
                  >
                    {t("chat.credential.decline")}
                  </Button>
                </Show>
              </Show>
            </Show>
          </div>
        </div>
        <Show when={declineError() && waiting() && !props.readOnly}>
          {(said) => (
            <p class="credential__decline-error" role="alert">
              {said()}
            </p>
          )}
        </Show>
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
          botPicture={props.botPicture}
          entries={props.entries}
          pending={props.pending}
          readOnly={props.readOnly}
          offline={props.offline === true}
          restoreFocus={() => (openTrigger?.isConnected ? openTrigger : cardEl)}
          onTakeOver={props.onTakeOver}
          onClose={() => setOpen(false)}
          onSave={props.onSave}
          onGrant={props.onGrant}
          onDecline={props.onDecline}
        />
      </Show>
    </>
  );
}
