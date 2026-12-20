// The catalog side of the Provider connection form: the vendor picker, the
// chosen vendor's key step, and the catalog Advanced controls. The model owns
// the state; this view only draws the controls it exposes.
import { For, Show } from "solid-js";
import type { CatalogVendor } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { vendorDisplayName, vendorMatchedAlias } from "@/shared/lib/domain";
import Button from "@/shared/ui/Button";
import { Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import ProviderMark from "@/shared/ui/ProviderMark";
import SearchInput from "@/shared/ui/SearchInput";
import { LEVELS, type ProviderConnectModel } from "./createProviderConnectModel";

// One vendor a reader can choose from the catalog. It is a real control, so a
// press selects it and the form turns into that vendor's API key. Real model
// counts are discovered live after entering a key rather than claimed upfront.
function VendorCard(props: {
  vendor: CatalogVendor;
  quick?: boolean;
  query?: string;
  onPick: (vendor: CatalogVendor) => void;
}) {
  const name = () => {
    const display = vendorDisplayName(props.vendor, locale());
    const alias = vendorMatchedAlias(props.vendor, props.query ?? "", locale());
    return alias === null ? display : t("settings.models.quick.alias", { name: display, alias });
  };
  return (
    <button
      class={`provider-catalog__card${props.quick ? " provider-catalog__card--quick" : ""}`}
      type="button"
      name={`vendor:${props.vendor.id}`}
      onClick={() => props.onPick(props.vendor)}
    >
      <ProviderMark name={props.vendor.name} vendor={props.vendor.id} size="sm" bare />
      <span class="provider-catalog__card-name">{name()}</span>
    </button>
  );
}

export default function VendorCatalogStep(props: { model: ProviderConnectModel }) {
  const m = props.model;
  return (
    <Show
      when={m.known()}
      fallback={
        <Show
          when={!m.isOnboardingQuick()}
          fallback={
            <section class="provider-quick" aria-label={t("settings.providers.vendor")}>
              <div class="provider-quick__choices">
                <For each={m.popularVendors()}>
                  {(entry) => <VendorCard vendor={entry} quick onPick={m.pickVendor} />}
                </For>
              </div>
              <div class="provider-quick__footer">
                <Show when={m.connectable().length > m.popularVendors().length}>
                  <button
                    class="provider-quick__action"
                    name="more_providers"
                    type="button"
                    onClick={() => m.browseVendors(true)}
                  >
                    <Icon name="search" size="sm" />
                    <span>{t("setup.provider.more")}</span>
                  </button>
                </Show>
                <button
                  class="provider-quick__action"
                  name="custom_endpoint"
                  type="button"
                  onClick={() => m.chooseMode("custom")}
                >
                  <Icon name="edit" size="sm" />
                  <span>{t("setup.provider.custom")}</span>
                </button>
              </div>
            </section>
          }
        >
          <section class="provider-catalog" aria-label={t("settings.providers.vendor")}>
            <Show when={m.props.onboarding}>
              <div class="provider-catalog__picked">
                <span class="provider-catalog__picked-name">{t("settings.models.quick.all")}</span>
                <Button variant="link" onClick={() => m.browseVendors(false)}>
                  {t("setup.provider.back")}
                </Button>
              </div>
            </Show>
            <SearchInput
              size="sm"
              name="vendor_search"
              ariaLabel={t("settings.models.quick.search")}
              placeholder={t("settings.models.quick.searchPlaceholder")}
              value={m.vendorQuery()}
              onInput={(value) => {
                m.setVendorQuery(value);
                if (!m.props.onboarding) m.setBrowseAll(false);
              }}
            />
            <Show when={m.vendorQuery().trim() === ""}>
              <Show
                when={!m.browseAll()}
                fallback={
                  <>
                    <Show when={!m.props.onboarding}>
                      <p class="provider-catalog__label">{t("settings.models.quick.all")}</p>
                    </Show>
                    <div class="provider-catalog__grid">
                      <For each={m.extendedVendors()}>
                        {(entry) => <VendorCard vendor={entry} onPick={m.pickVendor} />}
                      </For>
                    </div>
                    <Show when={m.remainingVendorCount() > 0}>
                      <p class="caption">
                        {t("settings.models.quick.remaining", {
                          count: m.remainingVendorCount(),
                        })}
                      </p>
                    </Show>
                    <Show when={!m.props.onboarding}>
                      <Button variant="link" onClick={() => m.browseVendors(false)}>
                        {t("settings.models.quick.browsePopular")}
                      </Button>
                    </Show>
                  </>
                }
              >
                <p class="provider-catalog__label">{t("settings.models.quick.popular")}</p>
                <div class="provider-catalog__grid">
                  <For each={m.popularVendors()}>
                    {(entry) => <VendorCard vendor={entry} onPick={m.pickVendor} />}
                  </For>
                </div>
                <Show when={m.connectable().length > m.popularVendors().length}>
                  <Button variant="link" onClick={() => m.browseVendors(true)}>
                    {t("settings.models.quick.browseAll")}
                  </Button>
                </Show>
              </Show>
            </Show>
            <Show when={m.vendorQuery().trim() !== "" && m.filteredVendors().length > 0}>
              <p class="provider-catalog__label">{t("settings.models.quick.all")}</p>
              <div class="provider-catalog__grid">
                <For each={m.filteredVendors()}>
                  {(entry) => (
                    <VendorCard vendor={entry} query={m.vendorQuery()} onPick={m.pickVendor} />
                  )}
                </For>
              </div>
            </Show>
            <Show when={m.vendorQuery().trim() !== "" && m.filteredVendors().length === 0}>
              <p class="caption" role="status">
                {t("settings.models.quick.empty", { query: m.vendorQuery().trim() })}
              </p>
            </Show>
          </section>
        </Show>
      }
    >
      {(entry) => (
        <div class="provider-catalog__picked">
          <ProviderMark name={entry().name} vendor={entry().id} size="sm" />
          <span class="provider-catalog__picked-name">{m.displayVendorName(entry())}</span>
          <Button variant="link" onClick={m.changeVendor}>
            {t("settings.providers.change")}
          </Button>
        </div>
      )}
    </Show>
  );
}

export function CatalogAdvancedStep(props: { model: ProviderConnectModel }) {
  const m = props.model;
  const addressId = m.addressId;
  return (
    <>
      <Button
        variant="link"
        ariaExpanded={m.catalogAdvanced()}
        onClick={() => m.setCatalogAdvanced((open) => !open)}
      >
        <Icon name={m.catalogAdvanced() ? "chevron-up" : "chevron-down"} size="sm" />
        {t("setup.advanced")}
      </Button>

      <Show when={m.catalogAdvanced()}>
        <ProviderNameField model={m} />
        <div class="field-row">
          <div class="field">
            <label class="field__label" for={addressId}>
              {t("settings.providers.baseUrl")}
            </label>
            <Input
              id={addressId}
              class="mono"
              name="connect_base_url"
              inputmode="url"
              placeholder={m.known()?.api ?? ""}
              required={false}
              ariaInvalid={m.showAddressError()}
              ariaDescribedBy={m.showAddressError() ? `${addressId}-error` : undefined}
              value={m.catalogBaseUrl()}
              onInput={(event) => m.editAddress(event.currentTarget.value)}
            />
            <Show when={m.showAddressError()}>
              <span id={`${addressId}-error`} class="field__error" role="alert">
                {m.error()}
              </span>
            </Show>
          </div>
          <label class="field" for="connect-protocol">
            <span class="field__label">{t("settings.providers.protocol")}</span>
            <Select
              id="connect-protocol"
              name="connect_protocol"
              value={m.catalogProtocol()}
              onChange={(event) => {
                m.setCatalogProtocol(event.currentTarget.value);
                m.invalidateDiscovery();
              }}
            >
              <option value="">{t("settings.providers.protocol.default")}</option>
              <option value="chat_completions">{t("settings.protocol.chat_completions")}</option>
              <option value="openai_responses">{t("settings.protocol.openai_responses")}</option>
              <option value="anthropic_messages">
                {t("settings.protocol.anthropic_messages")}
              </option>
            </Select>
          </label>
        </div>
        <Show when={!m.props.personal}>
          <label class="field" for="connect-thinking">
            <span class="field__label">{t("settings.providers.thinking")}</span>
            <Select
              id="connect-thinking"
              name="connect_thinking"
              value={m.thinking()}
              onChange={(event) => m.setThinking(event.currentTarget.value)}
            >
              <option value="">{t("settings.providers.thinking.default")}</option>
              <For each={LEVELS}>
                {(level) => <option value={level}>{t(`level.${level}`)}</option>}
              </For>
            </Select>
            <span class="field__hint">{t("settings.providers.thinking.hint")}</span>
          </label>
        </Show>
      </Show>
    </>
  );
}

function ProviderNameField(props: { model: ProviderConnectModel }) {
  const m = props.model;
  return (
    <label class="field" for="provider-name">
      <span class="field__label">{t("settings.providers.name")}</span>
      <Input
        id="provider-name"
        name="provider_name"
        autocomplete="off"
        placeholder={t("settings.providers.rename.placeholder")}
        value={m.providerName()}
        onInput={(event) => m.setProviderName(event.currentTarget.value)}
      />
      <span class="field__hint">{t("settings.providers.name.hint")}</span>
    </label>
  );
}
