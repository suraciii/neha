import { Show } from "solid-js";
import type { Account, CatalogVendor } from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import { Input } from "@/shared/ui/Field";
import HelpPopover from "@/shared/ui/HelpPopover";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import PageHeader from "@/shared/ui/PageHeader";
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
      <PageHeader
        class="setup__head"
        measure="read"
        start={
          <div class="setup__bot-identity">
            <img
              class="setup__bot-mark"
              src="/icons/neha-mark.png"
              alt=""
              width="26"
              height="26"
              decoding="async"
            />
            <span class="setup__bot-name">Neha</span>
          </div>
        }
        actions={
          <>
            <LocaleSwitch />
            <Show when={props.account.is_admin}>
              <HelpPopover
                label={t("setup.help")}
                title={t("setup.provider.panelTitle")}
                closeLabel={t("common.close")}
                entries={helpEntries()}
              />
            </Show>
          </>
        }
      />

      <div class="setup__stage">
        <div class="setup__turn">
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
              <Banner
                tone="error"
                retryLabel={props.readFailed ? t("boot.retry") : undefined}
                onRetry={props.readFailed ? props.onRetryWorkspace : undefined}
              >
                {props.error ?? t("roster.readFailed")}
              </Banner>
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

      {/* The composer is locked until a Provider connects, so it is a real
          disabled field carrying the calm placeholder instead of a painted
          imitation. */}
      <div class="setup__composer-wrap">
        <div class="setup__composer-bar">
          <span class="setup__composer-plus" aria-hidden="true">
            <Icon name="plus" size="sm" />
          </span>
          <Input
            class="setup__composer-input"
            ariaLabel={t("setup.composer.placeholder")}
            placeholder={t("setup.composer.placeholder")}
            disabled
          />
        </div>
      </div>
    </div>
  );
}
