// The Provider connection form's thin shell: it owns one element order and
// hands every draft, preview, and submit rule to its model and step views.
// Settings and first run share the fields, mode choice, previews, and
// secret-handling rules; each page owns the surface around them.
import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import PasswordInput from "@/shared/ui/PasswordInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import type { ProviderConnectFormProps } from "./arguments";
import CustomEndpointStep, { CustomAdvancedStep } from "./CustomEndpointStep";
import { type ConnectMode, createProviderConnectModel } from "./createProviderConnectModel";
import ModelDiscoverySection from "./ModelDiscoverySection";
import ProviderDirectoryStep from "./ProviderDirectoryStep";
import VendorCatalogStep, { CatalogAdvancedStep } from "./VendorCatalogStep";

export type {
  CustomProviderInput,
  ProviderConnectFormProps,
  ProviderConnectInput,
  ProviderPreviewInput,
} from "./arguments";
export {
  customProviderArguments,
  vendorConnectArguments,
} from "./arguments";

import "./ProviderConnectForm.css";

export default function ProviderConnectForm(props: ProviderConnectFormProps) {
  let form: HTMLFormElement | undefined;
  const model = createProviderConnectModel(props, () => form);

  return (
    <Show
      when={!(props.vendorsLoading && props.vendors.length === 0)}
      fallback={<LoadingState label={t("common.loading")} />}
    >
      <form
        ref={(element) => {
          form = element;
        }}
        class={[
          "provider-connect",
          model.props.compact ? "provider-connect--compact" : "",
          model.props.onboarding ? "provider-connect--onboarding" : "",
          model.props.onboarding && !model.isOnboardingQuick() ? "provider-connect--step-card" : "",
        ]
          .filter(Boolean)
          .join(" ")}
        onSubmit={(event) => void model.connect(event)}
      >
        {/* The directory already offers the custom endpoint in its own foot, so a
        second mode control would ask the same question twice. */}
        <Show
          when={model.connectable().length > 0 && !model.props.onboarding && !model.directoryMode()}
        >
          <div class="provider-modes">
            <SegmentedControl<ConnectMode>
              label={t("setup.provider.mode")}
              value={model.mode()}
              items={[
                { value: "catalog", label: t("setup.provider.catalog") },
                { value: "custom", label: t("setup.provider.custom") },
              ]}
              onChange={model.chooseMode}
            />
          </div>
        </Show>
        <Show when={model.mode() === "catalog" && !model.props.onboarding}>
          {/* The directory names itself: a row per Provider and a search field
          already say what to do, so a sentence above them would only repeat it. */}
          <Show when={!model.directoryMode()}>
            <p class="caption provider-connect__mode-hint">{t("settings.providers.addHint")}</p>
          </Show>
        </Show>

        <Show when={model.mode() === "catalog"} fallback={<CustomEndpointStep model={model} />}>
          <Show when={model.directoryMode()} fallback={<VendorCatalogStep model={model} />}>
            <ProviderDirectoryStep model={model} />
          </Show>
        </Show>

        <Show when={model.mode() !== "catalog" || model.known() !== undefined}>
          <div class="field">
            <div class="provider-key-field__head">
              <span class="field__label">{t("setup.apiKey")}</span>
              <Show when={model.mode() === "catalog" && model.vendorDocUrl()}>
                {(doc) => (
                  <Button
                    variant="link"
                    class="provider-key-field__doc"
                    href={doc()}
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    <span>{t("setup.apiKey.get")}</span>
                    <Icon name="arrow-up-right" size="sm" />
                  </Button>
                )}
              </Show>
            </div>
            <PasswordInput
              name="api_key"
              ariaLabel={t("setup.apiKey")}
              autocomplete="off"
              required={model.mode() === "custom"}
              ariaInvalid={model.errorField() === "api_key"}
              value={model.apiKey()}
              onInput={(event) => {
                if (model.mode() === "custom") model.touchCustom();
                model.setApiKey(event.currentTarget.value);
                model.invalidateDiscovery();
              }}
              showLabel={t("setup.apiKey.show")}
              hideLabel={t("setup.apiKey.hide")}
            />
            <span class="field__hint">{t("setup.apiKey.hint")}</span>
          </div>
        </Show>

        <ModelDiscoverySection model={model} />

        <Show when={model.mode() === "custom"}>
          <CustomAdvancedStep model={model} />
        </Show>

        <Show when={model.mode() === "catalog" && model.known() !== undefined}>
          <CatalogAdvancedStep model={model} />
        </Show>

        <Show when={model.error() && !model.showAddressError()}>
          <Banner tone="error" class="provider-connect__error">
            {model.error()}
            <Show when={model.failed()}>
              <span class="provider-connect__error-hint">{t("settings.providers.retryHint")}</span>
            </Show>
          </Banner>
        </Show>

        <Show
          when={
            model.showSubmit() ||
            (model.props.showCancel !== false &&
              (model.mode() === "catalog" || model.props.cancelInCustom === true))
          }
        >
          <SubpageFormFoot
            class="provider-connect__actions"
            showCancel={
              model.props.showCancel !== false &&
              (model.mode() === "catalog" || model.props.cancelInCustom === true)
            }
            cancelLabel={t("common.cancel")}
            onCancel={model.cancel}
            confirmLabel={
              model.showSubmit()
                ? model.props.busy
                  ? t("common.working")
                  : model.submitText()
                : undefined
            }
            type="submit"
            busy={model.props.busy}
            confirmDisabled={model.submitDisabled()}
          />
        </Show>
      </form>
    </Show>
  );
}
