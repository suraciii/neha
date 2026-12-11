import { Show } from "solid-js";
import type { Account, CatalogVendor } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import HelpPopover from "@/shared/ui/HelpPopover";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectFormProps,
  type ProviderConnectInput,
} from "@/shared/ui/ProviderConnectForm";
import "./SetupPage.css";

export interface SetupPageProps {
  account: Account;
  vendors: CatalogVendor[];
  busy: boolean;
  error: string | null;
  /** The shell's last workspace read failed but kept its lists. */
  readFailed: boolean;
  onRetryWorkspace: () => void;
  onConnectVendor: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  /** First run may preview a catalog vendor and an endpoint before writing. */
  onPreviewCatalog?: ProviderConnectFormProps["onPreviewCatalog"];
  onPreviewProvider?: ProviderConnectFormProps["onPreviewProvider"];
  onTestProvider?: ProviderConnectFormProps["onTestProvider"];
}

// First run welcomes the User inside a calm conversational canvas with Neha:
// pick a Provider, paste one API key, and start chatting immediately.
export default function SetupPage(props: SetupPageProps) {
  // Keep help concise and plain-language behind one quiet popover control.
  const helpEntries = () => [
    {
      term: t("setup.provider.panelTitle"),
      detail: t("setup.provider.note"),
    },
    {
      term: t("setup.apiKey"),
      detail: t("setup.apiKey.hint"),
    },
    {
      term: t("setup.provider.custom"),
      detail: t("settings.providers.addHint"),
    },
  ];

  return (
    <div class="setup">
      <header class="setup__head">
        <div class="setup__bot-identity" aria-hidden="true">
          <BotAvatar name="Neha" size="sm" />
          <span class="setup__bot-name">Neha</span>
        </div>
        <div class="setup__top">
          <LocaleSwitch class="setup__locale" />
          <Show when={props.account.is_admin}>
            <HelpPopover
              class="setup__help"
              label={t("setup.help")}
              title={t("setup.provider.panelTitle")}
              closeLabel={t("common.close")}
              entries={helpEntries()}
            />
          </Show>
        </div>
      </header>

      <div class="setup__stage">
        <div class="setup__turn">
          <BotAvatar name="Neha" size="sm" class="setup__avatar" />
          <div class="setup__turn-body">
            <div class="setup__bubble">
              <h1 class="setup__greeting">
                {props.account.is_admin ? t("setup.greeting.title") : t("setup.greeting.member")}
              </h1>
              <Show when={!props.account.is_admin}>
                <p class="setup__member-note">{t("setup.noAdmin")}</p>
              </Show>
            </div>

            <Show when={props.error || props.readFailed}>
              <p class="banner banner--error" role="alert">
                <Icon name="alert" size="sm" />
                {props.error ?? t("roster.readFailed")}
                <Show when={props.readFailed}>
                  <button class="banner__retry" type="button" onClick={props.onRetryWorkspace}>
                    {t("boot.retry")}
                  </button>
                </Show>
              </p>
            </Show>

            <Show when={props.account.is_admin}>
              <div class="setup__flow" hidden={props.readFailed}>
                <ProviderConnectForm
                  vendors={props.vendors}
                  // A failed reread leaves the draft mounted but stale: hide the
                  // flow and disable the action until Retry reads the lists.
                  busy={props.busy || props.readFailed}
                  failure={props.error}
                  onConnect={props.onConnectVendor}
                  onProvider={props.onProvider}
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
          </div>
        </div>
      </div>

      <div class="setup__composer-wrap" aria-hidden="true">
        <div class="setup__composer-bar">
          <span class="setup__composer-plus">
            <Icon name="plus" size="sm" />
          </span>
          <span class="setup__composer-text">{t("setup.composer.placeholder")}</span>
        </div>
      </div>
    </div>
  );
}
