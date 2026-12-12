import { createSignal, Show } from "solid-js";
import type { AuthenticatorSetup, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/copyFeedback";
import Icon from "@/shared/ui/Icon";
import QrCode from "./QrCode";

interface AccountAuthenticatorProps {
  userId: string;
  users: User[];
  busy: boolean;
  error: string | null;
  onStart: () => Promise<AuthenticatorSetup | null>;
  onConfirm: (code: string) => Promise<boolean>;
  onRemove: (code: string) => Promise<boolean>;
}

// The Account section's Authenticator row. The directory is authoritative for
// On/Off; the one-time enrollment survives only until it is confirmed or
// dismissed. A wrong code keeps the form open, and a success clears both the
// code and the secret that must never be shown again.
export default function AccountAuthenticator(props: AccountAuthenticatorProps) {
  const [enrollment, setEnrollment] = createSignal<AuthenticatorSetup | null>(null);
  const [removing, setRemoving] = createSignal(false);
  const [code, setCode] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const [status, setStatus] = createSignal<string | null>(null);
  let secretCode: HTMLElement | undefined;
  const copyFeedback = createCopyFeedback({
    resetOnFail: false,
    fallbackElement: () => secretCode,
  });
  let addTrigger: HTMLButtonElement | undefined;
  let removeTrigger: HTMLButtonElement | undefined;
  let confirmInput: HTMLInputElement | undefined;
  let removeInput: HTMLInputElement | undefined;
  let dialog: HTMLElement | null = null;

  const known = () => props.users.some((user) => user.id === props.userId);
  const enabled = () =>
    props.users.find((user) => user.id === props.userId)?.authenticator === true;
  const validCode = () => /^\d{6}$/.test(code());

  function clearDraft() {
    copyFeedback.reset();
    setCode("");
    setError(null);
  }

  function focusCode(input: HTMLInputElement) {
    queueMicrotask(() => {
      if (input.isConnected) input.focus();
    });
  }

  function focusDialogClose() {
    const target = dialog?.isConnected ? dialog.querySelector<HTMLElement>(".dialog__close") : null;
    if (target?.isConnected) target.focus();
  }

  function focusAddTrigger() {
    queueMicrotask(() => {
      if (addTrigger?.isConnected && !addTrigger.disabled) addTrigger.focus();
      else focusDialogClose();
    });
  }

  function focusRemoveTrigger() {
    queueMicrotask(() => {
      if (removeTrigger?.isConnected && !removeTrigger.disabled) removeTrigger.focus();
      else focusDialogClose();
    });
  }

  function focusConfirmInput() {
    queueMicrotask(() => {
      if (confirmInput?.isConnected) confirmInput.focus();
    });
  }

  function focusRemoveInput() {
    queueMicrotask(() => {
      if (removeInput?.isConnected) removeInput.focus();
    });
  }

  async function copySecret() {
    const secret = enrollment()?.secret;
    if (secret === undefined) return;
    await copyFeedback.copy(secret);
  }

  async function start() {
    if (props.busy || !known()) return;
    dialog = addTrigger?.closest<HTMLElement>(".dialog") ?? dialog;
    setStatus(null);
    const answer = await props.onStart();
    if (answer === null) {
      focusAddTrigger();
      return;
    }
    clearDraft();
    setEnrollment(answer);
  }

  function cancelEnrollment() {
    setEnrollment(null);
    clearDraft();
    focusAddTrigger();
  }

  async function confirm() {
    if (props.busy || !validCode()) return;
    setError(null);
    if (!(await props.onConfirm(code()))) {
      setError(props.error ?? t("error.generic"));
      focusConfirmInput();
      return;
    }
    setEnrollment(null);
    clearDraft();
    setStatus(t("settings.account.authenticator.enabled"));
    // A successful enrollment replaces Add with Remove. That row action is the
    // nearest surviving trigger; a removed Account pane falls back to Close.
    queueMicrotask(() => {
      if (removeTrigger?.isConnected && !removeTrigger.disabled) removeTrigger.focus();
      else focusAddTrigger();
    });
  }

  function beginRemove() {
    dialog = removeTrigger?.closest<HTMLElement>(".dialog") ?? dialog;
    clearDraft();
    setStatus(null);
    setRemoving(true);
    focusRemoveInput();
  }

  function cancelRemove() {
    setRemoving(false);
    clearDraft();
    focusRemoveTrigger();
  }

  function closeRemove() {
    setRemoving(false);
    clearDraft();
  }

  async function remove() {
    if (props.busy || !validCode()) return;
    setError(null);
    if (!(await props.onRemove(code()))) {
      setError(props.error ?? t("error.generic"));
      focusRemoveInput();
      return;
    }
    closeRemove();
    setStatus(t("settings.account.authenticator.removed"));
    focusAddTrigger();
  }

  return (
    <Show
      when={enrollment()}
      fallback={
        <div class="settings-account__block">
          <div class="detail-row detail-row--inline">
            <div class="detail-row__head">
              <h3 class="detail-row__label panel__subtitle">
                {t("settings.account.authenticator.title")}
              </h3>
            </div>
            <div class="detail-row__value">
              <Show when={known()} fallback={<p class="rows__empty">{t("common.loading")}</p>}>
                <Show
                  when={enabled()}
                  fallback={
                    <button
                      ref={addTrigger}
                      class="btn btn--quiet"
                      type="button"
                      disabled={props.busy}
                      onClick={() => void start()}
                    >
                      <Icon name="plus" size="sm" />
                      {t("settings.account.authenticator.add")}
                    </button>
                  }
                >
                  <button
                    ref={removeTrigger}
                    class="btn btn--quiet"
                    type="button"
                    disabled={props.busy}
                    onClick={beginRemove}
                  >
                    {t("settings.account.authenticator.remove")}
                  </button>
                </Show>
              </Show>
            </div>
          </div>
          <Show when={removing()}>
            <form
              class="panel__form"
              onKeyDown={(event) => {
                if (event.key !== "Escape") return;
                event.preventDefault();
                event.stopPropagation();
                if (!props.busy) cancelRemove();
              }}
              onSubmit={(event) => {
                event.preventDefault();
                void remove();
              }}
            >
              <label class="field">
                <span class="field__label">{t("settings.account.authenticator.remove.code")}</span>
                <input
                  class="input mono"
                  name="authenticator_remove_code"
                  inputmode="numeric"
                  autocomplete="one-time-code"
                  pattern="[0-9]{6}"
                  maxlength={6}
                  required
                  value={code()}
                  ref={(element) => {
                    removeInput = element;
                    focusCode(element);
                  }}
                  onInput={(event) => {
                    setCode(event.currentTarget.value);
                    setError(null);
                  }}
                />
              </label>
              <Show when={error()}>
                {(message) => (
                  <p class="form__error" role="alert">
                    {message()}
                  </p>
                )}
              </Show>
              <div class="invite__actions">
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.busy}
                  onClick={cancelRemove}
                >
                  {t("common.cancel")}
                </button>
                <button
                  class="btn btn--primary"
                  type="submit"
                  disabled={props.busy || !validCode()}
                >
                  {props.busy ? t("common.working") : t("settings.account.authenticator.confirm")}
                </button>
              </div>
            </form>
          </Show>
          <Show when={status()}>
            {(message) => (
              <p class="panel__note" role="status">
                {message()}
              </p>
            )}
          </Show>
        </div>
      }
    >
      {(setup) => (
        <section
          class="invite settings-account__block"
          aria-label={t("settings.account.authenticator.title")}
        >
          <form
            class="invite__details"
            onKeyDown={(event) => {
              if (event.key !== "Escape") return;
              event.preventDefault();
              event.stopPropagation();
              if (!props.busy) cancelEnrollment();
            }}
            onSubmit={(event) => {
              event.preventDefault();
              void confirm();
            }}
          >
            <p class="panel__note">{t("settings.account.authenticator.setup")}</p>
            <div class="field">
              <span class="field__label">{t("settings.account.authenticator.secret")}</span>
              <div class="invite__actions">
                <code
                  ref={(element) => {
                    secretCode = element;
                  }}
                  class="invite__link mono"
                  tabindex="0"
                >
                  {setup().secret}
                </code>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.busy || copyFeedback.state() === "working"}
                  onClick={() => void copySecret()}
                >
                  <Icon name={copyFeedback.state() === "copied" ? "check" : "copy"} size="sm" />
                  {copyFeedback.state() === "copied"
                    ? t("settings.account.authenticator.copied")
                    : t("settings.account.authenticator.copy")}
                </button>
                <span class="sr-only" role="status" aria-live="polite">
                  {copyFeedback.state() === "copied"
                    ? t("settings.account.authenticator.copied")
                    : ""}
                </span>
              </div>
              <span class="field__hint">{t("settings.account.authenticator.once")}</span>
            </div>
            <Show when={copyFeedback.state() === "failed"}>
              <p class="form__error" role="alert">
                {t("settings.account.authenticator.copy.failed")}
              </p>
            </Show>
            <label class="field">
              <span class="field__label">{t("settings.account.authenticator.confirm.code")}</span>
              <div class="detail-row__form">
                <input
                  class="input mono"
                  name="authenticator_confirm_code"
                  inputmode="numeric"
                  autocomplete="one-time-code"
                  pattern="[0-9]{6}"
                  maxlength={6}
                  required
                  ref={(element) => {
                    confirmInput = element;
                    focusCode(element);
                  }}
                  value={code()}
                  onInput={(event) => {
                    setCode(event.currentTarget.value);
                    setError(null);
                  }}
                />
                <button
                  class="btn btn--primary"
                  type="submit"
                  disabled={props.busy || !validCode()}
                >
                  {props.busy ? t("common.working") : t("settings.account.authenticator.confirm")}
                </button>
              </div>
            </label>
            <Show when={error()}>
              {(message) => (
                <p class="form__error" role="alert">
                  {message()}
                </p>
              )}
            </Show>
            <div class="invite__actions">
              <button
                class="btn btn--quiet"
                type="button"
                disabled={props.busy}
                onClick={cancelEnrollment}
              >
                {t("common.cancel")}
              </button>
            </div>
          </form>
          <QrCode value={setup().uri} label={t("settings.account.authenticator.qr")} />
        </section>
      )}
    </Show>
  );
}
