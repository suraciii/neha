import { For, Show } from "solid-js";
import type { Account, CatalogVendor } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createMediaQuery } from "@/shared/lib/viewport";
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

// First run asks for the one thing the Space cannot supply itself: a Provider.
// Neha and the first Chat are the Space's own work; a User who joins a Space
// that already has a default Model never sees this page.
export default function SetupPage(props: SetupPageProps) {
  // The form's own labels stay short. What a field means lives here, behind a
  // focusable help control, so first run reads as one quiet form.
  // Only the widest layout has a free right margin for a floating note; at
  // every narrower width the same words expand in the head's own row, so the
  // note can never cover the form or its Connect action.
  const roomy = createMediaQuery("(min-width: 1400px)");
  const helpEntries = () => [
    {
      term: t("setup.provider.mode"),
      detail: t("settings.providers.addHint"),
    },
    {
      term: t("setup.apiKey"),
      detail: t("setup.apiKey.hint"),
    },
    {
      term: t("setup.baseUrl"),
      detail: t("setup.baseUrl.hint"),
    },
    {
      term: t("setup.model"),
      detail: t("setup.model.hint"),
    },
    {
      term: t("settings.providers.metadataVendor"),
      detail: t("settings.providers.metadataVendor.hint"),
    },
    {
      term: t("settings.providers.thinking"),
      detail: t("settings.providers.thinking.hint"),
    },
    {
      term: t("setup.advanced"),
      detail: t("settings.providers.manualOverrides.hint"),
    },
    {
      term: t("setup.provider.panelTitle"),
      detail: t("setup.provider.note"),
    },
  ];

  return (
    <div class="setup">
      <header class="setup__head">
        <div class="setup__top">
          <LocaleSwitch class="setup__locale" />
          <Show when={props.account.is_admin}>
            <Show
              when={roomy()}
              fallback={
                <details class="setup__help-inline">
                  <summary aria-label={t("setup.help")}>
                    <Icon name="info" size="sm" />
                  </summary>
                  <dl>
                    <For each={helpEntries()}>
                      {(entry) => (
                        <>
                          <dt>{entry.term}</dt>
                          <dd>{entry.detail}</dd>
                        </>
                      )}
                    </For>
                  </dl>
                </details>
              }
            >
              <HelpPopover
                class="setup__help"
                label={t("setup.help")}
                title={t("setup.provider.panelTitle")}
                closeLabel={t("common.close")}
                entries={helpEntries()}
              />
            </Show>
          </Show>
        </div>
        <h1>{t("setup.provider.title")}</h1>
      </header>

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

      <Show when={props.account.is_admin} fallback={<p class="banner">{t("setup.noAdmin")}</p>}>
        <section class="panel" hidden={props.readFailed}>
          <div class="panel__body">
            <ProviderConnectForm
              vendors={props.vendors}
              // A failed reread leaves the draft mounted but stale: hide the
              // panel and disable the action until Retry reads the lists.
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
              showCancel={false}
            />
          </div>
        </section>
      </Show>
    </div>
  );
}
