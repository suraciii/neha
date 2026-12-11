import { createSignal, Show } from "solid-js";
import type { Account, Bot, CatalogVendor } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { BotModelReadiness } from "@/shared/lib/modelPresentation";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectFormProps,
  type ProviderConnectInput,
} from "@/shared/ui/ProviderConnectForm";

export interface ChatModelOnboardingProps {
  bot: Bot;
  readiness: Exclude<BotModelReadiness, "ready">;
  account: Account;
  /** Whether the viewer owns this Bot and no Group can reach it (Personal Models allowed). */
  privateOwnBot: boolean;
  /** Whether Space policy lets Members connect Personal Providers. */
  allowPersonalProviders: boolean;
  /** Whether the Bot owner has another enabled Model they can switch to right away. */
  canSwitchModel: boolean;
  /** Whether the Chat already holds recorded Messages above this prompt. */
  hasMessages: boolean;
  vendors: CatalogVendor[];
  providerBusy: boolean;
  providerError: string | null;
  readFailed?: boolean;
  onRetryWorkspace?: () => void;
  onConnectVendor?: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider?: (input: CustomProviderInput) => Promise<boolean>;
  onPreviewCatalog?: ProviderConnectFormProps["onPreviewCatalog"];
  onPreviewProvider?: ProviderConnectFormProps["onPreviewProvider"];
  onTestProvider?: ProviderConnectFormProps["onTestProvider"];
  onOpenModelsSettings?: () => void;
  onSwitchModel?: () => void;
}

// Non-persisted in-chat onboarding turn shown when the open Chat's Bot lacks a
// usable Model. Nothing rendered here is written to the Record: the moment a
// Provider connects or a usable Model is chosen, the prompt clears in place and
// the real composer unlocks.
export default function ChatModelOnboarding(props: ChatModelOnboardingProps) {
  const [personalOpen, setPersonalOpen] = createSignal(false);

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

  return (
    <div
      class={`chat-onboarding${props.hasMessages ? " chat-onboarding--inline" : " chat-onboarding--empty"}`}
      data-chat-onboarding={props.readiness}
    >
      <div class="chat-onboarding__turn">
        <BotAvatar
          name={props.bot.name}
          size="sm"
          shape={props.bot.picture?.shape}
          colour={props.bot.picture?.colour}
          value={props.bot.picture?.value ?? undefined}
          class="chat-onboarding__avatar"
        />
        <div class="chat-onboarding__body">
          <div class="chat-onboarding__bubble">
            <p class="chat-onboarding__greeting">
              {props.readiness === "model_unavailable"
                ? t("chat.onboarding.unavailable", { name: props.bot.name })
                : props.account.is_admin
                  ? t("chat.onboarding.admin", { name: props.bot.name })
                  : t("chat.onboarding.member", { name: props.bot.name })}
            </p>
            <Show when={props.readiness === "needs_setup" && !props.account.is_admin}>
              <p class="chat-onboarding__note">{t("setup.noAdmin")}</p>
            </Show>
          </div>

          <Show
            when={
              props.readiness === "needs_setup" &&
              (props.readFailed || (!formMounted() && Boolean(props.providerError)))
            }
          >
            <p class="banner banner--error" role="alert">
              <Icon name="alert" size="sm" />
              {props.readFailed ? t("roster.readFailed") : props.providerError}
              <Show when={props.readFailed && props.onRetryWorkspace}>
                <button class="banner__retry" type="button" onClick={props.onRetryWorkspace}>
                  {t("boot.retry")}
                </button>
              </Show>
            </p>
          </Show>

          <Show when={canConnectSpace()}>
            <div class="chat-onboarding__flow" hidden={props.readFailed}>
              <ProviderConnectForm
                vendors={props.vendors}
                busy={props.providerBusy || props.readFailed === true}
                failure={props.providerError}
                onConnect={(input) => props.onConnectVendor?.(input) ?? Promise.resolve(false)}
                onProvider={(input) => props.onProvider?.(input) ?? Promise.resolve(false)}
                onPreviewCatalog={props.onPreviewCatalog}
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
                <div class="chat-onboarding__actions">
                  <button
                    class="btn btn--secondary"
                    type="button"
                    data-onboarding-personal-toggle
                    onClick={() => setPersonalOpen(true)}
                  >
                    {t("chat.onboarding.connectPersonal")}
                  </button>
                </div>
              }
            >
              <div class="chat-onboarding__flow" hidden={props.readFailed}>
                <p class="chat-onboarding__personal-hint">{t("chat.onboarding.personalHint")}</p>
                <ProviderConnectForm
                  vendors={props.vendors}
                  busy={props.providerBusy || props.readFailed === true}
                  failure={props.providerError}
                  onConnect={(input) =>
                    props.onConnectVendor?.({ ...input, personal: true }) ?? Promise.resolve(false)
                  }
                  onProvider={(input) =>
                    props.onProvider?.({ ...input, personal: true }) ?? Promise.resolve(false)
                  }
                  onPreviewCatalog={props.onPreviewCatalog}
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

          <Show when={props.readiness === "model_unavailable"}>
            <Show
              when={
                (props.canSwitchModel && props.onSwitchModel) ||
                (props.account.is_admin && props.onOpenModelsSettings)
              }
            >
              <div class="chat-onboarding__actions">
                <Show when={props.canSwitchModel && props.onSwitchModel}>
                  <button
                    class="btn btn--secondary"
                    type="button"
                    data-onboarding-switch-model
                    onClick={props.onSwitchModel}
                  >
                    {t("chat.onboarding.switchModel")}
                  </button>
                </Show>
                <Show when={props.account.is_admin && props.onOpenModelsSettings}>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    data-onboarding-open-models
                    onClick={props.onOpenModelsSettings}
                  >
                    {t("chat.onboarding.openModels")}
                  </button>
                </Show>
              </div>
            </Show>
          </Show>
        </div>
      </div>
    </div>
  );
}
