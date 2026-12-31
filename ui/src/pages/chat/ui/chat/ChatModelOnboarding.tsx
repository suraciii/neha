import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Account, AccountCreditSummary, Bot, CatalogVendor } from "@/shared/api";
import { t } from "@/shared/i18n";
import { type BotModelReadiness, classifyDeploymentCreditState } from "@/shared/lib/models";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectFormProps,
  type ProviderConnectInput,
} from "@/widgets/provider-connect";
import "./ChatModelOnboarding.css";

type CreditNoticeKind = "none" | "unfunded" | "exhausted" | "paused" | "suspended";

export interface ChatModelOnboardingProps {
  bot: Bot;
  readiness: Exclude<BotModelReadiness, "ready">;
  account: Account;
  /** Whether the viewer owns this Bot and no Group can reach it (Personal Models allowed). */
  privateOwnBot: boolean;
  /** Whether Space policy lets Members connect Personal Providers. */
  allowPersonalProviders: boolean;
  /** Whether the unavailable Model is a Personal Model the Space turned off. */
  personalModelDisabled?: boolean;
  /** Whether the Chat already holds recorded Messages above this prompt. */
  hasMessages: boolean;
  vendors: CatalogVendor[];
  vendorsLoading?: boolean;
  deploymentCredit?: AccountCreditSummary | null;
  /** Whether the command connection is up; offline keeps credit silent. */
  connectionAvailable?: boolean;
  hasDeploymentModels?: boolean;
  /** Whether the Bot's unavailable Model is a credit/pause-blocked Deployment Model. */
  deploymentModelBlocked?: boolean;
  quotaBannerShown?: boolean;
  billingUrl?: string | null;
  billingSupportUrl?: string | null;
  providerBusy: boolean;
  providerError: string | null;
  readFailed?: boolean;
  onRetryWorkspace?: () => void;
  /** Re-reads the workspace's Models and Providers without leaving this Chat. */
  onRecheckWorkspace?: () => Promise<void>;
  onConnectVendor?: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider?: (input: CustomProviderInput) => Promise<boolean>;
  onPreviewProvider?: ProviderConnectFormProps["onPreviewProvider"];
  onTestProvider?: ProviderConnectFormProps["onTestProvider"];
  onOpenModelsSettings?: () => void;
}

// Non-persisted in-chat onboarding turn shown when the open Chat's Bot lacks a
// usable Model. Nothing rendered here is written to the Record: the moment a
// Provider connects or a usable Model is chosen, the prompt clears in place and
// the real composer unlocks.
//
// A fresh Space without any Provider or Model opens on a centred welcome card:
// the identity, the reason it cannot talk yet, and only the next step this
// viewer may take. An already-configured Bot whose Model went away keeps the
// compact bubble, whose one action is the composer's own Model chooser.
export default function ChatModelOnboarding(props: ChatModelOnboardingProps) {
  const [personalOpen, setPersonalOpen] = createSignal(false);
  const [rechecking, setRechecking] = createSignal(false);
  const [stillMissing, setStillMissing] = createSignal(false);
  let recheckGeneration = 0;
  let disposed = false;
  let userRecheck = false;
  let rootEl: HTMLDivElement | undefined;
  onCleanup(() => {
    disposed = true;
    recheckGeneration += 1;
  });

  const canConnectSpace = () =>
    props.readiness === "needs_setup" &&
    props.account.is_admin &&
    props.onConnectVendor !== undefined &&
    props.onProvider !== undefined;

  const canConnectPersonal = () =>
    props.readiness === "needs_setup" &&
    !props.account.is_admin &&
    props.allowPersonalProviders &&
    props.privateOwnBot &&
    props.onConnectVendor !== undefined &&
    props.onProvider !== undefined;

  // ProviderConnectForm renders its own inline alert when mounted and visible;
  // only draw the outer banner for a workspace read failure (which hides the
  // form) or when no inline form is mounted.
  const formMounted = () => canConnectSpace() || (canConnectPersonal() && personalOpen());

  const creditNotice = (): CreditNoticeKind => {
    const state = classifyDeploymentCreditState({
      conversationReady: props.readFailed !== true,
      connectionAvailable: props.connectionAvailable !== false,
      quotaKnown: true,
      credit: props.deploymentCredit ?? null,
      scope:
        props.deploymentModelBlocked === true ||
        (props.readiness === "needs_setup" && props.hasDeploymentModels === true)
          ? { kind: "paid_deployment" }
          : { kind: "exempt" },
    }).state;
    switch (state) {
      case "suspended":
      case "paused":
      case "exhausted":
      case "unfunded":
        return state;
      default:
        return "none";
    }
  };

  const creditSupportLabel = (): string | undefined => {
    const kind = creditNotice();
    if (kind === "paused" || kind === "suspended") return t("credit.contactOperator");
    return undefined;
  };

  const creditBannerText = (): string => {
    const admin = props.account.is_admin;
    switch (creditNotice()) {
      case "suspended":
        return t(
          admin ? "chat.onboarding.creditSuspendedAdmin" : "chat.onboarding.creditSuspendedMember",
        );
      case "paused":
        return t(
          admin ? "chat.onboarding.creditPausedAdmin" : "chat.onboarding.creditPausedMember",
        );
      case "exhausted":
        return t(
          admin ? "chat.onboarding.creditExhaustedAdmin" : "chat.onboarding.creditExhaustedMember",
        );
      case "unfunded":
        return t(
          admin ? "chat.quotaBanner.creditUnfundedAdmin" : "chat.onboarding.creditUnfundedMember",
        );
      default:
        return "";
    }
  };

  const unavailableCreditText = (): string => {
    const admin = props.account.is_admin;
    switch (creditNotice()) {
      case "suspended":
        return t(
          admin
            ? "chat.quotaBanner.creditSuspendedAdmin"
            : "chat.quotaBanner.creditSuspendedMember",
        );
      case "paused":
        return t(
          admin ? "chat.quotaBanner.creditPausedAdmin" : "chat.quotaBanner.creditPausedMember",
        );
      case "exhausted":
        return t(
          admin
            ? "chat.quotaBanner.creditExhaustedAdmin"
            : "chat.quotaBanner.creditExhaustedMember",
        );
      case "unfunded":
        return t(
          admin ? "chat.quotaBanner.creditUnfundedAdmin" : "chat.onboarding.creditUnfundedMember",
        );
      default:
        return "";
    }
  };

  const showWelcomeCreditBanner = () => {
    if (props.readFailed === true || props.hasMessages) return false;
    const kind = creditNotice();
    return kind === "exhausted" || kind === "paused" || kind === "suspended";
  };

  const showWelcomeUnfundedAlt = () =>
    props.readFailed !== true && !props.hasMessages && creditNotice() === "unfunded";

  const hasCreditLinks = () => Boolean(props.billingUrl || props.billingSupportUrl);

  const checking = () => rechecking() || props.providerBusy === true;

  // A read the reader started may take away the control they pressed: a failed
  // read hides Check again behind the reason banner, and a Model that turns
  // out unusable replaces the welcome card with the unavailable prompt. Move
  // focus to the new actionable place instead of letting it fall to the page.
  function focusAfterRecheck() {
    if (disposed) return;
    if (props.readFailed === true) {
      const retry = rootEl?.querySelector<HTMLElement>(".banner__retry:not(:disabled)");
      (retry ?? rootEl)?.focus({ preventScroll: true });
      return;
    }
    if (props.readiness !== "needs_setup") {
      const exit = rootEl?.querySelector<HTMLElement>(
        "[data-onboarding-open-models]:not(:disabled), button:not(:disabled)",
      );
      (exit ?? rootEl)?.focus({ preventScroll: true });
      return;
    }
    const active = typeof document === "undefined" ? null : document.activeElement;
    if (!active || active === document.body || !rootEl?.contains(active)) {
      const again = rootEl?.querySelector<HTMLElement>("[data-onboarding-recheck]:not(:disabled)");
      (again ?? rootEl)?.focus({ preventScroll: true });
    }
  }

  createEffect(
    () => {
      if (rechecking() || !userRecheck) return null;
      // Read the current truth so the settle follows the card that is now shown.
      return { readiness: props.readiness, readFailed: props.readFailed };
    },
    (settled) => {
      if (settled === null) return;
      userRecheck = false;
      queueMicrotask(focusAfterRecheck);
    },
  );

  // Re-reads the Space's Providers and Models in place. The read is real: it
  // travels through the same workspace reload the shell uses, so a Provider
  // another client connected clears this card without leaving the Chat. A
  // failed read publishes its reason as readFailed and the banner owns the
  // retry; this guard only keeps a second press from leaving while one runs.
  async function recheck() {
    if (checking()) return;
    const read = props.onRecheckWorkspace;
    if (!read) return;
    const generation = ++recheckGeneration;
    userRecheck = true;
    setRechecking(true);
    setStillMissing(false);
    try {
      await read();
      if (disposed || generation !== recheckGeneration) return;
      if (props.readiness === "needs_setup" && props.readFailed !== true) setStillMissing(true);
    } catch {
      // The workspace read already publishes its failure; the banner beside
      // this card carries the reason and the same retry.
    } finally {
      if (generation === recheckGeneration) setRechecking(false);
    }
  }

  // A failed read keeps the form mounted but hidden, so its typed values and
  // the API key survive the retry; the banner retries the same in-place read.
  const retryRead = () => {
    if (props.onRecheckWorkspace) void recheck();
    else props.onRetryWorkspace?.();
  };

  const Unavailable = () => {
    const blockedDeployment = () =>
      props.deploymentModelBlocked === true && creditNotice() !== "none";
    const suppressed = () =>
      props.deploymentModelBlocked === true && props.quotaBannerShown === true;
    const showFallbackCreditLinks = () =>
      blockedDeployment() && props.quotaBannerShown !== true && hasCreditLinks();
    const unavailableText = () => {
      if (props.personalModelDisabled) return t("chat.onboarding.personalDisabledNoSpace");
      if (blockedDeployment()) return unavailableCreditText();
      return t("chat.onboarding.unavailable", { name: props.bot.name });
    };
    return (
      <Show when={!suppressed()}>
        <div
          ref={(element) => {
            rootEl = element;
          }}
          tabindex={-1}
          class={`chat-onboarding${props.hasMessages ? " chat-onboarding--inline" : " chat-onboarding--empty"}`}
          data-chat-onboarding={props.readiness}
        >
          <Show when={!props.hasMessages}>
            <div class="chat-onboarding__locale" data-onboarding-locale>
              <LocaleSwitch />
            </div>
          </Show>
          <div class="chat-onboarding__turn">
            <div class="chat-onboarding__body">
              <div class="chat-onboarding__bubble">
                <p class="chat-onboarding__greeting">{unavailableText()}</p>
              </div>
              <Show
                when={
                  (props.account.is_admin && props.onOpenModelsSettings) ||
                  showFallbackCreditLinks()
                }
                fallback={
                  <Show when={!props.account.is_admin && !blockedDeployment()}>
                    <p class="chat-onboarding__note" role="status">
                      {t("chat.onboarding.contactAdmin")}
                    </p>
                  </Show>
                }
              >
                <div class="chat-onboarding__actions">
                  <Show when={props.account.is_admin && props.onOpenModelsSettings}>
                    <Button data-onboarding-open-models onClick={props.onOpenModelsSettings}>
                      {t("chat.onboarding.openModels")}
                    </Button>
                  </Show>
                  <Show when={showFallbackCreditLinks() && props.billingUrl}>
                    {(url) => (
                      <Button variant="link" size="sm" href={url()}>
                        {t("chat.quotaBanner.openBilling")}
                      </Button>
                    )}
                  </Show>
                  <Show when={showFallbackCreditLinks() && props.billingSupportUrl}>
                    {(url) => <CreditSupportLink href={url()} label={creditSupportLabel()} />}
                  </Show>
                </div>
              </Show>
            </div>
          </div>
        </div>
      </Show>
    );
  };

  const NeedsSetup = () => (
    <div
      ref={(element) => {
        rootEl = element;
      }}
      tabindex={-1}
      class={`chat-onboarding chat-onboarding--welcome${
        props.hasMessages ? " chat-onboarding--inline" : " chat-onboarding--empty"
      }`}
      data-chat-onboarding="needs_setup"
    >
      <Show when={!props.hasMessages}>
        <div class="chat-onboarding__locale" data-onboarding-locale>
          <LocaleSwitch />
        </div>
      </Show>
      <div class="chat-welcome">
        <Show when={!props.hasMessages}>
          <div class="chat-welcome__avatar">
            <BotAvatar name={props.bot.name} size="lg" picture={props.bot.picture} />
          </div>
        </Show>
        <h2 class="chat-welcome__title">
          {props.hasMessages
            ? t("chat.onboarding.resumeTitle")
            : t("chat.empty.title", { name: props.bot.name })}
        </h2>
        <Show when={props.readFailed !== true}>
          <p class="chat-welcome__copy">
            {props.account.is_admin ? t("chat.onboarding.admin") : t("chat.onboarding.member")}
          </p>
        </Show>
        <div class="chat-welcome__body">
          <Show when={props.readFailed}>
            <Banner
              tone="error"
              class="chat-welcome__banner"
              onRetry={retryRead}
              retryLabel={t("boot.retry")}
              retryDisabled={checking()}
            >
              {props.providerError ?? t("roster.readFailed")}
            </Banner>
          </Show>
          <Show when={props.readFailed !== true && !formMounted() && Boolean(props.providerError)}>
            <Banner tone="error" class="chat-welcome__banner">
              {props.providerError}
            </Banner>
          </Show>

          <Show when={showWelcomeCreditBanner()}>
            <Banner
              tone={creditNotice() === "paused" ? "warning" : "info"}
              role="status"
              class="chat-welcome__banner"
              action={
                <>
                  <Show when={props.billingUrl}>
                    {(url) => (
                      <Button variant="link" size="sm" href={url()}>
                        {t("chat.quotaBanner.openBilling")}
                      </Button>
                    )}
                  </Show>
                  <Show when={props.billingSupportUrl}>
                    {(url) => <CreditSupportLink href={url()} label={creditSupportLabel()} />}
                  </Show>
                </>
              }
            >
              {creditBannerText()}
            </Banner>
          </Show>

          <Show when={canConnectSpace()}>
            <div class="chat-onboarding__flow" hidden={props.readFailed}>
              <ProviderConnectForm
                vendors={props.vendors}
                vendorsLoading={props.vendorsLoading}
                busy={props.providerBusy || props.readFailed === true}
                failure={props.providerError}
                onConnect={(input) => props.onConnectVendor?.(input) ?? Promise.resolve(false)}
                onProvider={(input) => props.onProvider?.(input) ?? Promise.resolve(false)}
                onPreviewProvider={props.onPreviewProvider}
                onTestProvider={props.onTestProvider}
                onCancel={() => {}}
                cancelInCustom={false}
                submitLabel={t("setup.connect")}
                compact
                onboarding
                showCancel={false}
              />
            </div>
          </Show>

          <Show when={canConnectPersonal()}>
            <Show
              when={personalOpen()}
              fallback={
                <>
                  <div class="chat-onboarding__actions">
                    <Button
                      variant="primary"
                      data-onboarding-personal-toggle
                      onClick={() => setPersonalOpen(true)}
                    >
                      {t("chat.onboarding.connectPersonal")}
                    </Button>
                  </div>
                  <p class="chat-onboarding__personal-hint">{t("chat.onboarding.personalHint")}</p>
                </>
              }
            >
              <div class="chat-onboarding__flow" hidden={props.readFailed}>
                <p class="chat-onboarding__personal-hint">{t("chat.onboarding.personalHint")}</p>
                <ProviderConnectForm
                  vendors={props.vendors}
                  vendorsLoading={props.vendorsLoading}
                  busy={props.providerBusy || props.readFailed === true}
                  failure={props.providerError}
                  onConnect={(input) =>
                    props.onConnectVendor?.({ ...input, personal: true }) ?? Promise.resolve(false)
                  }
                  onProvider={(input) =>
                    props.onProvider?.({ ...input, personal: true }) ?? Promise.resolve(false)
                  }
                  onPreviewProvider={props.onPreviewProvider}
                  onTestProvider={props.onTestProvider}
                  onCancel={() => setPersonalOpen(false)}
                  cancelInCustom
                  submitLabel={t("setup.connect")}
                  compact
                  onboarding
                  personal
                  showCancel
                />
              </div>
            </Show>
          </Show>

          <Show when={showWelcomeUnfundedAlt()}>
            <div class="chat-welcome__credit-alt">
              <p class="chat-welcome__credit-text">
                {canConnectSpace() || canConnectPersonal()
                  ? t("chat.onboarding.creditAlt")
                  : t("chat.onboarding.creditUnfundedMember")}
              </p>
              <Show when={hasCreditLinks()}>
                <div class="chat-welcome__credit-links">
                  <Show when={props.billingUrl}>
                    {(url) => (
                      <Button variant="link" size="sm" href={url()}>
                        {t("chat.quotaBanner.openBilling")}
                      </Button>
                    )}
                  </Show>
                  <Show when={props.billingSupportUrl}>
                    {(url) => <CreditSupportLink href={url()} />}
                  </Show>
                </div>
              </Show>
            </div>
          </Show>

          <Show
            when={
              props.readFailed !== true &&
              props.onRecheckWorkspace !== undefined &&
              props.readiness === "needs_setup"
            }
          >
            <Button
              variant="link"
              class="chat-onboarding__recheck"
              data-onboarding-recheck
              loading={rechecking()}
              disabled={checking()}
              onClick={() => void recheck()}
            >
              {rechecking() ? t("chat.onboarding.checking") : t("chat.onboarding.recheck")}
            </Button>
          </Show>
          <Show when={stillMissing()}>
            <p class="chat-onboarding__note" role="status">
              {t("chat.onboarding.recheckStill")}
            </p>
          </Show>
        </div>
      </div>
    </div>
  );

  return (
    <Show when={props.readiness === "needs_setup"} fallback={<Unavailable />}>
      <NeedsSetup />
    </Show>
  );
}
