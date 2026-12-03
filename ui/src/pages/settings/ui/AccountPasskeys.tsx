import { createSignal, For, onSettled, Show } from "solid-js";
import type { ApiError } from "@/shared/api";
import { ApiError as ApiFailure, api } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { createPasskey, passkeySupported } from "@/shared/lib/webauthn";
import InlineConfirm from "./InlineConfirm";
import type { createAccountSectionState } from "./settings/sectionState";

// The Account section's passkeys. A Space that answers on no public HTTPS
// origin offers none, and the list answers empty; the button then explains
// why instead of asking the browser for a ceremony it cannot run.
export default function AccountPasskeys(props: {
  state: ReturnType<typeof createAccountSectionState>;
}) {
  const { armedPasskeyRemove, setArmedPasskeyRemove } = props.state;
  const [keys, setKeys] = createSignal<Awaited<ReturnType<typeof api.passkeys>> | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // A list that could not be read is a note beside the empty list, not an
  // alert: nothing the User did failed.
  const [loadFailed, setLoadFailed] = createSignal(false);
  const [status, setStatus] = createSignal<string | null>(null);

  const supported = () => passkeySupported();

  async function load() {
    try {
      setKeys(await api.passkeys());
      setLoadFailed(false);
    } catch (reason) {
      // A Space that offers no passkey answers not_found, and the list is
      // simply empty; a list that cannot be read says so.
      const missing = reason instanceof ApiFailure && reason.code === "not_found";
      setKeys([]);
      setLoadFailed(!missing);
    }
  }

  onSettled(() => {
    void load();
  });

  async function add() {
    if (busy()) return;
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      const started = await api.passkeyRegisterStart();
      const credential = await createPasskey(started.options);
      if (credential === null) return;
      await api.passkeyRegisterFinish(started.challenge, credential);
      setStatus(t("settings.account.passkeys.added"));
      await load();
    } catch (reason) {
      setError(message(reason));
    } finally {
      setBusy(false);
    }
  }

  async function remove(id: string) {
    if (busy()) return;
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      await api.removePasskey(id);
      setArmedPasskeyRemove(null);
      setStatus(t("settings.account.passkeys.removed"));
      await load();
    } catch (reason) {
      setError(message(reason));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section class="panel">
      <div class="panel__head">
        <h3 class="panel__title">{t("settings.account.passkeys")}</h3>
        <button class="btn" type="button" disabled={busy() || !supported()} onClick={add}>
          {t("settings.account.passkeys.add")}
        </button>
      </div>
      <p class="panel__note">{t("settings.account.passkeys.note")}</p>
      <Show when={!supported()}>
        <p class="panel__note">{t("settings.account.passkeys.unsupported")}</p>
      </Show>
      <Show when={status()}>{(text) => <p class="field__hint">{text()}</p>}</Show>
      <Show when={loadFailed()}>
        <p class="panel__note">{t("settings.account.passkeys.unreadable")}</p>
      </Show>
      <Show when={error()}>
        {(text) => (
          <p class="form__error" role="alert">
            {text()}
          </p>
        )}
      </Show>
      <Show when={keys()} fallback={<p class="rows__empty">{t("common.loading")}</p>}>
        {(list) => (
          <Show
            when={list().length > 0}
            fallback={<p class="rows__empty">{t("settings.account.passkeys.empty")}</p>}
          >
            <div class="rows">
              <For each={list()}>
                {(key) => (
                  <div class="row">
                    <span class="row__text">
                      <span class="row__name">{t("settings.account.passkeys.one")}</span>
                      <span class="row__meta">
                        {t("settings.account.passkeys.addedAt", {
                          time: new Date(key.createdAt / 1000).toLocaleString(locale()),
                        })}
                      </span>
                    </span>
                    <InlineConfirm
                      armed={armedPasskeyRemove() === key.id}
                      label={t("settings.account.passkeys.remove")}
                      confirmLabel={t("settings.account.passkeys.remove.confirm")}
                      hint={t("settings.account.passkeys.remove.hint")}
                      disabled={busy()}
                      onArm={() => setArmedPasskeyRemove(key.id)}
                      onCancel={() => setArmedPasskeyRemove(null)}
                      onConfirm={() => remove(key.id)}
                    />
                  </div>
                )}
              </For>
            </div>
          </Show>
        )}
      </Show>
    </section>
  );
}

function message(reason: unknown): string {
  if (reason instanceof Error && "code" in reason) {
    const code = (reason as ApiError).code;
    if (code === "conflict") return t("settings.account.passkeys.taken");
    if (code === "not_found") return t("settings.account.passkeys.unavailable");
  }
  if (reason instanceof DOMException && reason.name === "NotAllowedError") {
    return t("settings.account.passkeys.cancelled");
  }

  return t("settings.account.passkeys.failed");
}
