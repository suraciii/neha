import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { ExternalProviderView, LinkedIdentityView } from "@/shared/api";
import {
  clearOAuthError,
  clearOAuthPending,
  oauthErrorCode,
  oauthErrorText,
  oauthPendingLink,
} from "@/shared/authentication";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { LoadingState } from "@/shared/ui/Spinner";

// One line of the list: a provider offered for linking, or an identity already
// linked. A configured provider with no link offers itself; a link that
// outlived its provider's configuration still appears so it stays removable.
export interface ExternalIdentityRow {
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

export interface ExternalIdentitiesControllerOptions {
  providers: () => ExternalProviderView[];
  passwordLogin: () => boolean;
  passkeyEnabled: () => boolean;
  /** Runs when completing a link also verified the Account's email address. */
  onEmailVerified?: () => void | Promise<void>;
}

export interface ExternalIdentitiesController {
  identities: () => LinkedIdentityView[] | null;
  loadStatus: () => "idle" | "loading" | "ready" | "error";
  busy: () => string | null;
  armed: () => string | null;
  setArmed: (value: string | null) => void;
  actionError: () => string | null;
  setActionError: (value: string | null) => void;
  callbackErrorText: () => string | null;
  /** Callback or link error shown at the top verification block when visible. */
  linkErrorText: () => string | null;
  /** Unlink error that belongs next to the External sign-in rows. */
  unlinkErrorText: () => string | null;
  noticeText: () => string | null;
  clearNotice: () => void;
  /** Provider display name when a completed link just verified the email. */
  verifiedProvider: () => string | null;
  clearVerifiedProvider: () => void;
  rows: () => ExternalIdentityRow[];
  unlinkedProviders: () => ExternalProviderView[];
  load: () => Promise<void>;
  link: (providerId: string) => Promise<void>;
  unlink: (row: ExternalIdentityRow, identity: LinkedIdentityView) => Promise<void>;
  mount: () => () => void;
}

export function createExternalIdentitiesController(
  options: ExternalIdentitiesControllerOptions,
): ExternalIdentitiesController {
  const [identities, setIdentities] = createSignal<LinkedIdentityView[] | null>(null);
  const [loadStatus, setLoadStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [armed, setArmed] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [errorSource, setErrorSource] = createSignal<"link" | "unlink" | null>(null);
  const [callbackError, setCallbackError] = createSignal<string | null>(null);
  const [notice, setNotice] = createSignal<Notice | null>(null);
  const [verifiedProvider, setVerifiedProvider] = createSignal<string | null>(null);
  let loadRequest = 0;
  let mountGeneration = 0;
  let mounted = false;

  const isCurrentMount = (generation: number) => mounted && generation === mountGeneration;

  function setScopedError(message: string | null, source: "link" | "unlink" | null) {
    setActionError(message);
    setErrorSource(message === null ? null : source);
  }

  function providerName(providerId: string): string {
    return (
      options.providers().find((provider) => provider.id === providerId)?.display_name ?? providerId
    );
  }

  // The callback's failure is the same one the sign-in page explains.
  const callbackErrorText = () => {
    const code = callbackError();
    return code === null ? null : oauthErrorText(code);
  };

  const linkErrorText = () =>
    callbackErrorText() ?? (errorSource() === "link" ? actionError() : null);

  const unlinkErrorText = () => (errorSource() === "unlink" ? actionError() : null);

  const noticeText = () => {
    const shown = notice();
    return shown === null ? null : t(shown.key, { provider: shown.provider });
  };

  // The one sign-in step that can add a way in, named among the ways this
  // Deployment actually offers.
  function lastSignInText(): string {
    let next: string;
    if (options.passwordLogin()) {
      next = options.passkeyEnabled()
        ? t("settings.account.external.next.passwordOrPasskey")
        : t("settings.account.external.next.password");
    } else {
      next = options.passkeyEnabled()
        ? t("settings.account.external.next.passkey")
        : t("settings.account.external.next.identity");
    }
    return t("settings.account.external.lastSignIn", { next });
  }

  async function load(): Promise<void> {
    const generation = mountGeneration;
    const request = ++loadRequest;
    setLoadStatus("loading");
    try {
      const answer = await api.identities();
      if (!isCurrentMount(generation) || request !== loadRequest) return;
      setIdentities(answer.identities);
      setLoadStatus("ready");
    } catch {
      if (!isCurrentMount(generation) || request !== loadRequest) return;
      setLoadStatus("error");
    }
  }

  function rows(): ExternalIdentityRow[] {
    const links = identities() ?? [];
    const configured = options.providers();
    const list: ExternalIdentityRow[] = [];
    for (const provider of configured) {
      const linked = links.filter((identity) => identity.provider_id === provider.id);
      if (linked.length === 0) {
        list.push({
          providerId: provider.id,
          displayName: provider.display_name,
          identity: null,
        });
        continue;
      }
      for (const identity of linked) {
        list.push({ providerId: provider.id, displayName: identity.display_name, identity });
      }
    }
    const configuredIds = new Set(configured.map((provider) => provider.id));
    for (const identity of links) {
      if (configuredIds.has(identity.provider_id)) continue;
      list.push({
        providerId: identity.provider_id,
        displayName: identity.display_name,
        identity,
      });
    }
    return list;
  }

  function unlinkedProviders(): ExternalProviderView[] {
    const links = identities() ?? [];
    return options
      .providers()
      .filter((provider) => !links.some((identity) => identity.provider_id === provider.id));
  }

  async function link(providerId: string): Promise<void> {
    if (busy() !== null) return;
    const generation = mountGeneration;
    setBusy(providerId);
    setScopedError(null, null);
    setCallbackError(null);
    setNotice(null);
    setVerifiedProvider(null);
    try {
      const answer = await api.linkIdentity(providerId);
      if (!isCurrentMount(generation)) return;
      // Linking finishes at the provider and returns to this page; handing the
      // browser to the URL is the whole of this client's part.
      browserLocation.assign(answer.url);
    } catch {
      if (!isCurrentMount(generation)) return;
      setScopedError(
        t("settings.account.external.linkFailed", { provider: providerName(providerId) }),
        "link",
      );
    } finally {
      if (isCurrentMount(generation)) setBusy(null);
    }
  }

  async function unlink(row: ExternalIdentityRow, identity: LinkedIdentityView): Promise<void> {
    if (busy() !== null) return;
    const generation = mountGeneration;
    setBusy(identity.id);
    setScopedError(null, null);
    setCallbackError(null);
    setNotice(null);
    setVerifiedProvider(null);
    try {
      await api.unlinkIdentity(identity.id);
      if (!isCurrentMount(generation)) return;
      setIdentities((current) => current?.filter((item) => item.id !== identity.id) ?? current);
      setArmed(null);
      setNotice({ key: "settings.account.external.unlinked", provider: row.displayName });
    } catch (reason) {
      if (!isCurrentMount(generation)) return;
      // The Account keeps its last way in: the row stays linked and the
      // sentence names the step that would let the User unlink it.
      setArmed(null);
      const last = reason instanceof ApiError && reason.code === "last_sign_in_method";
      setScopedError(
        last
          ? lastSignInText()
          : t("settings.account.external.unlinkFailed", { provider: row.displayName }),
        "unlink",
      );
    } finally {
      if (isCurrentMount(generation)) setBusy(null);
    }
  }

  // A link the provider just proved waits for this page: the callback cannot
  // read the SameSite=Strict Session cookie, so only a same-origin request from
  // the browser that started the link may finish it. The answer names the
  // provider; a refusal names what happened instead.
  async function completePending(token: string): Promise<void> {
    if (busy() !== null) return;
    const generation = mountGeneration;
    setBusy(token);
    let verified = false;
    try {
      const answer = await api.completeIdentityLink(token);
      if (!isCurrentMount(generation)) return;
      const name = providerName(answer.provider_id);
      if (answer.verified_email === true) {
        verified = true;
        setVerifiedProvider(name);
        setNotice(null);
      } else {
        setNotice({
          key: "settings.account.external.linked",
          provider: name,
        });
      }
    } catch (reason) {
      if (!isCurrentMount(generation)) return;
      setScopedError(completeError(reason), "link");
    }
    // The link itself succeeded; a follow-up page refresh that fails must not
    // turn a completed link into a link error.
    if (verified && isCurrentMount(generation)) {
      try {
        await options.onEmailVerified?.();
      } catch {
        // Keep the completed verification state already applied above.
      }
    }
    if (isCurrentMount(generation)) {
      setBusy(null);
      await load();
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

  function mount(): () => void {
    const generation = ++mountGeneration;
    mounted = true;
    setBusy(null);
    // The callback returns here with the failure it recorded or the value that
    // finishes the link. The reader sees each once; the address bar drops it so
    // a reload stays quiet.
    const initialError = oauthErrorCode();
    const initialPending = oauthPendingLink();
    if (initialError !== null) {
      setCallbackError(initialError);
      clearOAuthError();
    }
    if (initialPending !== null) {
      clearOAuthPending();
      void completePending(initialPending);
    } else {
      void load();
    }
    return () => {
      if (generation !== mountGeneration) return;
      mounted = false;
      mountGeneration += 1;
      loadRequest += 1;
    };
  }

  return {
    identities,
    loadStatus,
    busy,
    armed,
    setArmed,
    actionError,
    setActionError: (value) => setScopedError(value, value === null ? null : errorSource()),
    callbackErrorText,
    linkErrorText,
    unlinkErrorText,
    noticeText,
    clearNotice: () => setNotice(null),
    verifiedProvider,
    clearVerifiedProvider: () => setVerifiedProvider(null),
    rows,
    unlinkedProviders,
    load,
    link,
    unlink,
    mount,
  };
}

export default function ExternalIdentities(props: {
  /** The providers this Deployment configured, in its own order. */
  providers: ExternalProviderView[];
  /** Whether the Deployment admits password sign-in. */
  passwordLogin: boolean;
  /** Whether the Deployment offers passkeys. */
  passkeyEnabled: boolean;
  /** Optional shared controller owned by AccountSection. */
  controller?: ExternalIdentitiesController;
  /** Hides link/callback errors already hoisted to the top verification block. */
  hideLinkErrors?: boolean;
}) {
  const controller =
    props.controller ??
    createExternalIdentitiesController({
      providers: () => props.providers,
      passwordLogin: () => props.passwordLogin,
      passkeyEnabled: () => props.passkeyEnabled,
    });

  let stopMount: (() => void) | undefined;
  onSettled(() => {
    stopMount = controller.mount();
  });
  onCleanup(() => {
    stopMount?.();
  });

  const visibleError = () =>
    props.hideLinkErrors
      ? controller.unlinkErrorText()
      : (controller.linkErrorText() ?? controller.unlinkErrorText());

  return (
    // A Deployment that stopped configuring every provider still shows the
    // links that outlived them, so the User can unlink what remains. With no
    // providers and no links there is nothing to manage and nothing to say.
    <Show when={props.providers.length > 0 || (controller.identities()?.length ?? 0) > 0}>
      <div
        class="panel__form settings-account__block"
        aria-busy={
          controller.loadStatus() === "idle" || controller.loadStatus() === "loading"
            ? "true"
            : "false"
        }
      >
        <h3 class="panel__subtitle">{t("settings.account.external.title")}</h3>
        <p class="panel__note">{t("settings.account.external.note")}</p>
        <Show when={controller.noticeText()}>
          {(text) => (
            <p class="panel__note" role="status">
              {text()}
            </p>
          )}
        </Show>
        <Show when={visibleError()}>{(text) => <Banner tone="error">{text()}</Banner>}</Show>
        <Show when={controller.loadStatus() === "error"}>
          <Banner
            tone="error"
            action={
              <Button
                variant="quiet"
                disabled={controller.busy() !== null}
                onClick={() => void controller.load()}
              >
                {t("common.retry")}
              </Button>
            }
          >
            {t("settings.account.external.unreadable")}
          </Banner>
        </Show>
        <Show when={controller.loadStatus() === "idle" || controller.loadStatus() === "loading"}>
          <LoadingState label={t("settings.account.external.loading")} />
        </Show>
        <Show when={controller.loadStatus() === "ready"}>
          <div class="rows">
            <For each={controller.rows()}>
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
                        <Button
                          variant="quiet"
                          disabled={controller.busy() !== null}
                          ariaLabel={t("settings.account.external.link.aria", {
                            provider: row.displayName,
                          })}
                          onClick={() => void controller.link(row.providerId)}
                        >
                          {t("settings.account.external.link")}
                        </Button>
                      }
                    >
                      {(identity) => (
                        <InlineConfirm
                          armed={controller.armed() === identity().id}
                          label={t("settings.account.external.unlink")}
                          ariaLabel={t("settings.account.external.unlink.aria", {
                            provider: row.displayName,
                          })}
                          confirmLabel={t("settings.account.external.unlink.confirm")}
                          hint={t("settings.account.external.unlink.hint")}
                          disabled={controller.busy() !== null}
                          onArm={() => {
                            controller.clearNotice();
                            controller.setActionError(null);
                            controller.setArmed(identity().id);
                          }}
                          onCancel={() => controller.setArmed(null)}
                          onConfirm={() => controller.unlink(row, identity())}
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
