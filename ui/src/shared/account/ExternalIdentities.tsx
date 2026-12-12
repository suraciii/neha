import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import { ApiError, api, type ExternalProviderView, type LinkedIdentityView } from "@/shared/api";
import {
  clearOAuthError,
  clearOAuthPending,
  oauthErrorCode,
  oauthErrorText,
  oauthPendingLink,
} from "@/shared/authentication";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import InlineConfirm from "@/shared/ui/InlineConfirm";

// One line of the list: a provider offered for linking, or an identity already
// linked. A configured provider with no link offers itself; a link that
// outlived its provider's configuration still appears so it stays removable.
interface Row {
  providerId: string;
  displayName: string;
  identity: LinkedIdentityView | null;
}

// The sentence the last finished action reports, named in the reader's language.
type NoticeKey = "settings.account.external.linked" | "settings.account.external.unlinked";

interface Notice {
  key: NoticeKey;
  provider: string;
}

export default function ExternalIdentities(props: {
  /** The providers this Deployment configured, in its own order. */
  providers: ExternalProviderView[];
  /** Whether the Deployment admits password sign-in. */
  passwordLogin: boolean;
  /** Whether the Deployment offers passkeys. */
  passkeyEnabled: boolean;
}) {
  const [identities, setIdentities] = createSignal<LinkedIdentityView[] | null>(null);
  const [loadStatus, setLoadStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [armed, setArmed] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  let loadRequest = 0;
  let active = true;
  onCleanup(() => {
    active = false;
    loadRequest += 1;
  });

  function providerName(providerId: string): string {
    return (
      props.providers.find((provider) => provider.id === providerId)?.display_name ?? providerId
    );
  }

  // The callback returns here with the failure it recorded or the value that
  // finishes the link. The reader sees each once; the address bar drops it so a
  // reload stays quiet.
  const initialError = oauthErrorCode();
  const initialPending = oauthPendingLink();
  const [callbackError] = createSignal(initialError);
  const [notice, setNotice] = createSignal<Notice | null>(null);
  if (initialError !== null) clearOAuthError();

  // The callback's failure is the same one the sign-in page explains.
  const callbackErrorText = () => {
    const code = callbackError();
    return code === null ? null : oauthErrorText(code);
  };

  const noticeText = () => {
    const shown = notice();
    return shown === null ? null : t(shown.key, { provider: shown.provider });
  };

  // The one sign-in step that can add a way in, named among the ways this
  // Deployment actually offers.
  function lastSignInText(): string {
    let next: string;
    if (props.passwordLogin) {
      next = props.passkeyEnabled
        ? t("settings.account.external.next.passwordOrPasskey")
        : t("settings.account.external.next.password");
    } else {
      next = props.passkeyEnabled
        ? t("settings.account.external.next.passkey")
        : t("settings.account.external.next.identity");
    }
    return t("settings.account.external.lastSignIn", { next });
  }

  async function load(): Promise<void> {
    const request = ++loadRequest;
    setLoadStatus("loading");
    try {
      const answer = await api.identities();
      if (request !== loadRequest) return;
      setIdentities(answer.identities);
      setLoadStatus("ready");
    } catch {
      if (request !== loadRequest) return;
      setLoadStatus("error");
    }
  }

  function rows(): Row[] {
    const links = identities() ?? [];
    const configured = props.providers;
    const rows: Row[] = [];
    for (const provider of configured) {
      const linked = links.filter((identity) => identity.provider_id === provider.id);
      if (linked.length === 0) {
        rows.push({
          providerId: provider.id,
          displayName: provider.display_name,
          identity: null,
        });
        continue;
      }
      for (const identity of linked) {
        rows.push({ providerId: provider.id, displayName: identity.display_name, identity });
      }
    }
    const configuredIds = new Set(configured.map((provider) => provider.id));
    for (const identity of links) {
      if (configuredIds.has(identity.provider_id)) continue;
      rows.push({
        providerId: identity.provider_id,
        displayName: identity.display_name,
        identity,
      });
    }
    return rows;
  }

  async function link(providerId: string): Promise<void> {
    if (busy() !== null) return;
    setBusy(providerId);
    setActionError(null);
    setNotice(null);
    try {
      const answer = await api.linkIdentity(providerId);
      // Linking finishes at the provider and returns to this page; handing the
      // browser to the URL is the whole of this client's part.
      browserLocation.assign(answer.url);
    } catch {
      setActionError(
        t("settings.account.external.linkFailed", { provider: providerName(providerId) }),
      );
    } finally {
      setBusy(null);
    }
  }

  async function unlink(row: Row, identity: LinkedIdentityView): Promise<void> {
    if (busy() !== null) return;
    setBusy(identity.id);
    setActionError(null);
    setNotice(null);
    try {
      await api.unlinkIdentity(identity.id);
      setIdentities((current) => current?.filter((item) => item.id !== identity.id) ?? current);
      setArmed(null);
      setNotice({ key: "settings.account.external.unlinked", provider: row.displayName });
    } catch (reason) {
      // The Account keeps its last way in: the row stays linked and the
      // sentence names the step that would let the User unlink it.
      setArmed(null);
      const last = reason instanceof ApiError && reason.code === "last_sign_in_method";
      setActionError(
        last
          ? lastSignInText()
          : t("settings.account.external.unlinkFailed", { provider: row.displayName }),
      );
    } finally {
      setBusy(null);
    }
  }

  // A link the provider just proved waits for this page: the callback cannot
  // read the SameSite=Strict Session cookie, so only a same-origin request from
  // the browser that started the link may finish it. The answer names the
  // provider; a refusal names what happened instead.
  async function completePending(token: string): Promise<void> {
    if (busy() !== null) return;
    setBusy(token);
    try {
      const answer = await api.completeIdentityLink(token);
      clearOAuthPending();
      if (!active) return;
      setNotice({
        key: "settings.account.external.linked",
        provider: providerName(answer.provider_id),
      });
    } catch (reason) {
      clearOAuthPending();
      if (!active) return;
      setActionError(completeError(reason));
    } finally {
      if (active) {
        setBusy(null);
        await load();
      }
    }
  }

  function completeError(reason: unknown): string {
    if (reason instanceof ApiError) {
      // This provider account already signs in elsewhere; the sign-in page's
      // sentence says what to do about that.
      if (reason.code === "identity_taken") return oauthErrorText("taken");
      // A spent or unknown value: the link has to start over.
      if (reason.status === 403) return t("settings.account.external.linkExpired");
    }
    return t("settings.account.external.completeFailed");
  }

  onSettled(() => {
    if (initialPending !== null) void completePending(initialPending);
    else void load();
  });

  return (
    // A Deployment that stopped configuring every provider still shows the
    // links that outlived them, so the User can unlink what remains. With no
    // providers and no links there is nothing to manage and nothing to say.
    <Show when={props.providers.length > 0 || (identities()?.length ?? 0) > 0}>
      <div
        class="panel__form settings-account__block"
        aria-busy={loadStatus() === "idle" || loadStatus() === "loading" ? "true" : "false"}
      >
        <h3 class="panel__subtitle">{t("settings.account.external.title")}</h3>
        <p class="panel__note">{t("settings.account.external.note")}</p>
        <Show when={callbackErrorText()}>
          {(text) => (
            <p class="form__error" role="alert">
              {text()}
            </p>
          )}
        </Show>
        <Show when={noticeText()}>
          {(text) => (
            <p class="panel__note" role="status">
              {text()}
            </p>
          )}
        </Show>
        <Show when={actionError()}>
          {(text) => (
            <p class="form__error" role="alert">
              {text()}
            </p>
          )}
        </Show>
        <Show when={loadStatus() === "error"}>
          <div class="settings-error-bar">
            <p class="panel__note">{t("settings.account.external.unreadable")}</p>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={busy() !== null}
              onClick={() => void load()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>
        <Show when={loadStatus() === "idle" || loadStatus() === "loading"}>
          <p class="rows__empty" role="status">
            {t("settings.account.external.loading")}
          </p>
        </Show>
        <Show when={loadStatus() === "ready"}>
          <div class="rows">
            <For each={rows()}>
              {(row) => (
                <div class="row">
                  <span class="row__text">
                    <span class="row__name">{row.displayName}</span>
                    <Show when={row.identity?.email}>
                      {(email) => <span class="row__meta">{email()}</span>}
                    </Show>
                  </span>
                  <div class="row__actions">
                    <Show
                      when={row.identity}
                      fallback={
                        <button
                          class="btn btn--quiet"
                          type="button"
                          disabled={busy() !== null}
                          aria-label={t("settings.account.external.link.aria", {
                            provider: row.displayName,
                          })}
                          onClick={() => void link(row.providerId)}
                        >
                          {t("settings.account.external.link")}
                        </button>
                      }
                    >
                      {(identity) => (
                        <InlineConfirm
                          armed={armed() === identity().id}
                          label={t("settings.account.external.unlink")}
                          ariaLabel={t("settings.account.external.unlink.aria", {
                            provider: row.displayName,
                          })}
                          confirmLabel={t("settings.account.external.unlink.confirm")}
                          hint={t("settings.account.external.unlink.hint")}
                          disabled={busy() !== null}
                          onArm={() => {
                            setNotice(null);
                            setActionError(null);
                            setArmed(identity().id);
                          }}
                          onCancel={() => setArmed(null)}
                          onConfirm={() => unlink(row, identity())}
                        />
                      )}
                    </Show>
                  </div>
                </div>
              )}
            </For>
          </div>
        </Show>
      </div>
    </Show>
  );
}
